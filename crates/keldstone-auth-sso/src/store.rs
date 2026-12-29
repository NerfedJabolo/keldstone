//! SSO connection and pending-login persistence.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::error::{SsoError, SsoResult};
use crate::model::{PendingSsoLogin, SsoConnectionRecord};
use crate::util::connection_config_key;

/// A boxed SSO-store future.
pub type SsoStoreFuture<'a, T> = Pin<Box<dyn Future<Output = SsoResult<T>> + Send + 'a>>;

/// Persistence for per-organization OIDC connections.
///
/// Stores persist only encrypted client secrets. They enforce the connection
/// id and organization/issuer/client-id uniqueness constraints. The service
/// validates fields and policy before calling these methods; the store is the
/// final arbiter of uniqueness races.
pub trait SsoConnectionStore: Send + Sync + 'static {
    /// Insert a new connection record.
    ///
    /// Returns a conflict error when the id already exists or another
    /// connection in the same organization has the same issuer URL and client
    /// id.
    fn create_connection<'a>(&'a self, record: SsoConnectionRecord) -> SsoStoreFuture<'a, ()>;

    /// Find one connection record by id.
    fn find_connection<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> SsoStoreFuture<'a, Option<SsoConnectionRecord>>;

    /// List every connection in an organization, ordered deterministically.
    fn list_connections<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> SsoStoreFuture<'a, Vec<SsoConnectionRecord>>;

    /// List every enabled connection across all organizations.
    ///
    /// Used by email-domain discovery. Stores should return a deterministic
    /// order; the service reports ambiguity when more than one matches.
    fn list_enabled_connections<'a>(&'a self) -> SsoStoreFuture<'a, Vec<SsoConnectionRecord>>;

    /// Replace an existing connection record.
    ///
    /// Returns `false` when no connection with the record's id exists. A
    /// uniqueness conflict with another connection returns an error.
    fn update_connection<'a>(&'a self, record: SsoConnectionRecord) -> SsoStoreFuture<'a, bool>;

    /// Delete a connection owned by an organization.
    ///
    /// Returns `false` when the id does not exist in that organization.
    fn delete_connection<'a>(
        &'a self,
        organization_id: &'a str,
        connection_id: &'a str,
    ) -> SsoStoreFuture<'a, bool>;
}

/// Persistence for one-time pending SSO logins.
///
/// Implementations key records by the SHA-256 digest of the raw state value
/// and never see the raw state. `consume_pending` must be atomic and
/// single-use: repeated or concurrent calls for the same digest must yield at
/// most one record. Implementations also enforce `expires_at` against the
/// supplied service-clock timestamp.
///
/// The record's sealed secret is ciphertext; stores treat it as opaque data.
pub trait SsoPendingStore: Send + Sync + 'static {
    /// Persist a pending login and purge records expired at `now`.
    ///
    /// The digest must be unique. Implementations with bounded capacity return
    /// a conflict error rather than evicting live records.
    fn insert_pending<'a>(
        &'a self,
        state_hash: &'a str,
        pending: PendingSsoLogin,
        now: u64,
    ) -> SsoStoreFuture<'a, ()>;

    /// Atomically consume one unexpired pending login.
    ///
    /// An expired record is removed and returns `None`. A missing record also
    /// returns `None`. Implementations must not return a record twice.
    fn consume_pending<'a>(
        &'a self,
        state_hash: &'a str,
        now: u64,
    ) -> SsoStoreFuture<'a, Option<PendingSsoLogin>>;
}

/// Combined connection and pending-login persistence used by the service.
pub trait SsoStore: SsoConnectionStore + SsoPendingStore {}

impl<T> SsoStore for T where T: SsoConnectionStore + SsoPendingStore {}

/// Default maximum number of connections retained by [`MemorySsoStore`].
pub const DEFAULT_CONNECTION_CAPACITY: usize = 10_000;
/// Default maximum number of pending logins retained by [`MemorySsoStore`].
pub const DEFAULT_PENDING_CAPACITY: usize = 10_000;
const MAX_MEMORY_CAPACITY: usize = 100_000;

/// Bounded in-memory SSO store for tests and single-process applications.
///
/// The store is cloneable and shared through an `Arc` internally. It caps both
/// connections and pending logins; expired pending logins are purged before
/// capacity checks on new inserts. Reaching capacity returns a conflict error
/// and never silently evicts a live connection or pending login.
#[derive(Clone)]
pub struct MemorySsoStore {
    state: Arc<Mutex<MemoryState>>,
}

struct MemoryState {
    connections: HashMap<String, SsoConnectionRecord>,
    pending: HashMap<String, PendingSsoLogin>,
    connection_capacity: usize,
    pending_capacity: usize,
}

