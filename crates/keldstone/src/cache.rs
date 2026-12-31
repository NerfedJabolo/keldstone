//! Opt-in dynamic response caching and ETag/conditional responses.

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

const CACHE_KEY_PREFIX: &str = "keldstone-response-cache-v2:";

/// Request headers that carry credentials and must never share a cache entry
/// across different values. Applications can add provider-specific headers
/// with [`ResponseCacheConfig::credential_headers`].
const DEFAULT_CREDENTIAL_HEADERS: [&str; 4] = [
    "authorization",
    "cookie",
    "proxy-authorization",
    "x-api-key",
];

/// A cacheable response snapshot.
#[derive(Debug, Clone)]
pub struct CachedResponse {
    /// Response status.
    pub status: StatusCode,
    /// End-to-end response headers.
    pub headers: HeaderMap,
    /// Complete response body.
    pub body: Bytes,
    /// Time the response was stored.
    pub stored_at: SystemTime,
    /// Time the store may discard the response.
    pub expires_at: SystemTime,
}

/// Async cache storage used by [`ResponseCache`].
pub trait ResponseCacheStore: Send + Sync + 'static {
    /// Fetch a cached response.
    fn get<'a>(
        &'a self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<CachedResponse>> + Send + 'a>>;

    /// Store a cached response.
    fn put<'a>(
        &'a self,
        key: &'a str,
        response: CachedResponse,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// A bounded in-memory response cache store.
pub struct MemoryResponseCacheStore {
    entries: Mutex<HashMap<String, CachedResponse>>,
    max_entries: usize,
    clock: Arc<dyn Clock>,
}

impl std::panic::UnwindSafe for MemoryResponseCacheStore {}
impl std::panic::RefUnwindSafe for MemoryResponseCacheStore {}

impl MemoryResponseCacheStore {
    /// Create a bounded store.
    pub fn new(max_entries: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            max_entries: max_entries.max(1),
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Use an injected clock for entry expiry and eviction.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
}

impl Default for MemoryResponseCacheStore {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl ResponseCacheStore for MemoryResponseCacheStore {
    fn get<'a>(
        &'a self,
        key: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<CachedResponse>> + Send + 'a>> {
        Box::pin(async move {
            let now = self.clock.now();
            let mut entries = self.entries.lock().ok()?;
            if let Some(entry) = entries.get(key)
                && entry.expires_at > now
            {
                return Some(entry.clone());
            }
            entries.remove(key);
            None
        })
    }

    fn put<'a>(
        &'a self,
        key: &'a str,
        response: CachedResponse,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let Ok(mut entries) = self.entries.lock() else {
                return;
            };
            let now = self.clock.now();
            entries.retain(|_, entry| entry.expires_at > now);
            if !entries.contains_key(key)
                && entries.len() >= self.max_entries
                && let Some(oldest) = entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires_at)
                    .map(|(name, _)| name.clone())
            {
                entries.remove(&oldest);
            }
            entries.insert(key.to_owned(), response);
        })
    }
}

/// Response-cache policy.
#[derive(Debug, Clone)]
pub struct ResponseCacheConfig {
    ttl: Duration,
    max_entries: usize,
    max_body_bytes: usize,
    vary_headers: Vec<HeaderName>,
    cache_authenticated: bool,
    credential_headers: Vec<HeaderName>,
}

