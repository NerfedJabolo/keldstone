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
use crate::cancellation::{CancelOnDrop, JobCancellationToken};
use crate::job::{Job, JobContext, JobHandlerResult};
use crate::limits::{QueueControls, RateLimitSpec};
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
    queue_limits: QueueControls,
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
            queue_limits: QueueControls::default(),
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

    /// Limit how many jobs from `queue` may run at the same time.
    ///
    /// The limit is enforced by the backend claim against the queue's running
    /// jobs, so it applies to every worker whose claims share backend state:
    /// workers sharing an in-memory client, the same SQL database, or the same
    /// Redis key prefix. Every worker that consumes the queue should configure
    /// the same limits; a worker that omits them can claim past them.
    ///
    /// This limit and [`Worker::concurrency`] both bound a claim. Passing `0`
    /// or a value above `u32::MAX`, an empty queue name, or a queue name above
    /// 255 bytes returns an error rather than silently disabling the limit.
    /// Calling this again replaces the queue's concurrency limit and preserves
    /// any rate limit configured for the queue.
    pub fn queue_concurrency(
        mut self,
        queue: impl Into<String>,
        concurrency: usize,
    ) -> JobResult<Self> {
        let queue = queue.into();
        crate::limits::validate_queue_name(&queue)?;
        if concurrency == 0 {
            return Err(JobError::new(format!(
                "queue concurrency for queue \"{queue}\" must be at least 1"
            )));
        }
        let concurrency = u32::try_from(concurrency).map_err(|_| {
            JobError::new(format!(
                "queue concurrency for queue \"{queue}\" is too large"
            ))
        })?;
        self.queue_limits.set_concurrency(&queue, concurrency);
        Ok(self)
    }

    /// Limit how many jobs from `queue` may start in each fixed interval.
    ///
    /// At most `max_jobs` claims start jobs from the queue in each fixed
    /// interval aligned to the Unix epoch, using the backend's injected clock.
    /// Windows are fixed, so a full burst can start across a window boundary.
    /// Every claim counts as a start, including retries and jobs whose lease
    /// later expires.
    ///
    /// The limit is enforced atomically by the backend claim against shared
    /// queue state, so it applies to every worker whose claims share backend
    /// state: workers sharing an in-memory client, the same SQL database, or
    /// the same Redis key prefix. Every worker that consumes the queue should
    /// configure the same limits; a worker that omits them can claim past them.
    ///
    /// `max_jobs` must be at least 1 and the interval must be at least 1
    /// millisecond and fit in an `i64` millisecond count; other values return
    /// an error. Calling this again replaces the queue's rate limit and
    /// preserves any concurrency limit configured for the queue.
    pub fn queue_rate_limit(
        mut self,
        queue: impl Into<String>,
        max_jobs: u32,
        interval: Duration,
    ) -> JobResult<Self> {
        let queue = queue.into();
        crate::limits::validate_queue_name(&queue)?;
        if max_jobs == 0 {
            return Err(JobError::new(format!(
                "queue rate limit for queue \"{queue}\" must allow at least 1 job"
            )));
        }
        let interval_ms = i64::try_from(interval.as_millis()).map_err(|_| {
            JobError::new(format!(
                "queue rate limit interval for queue \"{queue}\" is too large"
            ))
        })?;
        if interval_ms < 1 {
            return Err(JobError::new(format!(
                "queue rate limit interval for queue \"{queue}\" must be at least 1 millisecond"
            )));
        }
        self.queue_limits.set_rate(
            &queue,
            RateLimitSpec {
                max_jobs,
                interval_ms,
            },
        );
        Ok(self)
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
                limits: self.queue_limits.clone(),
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
        let queue_limits = self.queue_limits;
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
                    limits: queue_limits.clone(),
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
                                Some(result) = in_flight.join_next(), if !in_flight.is_empty() => {
                                    if let Err(error) = result {
                                        tracing::error!(%error, "background job task failed to join");
                                    }
                                }
                                _ = poll => {}
                            }
                        }
                        None => {
                            tokio::select! {
                                _ = &mut shutdown => break,
                                Some(result) = in_flight.join_next(), if !in_flight.is_empty() => {
                                    if let Err(error) = result {
                                        tracing::error!(%error, "background job task failed to join");
                                    }
                                }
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
    let handler_cancellation = CancelOnDrop::new(cancellation.clone());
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

    let mut heartbeat = HeartbeatGuard::start(
        Arc::clone(&backend),
        claimed.id.clone(),
        worker_id,
        duration_millis(lease_duration),
    );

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
    heartbeat.stop().await;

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
    handler_cancellation.disarm();
}

/// Owns the detached lease heartbeat task and stops it on every exit path.
///
/// Normal completion awaits the task after cancelling it. If the job future is
/// dropped or unwinds from a handler panic, [`Drop`] cancels the token and
/// aborts the task so it cannot keep renewing the lease of a job that no longer
/// has a live worker future.
struct HeartbeatGuard {
    token: JobCancellationToken,
    task: Option<JoinHandle<()>>,
}

impl HeartbeatGuard {
    fn start(
        backend: Arc<dyn JobBackend>,
        job_id: String,
        worker_id: String,
        lease_ms: i64,
    ) -> Self {
        let heartbeat_interval =
            Duration::from_millis(u64::try_from((lease_ms / 3).max(100)).unwrap_or(100));
        let token = JobCancellationToken::new();
        let task_token = token.clone();
        let task = spawn(async move {
            loop {
                tokio::select! {
                    _ = task_token.cancelled() => break,
                    _ = tokio::time::sleep(heartbeat_interval) => {
                        if backend.heartbeat(&job_id, &worker_id, lease_ms).await.is_err() {
                            tracing::warn!("background job heartbeat failed");
                        }
                    }
                }
            }
        });
        Self {
            token,
            task: Some(task),
        }
    }

    async fn stop(&mut self) {
        self.token.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for HeartbeatGuard {
    fn drop(&mut self) {
        self.token.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[allow(dead_code)]
fn _job_error_is_send(_: JobError) {}
