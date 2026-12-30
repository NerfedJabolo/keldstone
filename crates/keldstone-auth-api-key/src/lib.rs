//! API keys and personal access tokens for Keldstone.

use keldstone::Principal;
use keldstone::http::{StatusCode, header};
use keldstone::{
    App, Ctx, Guard, GuardFuture, Input, IntoResponse, Json, Middleware, NextHttp, ProblemDetails,
    RequestContext, Response, ResponseFuture, RouteError,
};
#[cfg(feature = "audit")]
use keldstone_audit::{AuditActor, AuditEvent, AuditLog, AuditOutcome, AuditSink};
use keldstone_auth_session::CurrentUser;
use keldstone_clock::{Clock, SystemClock};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const LAST_USED_UPDATE_SECS: u64 = 60;

/// API-key operation failure with a safe message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyError {
    message: String,
}

impl ApiKeyError {
    /// Create a safe API-key error message.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ApiKeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ApiKeyError {}

/// Result alias for API-key operations.
pub type ApiKeyResult<T> = Result<T, ApiKeyError>;

/// Boxed API-key-store future.
pub type ApiKeyStoreFuture<'a, T> = Pin<Box<dyn Future<Output = ApiKeyResult<T>> + Send + 'a>>;

/// A public API-key record. Secret hashes are never part of this type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ApiKey {
    /// Public key identifier used for lookup and management.
    pub id: String,
    /// Human-readable key name.
    pub name: String,
    /// Optional owning account id.
    pub owner_id: Option<String>,
    /// Granted scopes.
    pub scopes: Vec<String>,
    /// Creation time as Unix seconds.
    #[schemars(with = "u32")]
    pub created_at: u64,
    /// Optional expiry as Unix seconds.
    #[schemars(with = "Option<u32>")]
    pub expires_at: Option<u64>,
    /// Most recent successful use as Unix seconds.
    #[schemars(with = "Option<u32>")]
    pub last_used_at: Option<u64>,
    /// Revocation time as Unix seconds.
    #[schemars(with = "Option<u32>")]
    pub revoked_at: Option<u64>,
}

impl ApiKey {
    /// Whether the key is revoked, expired, or otherwise unusable.
    pub fn is_active(&self, now: u64) -> bool {
        self.revoked_at.is_none() && self.expires_at.is_none_or(|expires| expires > now)
    }
}

/// Verification data kept by the store; `secret_hash` is never serialized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyRecord {
    /// Public metadata.
    pub key: ApiKey,
    /// Hex-encoded SHA-256 digest of the secret portion.
    pub secret_hash: String,
}

/// A newly issued key. `token` is shown only once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct NewApiKey {
    /// Public key metadata.
    pub key: ApiKey,
    /// One-time secret token.
    pub token: String,
}

/// Authenticated API-key principal inserted into request extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyPrincipal {
    /// Public key identifier.
    pub key_id: String,
    /// Optional owner account id.
    pub owner_id: Option<String>,
    /// Human-readable key name.
    pub name: String,
    /// Granted scopes.
    pub scopes: Vec<String>,
}

impl ApiKeyPrincipal {
    /// Whether this key grants one scope.
    pub fn has_scope(&self, scope: &str) -> bool {
        self.scopes.iter().any(|granted| granted == scope)
    }
}

/// Application-owned API-key persistence.
pub trait ApiKeyStore: Send + Sync + 'static {
    /// Insert a newly issued key record.
    fn create<'a>(&'a self, record: ApiKeyRecord) -> ApiKeyStoreFuture<'a, ()>;
    /// Find a key record by public id.
    fn find<'a>(&'a self, id: &'a str) -> ApiKeyStoreFuture<'a, Option<ApiKeyRecord>>;
    /// Revoke a key record.
    fn revoke<'a>(&'a self, id: &'a str, at: u64) -> ApiKeyStoreFuture<'a, ()>;
    /// List keys owned by one account.
    fn list_for_owner<'a>(&'a self, owner_id: &'a str) -> ApiKeyStoreFuture<'a, Vec<ApiKey>>;
    /// Update the last-used timestamp.
    fn touch_last_used<'a>(&'a self, id: &'a str, at: u64) -> ApiKeyStoreFuture<'a, ()>;
}

/// In-memory API-key store for tests and single-process applications.
#[derive(Clone, Default)]
pub struct MemoryApiKeyStore {
    records: Arc<Mutex<HashMap<String, ApiKeyRecord>>>,
}

