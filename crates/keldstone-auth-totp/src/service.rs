use crate::cipher::TotpCipher;
use crate::error::{TotpError, TotpResult};
use crate::keyring::{TotpKeyId, TotpKeyRing, TotpKeyRingMetadata};
use crate::recovery::{self, RecoveryCodes};
use crate::store::{TotpRecord, TotpStatus, TotpStore};
use crate::totp::{
    self, DEFAULT_DIGITS, DEFAULT_PERIOD_SECONDS, MAX_DIGITS, MIN_DIGITS, TotpAlgorithm,
    TotpParameters,
};
use keldstone_clock::{Clock, SystemClock};
use std::fmt;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use subtle::ConstantTimeEq;

/// Default accepted time steps on either side of the current step.
pub const DEFAULT_SKEW_STEPS: u64 = 1;
/// Maximum accepted skew steps on either side of the current step.
pub const MAX_SKEW_STEPS: u64 = 10;

/// Configuration for [`TotpService`].
///
/// The issuer is embedded in provisioning URIs. `skew` is the number of time
/// steps accepted before and after the current step. Recovery codes are
/// generated when an enrollment is created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TotpConfig {
    issuer: String,
    period: u64,
    digits: u32,
    algorithm: TotpAlgorithm,
    skew: u64,
    recovery_code_count: usize,
}

impl TotpConfig {
    /// Create a configuration with Keldstone defaults: SHA1, 30-second period,
    /// 6 digits, one skew step, and 10 recovery codes.
    pub fn new(issuer: impl Into<String>) -> Self {
        Self {
            issuer: issuer.into(),
            period: DEFAULT_PERIOD_SECONDS,
            digits: DEFAULT_DIGITS,
            algorithm: TotpAlgorithm::Sha1,
            skew: DEFAULT_SKEW_STEPS,
            recovery_code_count: recovery::DEFAULT_RECOVERY_CODE_COUNT,
        }
    }

    /// Set the TOTP time step in seconds.
    pub fn with_period(mut self, period: u64) -> Self {
        self.period = period;
        self
    }

    /// Set the number of TOTP digits (6 through 8).
    pub fn with_digits(mut self, digits: u32) -> Self {
        self.digits = digits;
        self
    }

    /// Set the HMAC hash algorithm.
    pub fn with_algorithm(mut self, algorithm: TotpAlgorithm) -> Self {
        self.algorithm = algorithm;
        self
    }

    /// Set the number of time steps accepted on either side of the current step.
    pub fn with_skew(mut self, skew: u64) -> Self {
        self.skew = skew;
        self
    }

    /// Set the number of recovery codes generated per enrollment.
    pub fn with_recovery_code_count(mut self, recovery_code_count: usize) -> Self {
        self.recovery_code_count = recovery_code_count;
        self
    }

    /// Application name embedded in provisioning URIs.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// TOTP time step in seconds.
    pub fn period(&self) -> u64 {
        self.period
    }

    /// Number of TOTP digits.
    pub fn digits(&self) -> u32 {
        self.digits
    }

    /// HMAC hash algorithm.
    pub fn algorithm(&self) -> TotpAlgorithm {
        self.algorithm
    }

    /// Accepted steps on either side of the current step.
    pub fn skew(&self) -> u64 {
        self.skew
    }

    /// Number of recovery codes generated per enrollment.
    pub fn recovery_code_count(&self) -> usize {
        self.recovery_code_count
    }

    /// TOTP parameters for new enrollments.
    pub fn parameters(&self) -> TotpParameters {
        TotpParameters {
            period: self.period,
            digits: self.digits,
            algorithm: self.algorithm,
        }
    }

    /// Validate configuration before use.
    pub fn validate(&self) -> TotpResult<()> {
        if self.issuer.trim().is_empty() {
            return Err(TotpError::InvalidConfiguration("issuer must not be empty"));
        }
        if self.period == 0 {
            return Err(TotpError::InvalidConfiguration(
                "period must be greater than zero",
            ));
        }
        if !(MIN_DIGITS..=MAX_DIGITS).contains(&self.digits) {
            return Err(TotpError::InvalidConfiguration(
                "digits must be between 6 and 8",
            ));
        }
        if self.skew > MAX_SKEW_STEPS {
            return Err(TotpError::InvalidConfiguration(
                "skew must be at most 10 steps",
            ));
        }
        if self.recovery_code_count == 0 {
            return Err(TotpError::InvalidConfiguration(
                "recovery code count must be greater than zero",
            ));
        }
        Ok(())
    }
}

impl Default for TotpConfig {
    fn default() -> Self {
        Self::new("Keldstone")
    }
}

/// A newly created TOTP enrollment.
///
/// `secret`, `provisioning_uri`, and `recovery_codes` are plaintext material
/// shown once. Debug output is redacted; do not log this value.
#[derive(Clone, PartialEq, Eq)]
pub struct Enrollment {
    /// Base32-encoded TOTP secret for manual entry or QR-code generation.
    pub secret: String,
    /// `otpauth://totp/...` URI that contains the secret.
    pub provisioning_uri: String,
    /// One-time recovery codes stored only as digests by the service.
    pub recovery_codes: RecoveryCodes,
}

impl fmt::Debug for Enrollment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Enrollment")
            .field("secret", &"[redacted]")
            .field("provisioning_uri", &"[redacted]")
            .field("recovery_codes", &self.recovery_codes)
            .finish()
    }
}

/// Result of explicitly rewrapping one enrollment onto the active key.
///
/// Contains only key identifiers and the record revision, never key material
/// or TOTP secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewrapOutcome {
    /// Key identifier recorded before the operation.
    pub previous_key_id: Option<TotpKeyId>,
    /// Active key identifier after the operation.
    pub key_id: TotpKeyId,
    /// Whether the stored ciphertext was replaced. `false` means the secret
    /// already used the active key and the revision was left unchanged.
    pub rewrapped: bool,
    /// Revision of the record after the operation.
    pub revision: u64,
}

