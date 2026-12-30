//! Liveness and readiness handlers with explicit JSON status bodies.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use http::StatusCode;
use http::header::{self, HeaderValue};
use serde_json::{Map, Value, json};

use crate::{RawCtx, RawHandler, Response};

type HealthCheck = Arc<dyn Fn() -> bool + Send + Sync>;
type AsyncHealthCheck = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = bool> + Send>> + Send + Sync>;

const DEFAULT_ASYNC_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// Readiness checks for a service.
#[derive(Clone)]
pub struct Health {
    checks: Vec<(String, HealthCheck)>,
    async_checks: Vec<(String, AsyncHealthCheck)>,
    async_timeout: Duration,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            checks: Vec::new(),
            async_checks: Vec::new(),
            async_timeout: DEFAULT_ASYNC_CHECK_TIMEOUT,
        }
    }
}

impl Health {
    /// Create readiness checks with no requirements.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a synchronous named readiness check.
    pub fn check<F>(mut self, name: impl Into<String>, check: F) -> Self
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        self.checks.push((name.into(), Arc::new(check)));
        self
    }

    /// Add an asynchronous named readiness check.
    ///
    /// Async checks run only through [`is_ready_async`](Self::is_ready_async),
    /// [`readiness_response_async`](Self::readiness_response_async), or the
    /// `Health` handler. The synchronous helpers report not-ready while an
    /// async check is configured because they cannot evaluate it.
    pub fn check_async<F, Fut>(mut self, name: impl Into<String>, check: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        self.async_checks.push((
            name.into(),
            Arc::new(move || Box::pin(check()) as Pin<Box<dyn Future<Output = bool> + Send>>),
        ));
        self
    }

    /// Set the timeout applied to each asynchronous readiness check.
    pub fn with_async_timeout(mut self, timeout: Duration) -> Self {
        self.async_timeout = timeout;
        self
    }

    /// Return the liveness handler.
    pub fn liveness() -> Liveness {
        Liveness
    }

    /// Whether all configured checks currently pass.
    pub fn is_ready(&self) -> bool {
        self.async_checks.is_empty() && self.checks.iter().all(|(_, check)| run_check(check))
    }

    /// Build the readiness response.
    pub fn readiness_response(&self) -> Response {
        if !self.async_checks.is_empty() {
            let mut checks = Map::new();
            for (name, check) in &self.checks {
                checks.insert(name.clone(), Value::Bool(run_check(check)));
            }
            for (name, _) in &self.async_checks {
                checks.insert(name.clone(), Value::Bool(false));
            }
            return json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "status": "unavailable",
                    "checks": Value::Object(checks),
                }),
            );
        }
        let mut checks = Map::new();
        let mut ready = true;
        for (name, check) in &self.checks {
            let passed = run_check(check);
            ready &= passed;
            checks.insert(name.clone(), Value::Bool(passed));
        }
        let status = if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        json_response(
            status,
            json!({
                "status": if ready { "ok" } else { "unavailable" },
                "checks": Value::Object(checks),
            }),
        )
    }

    /// Whether all synchronous and asynchronous checks currently pass.
    pub async fn is_ready_async(&self) -> bool {
        if !self.checks.iter().all(|(_, check)| run_check(check)) {
            return false;
        }
        for (_, check) in &self.async_checks {
            if !run_async_check(check, self.async_timeout).await {
                return false;
            }
        }
        true
    }

    /// Build the readiness response, awaiting asynchronous checks.
    pub async fn readiness_response_async(&self) -> Response {
        let mut checks = Map::new();
        let mut ready = true;
        for (name, check) in &self.checks {
            let passed = run_check(check);
            ready &= passed;
            checks.insert(name.clone(), Value::Bool(passed));
        }
        for (name, check) in &self.async_checks {
            let passed = run_async_check(check, self.async_timeout).await;
            ready &= passed;
            checks.insert(name.clone(), Value::Bool(passed));
        }
        let status = if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        json_response(
            status,
            json!({
                "status": if ready { "ok" } else { "unavailable" },
                "checks": Value::Object(checks),
            }),
        )
    }

    /// Build the liveness response.
    pub fn liveness_response() -> Response {
        json_response(StatusCode::OK, json!({"status": "ok"}))
    }
}

/// A liveness handler.
#[derive(Debug, Clone, Copy, Default)]
pub struct Liveness;

impl<S> RawHandler<S> for Health
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send + 'static>>;

    fn call(&self, _ctx: RawCtx<S>) -> Self::Future {
        let health = self.clone();
        Box::pin(async move { health.readiness_response_async().await })
    }
}

impl<S> RawHandler<S> for Liveness
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send + 'static>>;

    fn call(&self, _ctx: RawCtx<S>) -> Self::Future {
        let response = Health::liveness_response();
        Box::pin(async move { response })
    }
}

fn run_check(check: &HealthCheck) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check())).unwrap_or(false)
}

async fn run_async_check(check: &AsyncHealthCheck, timeout: Duration) -> bool {
    let future = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check())) {
        Ok(future) => future,
        Err(_) => return false,
    };
    match tokio::time::timeout(timeout, std::panic::AssertUnwindSafe(future).catch_unwind()).await {
        Ok(Ok(passed)) => passed,
        Ok(Err(_)) | Err(_) => false,
    }
}

fn json_response(status: StatusCode, body: Value) -> Response {
    let body = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    let mut response = Response::full(status, body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::*;

    #[test]
    fn sync_checks_and_empty_health_report_ready() {
        let health = Health::new().check("ok", || true);
        assert!(health.is_ready());
        assert_eq!(health.readiness_response().status(), StatusCode::OK);
        assert!(Health::new().is_ready());
    }

    #[test]
    fn synchronous_helpers_do_not_claim_ready_with_async_checks() {
        let health = Health::new().check_async("db", || async { true });
        assert!(!health.is_ready());
        assert_eq!(
            health.readiness_response().status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[tokio::test]
    async fn async_checks_are_awaited_and_time_out_to_unavailable() {
        let ready = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ready);
        let health = Health::new().check_async("db", move || {
            let flag = Arc::clone(&flag);
            async move { flag.load(Ordering::SeqCst) }
        });
        assert!(!health.is_ready_async().await);
        let response = health.readiness_response_async().await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        ready.store(true, Ordering::SeqCst);
        assert!(health.is_ready_async().await);
        let response = health.readiness_response_async().await;
        assert_eq!(response.status(), StatusCode::OK);

        let blocked = Health::new()
            .check_async("slow", std::future::pending::<bool>)
            .with_async_timeout(Duration::from_millis(1));
        assert!(!blocked.is_ready_async().await);
        assert_eq!(
            blocked.readiness_response_async().await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
}
