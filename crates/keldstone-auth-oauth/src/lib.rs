//! OAuth2 and OIDC authorization-code login client flows with PKCE.
//!
//! The crate returns provider identities; account linking and session issuance
//! remain in `keldstone-auth-session`. Pending state is held server-side in this
//! process with a short TTL; multi-node deployments should put the pending
//! state in a shared store. Pending-state expiry reads an injected
//! [`keldstone_clock::Clock`]; the default is [`keldstone_clock::SystemClock`]
//! (`with_clock` replaces it for deterministic tests).
//!
//! Provider endpoints (configured or discovered) require HTTPS and public
//! destinations by default, with connection-time DNS validation, no redirects,
//! and no environment proxies. Explicit local-development escapes are available
//! on [`OAuthClient`]; see its builder methods.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use keldstone_clock::{Clock, SystemClock};
use openidconnect::core::{
    CoreAuthenticationFlow, CoreClient, CoreJsonWebKey, CoreProviderMetadata,
};
use openidconnect::reqwest::Client;
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, JsonWebKeySet, Nonce,
    PkceCodeChallenge, RedirectUrl, Scope, TokenResponse,
};

mod routes;
use keldstone_http_client::egress as ssrf;
pub use routes::OAuthRouter;

const MAX_DISCOVERY_BYTES: usize = 1024 * 1024;

/// An OAuth/OIDC client failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthError {
    message: String,
}

impl OAuthError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for OAuthError {}

/// Result alias for OAuth operations.
pub type OAuthResult<T> = Result<T, OAuthError>;

/// A provider identity returned after a successful login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthIdentity {
    /// Provider registration name.
    pub provider: String,
    /// Stable provider subject.
    pub subject: String,
    /// Email address when the provider supplies one.
    pub email: Option<String>,
    /// Whether the provider marks the email as verified.
    pub email_verified: bool,
}

/// An authorization URL and state value that must be persisted by the caller.
#[derive(Debug, Clone)]
pub struct OAuthStart {
    /// Authorization URL to redirect the browser to.
    pub authorization_url: String,
    /// Opaque state value to verify on callback.
    pub state: String,
}

/// Supported provider configuration.
#[derive(Clone)]
pub enum ProviderConfig {
    /// OIDC discovery provider.
    Oidc {
        /// Issuer URL.
        issuer: String,
        /// Client id.
        client_id: String,
        /// Optional client secret.
        client_secret: Option<String>,
        /// Redirect URI registered with the provider.
        redirect_uri: String,
        /// Requested scopes beyond the required `openid`.
        scopes: Vec<String>,
    },
    /// Explicit OAuth2 endpoints (for GitHub-style providers).
    OAuth2 {
        /// Authorization endpoint.
        authorization_endpoint: String,
        /// Token endpoint.
        token_endpoint: String,
        /// User-info endpoint.
        userinfo_endpoint: String,
        /// Client id.
        client_id: String,
        /// Optional client secret.
        client_secret: Option<String>,
        /// Redirect URI registered with the provider.
        redirect_uri: String,
        /// Requested scopes.
        scopes: Vec<String>,
        /// JSON field containing a stable subject id.
        subject_field: String,
        /// Optional JSON field containing an email.
        email_field: Option<String>,
        /// Optional JSON boolean field for email verification.
        email_verified_field: Option<String>,
    },
}

#[derive(Clone)]
enum Pending {
    Oidc {
        provider: String,
        verifier: String,
        nonce: String,
    },
    OAuth2 {
        provider: String,
        verifier: String,
    },
}

/// A cloneable OAuth/OIDC client.
#[derive(Clone)]
pub struct OAuthClient {
    providers: Arc<HashMap<String, ProviderConfig>>,
    pending: Arc<Mutex<HashMap<String, (Pending, SystemTime)>>>,
    state_ttl: Duration,
    clock: Arc<dyn Clock>,
    policy: ssrf::NetworkPolicy,
}

impl std::panic::UnwindSafe for OAuthClient {}
impl std::panic::RefUnwindSafe for OAuthClient {}

