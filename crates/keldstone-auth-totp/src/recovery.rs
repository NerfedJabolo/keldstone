use crate::base32_encode;
use crate::random::fill_random;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use std::fmt;
use std::ops::Deref;
use subtle::ConstantTimeEq;

/// Default number of single-use recovery codes generated at enrollment.
pub const DEFAULT_RECOVERY_CODE_COUNT: usize = 10;

const RECOVERY_CODE_BYTES: usize = 15;
const RECOVERY_CODE_CHARS: usize = 24;
const GROUP_LEN: usize = 4;

/// One-time recovery codes returned by enrollment or regeneration.
///
/// Plaintext codes are available only from this value. Its debug output is
/// redacted; never log or persist the plaintext codes.
#[derive(Clone, PartialEq, Eq)]
pub struct RecoveryCodes {
    codes: Vec<String>,
}

impl RecoveryCodes {
    pub(crate) fn new(codes: Vec<String>) -> Self {
        Self { codes }
    }

    /// Borrow the plaintext codes.
    pub fn as_slice(&self) -> &[String] {
        &self.codes
    }

    /// Consume the value and return the plaintext codes.
    pub fn into_vec(self) -> Vec<String> {
        self.codes
    }

    /// Number of remaining codes in this newly generated set.
    pub fn len(&self) -> usize {
        self.codes.len()
    }

    /// Whether this set is empty.
    pub fn is_empty(&self) -> bool {
        self.codes.is_empty()
    }
}

impl fmt::Debug for RecoveryCodes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("RecoveryCodes")
            .field(&format_args!("<redacted; {} codes>", self.codes.len()))
            .finish()
    }
}

impl Deref for RecoveryCodes {
    type Target = [String];

    fn deref(&self) -> &Self::Target {
        &self.codes
    }
}

impl<'a> IntoIterator for &'a RecoveryCodes {
    type Item = &'a String;
    type IntoIter = std::slice::Iter<'a, String>;

    fn into_iter(self) -> Self::IntoIter {
        self.codes.iter()
    }
}

impl IntoIterator for RecoveryCodes {
    type Item = String;
    type IntoIter = std::vec::IntoIter<String>;

    fn into_iter(self) -> Self::IntoIter {
        self.codes.into_iter()
    }
}

pub(crate) struct GeneratedRecoveryCodes {
    pub(crate) codes: RecoveryCodes,
    pub(crate) hashes: Vec<String>,
}

/// Generate recovery codes and their storage digests together.
pub(crate) fn generate(count: usize) -> GeneratedRecoveryCodes {
    let mut codes = Vec::with_capacity(count);
    let mut hashes = Vec::with_capacity(count);
    let mut seen = std::collections::HashSet::with_capacity(count);

    while codes.len() < count {
        let (display, normalized) = generate_code();
        if !seen.insert(normalized.clone()) {
            continue;
        }
        hashes.push(hash_normalized(&normalized));
        codes.push(display);
    }

    GeneratedRecoveryCodes {
        codes: RecoveryCodes::new(codes),
        hashes,
    }
}

fn generate_code() -> (String, String) {
    let mut bytes = [0_u8; RECOVERY_CODE_BYTES];
    fill_random(&mut bytes);
    let compact = base32_encode(&bytes);
    debug_assert_eq!(compact.len(), RECOVERY_CODE_CHARS);

    let grouped = compact
        .as_bytes()
        .chunks(GROUP_LEN)
        .map(|chunk| std::str::from_utf8(chunk).expect("base32 is ASCII"))
        .collect::<Vec<_>>()
        .join("-");
    (grouped, compact)
}

/// Normalize user input to the canonical uppercase, separator-free form.
pub(crate) fn normalize(code: &str) -> Option<String> {
    let mut normalized = String::with_capacity(RECOVERY_CODE_CHARS);
    for character in code.chars() {
        if character == '-' || character.is_ascii_whitespace() {
            continue;
        }
        if !character.is_ascii() {
            return None;
        }
        let upper = character.to_ascii_uppercase();
        if !matches!(upper, 'A'..='Z' | '2'..='7') {
            return None;
        }
        normalized.push(upper);
    }
    if normalized.len() != RECOVERY_CODE_CHARS {
        return None;
    }
    Some(normalized)
}

pub(crate) fn hash_normalized(normalized: &str) -> String {
    let digest = Sha256::digest(normalized.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

/// Find the index of the recovery-code digest matching user input.
///
/// All stored digests are compared in constant time, even after a match, so the
/// caller does not leak which position matched.
pub(crate) fn find_matching_index(hashes: &[String], code: &str) -> Option<usize> {
    let normalized = normalize(code)?;
    let candidate = hash_normalized(&normalized);
    let mut matched = None;
    for (index, hash) in hashes.iter().enumerate() {
        let equal = bool::from(hash.as_bytes().ct_eq(candidate.as_bytes()));
        if equal && matched.is_none() {
            matched = Some(index);
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_codes_are_grouped_and_hashed() {
        let generated = generate(4);
        assert_eq!(generated.codes.len(), 4);
        assert_eq!(generated.hashes.len(), 4);

        let mut unique_codes = std::collections::HashSet::new();
        let mut unique_hashes = std::collections::HashSet::new();
        for code in generated.codes.as_slice() {
            assert_eq!(code.len(), RECOVERY_CODE_CHARS + 5);
            let groups = code.split('-').collect::<Vec<_>>();
            assert_eq!(groups.len(), 6);
            assert!(groups.iter().all(|group| group.len() == GROUP_LEN));
            assert!(unique_codes.insert(code.clone()));
        }
        for hash in &generated.hashes {
            assert_eq!(hash.len(), 43);
            assert!(unique_hashes.insert(hash.clone()));
        }
        for (code, hash) in generated.codes.as_slice().iter().zip(&generated.hashes) {
            let normalized = normalize(code).expect("generated code normalizes");
            assert_eq!(hash_normalized(&normalized), *hash);
            assert_ne!(hash, code);
        }
    }

    #[test]
    fn normalization_is_case_and_separator_insensitive() {
        let compact = "ABCDEFGHIJKLMNOPQRSTUVWX";
        assert_eq!(
            normalize("abcd-efgh-ijkl-mnop-qrst-uvwx"),
            Some(compact.to_owned())
        );
        assert_eq!(
            normalize("ABCD EFGH IJKL MNOP QRST UVWX"),
            Some(compact.to_owned())
        );
    }

    #[test]
    fn normalization_rejects_wrong_length_and_alphabet() {
        for invalid in [
            "",
            "ABC",
            "ABCD-EFGH-IJKL-MNOP-QRST-UVW",
            "ABCD-EFGH-IJKL-MNOP-QRST-UVW1",
        ] {
            assert_eq!(normalize(invalid), None, "input {invalid:?}");
        }
    }

    #[test]
    fn finds_only_exact_normalized_codes() {
        let generated = generate(2);
        let code = &generated.codes[0];
        let normalized = normalize(code).expect("normalize");

        assert_eq!(
            find_matching_index(&generated.hashes, &normalized.to_lowercase()),
            Some(0)
        );
        assert_eq!(
            find_matching_index(&generated.hashes, &code.replace('-', " ")),
            Some(0)
        );
        let other = &generated.codes[1];
        assert_eq!(find_matching_index(&generated.hashes[..1], other), None);
    }
}
