//! Length-framed composite keys and lowercase hex encoding.

/// Build an unambiguous byte encoding for a composite key.
///
/// Every part is prefixed with its length as a big-endian `u64`, so tuple
/// boundaries cannot be confused by colons, NUL bytes, slashes, or empty
/// parts. Hash the resulting bytes for storage keys when a fixed-size key is
/// required.
#[derive(Debug, Clone, Default)]
pub struct KeyBuilder {
    bytes: Vec<u8>,
}

impl KeyBuilder {
    /// Start an empty framed key.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append one length-framed part.
    pub fn part(mut self, part: impl AsRef<[u8]>) -> Self {
        let part = part.as_ref();
        self.bytes
            .extend_from_slice(&(part.len() as u64).to_be_bytes());
        self.bytes.extend_from_slice(part);
        self
    }

    /// Finish the framed encoding.
    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Encode bytes as lowercase hexadecimal.
pub fn hex_lower(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[(byte >> 4) as usize] as char);
        output.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn framed_parts_are_injective_for_delimiter_confusion() {
        let left = KeyBuilder::new().part("a:b").part("c").finish();
        let right = KeyBuilder::new().part("a").part("b:c").finish();
        assert_ne!(left, right);

        let empty = KeyBuilder::new().part("").part("x").finish();
        let shifted = KeyBuilder::new().part("x").finish();
        assert_ne!(empty, shifted);
    }

    #[test]
    fn hex_is_lowercase_and_stable() {
        assert_eq!(hex_lower(&[0x00, 0x0f, 0xa5, 0xff]), "000fa5ff");
    }

    proptest! {
        #[test]
        fn framed_encoding_is_injective(
            left in proptest::collection::vec(any::<String>(), 0..5),
            right in proptest::collection::vec(any::<String>(), 0..5),
        ) {
            if left != right {
                let encode = |parts: &[String]| {
                    parts
                        .iter()
                        .fold(KeyBuilder::new(), |builder, part| builder.part(part))
                        .finish()
                };
                prop_assert_ne!(encode(&left), encode(&right));
            }
        }
    }
}
