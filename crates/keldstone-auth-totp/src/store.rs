use crate::cipher::EncryptedSecret;
use crate::error::{TotpError, TotpResult};
use crate::totp::TotpParameters;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

/// Boxed future returned by a TOTP store.
pub type TotpStoreFuture<'a, T> = Pin<Box<dyn Future<Output = TotpResult<T>> + Send + 'a>>;

/// Lifecycle state of a TOTP enrollment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TotpStatus {
    /// Enrollment has been created but not confirmed with a valid code.
    Pending,
    /// Enrollment has been confirmed and can verify codes or use recovery codes.
    Active,
}

/// Stored enrollment data.
///
/// The TOTP secret is always encrypted. `recovery_code_hashes` holds base64url
/// SHA-256 digests, never plaintext recovery codes. The encryption key
/// identifier is stored inside [`TotpRecord::secret`]. Debug output redacts the
/// encrypted secret and recovery digests.
#[derive(Clone, PartialEq, Eq)]
pub struct TotpRecord {
    /// Owner of the enrollment.
    pub user_id: String,
    /// Authenticated ciphertext and nonce for the TOTP secret.
    pub secret: EncryptedSecret,
    /// TOTP parameters used for this enrollment.
    pub parameters: TotpParameters,
    /// Enrollment lifecycle state.
    pub status: TotpStatus,
    /// Highest accepted time-step counter, used to prevent replay.
    pub last_used_counter: Option<u64>,
    /// SHA-256/base64url digests of unused recovery codes.
    pub recovery_code_hashes: Vec<String>,
    /// Enrollment creation time as Unix seconds.
    pub created_at: u64,
    /// Confirmation time as Unix seconds.
    pub confirmed_at: Option<u64>,
    /// Optimistic-concurrency revision; stores compare this value during updates.
    pub revision: u64,
}

impl fmt::Debug for TotpRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TotpRecord")
            .field("user_id", &self.user_id)
            .field(
                "secret",
                &format_args!("<encrypted; {} bytes>", self.secret.ciphertext.len()),
            )
            .field("key_id", &self.secret.key_id())
            .field("parameters", &self.parameters)
            .field("status", &self.status)
            .field("last_used_counter", &self.last_used_counter)
            .field(
                "recovery_code_hashes",
                &format_args!("<redacted; {} hashes>", self.recovery_code_hashes.len()),
            )
            .field("created_at", &self.created_at)
            .field("confirmed_at", &self.confirmed_at)
            .field("revision", &self.revision)
            .finish()
    }
}

/// Application-owned persistence for TOTP enrollments.
///
/// The service never stores plaintext secrets or recovery codes. Implementers
/// should persist every field of [`TotpRecord`] and must implement
/// [`TotpStore::compare_and_swap`] atomically so a code or recovery code cannot
/// be accepted twice under concurrency.
pub trait TotpStore: Send + Sync + 'static {
    /// Insert a new enrollment if the user does not already have one.
    ///
    /// Returns `false` without changing state when an enrollment already exists.
    fn insert<'a>(&'a self, record: TotpRecord) -> TotpStoreFuture<'a, bool>;

    /// Load the enrollment for a user.
    fn get<'a>(&'a self, user_id: &'a str) -> TotpStoreFuture<'a, Option<TotpRecord>>;

    /// Atomically replace an enrollment only when its stored revision matches
    /// `expected_revision`.
    ///
    /// The replacement record carries its incremented revision. Returns `false`
    /// if the record no longer exists or its revision changed.
    fn compare_and_swap<'a>(
        &'a self,
        record: TotpRecord,
        expected_revision: u64,
    ) -> TotpStoreFuture<'a, bool>;

    /// Delete an enrollment, returning whether one existed.
    fn delete<'a>(&'a self, user_id: &'a str) -> TotpStoreFuture<'a, bool>;
}

/// In-memory TOTP store for tests and single-process applications.
///
/// Records contain only encrypted secrets and recovery-code digests. This store
/// does not persist across restarts and does not share replay state between
/// processes; production deployments need a shared implementation of
/// [`TotpStore`].
#[derive(Clone, Default)]
pub struct MemoryTotpStore {
    records: Arc<Mutex<HashMap<String, TotpRecord>>>,
}

