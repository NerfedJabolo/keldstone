//! Bounded in-memory rate limiting.
//!
//! Enable the `rate-limit` feature. The default key is the trusted client IP
//! (or the peer address), with an optional key header override.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::StatusCode;
use http::header::HeaderName;
use http::header::HeaderValue;
use keldstone_clock::{Clock, SystemClock};

use crate::{ClientIp, Middleware, NextHttp, ProblemDetails, RequestContext, ResponseFuture};

const RATE_LIMIT_LIMIT: HeaderName = HeaderName::from_static("ratelimit-limit");
const RATE_LIMIT_REMAINING: HeaderName = HeaderName::from_static("ratelimit-remaining");
const RATE_LIMIT_RESET: HeaderName = HeaderName::from_static("ratelimit-reset");

/// Bounded fixed-window rate-limit middleware.
#[derive(Clone)]
pub struct RateLimit {
    limit: u32,
    window: Duration,
    algorithm: RateLimitAlgorithm,
    key_header: Option<HeaderName>,
    backend: RateLimitBackend,
    clock: Arc<dyn Clock>,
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
    last_seen: Duration,
    state: BucketState,
}

enum BucketState {
    Fixed {
        window_start: Duration,
        count: u32,
    },
    Sliding {
        window_start: Duration,
        current: u32,
        previous: u32,
    },
    Token {
        tokens: f64,
        last_refill: Duration,
    },
}

/// Rate-limit accounting algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RateLimitAlgorithm {
    /// Fixed window, the historical default.
    #[default]
    FixedWindow,
    /// Weighted counter across the current and previous window.
    SlidingWindowCounter,
    /// Token bucket with capacity equal to the limit and full refill per window.
    TokenBucket,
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
    kind: RateLimitStoreErrorKind,
}

/// Error category for a rate-limit store failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitStoreErrorKind {
    /// The store is unavailable or had an I/O failure.
    Unavailable,
    /// The store does not implement the requested algorithm.
    Unsupported,
}

impl RateLimitStoreError {
    /// Create a store error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: RateLimitStoreErrorKind::Unavailable,
        }
    }

    /// Create an unsupported-algorithm error.
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: RateLimitStoreErrorKind::Unsupported,
        }
    }

    /// The failure category.
    pub fn kind(&self) -> RateLimitStoreErrorKind {
        self.kind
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

    /// Record and decide using a specific algorithm.
    ///
    /// Implementations that only support fixed windows can omit this method;
    /// all other algorithms return an unsupported error.
    fn decide_with<'a>(
        &'a self,
        key: &'a str,
        algorithm: RateLimitAlgorithm,
        limit: u32,
        window: Duration,
    ) -> RateLimitStoreFuture<'a> {
        match algorithm {
            RateLimitAlgorithm::FixedWindow => self.decide(key, limit, window),
            _ => Box::pin(async {
                Err(RateLimitStoreError::unsupported(
                    "rate-limit store does not support this algorithm",
                ))
            }),
        }
    }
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

    fn decide_with<'a>(
        &'a self,
        key: &'a str,
        algorithm: RateLimitAlgorithm,
        limit: u32,
        window: Duration,
    ) -> RateLimitStoreFuture<'a> {
        (**self).decide_with(key, algorithm, limit, window)
    }
}

