//! Optional OpenID Connect discovery and ID-token validation.
//!
//! Discovery, provider metadata, signature checks, issuer/audience/expiry
//! checks, and JWKS retrieval are delegated to the maintained `openidconnect`
//! crate. This module only maps verified ID-token claims into the same
//! [`VerifiedJwt`](crate::VerifiedJwt) shape used by the JWT verifier.

use std::time::Duration;

use jsonwebtoken::dangerous::insecure_decode_claims;
use jsonwebtoken::decode_header;
use openidconnect::core::{
    CoreIdToken, CoreIdTokenVerifier, CoreJsonWebKey, CoreJwsSigningAlgorithm, CoreProviderMetadata,
};
use openidconnect::{ClientId, IssuerUrl, JsonWebKeySet, Nonce};
use serde_json::Value;

use std::future::Future;
use std::pin::Pin;

use crate::{ClaimKind, JwtError, TokenVerifier, VerifiedJwt, claim_values};

const DEFAULT_MAX_TOKEN_BYTES: usize = 16 * 1024;
const DEFAULT_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_DISCOVERY_BYTES: usize = 1024 * 1024;

/// OpenID Connect discovery configuration.
#[derive(Debug, Clone)]
pub struct OidcConfig {
    issuer: String,
    client_id: String,
    max_token_bytes: usize,
    fetch_timeout: Duration,
    roles_claim: String,
    scopes_claim: String,
    allow_insecure_http: bool,
    allow_private_addresses: bool,
    allowed_hosts: Vec<String>,
}

impl OidcConfig {
    /// Create a configuration for an issuer and public client ID.
    pub fn new(issuer: impl Into<String>, client_id: impl Into<String>) -> Self {
        Self {
            issuer: issuer.into(),
            client_id: client_id.into(),
            max_token_bytes: DEFAULT_MAX_TOKEN_BYTES,
            fetch_timeout: DEFAULT_FETCH_TIMEOUT,
            roles_claim: "roles".to_owned(),
            scopes_claim: "scope".to_owned(),
            allow_insecure_http: false,
            allow_private_addresses: false,
            allowed_hosts: Vec::new(),
        }
    }

    /// Bound the accepted compact ID-token size.
    pub fn max_token_bytes(mut self, bytes: usize) -> Self {
        self.max_token_bytes = bytes.max(1);
        self
    }

    /// Set the discovery/JWKS HTTP timeout.
    pub fn fetch_timeout(mut self, timeout: Duration) -> Self {
        self.fetch_timeout = timeout;
        self
    }

    /// Set the roles claim name.
    pub fn roles_claim(mut self, claim: impl Into<String>) -> Self {
        self.roles_claim = claim.into();
        self
    }

    /// Set the scopes claim name.
    pub fn scopes_claim(mut self, claim: impl Into<String>) -> Self {
        self.scopes_claim = claim.into();
        self
    }

    /// Allow an HTTP issuer/JWKS endpoint (for isolated local tests only).
    pub fn allow_insecure_http(mut self, allow: bool) -> Self {
        self.allow_insecure_http = allow;
        self
    }

    /// Allow issuer and discovered endpoints to resolve to private, loopback,
    /// or link-local addresses (for isolated tests only).
    ///
    /// The default public-address policy rejects metadata services such as
    /// `169.254.169.254` and loopback services. Keep this disabled for
    /// tenant-controlled issuers.
    pub fn allow_private_addresses(mut self, allow: bool) -> Self {
        self.allow_private_addresses = allow;
        self
    }

    /// Permit one issuer or discovered-endpoint host regardless of its
    /// resolved address.
    ///
    /// The exception applies to URL validation and connection-time DNS
    /// resolution and is intended for a specific local development IdP. Keep
    /// the list narrow.
    pub fn allow_host(mut self, host: impl Into<String>) -> Self {
        self.allowed_hosts.push(host.into());
        self
    }

