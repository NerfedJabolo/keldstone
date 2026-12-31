//! Idempotency-Key request deduplication.
//!
//! Store keys use a versioned, unambiguous encoding of the namespace, scope,
//! and `Idempotency-Key`: `v2:` followed by the SHA-256 hex digest of a
//! domain-separated, length-framed encoding of those three values. Earlier
//! releases joined them with `:`, so values containing `:` could alias another
//! namespace/scope/key tuple. Legacy colon-delimited records are neither
//! generated nor read; they expire under their original TTL.
//!
//! By default, dropping a request future before the handler completes leaves
//! the in-progress claim locked until [`IdempotencyConfig::in_progress_ttl`]
//! elapses, so retries receive `409 Conflict`. This is the safe default when a
//! handler may already have started work that cannot be cancelled.
//! [`IdempotencyConfig::abort_on_cancel`] opts into best-effort asynchronous
//! release of the claim with [`IdempotencyStore::abort`].

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use http::header::{self, HeaderName, HeaderValue};
use http::{HeaderMap, Method, StatusCode};
use keldstone_clock::{Clock, SystemClock};
use keldstone_http::{Bytes, Request, Response, ResponseBody};
use sha2::{Digest, Sha256};

use crate::layer::{Middleware, NextHttp, RequestContext, ResponseFuture};

const DEFAULT_IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";
const IDEMPOTENT_REPLAYED: HeaderName = HeaderName::from_static("idempotent-replayed");

/// A request-scoped idempotency namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyScope(pub String);

/// A completed response stored for idempotent replay.
#[derive(Debug, Clone)]
pub struct IdempotencyResponse {
    /// Response status.
    pub status: StatusCode,
    /// End-to-end response headers.
    pub headers: HeaderMap,
    /// Complete response body.
    pub body: Bytes,
}

/// The result of attempting to claim an idempotency key.
#[derive(Debug, Clone)]
pub enum IdempotencyClaim {
    /// The key was claimed for this request.
    Acquired,
    /// Another request with the same fingerprint is still in progress.
    InProgress {
        /// Time until the in-progress lease expires.
        retry_after: Duration,
    },
    /// A completed response is available for replay.
    Completed(IdempotencyResponse),
    /// The key is already associated with a different request fingerprint.
    Mismatch,
}

/// A store failure.
#[derive(Debug, Clone)]
pub struct IdempotencyStoreError {
    message: String,
}

impl IdempotencyStoreError {
    /// Create a store error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for IdempotencyStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for IdempotencyStoreError {}

/// Async idempotency storage.
pub trait IdempotencyStore: Send + Sync + 'static {
    /// Atomically claim a key or return an existing state.
    fn begin<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
        ttl: Duration,
        in_progress_ttl: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<IdempotencyClaim, IdempotencyStoreError>> + Send + 'a>>;

    /// Replace an in-progress claim with its completed response.
    fn complete<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
        response: IdempotencyResponse,
        ttl: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<(), IdempotencyStoreError>> + Send + 'a>>;

    /// Release an in-progress claim without storing a response.
    fn abort<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), IdempotencyStoreError>> + Send + 'a>>;
}

#[derive(Clone)]
enum IdempotencyEntry {
    Pending {
        fingerprint: String,
        expires_at: SystemTime,
    },
    Completed {
        fingerprint: String,
        response: IdempotencyResponse,
        expires_at: SystemTime,
    },
}

impl IdempotencyEntry {
    fn fingerprint(&self) -> &str {
        match self {
            Self::Pending { fingerprint, .. } | Self::Completed { fingerprint, .. } => fingerprint,
        }
    }

    fn expires_at(&self) -> SystemTime {
        match self {
            Self::Pending { expires_at, .. } | Self::Completed { expires_at, .. } => *expires_at,
        }
    }
}

/// A bounded in-memory idempotency store.
pub struct MemoryIdempotencyStore {
    entries: Mutex<HashMap<String, IdempotencyEntry>>,
    max_entries: usize,
    clock: Arc<dyn Clock>,
}

impl std::panic::UnwindSafe for MemoryIdempotencyStore {}
impl std::panic::RefUnwindSafe for MemoryIdempotencyStore {}

impl MemoryIdempotencyStore {
    /// Create a bounded store.
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            max_entries: max_entries.max(1),
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Use an injected clock for claim and response expiry.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
}

