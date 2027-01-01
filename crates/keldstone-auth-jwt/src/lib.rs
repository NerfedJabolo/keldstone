//! JWT and JWKS verification middleware for Keldstone.
//!
//! Signature, algorithm, expiry, issuer, and audience validation are performed
//! by the maintained `jsonwebtoken` crate. Remote JWKS documents are fetched
//! with `reqwest` over rustls and cached with a hard size limit. Remote JWKS
//! and OIDC issuer/discovery endpoints require HTTPS and public destinations by
//! default, with connection-time DNS validation, no redirects, and no
//! environment proxies; see the configuration builder methods for narrow local
//! test escapes.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use http::StatusCode;
use http::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, WWW_AUTHENTICATE};
use jsonwebtoken::jwk::{Jwk, JwkSet, KeyAlgorithm, PublicKeyUse};
use jsonwebtoken::{Algorithm, DecodingKey, Header, Validation, decode, decode_header};
use keldstone::authorization::Principal;
use keldstone::{Middleware, NextHttp, ProblemDetails, RequestContext, ResponseFuture};
use serde_json::{Map, Value};
use tokio::sync::{Mutex, RwLock};

pub use jsonwebtoken;

#[cfg(feature = "oidc")]
mod oidc;
use keldstone_http_client::egress as ssrf;
#[cfg(feature = "oidc")]
pub use oidc::{OidcConfig, OidcVerifier};

const DEFAULT_MAX_TOKEN_BYTES: usize = 16 * 1024;
const DEFAULT_MAX_JWKS_BYTES: usize = 512 * 1024;
const DEFAULT_JWKS_CACHE_TTL: Duration = Duration::from_secs(300);
const DEFAULT_JWKS_REFRESH_COOLDOWN: Duration = Duration::from_secs(30);
const DEFAULT_FETCH_TIMEOUT: Duration = Duration::from_secs(5);

/// A JWKS source.
#[derive(Debug, Clone)]
pub enum JwksSource {
    /// A static key set loaded by the application.
    Static(JwkSet),
    /// A remote JWKS URL fetched with `reqwest`.
    Remote {
        /// The JWKS endpoint URL.
        url: String,
    },
}

/// JWT verification configuration.
#[derive(Debug, Clone)]
pub struct JwtConfig {
    jwks: JwksSource,
    allowed_algorithms: Vec<Algorithm>,
    issuers: Vec<String>,
    audiences: Vec<String>,
    leeway: Duration,
    max_token_bytes: usize,
    roles_claim: String,
    scopes_claim: String,
    jwks_cache_ttl: Duration,
    jwks_refresh_cooldown: Duration,
    fetch_timeout: Duration,
    max_jwks_bytes: usize,
    allow_insecure_jwks_http: bool,
    allow_private_jwks_addresses: bool,
    jwks_hosts: Vec<String>,
}

impl JwtConfig {
    /// Create a configuration with safe asymmetric algorithm defaults.
    pub fn new(jwks: JwksSource) -> Self {
        Self {
            jwks,
            allowed_algorithms: vec![Algorithm::RS256, Algorithm::ES256, Algorithm::EdDSA],
            issuers: Vec::new(),
            audiences: Vec::new(),
            leeway: Duration::from_secs(30),
            max_token_bytes: DEFAULT_MAX_TOKEN_BYTES,
            roles_claim: "roles".to_owned(),
            scopes_claim: "scope".to_owned(),
            jwks_cache_ttl: DEFAULT_JWKS_CACHE_TTL,
            jwks_refresh_cooldown: DEFAULT_JWKS_REFRESH_COOLDOWN,
            fetch_timeout: DEFAULT_FETCH_TIMEOUT,
            max_jwks_bytes: DEFAULT_MAX_JWKS_BYTES,
            allow_insecure_jwks_http: false,
            allow_private_jwks_addresses: false,
            jwks_hosts: Vec::new(),
        }
    }

    /// Allow only the listed signature algorithms.
    pub fn allowed_algorithms<I>(mut self, algorithms: I) -> Self
    where
        I: IntoIterator<Item = Algorithm>,
    {
        self.allowed_algorithms = algorithms.into_iter().collect();
        self
    }

    /// Require an issuer claim matching one of these values.
    pub fn issuer(mut self, issuer: impl Into<String>) -> Self {
        self.issuers.push(issuer.into());
        self
    }

