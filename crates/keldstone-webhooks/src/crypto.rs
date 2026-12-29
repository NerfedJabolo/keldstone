//! Optional AES-256-GCM encryption for outbound webhook signing secrets.
//!
//! The cipher is deliberately independent of any store: a [`SecretCipher`]
//! wraps one caller-managed 32-byte key, and a [`WebhookSecretKeyRing`] keeps
//! an active key plus decrypt-only and retired key identifiers for rotation.
//! Stores accept either value and persist the resulting authenticated
//! envelope in the existing `secret_material` text column.
//!
//! Envelopes are self-describing:
//!
//! ```text
//! keldstone-whsec:v1:<key-id>:<base64url-nonce>:<base64url-ciphertext>
//! ```
//!
//! The signing key id is authenticated as associated data, so moving a
//! ciphertext to another signing-key row fails decryption. A row without the
//! envelope prefix is a Keldstone 1.0 plaintext row; it is readable only when
//! legacy plaintext mode is explicitly enabled and is always rewrapped when a
//! new value is written.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Deref;
use std::str::FromStr;

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use uuid::Uuid;

use crate::error::{WebhookError, WebhookResult};
use crate::model::SecretKeyId;

const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const AAD_DOMAIN: &[u8] = b"keldstone-webhooks:signing-secret:v1:";
const ENVELOPE_MARKER: &str = "keldstone-whsec:";
const ENVELOPE_VERSION_PREFIX: &str = "v1:";
const ENVELOPE_PREFIX: &str = "keldstone-whsec:v1:";

/// Identifier used by [`SecretCipher::new`] for its caller-provided key.
///
/// New ciphertext produced through the single-key [`SecretCipher`] API uses
/// this identifier. A key ring can always use a different, explicit version
/// label such as `v1` or `v2`.
pub const DEFAULT_ENCRYPTION_KEY_ID: &str = "default";

/// Maximum byte length of an [`EncryptionKeyId`].
pub const MAX_ENCRYPTION_KEY_ID_LEN: usize = 64;

/// Identifier of a webhook signing-secret encryption key.
///
/// Key identifiers are public metadata, not key material. They are restricted
/// to 1-64 ASCII letters, digits, `-`, `_`, and `.` so they are safe to expose
/// in metadata and to store inside the envelope.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EncryptionKeyId(String);

impl EncryptionKeyId {
    /// Validate and create an encryption key identifier.
    ///
    /// Returns [`SecretEncryptionError::InvalidKeyId`] for empty, overlong, or
    /// unsupported identifiers.
    pub fn new(value: impl Into<String>) -> SecretEncryptionResult<Self> {
        let value = value.into();
        if value.is_empty()
            || value.len() > MAX_ENCRYPTION_KEY_ID_LEN
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(SecretEncryptionError::InvalidKeyId);
        }
        Ok(Self(value))
    }

    /// Identifier used by the single-key [`SecretCipher`] compatibility path.
    pub fn default_key() -> Self {
        Self(DEFAULT_ENCRYPTION_KEY_ID.to_owned())
    }

    /// Borrow the identifier as a string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EncryptionKeyId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl fmt::Debug for EncryptionKeyId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("EncryptionKeyId")
            .field(&self.0)
            .finish()
    }
}

impl AsRef<str> for EncryptionKeyId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl FromStr for EncryptionKeyId {
    type Err = SecretEncryptionError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl TryFrom<&str> for EncryptionKeyId {
    type Error = SecretEncryptionError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<String> for EncryptionKeyId {
    type Error = SecretEncryptionError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

/// Lifecycle state reported for one secret-encryption key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionKeyState {
    /// The key encrypts new secrets and decrypts existing secrets.
    Active,
    /// The key is kept for decryption only until its ciphertext is rewrapped.
    DecryptOnly,
    /// The key material was removed; ciphertext referencing it is unreadable.
    Retired,
}

/// Safe metadata for one secret-encryption key identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionKeyMetadata {
    /// Version or identifier of the key.
    pub key_id: EncryptionKeyId,
    /// Whether the key can encrypt, only decrypt, or is retired.
    pub state: EncryptionKeyState,
}

/// Safe metadata for a whole [`WebhookSecretKeyRing`].
///
/// This never contains key material or signing secrets. Key identifiers are
/// public labels and are safe to expose to operators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionKeyRingMetadata {
    /// Identifier of the key used for new encryptions.
    pub active_key_id: EncryptionKeyId,
    /// Every key identifier known to the ring, including retired tombstones,
    /// sorted by identifier.
    pub keys: Vec<EncryptionKeyMetadata>,
    /// Whether unversioned Keldstone 1.0 plaintext rows may still be read.
    pub legacy_plaintext_enabled: bool,
}

/// Failure from a secret-encryption or key-ring operation.
///
/// Display and debug output contain only fixed descriptions: no raw signing
/// secret, ciphertext, nonce, or key material is included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretEncryptionError {
    /// A key identifier is empty, too long, or contains unsupported characters.
    InvalidKeyId,
    /// No encryption key is configured for the requested identifier.
    UnknownKeyId,
    /// The encryption key for the requested identifier was retired.
    RetiredKeyId,
    /// An encryption key identifier is already present in the key ring.
    DuplicateKeyId,
    /// The active encryption key cannot be retired.
    CannotRetireActiveKey,
    /// The stored value is unversioned plaintext and legacy plaintext reading
    /// is disabled.
    PlaintextNotAllowed,
    /// The stored value starts with the envelope marker but is malformed.
    MalformedEnvelope,
    /// The envelope uses an unsupported format version.
    UnsupportedEnvelopeVersion,
    /// The envelope could not be authenticated and decrypted.
    Decryption,
    /// The signing secret could not be encrypted.
    Encryption,
}

impl fmt::Display for SecretEncryptionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKeyId => {
                formatter.write_str("invalid webhook secret-encryption key identifier")
            }
            Self::UnknownKeyId => {
                formatter.write_str("webhook secret-encryption key is not available")
            }
            Self::RetiredKeyId => {
                formatter.write_str("webhook secret-encryption key has been retired")
            }
            Self::DuplicateKeyId => {
                formatter.write_str("webhook secret-encryption key identifier is already in use")
            }
            Self::CannotRetireActiveKey => {
                formatter.write_str("cannot retire the active webhook secret-encryption key")
            }
            Self::PlaintextNotAllowed => formatter.write_str(
                "webhook signing secret is not encrypted and legacy plaintext mode is disabled",
            ),
            Self::MalformedEnvelope => {
                formatter.write_str("webhook signing-secret encryption envelope is malformed")
            }
            Self::UnsupportedEnvelopeVersion => formatter
                .write_str("webhook signing-secret encryption envelope version is unsupported"),
            Self::Decryption => {
                formatter.write_str("webhook signing secret could not be decrypted")
            }
            Self::Encryption => {
                formatter.write_str("webhook signing secret could not be encrypted")
            }
        }
    }
}