impl OAuthClient {
    /// Create a client with an empty provider set and a 10-minute state TTL.
    pub fn new() -> Self {
        Self {
            providers: Arc::new(HashMap::new()),
            pending: Arc::new(Mutex::new(HashMap::new())),
            state_ttl: Duration::from_secs(600),
            clock: Arc::new(SystemClock::new()),
            policy: ssrf::NetworkPolicy::public_only(),
        }
    }

    /// Add a named provider.
    pub fn with_provider(mut self, name: impl Into<String>, config: ProviderConfig) -> Self {
        let mut providers = (*self.providers).clone();
        providers.insert(name.into(), config);
        self.providers = Arc::new(providers);
        self
    }

    /// Bound pending login state lifetime.
    pub fn with_state_ttl(mut self, ttl: Duration) -> Self {
        self.state_ttl = ttl;
        self
    }

    /// Replace the clock used for pending-state expiry and cleanup.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Allow plaintext HTTP provider endpoints (for isolated local tests only).
    ///
    /// Provider endpoints are required to use HTTPS by default, including
    /// endpoints discovered from an OIDC issuer.
    pub fn allow_insecure_provider_http(mut self, allow: bool) -> Self {
        self.policy = self.policy.allow_insecure_http(allow);
        self
    }

    /// Allow provider endpoints to resolve to private, loopback, or link-local
    /// addresses (for local development or isolated tests only).
    ///
    /// The default public-address policy rejects metadata services such as
    /// `169.254.169.254` and loopback services, preventing a configured or
    /// discovered endpoint from reaching internal infrastructure. Do not enable
    /// this for untrusted or tenant-controlled providers.
    pub fn allow_private_provider_addresses(mut self, allow: bool) -> Self {
        self.policy = self.policy.allow_private_addresses(allow);
        self
    }

    /// Permit one provider host regardless of its resolved address.
    ///
    /// Use this instead of allowing all private addresses when a specific local
    /// development IdP is needed. The exception applies to URL validation and
    /// connection-time DNS resolution.
    pub fn allow_provider_host(mut self, host: impl Into<String>) -> Self {
        self.policy = self.policy.allow_host(host);
        self
    }

    /// Begin an authorization-code + PKCE login.
    pub async fn begin(&self, provider: &str) -> OAuthResult<OAuthStart> {
        let config = self
            .providers
            .get(provider)
            .cloned()
            .ok_or_else(|| OAuthError::new("unknown OAuth provider"))?;
        self.cleanup();
        match config {
            ProviderConfig::Oidc {
                issuer,
                client_id,
                client_secret,
                redirect_uri,
                scopes,
            } => {
                let http = http_client(&self.policy)?;
                let metadata = discover_oidc(&http, &issuer, &self.policy).await?;
                let client = CoreClient::from_provider_metadata(
                    metadata,
                    ClientId::new(client_id),
                    client_secret.map(ClientSecret::new),
                )
                .set_redirect_uri(
                    RedirectUrl::new(redirect_uri)
                        .map_err(|_| OAuthError::new("invalid OIDC redirect URI"))?,
                );
                let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
                let (url, state, nonce) = client
                    .authorize_url(
                        CoreAuthenticationFlow::AuthorizationCode,
                        CsrfToken::new_random,
                        Nonce::new_random,
                    )
                    .set_pkce_challenge(challenge)
                    .add_scopes(scopes.into_iter().map(Scope::new))
                    .url();
                self.store_pending(
                    state.secret().to_owned(),
                    Pending::Oidc {
                        provider: provider.to_owned(),
                        verifier: verifier.secret().to_owned(),
                        nonce: nonce.secret().to_owned(),
                    },
                )?;
                Ok(OAuthStart {
                    authorization_url: url.to_string(),
                    state: state.secret().to_owned(),
                })
            }
            ProviderConfig::OAuth2 {
                authorization_endpoint,
                token_endpoint,
                userinfo_endpoint,
                redirect_uri,
                client_id,
                scopes,
                ..
            } => {
                let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
                let state = CsrfToken::new_random();
                let mut url = self
                    .policy
                    .validate_url(&authorization_endpoint)
                    .map_err(|_| OAuthError::new("invalid OAuth authorization endpoint"))?;
                self.policy
                    .validate_url(&token_endpoint)
                    .map_err(|_| OAuthError::new("invalid OAuth token endpoint"))?;
                self.policy
                    .validate_url(&userinfo_endpoint)
                    .map_err(|_| OAuthError::new("invalid OAuth user-info endpoint"))?;
                {
                    let mut pairs = url.query_pairs_mut();
                    pairs
                        .append_pair("response_type", "code")
                        .append_pair("client_id", &client_id)
                        .append_pair("redirect_uri", &redirect_uri)
                        .append_pair("state", state.secret())
                        .append_pair("code_challenge", challenge.as_str())
                        .append_pair("code_challenge_method", challenge.method().as_str());
                    if !scopes.is_empty() {
                        pairs.append_pair("scope", &scopes.join(" "));
                    }
                }
                self.store_pending(
                    state.secret().to_owned(),
                    Pending::OAuth2 {
                        provider: provider.to_owned(),
                        verifier: verifier.secret().to_owned(),
                    },
                )?;
                Ok(OAuthStart {
                    authorization_url: url.to_string(),
                    state: state.secret().to_owned(),
                })
            }
        }
    }

