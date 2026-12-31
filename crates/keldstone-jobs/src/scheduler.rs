//! UTC cron scheduling with slot-based deduplication.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use cron::Schedule;
use keldstone_clock::{Clock, SystemClock};

use crate::{Job, JobClient, JobError, JobResult};

const CRON_UNIQUE_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

type EnqueueFuture = Pin<Box<dyn Future<Output = JobResult<crate::JobId>> + Send>>;
type Enqueue = Arc<dyn Fn(JobClient, DateTime<Utc>) -> EnqueueFuture + Send + Sync>;

struct Registration {
    name: String,
    schedule: Schedule,
    next: Option<DateTime<Utc>>,
    enqueue: Enqueue,
}

/// A UTC cron scheduler for queued jobs.
pub struct Scheduler {
    client: JobClient,
    names: HashSet<String>,
    registrations: Vec<Registration>,
    clock: Arc<dyn Clock>,
}

impl Scheduler {
    /// Create a scheduler bound to a job client.
    pub fn new(client: JobClient) -> Self {
        Self {
            client,
            names: HashSet::new(),
            registrations: Vec::new(),
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Use an injected clock for schedule calculations.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Register a job type and cron expression.
    ///
    /// The expression uses the `cron` crate's UTC syntax. Each due slot is
    /// enqueued with a unique key derived from the registration name and slot;
    /// missed slots are not caught up. Slot deduplication inherits the
    /// backend's unique-key concurrency guarantees; see the crate README.
    pub fn register<J>(
        &mut self,
        name: impl Into<String>,
        expression: &str,
        job: J,
    ) -> JobResult<()>
    where
        J: Job + Clone,
    {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(JobError::new("scheduled job name must not be empty"));
        }
        if !self.names.insert(name.clone()) {
            return Err(JobError::new("scheduled job name is already registered"));
        }
        let schedule = expression
            .parse::<Schedule>()
            .map_err(|_| JobError::new("invalid cron expression"))?;
        let next = schedule.after(&now_utc(self.clock.as_ref())).next();
        let key_name = name.clone();
        let enqueue: Enqueue = Arc::new(move |client, slot| {
            let job = job.clone();
            let key_name = key_name.clone();
            Box::pin(async move {
                let mut options = J::options();
                options.queue = if options.queue.trim().is_empty() {
                    "default".to_owned()
                } else {
                    options.queue
                };
                options.unique_key = Some(format!(
                    "__keldstone_cron:{key_name}:{}",
                    slot.timestamp_millis()
                ));
                options.unique_for = Some(CRON_UNIQUE_WINDOW);
                client.enqueue_with_options(job, options).await
            })
        });
        self.registrations.push(Registration {
            name,
            schedule,
            next,
            enqueue,
        });
        Ok(())
    }

    /// Enqueue every slot that is due at the scheduler's current clock time.
    ///
    /// This drains every currently due slot without waiting for a future wake.
    /// Use it with an injected clock for deterministic scheduling tests or
    /// application-driven polling; [`Self::run_until`] is the normal loop.
    pub async fn run_due(&mut self) -> JobResult<usize> {
        let client = self.client.clone();
        let now = now_utc(self.clock.as_ref());
        let mut enqueued = 0;
        for registration in &mut self.registrations {
            if registration.next.is_some_and(|next| next <= now) {
                let slot = registration.next.expect("filtered due registration");
                if let Err(error) = (registration.enqueue)(client.clone(), slot).await {
                    tracing::warn!(
                        %error,
                        schedule = %registration.name,
                        "scheduled job enqueue failed"
                    );
                }
                registration.next = registration.schedule.after(&now).next();
                enqueued += 1;
            }
        }
        Ok(enqueued)
    }

    /// Run until shutdown, enqueuing each due slot once.
    pub async fn run_until<F>(self, shutdown: F) -> JobResult<()>
    where
        F: Future<Output = ()>,
    {
        let client = self.client;
        let mut registrations = self.registrations;
        let clock = self.clock;
        tokio::pin!(shutdown);
        loop {
            let next_wake = registrations
                .iter()
                .filter_map(|registration| registration.next)
                .min();
            let Some(next_wake) = next_wake else {
                tokio::select! {
                    _ = &mut shutdown => break,
                    _ = std::future::pending::<()>() => {}
                }
                continue;
            };
            let now = now_utc(clock.as_ref());
            if next_wake > now {
                let wait = (next_wake - now).to_std().unwrap_or(Duration::ZERO);
                tokio::select! {
                    _ = &mut shutdown => break,
                    _ = tokio::time::sleep(wait) => continue,
                }
            }

            for registration in registrations
                .iter_mut()
                .filter(|registration| registration.next.is_some_and(|next| next <= now))
            {
                let slot = registration.next.expect("filtered due registration");
                if let Err(error) = (registration.enqueue)(client.clone(), slot).await {
                    tracing::warn!(%error, schedule = %registration.name, "scheduled job enqueue failed");
                }
                registration.next = registration.schedule.after(&now_utc(clock.as_ref())).next();
            }
        }
        Ok(())
    }

    /// Run forever.
    pub async fn run(self) -> JobResult<()> {
        self.run_until(std::future::pending()).await
    }
}

fn now_utc(clock: &dyn Clock) -> DateTime<Utc> {
    DateTime::<Utc>::from(clock.now())
}
