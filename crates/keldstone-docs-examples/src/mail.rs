//! Capture-transport mail and notification fan-out over jobs.
//!
//! Backs `docs/integrations.md#mail-and-notifications` and
//! `docs/recipes.md#transactional-mail-and-notifications`.

use std::error::Error;

use keldstone_jobs::{JobClient, JobStatus, Worker};
use keldstone_mail::{MailActivity, Mailer, MemoryTransport, Message, register_mail_worker};
use keldstone_notify::{Notification, Notifier, register_notification_worker};
use serde_json::json;

/// Run the mail and notification capture demos and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    let transport = MemoryTransport::new();
    let activity = MailActivity::new(8);
    let mailer = Mailer::new(transport.clone())
        .with_default_from("no-reply@example.test")
        .with_activity(activity.clone());

    mailer
        .send_now(
            &Message::new()
                .to("alice@example.com")
                .subject("Immediate")
                .text("captured immediately"),
        )
        .await?;

    // Queued mail: Mailer::send_later enqueues SendMailJob, and the registered
    // worker performs the delivery through the same capture transport.
    let mail_jobs = JobClient::memory();
    let mail_worker =
        register_mail_worker(Worker::new(mail_jobs.clone(), ()), mailer.clone()).queues(["mail"]);
    let queued_id = mailer
        .send_later(
            &mail_jobs,
            &Message::new()
                .to("bob@example.com")
                .subject("Queued")
                .text("captured by the worker"),
        )
        .await?;
    if !mail_worker.run_once().await? {
        return Err("mail worker did not claim the queued message".into());
    }
    if mail_jobs.get(&queued_id).await?.map(|job| job.status) != Some(JobStatus::Completed) {
        return Err("queued mail job did not complete".into());
    }

    // Notifier fans out to every configured channel. With only the capture
    // email channel configured, the queued notification becomes a mail job.
    let notify_jobs = JobClient::memory();
    let notifier = Notifier::new().with_mailer(mailer.clone());
    let notify_worker =
        register_notification_worker(Worker::new(notify_jobs.clone(), ()), notifier.clone())
            .queues(["notifications"]);
    let notification_id = notifier
        .notify_later(
            &notify_jobs,
            Notification::new("Invoice paid", json!({"invoice": 42}))
                .to("carol@example.com")
                .text("Your invoice was paid."),
        )
        .await?;
    if !notify_worker.run_once().await? {
        return Err("notification worker did not claim the queued notification".into());
    }
    if notify_jobs
        .get(&notification_id)
        .await?
        .map(|job| job.status)
        != Some(JobStatus::Completed)
    {
        return Err("queued notification job did not complete".into());
    }

    let captured = transport.sent();
    if captured.len() != 3 {
        return Err(format!("expected three captured messages, got {}", captured.len()).into());
    }
    let subjects: Vec<&str> = captured
        .iter()
        .map(|message| message.subject.as_str())
        .collect();
    if subjects != ["Immediate", "Queued", "Invoice paid"] {
        return Err(format!("unexpected captured subjects: {subjects:?}").into());
    }
    if !captured.iter().all(|message| {
        message
            .from
            .as_ref()
            .is_some_and(|from| from.email == "no-reply@example.test")
    }) {
        return Err("default sender was not applied".into());
    }

    // Activity summaries contain counts and delivery outcomes only.
    let entries = activity.entries();
    if entries.len() != 3 {
        return Err(format!("expected three activity summaries, got {}", entries.len()).into());
    }
    if entries.iter().any(|entry| entry.subject.is_empty()) {
        return Err("activity summary lost the subject".into());
    }

    Ok("capture mail, queued mail, and queued notification fan-out verified".to_owned())
}
