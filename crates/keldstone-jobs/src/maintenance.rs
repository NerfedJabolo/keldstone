//! Scheduled maintenance tasks with explicit execution modes.
//!
//! A [`Maintenance`] registers named cleanup closures on UTC cron schedules and
//! runs them only when the application calls [`Maintenance::run_until`] (or
//! poll-driven [`Maintenance::run_due`]). Two modes are available:
//!
//! - [`Maintenance::in_process`] executes closures directly in this process.
//!   Every started runner executes every due task, so there is no cross-instance
//!   deduplication. Use it for a single instance or tasks that are safe to run
//!   concurrently.
//! - [`Maintenance::job_backed`] uses [`crate::Scheduler`] to enqueue one
//!   [`MAINTENANCE_JOB_NAME`] job per due slot on [`MAINTENANCE_QUEUE`]. Slot
//!   unique keys deduplicate the slot across runners that share the job backend,
//!   and a worker owned by the runner dispatches the job to the matching
//!   closure. Delivery is still at-least-once, so tasks must be idempotent.
//!
//! Neither mode starts any work until the runner is started. Registration only
//! validates schedules and names. Failure of one task is logged and isolated
//! from the other due tasks; it never stops the runner. Tasks must bound their
//! own work, because the runner provides no per-task timeout.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use cron::Schedule;
use keldstone_clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::{BoxError, Job, JobClient, JobError, JobOptions, JobResult, Scheduler, Worker};

/// Queue used for job-backed maintenance work.
pub const MAINTENANCE_QUEUE: &str = "keldstone_maintenance";

/// Stable job name stored for job-backed maintenance work.
pub const MAINTENANCE_JOB_NAME: &str = "keldstone_maintenance_task";

/// Maximum accepted maintenance task name length.
///
/// The scheduler derives a unique key from the name plus the slot timestamp;
/// keeping names below this bound leaves room for the SQL backend's 255-byte
/// unique-key column.
const MAX_TASK_NAME_BYTES: usize = 200;

/// Retention applied to terminal maintenance job records.
const MAINTENANCE_JOB_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

type TaskFuture = Pin<Box<dyn Future<Output = Result<(), BoxError>> + Send + 'static>>;
type TaskFn = Arc<dyn Fn() -> TaskFuture + Send + Sync + 'static>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MaintenanceJob {
    task: String,
}

impl Job for MaintenanceJob {
    const NAME: &'static str = MAINTENANCE_JOB_NAME;

    fn options() -> JobOptions {
        JobOptions {
            queue: MAINTENANCE_QUEUE.to_owned(),
            // One attempt per slot: a failed cleanup is retried by the next
            // scheduled slot instead of hot-looping through job retries.
            max_attempts: 1,
            retention: Some(MAINTENANCE_JOB_RETENTION),
            ..JobOptions::default()
        }
    }
}

struct TaskRegistration {
    name: String,
    expression: String,
    schedule: Schedule,
    next: Option<DateTime<Utc>>,
    run: TaskFn,
}

enum Mode {
    InProcess,
    JobBacked {
        client: JobClient,
        scheduler: Scheduler,
    },
}

/// Execution mode for a [`Maintenance`] runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaintenanceMode {
    /// Run due closures directly in this process with no cross-instance dedupe.
    InProcess,
    /// Enqueue one job per due slot and dispatch it to a registered closure.
    JobBacked,
}

/// A scheduled collection of named maintenance closures.
///
/// Construct it with [`Maintenance::in_process`] or
/// [`Maintenance::job_backed`], register tasks with [`Maintenance::task`],
/// then call [`Maintenance::run_until`] with an application shutdown future.
/// Nothing executes until that call or an explicit [`Maintenance::run_due`]
/// poll.
pub struct Maintenance {
    clock: Arc<dyn Clock>,
    tasks: Vec<TaskRegistration>,
    mode: Mode,
}

impl Maintenance {
    /// Create an in-process runner. Due closures execute in this process, and
    /// every started runner executes every due task.
    pub fn in_process() -> Self {
        Self {
            clock: Arc::new(SystemClock::new()),
            tasks: Vec::new(),
            mode: Mode::InProcess,
        }
    }

