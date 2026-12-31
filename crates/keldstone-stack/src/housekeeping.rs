//! One-call housekeeping registration for common retention/cleanup APIs.
//!
//! [`Housekeeping`] is a builder of explicit handles. It turns handles into
//! [maintenance tasks](keldstone_jobs::Maintenance) on documented UTC cron
//! schedules. It never starts a runner and never schedules work by itself: the
//! application passes a [`Maintenance`] to [`Housekeeping::register`] and later
//! explicitly starts that runner with its shutdown future.
//!
//! Destructive retention is never implicit:
//!
//! - Sessions, idempotency rows, and SAML replay entries are deleted only after
//!   the store's own clock has marked them expired.
//! - Audit retention requires an explicit [`AuditRetention`] duration (and
//!   optional count bound); there is no default audit deletion policy.
//! - Webhook delivery retention defaults to the webhooks crate's recommended
//!   policy (terminal records only, 30 days, 1,000 newest per endpoint, at most
//!   10,000 removals per run); the policy is recomputed on every run. Webhook
//!   delivery reconciliation is non-destructive and opt-in: calling
//!   [`Housekeeping::webhooks_reconcile`] additionally schedules the bounded
//!   `reconcile_pending_deliveries` sweep on the same webhook schedule.
//! - Job purge deletes terminal jobs finished before the configured retention
//!   (seven days by default) and never touches queued or running jobs. Per-job
//!   `JobOptions::retention` is not consulted by `JobClient::purge`; configure
//!   the bundle's retention to cover jobs you need to keep for longer.
//!
//! All rolling cutoffs are computed from the maintenance runner's injected
//! clock. Pass the same clock to the SQLx stores, SAML service, webhook
//! dispatcher, and job client for deterministic operation. The runner provides
//! no per-task timeout, so cleanup implementations must bound their own work
//! (for example by using per-call removal limits where the API offers one).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
#[cfg(any(feature = "housekeeping-audit", feature = "housekeeping-webhooks"))]
use std::time::SystemTime;
use std::time::{Duration, UNIX_EPOCH};

use keldstone_jobs::{BoxError, JobClient, JobResult, Maintenance};

/// Default hour for sessions cleanup (UTC, minute 15).
pub const DEFAULT_SESSIONS_SCHEDULE: &str = "0 15 * * * *";
/// Default schedule for idempotency cleanup (UTC, minute 25).
pub const DEFAULT_IDEMPOTENCY_SCHEDULE: &str = "0 25 * * * *";
/// Default schedule for SAML replay cleanup (UTC, minute 35).
pub const DEFAULT_SAML_REPLAY_SCHEDULE: &str = "0 35 * * * *";
/// Default schedule for audit retention (UTC, 03:17 daily).
pub const DEFAULT_AUDIT_SCHEDULE: &str = "0 17 3 * * *";
/// Default schedule for webhook delivery retention (UTC, 03:27 daily).
pub const DEFAULT_WEBHOOKS_SCHEDULE: &str = "0 27 3 * * *";
/// Default schedule for terminal job purge (UTC, 03:37 daily).
pub const DEFAULT_JOBS_SCHEDULE: &str = "0 37 3 * * *";
/// Default terminal job retention used by [`Housekeeping::jobs`].
pub const DEFAULT_JOB_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const SESSIONS_TASK: &str = "keldstone.sessions.purge_expired";
const IDEMPOTENCY_TASK: &str = "keldstone.idempotency.purge_expired";
const SAML_TASK: &str = "keldstone.saml.cleanup_replay";
#[cfg(feature = "housekeeping-audit")]
const AUDIT_TASK: &str = "keldstone.audit.retention";
#[cfg(feature = "housekeeping-webhooks")]
const WEBHOOKS_TASK: &str = "keldstone.webhooks.delivery_retention";
#[cfg(feature = "housekeeping-webhooks")]
const WEBHOOK_RECONCILIATION_TASK: &str = "keldstone.webhooks.delivery_reconciliation";
const JOBS_TASK: &str = "keldstone.jobs.purge_terminal";

type TaskFuture = Pin<Box<dyn Future<Output = Result<(), BoxError>> + Send + 'static>>;
type TaskFn = Arc<dyn Fn() -> TaskFuture + Send + Sync + 'static>;

struct Task(TaskFn);

impl Task {
    fn new<F, Fut>(task: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), BoxError>> + Send + 'static,
    {
        Self(Arc::new(move || Box::pin(task())))
    }

    fn register(self, maintenance: &mut Maintenance, name: &str, schedule: &str) -> JobResult<()> {
        maintenance.task(name, schedule, move || (self.0)())
    }
}

