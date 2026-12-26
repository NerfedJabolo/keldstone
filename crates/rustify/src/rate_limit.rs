//! Bounded in-memory rate limiting.
//!
//! Enable the `rate-limit` feature. The default key is the trusted client IP
//! (or the peer address), with an optional key header override.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use http::StatusCode;
use http::header::HeaderName;
use http::header::HeaderValue;

use crate::{ClientIp, Middleware, NextHttp, ProblemDetails, RequestContext, ResponseFuture};

const RATE_LIMIT_LIMIT: HeaderName = HeaderName::from_static("ratelimit-limit");
const RATE_LIMIT_REMAINING: HeaderName = HeaderName::from_static("ratelimit-remaining");
const RATE_LIMIT_RESET: HeaderName = HeaderName::from_static("ratelimit-reset");

/// Bounded fixed-window rate-limit middleware.
#[derive(Clone)]
pub struct RateLimit {
    limit: u32,
    window: Duration,
    key_header: Option<HeaderName>,
    backend: RateLimitBackend,
}

#[derive(Clone)]
enum RateLimitBackend {
    Memory {
        state: Arc<Mutex<RateLimitState>>,
        max_entries: usize,
    },
    Custom(Arc<dyn RateLimitStore>),
}

struct RateLimitState {
    buckets: HashMap<String, Bucket>,
}

struct Bucket {
    window_start: Instant,
    count: u32,
}

/// One rate-limit decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitDecision {
    /// Whether the request is allowed.
    pub allowed: bool,
    /// Remaining requests in the current window.
    pub remaining: u32,
    /// Seconds until the window resets.
    pub reset_seconds: u64,
}

/// A rate-limit store failure.
#[derive(Debug, Clone)]
pub struct RateLimitStoreError {
    message: String,
}

impl RateLimitStoreError {
    /// Create a store error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for RateLimitStoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RateLimitStoreError {}

/// A boxed rate-limit store future.
pub type RateLimitStoreFuture<'a> =
    Pin<Box<dyn Future<Output = Result<RateLimitDecision, RateLimitStoreError>> + Send + 'a>>;

/// A pluggable fixed-window rate-limit store.
pub trait RateLimitStore: Send + Sync + 'static {
    /// Record and decide one request for `key`.
    fn decide<'a>(&'a self, key: &'a str, limit: u32, window: Duration)
    -> RateLimitStoreFuture<'a>;
}

impl<T: RateLimitStore + ?Sized> RateLimitStore for Arc<T> {
    fn decide<'a>(
        &'a self,
        key: &'a str,
        limit: u32,
        window: Duration,
    ) -> RateLimitStoreFuture<'a> {
        (**self).decide(key, limit, window)
    }
}

impl RateLimit {
    /// Limit each key to `limit` requests per `window`.
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit,
            window: window.max(Duration::from_millis(1)),
            key_header: None,
            backend: RateLimitBackend::Memory {
                state: Arc::new(Mutex::new(RateLimitState {
                    buckets: HashMap::new(),
                })),
                max_entries: 4096,
            },
        }
    }

    /// Use a request header as the key before falling back to client IP.
    pub fn key_header(mut self, header: HeaderName) -> Self {
        self.key_header = Some(header);
        self
    }

    /// Set the maximum number of remembered keys.
    pub fn max_entries(mut self, max_entries: usize) -> Self {
        if let RateLimitBackend::Memory {
            max_entries: current,
            ..
        } = &mut self.backend
        {
            *current = max_entries.max(1);
        }
        self
    }

    /// Use a custom store, such as the official Redis store.
    ///
    /// Store errors fail open; the request proceeds without rate-limit headers.
    pub fn with_store<S>(mut self, store: S) -> Self
    where
        S: RateLimitStore,
    {
        self.backend = RateLimitBackend::Custom(Arc::new(store));
        self
    }
}