    /// Create a job-backed runner around a job client.
    ///
    /// Due slots are enqueued through a [`Scheduler`], so runners that share
    /// the job backend and use the same task names and schedules deduplicate a
    /// slot through the scheduler's unique key. The runner also owns a worker
    /// for [`MAINTENANCE_QUEUE`] that dispatches jobs to the closures
    /// registered on this runner. The scheduler uses this runner's clock; pass
    /// a job client built with the same clock when job timestamps and due-slot
    /// timing must agree.
    pub fn job_backed(client: JobClient) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
        let scheduler = Scheduler::new(client.clone()).with_clock(Arc::clone(&clock));
        Self {
            clock,
            tasks: Vec::new(),
            mode: Mode::JobBacked { client, scheduler },
        }
    }

    /// Replace the clock used for schedule calculations and due checks.
    ///
    /// Already-registered tasks keep their names and expressions; their next
    /// due slots are recomputed from the new clock. Closures supplied by an
    /// external bundle may capture the runner clock at registration time, so
    /// configure the clock before registering those tasks.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        let now = now_utc(self.clock.as_ref());
        for task in &mut self.tasks {
            task.next = task.schedule.after(&now).next();
        }
        if let Mode::JobBacked { client, scheduler } = &mut self.mode {
            let mut rebuilt = Scheduler::new(client.clone()).with_clock(Arc::clone(&self.clock));
            for task in &self.tasks {
                // Registration already validated these names and expressions.
                if let Err(error) = rebuilt.register::<MaintenanceJob>(
                    task.name.clone(),
                    &task.expression,
                    MaintenanceJob {
                        task: task.name.clone(),
                    },
                ) {
                    tracing::error!(%error, task = %task.name, "maintenance scheduler rebuild failed");
                }
            }
            *scheduler = rebuilt;
        }
        self
    }

    /// The clock used for schedule calculations.
    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    /// The execution mode of this runner.
    pub fn mode(&self) -> MaintenanceMode {
        match self.mode {
            Mode::InProcess => MaintenanceMode::InProcess,
            Mode::JobBacked { .. } => MaintenanceMode::JobBacked,
        }
    }

    /// Register a named async cleanup closure on a UTC cron expression.
    ///
    /// Names must be non-empty, unique, and at most 200 bytes. The expression
    /// uses the `cron` crate's six- or seven-field UTC syntax. Missed slots are
    /// not caught up: one due slot is handled per task per poll. The closure is
    /// called once per due slot and must be idempotent and bounded.
    ///
    /// Errors from running the closure are logged and do not stop other tasks.
    pub fn task<F, Fut>(
        &mut self,
        name: impl Into<String>,
        expression: &str,
        task: F,
    ) -> JobResult<()>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), BoxError>> + Send + 'static,
    {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(JobError::new("maintenance task name must not be empty"));
        }
        if name.len() > MAX_TASK_NAME_BYTES {
            return Err(JobError::new("maintenance task name is too long"));
        }
        if self.tasks.iter().any(|task| task.name == name) {
            return Err(JobError::new("maintenance task name is already registered"));
        }
        let schedule = expression
            .parse::<Schedule>()
            .map_err(|_| JobError::new("invalid maintenance cron expression"))?;
        let next = schedule.after(&now_utc(self.clock.as_ref())).next();
        let run: TaskFn = Arc::new(move || Box::pin(task()));
        if let Mode::JobBacked { scheduler, .. } = &mut self.mode {
            scheduler.register::<MaintenanceJob>(
                name.clone(),
                expression,
                MaintenanceJob { task: name.clone() },
            )?;
        }
        self.tasks.push(TaskRegistration {
            name,
            expression: expression.to_owned(),
            schedule,
            next,
            run,
        });
        Ok(())
    }

    /// Handle the currently due tasks.
    ///
    /// In-process runners execute each due closure, isolate failures, and
    /// return how many tasks were due. Job-backed runners enqueue one due job
    /// per task through their scheduler and return how many slots were handled.
    /// At most one slot per task is handled per call; missed slots are not
    /// caught up.
    pub async fn run_due(&mut self) -> JobResult<usize> {
        match &mut self.mode {
            Mode::InProcess => {
                let now = now_utc(self.clock.as_ref());
                let mut handled = 0;
                for task in &mut self.tasks {
                    if task.next.is_some_and(|next| next <= now) {
                        task.next = task.schedule.after(&now).next();
                        let name = task.name.clone();
                        let run = Arc::clone(&task.run);
                        handled += 1;
                        run_isolated(&name, run).await;
                    }
                }
                Ok(handled)
            }
            Mode::JobBacked { scheduler, .. } => scheduler.run_due().await,
        }
    }

    /// Run until `shutdown` resolves.
    ///
    /// In-process mode executes due closures directly. Job-backed mode runs the
    /// scheduler and a worker for [`MAINTENANCE_QUEUE`] together; when shutdown
    /// resolves, the scheduler stops and the worker drains in-flight tasks.
    /// Nothing is started until this future is polled.
    pub async fn run_until<F>(self, shutdown: F) -> JobResult<()>
    where
        F: Future<Output = ()>,
    {
        let Maintenance { clock, tasks, mode } = self;
        match mode {
            Mode::InProcess => run_in_process(clock, tasks, shutdown).await,
            Mode::JobBacked { client, scheduler } => {
                run_job_backed(client, scheduler, tasks, shutdown).await
            }
        }
    }
}

