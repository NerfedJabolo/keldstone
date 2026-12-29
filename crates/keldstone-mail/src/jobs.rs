//! Queued mail delivery through `keldstone-jobs`.

use keldstone_jobs::{BoxError, Job, JobClient, JobId, JobOptions, Worker};
use serde::{Deserialize, Serialize};

use crate::error::{MailError, MailResult};
use crate::message::Message;
use crate::transport::Mailer;

/// Serializable queued mail job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMailJob {
    /// Fully prepared message.
    pub message: Message,
}

impl Job for SendMailJob {
    const NAME: &'static str = "keldstone_mail.send";

    fn options() -> JobOptions {
        JobOptions {
            queue: "mail".to_owned(),
            max_attempts: 5,
            ..JobOptions::default()
        }
    }
}

impl Mailer {
    /// Validate a message and enqueue it through `keldstone-jobs`.
    pub async fn send_later(&self, client: &JobClient, message: &Message) -> MailResult<JobId> {
        let prepared = self.prepare(message)?;
        client
            .enqueue(SendMailJob { message: prepared })
            .await
            .map_err(|error| MailError::new(format!("could not enqueue mail: {error}")))
    }

    /// Validate a message and enqueue it with explicit job options.
    pub async fn send_later_with_options(
        &self,
        client: &JobClient,
        message: &Message,
        options: JobOptions,
    ) -> MailResult<JobId> {
        let prepared = self.prepare(message)?;
        client
            .enqueue_with_options(SendMailJob { message: prepared }, options)
            .await
            .map_err(|error| MailError::new(format!("could not enqueue mail: {error}")))
    }
}

/// Register the queued mail handler on a worker.
pub fn register_mail_worker<S>(worker: Worker<S>, mailer: Mailer) -> Worker<S>
where
    S: Send + Sync + 'static,
{
    worker.register::<SendMailJob, _, _>(move |_context, job| {
        let mailer = mailer.clone();
        async move {
            mailer
                .send_now(&job.message)
                .await
                .map_err(|error| Box::new(error) as BoxError)
        }
    })
}