/// Schedule and retention configuration for [`Housekeeping`].
///
/// All schedules are UTC cron expressions interpreted by the maintenance
/// runner. The defaults spread work across the hour/day and never catch up
/// missed slots. Override a schedule with struct-update syntax:
///
/// ```
/// use keldstone_stack::HousekeepingConfig;
///
/// let config = HousekeepingConfig {
///     audit_schedule: "0 0 2 * * *".to_owned(),
///     job_retention: std::time::Duration::from_secs(30 * 24 * 60 * 60),
///     ..HousekeepingConfig::default()
/// };
/// # assert_eq!(config.audit_schedule, "0 0 2 * * *");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HousekeepingConfig {
    /// Cron expression for SQLx session expiry cleanup.
    pub sessions_schedule: String,
    /// Cron expression for SQLx idempotency expiry cleanup.
    pub idempotency_schedule: String,
    /// Cron expression for SAML replay cleanup.
    pub saml_replay_schedule: String,
    /// Cron expression for audit retention.
    pub audit_schedule: String,
    /// Cron expression for webhook delivery retention.
    pub webhooks_schedule: String,
    /// Cron expression for terminal job purging.
    pub jobs_schedule: String,
    /// Terminal job retention used when [`Housekeeping::jobs`] is registered.
    pub job_retention: Duration,
}

impl Default for HousekeepingConfig {
    fn default() -> Self {
        Self {
            sessions_schedule: DEFAULT_SESSIONS_SCHEDULE.to_owned(),
            idempotency_schedule: DEFAULT_IDEMPOTENCY_SCHEDULE.to_owned(),
            saml_replay_schedule: DEFAULT_SAML_REPLAY_SCHEDULE.to_owned(),
            audit_schedule: DEFAULT_AUDIT_SCHEDULE.to_owned(),
            webhooks_schedule: DEFAULT_WEBHOOKS_SCHEDULE.to_owned(),
            jobs_schedule: DEFAULT_JOBS_SCHEDULE.to_owned(),
            job_retention: DEFAULT_JOB_RETENTION,
        }
    }
}

impl HousekeepingConfig {
    /// Create the default configuration.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Rolling audit retention applied by [`Housekeeping::audit`].
///
/// On each run, events with a timestamp strictly older than "now minus
/// `older_than`" are removed, then the oldest events are removed until at most
/// `keep_newest` remain. The cutoff is recomputed from the runner clock on
/// every run. There is no default value; choosing audit retention is explicit.
#[cfg(feature = "housekeeping-audit")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditRetention {
    older_than: Duration,
    keep_newest: Option<usize>,
}

#[cfg(feature = "housekeeping-audit")]
impl AuditRetention {
    /// Retain events for at least this long before the age rule removes them.
    pub fn new(older_than: Duration) -> Self {
        Self {
            older_than,
            keep_newest: None,
        }
    }

    /// Keep at most this many newest events after the age rule.
    pub fn keep_newest(mut self, count: usize) -> Self {
        self.keep_newest = Some(count);
        self
    }

    /// Configured age boundary.
    pub fn older_than(&self) -> Duration {
        self.older_than
    }

    /// Configured count bound, when set.
    pub fn keep_newest_count(&self) -> Option<usize> {
        self.keep_newest
    }
}

#[cfg(feature = "housekeeping-audit")]
struct AuditSetup {
    log: keldstone_audit::AuditLog,
    retention: AuditRetention,
}

#[cfg(feature = "housekeeping-webhooks")]
type WebhookPolicy =
    Arc<dyn Fn(SystemTime) -> keldstone_webhooks::DeliveryRetentionPolicy + Send + Sync>;

#[cfg(feature = "housekeeping-webhooks")]
struct WebhookSetup {
    dispatcher: keldstone_webhooks::WebhookDispatcher,
    policy: WebhookPolicy,
}

struct JobSetup {
    client: JobClient,
    retention: Option<Duration>,
}

struct CustomTask {
    name: String,
    schedule: String,
    task: Task,
}

/// A builder of common housekeeping tasks.
///
/// Each method adds one explicit handle. Call [`Housekeeping::register`] once
/// with a [`Maintenance`] runner to add the configured tasks. Missing handles
/// are simply not registered. The audit and job handles have explicit retention
/// choices described on their methods; expired-row cleanups only delete rows
/// the owning store already treats as expired.
pub struct Housekeeping {
    config: HousekeepingConfig,
    sessions: Option<Task>,
    idempotency: Option<Task>,
    saml: Option<Task>,
    #[cfg(feature = "housekeeping-audit")]
    audit: Option<AuditSetup>,
    #[cfg(feature = "housekeeping-webhooks")]
    webhooks: Option<WebhookSetup>,
    #[cfg(feature = "housekeeping-webhooks")]
    webhooks_reconcile: Option<keldstone_webhooks::WebhookDispatcher>,
    jobs: Option<JobSetup>,
    custom: Vec<CustomTask>,
}