impl MemoryApiKeyStore {
    /// Create an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl ApiKeyStore for MemoryApiKeyStore {
    fn create<'a>(&'a self, record: ApiKeyRecord) -> ApiKeyStoreFuture<'a, ()> {
        Box::pin(async move {
            let id = record.key.id.clone();
            self.records
                .lock()
                .map_err(|_| ApiKeyError::new("api key store unavailable"))?
                .insert(id, record);
            Ok(())
        })
    }

    fn find<'a>(&'a self, id: &'a str) -> ApiKeyStoreFuture<'a, Option<ApiKeyRecord>> {
        Box::pin(async move {
            Ok(self
                .records
                .lock()
                .map_err(|_| ApiKeyError::new("api key store unavailable"))?
                .get(id)
                .cloned())
        })
    }

    fn revoke<'a>(&'a self, id: &'a str, at: u64) -> ApiKeyStoreFuture<'a, ()> {
        Box::pin(async move {
            if let Some(record) = self
                .records
                .lock()
                .map_err(|_| ApiKeyError::new("api key store unavailable"))?
                .get_mut(id)
            {
                record.key.revoked_at = Some(at);
            }
            Ok(())
        })
    }

    fn list_for_owner<'a>(&'a self, owner_id: &'a str) -> ApiKeyStoreFuture<'a, Vec<ApiKey>> {
        Box::pin(async move {
            let mut keys = self
                .records
                .lock()
                .map_err(|_| ApiKeyError::new("api key store unavailable"))?
                .values()
                .filter(|record| record.key.owner_id.as_deref() == Some(owner_id))
                .map(|record| record.key.clone())
                .collect::<Vec<_>>();
            keys.sort_by(|left, right| {
                right
                    .created_at
                    .cmp(&left.created_at)
                    .then_with(|| left.id.cmp(&right.id))
            });
            Ok(keys)
        })
    }

    fn touch_last_used<'a>(&'a self, id: &'a str, at: u64) -> ApiKeyStoreFuture<'a, ()> {
        Box::pin(async move {
            if let Some(record) = self
                .records
                .lock()
                .map_err(|_| ApiKeyError::new("api key store unavailable"))?
                .get_mut(id)
            {
                record.key.last_used_at = Some(at);
            }
            Ok(())
        })
    }
}

/// API-key issuance and verification service.
pub struct ApiKeyService<B: ApiKeyStore> {
    store: Arc<B>,
    token_prefix: String,
    clock: Arc<dyn Clock>,
    #[cfg(feature = "audit")]
    audit: Option<AuditLog>,
}

impl<B: ApiKeyStore> Clone for ApiKeyService<B> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            token_prefix: self.token_prefix.clone(),
            clock: Arc::clone(&self.clock),
            #[cfg(feature = "audit")]
            audit: self.audit.clone(),
        }
    }
}

impl<B: ApiKeyStore> ApiKeyService<B> {
    /// Create a service with the default `rk` token prefix.
    pub fn new(store: B) -> Self {
        Self {
            store: Arc::new(store),
            token_prefix: "rk".to_owned(),
            clock: Arc::new(SystemClock::new()),
            #[cfg(feature = "audit")]
            audit: None,
        }
    }

    /// Record safe API-key lifecycle events.
    #[cfg(feature = "audit")]
    pub fn with_audit(mut self, sink: impl AuditSink + 'static) -> Self {
        self.audit = Some(AuditLog::new(sink));
        self
    }

    /// Replace the clock used for expiry and last-used throttling.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    #[cfg(feature = "audit")]
    async fn audit(&self, actor: AuditActor, action: &str, outcome: AuditOutcome) {
        if let Some(audit) = &self.audit {
            audit.record(AuditEvent::new(actor, action, outcome)).await;
        }
    }

