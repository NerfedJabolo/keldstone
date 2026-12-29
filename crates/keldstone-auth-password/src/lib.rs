//! Argon2id password hashing for Keldstone authentication.
//!
//! The crate uses the RustCrypto `argon2` implementation, PHC string hashes,
//! unique random salts, and the OWASP baseline Argon2id parameters by default.
//! Password work runs on Tokio's blocking pool in the async helpers.

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _};
use argon2::{Algorithm, Argon2, Params, Version};
use zeroize::Zeroize;

/// Maximum password length accepted by this crate.
pub const MAX_PASSWORD_BYTES: usize = 1024;

/// Password hashing or verification failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordError {
    /// Invalid Argon2 parameters.
    InvalidParameters,
    /// Password exceeds the bounded input length.
    PasswordTooLong,
    /// Hashing failed.
    Hash,
    /// The blocking worker failed.
    TaskJoin,
}

impl std::fmt::Display for PasswordError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidParameters => "invalid Argon2 parameters",
            Self::PasswordTooLong => "password exceeds the maximum supported length",
            Self::Hash => "password hashing failed",
            Self::TaskJoin => "password hashing worker failed",
        })
    }
}

impl std::error::Error for PasswordError {}

/// Argon2id hasher with configurable cost parameters.
#[derive(Clone)]
pub struct PasswordHasher {
    argon: Argon2<'static>,
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
}

impl Default for PasswordHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl PasswordHasher {
    /// Create an Argon2id hasher using OWASP baseline parameters.
    ///
    /// The defaults are 19 MiB memory, 2 iterations, and 1 lane.
    pub fn new() -> Self {
        let params = Params::default();
        Self {
            argon: Argon2::new(Algorithm::Argon2id, Version::V0x13, params),
            memory_kib: Params::DEFAULT_M_COST,
            iterations: Params::DEFAULT_T_COST,
            parallelism: Params::DEFAULT_P_COST,
        }
    }

    /// Create a hasher with explicit Argon2id cost parameters.
    pub fn with_params(
        memory_kib: u32,
        iterations: u32,
        parallelism: u32,
    ) -> Result<Self, PasswordError> {
        let params = Params::new(memory_kib, iterations, parallelism, None)
            .map_err(|_| PasswordError::InvalidParameters)?;
        Ok(Self {
            argon: Argon2::new(Algorithm::Argon2id, Version::V0x13, params),
            memory_kib,
            iterations,
            parallelism,
        })
    }

    /// Hash a password on the current thread.
    pub fn hash_sync(&self, password: &[u8]) -> Result<String, PasswordError> {
        if password.len() > MAX_PASSWORD_BYTES {
            return Err(PasswordError::PasswordTooLong);
        }
        self.argon
            .hash_password(password)
            .map(|hash| hash.to_string())
            .map_err(|_| PasswordError::Hash)
    }

    /// Verify a password against a PHC hash on the current thread.
    ///
    /// Malformed hashes and wrong passwords return `Ok(false)`.
    pub fn verify_sync(&self, password: &[u8], hash: &str) -> Result<bool, PasswordError> {
        if password.len() > MAX_PASSWORD_BYTES {
            return Err(PasswordError::PasswordTooLong);
        }
        let Ok(parsed) = PasswordHash::new(hash) else {
            return Ok(false);
        };
        Ok(self.argon.verify_password(password, &parsed).is_ok())
    }

    /// Hash a password on Tokio's blocking pool.
    pub async fn hash(
        &self,
        password: impl Into<String> + Send + 'static,
    ) -> Result<String, PasswordError> {
        let password = password.into();
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut bytes = password.into_bytes();
            let result = this.hash_sync(&bytes);
            bytes.zeroize();
            result
        })
        .await
        .map_err(|_| PasswordError::TaskJoin)?
    }

    /// Verify a password against a PHC hash on Tokio's blocking pool.
    pub async fn verify(
        &self,
        password: impl Into<String> + Send + 'static,
        hash: impl Into<String> + Send + 'static,
    ) -> Result<bool, PasswordError> {
        let password = password.into();
        let hash = hash.into();
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut bytes = password.into_bytes();
            let result = this.verify_sync(&bytes, &hash);
            bytes.zeroize();
            result
        })
        .await
        .map_err(|_| PasswordError::TaskJoin)?
    }

    /// Whether a stored PHC hash should be replaced with current parameters.
    pub fn needs_rehash(&self, hash: &str) -> bool {
        let Ok(parsed) = PasswordHash::new(hash) else {
            return true;
        };
        parsed.algorithm.as_str() != "argon2id"
            || parsed.version != Some(19)
            || parsed.params.get_decimal("m") != Some(self.memory_kib)
            || parsed.params.get_decimal("t") != Some(self.iterations)
            || parsed.params.get_decimal("p") != Some(self.parallelism)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hashes_and_verifies_with_argon2id() {
        let hasher = PasswordHasher::with_params(4096, 1, 1).unwrap();
        let hash = hasher.hash("correct horse").await.unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(hasher.verify("correct horse", hash.clone()).await.unwrap());
        assert!(!hasher.verify("wrong horse", hash.clone()).await.unwrap());
        assert!(
            !hasher
                .verify("correct horse", "not-a-phc-hash")
                .await
                .unwrap()
        );
        assert!(!hasher.needs_rehash(&hash));
        assert!(PasswordHasher::new().needs_rehash(&hash));
    }

    #[tokio::test]
    async fn defaults_use_owasp_parameters_and_bounded_passwords() {
        let hasher = PasswordHasher::new();
        let hash = hasher.hash("password").await.unwrap();
        assert!(hash.contains("m=19456,t=2,p=1"), "hash was {hash}");
        assert_eq!(
            hasher.hash_sync(&vec![b'a'; MAX_PASSWORD_BYTES + 1]),
            Err(PasswordError::PasswordTooLong)
        );
    }
}