impl Default for Housekeeping {
    fn default() -> Self {
        Self::new()
    }
}

impl Housekeeping {
    /// Create an empty builder with the default schedule configuration.
    pub fn new() -> Self {
        Self {
            config: HousekeepingConfig::default(),
            sessions: None,
            idempotency: None,
            saml: None,
            #[cfg(feature = "housekeeping-audit")]
            audit: None,
            #[cfg(feature = "housekeeping-webhooks")]
            webhooks: None,
            #[cfg(feature = "housekeeping-webhooks")]
            webhooks_reconcile: None,
            jobs: None,
            custom: Vec::new(),
        }
    }

    /// Use an explicit schedule/retention configuration.
    pub fn with_config(mut self, config: HousekeepingConfig) -> Self {
        self.config = config;
        self
    }

    /// Borrow the current schedule/retention configuration.
    pub fn config(&self) -> &HousekeepingConfig {
        &self.config
    }

    /// Add a custom closure task on an explicit name and cron expression.
    ///
    /// This is the escape hatch for application-specific cleanups or stores
    /// without a first-party adapter. The closure follows maintenance task
    /// rules: it must be idempotent, failure is isolated and logged, and it
    /// must bound its own work.
    pub fn task<F, Fut>(
        mut self,
        name: impl Into<String>,
        schedule: impl Into<String>,
        task: F,
    ) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), BoxError>> + Send + 'static,
    {
        self.custom.push(CustomTask {
            name: name.into(),
            schedule: schedule.into(),
            task: Task::new(task),
        });
        self
    }

    /// Register SQLx session expiry cleanup (`SqlxSessionStore::purge_expired`).
    ///
    /// Only sessions already expired according to the store's clock are
    /// deleted. Use the store's injected clock consistently with the runner.
    #[cfg(feature = "housekeeping-sqlx")]
    pub fn sessions<DB>(mut self, store: keldstone_sqlx::SqlxSessionStore<DB>) -> Self
    where
        DB: sqlx::Database + Send + Sync + 'static,
        for<'c> &'c mut <DB as sqlx::Database>::Connection: sqlx::Executor<'c, Database = DB>,
        <DB as sqlx::Database>::Arguments: sqlx::IntoArguments<DB>,
        for<'q> &'q str: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
        for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
        for<'r> String: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
        for<'r> i64: sqlx::Decode<'r, DB> + sqlx::Type<DB>,
        usize: sqlx::ColumnIndex<<DB as sqlx::Database>::Row>,
    {
        self.sessions = Some(Task::new(move || {
            let store = store.clone();
            async move {
                store
                    .purge_expired()
                    .await
                    .map_err(|error| Box::new(error) as BoxError)
            }
        }));
        self
    }

    /// Register SQLx idempotency expiry cleanup
    /// (`SqlxIdempotencyStore::purge_expired`).
    ///
    /// Only rows already expired according to the store's clock are deleted.
    #[cfg(feature = "housekeeping-sqlx")]
    pub fn idempotency<DB>(mut self, store: keldstone_sqlx::SqlxIdempotencyStore<DB>) -> Self
    where
        DB: sqlx::Database + Send + Sync + 'static,
        for<'c> &'c mut <DB as sqlx::Database>::Connection: sqlx::Executor<'c, Database = DB>,
        <DB as sqlx::Database>::Arguments: sqlx::IntoArguments<DB>,
        for<'q> i64: sqlx::Encode<'q, DB> + sqlx::Type<DB>,
    {
        self.idempotency = Some(Task::new(move || {
            let store = store.clone();
            async move {
                store
                    .purge_expired()
                    .await
                    .map_err(|error| Box::new(error) as BoxError)
            }
        }));
        self
    }

    /// Register SAML assertion-replay cleanup (`SamlService::cleanup_replay`).
    ///
    /// The service uses its injected clock. Expired replay entries are also
    /// pruned during normal assertion recording; this task bounds ongoing
    /// table growth.
    #[cfg(feature = "housekeeping-saml")]
    pub fn saml<B, O, S>(mut self, service: keldstone_auth_saml::SamlService<B, O, S>) -> Self
    where
        B: keldstone_auth_session::AuthStore,
        O: keldstone_orgs::OrgStore,
        S: keldstone_auth_saml::SamlStore,
    {
        self.saml = Some(Task::new(move || {
            let service = service.clone();
            async move {
                service
                    .cleanup_replay()
                    .await
                    .map(|_| ())
                    .map_err(|error| Box::new(error) as BoxError)
            }
        }));
        self
    }

    /// Register rolling audit retention with an explicit policy.
    ///
    /// Audit retention is destructive, so there is no default. The age cutoff
    /// is recomputed on each run from the maintenance runner's clock; use
    /// [`AuditRetention::new`] and optionally
    /// [`AuditRetention::keep_newest`]. An empty policy is not possible here.
    #[cfg(feature = "housekeeping-audit")]
    pub fn audit(mut self, log: keldstone_audit::AuditLog, retention: AuditRetention) -> Self {
        self.audit = Some(AuditSetup { log, retention });
        self
    }

    /// Register webhook delivery retention with the recommended defaults.
    ///
    /// Each run applies `DeliveryRetentionPolicy::recommended(now)`: terminal
    /// deliveries only (queued/retrying are retained), older than 30 days, at
    /// most 1,000 newest terminal deliveries per endpoint, and at most 10,000
    /// removals per run. Use [`Self::webhooks_with_policy`] to choose another
    /// policy.
    #[cfg(feature = "housekeeping-webhooks")]
    pub fn webhooks(mut self, dispatcher: keldstone_webhooks::WebhookDispatcher) -> Self {
        let policy: WebhookPolicy =
            Arc::new(keldstone_webhooks::DeliveryRetentionPolicy::recommended);
        self.webhooks = Some(WebhookSetup { dispatcher, policy });
        self
    }

    /// Register webhook delivery retention with a per-run policy builder.
    ///
    /// The closure is called on every run with the maintenance runner's clock,
    /// so time-based rules remain rolling. The policy is authoritative and
    /// should keep the webhook crate's terminal-only semantics; this method
    /// does not add retention rules of its own.
    #[cfg(feature = "housekeeping-webhooks")]
    pub fn webhooks_with_policy<F>(
        mut self,
        dispatcher: keldstone_webhooks::WebhookDispatcher,
        policy: F,
    ) -> Self
    where
        F: Fn(SystemTime) -> keldstone_webhooks::DeliveryRetentionPolicy + Send + Sync + 'static,
    {
        self.webhooks = Some(WebhookSetup {
            dispatcher,
            policy: Arc::new(policy),
        });
        self
    }

    /// Register webhook delivery reconciliation on the webhook schedule.
    ///
    /// Each run calls
    /// [`keldstone_webhooks::WebhookDispatcher::reconcile_pending_deliveries_with_defaults`], which
    /// examines at most the webhook crate's default page (100) of non-terminal
    /// deliveries that have no recorded job id, oldest first, and re-enqueues
    /// one job per delivery. It never changes terminal deliveries, never
    /// deletes rows, and is idempotent on jobs backends that honor unique keys.
    /// This is a recovery task, not a retry scheduler: normal retries remain
    /// owned by the jobs backend.
    ///
    /// Reconciliation is opt-in and independent of [`Self::webhooks`] (which
    /// schedules retention). Both tasks use
    /// [`HousekeepingConfig::webhooks_schedule`]; register both when the
    /// application wants retention and crash-window recovery from the same
    /// bundle. Neither task starts work until the application explicitly runs
    /// the maintenance runner.
    #[cfg(feature = "housekeeping-webhooks")]
    pub fn webhooks_reconcile(mut self, dispatcher: keldstone_webhooks::WebhookDispatcher) -> Self {
        self.webhooks_reconcile = Some(dispatcher);
        self
    }

    /// Register terminal job purging with the configured job retention.
    ///
    /// The cutoff is recomputed on each run from the maintenance runner's
    /// clock. Only terminal jobs (`completed`, `failed`, `cancelled`) finished
    /// before the cutoff are removed; queued and running jobs are untouched.
    /// Default retention is seven days; see
    /// [`HousekeepingConfig::job_retention`]. Per-job
    /// `JobOptions::retention` metadata is not consulted by the underlying
    /// purge API, so set a retention that covers every job you need to keep.
    pub fn jobs(mut self, client: JobClient) -> Self {
        self.jobs = Some(JobSetup {
            client,
            retention: None,
        });
        self
    }

    /// Register terminal job purging with an explicit retention duration.
    pub fn jobs_with_retention(mut self, client: JobClient, retention: Duration) -> Self {
        self.jobs = Some(JobSetup {
            client,
            retention: Some(retention),
        });
        self
    }

    /// Register every configured task on `maintenance` and return the count.
    ///
    /// Registration validates names and cron expressions but does not run any
    /// task. Start the runner explicitly afterwards with
    /// [`Maintenance::run_until`]. A registration error may leave earlier
    /// entries registered; application startup should abort instead of running
    /// a partially configured bundle. Configure `maintenance`'s clock before
    /// calling this method: retention cutoffs capture that clock at
    /// registration.
    pub fn register(mut self, maintenance: &mut Maintenance) -> JobResult<usize> {
        let config = self.config;
        let clock = maintenance.clock();
        let mut registered = 0;

        if let Some(task) = self.sessions.take() {
            task.register(maintenance, SESSIONS_TASK, &config.sessions_schedule)?;
            registered += 1;
        }
        if let Some(task) = self.idempotency.take() {
            task.register(maintenance, IDEMPOTENCY_TASK, &config.idempotency_schedule)?;
            registered += 1;
        }
        if let Some(task) = self.saml.take() {
            task.register(maintenance, SAML_TASK, &config.saml_replay_schedule)?;
            registered += 1;
        }
        #[cfg(feature = "housekeeping-audit")]
        if let Some(setup) = self.audit.take() {
            let clock = Arc::clone(&clock);
            let task = Task::new(move || {
                let log = setup.log.clone();
                let clock = Arc::clone(&clock);
                async move {
                    let policy = audit_policy(clock.now(), setup.retention);
                    log.apply_retention(policy)
                        .await
                        .map(|_| ())
                        .map_err(|error| Box::new(error) as BoxError)
                }
            });
            task.register(maintenance, AUDIT_TASK, &config.audit_schedule)?;
            registered += 1;
        }
        #[cfg(feature = "housekeeping-webhooks")]
        if let Some(setup) = self.webhooks.take() {
            let clock = Arc::clone(&clock);
            let task = Task::new(move || {
                let dispatcher = setup.dispatcher.clone();
                let policy = Arc::clone(&setup.policy);
                let clock = Arc::clone(&clock);
                async move {
                    let policy = policy(clock.now());
                    dispatcher
                        .purge_deliveries(policy)
                        .await
                        .map(|_| ())
                        .map_err(|error| Box::new(error) as BoxError)
                }
            });
            task.register(maintenance, WEBHOOKS_TASK, &config.webhooks_schedule)?;
            registered += 1;
        }
        #[cfg(feature = "housekeeping-webhooks")]
        if let Some(dispatcher) = self.webhooks_reconcile.take() {
            let task = Task::new(move || {
                let dispatcher = dispatcher.clone();
                async move {
                    dispatcher
                        .reconcile_pending_deliveries_with_defaults()
                        .await
                        .map(|_| ())
                        .map_err(|error| Box::new(error) as BoxError)
                }
            });
            task.register(
                maintenance,
                WEBHOOK_RECONCILIATION_TASK,
                &config.webhooks_schedule,
            )?;
            registered += 1;
        }
        if let Some(setup) = self.jobs.take() {
            let retention = setup.retention.unwrap_or(config.job_retention);
            let client = setup.client;
            let clock = Arc::clone(&clock);
            let task = Task::new(move || {
                let client = client.clone();
                let clock = Arc::clone(&clock);
                async move {
                    let before = clock.now().checked_sub(retention).unwrap_or(UNIX_EPOCH);
                    client
                        .purge(Some(before))
                        .await
                        .map(|_| ())
                        .map_err(|error| Box::new(error) as BoxError)
                }
            });
            task.register(maintenance, JOBS_TASK, &config.jobs_schedule)?;
            registered += 1;
        }
        for custom in self.custom {
            custom
                .task
                .register(maintenance, &custom.name, &custom.schedule)?;
            registered += 1;
        }
        Ok(registered)
    }
}