impl RateLimit {
    /// Limit each key to `limit` requests per `window`.
    pub fn new(limit: u32, window: Duration) -> Self {
        Self {
            limit,
            window: window.max(Duration::from_millis(1)),
            algorithm: RateLimitAlgorithm::FixedWindow,
            key_header: None,
            backend: RateLimitBackend::Memory {
                state: Arc::new(Mutex::new(RateLimitState {
                    buckets: HashMap::new(),
                })),
                max_entries: 4096,
            },
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Replace the clock used for rate-limit window calculations.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Select the rate-limit algorithm.
    pub fn algorithm(mut self, algorithm: RateLimitAlgorithm) -> Self {
        self.algorithm = algorithm;
        self
    }

    /// Use a sliding-window counter.
    pub fn sliding_window(limit: u32, window: Duration) -> Self {
        Self::new(limit, window).algorithm(RateLimitAlgorithm::SlidingWindowCounter)
    }

    /// Use a token bucket.
    pub fn token_bucket(limit: u32, window: Duration) -> Self {
        Self::new(limit, window).algorithm(RateLimitAlgorithm::TokenBucket)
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
                    state.decide(
                        key,
                        self.limit,
                        self.window,
                        *max_entries,
                        self.clock.monotonic(),
                        self.algorithm,
                    )
                }
                RateLimitBackend::Custom(store) => {
                    match store
                        .decide_with(&key, self.algorithm, self.limit, self.window)
                        .await
                    {
                        Ok(decision) => decision,
                        Err(error) if error.kind() == RateLimitStoreErrorKind::Unsupported => {
                            return crate::response::internal_server_error();
                        }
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
        now: Duration,
        algorithm: RateLimitAlgorithm,
    ) -> RateLimitDecision {
        if let Some(bucket) = self.buckets.get(&key)
            && !matches_algorithm(bucket, algorithm)
        {
            self.buckets.remove(&key);
        }
        if !self.buckets.contains_key(&key) && self.buckets.len() >= max_entries {
            self.buckets
                .retain(|_, bucket| now.saturating_sub(bucket.last_seen) < window);
            if self.buckets.len() >= max_entries
                && let Some(oldest) = self
                    .buckets
                    .iter()
                    .min_by_key(|(_, bucket)| bucket.last_seen)
                    .map(|(key, _)| key.clone())
            {
                self.buckets.remove(&oldest);
            }
        }
        let bucket = self.buckets.entry(key).or_insert_with(|| Bucket {
            last_seen: now,
            state: new_bucket_state(algorithm, now, limit),
        });
        bucket.last_seen = now;
        match (algorithm, &mut bucket.state) {
            (
                RateLimitAlgorithm::FixedWindow,
                BucketState::Fixed {
                    window_start,
                    count,
                },
            ) => {
                if now.saturating_sub(*window_start) >= window {
                    *window_start = now;
                    *count = 0;
                }
                *count = count.saturating_add(1);
                let allowed = *count <= limit;
                let remaining = limit.saturating_sub(*count);
                let elapsed = now.saturating_sub(*window_start);
                RateLimitDecision {
                    allowed,
                    remaining,
                    reset_seconds: ceil_seconds(window.saturating_sub(elapsed)),
                }
            }
            (
                RateLimitAlgorithm::SlidingWindowCounter,
                BucketState::Sliding {
                    window_start,
                    current,
                    previous,
                },
            ) => {
                let mut elapsed = now.saturating_sub(*window_start);
                if elapsed >= window {
                    let windows = elapsed.as_nanos() / window.as_nanos().max(1);
                    *previous = if windows == 1 { *current } else { 0 };
                    *current = 0;
                    let shifted = u32::try_from(windows)
                        .ok()
                        .and_then(|windows| window.checked_mul(windows))
                        .and_then(|shift| window_start.checked_add(shift));
                    *window_start = shifted.unwrap_or(now);
                    elapsed = now.saturating_sub(*window_start);
                }
                let weight = 1.0 - elapsed.as_secs_f64() / window.as_secs_f64();
                let estimated_before = f64::from(*previous) * weight + f64::from(*current);
                let allowed = estimated_before + 1.0 <= f64::from(limit) + f64::EPSILON;
                if allowed {
                    *current = current.saturating_add(1);
                }
                let estimated_after = f64::from(*previous) * weight + f64::from(*current);
                let remaining = (f64::from(limit) - estimated_after)
                    .floor()
                    .max(0.0)
                    .min(f64::from(limit)) as u32;
                RateLimitDecision {
                    allowed,
                    remaining,
                    reset_seconds: ceil_seconds(window.saturating_sub(elapsed)),
                }
            }
            (
                RateLimitAlgorithm::TokenBucket,
                BucketState::Token {
                    tokens,
                    last_refill,
                },
            ) => {
                let capacity = f64::from(limit);
                let rate = if limit == 0 {
                    0.0
                } else {
                    capacity / window.as_secs_f64()
                };
                let elapsed = now.saturating_sub(*last_refill).as_secs_f64();
                *tokens = (*tokens + elapsed * rate).min(capacity);
                *last_refill = now;
                let allowed = *tokens >= 1.0;
                if allowed {
                    *tokens -= 1.0;
                }
                let remaining = tokens.floor().max(0.0).min(capacity) as u32;
                let reset = if rate > 0.0 {
                    ((capacity - *tokens).max(0.0) / rate).max(0.0)
                } else {
                    window.as_secs_f64()
                };
                RateLimitDecision {
                    allowed,
                    remaining,
                    reset_seconds: (reset.ceil() as u64).max(1),
                }
            }
            _ => RateLimitDecision {
                allowed: false,
                remaining: 0,
                reset_seconds: ceil_seconds(window),
            },
        }
    }
}

fn new_bucket_state(algorithm: RateLimitAlgorithm, now: Duration, limit: u32) -> BucketState {
    match algorithm {
        RateLimitAlgorithm::FixedWindow => BucketState::Fixed {
            window_start: now,
            count: 0,
        },
        RateLimitAlgorithm::SlidingWindowCounter => BucketState::Sliding {
            window_start: now,
            current: 0,
            previous: 0,
        },
        RateLimitAlgorithm::TokenBucket => BucketState::Token {
            tokens: f64::from(limit),
            last_refill: now,
        },
    }
}

fn matches_algorithm(bucket: &Bucket, algorithm: RateLimitAlgorithm) -> bool {
    matches!(
        (&bucket.state, algorithm),
        (BucketState::Fixed { .. }, RateLimitAlgorithm::FixedWindow)
            | (
                BucketState::Sliding { .. },
                RateLimitAlgorithm::SlidingWindowCounter
            )
            | (BucketState::Token { .. }, RateLimitAlgorithm::TokenBucket)
    )
}

fn ceil_seconds(duration: Duration) -> u64 {
    let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    ((millis.saturating_add(999)) / 1000).max(1)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_window_resets_after_the_window() {
        let now = Duration::ZERO;
        let mut state = RateLimitState {
            buckets: HashMap::new(),
        };
        let first = state.decide(
            "k".to_owned(),
            2,
            Duration::from_secs(10),
            16,
            now,
            RateLimitAlgorithm::FixedWindow,
        );
        let second = state.decide(
            "k".to_owned(),
            2,
            Duration::from_secs(10),
            16,
            now,
            RateLimitAlgorithm::FixedWindow,
        );
        let third = state.decide(
            "k".to_owned(),
            2,
            Duration::from_secs(10),
            16,
            now,
            RateLimitAlgorithm::FixedWindow,
        );
        assert!(first.allowed && second.allowed && !third.allowed);
        let after = state.decide(
            "k".to_owned(),
            2,
            Duration::from_secs(10),
            16,
            now + Duration::from_secs(10),
            RateLimitAlgorithm::FixedWindow,
        );
        assert!(after.allowed);
        assert_eq!(after.remaining, 1);
    }

    #[test]
    fn sliding_window_counter_accounts_for_the_previous_window() {
        let now = Duration::ZERO;
        let mut state = RateLimitState {
            buckets: HashMap::new(),
        };
        for _ in 0..3 {
            let decision = state.decide(
                "k".to_owned(),
                3,
                Duration::from_secs(10),
                16,
                now,
                RateLimitAlgorithm::SlidingWindowCounter,
            );
            assert!(decision.allowed);
        }
        let denied = state.decide(
            "k".to_owned(),
            3,
            Duration::from_secs(10),
            16,
            now,
            RateLimitAlgorithm::SlidingWindowCounter,
        );
        assert!(!denied.allowed);

        let halfway = state.decide(
            "k".to_owned(),
            3,
            Duration::from_secs(10),
            16,
            now + Duration::from_secs(5),
            RateLimitAlgorithm::SlidingWindowCounter,
        );
        assert!(!halfway.allowed);

        let after_previous_window_decay = state.decide(
            "k".to_owned(),
            3,
            Duration::from_secs(10),
            16,
            now + Duration::from_secs(15),
            RateLimitAlgorithm::SlidingWindowCounter,
        );
        assert!(after_previous_window_decay.allowed);
    }

    #[test]
    fn token_bucket_refills_at_the_configured_rate() {
        let now = Duration::ZERO;
        let mut state = RateLimitState {
            buckets: HashMap::new(),
        };
        for _ in 0..2 {
            assert!(
                state
                    .decide(
                        "k".to_owned(),
                        2,
                        Duration::from_secs(10),
                        16,
                        now,
                        RateLimitAlgorithm::TokenBucket,
                    )
                    .allowed
            );
        }
        assert!(
            !state
                .decide(
                    "k".to_owned(),
                    2,
                    Duration::from_secs(10),
                    16,
                    now,
                    RateLimitAlgorithm::TokenBucket,
                )
                .allowed
        );
        let refilled = state.decide(
            "k".to_owned(),
            2,
            Duration::from_secs(10),
            16,
            now + Duration::from_secs(5),
            RateLimitAlgorithm::TokenBucket,
        );
        assert!(refilled.allowed);
        assert!(
            !state
                .decide(
                    "k".to_owned(),
                    2,
                    Duration::from_secs(10),
                    16,
                    now + Duration::from_secs(5),
                    RateLimitAlgorithm::TokenBucket,
                )
                .allowed
        );
    }
}
