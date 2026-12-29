use crate::base32::base32_encode;
use crate::error::{TotpError, TotpResult};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Sha256, Sha512};

/// Default TOTP time step in seconds.
pub const DEFAULT_PERIOD_SECONDS: u64 = 30;
/// Default number of TOTP digits.
pub const DEFAULT_DIGITS: u32 = 6;
/// Minimum supported number of TOTP digits.
pub const MIN_DIGITS: u32 = 6;
/// Maximum supported number of TOTP digits.
pub const MAX_DIGITS: u32 = 8;

/// Hash algorithm used for the TOTP HMAC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TotpAlgorithm {
    /// HMAC-SHA1, the RFC 6238 default supported by most authenticator apps.
    #[default]
    Sha1,
    /// HMAC-SHA256.
    Sha256,
    /// HMAC-SHA512.
    Sha512,
}

impl TotpAlgorithm {
    /// Uppercase identifier used in `otpauth://` provisioning URIs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
            Self::Sha512 => "SHA512",
        }
    }
}

/// Parameters that define a TOTP code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TotpParameters {
    /// Time-step length in seconds. Must be greater than zero.
    pub period: u64,
    /// Number of decimal digits. Must be between 6 and 8.
    pub digits: u32,
    /// HMAC hash algorithm.
    pub algorithm: TotpAlgorithm,
}

impl Default for TotpParameters {
    fn default() -> Self {
        Self {
            period: DEFAULT_PERIOD_SECONDS,
            digits: DEFAULT_DIGITS,
            algorithm: TotpAlgorithm::Sha1,
        }
    }
}

impl TotpParameters {
    /// Validate the period and digit count.
    pub fn validate(&self) -> TotpResult<()> {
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
        Ok(())
    }

    /// Time-step counter for a Unix timestamp.
    pub fn counter_at(&self, unix_time: u64) -> TotpResult<u64> {
        self.validate()?;
        Ok(unix_time / self.period)
    }

    /// Generate the code for a Unix timestamp using these parameters.
    pub fn generate(&self, secret: &[u8], unix_time: u64) -> TotpResult<String> {
        let counter = self.counter_at(unix_time)?;
        hotp(secret, counter, self.digits, self.algorithm)
    }

    /// Generate the code for a time-step counter using these parameters.
    pub fn generate_for_counter(&self, secret: &[u8], counter: u64) -> TotpResult<String> {
        self.validate()?;
        hotp(secret, counter, self.digits, self.algorithm)
    }
}

/// Generate an HOTP value with RFC 4226 dynamic truncation.
///
/// `digits` must be between 6 and 8. The secret must not be empty.
pub fn hotp(
    secret: &[u8],
    counter: u64,
    digits: u32,
    algorithm: TotpAlgorithm,
) -> TotpResult<String> {
    if secret.is_empty() {
        return Err(TotpError::InvalidConfiguration("secret must not be empty"));
    }
    if !(MIN_DIGITS..=MAX_DIGITS).contains(&digits) {
        return Err(TotpError::InvalidConfiguration(
            "digits must be between 6 and 8",
        ));
    }

    let mac = compute_hmac(secret, &counter.to_be_bytes(), algorithm)?;
    let offset = usize::from(mac[mac.len() - 1] & 0x0f);
    let binary = u32::from_be_bytes([
        mac[offset] & 0x7f,
        mac[offset + 1],
        mac[offset + 2],
        mac[offset + 3],
    ]);
    let modulus = 10_u32.pow(digits);
    let value = binary % modulus;
    Ok(format!("{value:0width$}", width = digits as usize))
}

/// Generate a TOTP code for a Unix timestamp.
pub fn totp(secret: &[u8], unix_time: u64, parameters: &TotpParameters) -> TotpResult<String> {
    parameters.generate(secret, unix_time)
}

/// Build an `otpauth://totp/...` provisioning URI.
///
/// The issuer and account name are percent-encoded in the label and query.
/// The secret is encoded as unpadded uppercase base32.
pub fn provisioning_uri(
    issuer: &str,
    account_name: &str,
    secret: &[u8],
    parameters: &TotpParameters,
) -> TotpResult<String> {
    if issuer.trim().is_empty() {
        return Err(TotpError::InvalidConfiguration("issuer must not be empty"));
    }
    if secret.is_empty() {
        return Err(TotpError::InvalidConfiguration("secret must not be empty"));
    }
    parameters.validate()?;

    let encoded_issuer = percent_encode(issuer);
    let encoded_account = percent_encode(account_name);
    let encoded_secret = base32_encode(secret);
    Ok(format!(
        "otpauth://totp/{encoded_issuer}:{encoded_account}?secret={encoded_secret}&issuer={encoded_issuer}&algorithm={}&digits={}&period={}",
        parameters.algorithm.as_str(),
        parameters.digits,
        parameters.period,
    ))
}