/// TOTP enrollment, verification, recovery, and disable service.
///
/// The service stores only encrypted TOTP secrets and digest-form recovery
/// codes. Callers must authorize operations, rate-limit verification attempts,
/// and present codes only over a secure channel.
pub struct TotpService<S: TotpStore> {
    store: Arc<S>,
    key_ring: Arc<RwLock<TotpKeyRing>>,
    config: TotpConfig,
    clock: Arc<dyn Clock>,
}

impl<S: TotpStore> Clone for TotpService<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            key_ring: Arc::clone(&self.key_ring),
            config: self.config.clone(),
            clock: Arc::clone(&self.clock),
        }
    }
}

impl<S: TotpStore> TotpService<S> {
    /// Create a service using the system clock and a single-key cipher.
    ///
    /// This is the Keldstone 1.0-compatible path: the cipher's key is placed in a
    /// one-key [`TotpKeyRing`] and configured as the legacy key, so unversioned
    /// records remain readable. Use [`TotpService::with_key_ring`] for explicit
    /// key rotation. The configuration is validated when enrollment or
    /// recovery-code regeneration starts. Use [`TotpService::with_clock`] for
    /// deterministic tests or custom time sources.
    pub fn new(store: S, cipher: TotpCipher, config: TotpConfig) -> Self {
        Self::with_key_ring(store, TotpKeyRing::from(&cipher), config)
    }