async fn run_in_process<F>(
    clock: Arc<dyn Clock>,
    mut tasks: Vec<TaskRegistration>,
    shutdown: F,
) -> JobResult<()>
where
    F: Future<Output = ()>,
{
    tokio::pin!(shutdown);
    loop {
        let next = tasks.iter().filter_map(|task| task.next).min();
        let Some(next) = next else {
            (&mut shutdown).await;
            break;
        };
        let now = now_utc(clock.as_ref());
        if next > now {
            let wait = (next - now).to_std().unwrap_or(Duration::ZERO);
            if wait > Duration::ZERO {
                tokio::select! {
                    _ = &mut shutdown => break,
                    _ = tokio::time::sleep(wait) => {}
                }
            }
        }
        run_due_in_process(clock.as_ref(), &mut tasks).await;
    }
    Ok(())
}

async fn run_due_in_process(clock: &dyn Clock, tasks: &mut [TaskRegistration]) -> usize {
    let now = now_utc(clock);
    let mut handled = 0;
    for task in tasks {
        if task.next.is_some_and(|next| next <= now) {
            task.next = task.schedule.after(&now).next();
            let name = task.name.clone();
            let run = Arc::clone(&task.run);
            handled += 1;
            run_isolated(&name, run).await;
        }
    }
    handled
}

async fn run_isolated(name: &str, run: TaskFn) {
    // JoinSet aborts the spawned task if this future is dropped, so cancelling
    // a runner cannot leave a cleanup task running detached.
    let mut task = tokio::task::JoinSet::new();
    task.spawn(async move { run().await });
    match task.join_next().await {
        Some(Ok(Ok(()))) => {}
        Some(Ok(Err(error))) => {
            tracing::warn!(task = %name, %error, "maintenance task failed");
        }
        Some(Err(error)) => {
            tracing::warn!(task = %name, %error, "maintenance task panicked");
        }
        None => {}
    }
}

