//! OIDC protocol abstraction and the default discovery-based provider.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use openidconnect::JsonWebKeySet;
use openidconnect::core::{
    CoreAuthenticationFlow, CoreClient, CoreJsonWebKey, CoreProviderMetadata,
};
use openidconnect::reqwest::Client;
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, RequestTokenError, Scope, TokenResponse,
};

use crate::error::{SsoError, SsoResult};
use crate::model::SsoConnection;
use crate::ssrf::{self, NetworkPolicy};

const MAX_DISCOVERY_BYTES: usize = 1024 * 1024;

/// A boxed OIDC-provider future.
pub type OidcFuture<'a, T> = Pin<Box<dyn Future<Output = SsoResult<T>> + Send + 'a>>;

/// Protocol operations the SSO service needs from an OIDC provider.
///
/// The service owns state, expiry, domain checks, and account provisioning.
/// A provider must perform real OIDC discovery and ID-token verification. The
/// default [`OpenIdConnectProvider`] does this with the `openidconnect` crate;
/// tests and specialized deployments can inject another implementation such as
/// [`ConfiguredOpenIdConnectProvider`].
///
/// `authorization_request` must generate a fresh nonce and PKCE verifier and
/// include them in the returned authorization URL. `exchange_code` must
/// exchange the code with that PKCE verifier, verify the ID token signature,
/// issuer, audience, expiry, and the supplied nonce, and return the subject and
/// email/verified claims. Implementations must not return claims from an
/// unverified token.
pub trait OidcProvider: Send + Sync + 'static {
    /// Build an authorization-code + PKCE + nonce request for a connection.
    fn authorization_request<'a>(
        &'a self,
        connection: &'a SsoConnection,
        state: &'a str,
    ) -> OidcFuture<'a, OidcAuthorization>;

    /// Exchange a callback code and return verified ID-token identity claims.
    fn exchange_code<'a>(
        &'a self,
        connection: &'a SsoConnection,
        client_secret: Option<&'a str>,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> OidcFuture<'a, OidcIdentity>;
}

/// The values a provider produces for one authorization request.
///
/// The authorization URL includes state and challenge material, so `Debug`
/// output is redacted. The service stores the nonce and PKCE verifier
/// encrypted and never returns them to callers.
#[derive(Clone, PartialEq, Eq)]
pub struct OidcAuthorization {
    /// Authorization URL to redirect the browser to.
    pub authorization_url: String,
    /// OIDC nonce included in the authorization request.
    pub nonce: String,
    /// PKCE code verifier whose SHA-256 challenge is in the request.
    pub pkce_verifier: String,
}

impl fmt::Debug for OidcAuthorization {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OidcAuthorization")
            .field("authorization_url", &"<redacted>")
            .field("nonce", &"<redacted>")
            .field("pkce_verifier", &"<redacted>")
            .finish()
    }
}

/// Verified identity claims returned by a provider exchange.
///
/// `email_verified` is false unless the verified ID token explicitly asserts
/// it. The SSO service rejects missing or unverified email addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcIdentity {
    /// Stable provider subject.
    pub subject: String,
    /// Email address from the verified ID token, when present.
    pub email: Option<String>,
    /// Whether the ID token marks the email as verified.
    pub email_verified: bool,
}

/// Default OIDC provider using discovery and the `openidconnect` crate.
///
/// Discovery and token requests use a 10-second timeout, do not follow HTTP
/// redirects, disable environment proxies, and are not cached. Issuer URLs,
/// discovered endpoints, and remote JWKS URLs must use HTTPS and resolve to
/// public addresses. The provider verifies ID-token signatures, issuer,
/// audience, expiry, and nonce. Client secrets are supplied by the service
/// after decryption and are never persisted or logged here.
///
/// Use [`ConfiguredOpenIdConnectProvider`] when a local development IdP needs
/// an explicit outbound escape; this default type always uses the public-only
/// policy.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpenIdConnectProvider;

impl OpenIdConnectProvider {
    /// Create the default public-only provider.
    pub const fn new() -> Self {
        Self
    }
}

