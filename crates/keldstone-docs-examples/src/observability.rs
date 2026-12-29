//! Metrics, health endpoints, and ordered HTTP/worker/lifecycle shutdown.
//!
//! Backs `docs/framework.md#observability-and-health`,
//! `docs/recipes.md#observability-and-ordered-shutdown`, and
//! `docs/cookbook.md#metrics-and-health`.

use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keldstone::testing::TestClient;
use keldstone::{App, Ctx, Health, Metrics, NoContent, ServerConfig};
use keldstone_jobs::{Job, JobClient, JobStatus, Worker};
use keldstone_stack::{AppRuntime, Lifecycle, LifecycleState};
use keldstone_telemetry::TelemetryGuard;

/// Readiness check state shared with the application.
pub type ReadyFlag = Arc<AtomicBool>;

async fn ping(_ctx: Ctx<(), ()>) -> NoContent {
    NoContent
}

/// Build an app with route-template metrics and liveness/readiness endpoints.
pub fn observability_app(ready: ReadyFlag) -> App<()> {
    let metrics = Metrics::new();
    let mut app = App::new(()).with_metrics(metrics.clone());
    app.get("/ping")
        .input::<()>()
        .handle(ping)
        .expect("valid route");
    app.serve_metrics("/metrics", metrics)
        .expect("valid metrics route");
    app.serve_liveness("/health/live")
        .expect("valid liveness route");
    app.serve_readiness(
        "/health/ready",
        Health::new().check("database", move || ready.load(Ordering::SeqCst)),
    )
    .expect("valid readiness route");
    app
}

/// Check metrics, liveness, and readiness through the test client.
pub async fn endpoints_demo() -> Result<(), Box<dyn Error>> {
    let ready = Arc::new(AtomicBool::new(true));
    let client = TestClient::new(observability_app(Arc::clone(&ready)));

    let live = client.get("/health/live").send().await?;
    if live.status().as_u16() != 200 {
        return Err(format!("liveness returned {}", live.status()).into());
    }
    let ready_response = client.get("/health/ready").send().await?;
    if ready_response.status().as_u16() != 200 {
        return Err(format!("readiness returned {}", ready_response.status()).into());
    }
    ready.store(false, Ordering::SeqCst);
    let not_ready = client.get("/health/ready").send().await?;
    if not_ready.status().as_u16() != 503 {
        return Err(format!("failing readiness returned {}", not_ready.status()).into());
    }
    client.get("/ping").send().await?;
    let metrics = client.get("/metrics").send().await?;
    let text = metrics.text()?;
    if !text.contains("keldstone_http_requests_total") || !text.contains("route=\"/ping\"") {
        return Err("metrics endpoint did not expose the registered route template".into());
    }
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ShutdownJob {
    id: u32,
}

impl Job for ShutdownJob {
    const NAME: &'static str = "shutdown_demo";
}

/// Exercise ordered shutdown: drain HTTP, drain the worker, stop hooks, flush
/// telemetry. Pass `None` for telemetry to keep tests independent of a global
/// tracing subscriber.
pub async fn shutdown_demo(telemetry: Option<TelemetryGuard>) -> Result<String, Box<dyn Error>> {
    let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let start_events = Arc::clone(&events);
    let stop_events = Arc::clone(&events);
    let lifecycle = Lifecycle::new().with_callbacks(
        "docs-example",
        move || {
            let events = Arc::clone(&start_events);
            async move {
                if let Ok(mut events) = events.lock() {
                    events.push("start");
                }
                Ok(())
            }
        },
        move || {
            let events = Arc::clone(&stop_events);
            async move {
                if let Ok(mut events) = events.lock() {
                    events.push("stop");
                }
                Ok(())
            }
        },
    );
    let lifecycle_state = lifecycle.clone();

    let jobs = JobClient::memory();
    let job_id = jobs.enqueue(ShutdownJob { id: 1 }).await?;
    let worker = Worker::new(jobs.clone(), ())
        .register::<ShutdownJob, _, _>(|_ctx, _job| async move { Ok(()) })
        .poll_interval(Duration::from_millis(5))
        .spawn_until(std::future::pending::<()>());

    let app = App::new(());
    let (server, handle) = app.bind("127.0.0.1:0", ServerConfig::default()).await?;
    let wait_client = jobs.clone();
    let wait_job = job_id.clone();
    let mut runtime = AppRuntime::new(server, handle)
        .with_worker(worker)
        .with_lifecycle(lifecycle);
    if let Some(guard) = telemetry {
        runtime = runtime.with_telemetry(guard);
    }
    runtime
        .serve_until(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                let finished = wait_client
                    .get(&wait_job)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|summary| summary.status == JobStatus::Completed);
                if finished || tokio::time::Instant::now() >= deadline {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;

    let summary = jobs
        .get(&job_id)
        .await?
        .ok_or("worker job disappeared during shutdown")?;
    if summary.status != JobStatus::Completed {
        return Err(format!("worker did not drain its job: {}", summary.status).into());
    }
    if lifecycle_state.state() != LifecycleState::Stopped {
        return Err("lifecycle hooks did not stop".into());
    }
    let events = events
        .lock()
        .map_err(|_| "lifecycle log lock poisoned")?
        .clone();
    if events != ["start", "stop"] {
        return Err(format!("unexpected lifecycle order: {events:?}").into());
    }
    Ok("metrics, health, worker draining, and ordered lifecycle shutdown verified".to_owned())
}