    /// Require an audience claim matching one of these values.
    pub fn audience(mut self, audience: impl Into<String>) -> Self {
        self.audiences.push(audience.into());
        self
    }

    /// Set allowed clock skew for expiry and not-before checks.
    pub fn leeway(mut self, leeway: Duration) -> Self {
        self.leeway = leeway;
        self
    }

    /// Bound the accepted compact JWT size.
    pub fn max_token_bytes(mut self, bytes: usize) -> Self {
        self.max_token_bytes = bytes.max(1);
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

    /// Set the maximum JWKS cache lifetime.
    pub fn jwks_cache_ttl(mut self, ttl: Duration) -> Self {
        self.jwks_cache_ttl = ttl;
        self
    }

    /// Set the minimum interval between unknown-kid JWKS refreshes.
    pub fn jwks_refresh_cooldown(mut self, cooldown: Duration) -> Self {
        self.jwks_refresh_cooldown = cooldown;
        self
    }

    /// Set the remote JWKS request timeout.
    pub fn fetch_timeout(mut self, timeout: Duration) -> Self {
        self.fetch_timeout = timeout;
        self
    }

    /// Bound the remote JWKS response size.
    pub fn max_jwks_bytes(mut self, bytes: usize) -> Self {
        self.max_jwks_bytes = bytes.max(1);
        self
    }

    /// Allow plaintext HTTP for remote JWKS (for isolated tests only).
    pub fn allow_insecure_jwks_http(mut self, allow: bool) -> Self {
        self.allow_insecure_jwks_http = allow;
        self
    }

    /// Allow the remote JWKS host to resolve to private, loopback, or
    /// link-local addresses (for isolated tests only).
    ///
    /// The default public-address policy rejects metadata destinations such as
    /// `169.254.169.254` and loopback services. Keep this disabled for
    /// tenant-controlled or otherwise untrusted JWKS URLs.
    pub fn allow_private_jwks_addresses(mut self, allow: bool) -> Self {
        self.allow_private_jwks_addresses = allow;
        self
    }

    /// Permit one JWKS host regardless of the address it resolves to.
    ///
    /// The exception applies to both URL validation and connection-time DNS
    /// resolution, and is intended for a specific local development IdP. Keep
    /// the list narrow.
    pub fn allow_jwks_host(mut self, host: impl Into<String>) -> Self {
        self.jwks_hosts.push(host.into());
        self
    }

    fn jwks_policy(&self) -> ssrf::NetworkPolicy {
        let mut policy = ssrf::NetworkPolicy::public_only()
            .allow_insecure_http(self.allow_insecure_jwks_http)
            .allow_private_addresses(self.allow_private_jwks_addresses);
        for host in &self.jwks_hosts {
            policy = policy.allow_host(host.clone());
        }
        policy
    }
}

/// JWT verification failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JwtError {
    /// The verifier configuration is invalid.
    InvalidConfiguration(String),
    /// The token is malformed or failed validation.
    InvalidToken,
    /// The token exceeds the configured size bound.
    TokenTooLarge,
    /// The token uses an algorithm outside the allowlist.
    UnsupportedAlgorithm,
    /// No compatible signing key is available.
    MissingKey,
    /// The remote JWKS could not be fetched or parsed.
    JwksUnavailable,
}

impl std::fmt::Display for JwtError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidConfiguration(message) => message.as_str(),
            Self::InvalidToken => "JWT validation failed",
            Self::TokenTooLarge => "JWT exceeds the configured size bound",
            Self::UnsupportedAlgorithm => "JWT algorithm is not allowed",
            Self::MissingKey => "no compatible JWT signing key was found",
            Self::JwksUnavailable => "JWT key set is unavailable",
        })
    }
}

impl std::error::Error for JwtError {}

/// A verified JWT and its mapped principal claims.
#[derive(Debug, Clone)]
pub struct VerifiedJwt {
    /// Verified JOSE header.
    pub header: Header,
    /// Verified claims object.
    pub claims: Value,
    /// Subject claim.
    pub subject: Option<String>,
    /// Issuer claim.
    pub issuer: Option<String>,
    /// Mapped roles.
    pub roles: Vec<String>,
    /// Mapped scopes.
    pub scopes: Vec<String>,
}