impl MemoryTotpStore {
    /// Create an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl TotpStore for MemoryTotpStore {
    fn insert<'a>(&'a self, record: TotpRecord) -> TotpStoreFuture<'a, bool> {
        Box::pin(async move {
            let mut records = self.records.lock().map_err(|_| TotpError::Store)?;
            match records.entry(record.user_id.clone()) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(record);
                    Ok(true)
                }
                std::collections::hash_map::Entry::Occupied(_) => Ok(false),
            }
        })
    }

    fn get<'a>(&'a self, user_id: &'a str) -> TotpStoreFuture<'a, Option<TotpRecord>> {
        Box::pin(async move {
            Ok(self
                .records
                .lock()
                .map_err(|_| TotpError::Store)?
                .get(user_id)
                .cloned())
        })
    }

    fn compare_and_swap<'a>(
        &'a self,
        record: TotpRecord,
        expected_revision: u64,
    ) -> TotpStoreFuture<'a, bool> {
        Box::pin(async move {
            let mut records = self.records.lock().map_err(|_| TotpError::Store)?;
            let Some(existing) = records.get(&record.user_id) else {
                return Ok(false);
            };
            if existing.revision != expected_revision {
                return Ok(false);
            }
            records.insert(record.user_id.clone(), record);
            Ok(true)
        })
    }

    fn delete<'a>(&'a self, user_id: &'a str) -> TotpStoreFuture<'a, bool> {
        Box::pin(async move {
            Ok(self
                .records
                .lock()
                .map_err(|_| TotpError::Store)?
                .remove(user_id)
                .is_some())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(user_id: &str, revision: u64) -> TotpRecord {
        TotpRecord {
            user_id: user_id.to_owned(),
            secret: EncryptedSecret::with_key_id(
                crate::keyring::TotpKeyId::new("v1").expect("key id"),
                vec![1, 2, 3],
                [4; 12],
            ),
            parameters: TotpParameters::default(),
            status: TotpStatus::Pending,
            last_used_counter: None,
            recovery_code_hashes: vec!["recovery-digest-value".to_owned()],
            created_at: 10,
            confirmed_at: None,
            revision,
        }
    }

    #[tokio::test]
    async fn inserts_once_and_reads_back() {
        let store = MemoryTotpStore::new();
        assert!(store.insert(record("alice", 0)).await.expect("insert"));
        assert!(!store.insert(record("alice", 0)).await.expect("duplicate"));

        let stored = store.get("alice").await.expect("get").expect("record");
        assert_eq!(stored.user_id, "alice");
        assert_eq!(stored.status, TotpStatus::Pending);
        assert!(store.get("bob").await.expect("get").is_none());
    }

    #[tokio::test]
    async fn compare_and_swap_checks_revision() {
        let store = MemoryTotpStore::new();
        store.insert(record("alice", 0)).await.expect("insert");

        let mut updated = record("alice", 1);
        updated.status = TotpStatus::Active;
        assert!(
            !store
                .compare_and_swap(updated.clone(), 99)
                .await
                .expect("stale revision")
        );
        assert!(
            store
                .compare_and_swap(updated, 0)
                .await
                .expect("matching revision")
        );

        let stored = store.get("alice").await.expect("get").expect("record");
        assert_eq!(stored.status, TotpStatus::Active);
        assert_eq!(stored.revision, 1);

        assert!(
            !store
                .compare_and_swap(record("alice", 2), 0)
                .await
                .expect("old revision after update")
        );
        assert!(
            store
                .compare_and_swap(record("alice", 2), 1)
                .await
                .expect("second update")
        );
    }

    #[tokio::test]
    async fn compare_and_swap_does_not_insert_missing_records() {
        let store = MemoryTotpStore::new();
        assert!(
            !store
                .compare_and_swap(record("missing", 1), 0)
                .await
                .expect("missing")
        );
        assert!(store.get("missing").await.expect("get").is_none());
    }

    #[tokio::test]
    async fn delete_removes_records() {
        let store = MemoryTotpStore::new();
        store.insert(record("alice", 0)).await.expect("insert");
        assert!(store.delete("alice").await.expect("delete"));
        assert!(!store.delete("alice").await.expect("delete again"));
        assert!(store.get("alice").await.expect("get").is_none());
    }

    #[test]
    fn debug_redacts_encrypted_secret_and_recovery_hashes() {
        let record = record("alice", 0);
        let debug = format!("{record:?}");
        assert!(debug.contains(&format!(
            "<encrypted; {} bytes>",
            record.secret.ciphertext.len()
        )));
        assert!(debug.contains("<redacted; 1 hashes>"));
        assert!(debug.contains("v1"));
        assert!(!debug.contains("[1, 2, 3]"));
        assert!(!debug.contains("recovery-digest-value"));
    }
}
