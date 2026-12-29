use crate::error::{TotpError, TotpResult};

const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Encode bytes with the RFC 4648 base32 alphabet, uppercase and without padding.
///
/// Authenticator apps expect this form for TOTP secrets.
pub fn base32_encode(bytes: &[u8]) -> String {
    let mut encoded = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer = 0_u32;
    let mut bits = 0_u32;

    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            let index = ((buffer >> bits) & 0x1f) as usize;
            encoded.push(ALPHABET[index] as char);
        }
        buffer &= (1_u32 << bits) - 1;
    }

    if bits > 0 {
        let index = ((buffer << (5 - bits)) & 0x1f) as usize;
        encoded.push(ALPHABET[index] as char);
    }

    encoded
}

/// Decode an RFC 4648 base32 string.
///
/// Input is case-insensitive. ASCII whitespace is ignored and optional trailing
/// `=` padding is accepted; non-canonical trailing bits and invalid alphabet
/// characters are rejected.
pub fn base32_decode(encoded: &str) -> TotpResult<Vec<u8>> {
    let compact = encoded
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect::<Vec<_>>();

    let padding_start = compact.iter().position(|&byte| byte == b'=');
    let data = match padding_start {
        Some(start) => {
            if compact[start..].iter().any(|&byte| byte != b'=') {
                return Err(TotpError::InvalidBase32);
            }
            let required_padding = match start % 8 {
                0 => 0,
                2 => 6,
                4 => 4,
                5 => 3,
                7 => 1,
                _ => return Err(TotpError::InvalidBase32),
            };
            if compact.len() - start != required_padding {
                return Err(TotpError::InvalidBase32);
            }
            &compact[..start]
        }
        None => compact.as_slice(),
    };

    let mut decoded = Vec::with_capacity(data.len() * 5 / 8);
    let mut buffer = 0_u32;
    let mut bits = 0_u32;

    for &symbol in data {
        let value = match symbol {
            b'A'..=b'Z' => symbol - b'A',
            b'a'..=b'z' => symbol - b'a',
            b'2'..=b'7' => symbol - b'2' + 26,
            _ => return Err(TotpError::InvalidBase32),
        };
        buffer = (buffer << 5) | u32::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            decoded.push((buffer >> bits) as u8);
            buffer &= (1_u32 << bits) - 1;
        }
    }

    // A canonical encoding has at most four leftover bits, all zero.
    if bits >= 5 || buffer != 0 {
        return Err(TotpError::InvalidBase32);
    }

    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32_encode(plain.as_bytes()), encoded);
            assert_eq!(
                base32_decode(encoded).expect("valid base32"),
                plain.as_bytes()
            );
        }
    }

    #[test]
    fn round_trips_every_remainder() {
        for length in 0..64 {
            let plain = (0..length).map(|byte| byte as u8).collect::<Vec<_>>();
            let encoded = base32_encode(&plain);
            assert_eq!(base32_decode(&encoded).expect("valid base32"), plain);
        }
    }

    #[test]
    fn accepts_lowercase_whitespace_and_padding() {
        assert_eq!(base32_decode("mzxw6").expect("lowercase"), b"foo");
        assert_eq!(base32_decode(" MZ XW6 ").expect("whitespace"), b"foo");
        assert_eq!(
            base32_decode("MZXW6YTBOI======").expect("padding"),
            b"foobar"
        );
        assert_eq!(base32_decode("MZXW6===").expect("padding"), b"foo");
    }

    #[test]
    fn rejects_invalid_input() {
        for invalid in ["MZXW6Y", "A", "MZXW6=", "MZXW6==", "MZXW6== ", "!", "MZXW1"] {
            assert_eq!(
                base32_decode(invalid),
                Err(TotpError::InvalidBase32),
                "input {invalid:?}"
            );
        }
        assert_eq!(base32_decode("MY======").expect("padded valid"), b"f");
    }

    #[test]
    fn rejects_non_canonical_trailing_bits() {
        // "MY" encodes the single byte 0x66; "M3" has the same high bits but
        // non-zero trailing bits and must not decode to the same byte.
        assert_eq!(base32_decode("MY").expect("canonical"), b"f");
        assert_eq!(base32_decode("M3"), Err(TotpError::InvalidBase32));
    }
}