impl std::error::Error for SecretEncryptionError {}

/// Result alias for secret-encryption operations.
pub type SecretEncryptionResult<T> = Result<T, SecretEncryptionError>;

/// Authenticated text envelope for one encrypted signing secret.
///
/// This is the low-level result of [`SecretCipher::encrypt`] and
/// [`WebhookSecretKeyRing::encrypt`]. `Debug` output is redacted; the type
/// intentionally does not implement `Display`. Use [`Self::as_str`] or
/// [`Self::into_string`] when persisting the envelope. The envelope contains
/// ciphertext and a nonce, so do not log it.
#[derive(Clone, PartialEq, Eq)]
pub struct EncryptedWebhookSecret(String);

impl EncryptedWebhookSecret {
    pub(crate) fn from_envelope(envelope: String) -> Self {
        Self(envelope)
    }

    /// Borrow the encoded envelope text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume the envelope and return the encoded text for persistence.
    pub fn into_string(self) -> String {
        self.0
    }

    /// Encryption key identifier recorded in this envelope.
    ///
    /// Envelopes produced by this crate always have one; `None` is returned
    /// only if an envelope was constructed internally from malformed data,
    /// which cannot happen through the public API.
    pub fn key_id(&self) -> Option<EncryptionKeyId> {
        parse_envelope(&self.0)
            .ok()
            .flatten()
            .map(|envelope| envelope.key_id)
    }
}

impl AsRef<str> for EncryptedWebhookSecret {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl Deref for EncryptedWebhookSecret {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl From<EncryptedWebhookSecret> for String {
    fn from(envelope: EncryptedWebhookSecret) -> Self {
        envelope.into_string()
    }
}

impl fmt::Debug for EncryptedWebhookSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EncryptedWebhookSecret")
            .field("key_id", &self.key_id())
            .field(
                "envelope",
                &format_args!("<encrypted; {} bytes>", self.0.len()),
            )
            .finish()
    }
}

#[derive(Clone)]
struct EncryptionKey([u8; 32]);

impl fmt::Debug for EncryptionKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[redacted]")
    }
}

/// AES-256-GCM cipher for webhook signing secrets using one caller-provided key.
///
/// This is the single-key convenience path. The caller provides a stable
/// 32-byte key, normally loaded from a secret manager. New ciphertext is
/// tagged with [`EncryptionKeyId::default_key`] unless the cipher was created
/// with [`SecretCipher::new_with_key_id`]. For rotation across multiple keys
/// use [`WebhookSecretKeyRing`].
///
/// Every call to [`SecretCipher::encrypt`] generates a fresh 96-bit nonce.
/// The associated data binds the envelope to the signing key id and encryption
/// key id, so ciphertext cannot be moved to another signing-secret row. Debug
/// output redacts the key; the key is never logged by this crate.
#[derive(Clone)]
pub struct SecretCipher {
    key: [u8; 32],
    key_id: EncryptionKeyId,
    legacy_plaintext: bool,
}

impl SecretCipher {
    /// Create a single-key cipher from a caller-provided 32-byte key.
    ///
    /// Keep the key in a secret manager or environment-specific secret store.
    /// Losing it makes existing encrypted signing secrets unreadable. Ciphertext
    /// uses the [`EncryptionKeyId::default_key`] identifier. Unversioned
    /// plaintext rows are not readable until legacy plaintext mode is enabled
    /// with [`SecretCipher::with_legacy_plaintext`].
    pub fn new(key: [u8; 32]) -> Self {
        Self::new_with_key_id(EncryptionKeyId::default_key(), key)
    }

    /// Create a single-key cipher tagged with an explicit key identifier.
    pub fn new_with_key_id(key_id: EncryptionKeyId, key: [u8; 32]) -> Self {
        Self {
            key,
            key_id,
            legacy_plaintext: false,
        }
    }

    /// Generate a fresh 32-byte key suitable for [`SecretCipher::new`].
    ///
    /// Persist the result in the application's secret store rather than in the
    /// webhook database or source code.
    pub fn generate_key() -> [u8; 32] {
        random_array()
    }

    /// Enable explicit legacy plaintext reading for Keldstone 1.0 rows.
    ///
    /// This is intended only for migration. New writes are always encrypted
    /// when a cipher is configured, even in legacy mode.
    pub fn with_legacy_plaintext(mut self) -> Self {
        self.legacy_plaintext = true;
        self
    }

    /// Enable or disable explicit legacy plaintext reading.
    pub fn set_legacy_plaintext(&mut self, enabled: bool) {
        self.legacy_plaintext = enabled;
    }

    /// Whether unversioned plaintext rows may be read.
    pub fn legacy_plaintext_enabled(&self) -> bool {
        self.legacy_plaintext
    }

    /// Identifier stored with ciphertext produced by this cipher.
    pub fn key_id(&self) -> &EncryptionKeyId {
        &self.key_id
    }

    /// Adapt this cipher into a one-key [`WebhookSecretKeyRing`].
    ///
    /// The ring keeps this cipher's legacy plaintext setting.
    pub fn to_key_ring(&self) -> WebhookSecretKeyRing {
        WebhookSecretKeyRing::from(self)
    }

    /// Consume this cipher and adapt it into a one-key ring.
    pub fn into_key_ring(self) -> WebhookSecretKeyRing {
        WebhookSecretKeyRing::from(&self)
    }

    /// Encrypt one signing secret and return its authenticated text envelope.
    ///
    /// The result is an opaque [`EncryptedWebhookSecret`] whose `Debug` output
    /// redacts ciphertext and nonce; it does not implement `Display`. Use
    /// [`EncryptedWebhookSecret::as_str`] or
    /// [`EncryptedWebhookSecret::into_string`] only when persisting the envelope,
    /// and never log it.
    pub fn encrypt(
        &self,
        secret_key_id: &SecretKeyId,
        secret: &str,
    ) -> SecretEncryptionResult<EncryptedWebhookSecret> {
        Ok(EncryptedWebhookSecret::from_envelope(encrypt_secret(
            &self.key,
            &self.key_id,
            secret_key_id,
            secret.as_bytes(),
        )?))
    }