impl Default for MemoryIdempotencyStore {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl MemoryIdempotencyStore {
    fn evict(entries: &mut HashMap<String, IdempotencyEntry>, max_entries: usize, now: SystemTime) {
        entries.retain(|_, entry| entry.expires_at() > now);
        if entries.len() >= max_entries
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.expires_at())
                .map(|(key, _)| key.clone())
        {
            entries.remove(&oldest);
        }
    }
}

impl IdempotencyStore for MemoryIdempotencyStore {
    fn begin<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
        _ttl: Duration,
        in_progress_ttl: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<IdempotencyClaim, IdempotencyStoreError>> + Send + 'a>>
    {
        Box::pin(async move {
            let now = self.clock.now();
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| IdempotencyStoreError::new("idempotency store lock poisoned"))?;
            if let Some(entry) = entries.get(key).cloned() {
                if entry.expires_at() > now {
                    if entry.fingerprint() != fingerprint {
                        return Ok(IdempotencyClaim::Mismatch);
                    }
                    return Ok(match entry {
                        IdempotencyEntry::Pending { expires_at, .. } => {
                            IdempotencyClaim::InProgress {
                                retry_after: expires_at
                                    .duration_since(now)
                                    .unwrap_or(Duration::from_secs(1)),
                            }
                        }
                        IdempotencyEntry::Completed { response, .. } => {
                            IdempotencyClaim::Completed(response)
                        }
                    });
                }
                entries.remove(key);
            }
            if entries.len() >= self.max_entries {
                Self::evict(&mut entries, self.max_entries, now);
            }
            entries.insert(
                key.to_owned(),
                IdempotencyEntry::Pending {
                    fingerprint: fingerprint.to_owned(),
                    expires_at: now.checked_add(in_progress_ttl).unwrap_or(now),
                },
            );
            Ok(IdempotencyClaim::Acquired)
        })
    }

    fn complete<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
        response: IdempotencyResponse,
        ttl: Duration,
    ) -> Pin<Box<dyn Future<Output = Result<(), IdempotencyStoreError>> + Send + 'a>> {
        Box::pin(async move {
            let now = self.clock.now();
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| IdempotencyStoreError::new("idempotency store lock poisoned"))?;
            let matches_pending = matches!(
                entries.get(key),
                Some(IdempotencyEntry::Pending { fingerprint: current, .. }) if current == fingerprint
            );
            if !matches_pending {
                return Err(IdempotencyStoreError::new(
                    "idempotency claim is no longer pending",
                ));
            }
            entries.insert(
                key.to_owned(),
                IdempotencyEntry::Completed {
                    fingerprint: fingerprint.to_owned(),
                    response,
                    expires_at: now.checked_add(ttl).unwrap_or(now),
                },
            );
            Ok(())
        })
    }

    fn abort<'a>(
        &'a self,
        key: &'a str,
        fingerprint: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), IdempotencyStoreError>> + Send + 'a>> {
        Box::pin(async move {
            let mut entries = self
                .entries
                .lock()
                .map_err(|_| IdempotencyStoreError::new("idempotency store lock poisoned"))?;
            let matches_pending = matches!(
                entries.get(key),
                Some(IdempotencyEntry::Pending { fingerprint: current, .. }) if current == fingerprint
            );
            if matches_pending {
                entries.remove(key);
            }
            Ok(())
        })
    }
}

/// Idempotency policy.
#[derive(Debug, Clone)]
pub struct IdempotencyConfig {
    header_name: HeaderName,
    methods: Vec<Method>,
    required: bool,
    ttl: Duration,
    in_progress_ttl: Duration,
    abort_on_cancel: bool,
    max_response_bytes: usize,
    namespace: String,
}

impl Default for IdempotencyConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl IdempotencyConfig {
    /// Create a policy for POST and PATCH requiring an `Idempotency-Key`.
    pub fn new() -> Self {
        Self {
            header_name: HeaderName::from_static(DEFAULT_IDEMPOTENCY_KEY_HEADER),
            methods: vec![Method::POST, Method::PATCH],
            required: true,
            ttl: Duration::from_secs(24 * 60 * 60),
            in_progress_ttl: Duration::from_secs(30),
            abort_on_cancel: false,
            max_response_bytes: 1024 * 1024,
            namespace: "default".to_owned(),
        }
    }

    /// Allow requests without an idempotency key.
    pub fn optional(mut self, optional: bool) -> Self {
        self.required = !optional;
        self
    }

