//! Opt-in request limits and load-shedding middleware.
//!
//! `ConcurrencyLimit`, `Timeout`, and `BodyLimit` are request middleware and
//! can be applied at the app or group level. `ConcurrencyLimit` and `Timeout`
//! also implement the typed route `Layer` trait. `BodyLimit` is intentionally
//! middleware-only because typed route layers run after the request body has
//! been decoded and no longer carry the full request body.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use http::header::{HeaderValue, RETRY_AFTER};
use tokio::sync::Semaphore;

use crate::cancellation::CancellationToken;
use crate::layer::{Layer, Middleware, Next, NextHttp, RequestContext, ResponseFuture};
use crate::{Ctx, ProblemDetails, Response};

/// Reject requests when a configured number of inner pipelines are running.
///
/// The limit is enforced with a shared permit pool. By default an unavailable
/// permit rejects immediately with `503 Service Unavailable`; use
/// [`ConcurrencyLimit::queue_timeout`] to wait briefly before rejecting.
#[derive(Debug, Clone)]
pub struct ConcurrencyLimit {
    permits: Arc<Semaphore>,
    queue_timeout: Option<Duration>,
}

impl ConcurrencyLimit {
    /// Create a concurrency limit.
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(max_concurrent)),
            queue_timeout: None,
        }
    }

    /// Wait up to `timeout` for a permit before returning 503.
    pub fn queue_timeout(mut self, timeout: Duration) -> Self {
        self.queue_timeout = Some(timeout);
        self
    }

    async fn acquire(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        match self.permits.clone().try_acquire_owned() {
            Ok(permit) => Some(permit),
            Err(tokio::sync::TryAcquireError::Closed) => None,
            Err(tokio::sync::TryAcquireError::NoPermits) => match self.queue_timeout {
                Some(duration) => {
                    match tokio::time::timeout(duration, self.permits.clone().acquire_owned()).await
                    {
                        Ok(Ok(permit)) => Some(permit),
                        _ => None,
                    }
                }
                None => None,
            },
        }
    }

    fn unavailable(&self) -> Response {
        let mut response = limit_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service Unavailable",
            "request concurrency limit reached",
        );
        response
            .headers_mut()
            .insert(RETRY_AFTER, HeaderValue::from_static("1"));
        response
    }
}

/// Bound the time an inner request pipeline may run.
///
/// The limit is shorter than the app's global handler budget when configured
/// that way; the global budget still applies outside route middleware. On
/// timeout a cooperative [`CancellationToken`] extension, when present, is
/// cancelled and a 504 Problem Details response is returned.
#[derive(Debug, Clone)]
pub struct Timeout {
    timeout: Duration,
}

impl Timeout {
    /// Create a request timeout wrapper.
    pub fn new(timeout: Duration) -> Self {
        Self { timeout }
    }

    /// The configured timeout.
    pub fn duration(&self) -> Duration {
        self.timeout
    }

    async fn run<F>(&self, token: Option<CancellationToken>, future: F) -> Response
    where
        F: Future<Output = Response>,
    {
        match tokio::time::timeout(self.timeout, future).await {
            Ok(response) => response,
            Err(_) => {
                if let Some(token) = token {
                    token.cancel();
                }
                limit_response(
                    StatusCode::GATEWAY_TIMEOUT,
                    "Gateway Timeout",
                    "request exceeded its configured timeout",
                )
            }
        }
    }
}

/// Reject bodies larger than a configured size.
///
/// This middleware runs after the engine buffers a typed/JSON request body. It
/// checks `Content-Length` and the buffered body length, so it also catches
/// oversized streaming requests that declare a length. Unbounded streaming
/// bodies without `Content-Length` are not bounded here; use the engine-level
/// [`keldstone_http::Limits::max_body_bytes`] as the pre-read global guard.
#[derive(Debug, Clone)]
pub struct BodyLimit {
    max_bytes: u64,
}

impl BodyLimit {
    /// Create a body-size limit in bytes.
    pub fn new(max_bytes: u64) -> Self {
        Self { max_bytes }
    }

    /// The configured limit in bytes.
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }
}

impl<S> Middleware<S> for ConcurrencyLimit
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let Some(permit) = self.acquire().await else {
                return self.unavailable();
            };
            let response = next.run(ctx).await;
            drop(permit);
            response
        })
    }
}

impl<C, S> Layer<C, S> for ConcurrencyLimit
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: Ctx<C, S>, next: Next<'a, C, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let Some(permit) = self.acquire().await else {
                return self.unavailable();
            };
            let response = next.run(ctx).await;
            drop(permit);
            response
        })
    }
}

impl<S> Middleware<S> for Timeout
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let token = ctx.extensions().get::<CancellationToken>().cloned();
            self.run(token, next.run(ctx)).await
        })
    }
}

impl<C, S> Layer<C, S> for Timeout
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: Ctx<C, S>, next: Next<'a, C, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let token = ctx.extensions().get::<CancellationToken>().cloned();
            self.run(token, next.run(ctx)).await
        })
    }
}

impl<S> Middleware<S> for BodyLimit
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let request = ctx.request();
            let declared = request
                .headers()
                .get("content-length")
                .and_then(|value| std::str::from_utf8(value).ok())
                .and_then(|value| value.trim().parse::<u64>().ok());
            let actual = request.body().len() as u64;
            if declared.is_some_and(|length| length > self.max_bytes) || actual > self.max_bytes {
                return limit_response(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Payload Too Large",
                    "request body exceeds the configured limit",
                );
            }
            if let Some(stream) = request.body_stream() {
                stream.set_byte_limit(self.max_bytes).await;
            }
            next.run(ctx).await
        })
    }
}

fn limit_response(status: StatusCode, title: &'static str, detail: &'static str) -> Response {
    crate::response::problem_response(&ProblemDetails::new(status, title).with_detail(detail))
}