/// OIDC provider with an explicit outbound endpoint policy.
///
/// The default policy is public-only HTTPS. The builder methods are explicit
/// local-development escapes for one IDP and apply to URL validation and
/// connection-time DNS resolution. Inject this provider with
/// [`crate::SsoService::with_oidc_provider`] when a local IdP must be reached.
#[derive(Debug, Clone, Default)]
pub struct ConfiguredOpenIdConnectProvider {
    policy: NetworkPolicy,
}

impl ConfiguredOpenIdConnectProvider {
    /// Create a provider that only fetches public HTTPS endpoints.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allow plaintext HTTP for issuer, discovery, token, and JWKS requests
    /// (for isolated local tests only).
    pub fn allow_insecure_http(mut self, allow: bool) -> Self {
        self.policy = self.policy.allow_insecure_http(allow);
        self
    }

    /// Allow provider endpoints to resolve to private, loopback, or link-local
    /// addresses (for local development or isolated tests only).
    ///
    /// The default policy rejects metadata services such as `169.254.169.254`
    /// and loopback services. Tenant-controlled issuers must not be able to
    /// reach internal infrastructure; keep this disabled outside local
    /// development.
    pub fn allow_private_addresses(mut self, allow: bool) -> Self {
        self.policy = self.policy.allow_private_addresses(allow);
        self
    }

    /// Permit one issuer, discovery, or endpoint host regardless of its
    /// resolved address.
    ///
    /// Use this instead of allowing all private addresses when a specific local
    /// development IdP is needed. The exception applies to URL validation and
    /// connection-time DNS resolution.
    pub fn allow_host(mut self, host: impl Into<String>) -> Self {
        self.policy = self.policy.allow_host(host);
        self
    }
}

impl OidcProvider for ConfiguredOpenIdConnectProvider {
    fn authorization_request<'a>(
        &'a self,
        connection: &'a SsoConnection,
        state: &'a str,
    ) -> OidcFuture<'a, OidcAuthorization> {
        authorization_request_with_policy(connection, state, self.policy.clone())
    }

    fn exchange_code<'a>(
        &'a self,
        connection: &'a SsoConnection,
        client_secret: Option<&'a str>,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> OidcFuture<'a, OidcIdentity> {
        exchange_code_with_policy(
            connection,
            client_secret,
            code,
            pkce_verifier,
            nonce,
            self.policy.clone(),
        )
    }
}

impl OidcProvider for OpenIdConnectProvider {
    fn authorization_request<'a>(
        &'a self,
        connection: &'a SsoConnection,
        state: &'a str,
    ) -> OidcFuture<'a, OidcAuthorization> {
        authorization_request_with_policy(connection, state, NetworkPolicy::public_only())
    }

    fn exchange_code<'a>(
        &'a self,
        connection: &'a SsoConnection,
        client_secret: Option<&'a str>,
        code: &'a str,
        pkce_verifier: &'a str,
        nonce: &'a str,
    ) -> OidcFuture<'a, OidcIdentity> {
        exchange_code_with_policy(
            connection,
            client_secret,
            code,
            pkce_verifier,
            nonce,
            NetworkPolicy::public_only(),
        )
    }
}

fn authorization_request_with_policy<'a>(
    connection: &'a SsoConnection,
    state: &'a str,
    policy: NetworkPolicy,
) -> OidcFuture<'a, OidcAuthorization> {
    Box::pin(async move {
        let metadata = discover(connection, &policy).await?;
        let redirect = RedirectUrl::new(connection.redirect_uri.clone())
            .map_err(|_| SsoError::internal("SSO connection redirect URI is invalid"))?;
        let client = CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(connection.client_id.clone()),
            None,
        )
        .set_redirect_uri(redirect);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let state = state.to_owned();
        let (url, returned_state, nonce) = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                move || CsrfToken::new(state),
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .add_scopes(connection.scopes.iter().cloned().map(Scope::new))
            .url();
        if returned_state.secret().is_empty() || nonce.secret().is_empty() {
            return Err(SsoError::internal(
                "SSO provider produced an invalid request",
            ));
        }
        Ok(OidcAuthorization {
            authorization_url: url.to_string(),
            nonce: nonce.secret().to_owned(),
            pkce_verifier: verifier.secret().to_owned(),
        })
    })
}

