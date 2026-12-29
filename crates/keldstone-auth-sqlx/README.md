# keldstone-auth-sqlx

Fixed-schema SQLx-backed auth stores for `keldstone-auth-session`. The generic
`SqlxAuthStore` and setup helpers work with SQLite, PostgreSQL, and MySQL
through the workspace SQLx 0.9 family.

Feature flags select the SQLx driver (`sqlite`, `postgres`, `mysql`). The
optional `api-keys` feature adds API-key storage, and `lockout` adds per-account
login-lockout storage for `keldstone-auth-session`'s lockout support.

## Login lockout store

```rust
use keldstone_auth_session::{AuthService, LoginThrottleConfig};
use keldstone_auth_sqlx::{SqlxLoginLockoutStore, setup_lockout_sqlite};

setup_lockout_sqlite(&pool).await?; // also created by setup_sqlite with `lockout`
let service = AuthService::new(SqlxAuthStore::new(pool.clone()))
    .with_login_throttle(
        SqlxLoginLockoutStore::new(pool),
        LoginThrottleConfig::default(),
    );
```

The `lockout` feature creates the fixed `keldstone_auth_lockouts` table with
`account_key`, `failures`, `window_started_at`, and `locked_until` columns.
`setup`, `setup_sqlite`, `setup_postgres`, and `setup_mysql` include the table
when the feature is enabled, and `setup_lockout` plus driver-specific helpers
create it independently. The generic `SqlxLoginLockoutStore` implements
`LoginLockoutStore`; account keys arrive as opaque SHA-256 hashes.

The SQLx store uses delete-and-insert rather than a dialect-specific upsert.
Concurrent attempts for the same account may race, with the last write
winning; use a single shared database for multi-instance deployments.

## Validation

```sh
cargo test -p keldstone-auth-sqlx --features sqlite,lockout
cargo clippy -p keldstone-auth-sqlx --all-targets --features sqlite,lockout -- -D warnings
```