impl VerifiedJwt {
    /// Build a trusted principal for authorization and idempotency scope.
    pub fn principal(&self) -> Principal {
        let claims = match &self.claims {
            Value::Object(claims) => claims.clone(),
            _ => Map::new(),
        };
        Principal {
            subject: self.subject.clone().unwrap_or_default(),
            issuer: self.issuer.clone(),
            roles: self.roles.clone(),
            scopes: self.scopes.clone(),
            claims,
        }
    }
}

/// A source of verified bearer tokens for [`JwtAuthentication`].
///
/// Implementations may validate JWTs locally or delegate to an OIDC provider;
/// the middleware only depends on the verified result.
pub trait TokenVerifier: Send + Sync + 'static {
    /// Verify a compact token and map its principal claims.
    fn verify<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedJwt, JwtError>> + Send + 'a>>;
}

impl TokenVerifier for JwtVerifier {
    fn verify<'a>(
        &'a self,
        token: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<VerifiedJwt, JwtError>> + Send + 'a>> {
        Box::pin(async move { JwtVerifier::verify(self, token).await })
    }
}

struct CachedJwks {
    set: JwkSet,
    fetched_at: Instant,
    expires_at: Instant,
}

enum RuntimeJwks {
    Static(JwkSet),
    Remote {
        url: String,
        client: reqwest::Client,
        cache: RwLock<Option<CachedJwks>>,
        fetch_lock: Mutex<()>,
    },
}

struct JwtVerifierInner {
    config: JwtConfig,
    jwks: RuntimeJwks,
}

/// A configured JWT verifier.
#[derive(Clone)]
pub struct JwtVerifier {
    inner: Arc<JwtVerifierInner>,
}

impl JwtVerifier {
    /// Build a verifier, validating its configuration.
    pub fn new(config: JwtConfig) -> Result<Self, JwtError> {
        if config.allowed_algorithms.is_empty() {
            return Err(JwtError::InvalidConfiguration(
                "at least one JWT algorithm must be allowed".to_owned(),
            ));
        }
        if config.allowed_algorithms.contains(&Algorithm::HS256)
            || config.allowed_algorithms.contains(&Algorithm::HS384)
            || config.allowed_algorithms.contains(&Algorithm::HS512)
        {
            // Shared-secret algorithms are not sourced from this JWKS verifier.
            return Err(JwtError::InvalidConfiguration(
                "HMAC JWT algorithms are not supported by the JWKS verifier".to_owned(),
            ));
        }
        let jwks = match &config.jwks {
            JwksSource::Static(set) => RuntimeJwks::Static(set.clone()),
            JwksSource::Remote { url } => {
                let policy = config.jwks_policy();
                policy.validate_url(url).map_err(|error| {
                    JwtError::InvalidConfiguration(match error {
                        ssrf::EgressError::InsecureScheme => "JWKS URLs must use HTTPS".to_owned(),
                        ssrf::EgressError::BlockedAddress => {
                            "JWKS URLs must use a public address".to_owned()
                        }
                        _ => "invalid JWKS URL".to_owned(),
                    })
                })?;
                let client = ssrf::build_client(policy, config.fetch_timeout).map_err(|_| {
                    JwtError::InvalidConfiguration(
                        "failed to build the JWKS HTTP client".to_owned(),
                    )
                })?;
                RuntimeJwks::Remote {
                    url: url.clone(),
                    client,
                    cache: RwLock::new(None),
                    fetch_lock: Mutex::new(()),
                }
            }
        };
        Ok(Self {
            inner: Arc::new(JwtVerifierInner { config, jwks }),
        })
    }