    fn network_policy(&self) -> crate::ssrf::NetworkPolicy {
        let mut policy = crate::ssrf::NetworkPolicy::public_only()
            .allow_insecure_http(self.allow_insecure_http)
            .allow_private_addresses(self.allow_private_addresses);
        for host in &self.allowed_hosts {
            policy = policy.allow_host(host.clone());
        }
        policy
    }
}

/// A configured OIDC discovery/ID-token verifier.
#[derive(Clone)]
pub struct OidcVerifier {
    verifier: CoreIdTokenVerifier<'static>,
    max_token_bytes: usize,
    roles_claim: String,
    scopes_claim: String,
}

impl OidcVerifier {
    /// Discover provider metadata and JWKS, then build an ID-token verifier.
    pub async fn discover(config: OidcConfig) -> Result<Self, JwtError> {
        let policy = config.network_policy();
        let issuer = IssuerUrl::new(config.issuer.clone())
            .map_err(|_| JwtError::InvalidConfiguration("invalid OIDC issuer URL".to_owned()))?;
        policy
            .validate_url(issuer.as_str())
            .map_err(|error| policy_error(error, "OIDC issuer"))?;
        let client = crate::ssrf::build_client(policy, config.fetch_timeout).map_err(|_| {
            JwtError::InvalidConfiguration(
                "failed to build the OIDC discovery HTTP client".to_owned(),
            )
        })?;
        let metadata = discover(&config, &issuer, &client).await?;
        let allowed = metadata
            .id_token_signing_alg_values_supported()
            .iter()
            .filter(|algorithm| {
                !matches!(
                    algorithm,
                    CoreJwsSigningAlgorithm::HmacSha256
                        | CoreJwsSigningAlgorithm::HmacSha384
                        | CoreJwsSigningAlgorithm::HmacSha512
                        | CoreJwsSigningAlgorithm::None
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        if allowed.is_empty() {
            return Err(JwtError::InvalidConfiguration(
                "OIDC provider advertises no supported asymmetric ID-token algorithm".to_owned(),
            ));
        }
        let verifier = CoreIdTokenVerifier::new_public_client(
            ClientId::new(config.client_id),
            issuer,
            metadata.jwks().clone(),
        )
        .set_allowed_algs(allowed);
        Ok(Self {
            verifier,
            max_token_bytes: config.max_token_bytes,
            roles_claim: config.roles_claim,
            scopes_claim: config.scopes_claim,
        })
    }

    /// Verify an ID token that carries no nonce claim.
    pub async fn verify_id_token(&self, token: &str) -> Result<VerifiedJwt, JwtError> {
        self.verify_token(token, None).await
    }

    /// Verify an ID token against an expected nonce claim.
    pub async fn verify_id_token_with_nonce(
        &self,
        token: &str,
        nonce: &str,
    ) -> Result<VerifiedJwt, JwtError> {
        self.verify_token(token, Some(nonce)).await
    }

    async fn verify_token(
        &self,
        token: &str,
        expected_nonce: Option<&str>,
    ) -> Result<VerifiedJwt, JwtError> {
        if token.len() > self.max_token_bytes {
            return Err(JwtError::TokenTooLarge);
        }
        let header = decode_header(token.as_bytes()).map_err(|_| JwtError::InvalidToken)?;
        if header.jwk.is_some() || header.jku.is_some() {
            return Err(JwtError::InvalidToken);
        }
        let parsed = token
            .parse::<CoreIdToken>()
            .map_err(|_| JwtError::InvalidToken)?;
        if let Some(expected_nonce) = expected_nonce {
            let expected = Nonce::new(expected_nonce.to_owned());
            parsed
                .claims(&self.verifier, &expected)
                .map_err(|_| JwtError::InvalidToken)?
        } else {
            parsed
                .claims(&self.verifier, |nonce: Option<&Nonce>| {
                    if nonce.is_none() {
                        Ok(())
                    } else {
                        Err("unexpected nonce claim".to_owned())
                    }
                })
                .map_err(|_| JwtError::InvalidToken)?
        };
        // The `openidconnect` core claims type only models standard OIDC
        // claims. The token has just been fully verified above; decode the same
        // compact token's payload to retain provider-specific role/scope
        // claims without treating this second parse as authorization.
        let claims = insecure_decode_claims::<Value>(token).map_err(|_| JwtError::InvalidToken)?;
        let Value::Object(map) = &claims else {
            return Err(JwtError::InvalidToken);
        };
        let subject = map.get("sub").and_then(Value::as_str).map(str::to_owned);
        let issuer = map.get("iss").and_then(Value::as_str).map(str::to_owned);
        let roles = claim_values(map.get(&self.roles_claim), ClaimKind::Roles);
        let scopes = claim_values(map.get(&self.scopes_claim), ClaimKind::Scopes);
        Ok(VerifiedJwt {
            header,
            claims,
            subject,
            issuer,
            roles,
            scopes,
        })
    }
}

async fn discover(
    config: &OidcConfig,
    issuer: &IssuerUrl,
    http: &reqwest::Client,
) -> Result<CoreProviderMetadata, JwtError> {
    let policy = config.network_policy();
    let discovery_url = issuer
        .join(".well-known/openid-configuration")
        .map_err(|_| JwtError::InvalidConfiguration("invalid OIDC issuer URL".to_owned()))?;
    policy
        .validate_url(discovery_url.as_str())
        .map_err(|error| policy_error(error, "OIDC discovery"))?;
    let mut response = http
        .get(discovery_url)
        .send()
        .await
        .map_err(|_| JwtError::JwksUnavailable)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(JwtError::JwksUnavailable);
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DISCOVERY_BYTES as u64)
    {
        return Err(JwtError::JwksUnavailable);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| JwtError::JwksUnavailable)?
    {
        if body.len().saturating_add(chunk.len()) > MAX_DISCOVERY_BYTES {
            return Err(JwtError::JwksUnavailable);
        }
        body.extend_from_slice(&chunk);
    }
    let metadata: CoreProviderMetadata =
        serde_json::from_slice(&body).map_err(|_| JwtError::JwksUnavailable)?;
    if metadata.issuer() != issuer {
        return Err(JwtError::InvalidConfiguration(
            "OIDC discovery returned an unexpected issuer".to_owned(),
        ));
    }
    validate_metadata_endpoints(&metadata, &policy)?;
    let jwks = JsonWebKeySet::<CoreJsonWebKey>::fetch_async(metadata.jwks_uri(), http)
        .await
        .map_err(|_| JwtError::JwksUnavailable)?;
    Ok(metadata.set_jwks(jwks))
}

fn validate_metadata_endpoints(
    metadata: &CoreProviderMetadata,
    policy: &crate::ssrf::NetworkPolicy,
) -> Result<(), JwtError> {
    policy
        .validate_url(metadata.authorization_endpoint().as_str())
        .map_err(|error| policy_error(error, "OIDC authorization endpoint"))?;
    policy
        .validate_url(metadata.jwks_uri().as_str())
        .map_err(|error| policy_error(error, "OIDC JWKS endpoint"))?;
    if let Some(token_endpoint) = metadata.token_endpoint() {
        policy
            .validate_url(token_endpoint.as_str())
            .map_err(|error| policy_error(error, "OIDC token endpoint"))?;
    }
    if let Some(userinfo_endpoint) = metadata.userinfo_endpoint() {
        policy
            .validate_url(userinfo_endpoint.as_str())
            .map_err(|error| policy_error(error, "OIDC user-info endpoint"))?;
    }
    Ok(())
}

fn policy_error(error: crate::ssrf::EgressError, subject: &str) -> JwtError {
    use crate::ssrf::EgressError;
    let message = match error {
        EgressError::InsecureScheme => format!("{subject} must use HTTPS"),
        EgressError::BlockedAddress | EgressError::BlockedHost => {
            format!("{subject} must use a public address")
        }
        _ => format!("{subject} URL is invalid"),
    };
    JwtError::InvalidConfiguration(message)
}

impl TokenVerifier for OidcVerifier {
    fn verify<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedJwt, JwtError>> + Send + 'a>> {
        Box::pin(async move { self.verify_id_token(token).await })
    }
}