impl ResponseCacheConfig {
    /// Create a cache policy with the given entry TTL.
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            max_entries: 1024,
            max_body_bytes: 1024 * 1024,
            vary_headers: Vec::new(),
            cache_authenticated: false,
            credential_headers: Vec::new(),
        }
    }

    /// Set the in-memory store entry limit.
    pub fn max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries.max(1);
        self
    }

    /// Set the maximum cached response body size.
    pub fn max_body_bytes(mut self, max_body_bytes: usize) -> Self {
        self.max_body_bytes = max_body_bytes;
        self
    }

    /// Add request headers that participate in the cache key.
    pub fn vary_headers<I>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = HeaderName>,
    {
        for header in headers {
            if !self.vary_headers.contains(&header) {
                self.vary_headers.push(header);
            }
        }
        self
    }

    /// Add request headers that carry credentials.
    ///
    /// Built-in credential headers are `Authorization`, `Cookie`,
    /// `Proxy-Authorization`, and `x-api-key`. Requests carrying any credential
    /// header, or a verified `Principal` in request extensions, are not cached
    /// unless [`ResponseCacheConfig::cache_authenticated`] is enabled. This
    /// builder adds application-specific credential headers such as
    /// `x-custom-token` to the same policy.
    pub fn credential_headers<I>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = HeaderName>,
    {
        for header in headers {
            if !self.credential_headers.contains(&header) {
                self.credential_headers.push(header);
            }
        }
        self
    }

    /// Opt in to caching responses to requests carrying credential headers or
    /// a verified `Principal`.
    ///
    /// Credential header values and the serialized principal become part of
    /// the cache key, so different API keys, cookies, or principals never share
    /// a cached response. Requests with no credentials, headers, or principal
    /// keep sharing the ordinary anonymous cache.
    pub fn cache_authenticated(mut self, enabled: bool) -> Self {
        self.cache_authenticated = enabled;
        self
    }
}

/// A response cache and conditional-response middleware.
///
/// Cache lookups happen before the handler; cache writes happen before
/// response compression. Generated validators are weak ETags because the
/// same stored body may later be content-coded differently per request.
///
/// Requests carrying a credential header (`Authorization`, `Cookie`,
/// `Proxy-Authorization`, `x-api-key`, or a configured
/// [`ResponseCacheConfig::credential_headers`] entry) or a verified `Principal`
/// bypass the cache unless [`ResponseCacheConfig::cache_authenticated`] is
/// enabled. Authenticated caching includes those values in the cache key, so
/// different credentials or principals never share an entry. Register
/// authentication middleware before this cache layer so the `Principal` is
/// present at lookup time.
pub struct ResponseCache {
    config: ResponseCacheConfig,
    store: Arc<dyn ResponseCacheStore>,
    clock: Arc<dyn Clock>,
    uses_default_store: bool,
}

