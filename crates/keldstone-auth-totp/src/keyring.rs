//! Versioned encryption keys for TOTP secrets.
//!
//! A [`TotpKeyRing`] holds the active encryption key plus any older keys that
//! must remain available for decryption during a rotation grace period. Every
//! new ciphertext records the identifier of the key that produced it, so
//! decryption does not depend on the current active key.
//!
//! Key identifiers are public metadata, not key material. They should be
//! stable, unique strings such as `v1`, `v2`, or a secret-manager version.
//! Raw 32-byte keys are caller-managed and are never rendered by `Debug`.

use crate::cipher::{
    EncryptedSecret, TotpCipher, decrypt_secret, encrypt_secret, split_encrypted_secret,
};
use crate::error::{TotpError, TotpResult};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

/// Identifier used by [`TotpCipher::new`] for its single caller-provided key.
///
/// New ciphertext produced through the single-key [`TotpCipher`] API is tagged
/// with this identifier. Ciphertext written by Keldstone 1.0 has no identifier
/// and is handled as a legacy unversioned row.
pub const DEFAULT_KEY_ID: &str = "default";

/// Maximum byte length of a [`TotpKeyId`].
///
/// The bound matches the `VARCHAR(64)` SQLx column so every valid identifier
/// can be persisted without truncation.
pub const MAX_KEY_ID_LEN: usize = 64;

/// Identifier of an encryption key in a [`TotpKeyRing`].
///
/// Identifiers are version labels, not secrets. They are restricted to
/// 1-64 ASCII letters, digits, `-`, `_`, and `.` so they are safe to expose in
/// metadata and store in a database column.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TotpKeyId(String);

impl TotpKeyId {
    /// Validate and create a key identifier.
    ///
    /// Returns [`TotpError::InvalidKeyId`] for empty, overlong, or
    /// non-ASCII-alphanumeric identifiers.
    pub fn new(value: impl Into<String>) -> TotpResult<Self> {
        let value = value.into();
        if value.is_empty()
            || value.len() > MAX_KEY_ID_LEN
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(TotpError::InvalidKeyId);
        }
        Ok(Self(value))
    }

    /// Identifier used by the single-key [`TotpCipher`] compatibility path.
    pub fn default_key() -> Self {
        Self(DEFAULT_KEY_ID.to_owned())
    }

    /// Borrow the identifier as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TotpKeyId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Debug for TotpKeyId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("TotpKeyId").field(&self.0).finish()
    }
}

impl AsRef<str> for TotpKeyId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for TotpKeyId {
    type Err = TotpError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl TryFrom<&str> for TotpKeyId {
    type Error = TotpError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<String> for TotpKeyId {
    type Error = TotpError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// Lifecycle state reported for one encryption key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TotpKeyState {
    /// The key encrypts new secrets and decrypts existing secrets.
    Active,
    /// The key is kept for decryption only until its ciphertext is rewrapped.
    DecryptOnly,
    /// The key material was removed; ciphertext referencing it is unreadable.
    Retired,
}

/// Safe metadata for one encryption key identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotpKeyMetadata {
    /// Version or identifier of the key.
    pub key_id: TotpKeyId,
    /// Whether the key can encrypt, only decrypt, or is retired.
    pub state: TotpKeyState,
}

/// Safe metadata for a whole [`TotpKeyRing`].
///
/// This never contains key material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotpKeyRingMetadata {
    /// Identifier of the key used for new encryptions.
    pub active_key_id: TotpKeyId,
    /// Every key identifier known to the ring, including retired tombstones,
    /// sorted by identifier.
    pub keys: Vec<TotpKeyMetadata>,
    /// Whether a caller-provided key is configured for unversioned 1.0 rows.
    pub legacy_key_configured: bool,
}

#[derive(Clone)]
struct TotpKey([u8; 32]);

impl fmt::Debug for TotpKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[redacted]")
    }
}

