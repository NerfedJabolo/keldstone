# keldstone-auth-password

Argon2id password hashing and verification for Keldstone authentication. Hashes
are PHC strings with unique random salts, and the async helpers run password
work on Tokio's blocking pool.

This is the hashing primitive used by `keldstone-auth-session`; it does not
define a password policy, account lookup, throttling, or breach checking.

## Cargo features

None.

## Quick start

```rust
use keldstone_auth_password::PasswordHasher;

async fn example() -> Result<(), keldstone_auth_password::PasswordError> {
    let hasher = PasswordHasher::new();
    let hash = hasher.hash("correct horse battery staple").await?;

    assert!(hasher
        .verify("correct horse battery staple", hash.clone())
        .await?);
    assert!(!hasher.verify("wrong password", hash.clone()).await?);

    if hasher.needs_rehash(&hash) {
        let replacement = hasher.hash("correct horse battery staple").await?;
        // Verify the old hash, then persist `replacement`.
        let _ = replacement;
    }
    Ok(())
}
```

`PasswordHasher::new()` uses the OWASP baseline Argon2id parameters: 19 MiB
memory, 2 iterations, and 1 lane. `PasswordHasher::with_params(memory_kib,
iterations, parallelism)` builds a custom hasher and rejects invalid
parameters with `PasswordError::InvalidParameters`.

## API

- `hash` / `hash_sync` — produce a `$argon2id$` PHC string.
- `verify` / `verify_sync` — check a password against a PHC hash. A wrong
  password or a malformed stored hash returns `Ok(false)`, not an error.
- `needs_rehash` — compare a stored hash's algorithm, version, and parameters
  with the hasher. Malformed hashes return `true`.
- `MAX_PASSWORD_BYTES` — the 1,024-byte input limit enforced by hashing and
  verification.
- `PasswordError` — `InvalidParameters`, `PasswordTooLong`, `Hash`, and
  `TaskJoin`.

The async methods take owned values so the blocking task can zeroize its
password copy after use. `hash_sync`/`verify_sync` operate on the caller's
buffer and are intended for non-async code or callers that manage their own
blocking executor.

## Guarantees and limits

- Passwords longer than `MAX_PASSWORD_BYTES` are rejected before hashing.
  Malformed PHC hashes fail verification safely rather than panicking.
- The async helpers use `spawn_blocking` and return `TaskJoin` if the worker
  fails. Do not run hashing directly on a Tokio worker thread.
- Hash and verification errors are bounded, safe messages. The crate never
  logs passwords or hashes; applications must not log them either.
- There is no password-strength policy, known-breach check, pepper, password
  history, rate limiting, or lockout. Use `keldstone-auth-session`'s login
  throttling/lockout and your application's policy layer for those concerns.
- The crate is not a store. Persist only the PHC string, not plaintext, and
  rehash after a successful login when `needs_rehash` is true.

## Documentation

- [Authentication companions](../../docs/integrations.md#authentication-companions).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- [`keldstone-auth-session`](../keldstone-auth-session/README.md) — login, lockout,
  and account lifecycle integration.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-auth-session`](../keldstone-auth-session) — uses this hasher for
  password accounts and step-up re-verification.
- [`keldstone-auth-jwt`](../keldstone-auth-jwt) and
  [`keldstone-authz-casbin`](../keldstone-authz-casbin) — token and policy
  authorization companions.
