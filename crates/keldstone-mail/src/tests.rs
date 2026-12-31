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

#[tokio::test]
async fn custom_headers_survive_memory_capture_and_duplicates_collapse() {
    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone());
    mailer
        .send_now(
            &message()
                .header("X-Custom", "first")
                .header("x-custom", "second")
                .header("List-Unsubscribe", "<mailto:unsubscribe@example.com>"),
        )
        .await
        .expect("send");
    let sent = transport.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].headers,
        vec![
            ("x-custom".to_owned(), "second".to_owned()),
            (
                "List-Unsubscribe".to_owned(),
                "<mailto:unsubscribe@example.com>".to_owned()
            ),
        ]
    );
}

#[test]
fn custom_headers_reject_managed_names_and_control_characters() {
    let mailer = Mailer::new(MemoryTransport::new());
    for name in [
        "From",
        "sender",
        "To",
        "Cc",
        "Bcc",
        "Reply-To",
        "Subject",
        "MIME-Version",
        "Content-Type",
        "Content-Transfer-Encoding",
        "Content-Disposition",
        "Return-Path",
    ] {
        assert!(
            mailer.prepare(&message().header(name, "value")).is_err(),
            "custom header {name} must be rejected"
        );
    }
    assert!(
        mailer
            .prepare(&message().header("X".repeat(77), "value"))
            .is_err()
    );
    for value in [
        "bad\0value",
        "bad\x7fvalue",
        "bad\r\nvalue",
        "bad\nvalue",
        "bad\tvalue",
    ] {
        assert!(
            mailer.prepare(&message().header("X-Test", value)).is_err(),
            "custom header value {value:?} must be rejected"
        );
    }
    assert!(
        mailer
            .prepare(
                &message()
                    .header("X-Test", "safe value")
                    .header("List-Unsubscribe", "<mailto:unsubscribe@example.com>")
                    .header("X-Unicode", "Grüße")
                    .header("Date", "Tue, 01 Jan 2030 00:00:00 +0000")
                    .header("Message-ID", "<custom@example.com>")
            )
            .is_ok()
    );
}

#[test]
fn address_control_characters_and_list_delimiters_are_rejected() {
    let mailer = Mailer::new(MemoryTransport::new());
    for name in [
        "Alice\0Evil",
        "Alice\x7fEvil",
        "Alice\r\nBcc: x@example.com",
        "Alice\nEvil",
        "Alice\tEvil",
        "Alice\x1bEvil",
    ] {
        let invalid = message().from(Address::new("alice@example.com").with_name(name));
        assert!(
            mailer.prepare(&invalid).is_err(),
            "display name {name:?} must be rejected"
        );
    }
    for name in [
        "Alice",
        "Иван Петров",
        "Doe, \"John\"",
        "Jöhn Döe",
        "Alice & Bob",
        "山田 太郎",
    ] {
        let valid = message().from(Address::new("alice@example.com").with_name(name));
        assert!(
            mailer.prepare(&valid).is_ok(),
            "display name {name:?} must be accepted"
        );
    }
    for email in [
        "alice\0@example.com",
        "alice\x7f@example.com",
        "alice\r\n@example.com",
        "alice@example.com\r\nBcc: x@example.com",
        "alice @example.com",
        "alice@",
        "@example.com",
        "alice@@example.com",
        "alice,evil@example.com",
        "<alice@example.com>",
    ] {
        let invalid = message().from(Address::new(email));
        assert!(
            mailer.prepare(&invalid).is_err(),
            "address {email:?} must be rejected"
        );
    }
    for email in ["alice@example.com", "alice+tag@example.com"] {
        let valid = message().from(Address::new(email));
        assert!(
            mailer.prepare(&valid).is_ok(),
            "address {email:?} must be accepted"
        );
    }
}

