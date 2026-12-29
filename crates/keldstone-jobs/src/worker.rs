//! Worker runtime that claims, executes, retries, and drains jobs.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use tokio::task::JoinSet;
use tokio::task::{JoinHandle, spawn};
use tracing::Instrument;

use crate::backend::{ClaimRequest, ClaimedJob, FailRequest, JobBackend};
use crate::cancellation::JobCancellationToken;
use crate::job::{Job, JobContext, JobHandlerResult};
use crate::util::{duration_millis, retry_delay_millis};
use crate::{JobClient, JobError, JobResult};

struct RawJobError {
    message: String,
    retry: bool,
}

impl RawJobError {
    fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retry: false,
        }
    }

    fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retry: true,
        }
    }
}

type RawFuture = Pin<Box<dyn Future<Output = Result<(), RawJobError>> + Send + 'static>>;
type RawHandler<S> = Arc<dyn Fn(JobContext<S>, Value) -> RawFuture + Send + Sync + 'static>;

/// A configured job worker.
pub struct Worker<S> {
    client: JobClient,
    state: Arc<S>,
    handlers: HashMap<String, RawHandler<S>>,
    queues: Vec<String>,
    concurrency: usize,
    poll_interval: Duration,
    lease_duration: Duration,
    worker_id: String,
    wakeups: bool,
}

/// Handle to a spawned worker task. Dropping the handle does not stop the
/// worker; call [`WorkerHandle::shutdown`] during application shutdown.
pub struct WorkerHandle {
    shutdown: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    task: Mutex<Option<JoinHandle<JobResult<()>>>>,
}

impl WorkerHandle {
    /// Signal the worker to drain in-flight jobs and await its task.
    pub async fn shutdown(&self) -> JobResult<()> {
        if let Ok(mut sender) = self.shutdown.lock()
            && let Some(sender) = sender.take()
        {
            let _ = sender.send(());
        }
        let task = self.task.lock().ok().and_then(|mut task| task.take());
        match task {
            Some(task) => task
                .await
                .map_err(|_| crate::JobError::new("job worker task failed"))?,
            None => Ok(()),
        }
    }
}

impl<S> Worker<S> {
    /// Create a worker that shares application state and a job backend.
    pub fn new(client: JobClient, state: S) -> Self {
        Self {
            client,
            state: Arc::new(state),
            handlers: HashMap::new(),
            queues: vec!["default".to_owned()],
            concurrency: 1,
            poll_interval: Duration::from_millis(100),
            lease_duration: Duration::from_secs(30),
            worker_id: format!("worker-{}", uuid::Uuid::new_v4()),
            wakeups: false,
        }
    }

    /// Register a typed handler.
    pub fn register<J, F, Fut>(mut self, handler: F) -> Self
    where
        J: Job,
        F: Fn(JobContext<S>, J) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = JobHandlerResult> + Send + 'static,
        S: Send + Sync + 'static,
    {
        let handler = Arc::new(handler);
        let raw: RawHandler<S> = Arc::new(move |context, value| {
            let handler = Arc::clone(&handler);
            Box::pin(async move {
                let job = serde_json::from_value::<J>(value).map_err(|error| {
                    RawJobError::permanent(format!("invalid job payload: {error}"))
                })?;
                handler(context, job)
                    .await
                    .map_err(|error| RawJobError::retryable(error.to_string()))
            })
        });
        self.handlers.insert(J::NAME.to_owned(), raw);
        self
    }

    /// Set the queues this worker consumes.
    pub fn queues<I, Q>(mut self, queues: I) -> Self
    where
        I: IntoIterator<Item = Q>,
        Q: Into<String>,
    {
        let mut configured: Vec<String> = queues.into_iter().map(Into::into).collect();
        configured.retain(|queue| !queue.trim().is_empty());
        if !configured.is_empty() {
            self.queues = configured;
        }
        self
    }

