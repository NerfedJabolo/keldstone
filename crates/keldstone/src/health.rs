//! Liveness and readiness handlers with explicit JSON status bodies.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use http::StatusCode;
use http::header::{self, HeaderValue};
use serde_json::{Map, Value, json};

use crate::{RawCtx, RawHandler, Response};

type HealthCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// Readiness checks for a service.
#[derive(Clone, Default)]
pub struct Health {
    checks: Vec<(String, HealthCheck)>,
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

    /// Return the liveness handler.
    pub fn liveness() -> Liveness {
        Liveness
    }

    /// Whether all configured checks currently pass.
    pub fn is_ready(&self) -> bool {
        self.checks.iter().all(|(_, check)| run_check(check))
    }

    /// Build the readiness response.
    pub fn readiness_response(&self) -> Response {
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
        let response = self.readiness_response();
        Box::pin(async move { response })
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