fn exchange_code_with_policy<'a>(
    connection: &'a SsoConnection,
    client_secret: Option<&'a str>,
    code: &'a str,
    pkce_verifier: &'a str,
    nonce: &'a str,
    policy: NetworkPolicy,
) -> OidcFuture<'a, OidcIdentity> {
    Box::pin(async move {
        let http = http_client(&policy)?;
        let metadata = discover(connection, &policy).await?;
        let redirect = RedirectUrl::new(connection.redirect_uri.clone())
            .map_err(|_| SsoError::internal("SSO connection redirect URI is invalid"))?;
        let client = CoreClient::from_provider_metadata(
            metadata,
            ClientId::new(connection.client_id.clone()),
            client_secret.map(|secret| ClientSecret::new(secret.to_owned())),
        )
        .set_redirect_uri(redirect);
        let token_response = client
            .exchange_code(AuthorizationCode::new(code.to_owned()))
            .map_err(|_| SsoError::bad_gateway("SSO provider is unavailable"))?
            .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier.to_owned()))
            .request_async(&http)
            .await
            .map_err(|error| match error {
                RequestTokenError::Request(_) => {
                    SsoError::bad_gateway("SSO provider is unavailable")
                }
                _ => SsoError::unauthorized("SSO provider rejected the login"),
            })?;
        let id_token = token_response
            .id_token()
            .ok_or_else(|| SsoError::unauthorized("SSO provider returned no ID token"))?;
        let verifier = client.id_token_verifier();
        let claims = id_token
            .claims(&verifier, &Nonce::new(nonce.to_owned()))
            .map_err(|_| SsoError::unauthorized("SSO ID token verification failed"))?;
        Ok(OidcIdentity {
            subject: claims.subject().to_string(),
            email: claims.email().map(|email| email.to_string()),
            email_verified: claims.email_verified().unwrap_or(false),
        })
    })
}