    /// Complete a callback and return a provider identity.
    pub async fn complete(
        &self,
        provider: &str,
        code: &str,
        state: &str,
    ) -> OAuthResult<OAuthIdentity> {
        self.cleanup();
        let (pending, _) = self
            .pending
            .lock()
            .map_err(|_| OAuthError::new("OAuth state lock poisoned"))?
            .remove(state)
            .ok_or_else(|| OAuthError::new("OAuth state is invalid or expired"))?;
        let config = self
            .providers
            .get(provider)
            .cloned()
            .ok_or_else(|| OAuthError::new("unknown OAuth provider"))?;
        match (config, pending) {
            (
                ProviderConfig::Oidc {
                    issuer,
                    client_id,
                    client_secret,
                    redirect_uri,
                    scopes: _,
                },
                Pending::Oidc {
                    provider: pending_provider,
                    verifier,
                    nonce,
                },
            ) => {
                if pending_provider != provider {
                    return Err(OAuthError::new("OAuth state provider mismatch"));
                }
                let http = http_client(&self.policy)?;
                let metadata = discover_oidc(&http, &issuer, &self.policy).await?;
                let client = CoreClient::from_provider_metadata(
                    metadata,
                    ClientId::new(client_id),
                    client_secret.map(ClientSecret::new),
                )
                .set_redirect_uri(
                    RedirectUrl::new(redirect_uri)
                        .map_err(|_| OAuthError::new("invalid OIDC redirect URI"))?,
                );
                let token_response = client
                    .exchange_code(AuthorizationCode::new(code.to_owned()))
                    .map_err(|_| OAuthError::new("OIDC token exchange failed"))?
                    .set_pkce_verifier(openidconnect::PkceCodeVerifier::new(verifier))
                    .request_async(&http)
                    .await
                    .map_err(|_| OAuthError::new("OIDC token exchange failed"))?;
                let id_token = token_response
                    .id_token()
                    .ok_or_else(|| OAuthError::new("OIDC provider returned no ID token"))?;
                let verifier = client.id_token_verifier();
                let claims = id_token
                    .claims(&verifier, &Nonce::new(nonce))
                    .map_err(|_| OAuthError::new("OIDC ID token verification failed"))?;
                Ok(OAuthIdentity {
                    provider: provider.to_owned(),
                    subject: claims.subject().to_string(),
                    email: claims.email().map(|email| email.to_string()),
                    email_verified: claims.email_verified().unwrap_or(false),
                })
            }
            (
                ProviderConfig::OAuth2 {
                    token_endpoint,
                    userinfo_endpoint,
                    client_id,
                    client_secret,
                    redirect_uri,
                    subject_field,
                    email_field,
                    email_verified_field,
                    ..
                },
                Pending::OAuth2 {
                    provider: pending_provider,
                    verifier,
                },
            ) => {
                if pending_provider != provider {
                    return Err(OAuthError::new("OAuth state provider mismatch"));
                }
                self.policy
                    .validate_url(&token_endpoint)
                    .map_err(|_| OAuthError::new("invalid OAuth token endpoint"))?;
                self.policy
                    .validate_url(&userinfo_endpoint)
                    .map_err(|_| OAuthError::new("invalid OAuth user-info endpoint"))?;
                let http = http_client(&self.policy)?;
                let mut form = vec![
                    ("grant_type", "authorization_code".to_owned()),
                    ("code", code.to_owned()),
                    ("redirect_uri", redirect_uri),
                    ("client_id", client_id),
                    ("code_verifier", verifier),
                ];
                if let Some(secret) = client_secret {
                    form.push(("client_secret", secret));
                }
                let token_body = http
                    .post(token_endpoint)
                    .form(&form)
                    .send()
                    .await
                    .map_err(|_| OAuthError::new("OAuth token request failed"))?
                    .error_for_status()
                    .map_err(|_| OAuthError::new("OAuth token endpoint rejected the code"))?
                    .text()
                    .await
                    .map_err(|_| OAuthError::new("OAuth token response was invalid"))?;
                let token: serde_json::Value = serde_json::from_str(&token_body)
                    .map_err(|_| OAuthError::new("OAuth token response was invalid"))?;
                let access_token = token
                    .get("access_token")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| OAuthError::new("OAuth token response had no access token"))?;
                let userinfo_body = http
                    .get(userinfo_endpoint)
                    .bearer_auth(access_token)
                    .send()
                    .await
                    .map_err(|_| OAuthError::new("OAuth user-info request failed"))?
                    .error_for_status()
                    .map_err(|_| OAuthError::new("OAuth user-info endpoint rejected the token"))?
                    .text()
                    .await
                    .map_err(|_| OAuthError::new("OAuth user-info response was invalid"))?;
                let userinfo: serde_json::Value = serde_json::from_str(&userinfo_body)
                    .map_err(|_| OAuthError::new("OAuth user-info response was invalid"))?;
                let subject = userinfo
                    .get(&subject_field)
                    .and_then(json_scalar_string)
                    .ok_or_else(|| OAuthError::new("OAuth user-info response had no subject"))?;
                let email = email_field
                    .as_deref()
                    .and_then(|field| userinfo.get(field))
                    .and_then(json_scalar_string);
                let email_verified = email_verified_field
                    .as_deref()
                    .and_then(|field| userinfo.get(field))
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                Ok(OAuthIdentity {
                    provider: provider.to_owned(),
                    subject,
                    email,
                    email_verified,
                })
            }
            _ => Err(OAuthError::new("OAuth provider/state type mismatch")),
        }
    }

    fn store_pending(&self, state: String, pending: Pending) -> OAuthResult<()> {
        let mut guard = self
            .pending
            .lock()
            .map_err(|_| OAuthError::new("OAuth state lock poisoned"))?;
        if guard.len() >= 10_000 {
            return Err(OAuthError::new("too many pending OAuth logins"));
        }
        guard.insert(state, (pending, self.clock.now() + self.state_ttl));
        Ok(())
    }

    fn cleanup(&self) {
        if let Ok(mut guard) = self.pending.lock() {
            let now = self.clock.now();
            guard.retain(|_, (_, expires)| *expires > now);
        }
    }
}