    /// Create a service with an explicit versioned key ring.
    ///
    /// The ring's active key encrypts new secrets. Older keys and the optional
    /// legacy key remain available for decryption until retired. The
    /// configuration is validated when enrollment or recovery-code
    /// regeneration starts.
    pub fn with_key_ring(store: S, key_ring: TotpKeyRing, config: TotpConfig) -> Self {
        Self {
            store: Arc::new(store),
            key_ring: Arc::new(RwLock::new(key_ring)),
            config,
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Alias for [`TotpService::with_key_ring`].
    pub fn new_with_key_ring(store: S, key_ring: TotpKeyRing, config: TotpConfig) -> Self {
        Self::with_key_ring(store, key_ring, config)
    }

    /// Replace the clock used for enrollment timestamps and verification.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Read the service configuration.
    pub fn config(&self) -> &TotpConfig {
        &self.config
    }

    /// Replace the encryption key ring used by this service.
    ///
    /// Clones of the service share the ring, so this takes effect for every
    /// clone and future operation. The replacement ring must still contain
    /// every key that existing records reference; otherwise decryption fails
    /// with [`TotpError::UnknownKeyId`] or [`TotpError::RetiredKeyId`].
    pub fn configure_key_ring(&self, key_ring: TotpKeyRing) {
        *self.write_key_ring() = key_ring;
    }

    /// Return safe metadata for the key ring (identifiers and states only).
    pub fn key_ring_metadata(&self) -> TotpKeyRingMetadata {
        self.read_key_ring().metadata()
    }

    /// Identifier of the key used for new encryptions.
    pub fn active_key_id(&self) -> TotpKeyId {
        self.read_key_ring().active_key_id().clone()
    }

    /// Add a decryption-capable key to the ring without activating it.
    ///
    /// Use [`TotpService::activate_encryption_key`] after adding a key to make
    /// it the encryption key for new enrollments.
    pub fn add_encryption_key(&self, key_id: TotpKeyId, key: [u8; 32]) -> TotpResult<()> {
        self.write_key_ring().add_key(key_id, key)
    }

    /// Make an existing key active for new encryptions.
    ///
    /// The previous active key stays decrypt-capable until it is retired with
    /// [`TotpService::retire_encryption_key`].
    pub fn activate_encryption_key(&self, key_id: &TotpKeyId) -> TotpResult<()> {
        self.write_key_ring().activate_key(key_id)
    }

    /// Add and activate a new key in one step.
    ///
    /// The previous active key remains available for decryption during the
    /// grace period. Existing records are rewrapped when they next verify
    /// successfully or when [`TotpService::rewrap_secret`] is called.
    pub fn rotate_encryption_key(
        &self,
        new_key_id: TotpKeyId,
        new_key: [u8; 32],
    ) -> TotpResult<()> {
        let mut key_ring = self.write_key_ring();
        key_ring.add_key(new_key_id.clone(), new_key)?;
        key_ring.activate_key(&new_key_id)
    }

    /// Retire a key after every record that references it has been rewrapped.
    ///
    /// Retiring the active key fails with [`TotpError::CannotRetireActiveKey`].
    /// Records that still reference a retired key fail with
    /// [`TotpError::RetiredKeyId`]. The retired identifier cannot be reused.
    pub fn retire_encryption_key(&self, key_id: &TotpKeyId) -> TotpResult<()> {
        self.write_key_ring().retire_key(key_id)
    }

    /// Configure the key used for unversioned Keldstone 1.0 records.
    pub fn set_legacy_encryption_key(&self, key: [u8; 32]) {
        self.write_key_ring().set_legacy_key(key);
    }

    /// Remove the legacy unversioned key, returning whether one was configured.
    pub fn clear_legacy_encryption_key(&self) -> bool {
        self.write_key_ring().clear_legacy_key()
    }

    /// Whether a legacy key for unversioned Keldstone 1.0 records is configured.
    pub fn legacy_key_configured(&self) -> bool {
        self.read_key_ring().legacy_key_configured()
    }

    /// Create a pending enrollment with a fresh secret and recovery codes.
    ///
    /// The secret is returned as base32 together with a provisioning URI and
    /// single-use recovery codes. The store receives the encrypted secret and
    /// recovery-code digests only. The code used to call
    /// [`TotpService::confirm`] is consumed and cannot be replayed by
    /// [`TotpService::verify`].
    pub async fn enroll(&self, user_id: &str) -> TotpResult<Enrollment> {
        self.config.validate()?;
        let parameters = self.config.parameters();
        let secret = crate::generate_secret();
        let encrypted_secret = self.read_key_ring().encrypt(user_id, &secret)?;
        let provisioning_uri =
            totp::provisioning_uri(self.config.issuer(), user_id, &secret, &parameters)?;
        let generated = recovery::generate(self.config.recovery_code_count());

        let record = TotpRecord {
            user_id: user_id.to_owned(),
            secret: encrypted_secret,
            parameters,
            status: TotpStatus::Pending,
            last_used_counter: None,
            recovery_code_hashes: generated.hashes,
            created_at: self.clock.now_unix(),
            confirmed_at: None,
            revision: 0,
        };
        if !self.store.insert(record).await? {
            return Err(TotpError::AlreadyEnrolled);
        }

        Ok(Enrollment {
            secret: crate::base32_encode(&secret),
            provisioning_uri,
            recovery_codes: generated.codes,
        })
    }

    /// Activate a pending enrollment after verifying a TOTP code.
    ///
    /// The accepted time-step counter is recorded so the same code cannot be
    /// replayed immediately by [`TotpService::verify`].
    pub async fn confirm(&self, user_id: &str, code: &str) -> TotpResult<()> {
        let record = self
            .store
            .get(user_id)
            .await?
            .ok_or(TotpError::NotEnrolled)?;
        if record.status != TotpStatus::Pending {
            return Err(TotpError::NotPending);
        }
        self.accept_code(record, code, true).await
    }

    /// Verify an active enrollment's TOTP code and consume its time step.
    ///
    /// The code must belong to the current step or a configured skew step and
    /// its counter must be greater than the last accepted counter.
    pub async fn verify(&self, user_id: &str, code: &str) -> TotpResult<()> {
        let record = self
            .store
            .get(user_id)
            .await?
            .ok_or(TotpError::NotEnrolled)?;
        if record.status != TotpStatus::Active {
            return Err(TotpError::NotActive);
        }
        self.accept_code(record, code, false).await
    }

    /// Consume one single-use recovery code for an active enrollment.
    ///
    /// Input is matched case-insensitively and separators such as `-` or
    /// whitespace are ignored. Only the SHA-256 digest is stored; a consumed
    /// code is removed atomically with optimistic concurrency.
    pub async fn recover(&self, user_id: &str, code: &str) -> TotpResult<()> {
        let record = self
            .store
            .get(user_id)
            .await?
            .ok_or(TotpError::NotEnrolled)?;
        if record.status != TotpStatus::Active {
            return Err(TotpError::NotActive);
        }
        let Some(index) = recovery::find_matching_index(&record.recovery_code_hashes, code) else {
            return Err(TotpError::InvalidRecoveryCode);
        };

        let expected_revision = record.revision;
        let mut updated = record;
        updated.recovery_code_hashes.remove(index);
        updated.revision = next_revision(expected_revision)?;
        self.compare_and_swap(updated, expected_revision).await
    }

    /// Replace all recovery codes for an active enrollment.
    ///
    /// Previously issued recovery codes are revoked. The new codes are
    /// returned in plaintext once and stored as digests.
    pub async fn regenerate_recovery_codes(&self, user_id: &str) -> TotpResult<RecoveryCodes> {
        self.config.validate()?;
        let record = self
            .store
            .get(user_id)
            .await?
            .ok_or(TotpError::NotEnrolled)?;
        if record.status != TotpStatus::Active {
            return Err(TotpError::NotActive);
        }
        let generated = recovery::generate(self.config.recovery_code_count());

        let expected_revision = record.revision;
        let mut updated = record;
        updated.recovery_code_hashes = generated.hashes;
        updated.revision = next_revision(expected_revision)?;
        self.compare_and_swap(updated, expected_revision).await?;
        Ok(generated.codes)
    }

    /// Delete an enrollment and revoke its secret and recovery codes.
    ///
    /// Callers must require appropriate authorization before calling this
    /// method. Returns [`TotpError::NotEnrolled`] when no enrollment exists.
    pub async fn disable(&self, user_id: &str) -> TotpResult<()> {
        if self.store.delete(user_id).await? {
            Ok(())
        } else {
            Err(TotpError::NotEnrolled)
        }
    }

    /// Re-encrypt one enrollment's secret with the active key.
    ///
    /// This does not verify a TOTP code or consume a replay step. Callers must
    /// authorize the operation. It is safe to call on any enrollment (pending
    /// or active) and is a no-op when the secret already uses the active key.
    /// Unversioned 1.0 records require a configured legacy key. If the record
    /// was encrypted with a retired or unknown key, the operation fails with
    /// [`TotpError::RetiredKeyId`] or [`TotpError::UnknownKeyId`].
    pub async fn rewrap_secret(&self, user_id: &str) -> TotpResult<RewrapOutcome> {
        let record = self
            .store
            .get(user_id)
            .await?
            .ok_or(TotpError::NotEnrolled)?;
        let previous_key_id = record.secret.key_id();

        let (key_id, new_secret) = {
            let key_ring = self.read_key_ring();
            let secret = key_ring.decrypt(&record.user_id, &record.secret)?;
            if !key_ring.needs_rewrap(&record.secret) {
                return Ok(RewrapOutcome {
                    previous_key_id,
                    key_id: key_ring.active_key_id().clone(),
                    rewrapped: false,
                    revision: record.revision,
                });
            }
            let new_secret = key_ring.encrypt(&record.user_id, &secret)?;
            (key_ring.active_key_id().clone(), new_secret)
        };

        let expected_revision = record.revision;
        let mut updated = record;
        updated.secret = new_secret;
        updated.revision = next_revision(expected_revision)?;
        let revision = updated.revision;
        self.compare_and_swap(updated, expected_revision).await?;
        Ok(RewrapOutcome {
            previous_key_id,
            key_id,
            rewrapped: true,
            revision,
        })
    }

    async fn accept_code(&self, record: TotpRecord, code: &str, activate: bool) -> TotpResult<()> {
        let secret = self
            .read_key_ring()
            .decrypt(&record.user_id, &record.secret)?;
        let now = self.clock.now_unix();
        let outcome = match_totp_code(
            &secret,
            &record.parameters,
            code,
            now,
            self.config.skew(),
            record.last_used_counter,
        )?;
        let counter = match outcome {
            CodeMatch::Accepted(counter) => counter,
            CodeMatch::Replayed => return Err(TotpError::CodeReplayed),
            CodeMatch::Invalid => return Err(TotpError::InvalidCode),
        };

        let expected_revision = record.revision;
        let mut updated = record;
        {
            let key_ring = self.read_key_ring();
            if key_ring.needs_rewrap(&updated.secret) {
                updated.secret = key_ring.encrypt(&updated.user_id, &secret)?;
            }
        }
        updated.last_used_counter = Some(counter);
        if activate {
            updated.status = TotpStatus::Active;
            updated.confirmed_at = Some(now);
        }
        updated.revision = next_revision(expected_revision)?;
        self.compare_and_swap(updated, expected_revision).await
    }

    async fn compare_and_swap(&self, record: TotpRecord, expected_revision: u64) -> TotpResult<()> {
        if self
            .store
            .compare_and_swap(record, expected_revision)
            .await?
        {
            Ok(())
        } else {
            Err(TotpError::Conflict)
        }
    }

    fn read_key_ring(&self) -> RwLockReadGuard<'_, TotpKeyRing> {
        self.key_ring
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_key_ring(&self) -> RwLockWriteGuard<'_, TotpKeyRing> {
        self.key_ring
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn next_revision(revision: u64) -> TotpResult<u64> {
    revision.checked_add(1).ok_or(TotpError::Conflict)
}

enum CodeMatch {
    Accepted(u64),
    Replayed,
    Invalid,
}

fn match_totp_code(
    secret: &[u8],
    parameters: &TotpParameters,
    code: &str,
    unix_time: u64,
    skew: u64,
    last_used_counter: Option<u64>,
) -> TotpResult<CodeMatch> {
    parameters.validate()?;
    if skew > MAX_SKEW_STEPS {
        return Err(TotpError::InvalidConfiguration(
            "skew must be at most 10 steps",
        ));
    }
    let code = code.trim();
    if code.len() != parameters.digits as usize || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(CodeMatch::Invalid);
    }

    let current = unix_time / parameters.period;
    let start = current.saturating_sub(skew);
    let end = current.saturating_add(skew);
    let mut accepted = None;
    let mut replayed = false;

    for counter in start..=end {
        let candidate = totp::hotp(secret, counter, parameters.digits, parameters.algorithm)?;
        if bool::from(candidate.as_bytes().ct_eq(code.as_bytes())) {
            if last_used_counter.is_none_or(|last_used| counter > last_used) {
                accepted = Some(accepted.map_or(counter, |previous: u64| previous.max(counter)));
            } else {
                replayed = true;
            }
        }
    }

    Ok(if let Some(counter) = accepted {
        CodeMatch::Accepted(counter)
    } else if replayed {
        CodeMatch::Replayed
    } else {
        CodeMatch::Invalid
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TotpStoreFuture;
    use crate::keyring::{TotpKeyId, TotpKeyMetadata, TotpKeyRing, TotpKeyState};
    use crate::store::MemoryTotpStore;
    use keldstone_clock::ManualClock;
    use std::time::{Duration, UNIX_EPOCH};

    const KEY: [u8; 32] = [42; 32];
    const OLD_KEY: [u8; 32] = [11; 32];
    const NEW_KEY: [u8; 32] = [99; 32];
    const START: u64 = 1_234_567_890;

    fn service(
        store: MemoryTotpStore,
        clock: &Arc<ManualClock>,
        config: TotpConfig,
    ) -> TotpService<MemoryTotpStore> {
        let clock: Arc<dyn Clock> = clock.clone();
        TotpService::new(store, TotpCipher::new(KEY), config).with_clock(clock)
    }

    fn clock(unix_seconds: u64) -> Arc<ManualClock> {
        Arc::new(ManualClock::new(
            UNIX_EPOCH + Duration::from_secs(unix_seconds),
        ))
    }

    fn code_for(enrollment: &Enrollment, unix_seconds: u64) -> String {
        let secret = crate::base32_decode(&enrollment.secret).expect("base32 secret");
        totp::totp(&secret, unix_seconds, &TotpParameters::default()).expect("totp")
    }

    fn wrong_code(code: &str) -> String {
        let replacement = if code.starts_with('0') { '1' } else { '0' };
        format!("{replacement}{}", &code[1..])
    }

    fn key_id(value: &str) -> TotpKeyId {
        TotpKeyId::new(value).expect("key id")
    }

    fn legacy_record(user_id: &str, secret: &[u8]) -> TotpRecord {
        let encrypted = TotpCipher::new(OLD_KEY)
            .encrypt(user_id, secret)
            .expect("encrypt")
            .without_key_id();
        TotpRecord {
            user_id: user_id.to_owned(),
            secret: encrypted,
            parameters: TotpParameters::default(),
            status: TotpStatus::Pending,
            last_used_counter: None,
            recovery_code_hashes: recovery::generate(2).hashes,
            created_at: START,
            confirmed_at: None,
            revision: 0,
        }
    }

    /// Test store that lets two verify/read operations observe the same
    /// revision before either compare-and-swap runs.
    #[derive(Clone)]
    struct YieldingStore {
        inner: MemoryTotpStore,
    }

    impl TotpStore for YieldingStore {
        fn insert<'a>(&'a self, record: TotpRecord) -> TotpStoreFuture<'a, bool> {
            self.inner.insert(record)
        }

        fn get<'a>(&'a self, user_id: &'a str) -> TotpStoreFuture<'a, Option<TotpRecord>> {
            Box::pin(async move {
                let record = self.inner.get(user_id).await?;
                tokio::task::yield_now().await;
                Ok(record)
            })
        }

        fn compare_and_swap<'a>(
            &'a self,
            record: TotpRecord,
            expected_revision: u64,
        ) -> TotpStoreFuture<'a, bool> {
            self.inner.compare_and_swap(record, expected_revision)
        }

        fn delete<'a>(&'a self, user_id: &'a str) -> TotpStoreFuture<'a, bool> {
            self.inner.delete(user_id)
        }
    }