    /// Issue a key for an optional owner. The raw token is returned once.
    pub async fn issue(
        &self,
        owner_id: Option<&str>,
        name: &str,
        scopes: &[String],
        expires_at: Option<u64>,
    ) -> ApiKeyResult<NewApiKey> {
        let name = name.trim();
        if name.is_empty() || name.len() > 128 {
            return Err(ApiKeyError::new("api key name must be 1-128 characters"));
        }
        let now = self.clock.now_unix();
        if expires_at.is_some_and(|expires| expires <= now) {
            return Err(ApiKeyError::new("api key expiry must be in the future"));
        }
        let id = Uuid::new_v4().simple().to_string();
        let secret = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let token = format!("{}_{}.{}", self.token_prefix, id, secret);
        let record = ApiKeyRecord {
            key: ApiKey {
                id: id.clone(),
                name: name.to_owned(),
                owner_id: owner_id.map(str::to_owned),
                scopes: scopes.to_vec(),
                created_at: now,
                expires_at,
                last_used_at: None,
                revoked_at: None,
            },
            secret_hash: hex_digest(&secret),
        };
        let key = record.key.clone();
        self.store.create(record).await?;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::ApiKey(key.id.clone()),
            "api_key.issue",
            AuditOutcome::Success,
        )
        .await;
        Ok(NewApiKey { key, token })
    }

    /// Verify a raw token and return its principal.
    pub async fn verify(&self, token: &str) -> ApiKeyResult<ApiKeyPrincipal> {
        let result = self.verify_inner(token).await;
        #[cfg(feature = "audit")]
        if result.is_err() {
            self.audit(AuditActor::Anonymous, "api_key.auth", AuditOutcome::Denied)
                .await;
        }
        result
    }

    async fn verify_inner(&self, token: &str) -> ApiKeyResult<ApiKeyPrincipal> {
        let Some(rest) = token.strip_prefix(&format!("{}_", self.token_prefix)) else {
            return Err(ApiKeyError::new("invalid api key"));
        };
        let Some((id, secret)) = rest.split_once('.') else {
            return Err(ApiKeyError::new("invalid api key"));
        };
        if id.is_empty() || secret.is_empty() {
            return Err(ApiKeyError::new("invalid api key"));
        }
        let record = self
            .store
            .find(id)
            .await?
            .ok_or_else(|| ApiKeyError::new("invalid api key"))?;
        let expected = record.secret_hash.as_bytes();
        let actual = hex_digest(secret);
        if expected.len() != actual.len() || !bool::from(expected.ct_eq(actual.as_bytes())) {
            return Err(ApiKeyError::new("invalid api key"));
        }
        let now = self.clock.now_unix();
        if !record.key.is_active(now) {
            return Err(ApiKeyError::new("api key is expired or revoked"));
        }
        if record
            .key
            .last_used_at
            .is_none_or(|last| now.saturating_sub(last) >= LAST_USED_UPDATE_SECS)
        {
            let _ = self.store.touch_last_used(id, now).await;
        }
        Ok(ApiKeyPrincipal {
            key_id: record.key.id,
            owner_id: record.key.owner_id,
            name: record.key.name,
            scopes: record.key.scopes,
        })
    }

    /// List keys for one owner without secret material.
    pub async fn list(&self, owner_id: &str) -> ApiKeyResult<Vec<ApiKey>> {
        self.store.list_for_owner(owner_id).await
    }

    /// Revoke a key owned by one owner.
    pub async fn revoke(&self, owner_id: &str, id: &str) -> ApiKeyResult<()> {
        let Some(record) = self.store.find(id).await? else {
            return Err(ApiKeyError::new("api key not found"));
        };
        if record.key.owner_id.as_deref() != Some(owner_id) {
            return Err(ApiKeyError::new("api key not found"));
        }
        self.store.revoke(id, self.clock.now_unix()).await?;
        #[cfg(feature = "audit")]
        self.audit(
            AuditActor::ApiKey(id.to_owned()),
            "api_key.revoke",
            AuditOutcome::Success,
        )
        .await;
        Ok(())
    }
}

/// Middleware that authenticates an API key and inserts an `ApiKeyPrincipal`.
pub struct ApiKeyLayer<B: ApiKeyStore> {
    service: Arc<ApiKeyService<B>>,
    header_name: String,
    accept_bearer: bool,
}

impl<B: ApiKeyStore> Clone for ApiKeyLayer<B> {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            header_name: self.header_name.clone(),
            accept_bearer: self.accept_bearer,
        }
    }
}

impl<B: ApiKeyStore> ApiKeyLayer<B> {
    /// Create a layer reading `x-api-key` (and optional bearer tokens).
    pub fn new(service: Arc<ApiKeyService<B>>) -> Self {
        Self {
            service,
            header_name: "x-api-key".to_owned(),
            accept_bearer: true,
        }
    }

    /// Set the custom API-key header name.
    pub fn header_name(mut self, name: impl Into<String>) -> Self {
        self.header_name = name.into().to_ascii_lowercase();
        self
    }

