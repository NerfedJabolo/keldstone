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
    CoreIdToken, CoreIdTokenVerifier, CoreJwsSigningAlgorithm, CoreProviderMetadata,
};
use openidconnect::{ClientId, IssuerUrl, Nonce};
use serde_json::Value;

use std::future::Future;
use std::pin::Pin;

use crate::{ClaimKind, JwtError, TokenVerifier, VerifiedJwt, claim_values};

const DEFAULT_MAX_TOKEN_BYTES: usize = 16 * 1024;
const DEFAULT_FETCH_TIMEOUT: Duration = Duration::from_secs(5);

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
        let issuer = IssuerUrl::new(config.issuer)
            .map_err(|_| JwtError::InvalidConfiguration("invalid OIDC issuer URL".to_owned()))?;
        if !config.allow_insecure_http && !issuer.as_str().starts_with("https://") {
            return Err(JwtError::InvalidConfiguration(
                "OIDC issuer must use HTTPS".to_owned(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(config.fetch_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| {
                JwtError::InvalidConfiguration(
                    "failed to build the OIDC discovery HTTP client".to_owned(),
                )
            })?;
        let metadata = CoreProviderMetadata::discover_async(issuer.clone(), &client)
            .await
            .map_err(|_| JwtError::JwksUnavailable)?;
        if !config.allow_insecure_http && !metadata.jwks_uri().as_str().starts_with("https://") {
            return Err(JwtError::InvalidConfiguration(
                "OIDC JWKS endpoint must use HTTPS".to_owned(),
            ));
        }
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

impl TokenVerifier for OidcVerifier {
    fn verify<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedJwt, JwtError>> + Send + 'a>> {
        Box::pin(async move { self.verify_id_token(token).await })
    }
}