    /// Require or allow a missing key.
    pub fn required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    /// Set the key header name.
    pub fn header_name(mut self, name: HeaderName) -> Self {
        self.header_name = name;
        self
    }

    /// Restrict the methods that use idempotency keys.
    pub fn methods<I>(mut self, methods: I) -> Self
    where
        I: IntoIterator<Item = Method>,
    {
        self.methods = methods.into_iter().collect();
        self
    }

    /// Set the stored-response lifetime.
    pub fn ttl(mut self, ttl: Duration) -> Self {
        self.ttl = ttl;
        self
    }

    /// Set the in-progress lease lifetime.
    pub fn in_progress_ttl(mut self, ttl: Duration) -> Self {
        self.in_progress_ttl = ttl;
        self
    }

    /// Release an in-progress claim when the request future is dropped before
    /// the handler completes.
    ///
    /// The default is `false`: a cancelled request leaves its pending claim in
    /// place until [`Self::in_progress_ttl`] expires, so retries receive `409
    /// Conflict`. Keep this default when a handler may continue committing
    /// work (for example in a spawned task) after its request future is
    /// dropped; releasing the claim early would let a retry run concurrently
    /// with that work.
    ///
    /// When enabled, a drop guard spawns a cleanup task on the current Tokio
    /// runtime that calls [`IdempotencyStore::abort`] for the cancelled claim.
    /// Cleanup is best effort: it is skipped when no Tokio runtime is running
    /// or when the in-progress lease has already expired when the cleanup runs.
    /// The deadline check and store operation are not atomic, so a cleanup
    /// delayed until after a later request re-acquires the same key can still
    /// race that new claim. Enable this only
    /// when handlers stop work when their future is cancelled and duplicate
    /// execution is safe if the abort itself cannot be stored.
    pub fn abort_on_cancel(mut self, abort: bool) -> Self {
        self.abort_on_cancel = abort;
        self
    }

    /// Set the maximum replayable response size.
    pub fn max_response_bytes(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes;
        self
    }

    /// Set the namespace used in cache keys.
    pub fn namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = namespace.into();
        self
    }
}

/// Idempotency-Key middleware.
///
/// Store keys and cancellation behavior are described in the
/// [module documentation](self).
pub struct Idempotency {
    config: IdempotencyConfig,
    store: Arc<dyn IdempotencyStore>,
    clock: Arc<dyn Clock>,
    uses_default_store: bool,
}

impl Idempotency {
    /// Create middleware with a bounded in-memory store.
    pub fn new(config: IdempotencyConfig) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let store: Arc<dyn IdempotencyStore> =
            Arc::new(MemoryIdempotencyStore::default().with_clock(Arc::clone(&clock)));
        Self {
            config,
            store,
            clock,
            uses_default_store: true,
        }
    }

    /// Use an injected clock for the built-in in-memory store.
    ///
    /// Application-provided stores manage their own clock and must receive the
    /// same clock instance when their expiry decisions use wall time; combine
    /// this with [`MemoryIdempotencyStore::with_clock`] when using the built-in
    /// store directly, or `SqlxIdempotencyStore::with_clock` for the SQLx store.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        if self.uses_default_store {
            self.store =
                Arc::new(MemoryIdempotencyStore::default().with_clock(Arc::clone(&self.clock)));
        }
        self
    }

    /// Use an application-provided store.
    pub fn with_store(mut self, store: Arc<dyn IdempotencyStore>) -> Self {
        self.store = store;
        self.uses_default_store = false;
        self
    }
}

struct IdempotencyRequest {
    store_key: String,
    fingerprint: String,
}