    /// Enable or disable `Authorization: Bearer` extraction.
    pub fn bearer(mut self, enabled: bool) -> Self {
        self.accept_bearer = enabled;
        self
    }

    fn extract<S>(&self, ctx: &RequestContext<'_, S>) -> Result<Option<String>, ()> {
        let header = ctx
            .headers()
            .get(&self.header_name)
            .map(|value| String::from_utf8_lossy(value).into_owned());
        let bearer = if self.accept_bearer {
            ctx.headers()
                .get("authorization")
                .and_then(|value| std::str::from_utf8(value).ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(|token| token.trim().to_owned())
        } else {
            None
        };
        match (header, bearer) {
            (Some(header), Some(bearer)) if header != bearer => Err(()),
            (Some(header), _) => Ok(Some(header)),
            (None, Some(bearer)) => Ok(Some(bearer)),
            (None, None) => Ok(None),
        }
    }
}

impl<S, B> Middleware<S> for ApiKeyLayer<B>
where
    S: Send + Sync + 'static,
    B: ApiKeyStore,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        let token = match self.extract(&ctx) {
            Ok(token) => token,
            Err(()) => {
                return Box::pin(async { unauthorized("conflicting api key headers") });
            }
        };
        let service = Arc::clone(&self.service);
        Box::pin(async move {
            let Some(token) = token else {
                return unauthorized("missing api key");
            };
            match service.verify(&token).await {
                Ok(principal) => {
                    ctx.extensions_mut().insert(principal.clone());
                    ctx.extensions_mut().insert(
                        Principal::new(principal.key_id.clone())
                            .with_scopes(principal.scopes.clone()),
                    );
                    next.run(ctx).await
                }
                Err(_) => unauthorized("invalid api key"),
            }
        })
    }
}

/// Guard requiring one API-key scope.
#[derive(Debug, Clone)]
pub struct ScopeGuard {
    scope: String,
}

impl ScopeGuard {
    /// Create a guard for one scope.
    pub fn new(scope: impl Into<String>) -> Self {
        Self {
            scope: scope.into(),
        }
    }
}

impl<C, S> Guard<C, S> for ScopeGuard
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn check(&self, ctx: Ctx<C, S>) -> GuardFuture<C, S> {
        let allowed = ctx
            .extensions()
            .get::<ApiKeyPrincipal>()
            .is_some_and(|principal| principal.has_scope(&self.scope));
        Box::pin(async move {
            if allowed {
                Ok(ctx)
            } else {
                Err(ProblemDetails::new(StatusCode::FORBIDDEN, "Forbidden")
                    .with_detail("api key scope is required"))
            }
        })
    }
}

/// Current-user API-key management routes.
pub struct ApiKeyRouter<B: ApiKeyStore> {
    service: Arc<ApiKeyService<B>>,
    prefix: String,
}

impl<B: ApiKeyStore> Clone for ApiKeyRouter<B> {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CreateKeyBody {
    name: String,
    #[serde(default)]
    scopes: Vec<String>,
    #[schemars(with = "Option<u32>")]
    expires_at: Option<u64>,
}

#[derive(Input)]
struct CreateKeyInput {
    #[input(body)]
    body: CreateKeyBody,
}

#[derive(Input)]
struct KeyIdInput {
    #[input(path)]
    id: String,
}

impl<B: ApiKeyStore> ApiKeyRouter<B> {
    /// Create a management router for the default `/auth/api-keys` prefix.
    pub fn new(service: Arc<ApiKeyService<B>>) -> Self {
        Self {
            service,
            prefix: "/auth/api-keys".to_owned(),
        }
    }

