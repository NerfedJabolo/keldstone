use crate::error::{TotpError, TotpResult};
use crate::keyring::{MAX_KEY_ID_LEN, TotpKeyId, TotpKeyRing};
use crate::random::random_array;
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use std::fmt;

pub(crate) const NONCE_LEN: usize = 12;
const AAD_DOMAIN: &[u8] = b"keldstone-auth-totp:totp-secret:v1:";

// Versioned key-id envelope prepended to the raw AES-GCM ciphertext. Legacy
// Keldstone 1.0 ciphertext is raw and has no envelope. The leading NUL plus a
// fixed ASCII marker makes accidental collision with random ciphertext
// negligible; the version byte leaves room for future format changes.
const ENVELOPE_MAGIC: &[u8] = b"\x00KELDSTONE_TOTP_KEY";
const ENVELOPE_VERSION: u8 = 1;

/// AES-256-GCM cipher for TOTP secrets using one key.
///
/// This is the Keldstone 1.0 single-key compatibility path. The caller provides a
/// stable 32-byte key, normally loaded from a secret manager; new ciphertext is
/// tagged with [`TotpKeyId::default_key`] unless the cipher was created with
/// [`TotpCipher::new_with_key_id`]. For rotation across multiple keys use
/// [`TotpKeyRing`].
///
/// Every call to [`TotpCipher::encrypt`] generates a fresh 96-bit nonce. The
/// associated data binds ciphertext to the owning user id so a stored secret
/// cannot be moved to another account. Debug output redacts the key; the key is
/// never logged by this crate.
#[derive(Clone)]
pub struct TotpCipher {
    key: [u8; 32],
    key_id: TotpKeyId,
}

impl TotpCipher {
    /// Create a single-key cipher from a caller-provided 32-byte key.
    ///
    /// Keep the key in a secret manager or environment-specific secret store.
    /// Losing it makes existing enrollments unreadable. Ciphertext uses the
    /// [`TotpKeyId::default_key`] identifier.
    pub fn new(key: [u8; 32]) -> Self {
        Self::new_with_key_id(TotpKeyId::default_key(), key)
    }

    /// Create a single-key cipher tagged with an explicit key identifier.
    ///
    /// This is useful when one key id from an existing rotation plan must be
    /// used without a full key ring. The identifier is metadata, not key
    /// material.
    pub fn new_with_key_id(key_id: TotpKeyId, key: [u8; 32]) -> Self {
        Self { key, key_id }
    }

    /// Generate a fresh 32-byte key suitable for [`TotpCipher::new`].
    ///
    /// Persist the result in the application's secret store rather than in the
    /// TOTP store or source code.
    pub fn generate_key() -> [u8; 32] {
        random_array()
    }

    /// Identifier stored with ciphertext produced by this cipher.
    pub fn key_id(&self) -> &TotpKeyId {
        &self.key_id
    }

    pub(crate) fn key_bytes(&self) -> &[u8; 32] {
        &self.key
    }

    /// Adapt this cipher into a one-key [`TotpKeyRing`] with legacy support.
    pub fn to_key_ring(&self) -> TotpKeyRing {
        TotpKeyRing::from(self)
    }

    /// Consume this cipher and adapt it into a one-key [`TotpKeyRing`].
    pub fn into_key_ring(self) -> TotpKeyRing {
        TotpKeyRing::from(&self)
    }

    /// Encrypt one TOTP secret, producing a fresh nonce and ciphertext.
    ///
    /// `user_id` is authenticated as associated data. The plaintext secret is
    /// not retained by the cipher, but callers should still avoid logging it.
    /// The returned record's ciphertext envelope is tagged with this cipher's
    /// key identifier.
    pub fn encrypt(&self, user_id: &str, secret: &[u8]) -> TotpResult<EncryptedSecret> {
        encrypt_secret(&self.key, user_id, secret, Some(&self.key_id))
    }