    /// Authenticate and decrypt a stored signing secret.
    ///
    /// Unversioned plaintext is accepted only when legacy plaintext mode is
    /// enabled. Ciphertext tagged with a different key identifier returns
    /// [`SecretEncryptionError::UnknownKeyId`]. A wrong key, changed signing
    /// key id, or tampered envelope returns
    /// [`SecretEncryptionError::Decryption`] without exposing plaintext or key
    /// material.
    pub fn decrypt(
        &self,
        secret_key_id: &SecretKeyId,
        stored: &str,
    ) -> SecretEncryptionResult<String> {
        match parse_envelope(stored)? {
            None => legacy_plaintext(stored, self.legacy_plaintext),
            Some(envelope) => {
                if envelope.key_id != self.key_id {
                    return Err(SecretEncryptionError::UnknownKeyId);
                }
                decrypt_envelope(&self.key, secret_key_id, &envelope)
            }
        }
    }

    /// Decrypt and re-encrypt a stored value with a fresh nonce.
    ///
    /// Use [`SecretCipher::needs_rewrap`] to skip values that already use the
    /// active key. Legacy plaintext requires legacy plaintext mode.
    pub fn rewrap(
        &self,
        secret_key_id: &SecretKeyId,
        stored: &str,
    ) -> SecretEncryptionResult<EncryptedWebhookSecret> {
        let secret = self.decrypt(secret_key_id, stored)?;
        self.encrypt(secret_key_id, &secret)
    }

    /// Whether a stored value still needs rewrapping onto the active key.
    ///
    /// Legacy plaintext, malformed envelopes, and envelopes using another key
    /// identifier all report `true`. A malformed envelope still fails
    /// decryption when a rewrap is attempted.
    pub fn needs_rewrap(&self, stored: &str) -> bool {
        match self.stored_key_id(stored) {
            Ok(Some(key_id)) => key_id != self.key_id,
            Ok(None) | Err(_) => true,
        }
    }

    /// Encryption key identifier recorded in a stored value.
    ///
    /// Returns `Ok(None)` for legacy plaintext, and an error for a malformed or
    /// unsupported envelope.
    pub fn stored_key_id(&self, stored: &str) -> SecretEncryptionResult<Option<EncryptionKeyId>> {
        Ok(parse_envelope(stored)?.map(|envelope| envelope.key_id))
    }
}

impl fmt::Debug for SecretCipher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SecretCipher")
            .field("key_id", &self.key_id)
            .field("legacy_plaintext", &self.legacy_plaintext)
            .field("key", &"[redacted]")
            .finish()
    }
}

/// Versioned AES-256-GCM encryption keys for webhook signing secrets.
///
/// The ring always has one active key for new encryptions. Older keys stay in
/// the ring for decryption until they are explicitly retired, and an optional
/// legacy plaintext setting permits reading unencrypted Keldstone 1.0 rows during
/// migration.
///
/// ```
/// # use keldstone_webhooks::{
/// #     EncryptionKeyId, SecretKeyId, SecretEncryptionError, WebhookSecretKeyRing,
/// # };
/// # fn example() -> Result<(), SecretEncryptionError> {
/// let v1 = EncryptionKeyId::new("v1")?;
/// let v2 = EncryptionKeyId::new("v2")?;
/// let secret_key_id = SecretKeyId::from("wh_sk_example");
/// let mut ring = WebhookSecretKeyRing::new(v1.clone(), [1; 32]);
/// let first = ring.encrypt(&secret_key_id, "first-signing-secret")?;
///
/// ring.add_key(v2.clone(), [2; 32])?;
/// ring.activate_key(&v2)?;
/// let second = ring.encrypt(&secret_key_id, "second-signing-secret")?;
/// assert_eq!(ring.stored_key_id(&second)?, Some(v2.clone()));
/// // The old key still decrypts records written before the rotation.
/// assert_eq!(ring.decrypt(&secret_key_id, &first)?, "first-signing-secret");
///
/// let rewrapped = ring.rewrap(&secret_key_id, &first)?;
/// assert_eq!(ring.stored_key_id(&rewrapped)?, Some(v2));
/// assert_eq!(
///     ring.decrypt(&secret_key_id, &rewrapped)?,
///     "first-signing-secret"
/// );
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct WebhookSecretKeyRing {
    active: EncryptionKeyId,
    keys: BTreeMap<EncryptionKeyId, EncryptionKey>,
    retired: BTreeSet<EncryptionKeyId>,
    legacy_plaintext: bool,
}

impl WebhookSecretKeyRing {
    /// Create a ring with one active key.
    ///
    /// The key is caller-managed and should come from a secret manager. It is
    /// not persisted by this crate and is redacted from `Debug`.
    pub fn new(active_key_id: EncryptionKeyId, key: [u8; 32]) -> Self {
        let mut keys = BTreeMap::new();
        keys.insert(active_key_id.clone(), EncryptionKey(key));
        Self {
            active: active_key_id,
            keys,
            retired: BTreeSet::new(),
            legacy_plaintext: false,
        }
    }

    /// Enable explicit legacy plaintext reading for Keldstone 1.0 rows.
    ///
    /// Only enable this while migrating. New writes remain encrypted.
    pub fn with_legacy_plaintext(mut self) -> Self {
        self.legacy_plaintext = true;
        self
    }

    /// Enable or disable explicit legacy plaintext reading.
    pub fn set_legacy_plaintext(&mut self, enabled: bool) {
        self.legacy_plaintext = enabled;
    }

    /// Whether unversioned plaintext rows may be read.
    pub fn legacy_plaintext_enabled(&self) -> bool {
        self.legacy_plaintext
    }

    /// Add a decryption-only key that can be activated later.
    ///
    /// Adding an identifier that is already present returns
    /// [`SecretEncryptionError::DuplicateKeyId`]; a retired identifier cannot be
    /// reused and returns [`SecretEncryptionError::RetiredKeyId`].
    pub fn add_key(
        &mut self,
        key_id: EncryptionKeyId,
        key: [u8; 32],
    ) -> SecretEncryptionResult<()> {
        if self.retired.contains(&key_id) {
            return Err(SecretEncryptionError::RetiredKeyId);
        }
        if self.keys.contains_key(&key_id) {
            return Err(SecretEncryptionError::DuplicateKeyId);
        }
        self.keys.insert(key_id, EncryptionKey(key));
        Ok(())
    }