impl ResponseCache {
    /// Create a cache using a bounded in-memory store.
    pub fn new(config: ResponseCacheConfig) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let store = Arc::new(
            MemoryResponseCacheStore::new(config.max_entries).with_clock(Arc::clone(&clock)),
        );
        Self {
            config,
            store,
            clock,
            uses_default_store: true,
        }
    }

    /// Use an injected clock for cache expiry checks, writes, and `Age`.
    ///
    /// Application-provided stores manage their own clock; combine this with
    /// [`MemoryResponseCacheStore::with_clock`] when using the built-in store
    /// directly.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        if self.uses_default_store {
            self.store = Arc::new(
                MemoryResponseCacheStore::new(self.config.max_entries)
                    .with_clock(Arc::clone(&self.clock)),
            );
        }
        self
    }

    /// Use an application-provided cache store.
    pub fn with_store(mut self, store: Arc<dyn ResponseCacheStore>) -> Self {
        self.store = store;
        self.uses_default_store = false;
        self
    }

    fn evaluate<S>(&self, ctx: &RequestContext<'_, S>) -> CacheEvaluation {
        let request = ctx.request();
        #[cfg(feature = "authorization")]
        let principal = ctx.extensions().get::<crate::authorization::Principal>();
        let method = request.method();
        let safe = method == Method::GET || method == Method::HEAD;
        let is_head = method == Method::HEAD;
        let if_none_match = request
            .headers()
            .iter()
            .filter(|header| header.name_eq_ignore_ascii_case("if-none-match"))
            .map(|header| header.value.to_vec())
            .collect::<Vec<_>>();
        let key = safe
            .then(|| {
                self.cache_key(
                    &request,
                    #[cfg(feature = "authorization")]
                    principal,
                )
            })
            .flatten();
        CacheEvaluation {
            safe,
            is_head,
            key,
            if_none_match,
        }
    }

    fn cache_key(
        &self,
        request: &Request<'_>,
        #[cfg(feature = "authorization")] principal: Option<&crate::authorization::Principal>,
    ) -> Option<String> {
        if request
            .headers()
            .iter()
            .any(|header| header.name_eq_ignore_ascii_case("range"))
            || request_cache_control_bypasses(request)
        {
            return None;
        }
        let has_credential = DEFAULT_CREDENTIAL_HEADERS.iter().any(|name| {
            request
                .headers()
                .iter()
                .any(|header| header.name_eq_ignore_ascii_case(name))
        }) || self.config.credential_headers.iter().any(|name| {
            request
                .headers()
                .iter()
                .any(|header| header.name_eq_ignore_ascii_case(name.as_str()))
        });
        #[cfg(feature = "authorization")]
        let has_principal = principal.is_some();
        #[cfg(not(feature = "authorization"))]
        let has_principal = false;
        if !self.config.cache_authenticated && (has_credential || has_principal) {
            return None;
        }

        let mut hasher = Sha256::new();
        update_part(&mut hasher, b"GET");
        update_part(&mut hasher, request.authority().unwrap_or_default());
        if request.authority().is_none() {
            for header in request
                .headers()
                .iter()
                .filter(|header| header.name_eq_ignore_ascii_case("host"))
            {
                update_part(&mut hasher, header.value);
            }
        }
        update_part(&mut hasher, request.raw_target());
        for vary in &self.config.vary_headers {
            update_part(&mut hasher, vary.as_str().as_bytes());
            for header in request
                .headers()
                .iter()
                .filter(|header| header.name_eq_ignore_ascii_case(vary.as_str()))
            {
                update_part(&mut hasher, header.value);
            }
        }
        if self.config.cache_authenticated {
            for name in DEFAULT_CREDENTIAL_HEADERS.iter().copied().chain(
                self.config
                    .credential_headers
                    .iter()
                    .map(HeaderName::as_str),
            ) {
                update_part(&mut hasher, name.as_bytes());
                let mut present = false;
                for header in request
                    .headers()
                    .iter()
                    .filter(|header| header.name_eq_ignore_ascii_case(name))
                {
                    present = true;
                    update_part(&mut hasher, header.value);
                }
                update_part(&mut hasher, if present { b"1" } else { b"0" });
            }
            #[cfg(feature = "authorization")]
            if let Some(principal) = principal {
                let Ok(serialized) = serde_json::to_vec(principal) else {
                    return None;
                };
                update_part(&mut hasher, b"principal");
                update_part(&mut hasher, &serialized);
            }
        }
        Some(format!("{CACHE_KEY_PREFIX}{}", hex(&hasher.finalize())))
    }

    async fn finish_response(
        &self,
        mut response: Response,
        evaluation: &CacheEvaluation,
    ) -> Response {
        if !evaluation.safe {
            return response;
        }
        if response.status() == StatusCode::OK
            && response.headers().get(&header::ETAG).is_none()
            && let ResponseBody::Full(body) = response.body()
        {
            let mut hasher = Sha256::new();
            hasher.update(body);
            let etag = format!("W/\"{}\"", hex(&hasher.finalize()));
            if let Ok(value) = HeaderValue::from_str(&etag) {
                response.headers_mut().insert(header::ETAG, value);
            }
        }

        if let Some(key) = &evaluation.key
            && !evaluation.is_head
            && is_cacheable(&response, &self.config)
        {
            let ResponseBody::Full(body) = response.body() else {
                return response;
            };
            let is_cacheable = response.headers().get(&header::ETAG).is_some()
                && !response
                    .headers()
                    .iter()
                    .any(|(name, _)| *name == header::SET_COOKIE);
            if is_cacheable {
                let now = self.clock.now();
                let Some(expires_at) = now.checked_add(self.config.ttl) else {
                    return response;
                };
                let mut headers = HeaderMap::new();
                for (name, value) in response.headers().iter() {
                    headers.append(name.clone(), value.clone());
                }
                let cached = CachedResponse {
                    status: response.status(),
                    headers,
                    body: body.clone(),
                    stored_at: now,
                    expires_at,
                };
                self.store.put(key, cached).await;
            }
        }

        if etag_matches(&response, &evaluation.if_none_match) {
            return not_modified(&response);
        }
        response
    }
}

