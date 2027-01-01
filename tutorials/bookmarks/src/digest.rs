//! Background bookmark digest jobs.

use keldstone_jobs::{BoxError, Job, Worker};
use keldstone_mail::{Mailer, Message};
use serde::{Deserialize, Serialize};

/// Queue a short summary of a user's saved bookmarks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarkDigestJob {
    /// Recipient email address captured from the signed-in user.
    pub email: String,
    /// Number of bookmarks at the time the job was queued.
    pub count: u32,
}

impl Job for BookmarkDigestJob {
    const NAME: &'static str = "bookmark.digest";
}

/// Register the bookmark digest handler on a worker with a mailer state.
pub fn register_bookmark_jobs(worker: Worker<Mailer>) -> Worker<Mailer> {
    worker.register::<BookmarkDigestJob, _, _>(|context, job| {
        let mailer = context.state().clone();
        async move {
            let message = Message::new()
                .to(job.email)
                .subject("Your bookmarks digest")
                .text(format!("You have {} saved bookmark(s).", job.count));
            mailer
                .send_now(&message)
                .await
                .map_err(|error| Box::new(error) as BoxError)
        }
    })
}