    /// Make an existing key active for new encryptions.
    ///
    /// The previous active key remains in the ring for decryption until it is
    /// retired. Unknown and retired identifiers are rejected.
    pub fn activate_key(&mut self, key_id: &EncryptionKeyId) -> SecretEncryptionResult<()> {
        if self.keys.contains_key(key_id) {
            self.active = key_id.clone();
            Ok(())
        } else if self.retired.contains(key_id) {
            Err(SecretEncryptionError::RetiredKeyId)
        } else {
            Err(SecretEncryptionError::UnknownKeyId)
        }
    }

    /// Remove a key from decryption and leave a retired tombstone.
    ///
    /// Retiring the active key returns
    /// [`SecretEncryptionError::CannotRetireActiveKey`]. Retiring an already
    /// retired identifier is a no-op. Retiring an unknown identifier returns
    /// [`SecretEncryptionError::UnknownKeyId`]. Key material is dropped (this
    /// crate does not zeroize memory), future decryption attempts return
    /// [`SecretEncryptionError::RetiredKeyId`], and the identifier cannot be
    /// added again.
    pub fn retire_key(&mut self, key_id: &EncryptionKeyId) -> SecretEncryptionResult<()> {
        if key_id == &self.active {
            return Err(SecretEncryptionError::CannotRetireActiveKey);
        }
        if self.retired.contains(key_id) {
            return Ok(());
        }
        if self.keys.remove(key_id).is_none() {
            return Err(SecretEncryptionError::UnknownKeyId);
        }
        self.retired.insert(key_id.clone());
        Ok(())
    }

    /// Encrypt a signing secret with the active key and tag it with that key id.
    ///
    /// The result is an opaque [`EncryptedWebhookSecret`] whose `Debug` output
    /// redacts ciphertext and nonce. Do not log it.
    pub fn encrypt(
        &self,
        secret_key_id: &SecretKeyId,
        secret: &str,
    ) -> SecretEncryptionResult<EncryptedWebhookSecret> {
        let key = self
            .keys
            .get(&self.active)
            .ok_or(SecretEncryptionError::UnknownKeyId)?;
        Ok(EncryptedWebhookSecret::from_envelope(encrypt_secret(
            &key.0,
            &self.active,
            secret_key_id,
            secret.as_bytes(),
        )?))
    }

    /// Decrypt a signing secret using the key identified by its stored key id.
    ///
    /// Unversioned plaintext uses the explicit legacy plaintext setting.
    /// Missing and retired identifiers produce distinct safe errors.
    pub fn decrypt(
        &self,
        secret_key_id: &SecretKeyId,
        stored: &str,
    ) -> SecretEncryptionResult<String> {
        match parse_envelope(stored)? {
            None => legacy_plaintext(stored, self.legacy_plaintext),
            Some(envelope) => match self.keys.get(&envelope.key_id) {
                Some(key) => decrypt_envelope(&key.0, secret_key_id, &envelope),
                None if self.retired.contains(&envelope.key_id) => {
                    Err(SecretEncryptionError::RetiredKeyId)
                }
                None => Err(SecretEncryptionError::UnknownKeyId),
            },
        }
    }

    /// Decrypt and re-encrypt a stored value with a fresh nonce.
    pub fn rewrap(
        &self,
        secret_key_id: &SecretKeyId,
        stored: &str,
    ) -> SecretEncryptionResult<EncryptedWebhookSecret> {
        let secret = self.decrypt(secret_key_id, stored)?;
        self.encrypt(secret_key_id, &secret)
    }

    /// Whether a stored value still needs rewrapping onto the active key.
    pub fn needs_rewrap(&self, stored: &str) -> bool {
        match self.stored_key_id(stored) {
            Ok(Some(key_id)) => key_id != self.active,
            Ok(None) | Err(_) => true,
        }
    }

    /// Encryption key identifier recorded in a stored value.
    ///
    /// Returns `Ok(None)` for legacy plaintext, and an error for a malformed or
    /// unsupported envelope.
    pub fn stored_key_id(&self, stored: &str) -> SecretEncryptionResult<Option<EncryptionKeyId>> {
        Ok(parse_envelope(stored)?.map(|envelope| envelope.key_id))
    }

    /// Identifier of the key used for new encryptions.
    pub fn active_key_id(&self) -> &EncryptionKeyId {
        &self.active
    }

    /// Whether a decrypt-only or active key is present for `key_id`.
    pub fn contains_key(&self, key_id: &EncryptionKeyId) -> bool {
        self.keys.contains_key(key_id)
    }

    /// Whether `key_id` has been retired.
    pub fn is_retired(&self, key_id: &EncryptionKeyId) -> bool {
        self.retired.contains(key_id)
    }

    /// Iterate over identifiers that currently have decryptable key material.
    pub fn key_ids(&self) -> impl Iterator<Item = &EncryptionKeyId> {
        self.keys.keys()
    }

    /// Iterate over retired key identifiers (tombstones without key material).
    pub fn retired_key_ids(&self) -> impl Iterator<Item = &EncryptionKeyId> {
        self.retired.iter()
    }

    /// Return safe metadata for the ring; no key material is included.
    pub fn metadata(&self) -> EncryptionKeyRingMetadata {
        let mut keys = self
            .keys
            .keys()
            .map(|key_id| EncryptionKeyMetadata {
                key_id: key_id.clone(),
                state: if key_id == &self.active {
                    EncryptionKeyState::Active
                } else {
                    EncryptionKeyState::DecryptOnly
                },
            })
            .collect::<Vec<_>>();
        keys.extend(self.retired.iter().map(|key_id| EncryptionKeyMetadata {
            key_id: key_id.clone(),
            state: EncryptionKeyState::Retired,
        }));
        keys.sort_by(|left, right| left.key_id.cmp(&right.key_id));
        EncryptionKeyRingMetadata {
            active_key_id: self.active.clone(),
            keys,
            legacy_plaintext_enabled: self.legacy_plaintext,
        }
    }
}

impl fmt::Debug for WebhookSecretKeyRing {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookSecretKeyRing")
            .field("active_key_id", &self.active)
            .field("key_ids", &self.keys.keys().collect::<Vec<_>>())
            .field("retired_key_ids", &self.retired)
            .field("legacy_plaintext", &self.legacy_plaintext)
            .finish()
    }
}

