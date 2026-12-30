//! Fenced distributed leases for Keldstone.
//!
//! A lease gives one holder temporary ownership of a named resource. This crate
//! implements try-acquire, renewal, release, expiry, and monotonically
//! increasing fencing tokens. It is a coordination primitive, not a workflow
//! engine, scheduler, or exactly-once delivery guarantee.
//!
//! # Fencing
//!
//! Every successful acquisition receives a fencing token greater than any
//! token previously issued for that name. Renewal extends the same holder and
//! keeps the token. Releasing or losing a lease and acquiring it again rotates
//! ownership and issues a higher token. Renewal and release require both the
//! current fencing token and a private owner credential, so expired or stale
//! handles cannot extend or clear a newer holder.
//!
//! Fencing only prevents stale writes when the resource being protected
//! records and checks the token. For example, a write can carry the lease
//! token and update a row only when the stored token is lower than the
//! incoming token. Callers must also stop work when renewal reports that the
//! lease was lost.
//!
//! [`Lease::is_current`] asks the backend whether this handle still matches the
//! active token without extending the lease. It is advisory: ownership can be
//! lost immediately afterwards, so protected writes still have to compare the
//! fencing token in the same transaction. Backend errors are returned rather
//! than treated as ownership; the check never fails open.
//!
//! # Bounds and safety
//!
//! Lease names are limited to 200 printable ASCII bytes, namespaces/prefixes to
//! 64 bytes, and TTLs to between one millisecond and 24 hours. Braces and
//! whitespace are rejected. Errors never include lease names, owner
//! credentials, URLs, or raw backend messages, and [`Lease`] debug output
//! omits the owner credential.
//!
//! # Backends
//!
//! - `memory` (default): bounded, process-local, deterministic with
//!   `keldstone_clock::ManualClock`, and not shared across processes.
//! - `redis`: `SET NX PX` keys with Lua compare-and-expire/release and a
//!   persistent prefix-scoped fencing counter.
//! - `postgres`: a lease table with server-clock expiry and a fencing-token
//!   sequence. The table is chosen over session advisory locks so operations
//!   use short-lived pool connections.
//!
//! See the crate README and backend documentation for durability, failover,
//! connection, and operational caveats. Renewal, release, and acquisition fail
//! closed when the backend cannot verify ownership or state.

#![warn(missing_docs)]

mod backend;
mod error;
mod manager;
#[cfg(feature = "memory")]
mod memory;
#[cfg(feature = "postgres")]
mod postgres;
#[cfg(feature = "redis")]
mod redis;
pub mod schema;
mod validation;

pub use backend::{LeaseBackend, LeaseFuture, LeaseStatus};
pub use error::{LeaseError, LeaseResult};
pub use manager::{Lease, LeaseManager};
pub use validation::{
    DEFAULT_NAMESPACE, MAX_LEASE_NAME_BYTES, MAX_NAMESPACE_BYTES, MAX_OWNER_BYTES, MAX_TTL,
};

#[cfg(feature = "memory")]
pub use memory::MemoryLeaseBackend;
#[cfg(feature = "postgres")]
pub use postgres::PostgresLeaseBackend;
#[cfg(feature = "redis")]
pub use redis::RedisLeaseBackend;
#[cfg(feature = "postgres")]
pub use schema::{
    POSTGRES_LEASE_SCHEMA_SQL, POSTGRES_LEASE_SEQUENCE_SQL, POSTGRES_LEASE_TABLE_SQL,
};

#[cfg(all(test, feature = "memory"))]
mod tests;