    /// Set maximum in-flight jobs.
    pub fn concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency.max(1);
        self
    }

    /// Set the idle polling interval.
    ///
    /// This remains the correctness fallback for every backend, including
    /// when [`Worker::wakeups`] is enabled.
    pub fn poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval.max(Duration::from_millis(1));
        self
    }

    /// Enable best-effort backend wakeups for an idle worker.
    ///
    /// Disabled by default. When enabled, the in-memory backend wakes a
    /// waiting worker in-process after a new enqueue, and the PostgreSQL
    /// backend (with the `postgres` feature) listens for payload-free
    /// `NOTIFY` hints on a client-shared listener that reconnects with bounded
    /// backoff. Wakeups only trigger an extra claim attempt: the worker still
    /// claims from the backend and still polls every `poll_interval`, so
    /// unsupported backends, missed notifications, delayed jobs, retries, and
    /// lease recovery remain correct.
    ///
    /// Enabling wakeups on a backend without wakeup support is harmless; the
    /// worker simply continues polling.
    pub fn wakeups(mut self, enabled: bool) -> Self {
        self.wakeups = enabled;
        self
    }

    /// Set the worker lease duration.
    pub fn lease_duration(mut self, duration: Duration) -> Self {
        self.lease_duration = duration.max(Duration::from_millis(100));
        self
    }

    /// Set a stable worker identity.
    pub fn worker_id(mut self, worker_id: impl Into<String>) -> Self {
        self.worker_id = worker_id.into();
        self
    }

    /// Process at most one available job synchronously.
    pub async fn run_once(&self) -> JobResult<bool>
    where
        S: Send + Sync + 'static,
    {
        let claimed = self
            .client
            .backend_arc()
            .claim(ClaimRequest {
                queues: self.queues.clone(),
                worker_id: self.worker_id.clone(),
                lease_ms: duration_millis(self.lease_duration),
            })
            .await?;
        let Some(claimed) = claimed else {
            return Ok(false);
        };
        let handler = self.handlers.get(&claimed.name).cloned();
        process_job(
            self.client.backend_arc(),
            handler,
            Arc::clone(&self.state),
            claimed,
            self.worker_id.clone(),
            self.lease_duration,
        )
        .await;
        Ok(true)
    }

    /// Run until cancelled, allowing in-flight jobs to finish.
    pub async fn run(self) -> JobResult<()>
    where
        S: Send + Sync + 'static,
    {
        self.run_until(std::future::pending()).await
    }

    /// Run until the shutdown future resolves, then drain in-flight jobs.
    pub async fn run_until<F>(self, shutdown: F) -> JobResult<()>
    where
        F: Future<Output = ()>,
        S: Send + Sync + 'static,
    {
        let handlers = self.handlers;
        let backend = self.client.backend_arc();
        let state = self.state;
        let queues = self.queues;
        let concurrency = self.concurrency.max(1);
        let poll_interval = self.poll_interval;
        let lease_duration = self.lease_duration;
        let worker_id = self.worker_id;
        let lease_ms = duration_millis(lease_duration);
        let mut wakeup = if self.wakeups { backend.wakeup() } else { None };

        let mut in_flight = JoinSet::new();
        tokio::pin!(shutdown);
        loop {
            while let Some(result) = in_flight.try_join_next() {
                if let Err(error) = result {
                    tracing::error!(%error, "background job task failed to join");
                }
            }
            if in_flight.len() >= concurrency {
                tokio::select! {
                    Some(result) = in_flight.join_next() => {
                        if let Err(error) = result {
                            tracing::error!(%error, "background job task failed to join");
                        }
                    }
                    _ = &mut shutdown => break,
                }
                continue;
            }
            let claimed = backend
                .claim(ClaimRequest {
                    queues: queues.clone(),
                    worker_id: worker_id.clone(),
                    lease_ms,
                })
                .await?;
            match claimed {
                Some(claimed) => {
                    let handler = handlers.get(&claimed.name).cloned();
                    let task_backend = Arc::clone(&backend);
                    let task_state = Arc::clone(&state);
                    let task_worker_id = worker_id.clone();
                    in_flight.spawn(async move {
                        process_job(
                            task_backend,
                            handler,
                            task_state,
                            claimed,
                            task_worker_id,
                            lease_duration,
                        )
                        .await;
                    });
                }
                None => {
                    let poll = tokio::time::sleep(poll_interval);
                    match wakeup.as_mut() {
                        Some(wakeup) => {
                            tokio::select! {
                                _ = &mut shutdown => break,
                                _ = wakeup.wait() => {}
                                _ = poll => {}
                            }
                        }
                        None => {
                            tokio::select! {
                                _ = &mut shutdown => break,
                                _ = poll => {}
                            }
                        }
                    }
                }
            }
        }
        while let Some(result) = in_flight.join_next().await {
            if let Err(error) = result {
                tracing::error!(%error, "background job task failed to join");
            }
        }
        Ok(())
    }

    /// Spawn the worker onto the current Tokio runtime.
    pub fn spawn_until<F>(self, shutdown: F) -> WorkerHandle
    where
        F: Future<Output = ()> + Send + 'static,
        S: Send + Sync + 'static,
    {
        let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
        let task = spawn(async move {
            self.run_until(async move {
                tokio::select! {
                    _ = receiver => {}
                    _ = shutdown => {}
                }
            })
            .await
        });
        WorkerHandle {
            shutdown: Mutex::new(Some(sender)),
            task: Mutex::new(Some(task)),
        }
    }
}