async fn run_job_backed<F>(
    client: JobClient,
    scheduler: Scheduler,
    tasks: Vec<TaskRegistration>,
    shutdown: F,
) -> JobResult<()>
where
    F: Future<Output = ()>,
{
    let registry = MaintenanceRegistry::new(&tasks);
    let worker = Worker::new(client, registry)
        .queues([MAINTENANCE_QUEUE])
        .concurrency(1)
        .register::<MaintenanceJob, _, _>(|context, job| {
            let registry = context.state().clone();
            async move {
                let task = registry.task(&job.task).ok_or_else(|| {
                    Box::new(JobError::new(
                        "maintenance task is not registered in this worker",
                    )) as BoxError
                })?;
                task().await
            }
        });
    let (stop_sender, stop_receiver) = watch::channel(false);
    let scheduler_shutdown = wait_for_stop(stop_receiver.clone());
    let worker_shutdown = wait_for_stop(stop_receiver);
    let scheduler_future = scheduler.run_until(scheduler_shutdown);
    let worker_future = worker.run_until(worker_shutdown);
    tokio::pin!(scheduler_future, worker_future, shutdown);

    let mut scheduler_result = None;
    let mut worker_result = None;
    tokio::select! {
        _ = &mut shutdown => {}
        result = &mut scheduler_future => scheduler_result = Some(result),
        result = &mut worker_future => worker_result = Some(result),
    }
    let _ = stop_sender.send(true);
    if scheduler_result.is_none() {
        scheduler_result = Some(scheduler_future.await);
    }
    if worker_result.is_none() {
        worker_result = Some(worker_future.await);
    }
    if let Some(result) = scheduler_result {
        result?;
    }
    if let Some(result) = worker_result {
        result?;
    }
    Ok(())
}

async fn wait_for_stop(mut receiver: watch::Receiver<bool>) {
    if *receiver.borrow() {
        return;
    }
    while receiver.changed().await.is_ok() {
        if *receiver.borrow() {
            return;
        }
    }
}

#[derive(Clone)]
struct MaintenanceRegistry {
    tasks: Arc<HashMap<String, TaskFn>>,
}

impl MaintenanceRegistry {
    fn new(tasks: &[TaskRegistration]) -> Self {
        Self {
            tasks: Arc::new(
                tasks
                    .iter()
                    .map(|task| (task.name.clone(), Arc::clone(&task.run)))
                    .collect(),
            ),
        }
    }

    fn task(&self, name: &str) -> Option<TaskFn> {
        self.tasks.get(name).cloned()
    }
}