    /// Verify a compact JWT.
    pub async fn verify(&self, token: &str) -> Result<VerifiedJwt, JwtError> {
        if token.len() > self.inner.config.max_token_bytes {
            return Err(JwtError::TokenTooLarge);
        }
        let header = decode_header(token.as_bytes()).map_err(|_| JwtError::InvalidToken)?;
        if !self.inner.config.allowed_algorithms.contains(&header.alg) {
            return Err(JwtError::UnsupportedAlgorithm);
        }
        if header.jwk.is_some() || header.jku.is_some() {
            return Err(JwtError::InvalidToken);
        }

        let set = self.keys(false).await?;
        let mut candidates = compatible_keys(&set, &header);
        let refreshed;
        if candidates.is_empty() {
            if matches!(self.inner.jwks, RuntimeJwks::Remote { .. }) {
                refreshed = self.keys(true).await?;
                candidates = compatible_keys(&refreshed, &header);
                if candidates.is_empty() {
                    return Err(JwtError::MissingKey);
                }
            } else {
                return Err(JwtError::MissingKey);
            }
        }

        let validation = self.validation(header.alg);
        let mut last_error = None;
        for jwk in candidates {
            let Ok(key) = DecodingKey::from_jwk(jwk) else {
                continue;
            };
            match decode::<Value>(token, &key, &validation) {
                Ok(data) => {
                    let Value::Object(claims) = data.claims else {
                        return Err(JwtError::InvalidToken);
                    };
                    let subject = claims.get("sub").and_then(Value::as_str).map(str::to_owned);
                    let issuer = claims.get("iss").and_then(Value::as_str).map(str::to_owned);
                    let roles =
                        claim_values(claims.get(&self.inner.config.roles_claim), ClaimKind::Roles);
                    let scopes = claim_values(
                        claims.get(&self.inner.config.scopes_claim),
                        ClaimKind::Scopes,
                    );
                    return Ok(VerifiedJwt {
                        header: data.header,
                        claims: Value::Object(claims),
                        subject,
                        issuer,
                        roles,
                        scopes,
                    });
                }
                Err(error) => last_error = Some(error),
            }
        }
        let _ = last_error;
        Err(JwtError::InvalidToken)
    }

    fn validation(&self, algorithm: Algorithm) -> Validation {
        let config = &self.inner.config;
        let mut validation = Validation::new(algorithm);
        validation.leeway = config.leeway.as_secs();
        validation.validate_exp = true;
        validation.validate_nbf = true;
        validation.validate_aud = !config.audiences.is_empty();
        if !config.audiences.is_empty() {
            validation.set_audience(&config.audiences);
        }
        if !config.issuers.is_empty() {
            validation.set_issuer(&config.issuers);
        }
        let mut required = vec!["exp"];
        if !config.issuers.is_empty() {
            required.push("iss");
        }
        if !config.audiences.is_empty() {
            required.push("aud");
        }
        validation.set_required_spec_claims(&required);
        validation
    }

    async fn keys(&self, force_refresh: bool) -> Result<JwkSet, JwtError> {
        match &self.inner.jwks {
            RuntimeJwks::Static(set) => Ok(set.clone()),
            RuntimeJwks::Remote {
                url,
                client,
                cache,
                fetch_lock,
            } => {
                if !force_refresh
                    && let Some(cached) = cache.read().await.as_ref()
                    && cached.expires_at > Instant::now()
                {
                    return Ok(cached.set.clone());
                }
                let _guard = fetch_lock.lock().await;
                if let Some(cached) = cache.read().await.as_ref() {
                    let now = Instant::now();
                    if cached.expires_at > now
                        && (!force_refresh
                            || now.duration_since(cached.fetched_at)
                                < self.inner.config.jwks_refresh_cooldown)
                    {
                        return Ok(cached.set.clone());
                    }
                }
                let mut response = client
                    .get(url)
                    .send()
                    .await
                    .map_err(|_| JwtError::JwksUnavailable)?;
                if !response.status().is_success() {
                    return Err(JwtError::JwksUnavailable);
                }
                if let Some(length) = response.content_length()
                    && length > self.inner.config.max_jwks_bytes as u64
                {
                    return Err(JwtError::JwksUnavailable);
                }
                let cache_ttl =
                    jwks_cache_ttl(response.headers(), self.inner.config.jwks_cache_ttl);
                let mut body = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| JwtError::JwksUnavailable)?
                {
                    if body.len().saturating_add(chunk.len()) > self.inner.config.max_jwks_bytes {
                        return Err(JwtError::JwksUnavailable);
                    }
                    body.extend_from_slice(&chunk);
                }
                let set = serde_json::from_slice::<JwkSet>(&body)
                    .map_err(|_| JwtError::JwksUnavailable)?;
                let now = Instant::now();
                *cache.write().await = Some(CachedJwks {
                    set: set.clone(),
                    fetched_at: now,
                    expires_at: now + cache_ttl,
                });
                Ok(set)
            }
        }
    }
}