    /// Change the route prefix.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Mount current-user create/list/revoke routes.
    pub fn mount<S>(&self, app: &mut App<S>) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
        B: Send + Sync,
    {
        let service = Arc::clone(&self.service);
        app.get(&self.prefix)
            .input::<()>()
            .handle(move |ctx: Ctx<(), S>| {
                let service = Arc::clone(&service);
                async move { list_keys(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.post(&self.prefix).input::<CreateKeyInput>().handle(
            move |ctx: Ctx<CreateKeyInput, S>| {
                let service = Arc::clone(&service);
                async move { create_key(service, ctx).await }
            },
        )?;
        let service = Arc::clone(&self.service);
        app.delete(&format!("{}/{{id}}", self.prefix))
            .input::<KeyIdInput>()
            .handle(move |ctx: Ctx<KeyIdInput, S>| {
                let service = Arc::clone(&service);
                async move { revoke_key(service, ctx).await }
            })?;
        Ok(())
    }
}

async fn list_keys<S: Send + Sync + 'static, B: ApiKeyStore>(
    service: Arc<ApiKeyService<B>>,
    ctx: Ctx<(), S>,
) -> Result<Json<Vec<ApiKey>>, ProblemDetails> {
    let current = current_user(&ctx)?;
    service
        .list(&current.0.id)
        .await
        .map(Json)
        .map_err(|_| internal())
}

async fn create_key<S: Send + Sync + 'static, B: ApiKeyStore>(
    service: Arc<ApiKeyService<B>>,
    ctx: Ctx<CreateKeyInput, S>,
) -> Result<Json<NewApiKey>, ProblemDetails> {
    let current = current_user(&ctx)?;
    service
        .issue(
            Some(&current.0.id),
            &ctx.body.name,
            &ctx.body.scopes,
            ctx.body.expires_at,
        )
        .await
        .map(Json)
        .map_err(|_| {
            ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request")
                .with_detail("could not create api key")
        })
}

async fn revoke_key<S: Send + Sync + 'static, B: ApiKeyStore>(
    service: Arc<ApiKeyService<B>>,
    ctx: Ctx<KeyIdInput, S>,
) -> Result<keldstone::NoContent, ProblemDetails> {
    let current = current_user(&ctx)?;
    service
        .revoke(&current.0.id, &ctx.id)
        .await
        .map_err(|_| ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found"))?;
    Ok(keldstone::NoContent)
}

fn current_user<C, S>(ctx: &Ctx<C, S>) -> Result<CurrentUser, ProblemDetails> {
    ctx.extensions()
        .get::<CurrentUser>()
        .cloned()
        .ok_or_else(|| ProblemDetails::new(StatusCode::UNAUTHORIZED, "Unauthorized"))
}

fn unauthorized(detail: &'static str) -> Response {
    let mut response = ProblemDetails::new(StatusCode::UNAUTHORIZED, "Unauthorized")
        .with_detail(detail)
        .into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        header::HeaderValue::from_static("Bearer"),
    );
    response
}

fn internal() -> ProblemDetails {
    ProblemDetails::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
        .with_detail("api key operation failed")
}

fn hex_digest(secret: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn api_key_contract(_ctx: Ctx<(), ()>) -> Json<ApiKey> {
        unreachable!("contract tests do not serve requests")
    }

    async fn create_key_contract(_ctx: Ctx<CreateKeyInput, ()>) -> Json<NewApiKey> {
        unreachable!("contract tests do not serve requests")
    }

    #[test]
    fn api_key_models_lower_to_manifest_safe_schemas() {
        let mut app = App::new(());
        app.get("/api-key")
            .input::<()>()
            .operation_id("contractApiKey")
            .handle(api_key_contract)
            .unwrap();
        app.post("/api-key")
            .input::<CreateKeyInput>()
            .operation_id("contractCreateApiKey")
            .handle(create_key_contract)
            .unwrap();

        app.contract_manifest_v5()
            .expect("API-key HTTP timestamp schemas must stay JavaScript-safe");
    }

    #[tokio::test]
    async fn issues_lists_revokes_and_verifies_keys() {
        let service = Arc::new(ApiKeyService::new(MemoryApiKeyStore::new()));
        let created = service
            .issue(Some("user-1"), "CI token", &["read".to_owned()], None)
            .await
            .unwrap();
        let principal = service.verify(&created.token).await.unwrap();
        assert_eq!(principal.key_id, created.key.id);
        assert!(principal.has_scope("read"));
        assert_eq!(service.list("user-1").await.unwrap().len(), 1);
        service.revoke("user-1", &created.key.id).await.unwrap();
        assert!(service.verify(&created.token).await.is_err());
    }

    #[tokio::test]
    async fn last_used_updates_are_throttled() {
        let store = MemoryApiKeyStore::new();
        let service = ApiKeyService::new(store.clone());
        let created = service
            .issue(Some("user-1"), "CI token", &[], None)
            .await
            .unwrap();
        service.verify(&created.token).await.unwrap();
        let first = store
            .find(&created.key.id)
            .await
            .unwrap()
            .unwrap()
            .key
            .last_used_at;
        service.verify(&created.token).await.unwrap();
        let second = store
            .find(&created.key.id)
            .await
            .unwrap()
            .unwrap()
            .key
            .last_used_at;
        assert_eq!(first, second);
    }
}