impl Default for OAuthClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderConfig {
    /// Convenience constructor for a GitHub OAuth app using public email.
    pub fn github(
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
        redirect_uri: impl Into<String>,
    ) -> Self {
        Self::OAuth2 {
            authorization_endpoint: "https://github.com/login/oauth/authorize".to_owned(),
            token_endpoint: "https://github.com/login/oauth/access_token".to_owned(),
            userinfo_endpoint: "https://api.github.com/user".to_owned(),
            client_id: client_id.into(),
            client_secret: Some(client_secret.into()),
            redirect_uri: redirect_uri.into(),
            scopes: vec!["read:user".to_owned(), "user:email".to_owned()],
            subject_field: "id".to_owned(),
            email_field: Some("email".to_owned()),
            email_verified_field: None,
        }
    }

    /// Convenience constructor for an OIDC provider with email/profile scopes.
    pub fn oidc(
        issuer: impl Into<String>,
        client_id: impl Into<String>,
        client_secret: Option<impl Into<String>>,
        redirect_uri: impl Into<String>,
    ) -> Self {
        Self::Oidc {
            issuer: issuer.into(),
            client_id: client_id.into(),
            client_secret: client_secret.map(Into::into),
            redirect_uri: redirect_uri.into(),
            scopes: vec!["email".to_owned(), "profile".to_owned()],
        }
    }
}

