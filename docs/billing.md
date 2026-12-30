# Billing and subscription entitlements

This is an application-owned recipe for turning Stripe- or Paddle-style
callbacks into reliable organization entitlements. Keldstone provides the
webhook, job, organization, audit, and SQLx primitives; it does not own a
customer's billing relationship or provider credentials.

Keep the provider's event contract at the edge of the application:

1. Verify the exact provider signature and timestamp over the raw request
   bytes. Provider canonicalization rules differ, so use a provider adapter
   rather than assuming Keldstone's generic `{timestamp}.{body}` format.
2. Persist the provider event id in an application-owned table with a unique
   constraint. A duplicate delivery returns success without enqueueing another
   state change.
3. Enqueue a typed entitlement-sync job in the same transaction as the event
   record. Jobs and webhooks are at-least-once; the sync handler must be
   idempotent.
4. Map provider customers/products to your organization id in
   application-owned data. Never trust a customer id supplied by a browser.
5. Store the effective subscription state (plan, active/trialing/past-due/
   canceled, period end, last processed provider event) and evaluate access
   from that state at request time.
6. Reconcile periodically with the provider. Webhooks can be lost, delayed, or
   delivered out of order.

## Signature and event verification

Use `keldstone-webhook` for timestamp/replay/signature primitives, but write a
small provider adapter because Stripe's `Stripe-Signature` header contains
`t=` and `v1=` components while Paddle uses another header layout. The adapter
must verify the raw body bytes, not a re-serialized JSON value.

```rust
use keldstone_webhook::verify_timestamped_signature;

// Stripe-style header: `t=1700000000,v1=<hex HMAC-SHA256 signature>`
fn stripe_signature_valid(secret: &[u8], header: &str, body: &[u8]) -> bool {
    let mut timestamp = None;
    let mut signatures = Vec::new();
    for part in header.split(',') {
        let Some((name, value)) = part.trim().split_once('=') else {
            return false;
        };
        match name {
            "t" => timestamp = Some(value),
            "v1" => signatures.push(value),
            _ => {}
        }
    }
    let Some(timestamp) = timestamp else {
        return false;
    };
    signatures
        .iter()
        .any(|signature| verify_timestamped_signature(secret, timestamp, body, signature))
}
```

Add your own timestamp tolerance and replay/event-id handling around the
adapter. Paddle and other providers must use their documented canonical
message; do not copy the Stripe body format into a Paddle adapter.

Use a raw handler (or a small raw middleware) that reads the exact body and
header, verifies the signature, parses the event, and returns `400` for a
bad signature, `401`/`403` for a rejected timestamp, and `2xx` only after the
event has been durably accepted. Do not log raw secrets or full customer
payloads.

## Idempotent event ingestion

Define app-owned tables. The exact schema is yours; the important constraints
are the unique event id, the organization mapping, and the entitlement state:

```sql
CREATE TABLE billing_events (
  provider TEXT NOT NULL,
  event_id TEXT NOT NULL,
  event_type TEXT NOT NULL,
  received_at BIGINT NOT NULL,
  PRIMARY KEY (provider, event_id)
);

CREATE TABLE org_entitlements (
  organization_id VARCHAR(255) PRIMARY KEY NOT NULL,
  plan VARCHAR(128) NOT NULL,
  status VARCHAR(32) NOT NULL,
  current_period_end BIGINT,
  last_provider_event_id TEXT NOT NULL,
  updated_at BIGINT NOT NULL
);
```

In the webhook transaction:

```rust
let mut tx = pool.begin().await?;
let inserted = sqlx::query(
    "INSERT INTO billing_events
       (provider, event_id, event_type, received_at)
     VALUES (?, ?, ?, ?)
     ON CONFLICT (provider, event_id) DO NOTHING",
)
.bind("stripe")
.bind(&event.id)
.bind(&event.event_type)
.bind(now_millis)
.execute(&mut *tx)
.await?;

if inserted.rows_affected() == 1 {
    let mut options = keldstone_jobs::JobOptions::default();
    options.unique_key = Some(format!("billing:stripe:{}", event.id));
    options.unique_for = Some(std::time::Duration::from_secs(7 * 24 * 3600));
    keldstone_jobs::enqueue_sqlite_transaction(
        &mut tx,
        "billing.entitlement.sync",
        &BillingSync {
            provider_event_id: event.id.clone(),
            organization_id,
            plan: event.plan,
            status: event.status,
            current_period_end: event.current_period_end,
        },
        options,
    )
    .await?;
}
tx.commit().await?;
```

The `ON CONFLICT DO NOTHING` form is SQLite/PostgreSQL; use the MySQL
equivalent in a MySQL application. The event id must be the provider's stable
event id, not a timestamp or a request id. Use a unique job key as a second
layer so a retried webhook cannot enqueue duplicate work while the first job
is still active.

## Entitlement sync

Register a typed job and treat provider events as hints, not authority:

- Check the provider event timestamp and ignore an event older than the
  `last_provider_event_id` ordering for that subscription/event sequence.
- Upsert the entitlement by organization id with the provider's current
  subscription state. A delayed `past_due` must not overwrite a newer `active`
  event for the same period.
- Grant access from the persisted entitlement in a small policy function
  (for example `can_use_feature(org, "premium")`); handlers should not inspect
  the raw webhook payload.
- Use `keldstone-audit` for safe subscription changes; do not record card
  data, email addresses, or provider secrets.
- Use the existing `keldstone-jobs` worker, retry/backoff, and job admin
  views. Add a periodic reconciliation job that fetches current subscription
  state from the provider and feeds the same idempotent sync path.

## Organization and access wiring

Use `keldstone-orgs` for organization membership and `OrganizationContext` to
resolve the active organization. Add an application-owned entitlement lookup
or guard after organization resolution:

```rust
let active = entitlement_for(&pool, &organization_id).await?;
if !active.allows("premium") {
    return Err(keldstone::ProblemDetails::forbidden(
        "this organization's subscription does not include this feature",
    ));
}
```

Never expose a database-managed entitlement mutation endpoint merely for
convenience; subscription state changes should come from verified provider
callbacks or reconciliation.

## Failure and test matrix

- invalid signature, wrong secret, stale timestamp, replayed event id
- duplicate provider event while the first job is queued/running
- out-of-order `active`/`canceled` events for the same subscription
- provider outage and reconciliation recovery
- a provider event for an organization the caller cannot access

The recipe deliberately does not add a payment-provider SDK or claim to model
every provider's tax, invoicing, dunning, or proration behavior. Add a provider
adapter behind your application boundary when you need one; keep the
entitlement state and authorization logic provider-neutral.