impl<S> Middleware<S> for Idempotency
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let method = ctx.method().clone();
            if !self.config.methods.contains(&method) {
                return next.run(ctx).await;
            }
            let key = match request_key(&ctx, &self.config.header_name) {
                Ok(Some(key)) => key,
                Ok(None) => {
                    if self.config.required {
                        return problem(
                            StatusCode::BAD_REQUEST,
                            "Bad Request",
                            "Idempotency-Key is required",
                        );
                    }
                    return next.run(ctx).await;
                }
                Err(()) => {
                    return problem(
                        StatusCode::BAD_REQUEST,
                        "Bad Request",
                        "Idempotency-Key is malformed",
                    );
                }
            };
            if ctx.request().body_stream().is_some() {
                return problem(
                    StatusCode::BAD_REQUEST,
                    "Bad Request",
                    "idempotency requires a buffered request body",
                );
            }
            let fingerprint = request_fingerprint(&ctx.request());
            let scope = ctx
                .extensions()
                .get::<IdempotencyScope>()
                .map(|scope| scope.0.clone())
                .unwrap_or_else(|| {
                    #[cfg(feature = "authorization")]
                    {
                        ctx.extensions()
                            .get::<crate::authorization::Principal>()
                            .map(|principal| principal.subject.clone())
                            .unwrap_or_default()
                    }
                    #[cfg(not(feature = "authorization"))]
                    {
                        String::new()
                    }
                });
            let claim_deadline = self.clock.now().checked_add(self.config.in_progress_ttl);
            let store_key = store_key_for(&self.config.namespace, &scope, &key);
            let request = IdempotencyRequest {
                store_key,
                fingerprint,
            };
            let claim = match self
                .store
                .begin(
                    &request.store_key,
                    &request.fingerprint,
                    self.config.ttl,
                    self.config.in_progress_ttl,
                )
                .await
            {
                Ok(claim) => claim,
                Err(_) => return store_unavailable(),
            };
            match claim {
                IdempotencyClaim::Acquired => {}
                IdempotencyClaim::Mismatch => {
                    return problem(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "Unprocessable Entity",
                        "Idempotency-Key was reused with a different request",
                    );
                }
                IdempotencyClaim::InProgress { retry_after } => {
                    let mut response = problem(
                        StatusCode::CONFLICT,
                        "Conflict",
                        "a request with this Idempotency-Key is in progress",
                    );
                    let seconds = retry_after.as_secs().max(1);
                    if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                        response.headers_mut().insert(header::RETRY_AFTER, value);
                    }
                    return response;
                }
                IdempotencyClaim::Completed(stored) => {
                    let mut response = replay(stored);
                    response
                        .headers_mut()
                        .insert(IDEMPOTENT_REPLAYED, HeaderValue::from_static("true"));
                    return response;
                }
            }

            let mut pending_guard = self.config.abort_on_cancel.then(|| {
                PendingClaimGuard::new(
                    Arc::clone(&self.store),
                    Arc::clone(&self.clock),
                    request.store_key.clone(),
                    request.fingerprint.clone(),
                    claim_deadline,
                )
            });

            let response = next.run(ctx).await;
            if response.status().is_server_error() {
                let abort = self
                    .store
                    .abort(&request.store_key, &request.fingerprint)
                    .await;
                disarm(&mut pending_guard);
                if abort.is_err() {
                    return store_unavailable();
                }
                return response;
            }
            if response.headers().get(&header::SET_COOKIE).is_some() {
                let _ = self
                    .store
                    .abort(&request.store_key, &request.fingerprint)
                    .await;
                disarm(&mut pending_guard);
                return response;
            }
            let ResponseBody::Full(body) = response.body() else {
                let _ = self
                    .store
                    .abort(&request.store_key, &request.fingerprint)
                    .await;
                disarm(&mut pending_guard);
                return problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    "idempotent responses must be complete buffered bodies",
                );
            };
            if body.len() > self.config.max_response_bytes {
                let _ = self
                    .store
                    .abort(&request.store_key, &request.fingerprint)
                    .await;
                disarm(&mut pending_guard);
                return problem(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    "idempotent response exceeds the configured response limit",
                );
            }
            let stored = IdempotencyResponse {
                status: response.status(),
                headers: stored_headers(&response),
                body: body.clone(),
            };
            if self
                .store
                .complete(
                    &request.store_key,
                    &request.fingerprint,
                    stored,
                    self.config.ttl,
                )
                .await
                .is_err()
            {
                disarm(&mut pending_guard);
                return store_unavailable();
            }
            disarm(&mut pending_guard);
            response
        })
    }
}

fn store_key_for(namespace: &str, scope: &str, key: &str) -> String {
    let mut hasher = Sha256::new();
    update_part(&mut hasher, b"keldstone:idempotency:store-key:v2");
    update_part(&mut hasher, namespace.as_bytes());
    update_part(&mut hasher, scope.as_bytes());
    update_part(&mut hasher, key.as_bytes());
    format!("v2:{}", hex(&hasher.finalize()))
}

struct PendingClaimGuard {
    store: Arc<dyn IdempotencyStore>,
    clock: Arc<dyn Clock>,
    key: String,
    fingerprint: String,
    expires_at: Option<SystemTime>,
    armed: bool,
}

