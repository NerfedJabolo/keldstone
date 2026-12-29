//! Queued notification delivery.

use keldstone_jobs::{BoxError, Job, JobOptions, Worker};
use serde::{Deserialize, Serialize};

use crate::notification::{Notification, Notifier};

/// Serializable queued notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendNotificationJob {
    /// Notification payload.
    pub notification: Notification,
}

impl Job for SendNotificationJob {
    const NAME: &'static str = "keldstone_notify.send";

    fn options() -> JobOptions {
        JobOptions {
            queue: "notifications".to_owned(),
            max_attempts: 5,
            ..JobOptions::default()
        }
    }
}

/// Register the notification handler on a worker.
pub fn register_notification_worker<S>(worker: Worker<S>, notifier: Notifier) -> Worker<S>
where
    S: Send + Sync + 'static,
{
    worker.register::<SendNotificationJob, _, _>(move |_context, job| {
        let notifier = notifier.clone();
        async move {
            notifier
                .notify(&job.notification)
                .await
                .map_err(|error| Box::new(error) as BoxError)
        }
    })
}