    async fn confirmed_service() -> (
        TotpService<MemoryTotpStore>,
        MemoryTotpStore,
        Arc<ManualClock>,
        Enrollment,
    ) {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let service = service(
            store.clone(),
            &clock,
            TotpConfig::new("Keldstone Tests").with_skew(1),
        );
        let enrollment = service.enroll("alice").await.expect("enroll");
        service
            .confirm("alice", &code_for(&enrollment, START))
            .await
            .expect("confirm");
        (service, store, clock, enrollment)
    }

    #[tokio::test]
    async fn enroll_returns_uri_recovery_codes_and_only_ciphertext() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let service = service(
            store.clone(),
            &clock,
            TotpConfig::new("ACME").with_recovery_code_count(3),
        );

        let enrollment = service.enroll("alice").await.expect("enroll");
        assert_eq!(enrollment.recovery_codes.len(), 3);
        assert!(enrollment.secret.len() >= 32);
        assert!(
            enrollment
                .provisioning_uri
                .starts_with("otpauth://totp/ACME:alice?")
        );
        assert!(
            enrollment
                .provisioning_uri
                .contains(&format!("secret={}", enrollment.secret))
        );
        assert!(
            enrollment
                .provisioning_uri
                .contains("algorithm=SHA1&digits=6&period=30")
        );

