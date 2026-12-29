use crate::{sign_webhook, verify_webhook_signature};

#[test]
fn signatures_round_trip_and_reject_tampering() {
    let body = br#"{"event":"created"}"#;
    let signature = sign_webhook(b"secret", body);
    assert!(verify_webhook_signature(b"secret", body, &signature));
    assert!(verify_webhook_signature(
        b"secret",
        body,
        &format!("sha256={signature}")
    ));
    assert!(!verify_webhook_signature(b"wrong", body, &signature));
    assert!(!verify_webhook_signature(b"secret", b"{}", &signature));
}

#[cfg(feature = "email")]
#[tokio::test]
async fn email_channel_validates_recipients() {
    use keldstone_mail::{Mailer, MemoryTransport};
    use serde_json::json;

    use crate::Notifier;

    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone()).with_default_from("default@example.com");
    let notifier = Notifier::new().with_mailer(mailer);
    let notification = crate::Notification::new("Subject", json!({ "id": 1 }))
        .to("recipient@example.com")
        .text("Body");
    notifier.notify(&notification).await.expect("notify");
    assert_eq!(transport.len(), 1);
}

#[cfg(all(feature = "email", feature = "jobs"))]
#[tokio::test]
async fn queued_notification_uses_jobs_worker() {
    use keldstone_jobs::{JobClient, Worker};
    use keldstone_mail::{Mailer, MemoryTransport};
    use serde_json::json;

    use crate::Notifier;

    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone()).with_default_from("default@example.com");
    let notifier = Notifier::new().with_mailer(mailer);
    let client = JobClient::memory();
    let worker =
        crate::register_notification_worker(Worker::new(client.clone(), ()), notifier.clone())
            .queues(["notifications"]);
    let notification = crate::Notification::new("Queued", json!({ "id": 2 }))
        .to("recipient@example.com")
        .text("Body");
    let id = notifier
        .notify_later(&client, notification)
        .await
        .expect("queue");
    assert!(worker.run_once().await.expect("run"));
    assert_eq!(transport.len(), 1);
    assert_eq!(
        client.get(&id).await.expect("get").expect("job").status,
        keldstone_jobs::JobStatus::Completed
    );
}