    /// Authenticate and decrypt a stored TOTP secret for `user_id`.
    ///
    /// Unversioned ciphertext written by Keldstone 1.0 (with no key identifier)
    /// is accepted by the single-key path. Ciphertext tagged with a different
    /// key identifier returns [`TotpError::UnknownKeyId`]; use a
    /// [`TotpKeyRing`] to select keys by identifier.
    ///
    /// A wrong key, a changed user id, or tampered ciphertext returns
    /// [`TotpError::Decryption`] without exposing plaintext or the key.
    pub fn decrypt(&self, user_id: &str, encrypted: &EncryptedSecret) -> TotpResult<Vec<u8>> {
        let (key_id, ciphertext) = split_encrypted_secret(encrypted)?;
        if let Some(key_id) = key_id.as_ref()
            && key_id != &self.key_id
        {
            return Err(TotpError::UnknownKeyId);
        }
        decrypt_ciphertext(&self.key, user_id, ciphertext, &encrypted.nonce)
    }
}

pub(crate) fn encrypt_secret(
    key: &[u8; 32],
    user_id: &str,
    secret: &[u8],
    key_id: Option<&TotpKeyId>,
) -> TotpResult<EncryptedSecret> {
    let (ciphertext, nonce) = encrypt_ciphertext(key, user_id, secret)?;
    Ok(match key_id {
        Some(key_id) => EncryptedSecret::with_key_id(key_id.clone(), ciphertext, nonce),
        None => EncryptedSecret::new(ciphertext, nonce),
    })
}

pub(crate) fn decrypt_secret(
    key: &[u8; 32],
    user_id: &str,
    ciphertext: &[u8],
    nonce: &[u8; NONCE_LEN],
) -> TotpResult<Vec<u8>> {
    decrypt_ciphertext(key, user_id, ciphertext, nonce)
}

fn encrypt_ciphertext(
    key: &[u8; 32],
    user_id: &str,
    secret: &[u8],
) -> TotpResult<(Vec<u8>, [u8; NONCE_LEN])> {
    let nonce = random_array::<NONCE_LEN>();
    let aad = additional_data(user_id);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| TotpError::Crypto)?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: secret,
                aad: &aad,
            },
        )
        .map_err(|_| TotpError::Encryption)?;
    Ok((ciphertext, nonce))
}

fn decrypt_ciphertext(
    key: &[u8; 32],
    user_id: &str,
    ciphertext: &[u8],
    nonce: &[u8; NONCE_LEN],
) -> TotpResult<Vec<u8>> {
    let aad = additional_data(user_id);
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| TotpError::Crypto)?;
    cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| TotpError::Decryption)
}

/// Split an encrypted secret into its optional key id and raw ciphertext.
///
/// Legacy records have no envelope and report no key id. A malformed envelope
/// is rejected instead of being reinterpreted as legacy ciphertext.
pub(crate) fn split_encrypted_secret(
    encrypted: &EncryptedSecret,
) -> TotpResult<(Option<TotpKeyId>, &[u8])> {
    Ok(match split_envelope(&encrypted.ciphertext)? {
        Some((key_id, ciphertext)) => (Some(key_id), ciphertext),
        None => (None, encrypted.ciphertext.as_slice()),
    })
}

/// Parse the versioned key-id envelope, if present.
///
/// Returns `Ok(None)` for raw legacy ciphertext. Bytes that begin with the
/// envelope marker but are malformed are an error, not legacy ciphertext.
fn split_envelope(ciphertext: &[u8]) -> TotpResult<Option<(TotpKeyId, &[u8])>> {
    let Some(rest) = ciphertext.strip_prefix(ENVELOPE_MAGIC) else {
        return Ok(None);
    };
    let (&version, rest) = rest.split_first().ok_or(TotpError::Decryption)?;
    if version != ENVELOPE_VERSION {
        return Err(TotpError::Decryption);
    }
    let (&key_id_len, rest) = rest.split_first().ok_or(TotpError::Decryption)?;
    let key_id_len = usize::from(key_id_len);
    if key_id_len == 0 || key_id_len > MAX_KEY_ID_LEN {
        return Err(TotpError::Decryption);
    }
    let key_id_bytes = rest.get(..key_id_len).ok_or(TotpError::Decryption)?;
    let ciphertext = &rest[key_id_len..];
    let key_id = std::str::from_utf8(key_id_bytes).map_err(|_| TotpError::Decryption)?;
    let key_id = TotpKeyId::new(key_id).map_err(|_| TotpError::Decryption)?;
    Ok(Some((key_id, ciphertext)))
}