impl PendingClaimGuard {
    fn new(
        store: Arc<dyn IdempotencyStore>,
        clock: Arc<dyn Clock>,
        key: String,
        fingerprint: String,
        expires_at: Option<SystemTime>,
    ) -> Self {
        Self {
            store,
            clock,
            key,
            fingerprint,
            expires_at,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingClaimGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(expires_at) = self.expires_at else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            tracing::debug!(
                "idempotency cancellation cleanup skipped: no Tokio runtime is running"
            );
            return;
        };
        let store = Arc::clone(&self.store);
        let clock = Arc::clone(&self.clock);
        let key = std::mem::take(&mut self.key);
        let fingerprint = std::mem::take(&mut self.fingerprint);
        handle.spawn(async move {
            if clock.now() < expires_at {
                let _ = store.abort(&key, &fingerprint).await;
            }
        });
    }
}

fn disarm(guard: &mut Option<PendingClaimGuard>) {
    if let Some(guard) = guard.as_mut() {
        guard.disarm();
    }
}

fn request_key<S>(
    ctx: &RequestContext<'_, S>,
    header_name: &HeaderName,
) -> Result<Option<String>, ()> {
    let mut values = ctx
        .headers()
        .iter()
        .filter(|header| header.name_eq_ignore_ascii_case(header_name.as_str()));
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    let Ok(key) = std::str::from_utf8(value.value) else {
        return Err(());
    };
    if key.is_empty() || key.len() > 255 || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(());
    }
    Ok(Some(key.to_owned()))
}

fn request_fingerprint(request: &Request<'_>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(request.method().as_str().as_bytes());
    hasher.update([0]);
    update_part(&mut hasher, request.authority().unwrap_or_default());
    update_part(&mut hasher, request.raw_target());
    for header in request
        .headers()
        .iter()
        .filter(|header| header.name_eq_ignore_ascii_case("content-type"))
    {
        update_part(&mut hasher, header.value);
    }
    update_part(&mut hasher, request.body());
    hex(&hasher.finalize())
}

fn stored_headers(response: &Response) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in response.headers().iter() {
        if is_hop_by_hop(name) {
            continue;
        }
        headers.append(name.clone(), value.clone());
    }
    headers
}

fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn replay(stored: IdempotencyResponse) -> Response {
    let mut response = Response::new(stored.status, ResponseBody::full(stored.body));
    for (name, value) in &stored.headers {
        response.headers_mut().append(name.clone(), value.clone());
    }
    response
}

fn update_part(hasher: &mut Sha256, part: &[u8]) {
    hasher.update((part.len() as u64).to_be_bytes());
    hasher.update(part);
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

fn store_unavailable() -> Response {
    problem(
        StatusCode::SERVICE_UNAVAILABLE,
        "Service Unavailable",
        "the idempotency store is unavailable",
    )
}

fn problem(status: StatusCode, title: &str, detail: &str) -> Response {
    crate::response::problem_response(
        &keldstone_core::ProblemDetails::new(status, title).with_detail(detail),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_key_encoding_is_unambiguous_for_colons() {
        let first = store_key_for("api", "user:1", "abc");
        let second = store_key_for("api", "user", "1:abc");
        assert_ne!(first, second);
        assert_ne!(
            store_key_for("a:b", "c", "d"),
            store_key_for("a", "b:c", "d")
        );
        assert_eq!(first, store_key_for("api", "user:1", "abc"));
        assert_ne!(first, store_key_for("other", "user:1", "abc"));
        assert_ne!(first, store_key_for("api", "user:1", "abd"));
    }

    #[test]
    fn versioned_store_key_cannot_collide_with_legacy_colon_format() {
        for (namespace, scope, key) in [
            ("api", "user:1", "abc"),
            ("api:user", "1", "abc"),
            ("", "", ""),
            ("v2", "null", "v2:0123"),
        ] {
            let encoded = store_key_for(namespace, scope, key);
            assert!(encoded.starts_with("v2:"));
            assert_eq!(encoded.len(), 3 + 64);
            // Every legacy key contains two separators. The new key contains
            // only the version separator, so the formats cannot alias.
            assert_eq!(encoded.matches(':').count(), 1);
            assert_ne!(encoded, format!("{namespace}:{scope}:{key}"));
        }
    }
}