impl From<&SecretCipher> for WebhookSecretKeyRing {
    fn from(cipher: &SecretCipher) -> Self {
        let mut ring = Self::new(cipher.key_id.clone(), cipher.key);
        ring.legacy_plaintext = cipher.legacy_plaintext;
        ring
    }
}

impl From<SecretCipher> for WebhookSecretKeyRing {
    fn from(cipher: SecretCipher) -> Self {
        Self::from(&cipher)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ParsedEnvelope {
    key_id: EncryptionKeyId,
    nonce: [u8; NONCE_LEN],
    ciphertext: Vec<u8>,
}

fn parse_envelope(stored: &str) -> SecretEncryptionResult<Option<ParsedEnvelope>> {
    let Some(rest) = stored.strip_prefix(ENVELOPE_MARKER) else {
        return Ok(None);
    };
    let Some(rest) = rest.strip_prefix(ENVELOPE_VERSION_PREFIX) else {
        return Err(SecretEncryptionError::UnsupportedEnvelopeVersion);
    };
    let mut parts = rest.split(':');
    let key_id = parts
        .next()
        .ok_or(SecretEncryptionError::MalformedEnvelope)?;
    let nonce = parts
        .next()
        .ok_or(SecretEncryptionError::MalformedEnvelope)?;
    let ciphertext = parts
        .next()
        .ok_or(SecretEncryptionError::MalformedEnvelope)?;
    if parts.next().is_some() {
        return Err(SecretEncryptionError::MalformedEnvelope);
    }
    let key_id =
        EncryptionKeyId::new(key_id).map_err(|_| SecretEncryptionError::MalformedEnvelope)?;
    let nonce = URL_SAFE_NO_PAD
        .decode(nonce.as_bytes())
        .map_err(|_| SecretEncryptionError::MalformedEnvelope)?;
    let nonce: [u8; NONCE_LEN] = nonce
        .try_into()
        .map_err(|_| SecretEncryptionError::MalformedEnvelope)?;
    let ciphertext = URL_SAFE_NO_PAD
        .decode(ciphertext.as_bytes())
        .map_err(|_| SecretEncryptionError::MalformedEnvelope)?;
    if ciphertext.len() < TAG_LEN {
        return Err(SecretEncryptionError::MalformedEnvelope);
    }
    Ok(Some(ParsedEnvelope {
        key_id,
        nonce,
        ciphertext,
    }))
}

fn legacy_plaintext(stored: &str, allowed: bool) -> SecretEncryptionResult<String> {
    if allowed {
        Ok(stored.to_owned())
    } else {
        Err(SecretEncryptionError::PlaintextNotAllowed)
    }
}

fn encrypt_secret(
    key: &[u8; 32],
    encryption_key_id: &EncryptionKeyId,
    secret_key_id: &SecretKeyId,
    secret: &[u8],
) -> SecretEncryptionResult<String> {
    let nonce = random_array::<NONCE_LEN>();
    let aad = additional_data(encryption_key_id, secret_key_id);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| SecretEncryptionError::Encryption)?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: secret,
                aad: &aad,
            },
        )
        .map_err(|_| SecretEncryptionError::Encryption)?;
    let mut stored = String::with_capacity(
        ENVELOPE_PREFIX.len()
            + encryption_key_id.as_str().len()
            + 1
            + 16
            + 1
            + 16
            + ciphertext.len().saturating_mul(4).div_ceil(3),
    );
    stored.push_str(ENVELOPE_PREFIX);
    stored.push_str(encryption_key_id.as_str());
    stored.push(':');
    stored.push_str(&URL_SAFE_NO_PAD.encode(nonce));
    stored.push(':');
    stored.push_str(&URL_SAFE_NO_PAD.encode(ciphertext));
    Ok(stored)
}

fn decrypt_envelope(
    key: &[u8; 32],
    secret_key_id: &SecretKeyId,
    envelope: &ParsedEnvelope,
) -> SecretEncryptionResult<String> {
    let aad = additional_data(&envelope.key_id, secret_key_id);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| SecretEncryptionError::Decryption)?;
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(&envelope.nonce),
            Payload {
                msg: &envelope.ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| SecretEncryptionError::Decryption)?;
    String::from_utf8(plaintext).map_err(|_| SecretEncryptionError::Decryption)
}

fn additional_data(encryption_key_id: &EncryptionKeyId, secret_key_id: &SecretKeyId) -> Vec<u8> {
    let mut aad = Vec::with_capacity(
        AAD_DOMAIN.len() + encryption_key_id.as_str().len() + 1 + secret_key_id.as_str().len(),
    );
    aad.extend_from_slice(AAD_DOMAIN);
    aad.extend_from_slice(encryption_key_id.as_str().as_bytes());
    aad.push(0);
    aad.extend_from_slice(secret_key_id.as_str().as_bytes());
    aad
}

const RANDOM_BYTE_INDICES: [usize; 14] = [0, 1, 2, 3, 4, 5, 7, 9, 10, 11, 12, 13, 14, 15];

fn random_array<const N: usize>() -> [u8; N] {
    let mut output = [0_u8; N];
    let mut filled = 0;
    while filled < output.len() {
        let uuid = Uuid::new_v4();
        let bytes = uuid.as_bytes();
        for &index in &RANDOM_BYTE_INDICES {
            if filled == output.len() {
                return output;
            }
            output[filled] = bytes[index];
            filled += 1;
        }
    }
    output
}

pub(crate) struct RewrappedSecret {
    pub(crate) material: String,
    pub(crate) previous_key_id: Option<EncryptionKeyId>,
    pub(crate) rewrapped: bool,
}

/// Result of explicitly rewrapping one stored signing secret.
///
/// Contains only key identifiers and a boolean; never key material, signing
/// secrets, ciphertext, or nonces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRewrapOutcome {
    /// Signing-secret identifier whose stored material was considered.
    pub secret_key_id: SecretKeyId,
    /// Encryption key identifier recorded before the operation. `None` means
    /// the row was legacy plaintext.
    pub previous_encryption_key_id: Option<EncryptionKeyId>,
    /// Active encryption key identifier after the operation.
    pub encryption_key_id: EncryptionKeyId,
    /// Whether the stored ciphertext was replaced. `false` means the secret
    /// already used the active key.
    pub rewrapped: bool,
}