#[test]
fn attachment_filenames_and_content_types_are_validated() {
    let mailer = Mailer::new(MemoryTransport::new());
    for filename in [
        "",
        "a/b.txt",
        "a\\b.txt",
        "evil\"; filename=\"pwn.exe",
        "bad\0.bin",
        "bad\x7f.bin",
        "bad\n.bin",
        "bad\r.bin",
    ] {
        let invalid = message().attach(Attachment::new(filename, None::<String>, b"x".to_vec()));
        assert!(
            mailer.prepare(&invalid).is_err(),
            "filename {filename:?} must be rejected"
        );
    }
    for filename in [
        "report.pdf",
        "résumé final.pdf",
        "quarterly report (final).pdf",
        "a;b.txt",
    ] {
        let valid = message().attach(Attachment::new(filename, None::<String>, b"x".to_vec()));
        assert!(
            mailer.prepare(&valid).is_ok(),
            "filename {filename:?} must be accepted"
        );
    }
    for content_type in [
        "",
        "not a content type",
        "text/plain\r\nX-Injected: yes",
        "text/plain\0",
        "text/plain;",
        "text/plain; charset",
        "text/plain; charset=\"unterminated",
        "text/plain; charset=ü",
    ] {
        let invalid = message().attach(Attachment::new(
            "file.txt",
            Some(content_type),
            b"x".to_vec(),
        ));
        assert!(
            mailer.prepare(&invalid).is_err(),
            "content type {content_type:?} must be rejected"
        );
    }
    for content_type in [
        "text/plain",
        "text/plain; charset=utf-8",
        "application/pdf",
        "application/vnd.api+json",
        "text/plain; charset=\"utf-8\"",
        "image/svg+xml; name=\"a;b.svg\"",
    ] {
        let valid = message().attach(Attachment::new(
            "file.txt",
            Some(content_type),
            b"x".to_vec(),
        ));
        assert!(
            mailer.prepare(&valid).is_ok(),
            "content type {content_type:?} must be accepted"
        );
    }
}

#[cfg(feature = "smtp")]
#[test]
fn smtp_renders_custom_headers_and_keeps_managed_headers_intact() {
    let mailer = Mailer::new(MemoryTransport::new());
    let prepared = mailer
        .prepare(
            &message()
                .header("X-Custom", "kept")
                .header("List-Unsubscribe", "<mailto:unsubscribe@example.com>")
                .header("X-Unicode", "Grüße")
                .header("Date", "Tue, 01 Jan 2030 00:00:00 +0000")
                .header("Message-ID", "<custom@example.com>"),
        )
        .expect("prepare");
    let rendered = String::from_utf8(
        crate::smtp::to_lettre_message(&prepared)
            .expect("convert")
            .formatted(),
    )
    .expect("smtp message is valid UTF-8");
    assert!(rendered.contains("X-Custom: kept\r\n"), "{rendered}");
    assert!(
        rendered.contains("List-Unsubscribe: <mailto:unsubscribe@example.com>\r\n"),
        "{rendered}"
    );
    assert!(rendered.contains("X-Unicode: "), "{rendered}");
    assert!(
        rendered.contains("Date: Tue, 01 Jan 2030 00:00:00 +0000\r\n"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Message-ID: <custom@example.com>\r\n"),
        "{rendered}"
    );
    assert!(rendered.contains("Subject: Hello\r\n"), "{rendered}");
    assert!(
        rendered.contains("From: sender@example.com\r\n"),
        "{rendered}"
    );
}

#[cfg(feature = "smtp")]
#[test]
fn smtp_rejects_managed_headers_without_a_prepared_mailer_message() {
    let direct = message().header("Subject", "override");
    assert!(crate::smtp::to_lettre_message(&direct).is_err());
}

#[cfg(feature = "smtp")]
#[test]
fn smtp_does_not_silently_downgrade_invalid_content_types() {
    let message = message().attach(Attachment::new(
        "file.txt",
        Some("not a content type"),
        b"x".to_vec(),
    ));
    assert!(
        Mailer::new(MemoryTransport::new())
            .prepare(&message)
            .is_err()
    );
    assert!(crate::smtp::to_lettre_message(&message).is_err());
}

#[cfg(feature = "smtp")]
#[test]
fn smtp_keeps_attachments_with_single_text_or_html_body() {
    let text_only = message().attach(Attachment::new(
        "report.txt",
        Some("text/plain"),
        b"data".to_vec(),
    ));
    let html_only = Message::new()
        .from("sender@example.com")
        .to("recipient@example.com")
        .subject("Hello")
        .html("<p>body</p>")
        .attach(Attachment::new(
            "report.txt",
            Some("text/plain"),
            b"data".to_vec(),
        ));
    for message in [text_only, html_only] {
        let rendered = String::from_utf8(
            crate::smtp::to_lettre_message(&message)
                .expect("convert")
                .formatted(),
        )
        .expect("smtp message is valid UTF-8");
        assert!(rendered.contains("multipart/mixed"), "{rendered}");
        assert!(
            rendered.contains("Content-Disposition: attachment; filename=\"report.txt\""),
            "{rendered}"
        );
        assert!(rendered.contains("ZGF0YQ=="), "{rendered}");
    }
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
