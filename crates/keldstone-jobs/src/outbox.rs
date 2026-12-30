//! Transactional outbox events built on the durable jobs queue.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{BoxError, Job, JobContext, JobError, JobHandlerResult, Worker};
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use crate::{JobId, JobOptions};
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
use keldstone_clock::Clock;

/// A topic-dispatched event stored in the jobs table for transactional outbox
/// delivery. Delivery is at-least-once; consumers should deduplicate by
/// `event_id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OutboxEvent {
    pub event_id: String,
    pub topic: String,
    pub payload: Value,
}

impl OutboxEvent {
    /// Build a validated outbox event with a generated event id.
    pub fn new<T: Serialize>(topic: &str, payload: &T) -> Result<Self, JobError> {
        let topic = validate_topic(topic)?;
        let payload = serde_json::to_value(payload)
            .map_err(|_| JobError::new("outbox payload could not be serialized"))?;
        Ok(Self {
            event_id: uuid::Uuid::new_v4().to_string(),
            topic,
            payload,
        })
    }

    /// Replace the generated event id (for deterministic deduplication).
    pub fn with_event_id(mut self, event_id: impl Into<String>) -> Result<Self, JobError> {
        let event_id = event_id.into();
        if event_id.trim().is_empty() || event_id.len() > 128 {
            return Err(JobError::new("outbox event id is invalid"));
        }
        self.event_id = event_id;
        Ok(self)
    }
}

impl Job for OutboxEvent {
    const NAME: &'static str = "__keldstone_outbox";
}

fn validate_topic(topic: &str) -> Result<String, JobError> {
    let topic = topic.trim();
    if topic.is_empty()
        || topic.len() > 128
        || !topic.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-')
        })
    {
        return Err(JobError::new(
            "outbox topic must be 1-128 characters of ASCII letters, digits, '.', '_' or '-'",
        ));
    }
    Ok(topic.to_owned())
}

type Handler<S> = Arc<
    dyn Fn(JobContext<S>, Value) -> Pin<Box<dyn Future<Output = JobHandlerResult> + Send>>
        + Send
        + Sync,
>;

/// Topic handlers for outbox events, mounted on a `Worker`.
pub struct OutboxRegistry<S> {
    handlers: HashMap<String, Handler<S>>,
}

impl<S> Default for OutboxRegistry<S> {
    fn default() -> Self {
        Self {
            handlers: HashMap::new(),
        }
    }
}

impl<S> OutboxRegistry<S> {
    /// Start an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a typed handler for one topic.
    pub fn register<T, F, Fut>(
        mut self,
        topic: impl AsRef<str>,
        handler: F,
    ) -> Result<Self, JobError>
    where
        T: DeserializeOwned + Send + Sync + 'static,
        F: Fn(JobContext<S>, T) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = JobHandlerResult> + Send + 'static,
        S: Send + Sync + 'static,
    {
        let topic = validate_topic(topic.as_ref())?;
        if self.handlers.contains_key(&topic) {
            return Err(JobError::new(format!(
                "outbox topic `{topic}` is already registered"
            )));
        }
        let handler = Arc::new(handler);
        let raw: Handler<S> = Arc::new(move |ctx, value| {
            let handler = Arc::clone(&handler);
            Box::pin(async move {
                let payload = serde_json::from_value::<T>(value).map_err(|_| {
                    Box::new(JobError::new(
                        "outbox payload does not match the topic type",
                    )) as BoxError
                })?;
                handler(ctx, payload).await
            })
        });
        self.handlers.insert(topic, raw);
        Ok(self)
    }

    /// Attach all registered topic handlers to a worker.
    pub fn mount(self, worker: Worker<S>) -> Worker<S>
    where
        S: Send + Sync + 'static,
    {
        let registry = Arc::new(self);
        worker.register::<OutboxEvent, _, _>(move |ctx, event| {
            let registry = Arc::clone(&registry);
            async move {
                let Some(handler) = registry.handlers.get(&event.topic).cloned() else {
                    return Err(Box::new(JobError::new(format!(
                        "no outbox handler for topic `{}`",
                        event.topic
                    ))) as BoxError);
                };
                handler(ctx, event.payload).await
            }
        })
    }
}

#[cfg(feature = "sqlite")]
/// Enqueue an outbox event inside an existing SQLite transaction.
///
/// This helper uses the system clock for job timestamps and unique-window
/// checks; use [`enqueue_sqlite_transaction_with_clock`] to supply the clock
/// shared by the `JobClient` and worker.
pub async fn enqueue_sqlite_transaction<T: Serialize>(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    topic: &str,
    payload: &T,
    options: JobOptions,
) -> Result<JobId, JobError> {
    crate::enqueue_in_sqlite_transaction(transaction, OutboxEvent::new(topic, payload)?, options)
        .await
}

