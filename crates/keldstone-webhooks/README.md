# keldstone-webhooks

Reliable outbound customer webhook subscriptions, signed deliveries, durable
retries, dead-lettering, auto-disable support, terminal-delivery retention,
safe dead-letter redelivery, and an owner-scoped admin service for Keldstone.

The crate is an opt-in companion; it does not change the core `keldstone` graph.
It composes existing pieces:

- `keldstone-jobs` is the durable queue and retry/backoff engine. A delivery job
  carries only the delivery id.
- `keldstone-http-client` (with the `ssrf` feature) performs the bounded
  outbound HTTP request and enforces the URL policy.
- `keldstone-webhook` provides `timestamped_signature` / the matching
  verification rules.

Persistence is behind the async `WebhookStore` trait. The default build ships a
bounded in-memory store. The optional `sqlx` feature adds a fixed-schema
`SqlxWebhookStore<DB>` for SQLite, PostgreSQL, and MySQL (see
[SQLx persistence](#sqlx-persistence)). Signing secrets are stored raw by
default for Keldstone 1.0 compatibility; both stores can optionally encrypt them
at rest with a caller-provided AES-256-GCM key and versioned key ring (see
[Encryption at rest](#encryption-at-rest)).

## Quick start

```toml
[dependencies]
keldstone-jobs = { version = "1.4.0", path = "../keldstone-jobs" }
keldstone-webhooks = { version = "1.4.0", path = "../keldstone-webhooks" }
serde_json = "1"
```

```rust
use keldstone_jobs::JobClient;
use keldstone_webhooks::{
    DeliveryFilter, NewWebhookEndpoint, WebhookConfig, WebhookDispatcher, WebhookEvent,
};
use serde_json::json;

async fn setup(jobs: JobClient) -> Result<(), keldstone_webhooks::WebhookError> {
    // Use the application's JobClient/backend (memory, SQLite, Postgres, ...).
    let dispatcher = WebhookDispatcher::new(
        keldstone_webhooks::MemoryWebhookStore::new(),
        jobs,
        WebhookConfig::default(),
    )?;

    let created = dispatcher
        .create_endpoint(NewWebhookEndpoint::new(
            "owner_1",
            "https://customer.example/hooks",
            ["invoice.paid", "invoice.failed"],
        ))
        .await?;

    // The raw secret is returned exactly once. Give it to the customer (or
    // their secret store); later query APIs only expose its key id.
    let raw_secret = created.secret.secret.clone();

    // Registers the handler and sets the worker queue to "webhooks".
    // Use app state of your choice; the handler captures a dispatcher clone.
    let worker = dispatcher.worker(());
    // In an application: `tokio::spawn(worker.run())`, with a shutdown signal
    // via `Worker::run_until`.

    let event = WebhookEvent::new(
        "owner_1",
        "invoice.paid",
        json!({"invoice_id": "in_1", "amount": 4200}),
    );
    let delivery_ids = dispatcher.dispatch(event).await?;
    // dispatch() only writes records and enqueues jobs; it never blocks on
    // the customer's network.

    let _ = (raw_secret, delivery_ids);
    let _recent = dispatcher
        .deliveries(DeliveryFilter::default().limit(50))
        .await?;
    Ok(())
}
```

`WebhookDispatcher::memory(jobs)` is a shortcut for the default in-memory
store and config. To allow a loopback or internal receiver in tests or a
trusted deployment, explicitly relax the policy:

```rust
use std::time::Duration;
use keldstone_http_client::UrlPolicy;
use keldstone_webhooks::WebhookConfig;

let config = WebhookConfig::default()
    .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
    .retry_backoff(Duration::from_millis(50));
```

Loopback HTTP URLs are accepted by the default scheme rule, but delivery still
goes through the URL policy, so allowing a loopback host is an explicit SSRF
decision. Public and other non-loopback endpoint URLs must be HTTPS. Use
`WebhookDispatcher::allow_insecure_http(true)` only when the application owns and
trusts every plaintext destination it allows customers to name.

## Feature flags

| Feature | Effect |
| --- | --- |
| default | No SQLx dependency; the bounded in-memory store is available |
| `sqlx` | Enables the optional SQLx 0.9 dependency, `SqlxWebhookStore`, schema DDL, and `setup` |
| `sqlite` | Enables `sqlx/sqlite` and `setup_sqlite` |
| `postgres` | Enables `sqlx/postgres` and `setup_postgres` |
| `mysql` | Enables `sqlx/mysql` and `setup_mysql` |
| `audit` | Enables optional safe `keldstone-audit` events for admin redelivery/retention |

`sqlite`, `postgres`, and `mysql` imply `sqlx`. Those driver flags only add
persistent store implementations; delivery, rotation, dispatch, retention,
redelivery, and admin behavior are shared with the in-memory store. The
`audit` feature is independent and only adds optional safe audit events.

Signing-secret encryption is not a separate cargo feature. It is enabled per
store with `with_secret_cipher` or `with_secret_key_ring`; stores without a
cipher continue to use the raw Keldstone 1.0 behavior. The AES-GCM/base64
dependencies are part of this companion crate in every build, but no secret is
encrypted unless a store is configured.

## API overview

### Models

- `WebhookEndpoint`: id, owner id, URL, subscribed topics, active flag,
  current/previous signing-key ids, consecutive failure count, disabled
  timestamp/reason, and timestamps. `"*"` subscribes to every topic.
- `WebhookSecret`: key id, raw HMAC material (needed for signing), creation
  time, retirement time, and revocation time. `Debug` redacts the raw secret.
  A store configured with encryption persists an authenticated envelope but
  returns the plaintext material in this field.
- `WebhookDelivery`: id, endpoint id, event id, topic, bounded payload,
  status (`queued`, `failed`, `succeeded`, `dead_lettered`), attempt count,
  last HTTP status, bounded safe error, jobs job id, and timestamps. Its
  `Debug` output redacts the payload.
- `WebhookEvent`: event id, owner id, topic, payload. `WebhookEvent::new`
  generates an `evt_...` id; `.with_id(...)` overrides it. `Debug` redacts the
  payload.

Ids are `EndpointId`, `SecretKeyId`, and `DeliveryId` newtypes with generated
prefixed values and `From<String>` / `From<&str>` for adapters and tests.

### `WebhookDispatcher`

Endpoint management:

- `create_endpoint(NewWebhookEndpoint) -> CreatedWebhookEndpoint` (returns the
  initial raw secret once)
- `endpoint(id)`, `endpoints(EndpointFilter)`
- `update_endpoint(id, WebhookEndpointUpdate)` (URL, topics, active)
- `set_endpoint_active(id, bool)`
- `delete_endpoint(id)` (keeps delivery history; queued deliveries dead-letter
  when their worker sees the endpoint is gone)

Secrets:

- `rotate_secret(id)` / `rotate_secret_with_grace(id, grace)` (returns the new
  raw secret once; old current secret becomes the previous key during grace)
- `revoke_secret(id, key_id)` (previous keys only; revoking the current key is
  rejected so there is always a signing secret until rotation)

Encryption management:

- `secret_encryption_metadata() -> Option<EncryptionKeyRingMetadata>` returns
  safe key identifiers/states when the store has encryption configured.
- `rewrap_secret(key_id)` / `rewrap_secrets()` re-encrypt persisted signing
  material with the store's active encryption key and return safe outcomes
  (see [Encryption at rest](#encryption-at-rest)).

Events and queries:

- `dispatch(WebhookEvent) -> Vec<DeliveryId>`
- `delivery(id)`, `deliveries(DeliveryFilter)`
- `job_client()`, `config()`

Recovery:

- `reconcile_pending_deliveries(limit) -> DeliveryReconciliationReport`
  re-enqueues non-terminal deliveries that have no recorded job id, oldest
  first, bounded by `limit` (clamped to `1..=1_000`); the report counts
  examined, requeued, failed, skipped, and whether the scan hit its limit.
- `reconcile_pending_deliveries_with_defaults()` applies the default limit of
  100.

Redelivery and retention:

- `redeliver_delivery(id) -> WebhookDelivery` creates one new queued delivery
  and one job for a dead-lettered delivery; the original record is unchanged.
- `purge_deliveries(DeliveryRetentionPolicy) -> DeliveryRetentionReport`
  explicitly removes terminal deliveries.
- `purge_deliveries_with_defaults()` applies the recommended policy using the
  dispatcher clock.

Worker registration:

- `register_worker(worker)` registers the handler and sets the worker queue
  to the dispatcher's configured queue (`"webhooks"` by default).
- `worker(state)` creates a `Worker` with `dispatcher.job_client()` and the
  handler already registered.

The handler is the public `WebhookDeliveryJob` (`NAME =
"keldstone_webhook_delivery"`). If you wire it manually, use the same queue as
`WebhookConfig::queue`; `register_worker` does this for you.

### Store

`WebhookStore` is an async, dyn-compatible trait using boxed futures. It has
endpoint CRUD, secret insert/get/update/delete, delivery insert/get/list/update,
atomic `record_endpoint_failure` / `record_endpoint_success` operations, and
atomic `rotate_endpoint_secret` / `revoke_endpoint_secret` operations. Atomic
failure recording makes auto-disable safe across concurrent workers; atomic
rotation ensures the new secret, key ring, and old-key retirement commit
together.

The additive `purge_deliveries(DeliveryRetentionPolicy)` method implements
explicit retention. Its default implementation keeps custom 1.0 store
implementations source-compatible and returns a safe unsupported error; the
in-memory and SQLx stores implement it. Retention never removes a `queued` or
`failed` (retrying) delivery.

The additive `secret_encryption_metadata`, `rewrap_secret`, and
`rewrap_secrets` methods expose optional signing-secret encryption with safe
defaults for custom 1.0 stores. The in-memory and SQLx stores implement them.
See [Encryption at rest](#encryption-at-rest).

The additive `insert_endpoint_with_secret`, `delete_endpoint_with_secrets`,
`record_delivery_job`, and `list_deliveries_without_job_id` methods have safe
default implementations for custom 1.0 stores. `insert_endpoint_with_secret` and
`delete_endpoint_with_secrets` make endpoint creation and deletion commit the
endpoint and its secret rows together in the in-memory and SQLx stores; the
default fallback performs the operations separately and best-effort cleans up
the secret on a failed endpoint insert. `record_delivery_job` is a
compare-and-set that stores a job id only on an unlinked, non-terminal delivery
and never changes its status, attempts, or error fields; the built-in stores
implement it atomically. `list_deliveries_without_job_id` is the bounded,
oldest-first scan used by reconciliation; the built-in stores override the
generic fallback with a direct scan of non-terminal, job-less deliveries.

`MemoryWebhookStore` is bounded:

- 1,000 endpoints by default; inserts fail when full.
- 10,000 secrets by default; inserts fail when full unless an unreferenced
  revoked secret can be evicted.
- 10,000 deliveries by default; the oldest terminal delivery is evicted when
  full. Queued and retrying deliveries are never dropped.

Use `MemoryWebhookStore::with_capacities` to adjust these limits (each clamped
to `1..=1_000_000`). List limits are capped at 10,000 items. Endpoints are
returned oldest first; deliveries newest first.

Use `MemoryWebhookStore::with_secret_cipher` or
`MemoryWebhookStore::with_secret_key_ring` to encrypt stored signing material
in the in-memory map. The store still returns plaintext through `get_secret`;
this is primarily a consistency and testing path, not persistence protection.

Capacity eviction is a bounded-memory safeguard on insertion, not retention. It
is unrelated to the explicit retention rules below; retention reports never
include capacity evictions.

## SQLx persistence

Enable the optional store with a SQLx driver:

```toml
[dependencies]
keldstone-webhooks = { version = "1.4.0", path = "../keldstone-webhooks", features = ["sqlx", "postgres"] }
sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "postgres"] }
```

Create the fixed schema and pass the application-owned pool to the same
dispatcher:

```rust
use keldstone_webhooks::{SqlxWebhookStore, WebhookConfig, WebhookDispatcher, setup_postgres};

async fn dispatcher(
    pool: sqlx::PgPool,
    jobs: keldstone_jobs::JobClient,
) -> Result<WebhookDispatcher, keldstone_webhooks::WebhookError> {
    setup_postgres(&pool).await?;
    WebhookDispatcher::new(SqlxWebhookStore::new(pool), jobs, WebhookConfig::default())
}
```

For SQLite use `setup_sqlite` and `SqlxWebhookStore<sqlx::Sqlite>`; for MySQL
use `setup_mysql` and `SqlxWebhookStore<sqlx::MySql>`. The generic
`setup(&pool)` helper works with any supported pool, and the store's
`new`/`from_pool`/`pool` methods mirror the other Keldstone SQLx stores. SQL
placeholders are translated for PostgreSQL automatically.

The schema is fixed and portable across the three drivers:

- `keldstone_webhook_endpoints`: scalar `id`, `owner_id`, `url`, `active`,
  `consecutive_failures`, `disabled_at`, `disabled_reason`, `created_at`, and
  `updated_at` columns; JSON text `subscribed_topics` and `secret_keys` (the
  current-first signing-key ring).
- `keldstone_webhook_secrets`: scalar `key_id`, `secret_material`, `created_at`,
  `retired_at`, and `revoked_at` columns.
- `keldstone_webhook_deliveries`: scalar ids, `event_id`, `topic`, `status`,
  `attempts`, `last_status_code`, `last_error`, `job_id`, and timestamp columns;
  JSON text `payload`.

`setup`, `setup_sqlite`, `setup_postgres`, and `setup_mysql` create the tables
and indexes for owner/active endpoint lookup and endpoint/status/created
delivery lookup. SQLite and PostgreSQL use `CREATE INDEX IF NOT EXISTS`; MySQL
uses inline index definitions. Timestamps are stored as `BIGINT` nanoseconds
since the Unix epoch and round-trip exactly within that range (approximately
1677 to 2262). The MySQL delivery payload column is `LONGTEXT`.

Retention uses one additional additive index,
`keldstone_webhook_deliveries_retention (status, endpoint_id, created_at, id)`.
The setup helpers create it automatically. Existing 1.0 tables need no table
alteration: `setup_retention_indexes(&pool)` or the driver-specific
`setup_retention_indexes_sqlite` / `setup_retention_indexes_postgres` /
`setup_retention_indexes_mysql` add it in place. SQLite/PostgreSQL use
`CREATE INDEX IF NOT EXISTS`; MySQL duplicate-index error 1061 is treated as
success. No table is dropped or rewritten. Per-endpoint count retention uses
`ROW_NUMBER()`, so MySQL 8+ (or MariaDB 10.2+) is required; age and global
status scans use the existing indexes as well.

Atomic operations:

- Insert unique-constraint violations become `WebhookError::Conflict`; updates
  that affect no row return `WebhookError::NotFound`. Missing deletes are
  ignored.
- `record_endpoint_failure` increments the failure count with a SQL expression
  in a transaction and conditionally disables an enabled endpoint when the
  threshold is reached. Concurrent workers cannot lose increments or disable
  twice.
- `rotate_endpoint_secret` checks `expected_current`, inserts the new secret,
  compare-and-swaps the endpoint's key ring, retires or revokes the previous
  key, and revokes older ring keys in one transaction. A stale
  `expected_current` is a `Conflict`; the secret insert and ring update roll
  back together. Concurrent ring changes are attempted up to eight times in
  total and then report `Conflict`.
- `revoke_endpoint_secret` rejects the current key with `Invalid`, requires the
  key to be in the ring, and atomically removes it while marking the secret
  revoked. Concurrent ring changes are retried like rotation.
- `record_endpoint_success` only resets the counter and never re-enables an
  endpoint.
- SQLite write transactions start with `BEGIN IMMEDIATE` to avoid read-to-write
  upgrade deadlocks. PostgreSQL and MySQL use a transaction plus optimistic
  compare-and-set checks.
- `purge_deliveries` selects terminal rows in a transaction, deletes them in
  bounded batches with a terminal-status predicate, and computes the report in
  the same transaction. The policy's removal limit bounds one call. It never
  selects or deletes `queued`/`failed` rows.

Store errors are fixed safe messages; no raw secrets or delivery payloads are
included in errors. By default raw secret material is persisted in
`secret_material` because signing requires it; a store configured with
`SecretCipher`/`WebhookSecretKeyRing` persists an encrypted envelope there and
decrypts on read. `WebhookSecret`'s `Debug` implementation continues to redact
it. The store itself emits no logs.

Operational notes:

- Protect the `secret_material` column with database access controls. Configure
  `SqlxWebhookStore::with_secret_cipher` or `with_secret_key_ring` to encrypt
  signing secrets at rest; see [Encryption at rest](#encryption-at-rest). The
  schema is unchanged and existing plaintext rows need the legacy migration
  steps described there.
- `list_endpoints` applies owner and active filters in SQL, but topic filtering
  is evaluated in process because topics are JSON text. A topic-filtered list
  may therefore read more owner/active rows than the requested limit before
  truncating. List results are capped at 10,000 rows; there is no cursor API.
- Delivery records are not purged automatically. Use the explicit retention
  helpers; payload-bearing rows follow the application's data policy.
- Delivery insertion plus job enqueue is not one outbox transaction. The
  dispatcher reuses the delivery id as the jobs unique key and records the
  job id after enqueue; a crash or update failure in that window is recovered
  by the explicit `reconcile_pending_deliveries` sweep. Endpoint
  creation/initial-secret insertion and endpoint deletion/secret cleanup are
  atomic in the SQLx store and commit together under one lock in the
  in-memory store; custom stores that do not override those methods retain
  the documented best-effort fallback.

## Encryption at rest

Signing-secret encryption is optional and caller-configured. Without a cipher,
`MemoryWebhookStore` and `SqlxWebhookStore` keep the Keldstone 1.0 behavior:
`secret_material` contains raw HMAC material. No existing dispatcher, rotation,
worker, retention, redelivery, or admin code path changes when encryption is
enabled. The public `WebhookSecret.secret` remains plaintext in memory and in
API results; only persisted store material is encrypted.

### Opt in

Use a single key:

```rust
use keldstone_webhooks::SecretCipher;

fn load_key() -> [u8; 32] {
    // Load from your secret manager. Never commit or log this value.
    [7; 32]
}

let cipher = SecretCipher::new(load_key());
let store = keldstone_webhooks::MemoryWebhookStore::new().with_secret_cipher(cipher);
// For SQLx: SqlxWebhookStore::new(pool).with_secret_cipher(cipher)
```

Or use a versioned key ring and explicit key ids:

```rust
use keldstone_webhooks::{EncryptionKeyId, WebhookSecretKeyRing};

let v1 = EncryptionKeyId::new("v1").expect("valid key id");
let ring = WebhookSecretKeyRing::new(v1, load_key());
let store = keldstone_webhooks::SqlxWebhookStore::new(pool).with_secret_key_ring(ring);
```

`SecretCipher::new` tags new ciphertext with the default key id `default`
(`DEFAULT_ENCRYPTION_KEY_ID`). `SecretCipher::new_with_key_id(key_id, key)` uses
an explicit id. Use `SecretCipher::generate_key()` to generate a fresh 32-byte
key, then store it in your application's secret manager. Keys are never
persisted in the webhook database by this crate. `WebhookSecretKeyRing` uses
`EncryptionKeyId` identifiers of 1-64 ASCII letters, digits, `-`, `_`, or `.`;
ids are metadata, not key material.

The same builders exist on `MemoryWebhookStore` and `SqlxWebhookStore`:
`with_secret_cipher` and `with_secret_key_ring`. Stores are cheap to clone and
clones share key-ring configuration, so an application can retain a clone for
runtime key management while the dispatcher holds the store:

```rust
let store = keldstone_webhooks::SqlxWebhookStore::new(pool)
    .with_secret_key_ring(ring);
let dispatcher = keldstone_webhooks::WebhookDispatcher::new(
    store.clone(),
    keldstone_jobs::JobClient::memory(),
    keldstone_webhooks::WebhookConfig::default(),
)?;

// Later: rotate the encryption key without rebuilding the dispatcher.
store.add_secret_encryption_key(new_key_id.clone(), new_key).expect("add key");
store.activate_secret_encryption_key(&new_key_id).expect("activate key");
let report = dispatcher.rewrap_secrets().await?;
assert_eq!(report.failed, 0);
store.retire_secret_encryption_key(&old_key_id).expect("retire key");
```

Key-ring and store control methods:

| API | Behavior |
| --- | --- |
| `WebhookSecretKeyRing::new(id, key)` | One active key. |
| `add_key(id, key)` | Add a decrypt-only key. Duplicate and retired ids are rejected. |
| `activate_key(id)` | Make an existing key active for new writes; the previous active key stays decrypt-only. |
| `retire_key(id)` | Drop key material and leave a tombstone. The active key cannot be retired. |
| `rotate_secret_encryption_key(id, key)` | Store convenience: add and activate in one call. |
| `configure_secret_key_ring(ring)` | Replace the shared ring on a live store (does not rewrite rows). |
| `set_secret_legacy_plaintext(bool)` | Enable or disable reading old raw rows during migration. |
| `secret_encryption_metadata()` | Safe metadata: active id, key states, and the legacy flag; no key material. |
| `rewrap_secret(key_id)` / `rewrap_secrets()` | Re-encrypt one/all signing secrets with the active key. |

The ring and single-key cipher also expose `encrypt`, `decrypt`, `rewrap`,
`needs_rewrap`, and `stored_key_id` for migration tooling and tests. Store
methods `secret_encryption_metadata`, `rewrap_secret`, and `rewrap_secrets`
(and the same methods on `WebhookDispatcher`) are additive trait methods with
safe defaults for custom stores. Existing `WebhookStore` implementations remain
source-compatible; their defaults report that signing-secret encryption is not
supported (and `secret_encryption_metadata` returns `None`). For SQLx stores,
the rewrap methods are `WebhookStore` trait methods, so import `WebhookStore`
to call them. `MemoryWebhookStore` also provides inherent versions.
Low-level `encrypt`/`rewrap` return an opaque `EncryptedWebhookSecret` with
redacted `Debug` output and no `Display`; use `as_str()`/`into_string()` only
when persisting the envelope.

### Envelope and DDL

Encryption uses AES-256-GCM with a fresh random 96-bit nonce for every write.
The stored text envelope is:

```text
keldstone-whsec:v1:<encryption-key-id>:<base64url-nonce>:<base64url-ciphertext>
```

The ciphertext includes the 128-bit GCM authentication tag. Associated data
binds the envelope version domain, the encryption key id, and the
signing-secret key id (`SecretKeyId`). Moving ciphertext to another signing-key
row therefore fails authentication. The signing key id is the endpoint/key
identity available to the store: each key belongs to one endpoint's secret
ring and is globally unique. The endpoint id itself is not available to
`get_secret`, so it is not part of the AAD.

No DDL change, migration column, table, or index is required. Both stores
persist envelopes in the existing `keldstone_webhook_secrets.secret_material`
`TEXT` column (see [SQLx persistence](#sqlx-persistence)); all `setup*`
helpers are unchanged. Existing 1.0 tables work as-is. Envelopes are
ASCII-only and never contain NUL bytes.

### Legacy plaintext rows and migration

An unversioned row that does not start with `keldstone-whsec:` is treated as
Keldstone 1.0 plaintext. With a cipher configured:

- **Legacy mode disabled (default):** reading a plaintext row fails safely with
  a store error stating that the signing secret is not encrypted. New writes
  are still encrypted.
- **Legacy mode enabled:** reads return the plaintext material, but every new
  insert, update, and signing-secret rotation still writes an encrypted
  envelope.
- `rewrap_secrets()` or `rewrap_secret(key_id)` decrypts legacy rows (when
  legacy mode is enabled) and rewrites them with the active key and a fresh
  nonce. The rewrap report contains only counts, secret key ids, and safe
  errors.

Recommended migration:

1. Deploy with a key ring built using
   `WebhookSecretKeyRing::new(...).with_legacy_plaintext()`, a
   `SecretCipher::new(...).with_legacy_plaintext()`, or call
   `set_secret_legacy_plaintext(true)` on the retained store.
2. Verify normal reads and a test dispatch still work. Run
   `rewrap_secrets()` (store or dispatcher) and inspect
   `SecretRewrapReport { scanned, rewrapped, unchanged, failed, failures }`.
   Resolve every failure before continuing; failures identify rows that could
   not be decrypted or rewritten.
3. Disable legacy mode with `set_secret_legacy_plaintext(false)`, or rebuild the
   store with a ring that does not enable it. Run `rewrap_secrets()` again and
   confirm `failed == 0` and `unchanged == scanned`.
4. Keep the database backup and key rollback plan until the migration window
   closes.

No automatic migration runs on startup, and setup helpers never rewrite rows.
If a row is malformed (it starts with the envelope marker but cannot be
parsed), it is rejected rather than falling back to plaintext. Raw secrets
supplied by a custom caller that begin with the reserved `keldstone-whsec:`
prefix are not supported when encryption is enabled; generated signing secrets
are 64 random hex characters and cannot collide.

### Encryption-key rotation

For key rotation:

1. Load the old key and a new 32-byte key. Build a ring with the new key active
   and the old key present as decrypt-only, or call
   `add_secret_encryption_key` and then `activate_secret_encryption_key` on the
   live store and deploy the same configuration to every instance.
2. New signing secrets and signing-secret rotations use the new active key.
   Existing rows still decrypt through their stored key id.
3. Run `rewrap_secrets()` (or targeted `rewrap_secret(key_id)` calls) so every
   row moves to the new active key. Retire the old key only after the report
   has no failures for rows using it.
4. `retire_secret_encryption_key(old_id)` removes old material and leaves a
   tombstone. Ciphertext still referencing a retired key fails safely; the id
   cannot be reused. Remove the old key from the secret manager after the
   rollback window.

Webhook signing-secret rotation (`rotate_secret`,
`rotate_secret_with_grace`) and encryption-key rotation are independent:
signing rotation generates a new signing secret/key id and inserts it
encrypted under the active encryption key, while the old signing key becomes
the previous key for the grace period. Delivery workers and verification use
the decrypted material. `WebhookStore::rotate_endpoint_secret` commits the
encrypted new secret, key ring, and old-key retirement atomically.

### Failure behavior

The store never falls back from ciphertext to raw plaintext when a cipher is
configured. Reads and rewraps map failures to safe store errors; no key,
plaintext, ciphertext, nonce, or key material appears in an error or log.

| Situation | Behavior |
| --- | --- |
| Store has no cipher | Keldstone 1.0 raw round-trip; `secret_encryption_metadata()` returns `None`; rewrap reports a safe unsupported/not-configured error |
| Unknown encryption key id | Read/rewrap fails safely; no plaintext fallback |
| Retired encryption key id | Read/rewrap fails safely; tombstone keeps the id unavailable |
| Wrong key, tampered envelope, or moved ciphertext | AES-GCM/AAD authentication fails safely |
| Plaintext row, legacy mode disabled | Read/rewrap fails safely; new writes still encrypt |
| Missing or malformed envelope fields | Safe decryption/envelope error |
| Missing signing-secret row | Existing `None` behavior; delivery logic handles no usable secret |
| Encryption failure on a write | Fails before persistence; signing rotation does not install an unencrypted new secret |

### Key custody and security limits

- Encryption protects signing secrets in the webhook database and its backups.
  Database access controls and backups are still required; encryption is not a
  substitute for them.
- The 32-byte key is caller-managed. This crate generates key candidates only
  through `SecretCipher::generate_key()`, does not store keys in the webhook
  database, and has no KMS/HSM or automatic key-rotation integration.
- Encryption does not protect plaintext while it is in process memory, request
  headers, job payloads, logs, telemetry, core dumps, or swap. The worker must
  decrypt material to compute HMAC signatures. This crate does not zeroize key
  material.
- `WebhookSecret`'s `Debug`, `SecretCipher`, `WebhookSecretKeyRing`,
  `EncryptedWebhookSecret`, and metadata redact key material, ciphertext, and
  secrets. Store errors contain fixed safe messages. The low-level envelope
  has no `Display`; do not log it through `as_str()`/`into_string()` or log
  database rows.
- Encryption covers signing secrets only. Endpoint URLs, delivery payloads,
  job payloads, and audit events are not encrypted by this layer.
- Key ids are public metadata. Do not reuse one id with different key material,
  and do not remove a key until every row has been rewrapped. Losing a key makes
  the corresponding rows unreadable; there is no recovery path.
- The in-memory store encrypts its internal map for consistency and testing,
  but the process still holds plaintext during operations and is not a
  persistent-secret boundary.

## Retention and purge

Delivery retention is explicit; nothing is purged automatically and this crate
has no background scheduler. Call
`WebhookDispatcher::purge_deliveries(policy)` (or the store method directly)
for any maintenance run, or schedule the recommended policy through
`keldstone-stack`'s optional `housekeeping` bundle.

`DeliveryRetentionPolicy` is terminal-only:

- **Terminal** means `succeeded` or `dead_lettered`.
- `queued` and `failed` (retrying) deliveries are never removed, even when they
  are older than the age boundary or beyond the count bound. They remain
  visible in `DeliveryRetentionReport::retained_in_flight`.
- **Age** removes terminal deliveries whose `created_at` is strictly before
  `older_than`. A delivery exactly at the boundary is retained.
- **Count** keeps the newest `keep_newest_per_endpoint` terminal deliveries per
  endpoint and removes the rest. Newest is ordered by `created_at` descending,
  then delivery id descending. It is per endpoint, so a busy endpoint cannot
  evict another endpoint's history.
- An optional **endpoint filter** scopes both rules and every report count.
- `max_removals` bounds one call. The default is 10,000 and the effective value
  is clamped to `1..=100,000`. When the bound stops eligible removals,
  `DeliveryRetentionReport::limit_reached` is true and the caller can run the
  policy again.

Rules run age first, then count. A policy with no age or count rule removes
nothing. `DeliveryRetentionPolicy::default()` is empty.

Recommended defaults are defined as
`DEFAULT_DELIVERY_RETENTION_AGE = 30 days`,
`DEFAULT_DELIVERY_RETENTION_PER_ENDPOINT = 1,000`, and
`DEFAULT_DELIVERY_RETENTION_LIMIT = 10,000`. Use
`DeliveryRetentionPolicy::recommended(now)` to build that policy, or
`WebhookDispatcher::purge_deliveries_with_defaults()` to evaluate the cutoff at
the dispatcher clock (useful with `ManualClock` in tests). The defaults are
recommendations, not an implicit background job.

`DeliveryRetentionReport` returns:

| Field | Meaning |
| --- | --- |
| `removed` | Total terminal rows removed (`removed_by_age + removed_by_count`) |
| `removed_by_age` | Rows removed by the age rule |
| `removed_by_count` | Rows removed by the per-endpoint count rule after age |
| `remaining_terminal` | Terminal rows left in scope |
| `retained_in_flight` | Nonterminal rows in scope that were protected |
| `limit_reached` | The per-call removal limit stopped eligible removals |

Endpoint deletion keeps delivery history and does not cascade. Those rows stay
eligible for retention; an endpoint-scoped policy still matches the deleted
endpoint id. Deleting an endpoint therefore does not reduce storage, and a
queued delivery to a deleted endpoint stays protected until a worker
dead-letters it (or jobs are cancelled/cleaned separately). Retention is the
supported path for removing that terminal history.

Custom 1.0 stores that do not implement `purge_deliveries` inherit the default
method and receive `WebhookError::Invalid` with the safe message
`"webhook store does not support delivery retention"`; no other trait method
changed. The in-memory and SQLx stores implement retention. Concurrent writers
can make counts and final row counts differ; the in-memory store holds its lock
for the run and SQLx stores read the report in the deletion transaction.

```rust
use keldstone_webhooks::{DeliveryRetentionPolicy, WebhookDispatcher};

async fn purge_old_deliveries(
    dispatcher: &WebhookDispatcher,
) -> Result<(), keldstone_webhooks::WebhookError> {
    let report = dispatcher
        .purge_deliveries(
            DeliveryRetentionPolicy::recommended(std::time::SystemTime::now())
                .max_removals(5_000),
        )
        .await?;
    // removed, remaining_terminal, retained_in_flight, and limit_reached are
    // safe to log: they contain only counts.
    let _ = report.removed;
    Ok(())
}
```

## Redelivery

`WebhookDispatcher::redeliver_delivery(delivery_id)` rescues a terminal
dead-lettered delivery. Its semantics are deliberate:

- **New delivery id, history preserved.** The original terminal record is never
  modified. A new delivery record is inserted with a new `DeliveryId` and the
  same endpoint, event id, topic, and payload. The new record starts at
  `attempts = 0`, with no last status/error/completion time, and is queued for
  one job. There is no parent-link field in the 1.0 delivery model; correlate
  the records by shared event id, endpoint id, and creation time.
  The delivered envelope keeps the event id in its `id` field but uses the new
  delivery's creation time for the body `created_at` and signature timestamp;
  receivers should continue to deduplicate by event id.
- **Only dead-lettered.** `succeeded` deliveries are rejected as `Invalid`;
  `queued` and `failed` (retrying) deliveries are rejected as `Conflict`
  (still in flight); a missing delivery is `NotFound`.
- **Endpoint must exist and be enabled.** A deleted or disabled endpoint is
  rejected before a new delivery or job is created. Re-enable the endpoint
  first when appropriate.
- **Attempt budget resets and is bounded.** The new job uses the dispatcher's
  configured `max_attempts`, `retry_backoff`, and queue. It does not inherit
  the original delivery's attempt count. The endpoint's existing
  auto-disable threshold and normal job retry/dead-letter rules still apply.
- **One enqueue attempt per redelivery action.** The new delivery id is used as
  the jobs unique key, and exactly one `enqueue_with_options` call is made. If
  enqueue fails, the new record is marked `dead_lettered` with
  `"webhook redelivery job could not be enqueued"`, its `completed_at` is set,
  the safe job error is returned, and no payload or secret is included. The
  failed record remains as history; the caller may start a new redelivery
  action later. Exactly one job is created for a successful action.
- **Recoverable job link.** The new job id is attached with a compare-and-set
  that does not change the delivery status. If the call is cancelled or the
  job-id write fails after the enqueue, the new row remains queued/failed
  without a job id and `reconcile_pending_deliveries` recovers it. A later
  sweep reuses the active job on backends that enforce unique keys atomically.
- **No policy bypass.** The normal worker path sends the new record using the
  endpoint's current URL and current signing secret (including a rotation
  grace key), the configured SSRF URL policy, payload/response bounds, and the
  existing signing contract. Updating the URL or rotating the secret between
  the failed delivery and the redelivery changes what is used. The stored URL
  is structurally re-validated before the new record is created.
- **Operator action, not automatic retry.** Concurrent calls are separate
  actions and each creates its own new delivery. The dispatcher method
  documents that the caller must authenticate and authorize the operator for
  the endpoint owner; `WebhookAdminService` provides the owner-checked wrapper.
  If the API needs request-level idempotency (for example a retried HTTP POST),
  enforce it at the API boundary.

```rust
use keldstone_webhooks::{DeliveryId, WebhookDispatcher};

async fn redeliver(
    dispatcher: &WebhookDispatcher,
    delivery_id: &DeliveryId,
) -> Result<(), keldstone_webhooks::WebhookError> {
    // Authorize the caller for the endpoint owner before this call when using
    // the dispatcher directly. The original record remains unchanged.
    let new_delivery = dispatcher.redeliver_delivery(delivery_id).await?;
    let _ = new_delivery.id;
    Ok(())
}
```

## Admin service and access control

`WebhookAdminService` is a small optional service around a
`WebhookDispatcher`. It has no HTTP router and no dependency on Keldstone auth,
organization, or tenancy crates; applications mount their own routes and
enforce their own route guards.

The access-control contract is:

1. **Authenticate and guard the route.** The application must verify the
   session/API key and require an admin role or explicit webhook-admin
   permission before calling the service. Redelivery and retention are
   state-changing: use POST/PUT-style CSRF-protected routes and rate-limit
   them.
2. **Derive both ids server-side.** Pass an opaque `actor` id and the
   authoritative `owner_id` from authenticated session/tenant state. Never
   trust an `owner_id` from a path, query, or body parameter.
3. **Supply `WebhookAdminAuthorizer`.** The service calls
   `authorize(actor, action, owner_id)` before loading or changing data. Return
   `Ok(())` only when that actor may perform that action for that owner. A
   closure with that signature works via the blanket implementation.
   `owner_id = None` means deployment-wide retention, which can remove terminal
   history for every tenant; deny it unless the actor is a deployment-level
   administrator.
4. **Do not log data.** Endpoint/delivery listings return payload-bearing
   delivery records. The service never returns signing secrets, but
   applications must keep payloads out of logs and error responses.

Owner-scoped operations:

| Method | Scope and behavior |
| --- | --- |
| `endpoints(actor, owner, filter)` | Lists only `owner`'s endpoints; a mismatched filter owner is rejected |
| `endpoint(actor, owner, id)` | Cross-tenant ids appear as `None` |
| `deliveries(actor, owner, filter)` | With an endpoint filter, verifies endpoint ownership; without one, queries each owner endpoint and merges newest results (capped at 10,000) |
| `delivery(actor, owner, id)` | Cross-tenant id appears as `None` |
| `redeliver_delivery(actor, owner, id)` | Verifies delivery and endpoint ownership, then calls the dispatcher redelivery; cross-tenant/missing is `NotFound` |
| `purge_endpoint_deliveries(actor, owner, endpoint, policy)` | Verifies endpoint ownership, forces the policy endpoint filter, and purges terminal rows |
| `purge_deliveries(actor, policy)` | Deployment-wide; requires authorizer permission with `owner_id = None` |
| `purge_deliveries_with_defaults(actor)` | Deployment-wide recommended defaults at the dispatcher clock |

An explicitly denied action returns the authorizer's error so callers can map
it to 403. Cross-tenant resources are reported as absent to avoid leaking
existence. Because endpoint deletion keeps delivery history, deliveries whose
endpoint was deleted cannot be attributed to an owner and are not visible
through owner-scoped listings; use deployment-wide retention (or a trusted
dispatcher/store call) for that orphaned history. Owner-scoped retention for a
deleted endpoint is rejected because ownership cannot be verified.

Enable the optional `audit` feature to record safe events in `keldstone-audit`:
`webhook.delivery.redeliver`,
`webhook.delivery.retention.apply`, and `webhook.admin.denied`. Events contain
actor, action, target ids, owner id, policy values, and counts only—never
delivery payloads or signing secrets. The supplied actor id is recorded as
`AuditActor::User`. Audit append failures do not fail the operation. Configure
the sink with `WebhookAdminService::with_audit(sink)`.

```rust
use keldstone_webhooks::{
    WebhookAdminAction, WebhookAdminService, WebhookDispatcher, WebhookError, WebhookResult,
};

fn admin_authorizer(
    actor: &str,
    action: WebhookAdminAction,
    owner_id: Option<&str>,
) -> WebhookResult<()> {
    // The application's real implementation consults its roles/permissions.
    // Deployment-wide retention (owner_id == None) must require a global role.
    let _ = (action, owner_id);
    if actor == "trusted-admin" {
        Ok(())
    } else {
        Err(WebhookError::Invalid(
            "webhook admin action is not authorized",
        ))
    }
}

fn service(dispatcher: WebhookDispatcher) -> WebhookAdminService {
    WebhookAdminService::new(dispatcher, admin_authorizer)
}
```

The service exposes `dispatcher()` for trusted application code and does not
add an auth dependency or a router. Required route authorization is the
application admin guard described above; do not mount these operations as
unauthenticated management endpoints.

## Delivery jobs, retries, and failure policy

`dispatch` matches active endpoints by the same owner and subscribed topic,
inserts a `WebhookDelivery` for each match, then enqueues a
`WebhookDeliveryJob`. The job payload contains only the delivery id, so event
payloads and secrets never enter the jobs table. `dispatch` performs no
network I/O.

Every enqueue path (dispatch, redelivery, and reconciliation) uses the
delivery id as the jobs unique key. If the process stops, is cancelled, or
fails to record the returned job id between inserting the delivery and
persisting the link, the row is left `queued` (or retrying `failed`) with
`job_id = None`. Such a row is invisible to the jobs worker and is rejected by
redelivery as still in flight, so it would otherwise stay stuck forever. Call
`reconcile_pending_deliveries(limit)` from the application's maintenance loop
or after a restart: it scans at most `limit` such rows (oldest first), enqueues
one job per row with the stable unique key, and records the job id. A repeat
or concurrent sweep reuses the active job instead of creating a new one on
backends that enforce unique keys atomically (in-memory, SQLite, PostgreSQL,
and Redis); on the MySQL jobs backend, whose unique-key check is not enforced
atomically, concurrent sweeps can still enqueue two jobs, which is within the
at-least-once contract.
Recording a job id never rewrites the delivery status. Dispatch, redelivery,
and reconciliation use the `record_delivery_job` compare-and-set, so a worker
that completes the delivery concurrently is not overwritten back to `queued`.
Reconciliation is explicit, not a scheduler. It does not inspect deliveries
that already have a job id, so cancelling a webhook job directly through
`keldstone-jobs` remains a manual recovery case.
`keldstone-stack`'s optional `housekeeping-webhooks` adapter can run the
default bounded sweep as part of a maintenance bundle via
`Housekeeping::webhooks_reconcile(dispatcher)`; registering that handle is
explicit, and it does not make delivery insertion transactional.

Each job attempt translates to exactly one HTTP attempt. The HTTP client is
built with retries disabled; retry timing is owned by `keldstone-jobs`:

- `max_attempts` (default 5) maps to `JobOptions::max_attempts`.
- `retry_backoff` (default 30 seconds) maps to `JobOptions::retry_backoff`.
- `queue` (default `"webhooks"`) maps to `JobOptions::queue`.

On a successful HTTP 2xx response the delivery becomes `succeeded`, the
endpoint's consecutive-failure count resets to zero, and the job completes.
On a failed attempt:

1. The delivery records `attempts`, the bounded safe error, and the HTTP
   status when available.
2. The endpoint's consecutive-failure count increments atomically. A success
   resets it; failures are therefore consecutive.
3. At or above `max_consecutive_failures` (default 10) the endpoint is
   auto-disabled: `active = false`, `disabled_at` is set, and
   `disabled_reason = AUTO_DISABLED_REASON`.
4. When the job attempt is the last allowed attempt, the delivery becomes
   `dead_lettered` and the handler returns an error so the jobs backend also
   marks the job failed.
5. When auto-disable stops an attempt before job exhaustion, the delivery
   becomes `dead_lettered` and the handler returns `Ok(())` so the jobs backend
   does not retry a disabled endpoint. The delivery record is authoritative
   for delivery outcome in this case.

New dispatches never select a disabled endpoint. Already queued deliveries to
an endpoint that is disabled or deleted are dead-lettered without an HTTP
request when their worker next runs. Re-enabling with
`update_endpoint(..., active(true))` (or `set_endpoint_active`) clears the
disabled state and resets the failure count.

Delivery is at-least-once: a crash after the customer received the request but
before the success record is written can cause a retry. Receivers should
deduplicate using the event id in the body.

## Signing contract

Deliveries are `POST` requests with a JSON body:

```json
{
  "id": "evt_...",
  "topic": "invoice.paid",
  "created_at": 1700000000,
  "data": {"invoice_id": "in_1"}
}
```

`id` is the event id; `created_at` is the delivery creation time in Unix
seconds. The exact serialized bytes are signed.

Headers:

| Header | Meaning |
| --- | --- |
| `x-keldstone-timestamp` | Unix seconds used in the signed message |
| `x-keldstone-signature` | `sha256=<lowercase hex>` HMAC-SHA256 over `"{timestamp}.{body}"` using the current secret |
| `x-keldstone-key-id` | Key id of the current secret |
| `x-keldstone-signature-previous` | Same signature made with the previous secret while it is inside rotation grace |
| `x-keldstone-key-id-previous` | Key id of the previous secret |

The timestamp and signatures are computed from the same timestamp and exact
body bytes. Verification uses the existing inbound crate:

```rust
use keldstone_webhook::verify_timestamped_signature;

fn verify(
    current_secret: &[u8],
    previous_secret: Option<&[u8]>,
    timestamp: &str,
    body: &[u8],
    signature: &str,
    previous_signature: Option<&str>,
) -> bool {
    verify_timestamped_signature(current_secret, timestamp, body, signature)
        || previous_secret
            .zip(previous_signature)
            .is_some_and(|(secret, signature)| {
                verify_timestamped_signature(secret, timestamp, body, signature)
            })
}
```

Receivers should enforce a timestamp tolerance and replay protection (the
`keldstone-webhook` verifier defaults to five minutes and a bounded 4,096-entry
replay cache when timestamp mode is enabled). `x-keldstone-key-id` /
`x-keldstone-key-id-previous` let a receiver choose the right stored secret
instead of trying all secrets.

## Secret rotation and revocation

Creating an endpoint generates a high-entropy secret and returns it in
`CreatedWebhookEndpoint`. It is stored for signing but is not retrievable from
query APIs. `WebhookSecret`'s `Debug` output is redacted; job payloads and
delivery errors never contain it. When the store has a
`SecretCipher`/`WebhookSecretKeyRing`, the initial and rotated signing secrets
are persisted as AES-256-GCM envelopes and decrypted for the worker; the raw
material returned by creation/rotation is the same material used for HMAC
signing.

`rotate_secret` (or `rotate_secret_with_grace`) generates a new current secret
and returns it once. The old current secret becomes the previous key:

- for `secret_grace` (default 24 hours), deliveries carry both signatures;
- after the grace deadline the previous secret is no longer usable and is
  omitted from new requests;
- a second rotation revokes older keys that fell out of the two-key ring.

Calling `revoke_secret` for the previous key invalidates it immediately and
removes it from the ring. Revoking the current key is rejected: rotate first
so there is a replacement. `rotate_secret_with_grace(id, Duration::ZERO)` drops
the previous secret immediately.

## SSRF and transport limits

- Default URL policy: `UrlPolicy::public_only()` from `keldstone-http-client`.
  Loopback, private, link-local, multicast, unspecified, broadcast, CGNAT, and
  unique-local addresses are rejected, as are non-HTTP(S) schemes.
- Endpoint URLs must use HTTPS for public and other non-loopback destinations.
  Plaintext `http://` is accepted only for loopback hosts (`localhost`,
  `127.0.0.0/8`, `::1`, and IPv4-mapped loopback) or when
  `WebhookDispatcher::allow_insecure_http(true)` explicitly opts in. Loopback HTTP
  still needs a URL policy that allows the host; the scheme rule does not
  relax SSRF protection. The rule is applied on endpoint creation and update,
  on redelivery, and again when a stored endpoint is about to be sent.
- Webhook deliveries never follow redirects: the HTTP client is built with
  zero redirects and a 3xx response is a failed attempt. This prevents a
  customer-controlled redirect from moving a delivery to another origin or
  from HTTPS to plaintext HTTP after the endpoint URL was validated.
- Use `WebhookConfig::url_policy(...)` or `WebhookConfig::allow_host(...)` only
  for trusted internal receivers or test fixtures.
- Hostnames are resolved through the HTTP client's injectable resolver, every
  answer is validated against the URL policy, and those exact addresses are
  pinned into the connection so a second resolution cannot change the
  destination. IP-literal and IPv6 hosts are validated directly. The injected
  resolver is trusted, and egress policy remains the deployment's
  responsibility.
- One request per job attempt; the HTTP client's own retry policy is disabled.
  `request_timeout` defaults to 10 seconds and `connect_timeout` to 5 seconds.
- Response bodies are buffered up to `max_response_bytes` (default 64 KiB).
  A body over that limit fails the attempt, even if the status was 2xx. Bodies
  are then discarded; they are never stored in delivery records, errors, or
  logs.
- `max_payload_bytes` (default 64 KiB) bounds the serialized event payload at
  dispatch time.
- Stored/reported errors are sanitized of control characters and capped at
  `MAX_MESSAGE_BYTES` (512 bytes). Messages use `HttpClientError`'s safe
  `Display` or a status-only string; they never include URLs, request
  headers, response bodies, or secrets. The dispatcher itself emits no logs.
- No authentication headers are sent; authenticity is the signature. POST is
  not retried inside the HTTP client. Use an endpoint-specific egress policy
  and the jobs backend's durability for reliability.

## What remains

The SQLx store covers the fixed tables and atomic store operations. Still out
of scope:

- Coordinating delivery insertion (including redelivery) with job enqueue in
  one application transaction or outbox. Endpoint creation/deletion with their
  secrets are already atomic in the built-in stores.
- Cursor pagination and topic-indexed endpoint queries. The admin service's
  listing helpers are bounded but are not a cursor API.
- A scheduler inside this crate. Retention and reconciliation are explicit
  APIs; `keldstone-stack`'s `housekeeping` bundle can schedule both, or use the
  application scheduler of your choice.
- A redelivery parent-link field or request-level idempotency key. Redelivery
  creates a new delivery and preserves the original, but the 1.0 model has no
  lineage field and the API does not deduplicate repeated operator calls.
- An HTTP admin router or auth integration. `WebhookAdminService` deliberately
  provides only the service and authorization hook; applications own routing,
  authentication, CSRF, and rate limiting.
- KMS/HSM integration, automatic key-rotation or rewrap schedules, key
  zeroization, and encryption of endpoint URLs, delivery payloads, jobs, or
  audit events. Signing-secret encryption is explicit via
  `SecretCipher`/`WebhookSecretKeyRing`; see
  [Encryption at rest](#encryption-at-rest). Key-custody audit support is not
  included.
- Store-level metrics/telemetry that do not log payloads or secrets, an admin
  UI, operator listings of raw secrets, and exactly-once delivery.

## Tests

The offline test suite uses the in-memory jobs backend and a local scripted HTTP
upstream on an ephemeral loopback port with an explicit
`allow_host("127.0.0.1")` policy. Coverage includes endpoint creation and
rotation, dual-signature verification with
`keldstone_webhook::verify_timestamped_signature`, default SSRF rejection of
loopback, non-loopback HTTPS enforcement, loopback HTTP acceptance, the explicit
insecure-HTTP opt-in, redirect refusal and send-time URL revalidation,
successful delivery, retry/attempt updates, dead-lettering, secret grace
expiry, bounded responses, auto-disable/re-enable, and input/query behavior.
The SQLite SQLx tests cover endpoint/secret/delivery round-trips,
insert conflicts and not-found updates, rotation/revocation rollback and
expected-current checks, failure/auto-disable transitions, and concurrent
failure increments. Retention coverage includes memory and SQLite age/count
boundaries, in-flight safety, endpoint scoping, endpoint-deletion history,
removal-limit reporting, and the safe default for a custom 1.0 store.
Redelivery coverage includes dead-letter-only eligibility, exactly one job per
action, preserved original history, in-flight/missing/disabled-endpoint
rejection, job-enqueue failure recording, SSRF-policy enforcement, and use of
the current endpoint URL/signing secret. Admin tests cover owner scoping,
deployment-wide retention authorization, and (with the `audit` feature) safe
audit events. Encryption coverage includes raw legacy round-trips, memory and
SQLite encrypted storage, single-key and multi-key rotation, legacy plaintext
rewrap, unknown/retired/wrong-key failures, secret rotation after encryption,
tamper and AAD-movement failures, safe Debug/error redaction, and dispatcher
signing with decrypted material. PostgreSQL and MySQL round-trip tests
(including retention and an encrypted secret round-trip plus rewrap) run when
`KELDSTONE_TEST_POSTGRES_URL` and `KELDSTONE_TEST_MYSQL_URL` are set; their code is
still compiled by the feature checks.

```sh
cargo test -p keldstone-webhooks
cargo test -p keldstone-webhooks --features sqlx,sqlite
cargo test -p keldstone-webhooks --features audit
cargo check -p keldstone-webhooks --features sqlx,postgres
cargo check -p keldstone-webhooks --features sqlx,mysql
cargo clippy -p keldstone-webhooks --all-targets -- -D warnings
cargo clippy -p keldstone-webhooks --all-targets --features sqlx,sqlite -- -D warnings
cargo clippy -p keldstone-webhooks --all-targets --features audit -- -D warnings
```

The `resilience` feature of `keldstone-http-client` is enabled alongside `ssrf`
so the shared dependency builds without feature-gated unused-import warnings;
the dispatcher never configures a circuit breaker.