#[cfg(feature = "housekeeping-audit")]
fn audit_policy(now: SystemTime, retention: AuditRetention) -> keldstone_audit::RetentionPolicy {
    let now_secs = now
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let cutoff = now_secs.saturating_sub(retention.older_than.as_secs());
    let mut policy = keldstone_audit::RetentionPolicy::new().older_than(cutoff);
    if let Some(count) = retention.keep_newest {
        policy = policy.keep_newest(count);
    }
    policy
}

#[cfg(test)]
mod tests {
    use super::*;
    use keldstone_clock::{Clock, ManualClock};
    use keldstone_jobs::MaintenanceMode;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn manual_at(seconds: u64) -> (Arc<ManualClock>, Arc<dyn Clock>) {
        let manual = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(seconds)));
        let clock: Arc<dyn Clock> = manual.clone();
        (manual, clock)
    }

    #[test]
    fn default_config_has_documented_schedules_and_retention() {
        let config = HousekeepingConfig::default();
        assert_eq!(config.sessions_schedule, DEFAULT_SESSIONS_SCHEDULE);
        assert_eq!(config.idempotency_schedule, DEFAULT_IDEMPOTENCY_SCHEDULE);
        assert_eq!(config.saml_replay_schedule, DEFAULT_SAML_REPLAY_SCHEDULE);
        assert_eq!(config.audit_schedule, DEFAULT_AUDIT_SCHEDULE);
        assert_eq!(config.webhooks_schedule, DEFAULT_WEBHOOKS_SCHEDULE);
        assert_eq!(config.jobs_schedule, DEFAULT_JOBS_SCHEDULE);
        assert_eq!(config.job_retention, Duration::from_secs(7 * 24 * 60 * 60));
    }

    #[cfg(all(
        feature = "housekeeping-sqlx",
        feature = "housekeeping-audit",
        feature = "housekeeping-webhooks"
    ))]
    #[tokio::test]
    async fn sqlite_backed_cleanup_tasks_run_and_preserve_live_rows() {
        use std::time::Duration;

        use keldstone::IdempotencyStore;
        use keldstone::sessions::{SessionRecord, SessionStore};
        use keldstone_audit::{
            AuditActor, AuditEvent, AuditLog, AuditOutcome, AuditSink, SqlxAuditSink,
        };
        use keldstone_jobs::{Job, JobFilter, JobOptions, Worker};
        use keldstone_sqlx::{SqlxIdempotencyStore, SqlxSessionStore};
        use keldstone_webhooks::{
            DeliveryId, DeliveryStatus, EndpointId, SqlxWebhookStore, WebhookConfig,
            WebhookDelivery, WebhookDispatcher, WebhookStore,
        };
        use serde::{Deserialize, Serialize};
        use sqlx::sqlite::SqlitePoolOptions;

        #[derive(Debug, Serialize, Deserialize)]
        struct CleanupJob;

        impl Job for CleanupJob {
            const NAME: &'static str = "housekeeping_cleanup_test_job";
        }

        let base = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let (manual, clock) = manual_at(1_700_000_000);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("sqlite pool");
        sqlx::query(keldstone_sqlx::CREATE_SESSIONS_TABLE_SQL)
            .execute(&pool)
            .await
            .expect("session schema");
        keldstone_sqlx::setup_idempotency_sqlite(&pool)
            .await
            .expect("idempotency schema");
        keldstone_jobs::setup_sqlite(&pool)
            .await
            .expect("jobs schema");
        keldstone_audit::setup_audit_sqlite(&pool)
            .await
            .expect("audit schema");
        keldstone_webhooks::setup_sqlite(&pool)
            .await
            .expect("webhooks schema");

        let sessions = SqlxSessionStore::from_pool(pool.clone()).with_clock(Arc::clone(&clock));
        let data: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({"user": "test"})).expect("session data");
        sessions
            .save(
                "expired-session",
                SessionRecord {
                    data: data.clone(),
                    expires_at: base - Duration::from_secs(10),
                },
            )
            .await
            .expect("save expired session");
        sessions
            .save(
                "live-session",
                SessionRecord {
                    data,
                    expires_at: base + Duration::from_secs(9 * 24 * 60 * 60),
                },
            )
            .await
            .expect("save live session");

        let idempotency =
            SqlxIdempotencyStore::from_pool(pool.clone()).with_clock(Arc::clone(&clock));
        idempotency
            .begin(
                "expired-idempotency-key",
                "fingerprint",
                Duration::from_secs(1),
                Duration::from_secs(1),
            )
            .await
            .expect("seed idempotency row");

        let jobs = keldstone_jobs::JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));
        jobs.enqueue_with_options(
            CleanupJob,
            JobOptions {
                max_attempts: 1,
                ..JobOptions::default()
            },
        )
        .await
        .expect("enqueue job");
        let worker = Worker::new(jobs.clone(), ())
            .register::<CleanupJob, _, _>(|_ctx, _job| async { Ok(()) });
        assert!(worker.run_once().await.expect("run job"));

        let audit_sink = SqlxAuditSink::new(pool.clone());
        let mut old_event = AuditEvent::new(AuditActor::System, "test.old", AuditOutcome::Success);
        old_event.timestamp = 1_700_000_000_u64.saturating_sub(100 * 24 * 60 * 60);
        audit_sink
            .record(old_event)
            .await
            .expect("record old audit event");
        let mut live_event =
            AuditEvent::new(AuditActor::System, "test.live", AuditOutcome::Success);
        live_event.timestamp = 1_700_000_000;
        audit_sink
            .record(live_event)
            .await
            .expect("record live audit event");
        let audit_log = AuditLog::new(audit_sink);

        let webhook_store = SqlxWebhookStore::new(pool.clone());
        let old_created = base - Duration::from_secs(40 * 24 * 60 * 60);
        webhook_store
            .insert_delivery(WebhookDelivery {
                id: DeliveryId::from("wh_dlv_old"),
                endpoint_id: EndpointId::from("wh_ep_test"),
                event_id: "evt_old".to_owned(),
                topic: "test".to_owned(),
                payload: serde_json::json!({"old": true}),
                status: DeliveryStatus::Succeeded,
                attempts: 1,
                last_status_code: Some(200),
                last_error: None,
                job_id: None,
                created_at: old_created,
                updated_at: old_created,
                completed_at: Some(old_created),
            })
            .await
            .expect("seed old delivery");
        webhook_store
            .insert_delivery(WebhookDelivery {
                id: DeliveryId::from("wh_dlv_live"),
                endpoint_id: EndpointId::from("wh_ep_test"),
                event_id: "evt_live".to_owned(),
                topic: "test".to_owned(),
                payload: serde_json::json!({"live": true}),
                status: DeliveryStatus::Succeeded,
                attempts: 1,
                last_status_code: Some(200),
                last_error: None,
                job_id: None,
                created_at: base,
                updated_at: base,
                completed_at: Some(base),
            })
            .await
            .expect("seed live delivery");
        let dispatcher =
            WebhookDispatcher::new(webhook_store, jobs.clone(), WebhookConfig::default())
                .expect("dispatcher")
                .with_clock(Arc::clone(&clock));

        let config = HousekeepingConfig {
            sessions_schedule: "* * * * * *".to_owned(),
            idempotency_schedule: "* * * * * *".to_owned(),
            audit_schedule: "* * * * * *".to_owned(),
            webhooks_schedule: "* * * * * *".to_owned(),
            jobs_schedule: "* * * * * *".to_owned(),
            job_retention: Duration::from_secs(7 * 24 * 60 * 60),
            ..HousekeepingConfig::default()
        };
        let mut maintenance = Maintenance::in_process().with_clock(Arc::clone(&clock));
        let registered = Housekeeping::new()
            .with_config(config)
            .sessions(sessions)
            .idempotency(idempotency)
            .audit(
                audit_log,
                AuditRetention::new(Duration::from_secs(90 * 24 * 60 * 60)),
            )
            .webhooks(dispatcher)
            .jobs(jobs.clone())
            .register(&mut maintenance)
            .expect("register housekeeping");
        assert_eq!(registered, 5);
        // Registration does not run the tasks.
        assert_eq!(maintenance.run_due().await.expect("not due"), 0);

        manual.advance(Duration::from_secs(8 * 24 * 60 * 60));
        assert_eq!(maintenance.run_due().await.expect("due"), 5);

        let session_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_sessions")
            .fetch_one(&pool)
            .await
            .expect("count sessions");
        assert_eq!(session_count, 1, "only the unexpired session remains");

        let idempotency_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_idempotency")
                .fetch_one(&pool)
                .await
                .expect("count idempotency rows");
        assert_eq!(idempotency_count, 0);

        assert!(
            jobs.list(JobFilter::default())
                .await
                .expect("list jobs")
                .is_empty(),
            "terminal jobs older than the configured retention are purged"
        );

        let audit_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_audit_events")
            .fetch_one(&pool)
            .await
            .expect("count audit events");
        assert_eq!(audit_count, 1, "the live audit event remains");

        let delivery_count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM keldstone_webhook_deliveries")
                .fetch_one(&pool)
                .await
                .expect("count webhook deliveries");
        assert_eq!(delivery_count, 1, "the recent delivery remains");
    }

    #[cfg(feature = "housekeeping-saml")]
    #[tokio::test]
    async fn saml_replay_cleanup_task_runs_and_removes_expired_entries() {
        use keldstone_auth_saml::{MemorySamlStore, SamlReplayStore, SamlService};
        use keldstone_auth_session::{AuthService, MemoryAuthStore};
        use keldstone_orgs::{MemoryOrgStore, OrgService};

        let (manual, clock) = manual_at(10_000);
        let store = MemorySamlStore::new();
        let service = SamlService::new(
            store,
            Arc::new(AuthService::new(MemoryAuthStore::new())),
            Arc::new(OrgService::new(MemoryOrgStore::new())),
        )
        .with_clock(Arc::clone(&clock));
        service
            .store()
            .record_assertion("expired-assertion", 100, 1)
            .await
            .expect("seed expired replay entry");

        let config = HousekeepingConfig {
            saml_replay_schedule: "* * * * * *".to_owned(),
            ..HousekeepingConfig::default()
        };
        let mut maintenance = Maintenance::in_process().with_clock(Arc::clone(&clock));
        let registered = Housekeeping::new()
            .with_config(config)
            .saml(service.clone())
            .register(&mut maintenance)
            .expect("register SAML cleanup");
        assert_eq!(registered, 1);
        manual.advance(Duration::from_secs(1));
        assert_eq!(maintenance.run_due().await.expect("due"), 1);
        assert_eq!(
            service.cleanup_replay().await.expect("post-cleanup count"),
            0,
            "the maintenance task removed the expired replay entry"
        );
    }

    #[tokio::test]
    async fn custom_tasks_are_explicit_and_builder_does_not_start_work() {
        let (manual, clock) = manual_at(1);
        let mut maintenance = Maintenance::in_process().with_clock(clock);
        let runs = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&runs);
        let registered = Housekeeping::new()
            .task("custom-cleanup", "* * * * * *", move || {
                let counter = Arc::clone(&counter);
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            })
            .register(&mut maintenance)
            .expect("register custom task");
        assert_eq!(registered, 1);
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(maintenance.mode(), MaintenanceMode::InProcess);
        assert_eq!(maintenance.run_due().await.expect("not due"), 0);
        manual.advance(Duration::from_secs(1));
        assert_eq!(maintenance.run_due().await.expect("due"), 1);
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[cfg(feature = "housekeeping-webhooks")]
    #[tokio::test]
    async fn webhook_reconciliation_task_requeues_deliveries_without_a_job_id() {
        use keldstone_jobs::JobFilter;
        use keldstone_webhooks::{
            DEFAULT_QUEUE, DeliveryId, DeliveryStatus, EndpointId, MemoryWebhookStore,
            WebhookConfig, WebhookDelivery, WebhookDispatcher, WebhookStore,
        };

        let (manual, clock) = manual_at(10_000);
        let store = MemoryWebhookStore::new();
        let jobs = JobClient::memory();
        let dispatcher =
            WebhookDispatcher::new(store.clone(), jobs.clone(), WebhookConfig::default())
                .expect("dispatcher")
                .with_clock(Arc::clone(&clock));
        let delivery_id = DeliveryId::from("wh_dlv_reconciliation_task");
        let created_at = UNIX_EPOCH + Duration::from_secs(10_000);
        store
            .insert_delivery(WebhookDelivery {
                id: delivery_id.clone(),
                endpoint_id: EndpointId::from("wh_ep_reconciliation_task"),
                event_id: "evt_reconciliation_task".to_owned(),
                topic: "invoice.paid".to_owned(),
                payload: serde_json::json!({"invoice": "in_reconcile"}),
                status: DeliveryStatus::Queued,
                attempts: 0,
                last_status_code: None,
                last_error: None,
                job_id: None,
                created_at,
                updated_at: created_at,
                completed_at: None,
            })
            .await
            .expect("seed pending delivery");

        let config = HousekeepingConfig {
            webhooks_schedule: "* * * * * *".to_owned(),
            ..HousekeepingConfig::default()
        };
        let mut maintenance = Maintenance::in_process().with_clock(Arc::clone(&clock));
        let registered = Housekeeping::new()
            .with_config(config)
            .webhooks_reconcile(dispatcher)
            .register(&mut maintenance)
            .expect("register webhook reconciliation");
        assert_eq!(registered, 1);
        assert_eq!(maintenance.run_due().await.expect("not due"), 0);

        manual.advance(Duration::from_secs(1));
        assert_eq!(maintenance.run_due().await.expect("due"), 1);
        let delivery = store
            .get_delivery(&delivery_id)
            .await
            .expect("read delivery")
            .expect("delivery exists");
        assert!(delivery.job_id.is_some());
        assert_eq!(delivery.status, DeliveryStatus::Queued);
        let job_filter = JobFilter {
            queue: Some(DEFAULT_QUEUE.to_owned()),
            status: None,
            limit: None,
        };
        assert_eq!(
            jobs.list(job_filter.clone())
                .await
                .expect("list delivery jobs")
                .len(),
            1
        );

        manual.advance(Duration::from_secs(1));
        assert_eq!(maintenance.run_due().await.expect("due"), 1);
        assert_eq!(
            jobs.list(job_filter)
                .await
                .expect("list delivery jobs")
                .len(),
            1,
            "a second reconciliation run reuses the recorded delivery job"
        );
    }
}