impl<S> Middleware<S> for RateLimit
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        let key = request_key(&ctx, self.key_header.as_ref());
        Box::pin(async move {
            let decision = match &self.backend {
                RateLimitBackend::Memory { state, max_entries } => {
                    let Ok(mut state) = state.lock() else {
                        return next.run(ctx).await;
                    };
                    state.decide(key, self.limit, self.window, *max_entries, Instant::now())
                }
                RateLimitBackend::Custom(store) => {
                    match store.decide(&key, self.limit, self.window).await {
                        Ok(decision) => decision,
                        Err(_) => return next.run(ctx).await,
                    }
                }
            };

            if !decision.allowed {
                let mut response = crate::response::problem_response(
                    &ProblemDetails::new(StatusCode::TOO_MANY_REQUESTS, "Too Many Requests")
                        .with_detail("rate limit exceeded; retry later"),
                );
                apply_headers(
                    &mut response,
                    self.limit,
                    decision.remaining,
                    decision.reset_seconds,
                );
                response.headers_mut().insert(
                    http::header::RETRY_AFTER,
                    HeaderValue::from_str(&decision.reset_seconds.to_string())
                        .unwrap_or_else(|_| HeaderValue::from_static("1")),
                );
                return response;
            }

            let mut response = next.run(ctx).await;
            apply_headers(
                &mut response,
                self.limit,
                decision.remaining,
                decision.reset_seconds,
            );
            response
        })
    }
}

impl RateLimitState {
    fn decide(
        &mut self,
        key: String,
        limit: u32,
        window: Duration,
        max_entries: usize,
        now: Instant,
    ) -> RateLimitDecision {
        if !self.buckets.contains_key(&key) && self.buckets.len() >= max_entries {
            self.buckets
                .retain(|_, bucket| now.duration_since(bucket.window_start) < window);
            if self.buckets.len() >= max_entries
                && let Some(oldest) = self
                    .buckets
                    .iter()
                    .min_by_key(|(_, bucket)| bucket.window_start)
                    .map(|(key, _)| key.clone())
            {
                self.buckets.remove(&oldest);
            }
        }
        let bucket = self.buckets.entry(key).or_insert_with(|| Bucket {
            window_start: now,
            count: 0,
        });
        if now.duration_since(bucket.window_start) >= window {
            bucket.window_start = now;
            bucket.count = 0;
        }
        bucket.count = bucket.count.saturating_add(1);
        let allowed = bucket.count <= limit;
        let remaining = limit.saturating_sub(bucket.count);
        let elapsed = now.duration_since(bucket.window_start);
        let reset = window.saturating_sub(elapsed);
        let reset_seconds = ((reset.as_millis() as u64).saturating_add(999) / 1000).max(1);
        RateLimitDecision {
            allowed,
            remaining,
            reset_seconds,
        }
    }
}

fn request_key<S>(ctx: &RequestContext<'_, S>, key_header: Option<&HeaderName>) -> String {
    if let Some(header) = key_header
        && let Some(value) = ctx.headers().get(header.as_str())
        && let Ok(value) = std::str::from_utf8(value)
        && !value.is_empty()
    {
        return format!("header:{value}");
    }
    if let Some(client) = ctx.extensions().get::<ClientIp>() {
        return format!("ip:{}", client.ip());
    }
    if let Some(peer) = ctx.peer_addr() {
        return format!("ip:{}", peer.ip());
    }
    "unknown".to_owned()
}

fn apply_headers(response: &mut crate::Response, limit: u32, remaining: u32, reset_seconds: u64) {
    if let Ok(value) = HeaderValue::from_str(&limit.to_string()) {
        response.headers_mut().insert(RATE_LIMIT_LIMIT, value);
    }
    if let Ok(value) = HeaderValue::from_str(&remaining.to_string()) {
        response.headers_mut().insert(RATE_LIMIT_REMAINING, value);
    }
    if let Ok(value) = HeaderValue::from_str(&reset_seconds.to_string()) {
        response.headers_mut().insert(RATE_LIMIT_RESET, value);
    }
}
