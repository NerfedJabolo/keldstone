//! SAML connection, pending-login, and assertion-replay persistence.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::error::{SamlError, SamlResult};
use crate::limits::{MAX_ASSERTION_ID_LEN, MAX_METADATA_BYTES, MAX_REQUEST_ID_LEN};
use crate::model::{PendingSamlLogin, SamlConnectionRecord};

/// A boxed SAML-store future.
pub type SamlStoreFuture<'a, T> = Pin<Box<dyn Future<Output = SamlResult<T>> + Send + 'a>>;

/// Persistence for per-organization SAML connections.
///
/// Stores enforce connection-id uniqueness. The service validates configuration
/// and policy before calling these methods; the store is the final arbiter of
/// id uniqueness races. The complete validated IdP metadata XML is persisted
/// verbatim and must not exceed [`MAX_METADATA_BYTES`].
pub trait SamlConnectionStore: Send + Sync + 'static {
    /// Insert a new connection record.
    ///
    /// Returns a conflict error when the id already exists.
    fn create_connection<'a>(&'a self, record: SamlConnectionRecord) -> SamlStoreFuture<'a, ()>;

    /// Find one connection record by id.
    fn find_connection<'a>(
        &'a self,
        connection_id: &'a str,
    ) -> SamlStoreFuture<'a, Option<SamlConnectionRecord>>;

    /// List every connection in an organization, ordered deterministically.
    fn list_connections<'a>(
        &'a self,
        organization_id: &'a str,
    ) -> SamlStoreFuture<'a, Vec<SamlConnectionRecord>>;

    /// Replace an existing connection record.
    ///
    /// Returns `false` when no connection with the record's id exists in the
    /// record's organization.
    fn update_connection<'a>(&'a self, record: SamlConnectionRecord) -> SamlStoreFuture<'a, bool>;

    /// Delete a connection owned by an organization.
    ///
    /// Returns `false` when the id does not exist in that organization.
    fn delete_connection<'a>(
        &'a self,
        organization_id: &'a str,
        connection_id: &'a str,
    ) -> SamlStoreFuture<'a, bool>;
}

/// Persistence for one-time pending SAML logins.
///
/// Implementations key records by the SHA-256 digest of the raw RelayState
/// value and never see the raw state. `consume_pending` must be atomic and
/// single-use: repeated or concurrent calls for the same digest must yield at
/// most one record. Implementations also enforce `expires_at` against the
/// supplied service-clock timestamp.
pub trait SamlPendingStore: Send + Sync + 'static {
    /// Persist a pending login and purge records expired at `now`.
    ///
    /// The digest must be unique. Implementations with bounded capacity return
    /// a conflict error rather than evicting live records. `request_id` is
    /// bounded by [`MAX_REQUEST_ID_LEN`].
    fn insert_pending<'a>(
        &'a self,
        state_hash: &'a str,
        pending: PendingSamlLogin,
        now: u64,
    ) -> SamlStoreFuture<'a, ()>;

    /// Atomically consume one unexpired pending login.
    ///
    /// An expired record is removed and returns `None`. A missing record also
    /// returns `None`. Implementations must not return a record twice.
    fn consume_pending<'a>(
        &'a self,
        state_hash: &'a str,
        now: u64,
    ) -> SamlStoreFuture<'a, Option<PendingSamlLogin>>;
}

/// Persistence for accepted SAML assertion ids.
///
/// A verified assertion id must be recorded atomically and rejected if it was
/// already present. Records are retained until at least the assertion's
/// `replay_until` instant (inclusive of that instant). Stores must not evict
/// unexpired records silently.
pub trait SamlReplayStore: Send + Sync + 'static {
    /// Atomically record an accepted assertion id until `expires_at`.
    ///
    /// Expired entries are purged first. Returns `true` when the id was newly
    /// recorded and `false` when an unexpired copy already exists. Bounded
    /// in-memory stores return a conflict error instead of evicting live
    /// entries once capacity is reached.
    fn record_assertion<'a>(
        &'a self,
        assertion_id: &'a str,
        expires_at: u64,
        now: u64,
    ) -> SamlStoreFuture<'a, bool>;

    /// Remove replay entries expired at `now` and return the number removed.
    fn cleanup_replay<'a>(&'a self, now: u64) -> SamlStoreFuture<'a, usize>;
}

/// Combined connection, pending-login, and assertion-replay persistence.
pub trait SamlStore: SamlConnectionStore + SamlPendingStore + SamlReplayStore {}

impl<T> SamlStore for T where T: SamlConnectionStore + SamlPendingStore + SamlReplayStore {}

/// Default maximum number of connections retained by [`MemorySamlStore`].
pub const DEFAULT_CONNECTION_CAPACITY: usize = 10_000;
/// Default maximum number of pending logins retained by [`MemorySamlStore`].
pub const DEFAULT_PENDING_CAPACITY: usize = 10_000;
/// Default maximum number of replay entries retained by [`MemorySamlStore`].
pub const DEFAULT_REPLAY_CAPACITY: usize = 100_000;
const MAX_MEMORY_CAPACITY: usize = 100_000;

/// Bounded in-memory SAML store for tests and single-process applications.
///
/// The store is cloneable and shared through an `Arc` internally. It caps
/// connections, pending logins, and accepted assertion ids. Expired pending and
/// replay records are purged before capacity checks on new inserts. Reaching a
/// capacity returns a conflict error and never silently evicts a live record.
///
/// This store is single-process only. Use the `sqlx` feature for multi-instance
/// deployments where start and ACS requests may reach different processes.
#[derive(Clone)]
pub struct MemorySamlStore {
    state: Arc<Mutex<MemoryState>>,
}

