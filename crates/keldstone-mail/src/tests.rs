use crate::{Address, Attachment, Mailer, MemoryTransport, Message};

fn message() -> Message {
    Message::new()
        .from("sender@example.com")
        .to("recipient@example.com")
        .subject("Hello")
        .text("body")
}

#[tokio::test]
async fn memory_transport_validates_and_captures() {
    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone()).with_default_from("default@example.com");
    let message = Message::new()
        .to(Address::new("recipient@example.com").with_name("Recipient"))
        .subject("Queued")
        .text("hello");
    mailer.send_now(&message).await.expect("send");
    assert_eq!(transport.len(), 1);
    let sent = transport.sent();
    assert_eq!(sent[0].from.as_ref().unwrap().email, "default@example.com");
    assert_eq!(sent[0].to[0].email, "recipient@example.com");
}

#[tokio::test]
async fn invalid_messages_are_rejected_before_delivery() {
    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone()).with_max_attachment_bytes(2);
    assert!(
        mailer
            .send_now(&Message::new().to("bad").text("x"))
            .await
            .is_err()
    );
    let with_attachment =
        message().attach(Attachment::new("large.bin", None::<String>, vec![1, 2, 3]));
    assert!(mailer.send_now(&with_attachment).await.is_err());
    assert!(transport.is_empty());
}

#[tokio::test]
async fn header_injection_is_rejected() {
    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone());
    assert!(
        mailer
            .send_now(&message().subject("bad\r\nBcc: x@example.com"))
            .await
            .is_err()
    );
    assert!(
        mailer
            .send_now(&message().header("X-Test", "bad\nvalue"))
            .await
            .is_err()
    );
    assert!(transport.is_empty());
}

#[cfg(feature = "jobs")]
#[tokio::test]
async fn queued_mail_uses_jobs_and_registered_worker() {
    use keldstone_jobs::{JobClient, Worker};

    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone()).with_default_from("default@example.com");
    let client = JobClient::memory();
    let worker = crate::register_mail_worker(Worker::new(client.clone(), ()), mailer.clone())
        .queues(["mail"])
        .poll_interval(std::time::Duration::from_millis(1));
    let id = mailer.send_later(&client, &message()).await.expect("queue");
    assert!(worker.run_once().await.expect("run"));
    assert_eq!(transport.len(), 1);
    let summary = client.get(&id).await.expect("get").expect("job");
    assert_eq!(summary.status, keldstone_jobs::JobStatus::Completed);
}
