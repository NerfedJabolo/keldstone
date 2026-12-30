//! TOTP and single-use recovery-code authentication for Keldstone.
//!
//! This companion crate implements RFC 6238 TOTP with an optional verification
//! skew window, atomic replay prevention, AES-256-GCM encrypted secret storage,
//! and hashed single-use recovery codes. Secrets can be encrypted with a
//! versioned [`TotpKeyRing`] so keys rotate without making existing enrollments
//! unreadable; the single-key [`TotpCipher`] API remains available.
//!
//! Enrollments are application-owned through [`TotpStore`]. [`MemoryTotpStore`]
//! is provided for tests and single-process applications; a persistent store
//! must implement the same trait and honor its compare-and-swap contract.
//! Plaintext TOTP secrets and recovery codes are returned only from enrollment
//! and regeneration; the store receives ciphertext and digests.
//!
//! The optional `sqlx` feature adds `SqlxTotpStore` with a fixed
//! `keldstone_auth_totp` table and setup/migration helpers. Driver features
//! `sqlite`, `postgres`, and `mysql` select the SQLx backend; all persist only
//! ciphertext, the key identifier, recovery-code digests, and enrollment
//! metadata. Existing 1.0 tables gain a nullable `key_id` column additively.
//!
//! For rotation, construct a [`TotpKeyRing`] with the new active key and the
//! previous key still available for decryption. Successful confirmation and
//! verification opportunistically rewrap records onto the active key, and
//! [`TotpService::rewrap_secret`] performs the same operation explicitly. A
//! key can be retired only after every record referencing it has been
//! rewrapped.
//!
//! ```no_run
//! use keldstone_auth_totp::{MemoryTotpStore, TotpCipher, TotpConfig, TotpService};
//!
//! # async fn example() -> Result<(), keldstone_auth_totp::TotpError> {
//! let cipher = TotpCipher::new([7; 32]); // load a 32-byte key from a secret store
//! let service = TotpService::new(
//!     MemoryTotpStore::new(),
//!     cipher,
//!     TotpConfig::new("Example App"),
//! );
//!
//! let enrollment = service.enroll("user-123").await?;
//! // Show enrollment.provisioning_uri and enrollment.recovery_codes once, then
//! // discard them. The pending enrollment does not verify until confirmed.
//! service.confirm("user-123", "123456").await?;
//! # let _ = enrollment;
//! # Ok(())
//! # }
//! ```
//!
//! Callers must authorize enrollment changes, rate-limit verification and
//! recovery attempts, and never log secrets, provisioning URIs, recovery codes,
//! cipher keys, or submitted codes.

mod base32;
mod cipher;
mod error;
mod keyring;
mod random;
mod recovery;
mod service;
#[cfg(feature = "sqlx")]
mod sqlx_store;
mod store;
mod totp;

pub use base32::{base32_decode, base32_encode};
pub use cipher::{EncryptedSecret, TotpCipher};
pub use error::{TotpError, TotpResult};
pub use keyring::{
    DEFAULT_KEY_ID, MAX_KEY_ID_LEN, TotpKeyId, TotpKeyMetadata, TotpKeyRing, TotpKeyRingMetadata,
    TotpKeyState,
};
pub use recovery::{DEFAULT_RECOVERY_CODE_COUNT, RecoveryCodes};
pub use service::{
    DEFAULT_SKEW_STEPS, Enrollment, MAX_SKEW_STEPS, RewrapOutcome, TotpConfig, TotpService,
};
#[cfg(feature = "sqlx")]
pub use sqlx_store::{SqlxRowsAffected, SqlxTotpStore, TOTP_SCHEMA_SQL, migrate_totp, setup_totp};
#[cfg(all(feature = "sqlx", feature = "mysql"))]
pub use sqlx_store::{migrate_totp_mysql, setup_totp_mysql};
#[cfg(all(feature = "sqlx", feature = "postgres"))]
pub use sqlx_store::{migrate_totp_postgres, setup_totp_postgres};
#[cfg(all(feature = "sqlx", feature = "sqlite"))]
pub use sqlx_store::{migrate_totp_sqlite, setup_totp_sqlite};
pub use store::{MemoryTotpStore, TotpRecord, TotpStatus, TotpStore, TotpStoreFuture};
pub use totp::{
    DEFAULT_DIGITS, DEFAULT_PERIOD_SECONDS, MAX_DIGITS, MIN_DIGITS, TotpAlgorithm, TotpParameters,
    hotp, provisioning_uri, totp,
};

use crate::random::fill_random;

/// Number of bytes in a newly generated TOTP secret.
pub const TOTP_SECRET_BYTES: usize = 20;

/// Generate a fresh TOTP secret with the operating system CSPRNG.
///
/// The default length is 20 bytes (160 random bits). Enrollment calls this
/// automatically; it is public for applications that need to import an
/// existing authenticator secret.
pub fn generate_secret() -> Vec<u8> {
    let mut secret = vec![0_u8; TOTP_SECRET_BYTES];
    fill_random(&mut secret);
    secret
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_secrets_have_expected_length_and_are_distinct() {
        let first = generate_secret();
        let second = generate_secret();
        assert_eq!(first.len(), TOTP_SECRET_BYTES);
        assert_ne!(first, second);
    }

    #[test]
    fn public_error_messages_do_not_include_code_material() {
        for error in [
            TotpError::NotEnrolled,
            TotpError::NotPending,
            TotpError::NotActive,
            TotpError::AlreadyEnrolled,
            TotpError::InvalidCode,
            TotpError::CodeReplayed,
            TotpError::InvalidRecoveryCode,
            TotpError::InvalidConfiguration("digits must be between 6 and 8"),
            TotpError::InvalidBase32,
            TotpError::Crypto,
            TotpError::Encryption,
            TotpError::Decryption,
            TotpError::InvalidKeyId,
            TotpError::UnknownKeyId,
            TotpError::RetiredKeyId,
            TotpError::DuplicateKeyId,
            TotpError::CannotRetireActiveKey,
            TotpError::MissingLegacyKey,
            TotpError::Store,
            TotpError::Conflict,
        ] {
            let message = error.to_string();
            assert!(!message.contains("123456"));
            assert!(!message.contains("secret="));
        }
    }
}