fn compatible_keys<'a>(set: &'a JwkSet, header: &Header) -> Vec<&'a Jwk> {
    set.keys
        .iter()
        .filter(|jwk| {
            if let Some(use_) = &jwk.common.public_key_use
                && !matches!(use_, PublicKeyUse::Signature)
            {
                return false;
            }
            if let Some(key_algorithm) = jwk.common.key_algorithm
                && key_algorithm != KeyAlgorithm::from(header.alg)
            {
                return false;
            }
            match &header.kid {
                Some(kid) => jwk.common.key_id.as_deref() == Some(kid.as_str()),
                None => true,
            }
        })
        .collect()
}

fn jwks_cache_ttl(headers: &reqwest::header::HeaderMap, default: Duration) -> Duration {
    let Some(value) = headers
        .get(reqwest::header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
    else {
        return default;
    };
    let mut ttl = default;
    for directive in value.split(',') {
        let directive = directive.trim();
        if directive.eq_ignore_ascii_case("no-store") {
            return Duration::ZERO;
        }
        if let Some(value) = directive
            .strip_prefix("max-age=")
            .and_then(|value| value.trim().parse::<u64>().ok())
        {
            ttl = ttl.min(Duration::from_secs(value));
        }
    }
    ttl
}

#[derive(Clone, Copy)]
pub(crate) enum ClaimKind {
    Roles,
    Scopes,
}

pub(crate) fn claim_values(value: Option<&Value>, kind: ClaimKind) -> Vec<String> {
    let Some(value) = value else {
        return Vec::new();
    };
    match value {
        Value::Array(values) => values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Value::String(value) => match kind {
            ClaimKind::Scopes => value.split_whitespace().map(str::to_owned).collect(),
            ClaimKind::Roles => value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect(),
        },
        _ => Vec::new(),
    }
}

/// Middleware that verifies Bearer tokens and installs a trusted principal.
pub struct JwtAuthentication {
    verifier: Arc<dyn TokenVerifier>,
    required: bool,
}

impl JwtAuthentication {
    /// Require a valid Bearer token on every request.
    pub fn new(verifier: JwtVerifier) -> Self {
        Self::from_verifier(verifier)
    }

    /// Require a valid Bearer token using any [`TokenVerifier`].
    pub fn from_verifier<V>(verifier: V) -> Self
    where
        V: TokenVerifier,
    {
        Self {
            verifier: Arc::new(verifier),
            required: true,
        }
    }

    /// Allow requests without an Authorization header.
    ///
    /// A present but invalid token is still rejected. Use an authorization
    /// guard for protected routes.
    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }
}

impl<S> Middleware<S> for JwtAuthentication
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let authorization = ctx
                .headers()
                .iter()
                .filter(|header| header.name_eq_ignore_ascii_case(AUTHORIZATION.as_str()))
                .map(|header| header.value.to_vec())
                .collect::<Vec<_>>();
            let token = match authorization.as_slice() {
                [] if !self.required => return next.run(ctx).await,
                [] => return unauthorized("Bearer"),
                [value] => match parse_bearer(value) {
                    Some(token) => token,
                    None => return unauthorized("Bearer error=\"invalid_token\""),
                },
                _ => return unauthorized("Bearer error=\"invalid_token\""),
            };
            let verified = match self.verifier.verify(&token).await {
                Ok(verified) => verified,
                Err(JwtError::JwksUnavailable) => {
                    return problem(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Service Unavailable",
                        "JWT key set is unavailable",
                    );
                }
                Err(_) => return unauthorized("Bearer error=\"invalid_token\""),
            };
            let principal = verified.principal();
            ctx.extensions_mut().insert(verified);
            ctx.extensions_mut().insert(principal);
            next.run(ctx).await
        })
    }
}

fn parse_bearer(value: &[u8]) -> Option<String> {
    let value = std::str::from_utf8(value).ok()?.trim();
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer")
        || token.is_empty()
        || token.chars().any(char::is_whitespace)
    {
        return None;
    }
    Some(token.to_owned())
}

fn unauthorized(challenge: &'static str) -> keldstone::Response {
    let mut response = problem(
        StatusCode::UNAUTHORIZED,
        "Unauthorized",
        "authentication is required",
    );
    response
        .headers_mut()
        .insert(WWW_AUTHENTICATE, HeaderValue::from_static(challenge));
    response
}

fn problem(status: StatusCode, title: &str, detail: &str) -> keldstone::Response {
    let body = serde_json::to_vec(&ProblemDetails::new(status, title).with_detail(detail))
        .unwrap_or_default();
    let mut response = keldstone::Response::full(status, body);
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    response
}