fn now_utc(clock: &dyn Clock) -> DateTime<Utc> {
    DateTime::<Utc>::from(clock.now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, UNIX_EPOCH};

    use keldstone_clock::ManualClock;

    use crate::{JobClient, Worker};

    struct DropCounter(Arc<AtomicUsize>);

    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn manual_at(seconds: u64) -> (Arc<ManualClock>, Arc<dyn Clock>) {
        let manual = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(seconds)));
        let clock: Arc<dyn Clock> = manual.clone();
        (manual, clock)
    }

    async fn run_worker_once(client: JobClient, tasks: &[TaskRegistration]) -> bool {
        let worker = Worker::new(client, MaintenanceRegistry::new(tasks))
            .queues([MAINTENANCE_QUEUE])
            .concurrency(1)
            .register::<MaintenanceJob, _, _>(|context, job| {
                let registry = context.state().clone();
                async move {
                    let task = registry.task(&job.task).ok_or_else(|| {
                        Box::new(JobError::new(
                            "maintenance task is not registered in this worker",
                        )) as BoxError
                    })?;
                    task().await
                }
            });
        worker.run_once().await.expect("worker poll")
    }

    #[tokio::test]
    async fn due_schedules_use_the_injected_clock_without_catch_up() {
        let (manual, clock) = manual_at(1);
        let mut maintenance = Maintenance::in_process().with_clock(clock);
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&runs);
        maintenance
            .task("cleanup", "0 * * * * *", move || {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            })
            .expect("register");
        assert_eq!(maintenance.mode(), MaintenanceMode::InProcess);
        assert_eq!(maintenance.run_due().await.expect("not due"), 0);
        manual.advance(Duration::from_secs(60));
        assert_eq!(maintenance.run_due().await.expect("due"), 1);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // Skipping several missed slots does not replay them all.
        manual.advance(Duration::from_secs(180));
        assert_eq!(maintenance.run_due().await.expect("one missed slot"), 1);
        assert_eq!(maintenance.run_due().await.expect("already handled"), 0);
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn in_process_failure_is_isolated_from_other_due_tasks() {
        let (manual, clock) = manual_at(1);
        let mut maintenance = Maintenance::in_process().with_clock(clock);
        let second_ran = Arc::new(AtomicUsize::new(0));
        maintenance
            .task("fails", "0 * * * * *", || async {
                Err(Box::new(JobError::new("intentional")) as BoxError)
            })
            .expect("register failing task");
        let counter = Arc::clone(&second_ran);
        maintenance
            .task("succeeds", "0 * * * * *", move || {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            })
            .expect("register succeeding task");
        manual.advance(Duration::from_secs(60));
        assert_eq!(maintenance.run_due().await.expect("due"), 2);
        assert_eq!(second_ran.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn dropping_the_runner_cancels_the_current_in_process_task() {
        let (manual, clock) = manual_at(1);
        let mut maintenance = Maintenance::in_process().with_clock(clock);
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let dropped = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&dropped);
        maintenance
            .task("cleanup", "0 * * * * *", move || {
                let started_tx = started_tx.clone();
                let counter = Arc::clone(&counter);
                async move {
                    let _guard = DropCounter(counter);
                    let _ = started_tx.send(());
                    std::future::pending::<()>().await;
                    Ok(())
                }
            })
            .expect("register");
        manual.advance(Duration::from_secs(60));
        let runner = tokio::spawn(maintenance.run_until(std::future::pending()));
        tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
            .await
            .expect("task should start")
            .expect("started signal");
        runner.abort();
        assert!(
            runner
                .await
                .expect_err("runner should be cancelled")
                .is_cancelled()
        );
        for _ in 0..100 {
            if dropped.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            1,
            "dropping the runner should cancel the running task"
        );
    }

    #[tokio::test]
    async fn task_registration_validates_names_and_expressions() {
        let mut maintenance = Maintenance::in_process();
        maintenance
            .task("ok", "0 * * * * *", || async { Ok(()) })
            .expect("valid task");
        assert!(
            maintenance
                .task("ok", "0 * * * * *", || async { Ok(()) })
                .is_err()
        );
        assert!(
            maintenance
                .task("bad", "not cron", || async { Ok(()) })
                .is_err()
        );
        assert!(
            maintenance
                .task(" ", "0 * * * * *", || async { Ok(()) })
                .is_err()
        );
    }

    #[tokio::test]
    async fn job_backed_slots_are_deduplicated_across_instances() {
        let (manual, clock) = manual_at(1);
        let client = JobClient::memory_with_clock(Arc::clone(&clock));
        let mut first = Maintenance::job_backed(client.clone()).with_clock(Arc::clone(&clock));
        let mut second = Maintenance::job_backed(client.clone()).with_clock(Arc::clone(&clock));
        let executed = Arc::new(AtomicUsize::new(0));
        for maintenance in [&mut first, &mut second] {
            let executed = Arc::clone(&executed);
            maintenance
                .task("cleanup", "0 * * * * *", move || {
                    let executed = Arc::clone(&executed);
                    async move {
                        executed.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    }
                })
                .expect("register on both instances");
        }
        assert_eq!(first.mode(), MaintenanceMode::JobBacked);
        assert_eq!(first.run_due().await.expect("not due"), 0);
        manual.advance(Duration::from_secs(60));
        assert_eq!(first.run_due().await.expect("first slot"), 1);
        assert_eq!(second.run_due().await.expect("duplicate slot"), 1);
        let jobs = client
            .list(crate::JobFilter::default())
            .await
            .expect("list jobs");
        assert_eq!(jobs.len(), 1, "both runners share one due-slot job");
        assert!(run_worker_once(client.clone(), &first.tasks).await);
        assert_eq!(executed.load(Ordering::SeqCst), 1);
        assert!(!run_worker_once(client, &first.tasks).await);
    }

    #[tokio::test]
    async fn job_backed_failures_do_not_stop_other_tasks() {
        let (manual, clock) = manual_at(1);
        let client = JobClient::memory_with_clock(Arc::clone(&clock));
        let mut maintenance = Maintenance::job_backed(client.clone()).with_clock(clock);
        let second_ran = Arc::new(AtomicUsize::new(0));
        maintenance
            .task("fails", "0 * * * * *", || async {
                Err(Box::new(JobError::new("intentional")) as BoxError)
            })
            .expect("register failing task");
        let counter = Arc::clone(&second_ran);
        maintenance
            .task("succeeds", "0 * * * * *", move || {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            })
            .expect("register succeeding task");
        manual.advance(Duration::from_secs(60));
        assert_eq!(maintenance.run_due().await.expect("due"), 2);
        assert!(run_worker_once(client.clone(), &maintenance.tasks).await);
        assert!(run_worker_once(client.clone(), &maintenance.tasks).await);
        assert!(!run_worker_once(client, &maintenance.tasks).await);
        assert_eq!(second_ran.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn run_until_stops_on_shutdown_for_both_modes() {
        let (manual, clock) = manual_at(1);
        let ran = Arc::new(AtomicUsize::new(0));
        let mut in_process = Maintenance::in_process().with_clock(clock.clone());
        let counter = Arc::clone(&ran);
        in_process
            .task("cleanup", "0 * * * * *", move || {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            })
            .expect("register");
        manual.advance(Duration::from_secs(60));
        let (shutdown_sender, shutdown_receiver) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(in_process.run_until(async move {
            let _ = shutdown_receiver.await;
        }));
        for _ in 0..50 {
            if ran.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(ran.load(Ordering::SeqCst), 1);
        let _ = shutdown_sender.send(());
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("in-process shutdown")
            .expect("runner task")
            .expect("runner result");

        let (shutdown_sender, shutdown_receiver) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(
            Maintenance::job_backed(JobClient::memory_with_clock(clock)).run_until(async move {
                let _ = shutdown_receiver.await;
            }),
        );
        let _ = shutdown_sender.send(());
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("job-backed shutdown")
            .expect("runner task")
            .expect("runner result");
    }

    #[tokio::test]
    async fn job_backed_registration_starts_nothing_until_run_due() {
        let (manual, clock) = manual_at(1);
        let client = JobClient::memory_with_clock(clock.clone());
        let mut maintenance = Maintenance::job_backed(client.clone()).with_clock(clock);
        maintenance
            .task("cleanup", "0 * * * * *", || async { Ok(()) })
            .expect("register");
        assert!(
            client
                .list(crate::JobFilter::default())
                .await
                .expect("list")
                .is_empty()
        );
        manual.advance(Duration::from_secs(60));
        assert_eq!(maintenance.run_due().await.expect("due"), 1);
        assert_eq!(
            client
                .list(crate::JobFilter::default())
                .await
                .expect("list")
                .len(),
            1
        );
    }

    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn sqlite_slot_dedupe_uses_shared_job_state() {
        use sqlx::sqlite::SqlitePoolOptions;

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("sqlite pool");
        crate::setup_sqlite(&pool).await.expect("schema");
        let (manual, clock) = manual_at(1);
        let first_client = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));
        let second_client = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));
        let mut first =
            Maintenance::job_backed(first_client.clone()).with_clock(Arc::clone(&clock));
        let mut second =
            Maintenance::job_backed(second_client.clone()).with_clock(Arc::clone(&clock));
        let executed = Arc::new(AtomicUsize::new(0));
        for maintenance in [&mut first, &mut second] {
            let executed = Arc::clone(&executed);
            maintenance
                .task("cleanup", "0 * * * * *", move || {
                    let executed = Arc::clone(&executed);
                    async move {
                        executed.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    }
                })
                .expect("register");
        }
        manual.advance(Duration::from_secs(60));
        assert_eq!(first.run_due().await.expect("first slot"), 1);
        assert_eq!(second.run_due().await.expect("duplicate slot"), 1);
        let jobs = first_client
            .list(crate::JobFilter::default())
            .await
            .expect("list");
        assert_eq!(jobs.len(), 1);
        assert!(run_worker_once(first_client.clone(), &first.tasks).await);
        assert_eq!(executed.load(Ordering::SeqCst), 1);
        assert!(!run_worker_once(second_client, &second.tasks).await);
    }
}