/// One signing secret that could not be rewrapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRewrapFailure {
    /// Signing-secret identifier requiring operator attention.
    pub secret_key_id: SecretKeyId,
    /// Safe error explaining why the row was not rewrapped.
    pub error: WebhookError,
}

/// Summary of a rewrap pass over every stored signing secret.
///
/// This contains counts and safe per-row errors only. It never contains raw
/// signing secrets, ciphertext, nonces, or encryption keys.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecretRewrapReport {
    /// Number of signing-secret rows examined.
    pub scanned: u64,
    /// Number of rows re-encrypted with the active key.
    pub rewrapped: u64,
    /// Number of rows already using the active key.
    pub unchanged: u64,
    /// Number of rows that could not be decrypted or re-encrypted.
    pub failed: u64,
    /// Safe failure details, one per failed row.
    pub failures: Vec<SecretRewrapFailure>,
}

pub(crate) fn encrypt_secret_material(
    ring: Option<&WebhookSecretKeyRing>,
    secret_key_id: &SecretKeyId,
    secret: &str,
) -> WebhookResult<String> {
    match ring {
        Some(ring) => ring
            .encrypt(secret_key_id, secret)
            .map(EncryptedWebhookSecret::into_string)
            .map_err(store_crypto_error),
        None => Ok(secret.to_owned()),
    }
}

pub(crate) fn decrypt_secret_material(
    ring: Option<&WebhookSecretKeyRing>,
    secret_key_id: &SecretKeyId,
    stored: &str,
) -> WebhookResult<String> {
    match ring {
        Some(ring) => ring
            .decrypt(secret_key_id, stored)
            .map_err(store_crypto_error),
        None => Ok(stored.to_owned()),
    }
}

pub(crate) fn rewrap_secret_material(
    ring: &WebhookSecretKeyRing,
    secret_key_id: &SecretKeyId,
    stored: &str,
) -> Result<RewrappedSecret, SecretEncryptionError> {
    let previous_key_id = ring.stored_key_id(stored)?;
    if previous_key_id.as_ref() == Some(ring.active_key_id()) {
        return Ok(RewrappedSecret {
            material: stored.to_owned(),
            previous_key_id,
            rewrapped: false,
        });
    }
    let plaintext = ring.decrypt(secret_key_id, stored)?;
    let material = ring.encrypt(secret_key_id, &plaintext)?.into_string();
    Ok(RewrappedSecret {
        material,
        previous_key_id,
        rewrapped: true,
    })
}

pub(crate) fn store_crypto_error(error: SecretEncryptionError) -> WebhookError {
    match error {
        SecretEncryptionError::UnknownKeyId => {
            WebhookError::store("webhook signing secret encryption key is not available")
        }
        SecretEncryptionError::RetiredKeyId => {
            WebhookError::store("webhook signing secret encryption key has been retired")
        }
        SecretEncryptionError::PlaintextNotAllowed => WebhookError::store(
            "webhook signing secret is not encrypted and legacy plaintext mode is disabled",
        ),
        SecretEncryptionError::MalformedEnvelope
        | SecretEncryptionError::UnsupportedEnvelopeVersion
        | SecretEncryptionError::Decryption => {
            WebhookError::store("webhook signing secret could not be decrypted")
        }
        SecretEncryptionError::InvalidKeyId
        | SecretEncryptionError::DuplicateKeyId
        | SecretEncryptionError::CannotRetireActiveKey
        | SecretEncryptionError::Encryption => {
            WebhookError::store("webhook signing secret could not be encrypted")
        }
    }
}

