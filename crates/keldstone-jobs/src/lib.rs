//! Durable background jobs and scheduling for Keldstone applications.
//!
//! The default feature provides an in-memory backend for tests and
//! single-process applications. SQL backends are opt-in companion features and
//! use the same application-owned SQLx stack as `keldstone-sqlx`.
//!
//! Workers poll their backend by default. Opt in to best-effort wakeups with
//! [`Worker::wakeups`] to reduce dispatch latency on the in-memory and
//! PostgreSQL backends; periodic polling remains the correctness fallback and
//! is the only mechanism for other backends and for delayed or retried work.
//!
//! ```
//! use keldstone_jobs::{Job, JobClient, Worker};
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Serialize, Deserialize)]
//! struct SendWelcome { user_id: String }
//!
//! impl Job for SendWelcome {
//!     const NAME: &'static str = "send_welcome";
//! }
//!
//! # async fn example() {
//! let client = JobClient::memory();
//! let worker = Worker::new(client.clone(), ())
//!     .register::<SendWelcome, _, _>(|_context, job| async move {
//!         println!("welcome {}", job.user_id);
//!         Ok(())
//!     });
//! client.enqueue(SendWelcome { user_id: "u_1".into() }).await.unwrap();
//! worker.run_once().await.unwrap();
//! # }
//! ```

mod backend;
mod cancellation;
mod client;
mod error;
mod job;
mod limits;
#[cfg(feature = "maintenance")]
mod maintenance;
#[cfg(feature = "outbox")]
mod outbox;
#[cfg(feature = "cron")]
mod scheduler;
pub mod schema;
mod util;
mod wakeup;
mod worker;

pub use cancellation::JobCancellationToken;
pub use client::JobClient;
pub use error::{BoxError, JobError, JobResult};
pub use job::{
    Job, JobContext, JobFilter, JobHandlerFuture, JobHandlerResult, JobId, JobOptions, JobStatus,
    JobSummary,
};
#[cfg(feature = "outbox")]
pub use outbox::{OutboxEvent, OutboxRegistry};
#[cfg(all(feature = "outbox", feature = "mysql"))]
pub use outbox::{enqueue_mysql_transaction, enqueue_mysql_transaction_with_clock};
#[cfg(all(feature = "outbox", feature = "postgres"))]
pub use outbox::{enqueue_postgres_transaction, enqueue_postgres_transaction_with_clock};
#[cfg(all(feature = "outbox", feature = "sqlite"))]
pub use outbox::{enqueue_sqlite_transaction, enqueue_sqlite_transaction_with_clock};
pub use worker::{Worker, WorkerHandle};

#[cfg(feature = "sqlite")]
pub use backend::sqlite::{
    enqueue_in_sqlite_transaction, enqueue_in_sqlite_transaction_with_clock, setup_sqlite,
};
#[cfg(feature = "postgres")]
pub use backend::sqlx_backend::{
    POSTGRES_JOBS_WAKEUP_CHANNEL, enqueue_in_postgres_transaction,
    enqueue_in_postgres_transaction_with_clock, setup_postgres,
};
#[cfg(feature = "mysql")]
pub use backend::sqlx_backend::{
    enqueue_in_mysql_transaction, enqueue_in_mysql_transaction_with_clock, setup_mysql,
};
#[cfg(feature = "maintenance")]
pub use maintenance::{MAINTENANCE_JOB_NAME, MAINTENANCE_QUEUE, Maintenance, MaintenanceMode};
#[cfg(feature = "redis")]
pub use redis::aio::ConnectionManager;
#[cfg(feature = "cron")]
pub use scheduler::Scheduler;
#[cfg(feature = "mysql")]
pub use schema::{MYSQL_JOBS_QUEUE_STATE_TABLE_SQL, MYSQL_JOBS_SCHEMA_SQL, MYSQL_JOBS_TABLE_SQL};
#[cfg(feature = "postgres")]
pub use schema::{
    POSTGRES_JOBS_INDEX_SQL, POSTGRES_JOBS_QUEUE_STATE_TABLE_SQL, POSTGRES_JOBS_SCHEMA_SQL,
    POSTGRES_JOBS_TABLE_SQL,
};
#[cfg(feature = "sqlite")]
pub use schema::{
    SQLITE_JOBS_INDEX_SQL, SQLITE_JOBS_QUEUE_STATE_TABLE_SQL, SQLITE_JOBS_SCHEMA_SQL,
    SQLITE_JOBS_TABLE_SQL,
};
#[cfg(feature = "sqlite")]
pub use sqlx::SqlitePool;

#[cfg(test)]
mod tests;