        let record = store.get("alice").await.expect("get").expect("record");
        assert_eq!(record.status, TotpStatus::Pending);
        assert!(record.confirmed_at.is_none());
        assert_eq!(record.recovery_code_hashes.len(), 3);
        assert_eq!(record.created_at, START);

        let secret_bytes = crate::base32_decode(&enrollment.secret).expect("secret");
        assert!(
            !record
                .secret
                .ciphertext
                .windows(secret_bytes.len())
                .any(|window| window == secret_bytes.as_slice())
        );
        for recovery_code in enrollment.recovery_codes.iter() {
            assert!(!record.recovery_code_hashes.contains(recovery_code));
            let normalized = recovery::normalize(recovery_code).expect("normalize");
            assert!(
                record
                    .recovery_code_hashes
                    .contains(&recovery::hash_normalized(&normalized))
            );
        }
        assert!(!format!("{record:?}").contains(&enrollment.secret));

        let debug = format!("{enrollment:?}");
        assert!(!debug.contains(&enrollment.secret));
        assert!(!debug.contains(&enrollment.provisioning_uri));
        for recovery_code in enrollment.recovery_codes.iter() {
            assert!(!debug.contains(recovery_code));
        }
    }

    #[tokio::test]
    async fn enrollment_cannot_be_overwritten_until_disabled() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let service = service(store.clone(), &clock, TotpConfig::new("Test"));

        let first = service.enroll("alice").await.expect("enroll");
        assert_eq!(
            service.enroll("alice").await,
            Err(TotpError::AlreadyEnrolled)
        );
        service
            .confirm("alice", &code_for(&first, START))
            .await
            .expect("confirm");
        assert_eq!(
            service.enroll("alice").await,
            Err(TotpError::AlreadyEnrolled)
        );

        service.disable("alice").await.expect("disable");
        let second = service.enroll("alice").await.expect("re-enroll");
        assert_ne!(first.secret, second.secret);
        assert_eq!(service.disable("alice").await, Ok(()));
        assert_eq!(service.disable("alice").await, Err(TotpError::NotEnrolled));
    }

    #[tokio::test]
    async fn confirm_requires_a_valid_code_and_activates_once() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let service = service(store.clone(), &clock, TotpConfig::new("Test").with_skew(0));
        let enrollment = service.enroll("alice").await.expect("enroll");
        let code = code_for(&enrollment, START);

        assert_eq!(
            service.verify("alice", &code).await,
            Err(TotpError::NotActive)
        );
        assert_eq!(
            service.confirm("alice", &wrong_code(&code)).await,
            Err(TotpError::InvalidCode)
        );
        assert_eq!(
            service.confirm("alice", "12ab56").await,
            Err(TotpError::InvalidCode)
        );
        assert_eq!(
            service
                .confirm("alice", &code_for(&enrollment, START + 1_000))
                .await,
            Err(TotpError::InvalidCode)
        );
        let pending = store.get("alice").await.expect("get").expect("record");
        assert_eq!(pending.status, TotpStatus::Pending);
        assert!(pending.last_used_counter.is_none());

        service.confirm("alice", &code).await.expect("confirm");
        let active = store.get("alice").await.expect("get").expect("record");
        assert_eq!(active.status, TotpStatus::Active);
        assert_eq!(active.confirmed_at, Some(START));
        assert_eq!(active.last_used_counter, Some(START / 30));
        assert!(active.revision > 0);

        assert_eq!(
            service.confirm("alice", &code).await,
            Err(TotpError::NotPending)
        );
        // The confirmation code was consumed.
        assert_eq!(
            service.verify("alice", &code).await,
            Err(TotpError::CodeReplayed)
        );
    }

    #[tokio::test]
    async fn verify_accepts_current_and_skewed_codes_and_rejects_replay() {
        let (service, _store, clock, enrollment) = confirmed_service().await;

        // The confirmation step was consumed; use the next step.
        let next_code = code_for(&enrollment, START + 30);
        service
            .verify("alice", &next_code)
            .await
            .expect("verify next step");
        assert_eq!(
            service.verify("alice", &next_code).await,
            Err(TotpError::CodeReplayed)
        );

        // A code from the previous step is still inside skew, but older than
        // the last accepted counter, so it is a replay.
        assert_eq!(
            service.verify("alice", &code_for(&enrollment, START)).await,
            Err(TotpError::CodeReplayed)
        );

        clock.advance(Duration::from_secs(30));
        let current_code = code_for(&enrollment, START + 60);
        service
            .verify("alice", &current_code)
            .await
            .expect("verify current step");

        // Accept a code ahead of the clock within the skew window.
        clock.advance(Duration::from_secs(30));
        let future_code = code_for(&enrollment, START + 90);
        service
            .verify("alice", &future_code)
            .await
            .expect("verify skewed future step");
        assert_eq!(
            service
                .verify("alice", &code_for(&enrollment, START + 60))
                .await,
            Err(TotpError::CodeReplayed),
            "older step is rejected after a future step was accepted"
        );
    }

    #[tokio::test]
    async fn verify_rejects_bad_format_and_out_of_window_codes() {
        let (service, _store, _clock, enrollment) = confirmed_service().await;
        let current = code_for(&enrollment, START);

        for invalid in ["", "12345", "1234567", "12 456", "abcdef", "１２３４５６"] {
            assert_eq!(
                service.verify("alice", invalid).await,
                Err(TotpError::InvalidCode),
                "input {invalid:?}"
            );
        }
        assert_eq!(
            service.verify("alice", &current).await,
            Err(TotpError::CodeReplayed)
        );
        assert_eq!(
            service
                .verify("alice", &code_for(&enrollment, START + 120))
                .await,
            Err(TotpError::InvalidCode),
            "two steps ahead is outside skew=1"
        );
    }

    #[tokio::test]
    async fn recovery_codes_are_single_use_and_old_sets_are_revoked() {
        let (service, store, _clock, _enrollment) = confirmed_service().await;
        let record = store.get("alice").await.expect("get").expect("record");
        let first_hash_count = record.recovery_code_hashes.len();

        // Recover codes are easiest to exercise after retrieving a fresh set.
        let codes = service
            .regenerate_recovery_codes("alice")
            .await
            .expect("regenerate");
        assert_eq!(codes.len(), 10);
        let first = codes[0].clone();
        let second = codes[1].clone();

        service.recover("alice", &first).await.expect("recover");
        assert_eq!(
            service.recover("alice", &first).await,
            Err(TotpError::InvalidRecoveryCode)
        );
        let normalized = recovery::normalize(&second).expect("normalize");
        service
            .recover("alice", &normalized.to_lowercase())
            .await
            .expect("case-insensitive recovery");
        assert_eq!(
            service.recover("alice", &first).await,
            Err(TotpError::InvalidRecoveryCode)
        );

        let after = store.get("alice").await.expect("get").expect("record");
        assert_eq!(after.recovery_code_hashes.len(), first_hash_count - 2);

        let revoked = service
            .regenerate_recovery_codes("alice")
            .await
            .expect("regenerate again");
        assert_eq!(revoked.len(), 10);
        assert_eq!(
            service.recover("alice", &second).await,
            Err(TotpError::InvalidRecoveryCode),
            "previous generation was revoked"
        );
        service
            .recover("alice", &revoked[0])
            .await
            .expect("new code works");
    }

    #[tokio::test]
    async fn recovery_requires_active_enrollment_and_bad_input_fails() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let service = service(store, &clock, TotpConfig::new("Test"));
        assert_eq!(
            service.recover("alice", "whatever").await,
            Err(TotpError::NotEnrolled)
        );

        let enrollment = service.enroll("alice").await.expect("enroll");
        let recovery_code = enrollment.recovery_codes[0].clone();
        assert_eq!(
            service.recover("alice", &recovery_code).await,
            Err(TotpError::NotActive)
        );
        service
            .confirm("alice", &code_for(&enrollment, START))
            .await
            .expect("confirm");
        for invalid in ["", "123", "ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ"] {
            assert_eq!(
                service.recover("alice", invalid).await,
                Err(TotpError::InvalidRecoveryCode)
            );
        }
        service
            .recover("alice", &recovery_code)
            .await
            .expect("recover initial code");
    }

    #[tokio::test]
    async fn disable_revokes_everything_and_enrollment_is_required() {
        let (service, store, _clock, enrollment) = confirmed_service().await;
        assert_eq!(
            service
                .verify("nobody", &code_for(&enrollment, START))
                .await,
            Err(TotpError::NotEnrolled)
        );
        assert_eq!(
            service.confirm("nobody", "123456").await,
            Err(TotpError::NotEnrolled)
        );
        assert_eq!(
            service.regenerate_recovery_codes("nobody").await,
            Err(TotpError::NotEnrolled)
        );

        let recovery_code = enrollment.recovery_codes[0].clone();

        service.disable("alice").await.expect("disable");
        assert!(store.get("alice").await.expect("get").is_none());
        assert_eq!(
            service.verify("alice", "123456").await,
            Err(TotpError::NotEnrolled)
        );
        assert_eq!(
            service.recover("alice", &recovery_code).await,
            Err(TotpError::NotEnrolled)
        );
    }

    #[tokio::test]
    async fn regenerate_requires_active_enrollment() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let service = service(store, &clock, TotpConfig::new("Test"));
        let enrollment = service.enroll("alice").await.expect("enroll");
        assert_eq!(
            service.regenerate_recovery_codes("alice").await,
            Err(TotpError::NotActive)
        );
        service
            .confirm("alice", &code_for(&enrollment, START))
            .await
            .expect("confirm");
        assert_eq!(
            service
                .regenerate_recovery_codes("alice")
                .await
                .expect("regenerate")
                .len(),
            10
        );
    }

    #[tokio::test]
    async fn supports_sha256_and_sha512_configurations() {
        for algorithm in [TotpAlgorithm::Sha256, TotpAlgorithm::Sha512] {
            let store = MemoryTotpStore::new();
            let clock = clock(START);
            let config = TotpConfig::new("Test")
                .with_algorithm(algorithm)
                .with_digits(8)
                .with_skew(0);
            let service = service(store, &clock, config);
            let enrollment = service.enroll("alice").await.expect("enroll");
            assert!(
                enrollment
                    .provisioning_uri
                    .contains(&format!("algorithm={}", algorithm.as_str()))
            );
            assert!(enrollment.provisioning_uri.contains("digits=8"));
            let secret = crate::base32_decode(&enrollment.secret).expect("secret");
            let code = totp::totp(
                &secret,
                START,
                &TotpParameters {
                    period: 30,
                    digits: 8,
                    algorithm,
                },
            )
            .expect("totp");
            service.confirm("alice", &code).await.expect("confirm");
            service
                .verify("alice", &code)
                .await
                .expect_err("confirmation consumes the step");
        }
    }

    #[tokio::test]
    async fn invalid_configuration_is_reported_safely() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);

        for config in [
            TotpConfig::new("").with_period(30),
            TotpConfig::new("Test").with_period(0),
            TotpConfig::new("Test").with_digits(5),
            TotpConfig::new("Test").with_digits(9),
            TotpConfig::new("Test").with_skew(11),
            TotpConfig::new("Test").with_recovery_code_count(0),
        ] {
            let service = service(store.clone(), &clock, config);
            assert!(matches!(
                service.enroll("alice").await,
                Err(TotpError::InvalidConfiguration(_))
            ));
            assert!(store.get("alice").await.expect("get").is_none());
        }
    }

    #[tokio::test]
    async fn concurrent_verification_cannot_replay_a_code() {
        let store = YieldingStore {
            inner: MemoryTotpStore::new(),
        };
        let clock = clock(START);
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let service = TotpService::new(
            store,
            TotpCipher::new(KEY),
            TotpConfig::new("Test").with_skew(1),
        )
        .with_clock(clock_dyn);
        let enrollment = service.enroll("alice").await.expect("enroll");
        service
            .confirm("alice", &code_for(&enrollment, START))
            .await
            .expect("confirm");
        let code = code_for(&enrollment, START + 30);
        let (first, second) = tokio::join!(
            service.verify("alice", &code),
            service.verify("alice", &code)
        );
        assert!(first.is_ok() ^ second.is_ok());
        let loser = if first.is_ok() { second } else { first };
        assert!(matches!(
            loser,
            Err(TotpError::Conflict | TotpError::CodeReplayed)
        ));
    }

    #[tokio::test]
    async fn concurrent_recovery_code_use_accepts_only_one() {
        let store = YieldingStore {
            inner: MemoryTotpStore::new(),
        };
        let clock = clock(START);
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let service = TotpService::new(
            store,
            TotpCipher::new(KEY),
            TotpConfig::new("Test").with_skew(1),
        )
        .with_clock(clock_dyn);
        let enrollment = service.enroll("alice").await.expect("enroll");
        service
            .confirm("alice", &code_for(&enrollment, START))
            .await
            .expect("confirm");
        let codes = service
            .regenerate_recovery_codes("alice")
            .await
            .expect("regenerate");
        let code = codes[0].clone();
        let (first, second) = tokio::join!(
            service.recover("alice", &code),
            service.recover("alice", &code)
        );
        assert!(first.is_ok() ^ second.is_ok());
        let loser = if first.is_ok() { second } else { first };
        assert!(matches!(
            loser,
            Err(TotpError::Conflict | TotpError::InvalidRecoveryCode)
        ));
    }

    #[tokio::test]
    async fn failed_confirmation_does_not_consume_a_step() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let service = service(store.clone(), &clock, TotpConfig::new("Test").with_skew(0));
        let enrollment = service.enroll("alice").await.expect("enroll");
        let valid = code_for(&enrollment, START);
        let invalid = wrong_code(&valid);
        for attempt in 0..3 {
            assert_eq!(
                service.confirm("alice", &invalid).await,
                Err(TotpError::InvalidCode),
                "attempt {attempt}"
            );
        }
        let record = store.get("alice").await.expect("get").expect("record");
        assert!(record.last_used_counter.is_none());
        service
            .confirm("alice", &valid)
            .await
            .expect("valid code still accepted");
    }

    #[tokio::test]
    async fn single_key_service_still_reads_unversioned_records() {
        let store = MemoryTotpStore::new();
        let secret = crate::generate_secret();
        store
            .insert(legacy_record("alice", &secret))
            .await
            .expect("insert");
        let clock = clock(START);
        let clock_dyn: Arc<dyn Clock> = clock;
        let service = TotpService::new(
            store.clone(),
            TotpCipher::new(OLD_KEY),
            TotpConfig::new("Test").with_skew(0),
        )
        .with_clock(clock_dyn);

        let outcome = service.rewrap_secret("alice").await.expect("rewrap");
        assert!(outcome.rewrapped);
        assert_eq!(outcome.previous_key_id, None);
        assert_eq!(outcome.key_id, TotpKeyId::default_key());

        let stored = store.get("alice").await.expect("get").expect("record");
        assert_eq!(stored.secret.key_id(), Some(TotpKeyId::default_key()));
        assert_eq!(
            TotpCipher::new(OLD_KEY)
                .decrypt("alice", &stored.secret)
                .expect("single-key decrypt"),
            secret
        );
    }

    #[tokio::test]
    async fn legacy_rows_require_a_legacy_key_and_rewrap_explicitly() {
        let store = MemoryTotpStore::new();
        let secret = crate::generate_secret();
        store
            .insert(legacy_record("alice", &secret))
            .await
            .expect("insert");
        let clock = clock(START);
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let v2 = key_id("v2");
        let missing_legacy = TotpService::with_key_ring(
            store.clone(),
            TotpKeyRing::new(v2.clone(), NEW_KEY),
            TotpConfig::new("Test").with_skew(0),
        )
        .with_clock(clock_dyn.clone());
        let code = totp::totp(&secret, START, &TotpParameters::default()).expect("totp");
        assert_eq!(
            missing_legacy.confirm("alice", &code).await,
            Err(TotpError::MissingLegacyKey)
        );
        assert_eq!(
            missing_legacy.rewrap_secret("alice").await,
            Err(TotpError::MissingLegacyKey)
        );

        let service = TotpService::with_key_ring(
            store.clone(),
            TotpKeyRing::new(v2.clone(), NEW_KEY).with_legacy_key(OLD_KEY),
            TotpConfig::new("Test").with_skew(0),
        )
        .with_clock(clock_dyn);
        let outcome = service.rewrap_secret("alice").await.expect("rewrap");
        assert!(outcome.rewrapped);
        assert_eq!(outcome.previous_key_id, None);
        assert_eq!(outcome.key_id, v2);
        assert_eq!(outcome.revision, 1);

        let stored = store.get("alice").await.expect("get").expect("record");
        assert_eq!(stored.secret.key_id(), Some(v2.clone()));
        assert_eq!(stored.status, TotpStatus::Pending);
        assert!(stored.last_used_counter.is_none());
        assert_eq!(
            TotpCipher::new_with_key_id(v2.clone(), NEW_KEY)
                .decrypt("alice", &stored.secret)
                .expect("decrypt rewrapped"),
            secret
        );

        let again = service.rewrap_secret("alice").await.expect("no-op rewrap");
        assert!(!again.rewrapped);
        assert_eq!(again.revision, 1);
        assert_eq!(again.previous_key_id, Some(v2));

        service.confirm("alice", &code).await.expect("confirm");
        assert_eq!(
            service.verify("alice", &code).await,
            Err(TotpError::CodeReplayed)
        );
    }

    #[tokio::test]
    async fn rotating_keys_keeps_old_records_readable_and_rewraps_on_verify() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let service = TotpService::with_key_ring(
            store.clone(),
            TotpKeyRing::new(v1.clone(), KEY),
            TotpConfig::new("Test").with_skew(1),
        )
        .with_clock(clock_dyn);

        let enrollment = service.enroll("alice").await.expect("enroll");
        assert_eq!(
            store
                .get("alice")
                .await
                .expect("get")
                .expect("record")
                .secret
                .key_id(),
            Some(v1.clone())
        );
        service
            .confirm("alice", &code_for(&enrollment, START))
            .await
            .expect("confirm");

        service
            .add_encryption_key(v2.clone(), NEW_KEY)
            .expect("add key");
        service.activate_encryption_key(&v2).expect("activate key");
        assert_eq!(service.active_key_id(), v2);
        assert_eq!(
            service.key_ring_metadata().keys,
            vec![
                TotpKeyMetadata {
                    key_id: v1.clone(),
                    state: TotpKeyState::DecryptOnly,
                },
                TotpKeyMetadata {
                    key_id: v2.clone(),
                    state: TotpKeyState::Active,
                },
            ]
        );

        let next_code = code_for(&enrollment, START + 30);
        service
            .verify("alice", &next_code)
            .await
            .expect("verify with old-key record");
        let stored = store.get("alice").await.expect("get").expect("record");
        assert_eq!(stored.secret.key_id(), Some(v2.clone()));
        assert_eq!(
            TotpCipher::new_with_key_id(v2.clone(), NEW_KEY)
                .decrypt("alice", &stored.secret)
                .expect("rewrapped secret"),
            crate::base32_decode(&enrollment.secret).expect("secret")
        );
        assert_eq!(
            service.verify("alice", &next_code).await,
            Err(TotpError::CodeReplayed)
        );
        service
            .recover("alice", &enrollment.recovery_codes[0])
            .await
            .expect("recovery codes are unaffected by rotation");

        service.retire_encryption_key(&v1).expect("retire old key");
        assert_eq!(
            service.key_ring_metadata().keys,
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
        clock.advance(Duration::from_secs(30));
        service
            .verify("alice", &code_for(&enrollment, START + 60))
            .await
            .expect("new-key record still verifies after retiring old key");
    }

    #[tokio::test]
    async fn retired_and_unknown_key_ids_fail_with_safe_errors() {
        let store = MemoryTotpStore::new();
        let clock = clock(START);
        let clock_dyn: Arc<dyn Clock> = clock;
        let v1 = key_id("v1");
        let v2 = key_id("v2");
        let service = TotpService::with_key_ring(
            store,
            TotpKeyRing::new(v1.clone(), KEY),
            TotpConfig::new("Test").with_skew(1),
        )
        .with_clock(clock_dyn);
        let enrollment = service.enroll("alice").await.expect("enroll");
        service
            .confirm("alice", &code_for(&enrollment, START))
            .await
            .expect("confirm");
        service
            .rotate_encryption_key(v2.clone(), NEW_KEY)
            .expect("rotate");
        service.retire_encryption_key(&v1).expect("retire old key");

        let code = code_for(&enrollment, START + 30);
        let retired = service
            .verify("alice", &code)
            .await
            .expect_err("retired key");
        assert_eq!(retired, TotpError::RetiredKeyId);
        assert_eq!(
            service.rewrap_secret("alice").await,
            Err(TotpError::RetiredKeyId)
        );
        assert!(!format!("{retired:?}").contains("v1"));

        service.configure_key_ring(TotpKeyRing::new(v2, NEW_KEY));
        let unknown = service
            .verify("alice", &code)
            .await
            .expect_err("unknown key");
        assert_eq!(unknown, TotpError::UnknownKeyId);
        assert_eq!(
            service.rewrap_secret("alice").await,
            Err(TotpError::UnknownKeyId)
        );
        assert_eq!(
            service.rewrap_secret("nobody").await,
            Err(TotpError::NotEnrolled)
        );
    }
}
