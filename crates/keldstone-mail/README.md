# keldstone-mail

Mail messages, bounded attachments, delivery transports, optional queued
delivery through `keldstone-jobs`, template rendering, and bounded mail activity
summaries for Keldstone applications.

The default `memory` feature is a capture transport for tests and local
development. Real delivery requires explicitly enabling SMTP or HTTP. There is
no hidden provider SDK behind a universal transport.

## Cargo features

| Feature | Adds |
| --- | --- |
| `memory` (default) | `MemoryTransport`, an in-memory capture transport. |
| `smtp` | `SmtpTransport`/`SmtpConfig` over lettre with rustls. |
| `http` | `HttpTransport`, a generic JSON-over-HTTP POST transport. |
| `jobs` | `Mailer::send_later`, `SendMailJob`, and `register_mail_worker`. |
| `templates` | `render_template` through `keldstone-templates` (MiniJinja). |
| `tracing` | A safe `mail.send` tracing span without message bodies or recipients. |
| `activity` | `MailActivity`/`MailSummary` metadata-only ring buffer. |

## Quick start

```rust
use keldstone_mail::{Mailer, MemoryTransport, Message};

async fn example() -> Result<(), keldstone_mail::MailError> {
    let transport = MemoryTransport::new();
    let mailer = Mailer::new(transport.clone())
        .with_default_from("no-reply@example.com");

    mailer
        .send_now(
            &Message::new()
                .to("user@example.com")
                .subject("Welcome")
                .text("Welcome to the app."),
        )
        .await?;

    assert_eq!(transport.len(), 1);
    Ok(())
}
```

`Mailer::prepare` validates and normalizes a message without sending it;
`send_now` (alias `send`) validates and delivers. A sender is required, unless
the mailer supplies a default `from`; at least one `to`, `cc`, or `bcc`
recipient is required; text or HTML body is required; attachment totals are
bounded (25 MiB by default, configurable with `with_max_attachment_bytes`).
`Address` supports an optional display name. `Attachment::new` constructs an
attachment; filename, content-type, and total size validation happens in
`Mailer::prepare`/`send`.

Validation rejects ASCII control characters (C0 and DEL, including CR/LF and
NUL) in subjects, custom header values, display names, addresses, and
attachment filenames. Addresses also reject address-list delimiters (`<`, `>`,
`,`, `;`, `:`, quotes, parentheses, brackets, and backslashes) and quoted local
parts. Attachment filenames reject `/`, `\`, and `"`; content types must parse
as MIME media types and are never silently downgraded. International display
names and filenames are supported and encoded by the transport.

Custom `Message::header` values are delivered by every transport, including
SMTP. They are emitted in insertion order after the headers derived from the
typed message fields. Header names are case-insensitive and limited to 76 ASCII
alphanumeric/hyphen characters. Names that overlap the typed fields or
MIME/envelope headers (`From`, `Sender`, `To`, `Cc`, `Bcc`, `Reply-To`,
`Subject`, `MIME-Version`, `Content-Type`, `Content-Transfer-Encoding`,
`Content-Disposition`, `Return-Path`) are rejected, so custom headers cannot
shadow or duplicate them. Repeating a custom header name is allowed and
normalized by `Mailer::prepare`: the last value wins and keeps the first
occurrence's position. `Date` and `Message-ID` may be supplied as custom
headers; a custom `Date` overrides the generated fallback.

## Transports

- `MemoryTransport` captures validated messages in memory. It has a 10,000
  message cap and is not a delivery mechanism.
- `SmtpTransport::new(SmtpConfig::new(host))` uses lettre with rustls.
  `SmtpTls` selects STARTTLS (default), implicit TLS, or cleartext. Credentials
  and passwords are redacted from `SmtpConfig` debug output.
- `HttpTransport::new(url)` POSTs the serialized message as JSON and supports
  static `header`/`bearer` options. Only `http`/`https` URLs with a host are
  accepted; `HttpTransport::try_new` validates the URL at configuration time.
  The default client does not follow redirects and applies a 30-second request
  timeout with a 10-second connect timeout. `timeout` overrides the per-request
  limit and `client` installs a preconfigured `reqwest::Client`, which then owns
  redirects and its own timeout unless an explicit `timeout` is set. It is a
  provider-adapter boundary, not a Mailgun/SES SDK; deploy a service in front
  of it or implement `MailTransport` for a provider.
- `keldstone-auth-session` can use this `Mailer` for account emails. Keep
  SMTP/HTTP credentials in secret configuration and never log message bodies,
  recipients, or provider credentials.

## Queued delivery and templates

With `jobs`, `Mailer::send_later(&client, &message)` validates and enqueues a
`SendMailJob` on the `mail` queue. Install its handler on a worker:

```rust
use keldstone_jobs::Worker;
use keldstone_mail::register_mail_worker;

let worker = register_mail_worker(Worker::new(jobs.clone(), ()), mailer.clone());
```

Queued delivery is at-least-once, so a duplicate job can send a duplicate
message; keep handlers idempotent at the application level and prefer
idempotency keys at the provider boundary when it matters. `send_later` does
not block the request on SMTP; `send_now` does.

With `templates`, render HTML/text first using the official MiniJinja
integration:

```rust
let html = keldstone_mail::render_template(
    &templates,
    "welcome.html",
    serde_json::json!({ "name": "Ada" }),
)?;
```

Template loading, caching, asset hashing, and auto-reloading remain the
template/application layer's responsibility.

With `activity`, `MailActivity::new(capacity)` records bounded, metadata-only
summaries: subject, recipient/attachment counts, HTML flag, delivery result,
and timestamp. Addresses, bodies, attachments, and headers are deliberately
excluded. Attach it with `Mailer::with_activity`.

## Guarantees and limits

- The crate validates and prepares messages, but it does not verify email
  addresses or guarantee deliverability. No inbound mail, bounce handling,
  unsubscribe management, or provider-specific event API is included.
- The default feature set compiles in only the capture transport; a default
  build cannot accidentally deliver, but it also cannot leave the machine.
  Choose `SmtpTransport`/`HttpTransport` explicitly for real delivery.
- Errors are bounded at 2,048 bytes. The SMTP transport includes provider error
  text, so treat mail errors as server-side diagnostics rather than returning
  them to clients. The `tracing` feature intentionally omits message fields.
- Queued mail is at-least-once. `SendMailJob` retries through jobs; duplicate
  deliveries after retries are expected.
- Attachments and the full message are buffered in memory. Use the configured
  limits and your request/body limits to bound memory. `activity` is an
  operational summary, not an audit log or delivery history.

## Documentation

- [Mail and notifications](../../docs/integrations.md#mail-and-notifications)
  and [transactional mail and notifications](../../docs/recipes.md#transactional-mail-and-notifications).
- [Cookbook](../../docs/cookbook.md#background-jobs-and-mail) and
  [batteries capability map](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-notify`](../keldstone-notify) — channel fan-out that can use this
  mailer for email.
- [`keldstone-jobs`](../keldstone-jobs) — queued retry delivery.
- [`keldstone-templates`](../keldstone-templates) — MiniJinja/Askama templates.
- [`keldstone-auth-session`](../keldstone-auth-session) — auth email delivery.
- [`keldstone-testkit`](../keldstone-testkit) — capture mail fixtures.