/// Versioned AES-256-GCM encryption keys for TOTP secrets.
///
/// The ring always has one active key for new encryptions. Older keys stay in
/// the ring until they are explicitly retired, and an optional legacy key
/// decrypts unversioned rows written before key identifiers existed.
///
/// ```
/// # use keldstone_auth_totp::{TotpError, TotpKeyId, TotpKeyRing};
/// # fn example() -> Result<(), TotpError> {
/// let v1 = TotpKeyId::new("v1")?;
/// let v2 = TotpKeyId::new("v2")?;
/// let mut ring = TotpKeyRing::new(v1.clone(), [1; 32]);
/// let first = ring.encrypt("alice", b"secret")?;
///
/// ring.add_key(v2.clone(), [2; 32])?;
/// ring.activate_key(&v2)?;
/// let second = ring.encrypt("alice", b"secret")?;
/// assert_eq!(second.key_id(), Some(v2));
/// // The old key still decrypts records written before the rotation.
/// assert_eq!(ring.decrypt("alice", &first)?, b"secret");
///
/// ring.retire_key(&v1)?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct TotpKeyRing {
    active: TotpKeyId,
    keys: BTreeMap<TotpKeyId, TotpKey>,
    retired: BTreeSet<TotpKeyId>,
    legacy: Option<TotpKey>,
}

impl TotpKeyRing {
    /// Create a ring with one active key.
    ///
    /// The key is caller-managed and should come from a secret manager. It is
    /// not persisted by this crate and is redacted from `Debug`.
    pub fn new(active_key_id: TotpKeyId, key: [u8; 32]) -> Self {
        let mut keys = BTreeMap::new();
        keys.insert(active_key_id.clone(), TotpKey(key));
        Self {
            active: active_key_id,
            keys,
            retired: BTreeSet::new(),
            legacy: None,
        }
    }

    /// Configure the key used to decrypt unversioned 1.0 ciphertexts.
    ///
    /// This is distinct from a versioned key: legacy rows have no key
    /// identifier at all. Configure the key that existed before upgrades until
    /// every row has been rewrapped or re-enrolled.
    pub fn with_legacy_key(mut self, key: [u8; 32]) -> Self {
        self.legacy = Some(TotpKey(key));
        self
    }

    /// Set or replace the legacy unversioned key.
    pub fn set_legacy_key(&mut self, key: [u8; 32]) {
        self.legacy = Some(TotpKey(key));
    }

    /// Remove the legacy unversioned key, returning whether one was configured.
    ///
    /// After removal, unversioned rows fail with
    /// [`TotpError::MissingLegacyKey`] until they are explicitly migrated.
    pub fn clear_legacy_key(&mut self) -> bool {
        self.legacy.take().is_some()
    }

    /// Add a decryption-only key that can be activated later.
    ///
    /// Adding an identifier that is already present returns
    /// [`TotpError::DuplicateKeyId`]; a retired identifier cannot be reused and
    /// returns [`TotpError::RetiredKeyId`].
    pub fn add_key(&mut self, key_id: TotpKeyId, key: [u8; 32]) -> TotpResult<()> {
        if self.retired.contains(&key_id) {
            return Err(TotpError::RetiredKeyId);
        }
        if self.keys.contains_key(&key_id) {
            return Err(TotpError::DuplicateKeyId);
        }
        self.keys.insert(key_id, TotpKey(key));
        Ok(())
    }

    /// Make an existing key active for new encryptions.
    ///
    /// The previous active key remains in the ring for decryption until it is
    /// retired. Unknown and retired identifiers are rejected.
    pub fn activate_key(&mut self, key_id: &TotpKeyId) -> TotpResult<()> {
        if self.keys.contains_key(key_id) {
            self.active = key_id.clone();
            Ok(())
        } else if self.retired.contains(key_id) {
            Err(TotpError::RetiredKeyId)
        } else {
            Err(TotpError::UnknownKeyId)
        }
    }

    /// Remove a key from decryption and leave a retired tombstone.
    ///
    /// Retiring the active key returns [`TotpError::CannotRetireActiveKey`].
    /// Retiring an already retired identifier is a no-op. Retiring an unknown
    /// identifier returns [`TotpError::UnknownKeyId`]. Key material is dropped
    /// (this crate does not zeroize memory), future decryption attempts return
    /// [`TotpError::RetiredKeyId`], and the identifier cannot be added again.
    pub fn retire_key(&mut self, key_id: &TotpKeyId) -> TotpResult<()> {
        if key_id == &self.active {
            return Err(TotpError::CannotRetireActiveKey);
        }
        if self.retired.contains(key_id) {
            return Ok(());
        }
        if self.keys.remove(key_id).is_none() {
            return Err(TotpError::UnknownKeyId);
        }
        self.retired.insert(key_id.clone());
        Ok(())
    }