async fn process_job<S: Send + Sync + 'static>(
    backend: Arc<dyn JobBackend>,
    handler: Option<RawHandler<S>>,
    state: Arc<S>,
    claimed: ClaimedJob,
    worker_id: String,
    lease_duration: Duration,
) {
    let cancellation = JobCancellationToken::new();
    let Some(handler) = handler else {
        let _ = backend
            .fail(
                &claimed.id,
                FailRequest {
                    error: format!("no handler registered for job {}", claimed.name),
                    retry: false,
                    delay_ms: 0,
                },
            )
            .await;
        return;
    };

    let context = JobContext {
        state,
        id: claimed.id.clone(),
        name: claimed.name.clone(),
        queue: claimed.queue.clone(),
        attempt: claimed.attempts,
        max_attempts: claimed.max_attempts,
        cancellation: cancellation.clone(),
    };
    let payload = match serde_json::from_str::<Value>(&claimed.payload) {
        Ok(payload) => payload,
        Err(error) => {
            let _ = backend
                .fail(
                    &claimed.id,
                    FailRequest {
                        error: format!("stored job payload is not valid JSON: {error}"),
                        retry: false,
                        delay_ms: 0,
                    },
                )
                .await;
            return;
        }
    };

    let heartbeat_token = JobCancellationToken::new();
    let heartbeat_backend = Arc::clone(&backend);
    let heartbeat_id = claimed.id.clone();
    let heartbeat_worker = worker_id;
    let lease_ms = duration_millis(lease_duration);
    let heartbeat_interval =
        Duration::from_millis(u64::try_from((lease_ms / 3).max(100)).unwrap_or(100));
    let heartbeat_token_for_task = heartbeat_token.clone();
    let heartbeat = tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = heartbeat_token_for_task.cancelled() => break,
                _ = tokio::time::sleep(heartbeat_interval) => {
                    if heartbeat_backend
                        .heartbeat(&heartbeat_id, &heartbeat_worker, lease_ms)
                        .await
                        .is_err()
                    {
                        tracing::warn!("background job heartbeat failed");
                    }
                }
            }
        }
    });

    let span = tracing::info_span!(
        "job.run",
        job.id = %claimed.id,
        job.name = %claimed.name,
        job.queue = %claimed.queue,
        job.attempt = claimed.attempts
    );
    #[cfg(feature = "otel")]
    if let Some(trace_parent) = claimed.trace_parent.as_deref()
        && let Some(context) = keldstone_trace::TraceContext::from_header_values(
            Some(trace_parent),
            claimed.trace_state.as_deref(),
        )
    {
        let _ = context.set_parent(&span);
    }
    let future = handler(context, payload).instrument(span);
    let result = match claimed.timeout_ms {
        Some(timeout_ms) => match tokio::time::timeout(
            Duration::from_millis(u64::try_from(timeout_ms.max(1)).unwrap_or(u64::MAX)),
            future,
        )
        .await
        {
            Ok(result) => result,
            Err(_) => {
                cancellation.cancel();
                Err(RawJobError::retryable("job timed out"))
            }
        },
        None => future.await,
    };
    heartbeat_token.cancel();
    let _ = heartbeat.await;

    match result {
        Ok(()) => {
            if let Err(error) = backend.complete(&claimed.id).await {
                tracing::error!(%error, job_id = %claimed.id, "background job completion write failed");
            }
        }
        Err(error) => {
            let delay_ms = retry_delay_millis(claimed.retry_backoff_ms, claimed.attempts);
            if let Err(write_error) = backend
                .fail(
                    &claimed.id,
                    FailRequest {
                        error: error.message,
                        retry: error.retry,
                        delay_ms,
                    },
                )
                .await
            {
                tracing::error!(%write_error, job_id = %claimed.id, "background job failure write failed");
            }
        }
    }
}

#[allow(dead_code)]
fn _job_error_is_send(_: JobError) {}