struct CacheEvaluation {
    safe: bool,
    is_head: bool,
    key: Option<String>,
    if_none_match: Vec<Vec<u8>>,
}

impl<S> Middleware<S> for ResponseCache
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let evaluation = self.evaluate(&ctx);
            let now = self.clock.now();
            if let Some(key) = &evaluation.key
                && let Some(cached) = self.store.get(key).await
                && cached.expires_at > now
            {
                let mut response = response_from_cached(cached, now);
                if etag_matches(&response, &evaluation.if_none_match) {
                    response = not_modified(&response);
                }
                return response;
            }
            let response = next.run(ctx).await;
            self.finish_response(response, &evaluation).await
        })
    }
}

fn response_from_cached(cached: CachedResponse, now: SystemTime) -> Response {
    let CachedResponse {
        status,
        headers,
        body,
        stored_at,
        ..
    } = cached;
    // Replay the complete cached representation even for HEAD. The HTTP engines
    // suppress the body for HEAD and derive `Content-Length` from the body;
    // replacing it here would leave later response middleware (compression, in
    // particular) unable to reproduce GET's representation headers.
    let mut response = Response::new(status, ResponseBody::full(body));
    for (name, value) in &headers {
        if *name == header::AGE {
            continue;
        }
        response.headers_mut().append(name.clone(), value.clone());
    }
    let age = now.duration_since(stored_at).unwrap_or_default().as_secs();
    if let Ok(value) = HeaderValue::from_str(&age.to_string()) {
        response.headers_mut().insert(header::AGE, value);
    }
    response
}

fn not_modified(response: &Response) -> Response {
    let mut response_304 = Response::empty(StatusCode::NOT_MODIFIED);
    for (name, value) in response.headers().iter() {
        response_304
            .headers_mut()
            .append(name.clone(), value.clone());
    }
    response_304.headers_mut().remove(&header::CONTENT_LENGTH);
    response_304
}

fn etag_matches(response: &Response, if_none_match: &[Vec<u8>]) -> bool {
    let Some(etag) = response.headers().get(&header::ETAG) else {
        return false;
    };
    let etag = etag.as_bytes();
    for value in if_none_match {
        for candidate in value.split(|byte| *byte == b',') {
            let candidate = trim_ascii(candidate);
            if candidate == b"*" || weak_etag_eq(candidate, etag) {
                return true;
            }
        }
    }
    false
}

fn weak_etag_eq(left: &[u8], right: &[u8]) -> bool {
    fn strip(mut value: &[u8]) -> &[u8] {
        value = trim_ascii(value);
        if let Some(rest) = value
            .strip_prefix(b"W/")
            .or_else(|| value.strip_prefix(b"w/"))
        {
            value = trim_ascii(rest);
        }
        value
    }
    strip(left) == strip(right)
}

fn trim_ascii(mut value: &[u8]) -> &[u8] {
    while let Some((first, rest)) = value.split_first() {
        if first.is_ascii_whitespace() {
            value = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = value.split_last() {
        if last.is_ascii_whitespace() {
            value = rest;
        } else {
            break;
        }
    }
    value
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

fn request_cache_control_bypasses(request: &Request<'_>) -> bool {
    for header in request
        .headers()
        .iter()
        .filter(|header| header.name_eq_ignore_ascii_case("cache-control"))
    {
        let Ok(text) = std::str::from_utf8(header.value) else {
            return true;
        };
        let Some(directives) = parse_cache_control(text) else {
            return true;
        };
        if directives
            .iter()
            .any(CacheControlDirective::bypasses_request_cache)
        {
            return true;
        }
    }
    false
}

fn response_cache_control_forbids(response: &Response) -> bool {
    for (name, value) in response.headers().iter() {
        if *name != header::CACHE_CONTROL {
            continue;
        }
        let Ok(text) = value.to_str() else {
            return true;
        };
        let Some(directives) = parse_cache_control(text) else {
            return true;
        };
        if directives
            .iter()
            .any(CacheControlDirective::forbids_shared_cache)
        {
            return true;
        }
    }
    false
}

struct CacheControlDirective<'a> {
    name: &'a str,
    value: Option<&'a str>,
}

impl CacheControlDirective<'_> {
    fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }

    fn delta_seconds(&self) -> Option<u64> {
        self.value?.parse().ok()
    }

    fn forbids_shared_cache(&self) -> bool {
        if self.is("private") || self.is("no-store") || self.is("no-cache") {
            return true;
        }
        (self.is("max-age") || self.is("s-maxage"))
            && self.delta_seconds().is_none_or(|seconds| seconds == 0)
    }

    fn bypasses_request_cache(&self) -> bool {
        if self.is("no-store") || self.is("no-cache") {
            return true;
        }
        self.is("max-age") && self.delta_seconds().is_none_or(|seconds| seconds == 0)
    }
}