impl Default for MemorySsoStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemorySsoStore {
    /// Create an empty store with the default bounded capacities.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CONNECTION_CAPACITY, DEFAULT_PENDING_CAPACITY)
    }

    /// Create an empty store with explicit capacities.
    ///
    /// Each capacity is clamped to `1..=100_000`. Use the SQLx store for
    /// multi-process deployments.
    pub fn with_capacity(connection_capacity: usize, pending_capacity: usize) -> Self {
        Self {
            state: Arc::new(Mutex::new(MemoryState {
                connections: HashMap::new(),
                pending: HashMap::new(),
                connection_capacity: connection_capacity.clamp(1, MAX_MEMORY_CAPACITY),
                pending_capacity: pending_capacity.clamp(1, MAX_MEMORY_CAPACITY),
            })),
        }
    }

    /// The configured connection capacity.
    pub fn connection_capacity(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.connection_capacity)
            .unwrap_or(0)
    }

    /// The configured pending-login capacity.
    pub fn pending_capacity(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.pending_capacity)
            .unwrap_or(0)
    }
}

fn store_unavailable() -> SsoError {
    SsoError::internal("SSO store unavailable")
}

fn duplicate_connection() -> SsoError {
    SsoError::conflict("SSO connection already exists")
}

fn record_config_key(record: &SsoConnectionRecord) -> String {
    connection_config_key(
        &record.connection.organization_id,
        &record.connection.issuer_url,
        &record.connection.client_id,
    )
}

impl SsoConnectionStore for MemorySsoStore {
    fn create_connection<'a>(&'a self, record: SsoConnectionRecord) -> SsoStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if state.connections.len() >= state.connection_capacity {
                return Err(SsoError::conflict("SSO connection capacity reached"));
            }
            let config_key = record_config_key(&record);
            if state.connections.contains_key(&record.connection.id)
                || state
                    .connections
                    .values()
                    .any(|existing| record_config_key(existing) == config_key)
            {
                return Err(duplicate_connection());
            }
            state
                .connections
                .insert(record.connection.id.clone(), record);
            Ok(())
        })
    }

    fn find_connection<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> SsoStoreFuture<'a, Option<SsoConnectionRecord>> {
        Box::pin(async move {
            Ok(self
                .state
                .lock()
                .map_err(|_| store_unavailable())?
                .connections
                .get(connection_id)
                .cloned())
        })
    }

    fn list_connections<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> SsoStoreFuture<'a, Vec<SsoConnectionRecord>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| store_unavailable())?;
            let mut records = state
                .connections
                .values()
                .filter(|record| record.connection.organization_id == organization_id)
                .cloned()
                .collect::<Vec<_>>();
            sort_records(&mut records);
            Ok(records)
        })
    }

    fn list_enabled_connections<'a>(&'a self) -> SsoStoreFuture<'a, Vec<SsoConnectionRecord>> {
        Box::pin(async move {
            let state = self.state.lock().map_err(|_| store_unavailable())?;
            let mut records = state
                .connections
                .values()
                .filter(|record| record.connection.enabled)
                .cloned()
                .collect::<Vec<_>>();
            sort_records(&mut records);
            Ok(records)
        })
    }

    fn update_connection<'a>(&'a self, record: SsoConnectionRecord) -> SsoStoreFuture<'a, bool> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let Some(existing) = state.connections.get(&record.connection.id) else {
                return Ok(false);
            };
            if existing.connection.organization_id != record.connection.organization_id {
                return Ok(false);
            }
            let config_key = record_config_key(&record);
            if state.connections.values().any(|other| {
                other.connection.id != record.connection.id
                    && record_config_key(other) == config_key
            }) {
                return Err(duplicate_connection());
            }
            state
                .connections
                .insert(record.connection.id.clone(), record);
            Ok(true)
        })
    }

    fn delete_connection<'a>(
        &'a self,
        organization_id: &'a str,
        connection_id: &'a str,
    ) -> SsoStoreFuture<'a, bool> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let matches = state
                .connections
                .get(connection_id)
                .is_some_and(|record| record.connection.organization_id == organization_id);
            if matches {
                state.connections.remove(connection_id);
            }
            Ok(matches)
        })
    }
}

impl SsoPendingStore for MemorySsoStore {
    fn insert_pending<'a>(
        &'a self,
        state_hash: &'a str,
        pending: PendingSsoLogin,
        now: u64,
    ) -> SsoStoreFuture<'a, ()> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            state.pending.retain(|_, record| record.expires_at > now);
            if state.pending.len() >= state.pending_capacity {
                return Err(SsoError::conflict("too many pending SSO logins"));
            }
            if state.pending.contains_key(state_hash) {
                return Err(SsoError::conflict("SSO login state already exists"));
            }
            state.pending.insert(state_hash.to_owned(), pending);
            Ok(())
        })
    }

    fn consume_pending<'a>(
        &'a self,
        state_hash: &'a str,
        now: u64,
    ) -> SsoStoreFuture<'a, Option<PendingSsoLogin>> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let Some(pending) = state.pending.remove(state_hash) else {
                return Ok(None);
            };
            if pending.expires_at <= now {
                return Ok(None);
            }
            Ok(Some(pending))
        })
    }
}

pub(crate) fn sort_records(records: &mut [SsoConnectionRecord]) {
    records.sort_by(|left, right| {
        left.connection
            .created_at
            .cmp(&right.connection.created_at)
            .then_with(|| left.connection.id.cmp(&right.connection.id))
    });
}