struct MemoryState {
    connections: HashMap<String, SamlConnectionRecord>,
    pending: HashMap<String, PendingSamlLogin>,
    replay: HashMap<String, u64>,
    connection_capacity: usize,
    pending_capacity: usize,
    replay_capacity: usize,
}

impl Default for MemorySamlStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemorySamlStore {
    /// Create an empty store with the default bounded capacities.
    pub fn new() -> Self {
        Self::with_capacity(
            DEFAULT_CONNECTION_CAPACITY,
            DEFAULT_PENDING_CAPACITY,
            DEFAULT_REPLAY_CAPACITY,
        )
    }

    /// Create an empty store with explicit capacities.
    ///
    /// Each capacity is clamped to `1..=100_000`. Use the SQLx store for
    /// multi-process deployments.
    pub fn with_capacity(
        connection_capacity: usize,
        pending_capacity: usize,
        replay_capacity: usize,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(MemoryState {
                connections: HashMap::new(),
                pending: HashMap::new(),
                replay: HashMap::new(),
                connection_capacity: connection_capacity.clamp(1, MAX_MEMORY_CAPACITY),
                pending_capacity: pending_capacity.clamp(1, MAX_MEMORY_CAPACITY),
                replay_capacity: replay_capacity.clamp(1, MAX_MEMORY_CAPACITY),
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

    /// The configured replay-entry capacity.
    pub fn replay_capacity(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.replay_capacity)
            .unwrap_or(0)
    }
}

fn store_unavailable() -> SamlError {
    SamlError::internal("SAML store unavailable")
}

fn duplicate_connection() -> SamlError {
    SamlError::conflict("SAML connection already exists")
}

fn validate_metadata_size(record: &SamlConnectionRecord) -> SamlResult<()> {
    if record.idp_metadata_xml.len() > MAX_METADATA_BYTES {
        return Err(SamlError::invalid_input("IdP metadata is too large"));
    }
    Ok(())
}

impl SamlConnectionStore for MemorySamlStore {
    fn create_connection<'a>(&'a self, record: SamlConnectionRecord) -> SamlStoreFuture<'a, ()> {
        Box::pin(async move {
            validate_metadata_size(&record)?;
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            if state.connections.len() >= state.connection_capacity {
                return Err(SamlError::conflict("SAML connection capacity reached"));
            }
            if state.connections.contains_key(&record.connection.id) {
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
    ) -> SamlStoreFuture<'a, Option<SamlConnectionRecord>> {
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
    ) -> SamlStoreFuture<'a, Vec<SamlConnectionRecord>> {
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

    fn update_connection<'a>(&'a self, record: SamlConnectionRecord) -> SamlStoreFuture<'a, bool> {
        Box::pin(async move {
            validate_metadata_size(&record)?;
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let Some(existing) = state.connections.get(&record.connection.id) else {
                return Ok(false);
            };
            if existing.connection.organization_id != record.connection.organization_id {
                return Ok(false);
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
    ) -> SamlStoreFuture<'a, bool> {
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

impl SamlPendingStore for MemorySamlStore {
    fn insert_pending<'a>(
        &'a self,
        state_hash: &'a str,
        pending: PendingSamlLogin,
        now: u64,
    ) -> SamlStoreFuture<'a, ()> {
        Box::pin(async move {
            if pending.request_id.is_empty() || pending.request_id.len() > MAX_REQUEST_ID_LEN {
                return Err(SamlError::invalid_input(
                    "SAML pending request id is invalid",
                ));
            }
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            state.pending.retain(|_, record| record.expires_at > now);
            if state.pending.len() >= state.pending_capacity {
                return Err(SamlError::conflict("too many pending SAML logins"));
            }
            if state.pending.contains_key(state_hash) {
                return Err(SamlError::conflict("SAML login state already exists"));
            }
            state.pending.insert(state_hash.to_owned(), pending);
            Ok(())
        })
    }

    fn consume_pending<'a>(
        &'a self,
        state_hash: &'a str,
        now: u64,
    ) -> SamlStoreFuture<'a, Option<PendingSamlLogin>> {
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

impl SamlReplayStore for MemorySamlStore {
    fn record_assertion<'a>(
        &'a self,
        assertion_id: &'a str,
        expires_at: u64,
        now: u64,
    ) -> SamlStoreFuture<'a, bool> {
        Box::pin(async move {
            if assertion_id.is_empty()
                || assertion_id.len() > MAX_ASSERTION_ID_LEN
                || assertion_id.chars().any(char::is_control)
            {
                return Err(SamlError::invalid_input("SAML assertion id is invalid"));
            }
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            state.replay.retain(|_, expiry| *expiry > now);
            if state.replay.contains_key(assertion_id) {
                return Ok(false);
            }
            if state.replay.len() >= state.replay_capacity {
                return Err(SamlError::conflict("SAML replay capacity reached"));
            }
            state.replay.insert(assertion_id.to_owned(), expires_at);
            Ok(true)
        })
    }

    fn cleanup_replay<'a>(&'a self, now: u64) -> SamlStoreFuture<'a, usize> {
        Box::pin(async move {
            let mut state = self.state.lock().map_err(|_| store_unavailable())?;
            let before = state.replay.len();
            state.replay.retain(|_, expiry| *expiry > now);
            Ok(before - state.replay.len())
        })
    }
}

pub(crate) fn sort_records(records: &mut [SamlConnectionRecord]) {
    records.sort_by(|left, right| {
        left.connection
            .created_at
            .cmp(&right.connection.created_at)
            .then_with(|| left.connection.id.cmp(&right.connection.id))
    });
}