impl fmt::Debug for TotpCipher {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TotpCipher")
            .field("key_id", &self.key_id)
            .field("key", &"[redacted]")
            .finish()
    }
}

/// An encrypted TOTP secret as persisted by a [`crate::TotpStore`].
///
/// `ciphertext` includes the AES-GCM authentication tag. `nonce` is unique per
/// encryption operation and is not secret. Versioned secrets carry a
/// length-delimited key-id envelope inside `ciphertext`; [`Self::key_id`]
/// resolves it. Ciphertext written by Keldstone 1.0 has no envelope and reports
/// no key identifier.
///
/// Debug output redacts the encrypted bytes and nonce. The key material itself
/// never appears in this type. The public fields and two-argument constructor
/// match the Keldstone 1.0 representation.
#[derive(Clone, PartialEq, Eq)]
pub struct EncryptedSecret {
    /// Ciphertext and authentication tag (optionally with a key-id envelope).
    pub ciphertext: Vec<u8>,
    /// 96-bit AES-GCM nonce used for this record.
    pub nonce: [u8; NONCE_LEN],
}

impl EncryptedSecret {
    /// Construct an encrypted-secret payload from raw ciphertext and a nonce.
    ///
    /// This is the Keldstone 1.0 representation: the ciphertext is unversioned
    /// and [`Self::key_id`] returns `None`. Cipher-produced secrets use the
    /// keyed envelope automatically.
    pub fn new(ciphertext: Vec<u8>, nonce: [u8; NONCE_LEN]) -> Self {
        Self { ciphertext, nonce }
    }

    /// Construct a versioned payload from a key id, raw ciphertext, and nonce.
    ///
    /// The key identifier is stored in a versioned prefix inside `ciphertext`.
    /// `ciphertext` must be the raw AES-GCM ciphertext, not an existing
    /// envelope.
    pub fn with_key_id(key_id: TotpKeyId, ciphertext: Vec<u8>, nonce: [u8; NONCE_LEN]) -> Self {
        let key_id_bytes = key_id.as_str().as_bytes();
        debug_assert!(!key_id_bytes.is_empty() && key_id_bytes.len() <= MAX_KEY_ID_LEN);
        let mut enveloped =
            Vec::with_capacity(ENVELOPE_MAGIC.len() + 2 + key_id_bytes.len() + ciphertext.len());
        enveloped.extend_from_slice(ENVELOPE_MAGIC);
        enveloped.push(ENVELOPE_VERSION);
        enveloped.push(key_id_bytes.len() as u8);
        enveloped.extend_from_slice(key_id_bytes);
        enveloped.extend_from_slice(&ciphertext);
        Self {
            ciphertext: enveloped,
            nonce,
        }
    }

    /// Identifier of the key used to encrypt this secret, if recorded.
    ///
    /// Returns `None` for legacy unversioned Keldstone 1.0 ciphertext or a
    /// malformed envelope. Decryption treats malformed envelopes as errors.
    pub fn key_id(&self) -> Option<TotpKeyId> {
        split_envelope(&self.ciphertext)
            .ok()
            .flatten()
            .map(|(key_id, _)| key_id)
    }