    /// Encrypt a secret with the active key and tag it with that key id.
    pub fn encrypt(&self, user_id: &str, secret: &[u8]) -> TotpResult<EncryptedSecret> {
        let key = self.keys.get(&self.active).ok_or(TotpError::UnknownKeyId)?;
        encrypt_secret(&key.0, user_id, secret, Some(&self.active))
    }

    /// Decrypt a secret using the key identified by its stored key id.
    ///
    /// Unversioned records use the configured legacy key. Missing and retired
    /// identifiers produce distinct safe errors.
    pub fn decrypt(&self, user_id: &str, encrypted: &EncryptedSecret) -> TotpResult<Vec<u8>> {
        let (key_id, ciphertext) = split_encrypted_secret(encrypted)?;
        match key_id.as_ref() {
            None => match &self.legacy {
                Some(key) => decrypt_secret(&key.0, user_id, ciphertext, &encrypted.nonce),
                None => Err(TotpError::MissingLegacyKey),
            },
            Some(key_id) => match self.keys.get(key_id) {
                Some(key) => decrypt_secret(&key.0, user_id, ciphertext, &encrypted.nonce),
                None if self.retired.contains(key_id) => Err(TotpError::RetiredKeyId),
                None => Err(TotpError::UnknownKeyId),
            },
        }
    }

    /// Decrypt a secret and re-encrypt it with the active key.
    ///
    /// A fresh nonce is generated, even when the secret already uses the active
    /// key. Use [`TotpKeyRing::needs_rewrap`] to skip up-to-date records.
    pub fn rewrap(
        &self,
        user_id: &str,
        encrypted: &EncryptedSecret,
    ) -> TotpResult<EncryptedSecret> {
        let secret = self.decrypt(user_id, encrypted)?;
        self.encrypt(user_id, &secret)
    }

    /// Whether a record still needs to be rewrapped onto the active key.
    pub fn needs_rewrap(&self, encrypted: &EncryptedSecret) -> bool {
        encrypted.key_id().as_ref() != Some(&self.active)
    }

    /// Identifier of the key used for new encryptions.
    pub fn active_key_id(&self) -> &TotpKeyId {
        &self.active
    }

    /// Whether a decrypt-only or active key is present for `key_id`.
    pub fn contains_key(&self, key_id: &TotpKeyId) -> bool {
        self.keys.contains_key(key_id)
    }

    /// Whether `key_id` has been retired.
    pub fn is_retired(&self, key_id: &TotpKeyId) -> bool {
        self.retired.contains(key_id)
    }

    /// Whether a legacy unversioned key is configured.
    pub fn legacy_key_configured(&self) -> bool {
        self.legacy.is_some()
    }

    /// Iterate over identifiers that currently have decryptable key material.
    pub fn key_ids(&self) -> impl Iterator<Item = &TotpKeyId> {
        self.keys.keys()
    }

    /// Iterate over retired key identifiers (tombstones without key material).
    pub fn retired_key_ids(&self) -> impl Iterator<Item = &TotpKeyId> {
        self.retired.iter()
    }

    /// Return safe metadata for the ring; no key material is included.
    pub fn metadata(&self) -> TotpKeyRingMetadata {
        let mut keys = self
            .keys
            .keys()
            .map(|key_id| TotpKeyMetadata {
                key_id: key_id.clone(),
                state: if key_id == &self.active {
                    TotpKeyState::Active
                } else {
                    TotpKeyState::DecryptOnly
                },
            })
            .collect::<Vec<_>>();
        keys.extend(self.retired.iter().map(|key_id| TotpKeyMetadata {
            key_id: key_id.clone(),
            state: TotpKeyState::Retired,
        }));
        keys.sort_by(|left, right| left.key_id.cmp(&right.key_id));
        TotpKeyRingMetadata {
            active_key_id: self.active.clone(),
            keys,
            legacy_key_configured: self.legacy.is_some(),
        }
    }
}

impl fmt::Debug for TotpKeyRing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TotpKeyRing")
            .field("active_key_id", &self.active)
            .field("key_ids", &self.keys.keys().collect::<Vec<_>>())
            .field("retired_key_ids", &self.retired)
            .field(
                "legacy_key",
                &if self.legacy.is_some() {
                    "[redacted]"
                } else {
                    "not configured"
                },
            )
            .finish()
    }
}

