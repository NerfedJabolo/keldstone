//! Ordered HTTP/worker/lifecycle/telemetry shutdown runner.

use std::fmt;
use std::future::Future;

use keldstone::{Server, ServerHandle};

use crate::Lifecycle;

/// One or more runtime shutdown failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeError {
    failures: Vec<String>,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.failures.join("; "))
    }
}

impl std::error::Error for RuntimeError {}

/// Coordinates graceful shutdown in a fixed order: HTTP drain, worker drain,
/// lifecycle hooks, then telemetry flush.
pub struct AppRuntime<S> {
    server: Option<Server<S>>,
    handle: Option<ServerHandle>,
    lifecycle: Option<Lifecycle>,
    #[cfg(feature = "jobs")]
    workers: Vec<keldstone_jobs::WorkerHandle>,
    telemetry: Option<keldstone_telemetry::TelemetryGuard>,
}

impl<S> AppRuntime<S> {
    /// Create a runtime for an already-bound server.
    pub fn new(server: Server<S>, handle: ServerHandle) -> Self {
        Self {
            server: Some(server),
            handle: Some(handle),
            lifecycle: None,
            #[cfg(feature = "jobs")]
            workers: Vec::new(),
            telemetry: None,
        }
    }

    /// Attach ordered lifecycle hooks.
    pub fn with_lifecycle(mut self, lifecycle: Lifecycle) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }

    /// Attach telemetry to flush after lifecycle hooks.
    pub fn with_telemetry(mut self, telemetry: keldstone_telemetry::TelemetryGuard) -> Self {
        self.telemetry = Some(telemetry);
        self
    }

    /// Attach one worker to drain before lifecycle hooks stop.
    #[cfg(feature = "jobs")]
    pub fn with_worker(mut self, worker: keldstone_jobs::WorkerHandle) -> Self {
        self.workers.push(worker);
        self
    }
}

impl<S> AppRuntime<S>
where
    S: Send + Sync + 'static,
{
    /// Serve until `shutdown` resolves, then drain resources in order.
    pub async fn serve_until<F>(mut self, shutdown: F) -> Result<(), RuntimeError>
    where
        F: Future<Output = ()>,
    {
        let mut failures = Vec::new();
        let Some(server) = self.server.take() else {
            return Err(RuntimeError {
                failures: vec!["server is not configured".to_owned()],
            });
        };
        let Some(handle) = self.handle.take() else {
            return Err(RuntimeError {
                failures: vec!["server handle is not configured".to_owned()],
            });
        };
        if let Some(lifecycle) = &self.lifecycle
            && let Err(error) = lifecycle.start().await
        {
            return Err(RuntimeError {
                failures: vec![error.to_string()],
            });
        }
        let mut task = tokio::spawn(server.serve());
        let serve_result = tokio::select! {
            result = &mut task => result,
            _ = shutdown => {
                handle.shutdown();
                task.await
            }
        };
        match serve_result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => failures.push(format!("HTTP server failed: {error}")),
            Err(error) => failures.push(format!("HTTP server task failed: {error}")),
        }
        #[cfg(feature = "jobs")]
        for worker in self.workers {
            if let Err(error) = worker.shutdown().await {
                failures.push(format!("job worker shutdown failed: {error}"));
            }
        }
        if let Some(lifecycle) = self.lifecycle.take()
            && let Err(error) = lifecycle.stop().await
        {
            failures.push(error.to_string());
        }
        if let Some(telemetry) = self.telemetry.take() {
            telemetry.shutdown();
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(RuntimeError { failures })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use keldstone::{App, ServerConfig};

    use super::*;

    #[tokio::test]
    async fn serve_until_drains_http_and_runs_lifecycle_stop() {
        let app = App::new(());
        let (server, handle) = app
            .bind("127.0.0.1:0", ServerConfig::default())
            .await
            .expect("bind");
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stopped);
        let lifecycle = Lifecycle::new().with_callbacks(
            "test",
            || Box::pin(async { Ok(()) }),
            move || {
                let flag = Arc::clone(&flag);
                Box::pin(async move {
                    flag.store(true, Ordering::SeqCst);
                    Ok(())
                })
            },
        );
        let runtime = AppRuntime::new(server, handle).with_lifecycle(lifecycle);
        runtime
            .serve_until(async {
                tokio::task::yield_now().await;
            })
            .await
            .expect("runtime shutdown");
        assert!(stopped.load(Ordering::SeqCst));
    }
}
