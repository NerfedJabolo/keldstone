# keldstone-notify

Channel-neutral notification fan-out for Keldstone: email, signed JSON webhooks,
and Slack incoming webhooks, with optional queued delivery through
`keldstone-jobs`.

## Cargo features

There are no default features; configure at least one channel.

| Feature | Adds |
| --- | --- |
| `email` | `Notifier::with_mailer` through `keldstone-mail`. |
| `webhook` | `Notifier::with_webhook`, `WebhookSender`, `sign_webhook`, and `verify_webhook_signature`. |
| `slack` | `Notifier::with_slack`; implies `webhook`. |
| `jobs` | `Notifier::notify_later`, `SendNotificationJob`, and `register_notification_worker`. |
| `otel` | W3C trace propagation for `WebhookSender` requests. |

## Quick start

```rust
use serde_json::json;
use keldstone_notify::{Notification, Notifier, WebhookSender};

async fn example() -> Result<(), keldstone_notify::NotifyError> {
    let notifier = Notifier::new()
        .with_mailer(mailer) // `email` feature
        .with_webhook(
            WebhookSender::new("https://hooks.example/notify")
                .with_secret(secret)
                .timestamped(),
        ); // `webhook` feature

    notifier
        .notify(
            &Notification::new("Invoice paid", json!({ "id": 42 }))
                .to("ops@example.com")
                .text("Invoice 42 was paid."),
        )
        .await?;
    Ok(())
}
```

`Notification` carries recipients, subject, optional text/HTML, and a structured
JSON payload. `Notifier::with_slack(webhook_url)` adds a Slack incoming-webhook
channel that posts `{ "text": "<subject>: <text or payload>" }`. The email
channel only sends when at least one recipient is present. A notification with
no attempted channel, or any attempted channel failure, returns a bounded
`NotifyError`.

Fan-out attempts every configured channel and waits for all of them. It does
not stop after the first failure, and the caller cannot distinguish which
channel failed from the returned error. Use channel-specific mail/webhook code
when you need per-channel outcomes.

## Webhook signing

`WebhookSender` posts the notification payload as JSON. With `.with_secret(...)`
it adds `x-keldstone-signature: sha256=<lowercase-hex>` computed over the exact
serialized body; `.timestamped()` signs `{timestamp}.{body}` and adds
`x-keldstone-timestamp`. The receiver should verify the timestamped form with
`keldstone-webhook`, which enforces tolerance and replay protection. The helper
`verify_webhook_signature(secret, body, signature)` accepts `sha256=<hex>` or
bare hex and compares in constant time.

`WebhookSender::with_http_client` lets you share a configured
`keldstone-http-client` (SSRF URL policy, circuit breaker, timeouts, tracing).
No URL allow/deny policy is imposed by default, so do not fan webhooks out to
arbitrary user-supplied URLs without configuring one. Delivery requires a 2xx
response.

## Queued delivery

With `jobs`, `notify_later(&client, notification)` enqueues a
`SendNotificationJob` on the `notifications` queue. Register the handler on a
worker with `register_notification_worker(worker, notifier)`. Queued delivery
is at-least-once; a retry re-attempts every configured channel, so successful
channels can receive duplicates. Prefer `notify` directly for best-effort
low-latency notifications, or design receivers/handlers idempotently.

## Guarantees and limits

- After `notify` returns (or a job attempt finishes) there is no delivery log,
  dead-letter queue, per-customer subscription store, secret rotation, or
  auto-disable. Use [`keldstone-webhooks`](../keldstone-webhooks) for reliable
  per-customer webhooks.
- No SMS, inbound mail, bounce processing, push notifications, or provider
  SDKs are included. Slack support is a simple incoming-webhook POST.
- Email delivery uses `keldstone-mail` and its opt-in transports; the default
  mail capture transport does not send. Notification payloads and secrets must
  not be logged; errors are bounded and generic.
- The webhook sender is synchronous per call (awaiting its HTTP response) and
  uses buffered requests. It is not a queued, durable retry mechanism unless
  `jobs` is enabled.
- `Notifier` holds cloned handles and is cheap to share; no serialization of
  provider credentials is performed by this crate.

## Documentation

- [Mail and notifications](../../docs/integrations.md#mail-and-notifications)
  and [transactional mail and notifications](../../docs/recipes.md#transactional-mail-and-notifications).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-mail`](../keldstone-mail) — email messages and transports.
- [`keldstone-jobs`](../keldstone-jobs) — queued retries for notifications.
- [`keldstone-webhook`](../keldstone-webhook) — inbound signature verification
  with timestamp tolerance and replay protection.
- [`keldstone-webhooks`](../keldstone-webhooks) — reliable customer webhook
  subscriptions and delivery records.
- [`keldstone-http-client`](../keldstone-http-client) — outbound HTTP policy and
  transport.