fn compute_hmac(secret: &[u8], message: &[u8], algorithm: TotpAlgorithm) -> TotpResult<Vec<u8>> {
    match algorithm {
        TotpAlgorithm::Sha1 => {
            let mut mac = Hmac::<Sha1>::new_from_slice(secret).map_err(|_| TotpError::Crypto)?;
            mac.update(message);
            Ok(mac.finalize().into_bytes().to_vec())
        }
        TotpAlgorithm::Sha256 => {
            let mut mac = Hmac::<Sha256>::new_from_slice(secret).map_err(|_| TotpError::Crypto)?;
            mac.update(message);
            Ok(mac.finalize().into_bytes().to_vec())
        }
        TotpAlgorithm::Sha512 => {
            let mut mac = Hmac::<Sha512>::new_from_slice(secret).map_err(|_| TotpError::Crypto)?;
            mac.update(message);
            Ok(mac.finalize().into_bytes().to_vec())
        }
    }
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    let mut encoded = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => {
                encoded.push('%');
                encoded.push(char::from(HEX[usize::from(byte >> 4)]));
                encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
            }
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA1_SEED: &[u8] = b"12345678901234567890";
    const SHA256_SEED: &[u8] = b"12345678901234567890123456789012";
    const SHA512_SEED: &[u8] = b"1234567890123456789012345678901234567890123456789012345678901234";

    #[test]
    fn rfc4226_hotp_vectors() {
        let expected = [
            "755224", "287082", "359152", "969429", "338314", "254676", "287922", "162583",
            "399871", "520489",
        ];
        for (counter, expected) in expected.into_iter().enumerate() {
            assert_eq!(
                hotp(SHA1_SEED, counter as u64, 6, TotpAlgorithm::Sha1).expect("hotp"),
                expected
            );
        }
    }

    #[test]
    fn rfc6238_totp_vectors() {
        let cases = [
            (59_u64, ["94287082", "46119246", "90693936"]),
            (1_111_111_109, ["07081804", "68084774", "25091201"]),
            (1_111_111_111, ["14050471", "67062674", "99943326"]),
            (1_234_567_890, ["89005924", "91819424", "93441116"]),
            (2_000_000_000, ["69279037", "90698825", "38618901"]),
            (20_000_000_000, ["65353130", "77737706", "47863826"]),
        ];

        for (time, expected) in cases {
            for ((algorithm, seed), expected) in [
                (TotpAlgorithm::Sha1, SHA1_SEED),
                (TotpAlgorithm::Sha256, SHA256_SEED),
                (TotpAlgorithm::Sha512, SHA512_SEED),
            ]
            .into_iter()
            .zip(expected)
            {
                let parameters = TotpParameters {
                    period: 30,
                    digits: 8,
                    algorithm,
                };
                assert_eq!(
                    parameters.generate(seed, time).expect("totp"),
                    expected,
                    "algorithm {algorithm:?} at time {time}"
                );
            }
        }
    }

    #[test]
    fn default_parameters_match_rfc_defaults() {
        assert_eq!(TotpParameters::default().period, 30);
        assert_eq!(TotpParameters::default().digits, 6);
        assert_eq!(TotpParameters::default().algorithm, TotpAlgorithm::Sha1);
        assert_eq!(TotpAlgorithm::Sha1.as_str(), "SHA1");
        assert_eq!(TotpAlgorithm::Sha256.as_str(), "SHA256");
        assert_eq!(TotpAlgorithm::Sha512.as_str(), "SHA512");
    }

    #[test]
    fn provisioning_uri_contains_all_parameters() {
        let parameters = TotpParameters {
            period: 30,
            digits: 6,
            algorithm: TotpAlgorithm::Sha1,
        };
        let uri =
            provisioning_uri("ACME Co", "alice@example.com", SHA1_SEED, &parameters).expect("uri");
        assert_eq!(
            uri,
            "otpauth://totp/ACME%20Co:alice%40example.com?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=ACME%20Co&algorithm=SHA1&digits=6&period=30"
        );
    }

    #[test]
    fn provisioning_uri_reflects_non_default_parameters() {
        let parameters = TotpParameters {
            period: 60,
            digits: 8,
            algorithm: TotpAlgorithm::Sha512,
        };
        let uri =
            provisioning_uri("Example: Issuer", "user/one", b"secret", &parameters).expect("uri");
        assert_eq!(
            uri,
            "otpauth://totp/Example%3A%20Issuer:user%2Fone?secret=ONSWG4TFOQ&issuer=Example%3A%20Issuer&algorithm=SHA512&digits=8&period=60"
        );
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert_eq!(
            hotp(b"", 0, 6, TotpAlgorithm::Sha1),
            Err(TotpError::InvalidConfiguration("secret must not be empty"))
        );
        for digits in [0, 5, 9] {
            assert_eq!(
                hotp(SHA1_SEED, 0, digits, TotpAlgorithm::Sha1),
                Err(TotpError::InvalidConfiguration(
                    "digits must be between 6 and 8"
                ))
            );
        }
        let invalid = TotpParameters {
            period: 0,
            digits: 6,
            algorithm: TotpAlgorithm::Sha1,
        };
        assert_eq!(
            invalid.generate(SHA1_SEED, 0),
            Err(TotpError::InvalidConfiguration(
                "period must be greater than zero"
            ))
        );
        assert_eq!(
            provisioning_uri("", "alice", SHA1_SEED, &TotpParameters::default()),
            Err(TotpError::InvalidConfiguration("issuer must not be empty"))
        );
        assert_eq!(
            provisioning_uri("Example", "alice", b"", &TotpParameters::default()),
            Err(TotpError::InvalidConfiguration("secret must not be empty"))
        );
    }

    #[test]
    fn base32_decodes_rfc_seed() {
        let decoded = crate::base32_decode("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").expect("base32");
        assert_eq!(decoded, SHA1_SEED);
    }
}