fn http_client(policy: &ssrf::NetworkPolicy) -> OAuthResult<Client> {
    ssrf::build_client(policy.clone(), Duration::from_secs(10))
        .map_err(|_| OAuthError::new("could not build OAuth HTTP client"))
}

async fn discover_oidc(
    http: &Client,
    issuer_raw: &str,
    policy: &ssrf::NetworkPolicy,
) -> OAuthResult<CoreProviderMetadata> {
    let issuer = IssuerUrl::new(issuer_raw.to_owned())
        .map_err(|_| OAuthError::new("invalid OIDC issuer"))?;
    policy
        .validate_url(issuer.as_str())
        .map_err(|_| OAuthError::new("invalid OIDC issuer"))?;
    let discovery_url = issuer
        .join(".well-known/openid-configuration")
        .map_err(|_| OAuthError::new("invalid OIDC issuer"))?;
    policy
        .validate_url(discovery_url.as_str())
        .map_err(|_| OAuthError::new("OIDC discovery failed"))?;
    let mut response = http
        .get(discovery_url)
        .send()
        .await
        .map_err(|_| OAuthError::new("OIDC discovery failed"))?;
    if response.status() != openidconnect::reqwest::StatusCode::OK {
        return Err(OAuthError::new("OIDC discovery failed"));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DISCOVERY_BYTES as u64)
    {
        return Err(OAuthError::new("OIDC discovery failed"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| OAuthError::new("OIDC discovery failed"))?
    {
        if body.len().saturating_add(chunk.len()) > MAX_DISCOVERY_BYTES {
            return Err(OAuthError::new("OIDC discovery failed"));
        }
        body.extend_from_slice(&chunk);
    }
    let metadata: CoreProviderMetadata =
        serde_json::from_slice(&body).map_err(|_| OAuthError::new("OIDC discovery failed"))?;
    if metadata.issuer() != &issuer {
        return Err(OAuthError::new(
            "OIDC discovery returned an unexpected issuer",
        ));
    }
    validate_metadata_endpoints(&metadata, policy)?;
    let jwks = JsonWebKeySet::<CoreJsonWebKey>::fetch_async(metadata.jwks_uri(), http)
        .await
        .map_err(|_| OAuthError::new("OIDC discovery failed"))?;
    Ok(metadata.set_jwks(jwks))
}

fn validate_metadata_endpoints(
    metadata: &CoreProviderMetadata,
    policy: &ssrf::NetworkPolicy,
) -> OAuthResult<()> {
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
            .map_err(|_| OAuthError::new("OIDC provider endpoint is not allowed"))?;
    }
    Ok(())
}

fn json_scalar_string(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(value) => Some(value.clone()),
        serde_json::Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use keldstone_clock::ManualClock;
    use openidconnect::url::Url;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn oauth2_begin_builds_pkce_url_and_rejects_unknown_state() {
        let client = OAuthClient::new().with_provider(
            "example",
            ProviderConfig::OAuth2 {
                authorization_endpoint: "https://auth.example.test/authorize".to_owned(),
                token_endpoint: "https://auth.example.test/token".to_owned(),
                userinfo_endpoint: "https://auth.example.test/userinfo".to_owned(),
                client_id: "client".to_owned(),
                client_secret: Some("secret".to_owned()),
                redirect_uri: "https://app.example.test/callback".to_owned(),
                scopes: vec!["email".to_owned()],
                subject_field: "id".to_owned(),
                email_field: Some("email".to_owned()),
                email_verified_field: None,
            },
        );
        let start = client.begin("example").await.expect("begin");
        let url = Url::parse(&start.authorization_url).expect("url");
        let query: HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(query.get("response_type").map(|v| v.as_ref()), Some("code"));
        assert_eq!(
            query.get("code_challenge_method").map(|v| v.as_ref()),
            Some("S256")
        );
        assert_eq!(
            query.get("state").map(|v| v.as_ref()),
            Some(start.state.as_str())
        );
        assert!(query.contains_key("code_challenge"));
        assert!(
            client
                .complete("example", "code", "unknown-state")
                .await
                .is_err()
        );
    }

    #[test]
    fn github_preset_uses_public_email_mapping() {
        let config = ProviderConfig::github("id", "secret", "https://app.example.test/cb");
        match config {
            ProviderConfig::OAuth2 {
                subject_field,
                email_field,
                ..
            } => {
                assert_eq!(subject_field, "id");
                assert_eq!(email_field.as_deref(), Some("email"));
            }
            _ => panic!("expected OAuth2 config"),
        }
    }

    async fn serve_oauth_mock(listener: TcpListener) {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut request = vec![0_u8; 8192];
            let read = socket.read(&mut request).await.expect("read");
            let request = String::from_utf8_lossy(&request[..read]);
            let body = if request.starts_with("POST /token") {
                r#"{"access_token":"token-1","token_type":"Bearer"}"#
            } else {
                r#"{"id":42,"email":"bob@example.com"}"#
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.expect("write");
        }
    }

    #[tokio::test]
    async fn oauth2_complete_exchanges_code_and_fetches_userinfo_from_mock_provider() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = tokio::spawn(serve_oauth_mock(listener));
        let client = OAuthClient::new()
            .allow_insecure_provider_http(true)
            .allow_provider_host("127.0.0.1")
            .with_provider(
                "mock",
                ProviderConfig::OAuth2 {
                    authorization_endpoint: "http://127.0.0.1/authorize".to_owned(),
                    token_endpoint: format!("http://127.0.0.1:{port}/token"),
                    userinfo_endpoint: format!("http://127.0.0.1:{port}/userinfo"),
                    client_id: "client".to_owned(),
                    client_secret: Some("secret".to_owned()),
                    redirect_uri: "http://127.0.0.1/callback".to_owned(),
                    scopes: Vec::new(),
                    subject_field: "id".to_owned(),
                    email_field: Some("email".to_owned()),
                    email_verified_field: None,
                },
            );
        let start = client.begin("mock").await.expect("begin");
        let identity = client
            .complete("mock", "code-1", &start.state)
            .await
            .expect("complete");
        assert_eq!(identity.subject, "42");
        assert_eq!(identity.email.as_deref(), Some("bob@example.com"));
        server.await.expect("server task");
    }

    #[tokio::test]
    async fn pending_state_expiry_uses_the_injected_clock() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = tokio::spawn(serve_oauth_mock(listener));
        let clock = Arc::new(ManualClock::unix_epoch());
        let client = OAuthClient::new()
            .allow_insecure_provider_http(true)
            .allow_provider_host("127.0.0.1")
            .with_clock(clock.clone())
            .with_state_ttl(Duration::from_secs(60))
            .with_provider(
                "mock",
                ProviderConfig::OAuth2 {
                    authorization_endpoint: "http://127.0.0.1/authorize".to_owned(),
                    token_endpoint: format!("http://127.0.0.1:{port}/token"),
                    userinfo_endpoint: format!("http://127.0.0.1:{port}/userinfo"),
                    client_id: "client".to_owned(),
                    client_secret: Some("secret".to_owned()),
                    redirect_uri: "http://127.0.0.1/callback".to_owned(),
                    scopes: Vec::new(),
                    subject_field: "id".to_owned(),
                    email_field: Some("email".to_owned()),
                    email_verified_field: None,
                },
            );

        // A system-clock cleanup would treat epoch+60s as long expired and
        // reject this state; the injected clock keeps it live.
        let start = client.begin("mock").await.expect("begin");
        let identity = client
            .complete("mock", "code-1", &start.state)
            .await
            .expect("complete at the injected epoch");
        assert_eq!(identity.subject, "42");

        let expired = client.begin("mock").await.expect("second begin");
        clock.advance(Duration::from_secs(60));
        let error = client
            .complete("mock", "code-2", &expired.state)
            .await
            .expect_err("state must expire at the injected TTL");
        assert!(error.to_string().contains("expired"));
        server.await.expect("server task");
    }

    fn oauth2_config(
        authorization_endpoint: &str,
        token_endpoint: &str,
        userinfo_endpoint: &str,
    ) -> ProviderConfig {
        ProviderConfig::OAuth2 {
            authorization_endpoint: authorization_endpoint.to_owned(),
            token_endpoint: token_endpoint.to_owned(),
            userinfo_endpoint: userinfo_endpoint.to_owned(),
            client_id: "client".to_owned(),
            client_secret: Some("secret".to_owned()),
            redirect_uri: "https://app.example.test/callback".to_owned(),
            scopes: Vec::new(),
            subject_field: "id".to_owned(),
            email_field: Some("email".to_owned()),
            email_verified_field: None,
        }
    }

    #[tokio::test]
    async fn provider_endpoints_require_https_and_public_addresses_by_default() {
        let oidc = OAuthClient::new().with_provider(
            "oidc",
            ProviderConfig::oidc(
                "https://127.0.0.1",
                "client",
                None::<String>,
                "https://app.example.test/callback",
            ),
        );
        assert!(oidc.begin("oidc").await.is_err());

        let http_authorization = OAuthClient::new().with_provider(
            "provider",
            oauth2_config(
                "http://127.0.0.1/authorize",
                "https://auth.example.test/token",
                "https://api.example.test/userinfo",
            ),
        );
        assert!(http_authorization.begin("provider").await.is_err());

        let private_token = OAuthClient::new().with_provider(
            "provider",
            oauth2_config(
                "https://auth.example.test/authorize",
                "https://10.0.0.1/token",
                "https://api.example.test/userinfo",
            ),
        );
        assert!(private_token.begin("provider").await.is_err());

        let public = OAuthClient::new().with_provider(
            "provider",
            oauth2_config(
                "https://auth.example.test/authorize",
                "https://auth.example.test/token",
                "https://api.example.test/userinfo",
            ),
        );
        assert!(public.begin("provider").await.is_ok());

        let local = OAuthClient::new()
            .allow_insecure_provider_http(true)
            .allow_provider_host("127.0.0.1")
            .with_provider(
                "local",
                oauth2_config(
                    "http://127.0.0.1:8080/authorize",
                    "http://127.0.0.1:8080/token",
                    "http://127.0.0.1:8080/userinfo",
                ),
            );
        assert!(local.begin("local").await.is_ok());
    }

    #[tokio::test]
    async fn oidc_discovery_rejects_private_metadata_endpoints() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("addr");
        let issuer = format!("http://{address}");
        let metadata = serde_json::to_vec(&serde_json::json!({
            "issuer": issuer.clone(),
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": "https://10.0.0.2/token",
            "jwks_uri": "https://169.254.169.254/jwks",
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"]
        }))
        .expect("metadata");
        let server = tokio::spawn(async move {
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

        let client = OAuthClient::new()
            .allow_insecure_provider_http(true)
            .allow_provider_host("127.0.0.1")
            .with_provider(
                "oidc",
                ProviderConfig::oidc(
                    issuer,
                    "client",
                    None::<String>,
                    "https://app.example.test/callback",
                ),
            );
        assert!(client.begin("oidc").await.is_err());
        server.await.expect("server task");
    }
}