async fn discover(
    connection: &SsoConnection,
    policy: &NetworkPolicy,
) -> SsoResult<CoreProviderMetadata> {
    let issuer = IssuerUrl::new(connection.issuer_url.clone())
        .map_err(|_| SsoError::internal("SSO connection issuer is invalid"))?;
    policy
        .validate_url(issuer.as_str())
        .map_err(|_| SsoError::bad_gateway("SSO provider is unavailable"))?;
    let http = http_client(policy)?;
    let discovery_url = issuer
        .join(".well-known/openid-configuration")
        .map_err(|_| SsoError::internal("SSO connection issuer is invalid"))?;
    policy
        .validate_url(discovery_url.as_str())
        .map_err(|_| SsoError::bad_gateway("SSO provider is unavailable"))?;
    let mut response = http
        .get(discovery_url)
        .send()
        .await
        .map_err(|_| SsoError::bad_gateway("SSO provider discovery failed"))?;
    if response.status() != openidconnect::reqwest::StatusCode::OK {
        return Err(SsoError::bad_gateway("SSO provider discovery failed"));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DISCOVERY_BYTES as u64)
    {
        return Err(SsoError::bad_gateway("SSO provider discovery failed"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| SsoError::bad_gateway("SSO provider discovery failed"))?
    {
        if body.len().saturating_add(chunk.len()) > MAX_DISCOVERY_BYTES {
            return Err(SsoError::bad_gateway("SSO provider discovery failed"));
        }
        body.extend_from_slice(&chunk);
    }
    let metadata: CoreProviderMetadata = serde_json::from_slice(&body)
        .map_err(|_| SsoError::bad_gateway("SSO provider discovery failed"))?;
    if metadata.issuer() != &issuer {
        return Err(SsoError::bad_gateway(
            "SSO provider discovery returned an unexpected issuer",
        ));
    }
    validate_metadata_endpoints(&metadata, policy)?;
    let jwks = JsonWebKeySet::<CoreJsonWebKey>::fetch_async(metadata.jwks_uri(), &http)
        .await
        .map_err(|_| SsoError::bad_gateway("SSO provider discovery failed"))?;
    Ok(metadata.set_jwks(jwks))
}

fn validate_metadata_endpoints(
    metadata: &CoreProviderMetadata,
    policy: &NetworkPolicy,
) -> SsoResult<()> {
    for endpoint in [
        Some(metadata.authorization_endpoint().as_str()),
        Some(metadata.jwks_uri().as_str()),
        metadata.token_endpoint().map(|endpoint| endpoint.as_str()),
        metadata
            .userinfo_endpoint()
            .map(|endpoint| endpoint.as_str()),
    ]
    .into_iter()
    .flatten()
    {
        policy
            .validate_url(endpoint)
            .map_err(|_| SsoError::bad_gateway("SSO provider endpoint is not allowed"))?;
    }
    Ok(())
}

fn http_client(policy: &NetworkPolicy) -> SsoResult<Client> {
    ssrf::build_client(policy.clone(), Duration::from_secs(10))
        .map_err(|_| SsoError::internal("SSO HTTP client unavailable"))
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use keldstone::http::StatusCode;
    use keldstone_orgs::Role;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn connection(issuer_url: &str) -> SsoConnection {
        SsoConnection {
            id: "connection-1".to_owned(),
            organization_id: "org-1".to_owned(),
            display_name: "Identity provider".to_owned(),
            issuer_url: issuer_url.to_owned(),
            client_id: "client".to_owned(),
            redirect_uri: "https://app.example.test/auth/sso/callback".to_owned(),
            scopes: vec!["email".to_owned()],
            allowed_email_domains: Vec::new(),
            auto_join: false,
            default_role: Role::Member,
            enabled: true,
            has_client_secret: false,
            created_at: 0,
            updated_at: 0,
        }
    }

    async fn serve_metadata(listener: TcpListener, metadata: Vec<u8>) -> SocketAddr {
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut chunk).await.expect("read");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                metadata.len()
            );
            stream.write_all(response.as_bytes()).await.expect("write");
            stream.write_all(&metadata).await.expect("write");
            stream.shutdown().await.expect("shutdown");
        });
        address
    }

    #[tokio::test]
    async fn rejects_loopback_private_and_plaintext_issuers_by_default() {
        for issuer in [
            "https://127.0.0.1",
            "https://10.0.0.1",
            "https://169.254.169.254",
            "http://93.184.216.34",
        ] {
            let error = OpenIdConnectProvider::new()
                .authorization_request(&connection(issuer), "state")
                .await
                .err()
                .unwrap_or_else(|| panic!("{issuer} must be rejected"));
            assert_eq!(error.status(), StatusCode::BAD_GATEWAY, "{issuer}");
        }
    }

    #[tokio::test]
    async fn rejects_discovered_jwks_and_token_endpoints_on_private_addresses() {
        for (jwks_uri, token_endpoint) in [
            ("https://10.0.0.1/jwks", "https://93.184.216.34/token"),
            (
                "https://93.184.216.34/jwks",
                "https://169.254.169.254/token",
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let address = listener.local_addr().expect("address");
            let issuer = format!("http://{address}");
            let metadata = serde_json::to_vec(&json!({
                "issuer": issuer.clone(),
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": token_endpoint,
                "jwks_uri": jwks_uri,
                "response_types_supported": ["code"],
                "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["RS256"]
            }))
            .expect("metadata");
            let address = serve_metadata(listener, metadata).await;

            let provider = ConfiguredOpenIdConnectProvider::new()
                .allow_insecure_http(true)
                .allow_host("127.0.0.1");
            let error = provider
                .authorization_request(&connection(&format!("http://{address}")), "state")
                .await
                .expect_err("private discovered endpoint must be rejected");
            assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
        }
    }

    #[test]
    fn accepts_public_discovered_endpoints() {
        let metadata: CoreProviderMetadata = serde_json::from_value(json!({
            "issuer": "https://93.184.216.34",
            "authorization_endpoint": "https://93.184.216.34/authorize",
            "token_endpoint": "https://93.184.216.34/token",
            "userinfo_endpoint": "https://93.184.216.34/userinfo",
            "jwks_uri": "https://93.184.216.34/jwks",
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"]
        }))
        .expect("metadata");
        validate_metadata_endpoints(&metadata, &NetworkPolicy::public_only())
            .expect("public endpoints are accepted");
    }
}