    /// Strip any key-id envelope, returning the raw unversioned payload.
    ///
    /// This is useful when explicitly producing a legacy-format test or
    /// migration fixture. The nonce is preserved.
    pub fn without_key_id(self) -> Self {
        match split_envelope(&self.ciphertext) {
            Ok(Some((_, ciphertext))) => Self {
                ciphertext: ciphertext.to_vec(),
                nonce: self.nonce,
            },
            _ => self,
        }
    }
}

impl fmt::Debug for EncryptedSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EncryptedSecret")
            .field("key_id", &self.key_id())
            .field(
                "ciphertext",
                &format_args!("<encrypted; {} bytes>", self.ciphertext.len()),
            )
            .field("nonce", &format_args!("<redacted>"))
            .finish()
    }
}

fn additional_data(user_id: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(AAD_DOMAIN.len() + user_id.len());
    aad.extend_from_slice(AAD_DOMAIN);
    aad.extend_from_slice(user_id.as_bytes());
    aad
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"12345678901234567890";

    #[test]
    fn encrypts_and_decrypts_round_trip() {
        let cipher = TotpCipher::new([7; 32]);
        let encrypted = cipher.encrypt("alice", SECRET).expect("encrypt");

        assert_ne!(encrypted.ciphertext, SECRET);
        assert!(
            !encrypted
                .ciphertext
                .windows(SECRET.len())
                .any(|window| window == SECRET)
        );
        assert_eq!(
            cipher.decrypt("alice", &encrypted).expect("decrypt"),
            SECRET
        );
    }

    #[test]
    fn single_key_cipher_tags_ciphertext_with_the_default_key_id() {
        let cipher = TotpCipher::new([7; 32]);
        let encrypted = cipher.encrypt("alice", SECRET).expect("encrypt");

        assert_eq!(encrypted.key_id(), Some(TotpKeyId::default_key()));
        assert_eq!(cipher.key_id(), &TotpKeyId::default_key());

        let custom =
            TotpCipher::new_with_key_id(TotpKeyId::new("custom").expect("key id"), [7; 32]);
        let custom_encrypted = custom.encrypt("alice", SECRET).expect("encrypt");
        assert_eq!(
            custom_encrypted.key_id(),
            Some(TotpKeyId::new("custom").expect("key id"))
        );
        assert_eq!(
            custom.decrypt("alice", &custom_encrypted).expect("decrypt"),
            SECRET
        );
    }

    #[test]
    fn legacy_unversioned_ciphertext_still_decrypts_with_the_single_key() {
        let cipher = TotpCipher::new([7; 32]);
        let encrypted = cipher
            .encrypt("alice", SECRET)
            .expect("encrypt")
            .without_key_id();

        assert_eq!(encrypted.key_id(), None);
        assert_eq!(
            cipher.decrypt("alice", &encrypted).expect("legacy decrypt"),
            SECRET
        );
    }

    #[test]
    fn single_key_cipher_rejects_ciphertext_tagged_for_another_key() {
        let cipher = TotpCipher::new([7; 32]);
        let encrypted = cipher.encrypt("alice", SECRET).expect("encrypt");
        let nonce = encrypted.nonce;
        let raw = encrypted.without_key_id();
        let encrypted = EncryptedSecret::with_key_id(
            TotpKeyId::new("other").expect("key id"),
            raw.ciphertext,
            nonce,
        );

        assert_eq!(
            cipher.decrypt("alice", &encrypted),
            Err(TotpError::UnknownKeyId)
        );
    }

    #[test]
    fn empty_and_malformed_envelopes_are_rejected_safely() {
        let cipher = TotpCipher::new([7; 32]);
        let encrypted = cipher.encrypt("alice", SECRET).expect("encrypt");

        let mut malformed = encrypted.clone();
        malformed.ciphertext = ENVELOPE_MAGIC.to_vec();
        assert_eq!(malformed.key_id(), None);
        assert_eq!(
            cipher.decrypt("alice", &malformed),
            Err(TotpError::Decryption)
        );

        let mut unsupported = encrypted;
        let version_index = ENVELOPE_MAGIC.len();
        unsupported.ciphertext[version_index] = ENVELOPE_VERSION + 1;
        assert_eq!(
            cipher.decrypt("alice", &unsupported),
            Err(TotpError::Decryption)
        );

        let raw = EncryptedSecret::new(vec![1, 2, 3], [9; NONCE_LEN]);
        assert_eq!(raw.key_id(), None);
        assert_eq!(
            raw.clone(),
            EncryptedSecret::new(vec![1, 2, 3], [9; NONCE_LEN])
        );
    }

    #[test]
    fn legacy_struct_literal_and_two_argument_new_remain_compatible() {
        let raw = EncryptedSecret {
            ciphertext: vec![1, 2, 3],
            nonce: [4; NONCE_LEN],
        };
        assert_eq!(raw, EncryptedSecret::new(vec![1, 2, 3], [4; NONCE_LEN]));
        assert_eq!(raw.ciphertext, vec![1, 2, 3]);
        assert_eq!(raw.nonce, [4; NONCE_LEN]);
        assert_eq!(raw.key_id(), None);
    }

    #[test]
    fn with_key_id_and_without_key_id_round_trip() {
        let keyed = EncryptedSecret::with_key_id(
            TotpKeyId::new("v2").expect("key id"),
            vec![1, 2, 3],
            [4; NONCE_LEN],
        );
        assert_eq!(keyed.key_id(), Some(TotpKeyId::new("v2").expect("key id")));
        assert_eq!(
            keyed.clone().without_key_id(),
            EncryptedSecret::new(vec![1, 2, 3], [4; NONCE_LEN])
        );
    }

    #[test]
    fn nonce_is_fresh_for_each_record() {
        let cipher = TotpCipher::new([9; 32]);
        let first = cipher.encrypt("alice", SECRET).expect("encrypt");
        let second = cipher.encrypt("alice", SECRET).expect("encrypt");

        assert_ne!(first.nonce, second.nonce);
        assert_ne!(first.ciphertext, second.ciphertext);
    }

    #[test]
    fn ciphertext_is_bound_to_the_user_id() {
        let cipher = TotpCipher::new([3; 32]);
        let encrypted = cipher.encrypt("alice", SECRET).expect("encrypt");

        assert_eq!(
            cipher.decrypt("bob", &encrypted),
            Err(TotpError::Decryption)
        );
    }

    #[test]
    fn wrong_key_and_tampering_are_rejected() {
        let cipher = TotpCipher::new([4; 32]);
        let other_key = TotpCipher::new([5; 32]);
        let encrypted = cipher.encrypt("alice", SECRET).expect("encrypt");

        assert_eq!(
            other_key.decrypt("alice", &encrypted),
            Err(TotpError::Decryption)
        );

        let mut tampered = encrypted.clone();
        let last = tampered.ciphertext.len() - 1;
        tampered.ciphertext[last] ^= 0x80;
        assert_eq!(
            cipher.decrypt("alice", &tampered),
            Err(TotpError::Decryption)
        );
    }

    #[test]
    fn debug_redacts_the_key_and_ciphertext() {
        let cipher = TotpCipher::new([0xab; 32]);
        let debug = format!("{cipher:?}");
        assert!(debug.contains("[redacted]"));
        assert!(!debug.contains("ab"));

        let encrypted = cipher.encrypt("alice", SECRET).expect("encrypt");
        let debug = format!("{encrypted:?}");
        assert!(debug.contains("<encrypted;"));
        assert!(debug.contains("default"));
        assert!(!debug.contains("12345678901234567890"));
    }

    #[test]
    fn generated_keys_have_full_length() {
        let first = TotpCipher::generate_key();
        let second = TotpCipher::generate_key();
        assert_eq!(first.len(), 32);
        assert_ne!(first, [0; 32]);
        assert_ne!(first, second);
    }
}
