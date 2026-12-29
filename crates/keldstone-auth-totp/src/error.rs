use std::fmt;

/// Failure from a TOTP or recovery-code operation.
///
/// Error messages never contain TOTP secrets, submitted codes, recovery codes,
/// encryption keys, or key identifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TotpError {
    /// No enrollment exists for the user.
    NotEnrolled,
    /// The enrollment is already active and cannot be confirmed again.
    NotPending,
    /// The enrollment is pending and must be confirmed before use.
    NotActive,
    /// An enrollment already exists for the user; disable it before enrolling again.
    AlreadyEnrolled,
    /// The submitted TOTP code is malformed or does not match an accepted time step.
    InvalidCode,
    /// The submitted TOTP code belongs to a time step that was already consumed.
    CodeReplayed,
    /// The submitted recovery code is unknown, malformed, or already consumed.
    InvalidRecoveryCode,
    /// The TOTP configuration or parameters are invalid.
    InvalidConfiguration(&'static str),
    /// The TOTP secret is not valid base32.
    InvalidBase32,
    /// A cryptographic primitive failed to initialize.
    Crypto,
    /// The TOTP secret could not be encrypted.
    Encryption,
    /// The TOTP secret could not be authenticated and decrypted.
    Decryption,
    /// A TOTP encryption key identifier is empty, too long, or contains
    /// unsupported characters.
    InvalidKeyId,
    /// No encryption key is configured for the requested identifier.
    UnknownKeyId,
    /// The encryption key for the requested identifier was retired.
    RetiredKeyId,
    /// An encryption key identifier is already present in the key ring.
    DuplicateKeyId,
    /// The active encryption key cannot be retired.
    CannotRetireActiveKey,
    /// An unversioned Keldstone 1.0 secret was found but no legacy key is
    /// configured.
    MissingLegacyKey,
    /// The application-owned TOTP store failed.
    Store,
    /// The enrollment changed concurrently; retry the operation.
    Conflict,
}

impl fmt::Display for TotpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotEnrolled => formatter.write_str("totp enrollment not found"),
            Self::NotPending => formatter.write_str("totp enrollment is not pending confirmation"),
            Self::NotActive => formatter.write_str("totp enrollment has not been confirmed"),
            Self::AlreadyEnrolled => formatter.write_str("totp enrollment already exists"),
            Self::InvalidCode => formatter.write_str("invalid totp code"),
            Self::CodeReplayed => formatter.write_str("totp code has already been used"),
            Self::InvalidRecoveryCode => formatter.write_str("invalid recovery code"),
            Self::InvalidConfiguration(reason) => {
                write!(formatter, "invalid totp configuration: {reason}")
            }
            Self::InvalidBase32 => formatter.write_str("invalid base32 input"),
            Self::Crypto => formatter.write_str("totp cryptographic operation failed"),
            Self::Encryption => formatter.write_str("totp secret encryption failed"),
            Self::Decryption => formatter.write_str("totp secret could not be decrypted"),
            Self::InvalidKeyId => formatter.write_str("invalid totp encryption key identifier"),
            Self::UnknownKeyId => formatter.write_str("totp encryption key is not available"),
            Self::RetiredKeyId => formatter.write_str("totp encryption key has been retired"),
            Self::DuplicateKeyId => {
                formatter.write_str("totp encryption key identifier is already in use")
            }
            Self::CannotRetireActiveKey => {
                formatter.write_str("cannot retire the active totp encryption key")
            }
            Self::MissingLegacyKey => {
                formatter.write_str("totp legacy encryption key is not configured")
            }
            Self::Store => formatter.write_str("totp store is unavailable"),
            Self::Conflict => {
                formatter.write_str("totp enrollment changed concurrently; retry the operation")
            }
        }
    }
}

impl std::error::Error for TotpError {}

/// Result alias for TOTP operations.
pub type TotpResult<T> = Result<T, TotpError>;