pub(crate) fn config_crypto_error(error: SecretEncryptionError) -> WebhookError {
    match error {
        SecretEncryptionError::InvalidKeyId => {
            WebhookError::Invalid("webhook secret-encryption key identifier is invalid")
        }
        SecretEncryptionError::UnknownKeyId => {
            WebhookError::Invalid("webhook secret-encryption key is not available")
        }
        SecretEncryptionError::RetiredKeyId => {
            WebhookError::Invalid("webhook secret-encryption key has been retired")
        }
        SecretEncryptionError::DuplicateKeyId => {
            WebhookError::Invalid("webhook secret-encryption key identifier is already in use")
        }
        SecretEncryptionError::CannotRetireActiveKey => {
            WebhookError::Invalid("cannot retire the active webhook secret-encryption key")
        }
        SecretEncryptionError::PlaintextNotAllowed => {
            WebhookError::Invalid("webhook signing secret is not encrypted")
        }
        SecretEncryptionError::MalformedEnvelope
        | SecretEncryptionError::UnsupportedEnvelopeVersion
        | SecretEncryptionError::Decryption
        | SecretEncryptionError::Encryption => {
            WebhookError::Invalid("webhook secret-encryption operation failed")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "wh-secret-material";
    const KEY_V1: [u8; 32] = [1; 32];
    const KEY_V2: [u8; 32] = [2; 32];

    fn key_id(value: &str) -> EncryptionKeyId {
        EncryptionKeyId::new(value).expect("valid key id")
    }

    fn secret_key_id(value: &str) -> SecretKeyId {
        SecretKeyId::from(value)
    }

    #[test]
    fn key_ids_validate_and_round_trip() {
        let key_id = key_id("v2-prod");
        assert_eq!(key_id.as_str(), "v2-prod");
        assert_eq!(key_id.to_string(), "v2-prod");
        assert_eq!("v2-prod".parse::<EncryptionKeyId>().expect("parse"), key_id);
        assert_eq!(EncryptionKeyId::try_from("v2-prod").expect("try"), key_id);
        assert_eq!(
            EncryptionKeyId::new(String::from("v2-prod")).expect("owned"),
            key_id
        );
        assert_eq!(
            EncryptionKeyId::default_key().as_str(),
            DEFAULT_ENCRYPTION_KEY_ID
        );

        for invalid in ["", "with space", "slash/id", "colon:id", "ümlaut"] {
            assert_eq!(
                EncryptionKeyId::new(invalid),
                Err(SecretEncryptionError::InvalidKeyId),
                "input {invalid:?}"
            );
        }
        assert_eq!(
            EncryptionKeyId::new("x".repeat(MAX_ENCRYPTION_KEY_ID_LEN + 1)),
            Err(SecretEncryptionError::InvalidKeyId)
        );
        assert!(EncryptionKeyId::new("x".repeat(MAX_ENCRYPTION_KEY_ID_LEN)).is_ok());
    }

    #[test]
    fn single_key_cipher_round_trips_and_binds_the_signing_key() {
        let cipher = SecretCipher::new([7; 32]);
        let key_id = secret_key_id("wh_sk_one");
        let encrypted = cipher.encrypt(&key_id, SECRET).expect("encrypt");

        assert_ne!(encrypted.as_str(), SECRET);
        assert!(!encrypted.contains(SECRET));
        assert!(encrypted.starts_with(ENVELOPE_PREFIX));
        assert_eq!(
            cipher.stored_key_id(&encrypted).expect("stored key id"),
            Some(EncryptionKeyId::default_key())
        );
        assert_eq!(
            cipher.decrypt(&key_id, &encrypted).expect("decrypt"),
            SECRET
        );
        assert_eq!(
            cipher.decrypt(&secret_key_id("wh_sk_other"), &encrypted),
            Err(SecretEncryptionError::Decryption)
        );
    }

    #[test]
    fn versioned_ring_rotation_keeps_old_records_readable() {
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let signing_key_id = secret_key_id("wh_sk_one");
        let mut ring = WebhookSecretKeyRing::new(v1.clone(), KEY_V1);
        let first = ring.encrypt(&signing_key_id, SECRET).expect("encrypt v1");
        assert_eq!(
            ring.stored_key_id(&first).expect("stored key id"),
            Some(v1.clone())
        );

        ring.add_key(v2.clone(), KEY_V2).expect("add v2");
        assert_eq!(
            ring.decrypt(&signing_key_id, &first).expect("decrypt v1"),
            SECRET
        );
        ring.activate_key(&v2).expect("activate v2");
        let second = ring.encrypt(&signing_key_id, SECRET).expect("encrypt v2");
        assert_eq!(
            ring.stored_key_id(&second).expect("stored key id"),
            Some(v2.clone())
        );
        assert_eq!(
            ring.decrypt(&signing_key_id, &first).expect("decrypt v1"),
            SECRET
        );
        assert_eq!(
            ring.decrypt(&signing_key_id, &second).expect("decrypt v2"),
            SECRET
        );
        assert!(ring.needs_rewrap(&first));
        assert!(!ring.needs_rewrap(&second));

        let rewrapped = ring.rewrap(&signing_key_id, &first).expect("rewrap");
        assert_eq!(
            ring.stored_key_id(&rewrapped).expect("rewrapped key"),
            Some(v2.clone())
        );
        assert_eq!(
            ring.decrypt(&signing_key_id, &rewrapped)
                .expect("decrypt rewrapped"),
            SECRET
        );
        assert!(!ring.needs_rewrap(&rewrapped));
    }

    #[test]
    fn missing_retired_and_duplicate_keys_are_reported() {
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let signing_key_id = secret_key_id("wh_sk_one");
        let mut ring = WebhookSecretKeyRing::new(v1.clone(), KEY_V1);
        let old = ring.encrypt(&signing_key_id, SECRET).expect("encrypt v1");

        ring.add_key(v2.clone(), KEY_V2).expect("add v2");
        assert_eq!(
            ring.add_key(v2.clone(), KEY_V2),
            Err(SecretEncryptionError::DuplicateKeyId)
        );
        assert_eq!(
            ring.activate_key(&key_id("missing")),
            Err(SecretEncryptionError::UnknownKeyId)
        );

        ring.activate_key(&v2).expect("activate v2");
        assert_eq!(
            ring.retire_key(&v2),
            Err(SecretEncryptionError::CannotRetireActiveKey)
        );
        ring.retire_key(&v1).expect("retire v1");
        assert!(ring.is_retired(&v1));
        assert_eq!(
            ring.decrypt(&signing_key_id, &old),
            Err(SecretEncryptionError::RetiredKeyId)
        );
        assert_eq!(
            ring.activate_key(&v1),
            Err(SecretEncryptionError::RetiredKeyId)
        );
        assert_eq!(
            ring.add_key(v1.clone(), KEY_V1),
            Err(SecretEncryptionError::RetiredKeyId)
        );
        assert_eq!(ring.retire_key(&v1), Ok(()));
        assert_eq!(
            ring.retire_key(&key_id("missing")),
            Err(SecretEncryptionError::UnknownKeyId)
        );
        assert_eq!(
            ring.decrypt(&signing_key_id, &old),
            Err(SecretEncryptionError::RetiredKeyId),
            "retirement removes key material but keeps a safe tombstone"
        );
    }

    #[test]
    fn a_key_missing_from_the_ring_is_distinct_from_a_retired_key() {
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let signing_key_id = secret_key_id("wh_sk_one");
        let first_ring = WebhookSecretKeyRing::new(v1, KEY_V1);
        let encrypted = first_ring
            .encrypt(&signing_key_id, SECRET)
            .expect("encrypt");

        let second_ring = WebhookSecretKeyRing::new(v2, KEY_V2);
        assert_eq!(
            second_ring.decrypt(&signing_key_id, &encrypted),
            Err(SecretEncryptionError::UnknownKeyId)
        );
    }

    #[test]
    fn legacy_plaintext_requires_an_explicit_mode_and_rewraps() {
        let v2 = key_id("v2");
        let signing_key_id = secret_key_id("wh_sk_one");
        let without_legacy = WebhookSecretKeyRing::new(v2.clone(), KEY_V2);
        assert_eq!(
            without_legacy.decrypt(&signing_key_id, SECRET),
            Err(SecretEncryptionError::PlaintextNotAllowed)
        );
        assert_eq!(without_legacy.stored_key_id(SECRET), Ok(None));
        assert!(without_legacy.needs_rewrap(SECRET));

        let mut ring = WebhookSecretKeyRing::new(v2.clone(), KEY_V2).with_legacy_plaintext();
        assert_eq!(
            ring.decrypt(&signing_key_id, SECRET)
                .expect("legacy decrypt"),
            SECRET
        );
        assert!(ring.metadata().legacy_plaintext_enabled);
        let rewrapped = ring.rewrap(&signing_key_id, SECRET).expect("rewrap");
        assert_eq!(
            ring.stored_key_id(&rewrapped).expect("rewrapped key id"),
            Some(v2)
        );
        ring.set_legacy_plaintext(false);
        assert!(!ring.legacy_plaintext_enabled());
        assert_eq!(
            ring.decrypt(&signing_key_id, SECRET),
            Err(SecretEncryptionError::PlaintextNotAllowed)
        );
        assert_eq!(
            ring.decrypt(&signing_key_id, &rewrapped)
                .expect("decrypt rewrapped"),
            SECRET
        );
    }

    #[test]
    fn wrong_key_tampering_and_changed_aad_are_rejected() {
        let v1 = key_id("v1");
        let signing_key_id = secret_key_id("wh_sk_one");
        let ring = WebhookSecretKeyRing::new(v1.clone(), KEY_V1);
        let encrypted = ring.encrypt(&signing_key_id, SECRET).expect("encrypt");

        let wrong_key = WebhookSecretKeyRing::new(v1, KEY_V2);
        assert_eq!(
            wrong_key.decrypt(&signing_key_id, &encrypted),
            Err(SecretEncryptionError::Decryption)
        );
        assert_eq!(
            ring.decrypt(&secret_key_id("wh_sk_other"), &encrypted),
            Err(SecretEncryptionError::Decryption)
        );

        let mut parts = encrypted.split(':').map(str::to_owned).collect::<Vec<_>>();
        let mut ciphertext = URL_SAFE_NO_PAD
            .decode(parts[4].as_bytes())
            .expect("ciphertext");
        ciphertext[0] ^= 0x80;
        parts[4] = URL_SAFE_NO_PAD.encode(ciphertext);
        let tampered = parts.join(":");
        assert_eq!(
            ring.decrypt(&signing_key_id, &tampered),
            Err(SecretEncryptionError::Decryption)
        );
    }

    #[test]
    fn malformed_and_unsupported_envelopes_are_rejected_safely() {
        let ring = WebhookSecretKeyRing::new(key_id("v1"), KEY_V1);
        for stored in [
            "keldstone-whsec:",
            "keldstone-whsec:v2:abc:def:ghi",
            "keldstone-whsec:v1:",
            "keldstone-whsec:v1:bad id:AAAA:AAAA",
            "keldstone-whsec:v1:v1:not-base64:AAAA",
            "keldstone-whsec:v1:v1:AAAA:not-base64",
            "keldstone-whsec:v1:v1:AAAA:AAAA",
        ] {
            assert!(
                ring.decrypt(&secret_key_id("wh_sk_one"), stored).is_err(),
                "stored {stored:?} must fail"
            );
        }
        assert!(matches!(
            ring.decrypt(&secret_key_id("wh_sk_one"), "keldstone-whsec:v2:a:b:c"),
            Err(SecretEncryptionError::UnsupportedEnvelopeVersion)
        ));
        assert!(matches!(
            ring.decrypt(&secret_key_id("wh_sk_one"), "keldstone-whsec:v1:"),
            Err(SecretEncryptionError::MalformedEnvelope)
        ));
    }

    #[test]
    fn metadata_lists_key_states_without_key_material() {
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let mut ring = WebhookSecretKeyRing::new(v1.clone(), [0xab; 32]).with_legacy_plaintext();
        ring.add_key(v2.clone(), [0xcd; 32]).expect("add v2");
        ring.activate_key(&v2).expect("activate");
        ring.retire_key(&v1).expect("retire");

        let metadata = ring.metadata();
        assert_eq!(metadata.active_key_id, v2);
        assert_eq!(
            metadata.keys,
            vec![
                EncryptionKeyMetadata {
                    key_id: v1,
                    state: EncryptionKeyState::Retired,
                },
                EncryptionKeyMetadata {
                    key_id: v2,
                    state: EncryptionKeyState::Active,
                },
            ]
        );
        assert!(metadata.legacy_plaintext_enabled);

        let debug = format!("{ring:?}");
        assert!(debug.contains("WebhookSecretKeyRing"));
        assert!(debug.contains("v1"));
        assert!(debug.contains("v2"));
        assert!(!debug.contains("171"));
        assert!(!debug.contains("205"));
        assert!(!debug.contains("ab"));
        assert!(!debug.contains("cd"));
    }

    #[test]
    fn single_key_cipher_debug_and_errors_are_safe() {
        let cipher = SecretCipher::new_with_key_id(key_id("key1"), [0xef; 32]);
        let debug = format!("{cipher:?}");
        assert!(debug.contains("SecretCipher"));
        assert!(debug.contains("[redacted]"));
        assert!(!debug.contains("239"));
        assert!(!debug.contains("ef"));

        let error = cipher
            .decrypt(&secret_key_id("wh_sk_one"), "my-plaintext-secret")
            .expect_err("legacy mode is disabled");
        assert!(!error.to_string().contains("my-plaintext-secret"));
        assert!(!error.to_string().contains("wh_sk_one"));
    }

    #[test]
    fn encrypted_envelope_debug_redacts_ciphertext_and_nonce() {
        let cipher = SecretCipher::new([7; 32]);
        let encrypted = cipher
            .encrypt(&secret_key_id("wh_sk_one"), SECRET)
            .expect("encrypt");
        let debug = format!("{encrypted:?}");
        assert!(debug.contains("EncryptedWebhookSecret"));
        assert!(debug.contains("<encrypted;"));
        assert!(!debug.contains(SECRET));
        assert!(!debug.contains(encrypted.as_str()));
        assert!(!debug.contains("nonce"));
        assert_eq!(encrypted.key_id(), Some(EncryptionKeyId::default_key()));
    }

    #[test]
    fn single_key_cipher_converts_to_a_ring_with_legacy_support() {
        let cipher = SecretCipher::new(KEY_V1).with_legacy_plaintext();
        let ring = cipher.to_key_ring();
        assert_eq!(ring.active_key_id(), &EncryptionKeyId::default_key());
        assert!(ring.contains_key(&EncryptionKeyId::default_key()));
        assert!(ring.legacy_plaintext_enabled());
        assert_eq!(
            ring.decrypt(&secret_key_id("wh_sk_one"), SECRET)
                .expect("legacy decrypt"),
            SECRET
        );
    }

    #[test]
    fn generated_keys_have_full_length() {
        let first = SecretCipher::generate_key();
        let second = SecretCipher::generate_key();
        assert_eq!(first.len(), 32);
        assert_ne!(first, [0; 32]);
        assert_ne!(first, second);
    }

    #[test]
    fn nonce_is_fresh_for_each_record() {
        let ring = WebhookSecretKeyRing::new(key_id("v1"), KEY_V1);
        let signing_key_id = secret_key_id("wh_sk_one");
        let first = ring.encrypt(&signing_key_id, SECRET).expect("encrypt");
        let second = ring.encrypt(&signing_key_id, SECRET).expect("encrypt");
        assert_ne!(first, second);
    }
}