impl From<&TotpCipher> for TotpKeyRing {
    /// Adapt a single-key cipher into a one-key ring.
    ///
    /// The cipher's key becomes both the active key and the legacy key so
    /// unversioned records encrypted before key identifiers existed remain
    /// readable.
    fn from(cipher: &TotpCipher) -> Self {
        let mut ring = Self::new(cipher.key_id().clone(), *cipher.key_bytes());
        ring.legacy = Some(TotpKey(*cipher.key_bytes()));
        ring
    }
}

impl From<TotpCipher> for TotpKeyRing {
    fn from(cipher: TotpCipher) -> Self {
        Self::from(&cipher)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::TotpError;

    const SECRET: &[u8] = b"12345678901234567890";
    const KEY_V1: [u8; 32] = [1; 32];
    const KEY_V2: [u8; 32] = [2; 32];

    fn key_id(value: &str) -> TotpKeyId {
        TotpKeyId::new(value).expect("valid key id")
    }

    #[test]
    fn key_ids_validate_and_round_trip() {
        let key_id = TotpKeyId::new("v2-prod").expect("key id");
        assert_eq!(key_id.as_str(), "v2-prod");
        assert_eq!(key_id.to_string(), "v2-prod");
        assert_eq!("v2-prod".parse::<TotpKeyId>().expect("parse"), key_id);
        assert_eq!(TotpKeyId::try_from("v2-prod").expect("try"), key_id);
        assert_eq!(
            TotpKeyId::new(String::from("v2-prod")).expect("owned"),
            key_id
        );
        assert_eq!(TotpKeyId::default_key().as_str(), DEFAULT_KEY_ID);

        for invalid in ["", "with space", "slash/id", "colon:id", "ümlaut"] {
            assert_eq!(
                TotpKeyId::new(invalid),
                Err(TotpError::InvalidKeyId),
                "input {invalid:?}"
            );
        }
        assert_eq!(
            TotpKeyId::new("x".repeat(MAX_KEY_ID_LEN + 1)),
            Err(TotpError::InvalidKeyId)
        );
        assert!(TotpKeyId::new("x".repeat(MAX_KEY_ID_LEN)).is_ok());
    }

    #[test]
    fn new_encryptions_use_the_active_key_and_old_keys_still_decrypt() {
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let mut ring = TotpKeyRing::new(v1.clone(), KEY_V1);
        let first = ring.encrypt("alice", SECRET).expect("encrypt v1");
        assert_eq!(first.key_id(), Some(v1.clone()));

        ring.add_key(v2.clone(), KEY_V2).expect("add v2");
        assert_eq!(ring.decrypt("alice", &first), Ok(SECRET.to_vec()));
        ring.activate_key(&v2).expect("activate v2");
        let second = ring.encrypt("alice", SECRET).expect("encrypt v2");
        assert_eq!(second.key_id(), Some(v2.clone()));
        assert_eq!(ring.decrypt("alice", &first), Ok(SECRET.to_vec()));
        assert_eq!(ring.decrypt("alice", &second), Ok(SECRET.to_vec()));

        let rewrapped = ring.rewrap("alice", &first).expect("rewrap");
        assert_eq!(rewrapped.key_id(), Some(v2.clone()));
        assert_eq!(ring.decrypt("alice", &rewrapped), Ok(SECRET.to_vec()));
        assert!(!ring.needs_rewrap(&rewrapped));
        assert!(ring.needs_rewrap(&first));
    }

    #[test]
    fn missing_retired_and_duplicate_keys_are_reported() {
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let mut ring = TotpKeyRing::new(v1.clone(), KEY_V1);
        let old = ring.encrypt("alice", SECRET).expect("encrypt v1");

        ring.add_key(v2.clone(), KEY_V2).expect("add v2");
        assert_eq!(
            ring.add_key(v2.clone(), KEY_V2),
            Err(TotpError::DuplicateKeyId)
        );
        assert_eq!(
            ring.activate_key(&key_id("missing")),
            Err(TotpError::UnknownKeyId)
        );

        ring.activate_key(&v2).expect("activate v2");
        assert_eq!(ring.retire_key(&v2), Err(TotpError::CannotRetireActiveKey));
        ring.retire_key(&v1).expect("retire v1");
        assert!(ring.is_retired(&v1));
        assert_eq!(ring.decrypt("alice", &old), Err(TotpError::RetiredKeyId));
        assert_eq!(ring.activate_key(&v1), Err(TotpError::RetiredKeyId));
        assert_eq!(
            ring.add_key(v1.clone(), KEY_V1),
            Err(TotpError::RetiredKeyId)
        );
        assert_eq!(ring.retire_key(&v1), Ok(()));
        assert_eq!(
            ring.retire_key(&key_id("missing")),
            Err(TotpError::UnknownKeyId)
        );
        assert_eq!(
            ring.decrypt("alice", &old),
            Err(TotpError::RetiredKeyId),
            "retirement removes key material but keeps a safe tombstone"
        );
    }

    #[test]
    fn a_key_missing_from_the_ring_is_distinct_from_a_retired_key() {
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let first_ring = TotpKeyRing::new(v1.clone(), KEY_V1);
        let encrypted = first_ring.encrypt("alice", SECRET).expect("encrypt");

        let second_ring = TotpKeyRing::new(v2, KEY_V2);
        assert_eq!(
            second_ring.decrypt("alice", &encrypted),
            Err(TotpError::UnknownKeyId)
        );
    }

    #[test]
    fn legacy_rows_need_an_explicit_legacy_key() {
        let encrypted = TotpCipher::new(KEY_V1)
            .encrypt("alice", SECRET)
            .expect("encrypt")
            .without_key_id();

        let v2 = key_id("v2");
        let without_legacy = TotpKeyRing::new(v2.clone(), KEY_V2);
        assert_eq!(
            without_legacy.decrypt("alice", &encrypted),
            Err(TotpError::MissingLegacyKey)
        );

        let mut ring = TotpKeyRing::new(v2, KEY_V2).with_legacy_key(KEY_V1);
        assert_eq!(ring.decrypt("alice", &encrypted), Ok(SECRET.to_vec()));
        assert!(ring.metadata().legacy_key_configured);
        let rewrapped = ring.rewrap("alice", &encrypted).expect("rewrap");
        assert_eq!(rewrapped.key_id(), Some(key_id("v2")));
        assert!(ring.clear_legacy_key());
        assert!(!ring.legacy_key_configured());
        assert_eq!(
            ring.decrypt("alice", &encrypted),
            Err(TotpError::MissingLegacyKey)
        );
    }

    #[test]
    fn single_key_cipher_converts_to_a_ring_with_legacy_support() {
        let cipher = TotpCipher::new(KEY_V1);
        let ring = TotpKeyRing::from(&cipher);
        assert_eq!(ring.active_key_id(), &TotpKeyId::default_key());
        assert!(ring.contains_key(&TotpKeyId::default_key()));
        assert!(ring.legacy_key_configured());

        let legacy = cipher
            .encrypt("alice", SECRET)
            .expect("encrypt")
            .without_key_id();
        assert_eq!(ring.decrypt("alice", &legacy), Ok(SECRET.to_vec()));
    }

    #[test]
    fn metadata_lists_key_states_without_key_material() {
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let mut ring = TotpKeyRing::new(v1.clone(), [0xab; 32]).with_legacy_key([0xef; 32]);
        ring.add_key(v2.clone(), [0xcd; 32]).expect("add v2");
        ring.activate_key(&v2).expect("activate");
        ring.retire_key(&v1).expect("retire");

        let metadata = ring.metadata();
        assert_eq!(metadata.active_key_id, v2);
        assert_eq!(
            metadata.keys,
            vec![
                TotpKeyMetadata {
                    key_id: v1,
                    state: TotpKeyState::Retired,
                },
                TotpKeyMetadata {
                    key_id: v2,
                    state: TotpKeyState::Active,
                },
            ]
        );
        assert!(metadata.legacy_key_configured);

        let debug = format!("{ring:?}");
        assert!(debug.contains("[redacted]"));
        assert!(!debug.contains("ab"));
        assert!(!debug.contains("cd"));
        assert!(!debug.contains("171"));
        assert!(!debug.contains("205"));
        assert!(!debug.contains("ef"));
        assert!(!debug.contains("239"));
    }
}
