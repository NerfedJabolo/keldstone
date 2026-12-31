# keldstone-auth-totp

TOTP enrollment, verification, replay prevention, and single-use recovery codes
for Keldstone authentication.

The crate implements RFC 6238 TOTP (RFC 4226 HOTP underneath) with SHA-1,
SHA-256, or SHA-512, a configurable period, 6-8 digits, and an optional
verification skew window. TOTP secrets are encrypted at rest with
AES-256-GCM using caller-provided 32-byte keys. Recovery codes are returned
once in plaintext and persisted only as SHA-256/base64url digests.

Secrets can be encrypted through a versioned `TotpKeyRing` so a key rotates
without making existing enrollments unreadable. The original single-key
`TotpCipher` API remains available as a compatibility path.

## Usage

```toml
[dependencies]
keldstone-auth-totp = { version = "1.3.0", path = "crates/keldstone-auth-totp" }
```

The default feature set is empty. Enable `sqlite`, `postgres`, or `mysql` to
add SQLx-backed persistence for that database; see
[SQLx persistence](#sqlx-persistence).

```rust
use keldstone_auth_totp::{
    MemoryTotpStore, TotpAlgorithm, TotpCipher, TotpConfig, TotpResult, TotpService,
};

async fn enable_totp() -> TotpResult<()> {
    // Load a stable 32-byte key from your secret manager. Never commit or log it.
    let key: [u8; 32] = load_key_from_secret_manager();
    let service = TotpService::new(
        MemoryTotpStore::new(),
        TotpCipher::new(key),
        TotpConfig::new("Example App")
            .with_algorithm(TotpAlgorithm::Sha256)
            .with_skew(1),
    );

    // Enrollment is pending until the user proves possession of the secret.
    let enrollment = service.enroll("user-123").await?;
    show_qr_code(&enrollment.provisioning_uri);
    show_manual_key(&enrollment.secret);
    show_recovery_codes_once(enrollment.recovery_codes.as_slice());

    // The user enters a code from their authenticator app.
    service.confirm("user-123", user_submitted_code).await?;

    // On a later login attempt:
    service.verify("user-123", login_code).await?;
    Ok(())
}
```

`confirm`, `verify`, and `recover` return `TotpResult<()>`; a successful call
means the caller may complete authentication. The service does not create
sessions.

### Cargo features

| Feature | Behavior |
| --- | --- |
| *(default)* | No persistence or database dependencies; `MemoryTotpStore` is available. |
| `sqlx` | Adds `SqlxTotpStore<DB>`, the fixed `keldstone_auth_totp` table, and the generic `setup_totp` / `migrate_totp` helpers. |
| `sqlite` | Enables `sqlx`, the SQLx SQLite driver, and `setup_totp_sqlite` / `migrate_totp_sqlite`. |
| `postgres` | Enables `sqlx`, the SQLx PostgreSQL driver, and `setup_totp_postgres` / `migrate_totp_postgres`. |
| `mysql` | Enables `sqlx`, the SQLx MySQL driver, and `setup_totp_mysql` / `migrate_totp_mysql`. |

The driver features imply `sqlx`, so `features = ["sqlite"]` is enough.
Enabling `sqlx` alone compiles the generic store and helpers without selecting
a driver.

### Service methods

| Method | Behavior |
| --- | --- |
| `enroll(user_id)` | Generates a 20-byte secret, encrypted store record, provisioning URI, and 10 recovery codes (by default). The enrollment is pending and cannot verify codes yet. |
| `confirm(user_id, code)` | Verifies a pending enrollment's TOTP code and activates it. The accepted time step is consumed. |
| `verify(user_id, code)` | Verifies an active enrollment and atomically records the accepted time step. A code from an already used step is rejected as `CodeReplayed`. |
| `recover(user_id, code)` | Matches and consumes one recovery-code digest. Matching is case-insensitive and ignores `-` and ASCII whitespace. |
| `regenerate_recovery_codes(user_id)` | Replaces all recovery codes for an active enrollment; old codes are revoked immediately. |
| `disable(user_id)` | Deletes the enrollment, encrypted secret, replay counter, and recovery digests. Requires authorization in the calling application. |
| `with_clock(clock)` | Replaces `SystemClock` with an injectable `keldstone_clock::Clock` for deterministic tests or a custom time source. |

Configuration defaults are: 30-second period, 6 digits, SHA-1, 1 skew step, and
10 recovery codes. Builders (`with_period`, `with_digits`, `with_algorithm`,
`with_skew`, `with_recovery_code_count`) adjust them. The defaults are validated
when enrollment or recovery-code regeneration begins. Skew is capped at 10
steps on either side of the current step.

Only one enrollment per user exists at a time. Enrolling an already enrolled
user returns `TotpError::AlreadyEnrolled`; call `disable` first to replace an
authenticator. Pending enrollments can be cancelled with `disable` as well.
The confirmation code counts as a successful TOTP validation, so calling
`verify` with the same code soon afterwards returns `CodeReplayed`.

### Provisioning URI

```text
otpauth://totp/{issuer}:{account}?secret={base32}&issuer={issuer}&algorithm=SHA1&digits=6&period=30
```

Issuer and account are percent-encoded. The secret is unpadded uppercase
base32. The URI contains the plaintext secret: treat it as sensitive
material and deliver it only to the authenticated user.

## Storage, encryption, and key management

A `TotpRecord` contains:

- the authenticated ciphertext, nonce, and optional key identifier from
  `TotpCipher`/`TotpKeyRing` (`EncryptedSecret`);
- the TOTP parameters used for the enrollment;
- pending/active status, the last accepted counter, and the revision;
- SHA-256/base64url recovery-code digests;
- creation and confirmation timestamps.

`TotpCipher` and `TotpKeyRing` use AES-256-GCM with a fresh random 96-bit nonce
for every encryption and authenticate the owning user id as associated data.
Consequently, moving ciphertext to another user or changing it fails
decryption. The in-memory store never receives a raw TOTP secret or plaintext
recovery code.

Generate a key with `TotpCipher::generate_key()` or load a 32-byte value from a
secret manager. The key is held in memory for the lifetime of the service.
Key contents, enrollment secrets, provisioning URIs, recovery codes, recovery
digests, and encrypted record contents are redacted from `Debug` output, but
callers must also keep them out of logs, telemetry, error reports, and panic
messages. Key identifiers are metadata, not key material, and are safe to
expose in the service's key metadata.

### Versioned keys and rotation

`TotpKeyRing` stores one active key plus any older keys that must remain
available for decryption during a grace period. A caller-provided
`TotpKeyId` (for example `v1`, `v2`, or a secret-manager version label) records
which key encrypted each secret. Key identifiers are 1-64 ASCII letters,
digits, `-`, `_`, or `.`; they are not secrets.

Versioned secrets store their key identifier in a small, versioned envelope
inside `EncryptedSecret::ciphertext`; `EncryptedSecret::key_id()` returns it and
`EncryptedSecret::new(ciphertext, nonce)` keeps the Keldstone 1.0 two-field,
two-argument shape for unversioned payloads. The additive
`EncryptedSecret::with_key_id(key_id, ciphertext, nonce)` constructor creates a
keyed envelope. New encryptions use the ring's active identifier. Decryption
selects the key by that stored identifier, so rotating the active key does not
make existing enrollments unreadable.
`TotpCipher::new` remains the single-key compatibility path and tags new
ciphertext with `TotpKeyId::default_key()` (`"default"`). Keldstone 1.0 raw
ciphertext has no envelope, and `key_id()` returns `None` for it.

Use `TotpService::with_key_ring(store, key_ring, config)` (or the alias
`new_with_key_ring`) to construct the service with a ring. Existing
`TotpService::new(store, cipher, config)` adapts the cipher into a one-key ring
and configures its key as the legacy key, so unversioned records written by
Keldstone 1.0 remain readable.

Typical rotation:

1. Load the old key and a new key from the secret manager. Build a ring with the
   new key active and add the old key as decrypt-only
   (`TotpKeyRing::new(new_id, new_key)` plus
   `add_key(old_id, old_key)`), or use `TotpService::rotate_encryption_key` on a
   live service.
2. Deploy the ring. New enrollments are encrypted with the active key; records
   written by the removed active key still decrypt through their stored key id.
3. Rewrap existing records. A successful `confirm` or `verify` opportunistically
   rewraps the record onto the active key. To migrate without waiting for a
   login, call `rewrap_secret(user_id)` for each user from an authenticated
   administration path. Recovery-code hashing and verification semantics are
   unchanged; rewrapping does not consume a TOTP step or a recovery code.
4. Once no record references an older key, call `retire_encryption_key` (or
   `TotpKeyRing::retire_key`). Retired keys have their material removed and keep
   only a tombstone identifier: future decryptions return
   `TotpError::RetiredKeyId`, the identifier cannot be added again, and the
   active key cannot be retired. Remove the retired key from the secret manager
   after the rollback window.

The service exposes read-only metadata through `key_ring_metadata`,
`active_key_id`, and `legacy_key_configured`. `key_ring_metadata` lists each
identifier as active, decrypt-only, or retired and never includes key material.
`TotpKeyRing`, `TotpCipher`, `EncryptedSecret`, and `TotpRecord` all redact
secret material from `Debug` output.

### Upgrading unversioned 1.0 rows

Keldstone 1.0 rows have no key identifier. They decrypt only when a legacy key is
configured (`TotpKeyRing::with_legacy_key`) or after an explicit rewrap.
`TotpService::new` with the old `TotpCipher` key configures that key as the
legacy key automatically. For an explicitly built ring, call `with_legacy_key`
(or `set_legacy_encryption_key`) with the pre-upgrade key:

```rust
let mut ring = TotpKeyRing::new(v2, new_key).with_legacy_key(old_key);
let service = TotpService::with_key_ring(store, ring, config);
// Successful confirm/verify or an explicit call rewraps the row onto v2.
service.rewrap_secret("user-123").await?;
```

Unversioned rows with no legacy key return `TotpError::MissingLegacyKey`.
After all rows have been rewrapped, remove the legacy key with
`clear_legacy_encryption_key` and re-check that no row still has a null key id.
Key identifiers that are absent from the ring return
`TotpError::UnknownKeyId`; retired identifiers return
`TotpError::RetiredKeyId`; duplicate adds return
`TotpError::DuplicateKeyId`.

This crate does not zeroize key or plaintext buffers after use, and retiring a
key drops its material without explicitly wiping it. There is no bulk listing
API in the service: applications that want to rewrap all users should iterate
their own user table and call `rewrap_secret`.

### Persistence

`TotpStore` is an async, application-owned trait with insert, get,
compare-and-swap, and delete operations. `compare_and_swap` is the security
boundary for replay prevention and recovery-code consumption: it must
atomically update the record only when the stored `revision` equals the
expected revision. A persistent implementation must store every field of
`TotpRecord`, including the ciphertext key-id envelope, and preserve that
atomicity across processes.

`MemoryTotpStore` is provided for tests and single-process applications. It is
not durable and does not share replay state between processes, so production
deployments need a shared store. The optional `sqlx` feature provides
`SqlxTotpStore`, described below.

## SQLx persistence

The optional `sqlx` feature adds a fixed-schema store that works with SQLite,
PostgreSQL, and MySQL through the SQLx 0.9 family. Select a driver at build
time:

```toml
[dependencies]
keldstone-auth-totp = { version = "1.3.0", path = "crates/keldstone-auth-totp", features = ["postgres"] }
```

Create the table once during startup with the driver-specific setup helper,
or migrate an existing 1.0 table with the matching migration helper, then pass
a SQLx pool to `SqlxTotpStore`:

```rust
use keldstone_auth_totp::{
    SqlxTotpStore, TotpCipher, TotpConfig, TotpService, setup_totp_postgres,
};

async fn build_service(
    pool: sqlx::PgPool,
) -> keldstone_auth_totp::TotpResult<TotpService<SqlxTotpStore<sqlx::Postgres>>> {
    setup_totp_postgres(&pool).await?; // CREATE TABLE IF NOT EXISTS + additive key_id migration
    Ok(TotpService::new(
        SqlxTotpStore::new(pool),
        TotpCipher::new(load_key_from_secret_manager()),
        TotpConfig::new("Example App"),
    ))
}
```

The setup helpers are `setup_totp_sqlite`, `setup_totp_postgres`,
`setup_totp_mysql`, and the generic `setup_totp<DB>`. They create the table with
the current schema and then add the nullable `key_id` column if the table came
from Keldstone 1.0. The migration helpers `migrate_totp`, `migrate_totp_sqlite`,
`migrate_totp_postgres`, and `migrate_totp_mysql` perform only that additive
`ALTER TABLE ... ADD COLUMN` and are idempotent. Existing rows are never
rewritten; rows from 1.0 keep a null key identifier until they are rewrapped.
`SqlxTotpStore::new`, `from_pool`, and `pool` mirror the workspace's other SQLx
stores. Applications can use the generic store with any `sqlx::Pool<DB>` for a
supported database; the crate exposes `SqlxRowsAffected`, the row-count helper
trait used in the store's generic bound.

The fixed `keldstone_auth_totp` table stores:

| Column | Contents |
| --- | --- |
| `user_id` | Primary key; one enrollment per user. |
| `secret_ciphertext`, `secret_nonce` | Base64url-encoded AES-256-GCM ciphertext and 96-bit nonce from `TotpCipher`/`TotpKeyRing`. |
| `key_id` | Nullable key identifier mirror for the secret; the store derives and validates it from the ciphertext envelope. `NULL` marks an unversioned Keldstone 1.0 row. |
| `step_seconds`, `code_digits`, `hash_algorithm` | TOTP parameters; the algorithm is `SHA1`, `SHA256`, or `SHA512`. |
| `enrollment_status` | `pending` or `active`. |
| `last_used_counter` | Highest accepted time-step counter, or `NULL`. |
| `recovery_code_hashes` | Newline-separated SHA-256/base64url digests, never plaintext recovery codes. |
| `created_at`, `confirmed_at` | Unix seconds; `confirmed_at` is `NULL` until confirmation. |
| `revision` | Optimistic-concurrency revision used by compare-and-swap. |

The store persists no plaintext TOTP secrets, keys, or recovery codes. `insert`
uses the primary key to reject a duplicate user and returns `false` without
changing the existing enrollment. `compare_and_swap` is a single conditional
`UPDATE ... WHERE user_id = ? AND revision = ?` and returns `false` when the
record is missing or the expected revision no longer matches. `delete` reports
whether a row existed. The database is the source of truth for replay
prevention across processes.

The schema helper is not a general migration framework: it manages this fixed
table and its additive `key_id` column. SQLx operations require its tokio
runtime feature, which this crate enables.

### SQL upgrade steps

1. Back up the table and secret-manager keys together.
2. Run `setup_totp_*` (or `migrate_totp_*`) from the 1.1 application. The
   nullable `key_id` column is added without rewriting rows; existing rows read
   back with `secret.key_id() == None`.
3. Deploy with a key ring that still includes the pre-upgrade key as the legacy
   key, and a new active key if you are rotating now. `TotpService::new` with
   the old cipher automatically supplies that legacy key.
4. Rewrap users through successful `confirm`/`verify` calls or
   `rewrap_secret(user_id)`. Verify with
   `SELECT COUNT(*) FROM keldstone_auth_totp WHERE key_id IS NULL` (and inspect
   versioned identifiers through the service metadata) before removing old
   keys.
5. Call `clear_legacy_encryption_key` once no unversioned rows remain, then
   retire old versioned keys with `retire_encryption_key`. Keep database
   backups and their matching keys for the rollback window.

## Recovery codes

Each recovery code contains 15 random bytes (120 bits) rendered as 24 uppercase
base32 characters in six groups, for example
`ABCD-EFGH-IJKL-MNOP-QRST-UVWX`. Only the SHA-256 digest, unpadded base64url, is
stored. Recovery codes are single-use: successful recovery removes the digest
with the same compare-and-swap operation used for TOTP replay prevention.
Because the codes are high-entropy secrets, the unsalted SHA-256 digest is
appropriate for verification but should still be treated as credential
material in backups.

Recovery codes are issued at enrollment and returned again only by
`regenerate_recovery_codes`. Regeneration revokes the previous set. Recovery
codes work only for active enrollments. If every code is lost and the
authenticator is unavailable, the application must use an authenticated
administrative recovery path; this crate provides no bypass. Key rotation and
rewrapping do not change recovery-code digests.

## Security boundaries

- **Authorization and rate limiting are caller responsibilities.** The crate
  verifies codes but does not authenticate HTTP requests, enforce CSRF
  protection, throttle attempts, lock accounts, or create sessions. Especially
  protect `confirm`, `recover`, `regenerate_recovery_codes`, `disable`, and
  `rewrap_secret` endpoints.
- **Comparison and replay state are atomic per store contract.** The service
  uses constant-time comparisons for submitted TOTP and recovery codes and
  optimistic concurrency for state changes. A custom store that does not
  implement `compare_and_swap` atomically weakens that guarantee.
- **Errors are safe.** `TotpError` messages never include codes, secrets, keys,
  key identifiers, URIs, or recovery codes. They do distinguish missing,
  pending, active, replayed, invalid, unknown-key, and retired-key states; do
  not expose these distinctions to unauthenticated callers.
- **Key metadata is not key material.** Key identifiers and key states are
  intentionally exposed for operational visibility. Raw 32-byte keys are
  caller-managed, redacted from `Debug`, and never persisted in the TOTP store.
- **The injected clock must be trustworthy.** `SystemClock` is the default.
  Verification accepts at most `skew` steps before and after the current step;
  a larger skew widens the replay-attempt window. Replaying a previously
  accepted counter is rejected even inside the skew window.
- **TOTP has inherent phishing limits.** Users can be tricked into entering a
  code on an attacker-controlled site. This crate is not a phishing-resistant
  authenticator and does not replace WebAuthn/passkeys where those are
  required.
- **No secret display after enrollment.** Provisioning URIs, manual-entry
  secrets, and plaintext recovery codes are not recoverable from the store.
  Callers must deliver them once. Only hashed recovery codes and encrypted
  secrets are retained.

## Limits

- No built-in rate limiting, account lockout, audit log, or session issuance.
- `MemoryTotpStore` is process-local. `SqlxTotpStore` is persistent and shared,
  but it uses a fixed schema with additive setup helpers rather than a general
  migration framework.
- No zeroization of in-memory key or plaintext buffers, no key-derivation
  helper, and no bulk rewrap listing API.
- No recovery-code regeneration on confirmation; codes are issued at
  enrollment and changed only by explicit regeneration.
- TOTP periods are whole seconds; time is taken from the injected clock.

## Verification

The test suite covers RFC 4226 HOTP vectors, RFC 6238 vectors for SHA-1,
SHA-256, and SHA-512, base32 vectors, provisioning URI rendering, enrollment
and confirmation, skew-window verification, replay and concurrent-use
protection, recovery-code normalization and single use, regeneration/revocation,
AES-256-GCM round-trip and tamper detection, ciphertext/user binding, and
redacted `Debug` output. Key-management tests cover single-key compatibility,
multiple key versions, activation/rotation, explicit and verification-time
rewrap, legacy unversioned rows, missing/retired/duplicate key errors, and safe
key metadata. With the `sqlite` feature, SQLx tests cover the fixed-table round
trip, duplicate insert, stale and matching compare-and-swap, delete,
encrypted-secret/recovery-digest storage, key-id round trips, additive setup
and migration of a 1.0 table, all algorithms, and the service's
enroll/confirm/verify/recover/regenerate/disable and rotation flows.
PostgreSQL and MySQL are compile-checked with their driver features and have
env-gated round-trip tests; live database tests for those drivers are not part
of the crate's default test run.

```sh
cargo test -p keldstone-auth-totp
cargo test -p keldstone-auth-totp --features sqlx,sqlite
cargo check -p keldstone-auth-totp --features postgres
cargo check -p keldstone-auth-totp --features mysql
cargo clippy -p keldstone-auth-totp --all-targets --features sqlx,sqlite -- -D warnings
cargo fmt -p keldstone-auth-totp -- --check
```