fn parse_cache_control(value: &str) -> Option<Vec<CacheControlDirective<'_>>> {
    let mut directives = Vec::new();
    for raw in split_cache_control(value)? {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let (name, value) = match raw.split_once('=') {
            Some((name, value)) => (name.trim(), Some(value)),
            None => (raw, None),
        };
        if name.is_empty() {
            return None;
        }
        let value = match value {
            Some(value) => Some(unquote_cache_control_value(value)?),
            None => None,
        };
        directives.push(CacheControlDirective { name, value });
    }
    Some(directives)
}

fn split_cache_control(value: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ',' if !quoted => {
                parts.push(&value[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    if quoted || escaped {
        return None;
    }
    parts.push(&value[start..]);
    Some(parts)
}

fn unquote_cache_control_value(value: &str) -> Option<&str> {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('"') {
        rest.strip_suffix('"')
    } else if value.contains('"') {
        None
    } else {
        Some(value)
    }
}

fn is_cacheable(response: &Response, config: &ResponseCacheConfig) -> bool {
    if response.status() != StatusCode::OK
        || response.headers().get(&header::SET_COOKIE).is_some()
        || response.headers().get(&header::CONTENT_RANGE).is_some()
        || response_cache_control_forbids(response)
    {
        return false;
    }
    let ResponseBody::Full(body) = response.body() else {
        return false;
    };
    if body.len() > config.max_body_bytes {
        return false;
    }
    for (name, value) in response.headers().iter() {
        if *name != header::VARY {
            continue;
        }
        let Ok(text) = value.to_str() else {
            return false;
        };
        for token in text.split(',') {
            let token = token.trim();
            if token == "*" {
                return false;
            }
            let Ok(name) = HeaderName::from_bytes(token.as_bytes()) else {
                return false;
            };
            if !config.vary_headers.contains(&name) {
                return false;
            }
        }
    }
    true
}

/// Build a `Cache-Control` response header.
#[derive(Debug, Clone, Default)]
pub struct CacheControl {
    directives: Vec<String>,
}

impl CacheControl {
    /// Create an empty directive list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add `public`.
    pub fn public(mut self) -> Self {
        self.directives.push("public".to_owned());
        self
    }

    /// Add `private`.
    pub fn private(mut self) -> Self {
        self.directives.push("private".to_owned());
        self
    }

    /// Add `no-store`.
    pub fn no_store(mut self) -> Self {
        self.directives.push("no-store".to_owned());
        self
    }

    /// Add `no-cache`.
    pub fn no_cache(mut self) -> Self {
        self.directives.push("no-cache".to_owned());
        self
    }

    /// Add `max-age=<seconds>`.
    pub fn max_age(mut self, seconds: u64) -> Self {
        self.directives.push(format!("max-age={seconds}"));
        self
    }

    /// Add `s-maxage=<seconds>`.
    pub fn s_maxage(mut self, seconds: u64) -> Self {
        self.directives.push(format!("s-maxage={seconds}"));
        self
    }

    /// Add `must-revalidate`.
    pub fn must_revalidate(mut self) -> Self {
        self.directives.push("must-revalidate".to_owned());
        self
    }

    /// Add `immutable`.
    pub fn immutable(mut self) -> Self {
        self.directives.push("immutable".to_owned());
        self
    }

    /// Render the header value.
    pub fn header_value(&self) -> Result<HeaderValue, http::header::InvalidHeaderValue> {
        HeaderValue::from_str(&self.directives.join(", "))
    }
}
