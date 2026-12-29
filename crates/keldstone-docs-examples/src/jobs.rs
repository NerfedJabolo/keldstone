//! Durable jobs on the in-memory backend and the SQLite transactional outbox.
//!
//! Backs `docs/integrations.md#background-jobs-and-scheduling`,
//! `docs/integrations.md#lifecycle-and-outbox`, and
//! `docs/recipes.md#durable-work-outbox-and-customer-webhooks`.

use std::error::Error;
use std::sync::{Arc, Mutex};

use keldstone_jobs::{
    Job, JobClient, JobOptions, JobStatus, OutboxRegistry, Worker, enqueue_sqlite_transaction,
};
use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqlitePoolOptions;

/// A queued thumbnail job.
#[derive(Debug, Serialize, Deserialize)]
struct ThumbnailJob {
    id: u64,
}

impl Job for ThumbnailJob {
    const NAME: &'static str = "thumbnail";
}

/// Payload stored in the transactional outbox for an invoice event.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct InvoicePaid {
    id: u64,
}

/// Run a job on the memory backend.
pub async fn memory_demo() -> Result<(), Box<dyn Error>> {
    let client = JobClient::memory();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let worker = Worker::new(client.clone(), Arc::clone(&seen)).register::<ThumbnailJob, _, _>(
        |ctx, job| async move {
            if let Ok(mut seen) = ctx.state().lock() {
                seen.push(job.id);
            }
            Ok(())
        },
    );

    let id = client.enqueue(ThumbnailJob { id: 7 }).await?;
    if !worker.run_once().await? {
        return Err("memory worker did not claim the queued job".into());
    }
    let summary = client
        .get(&id)
        .await?
        .ok_or("completed job was not retained")?;
    if summary.status != JobStatus::Completed {
        return Err(format!("unexpected job status: {}", summary.status).into());
    }
    let seen = seen.lock().map_err(|_| "job state lock poisoned")?.clone();
    if seen != vec![7] {
        return Err(format!("unexpected job payloads: {seen:?}").into());
    }
    Ok(())
}

/// Run the SQLite transactional outbox demo.
pub async fn outbox_demo() -> Result<(), Box<dyn Error>> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?;
    keldstone_jobs::setup_sqlite(&pool).await?;
    sqlx::query("CREATE TABLE invoices (id INTEGER PRIMARY KEY)")
        .execute(&pool)
        .await?;

    let client = JobClient::sqlite(pool.clone());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let registry = OutboxRegistry::<Arc<Mutex<Vec<u64>>>>::new().register(
        "invoice.paid",
        |ctx, event: InvoicePaid| async move {
            if let Ok(mut seen) = ctx.state().lock() {
                seen.push(event.id);
            }
            Ok(())
        },
    )?;
    let worker = registry.mount(Worker::new(client.clone(), Arc::clone(&seen)));

    // The business write and the outbox event commit together.
    let mut transaction = pool.begin().await?;
    sqlx::query("INSERT INTO invoices (id) VALUES (?)")
        .bind(42_i64)
        .execute(&mut *transaction)
        .await?;
    let committed = enqueue_sqlite_transaction(
        &mut transaction,
        "invoice.paid",
        &InvoicePaid { id: 42 },
        JobOptions::default(),
    )
    .await?;
    transaction.commit().await?;

    // A rolled-back transaction must leave neither the invoice nor the event.
    let mut transaction = pool.begin().await?;
    sqlx::query("INSERT INTO invoices (id) VALUES (?)")
        .bind(43_i64)
        .execute(&mut *transaction)
        .await?;
    let rolled_back = enqueue_sqlite_transaction(
        &mut transaction,
        "invoice.paid",
        &InvoicePaid { id: 43 },
        JobOptions::default(),
    )
    .await?;
    transaction.rollback().await?;

    if client.get(&rolled_back).await?.is_some() {
        return Err("rolled-back outbox event was still queued".into());
    }
    let invoice_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM invoices")
        .fetch_one(&pool)
        .await?;
    if invoice_count != 1 {
        return Err(format!("rolled-back invoice was committed: {invoice_count}").into());
    }

    if !worker.run_once().await? {
        return Err("outbox worker did not claim the committed event".into());
    }
    let seen = seen
        .lock()
        .map_err(|_| "outbox state lock poisoned")?
        .clone();
    if seen != vec![42] {
        return Err(format!("unexpected outbox payloads: {seen:?}").into());
    }
    let summary = client
        .get(&committed)
        .await?
        .ok_or("committed outbox job was not retained")?;
    if summary.status != JobStatus::Completed {
        return Err(format!("unexpected outbox job status: {}", summary.status).into());
    }
    Ok(())
}

/// Run both job demos and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    memory_demo().await?;
    outbox_demo().await?;
    Ok("memory jobs and SQLite transactional outbox verified".to_owned())
}