#[cfg(feature = "sqlite")]
/// Enqueue an outbox event inside an existing SQLite transaction using an
/// explicit clock.
///
/// The supplied `clock` determines `created_at`, `run_at`, and unique-window
/// checks for the stored outbox job, so pass the same clock as the
/// `JobClient`/worker (for example [`JobClient::clock`](crate::JobClient::clock)).
pub async fn enqueue_sqlite_transaction_with_clock<T: Serialize>(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    topic: &str,
    payload: &T,
    options: JobOptions,
    clock: Arc<dyn Clock>,
) -> Result<JobId, JobError> {
    crate::enqueue_in_sqlite_transaction_with_clock(
        transaction,
        OutboxEvent::new(topic, payload)?,
        options,
        clock,
    )
    .await
}

#[cfg(feature = "postgres")]
/// Enqueue an outbox event inside an existing PostgreSQL transaction.
///
/// This helper uses the system clock for job timestamps and unique-window
/// checks; use [`enqueue_postgres_transaction_with_clock`] to supply the clock
/// shared by the `JobClient` and worker.
pub async fn enqueue_postgres_transaction<T: Serialize>(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    topic: &str,
    payload: &T,
    options: JobOptions,
) -> Result<JobId, JobError> {
    crate::enqueue_in_postgres_transaction(transaction, OutboxEvent::new(topic, payload)?, options)
        .await
}

#[cfg(feature = "postgres")]
/// Enqueue an outbox event inside an existing PostgreSQL transaction using an
/// explicit clock.
///
/// The supplied `clock` determines `created_at`, `run_at`, and unique-window
/// checks for the stored outbox job, so pass the same clock as the
/// `JobClient`/worker (for example [`JobClient::clock`](crate::JobClient::clock)).
pub async fn enqueue_postgres_transaction_with_clock<T: Serialize>(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    topic: &str,
    payload: &T,
    options: JobOptions,
    clock: Arc<dyn Clock>,
) -> Result<JobId, JobError> {
    crate::enqueue_in_postgres_transaction_with_clock(
        transaction,
        OutboxEvent::new(topic, payload)?,
        options,
        clock,
    )
    .await
}

#[cfg(feature = "mysql")]
/// Enqueue an outbox event inside an existing MySQL transaction.
///
/// This helper uses the system clock for job timestamps and unique-window
/// checks; use [`enqueue_mysql_transaction_with_clock`] to supply the clock
/// shared by the `JobClient` and worker.
pub async fn enqueue_mysql_transaction<T: Serialize>(
    transaction: &mut sqlx::Transaction<'_, sqlx::MySql>,
    topic: &str,
    payload: &T,
    options: JobOptions,
) -> Result<JobId, JobError> {
    crate::enqueue_in_mysql_transaction(transaction, OutboxEvent::new(topic, payload)?, options)
        .await
}

#[cfg(feature = "mysql")]
/// Enqueue an outbox event inside an existing MySQL transaction using an
/// explicit clock.
///
/// The supplied `clock` determines `created_at`, `run_at`, and unique-window
/// checks for the stored outbox job, so pass the same clock as the
/// `JobClient`/worker (for example [`JobClient::clock`](crate::JobClient::clock)).
pub async fn enqueue_mysql_transaction_with_clock<T: Serialize>(
    transaction: &mut sqlx::Transaction<'_, sqlx::MySql>,
    topic: &str,
    payload: &T,
    options: JobOptions,
    clock: Arc<dyn Clock>,
) -> Result<JobId, JobError> {
    crate::enqueue_in_mysql_transaction_with_clock(
        transaction,
        OutboxEvent::new(topic, payload)?,
        options,
        clock,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    struct Seen {
        value: u32,
    }

    #[test]
    fn validates_topics_and_event_ids() {
        assert!(OutboxEvent::new("payments.captured", &serde_json::json!({"x": 1})).is_ok());
        assert!(OutboxEvent::new("payments captured", &1).is_err());
        assert!(OutboxEvent::new("", &1).is_err());
        assert!(
            OutboxEvent::new("topic", &1)
                .unwrap()
                .with_event_id("")
                .is_err()
        );
    }

    #[tokio::test]
    async fn dispatch_typed_topic_and_reject_unknown_header() {
        let client = crate::JobClient::memory();
        let registry = OutboxRegistry::<()>::new()
            .register::<Seen, _, _>("demo", |_ctx, event| async move {
                assert_eq!(event.value, 7);
                Ok(())
            })
            .unwrap();
        let worker = registry.mount(Worker::new(client.clone(), ()));
        client
            .enqueue(OutboxEvent::new("demo", &serde_json::json!({"value": 7})).unwrap())
            .await
            .unwrap();
        worker.run_once().await.unwrap();
        let summary = client.list(crate::JobFilter::default()).await.unwrap();
        assert_eq!(summary[0].status, crate::JobStatus::Completed);
    }
}
