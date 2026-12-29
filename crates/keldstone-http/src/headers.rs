//! Header validation and zero-copy request header access.

use std::net::Ipv6Addr;

use http::HeaderMap;

/// A byte range inside either the current request buffer or the parser's
/// response-header scratch space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Span {
    start: u32,
    end: u32,
}

impl Span {
    pub(crate) fn new(start: usize, end: usize) -> Self {
        debug_assert!(start <= end);
        debug_assert!(end <= u32::MAX as usize);
        Self {
            start: start as u32,
            end: end as u32,
        }
    }

    pub(crate) fn start(self) -> usize {
        self.start as usize
    }

    pub(crate) fn end(self) -> usize {
        self.end as usize
    }

    pub(crate) fn get(self, buffer: &[u8]) -> &[u8] {
        &buffer[self.start()..self.end()]
    }
}

/// The name and value ranges of one request header field line.
///
/// Offsets are relative to the start of the connection's unread buffer. The
/// bytes themselves remain in that buffer, so no per-header allocation is
/// needed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeaderSpan {
    pub(crate) name: Span,
    pub(crate) value: Span,
}

/// Owned request-header storage used when the semantic request is transformed.
///
/// The default request path borrows headers from the connection buffer. This
/// type provides the same header view from an owned byte buffer for opt-in
/// transformations such as request decompression.
#[derive(Debug, Clone, Default)]
pub struct RequestHeaderBuffer {
    buffer: Vec<u8>,
    spans: Vec<HeaderSpan>,
}

impl RequestHeaderBuffer {
    /// Build a header view from a validated header map.
    pub fn from_header_map(headers: &HeaderMap) -> Self {
        let mut buffer = Vec::new();
        let mut spans = Vec::with_capacity(headers.len());
        for (name, value) in headers {
            let name_start = buffer.len();
            buffer.extend_from_slice(name.as_str().as_bytes());
            let name_end = buffer.len();
            let value_start = buffer.len();
            buffer.extend_from_slice(value.as_bytes());
            let value_end = buffer.len();
            spans.push(HeaderSpan {
                name: Span::new(name_start, name_end),
                value: Span::new(value_start, value_end),
            });
        }
        Self { buffer, spans }
    }

    pub(crate) fn buffer(&self) -> &[u8] {
        &self.buffer
    }

    pub(crate) fn spans(&self) -> &[HeaderSpan] {
        &self.spans
    }
}

/// A borrowed request header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header<'a> {
    /// The field name as it appeared on the wire. Header names are always
    /// ASCII tokens.
    pub name: &'a [u8],
    /// The field value with outer optional whitespace removed. Values can
    /// contain opaque `obs-text` bytes and are therefore exposed as bytes.
    pub value: &'a [u8],
}

impl Header<'_> {
    /// Case-insensitive field-name comparison.
    pub fn name_eq_ignore_ascii_case(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name.as_bytes())
    }
}

/// A borrowed, ordered view of a request's header fields.
///
/// Lookup is a linear scan. Header sections are bounded and typically small,
/// and avoiding a hash table is what keeps parsing allocation-free.
#[derive(Debug, Clone, Copy)]
pub struct RequestHeaders<'a> {
    buffer: &'a [u8],
    spans: &'a [HeaderSpan],
}

impl<'a> RequestHeaders<'a> {
    pub(crate) fn new(buffer: &'a [u8], spans: &'a [HeaderSpan]) -> Self {
        Self { buffer, spans }
    }

    /// Number of header fields, including duplicates.
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// Whether the header section is empty.
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// Iterate over fields in wire order.
    pub fn iter(&self) -> RequestHeadersIter<'a> {
        RequestHeadersIter {
            buffer: self.buffer,
            spans: self.spans,
            index: 0,
        }
    }

    /// Return the value of the first field with this name, if any.
    pub fn get(&self, name: &str) -> Option<&'a [u8]> {
        let wanted = name.as_bytes();
        self.spans.iter().find_map(|span| {
            if span.name.get(self.buffer).eq_ignore_ascii_case(wanted) {
                Some(span.value.get(self.buffer))
            } else {
                None
            }
        })
    }
}

/// Iterator returned by [`RequestHeaders::iter`].
#[derive(Debug, Clone)]
pub struct RequestHeadersIter<'a> {
    buffer: &'a [u8],
    spans: &'a [HeaderSpan],
    index: usize,
}

impl<'a> Iterator for RequestHeadersIter<'a> {
    type Item = Header<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let span = self.spans.get(self.index)?;
        self.index += 1;
        Some(Header {
            name: span.name.get(self.buffer),
            value: span.value.get(self.buffer),
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.spans.len().saturating_sub(self.index);
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for RequestHeadersIter<'_> {}

const fn token_table() -> [bool; 256] {
    let mut table = [false; 256];
    let mut byte = 0usize;
    while byte < 256 {
        let b = byte as u8;
        table[byte] = (b >= b'0' && b <= b'9')
            || (b >= b'A' && b <= b'Z')
            || (b >= b'a' && b <= b'z')
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            );
        byte += 1;
    }
    table
}

static TOKEN_TABLE: [bool; 256] = token_table();

/// Whether `byte` is an RFC 9110 token character.
pub(crate) fn is_token_byte(byte: u8) -> bool {
    TOKEN_TABLE[byte as usize]
}

/// Whether `bytes` is a non-empty RFC 9110 token.
pub(crate) fn is_token(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&byte| is_token_byte(byte))
}

/// Whether `byte` is optional whitespace (SP or HTAB).
pub(crate) fn is_ows(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// Remove leading and trailing SP/HTAB.
pub(crate) fn trim_ows(mut value: &[u8]) -> &[u8] {
    while let Some((first, rest)) = value.split_first() {
        if is_ows(*first) {
            value = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = value.split_last() {
        if is_ows(*last) {
            value = rest;
        } else {
            break;
        }
    }
    value
}

/// Validate an RFC 9110 field value after outer whitespace has been removed.
///
/// Visible ASCII, SP, HTAB, and opaque `obs-text` are accepted. CR, LF, NUL,
/// DEL, and all other control characters are rejected.
pub(crate) fn valid_field_value(value: &[u8]) -> bool {
    value
        .iter()
        .all(|&byte| byte == b'\t' || (0x20..=0x7e).contains(&byte) || byte >= 0x80)
}

/// Whether `byte` can appear in a non-whitespace request-target.
///
/// The request-target is kept as opaque bytes until routing. Keldstone rejects
/// control bytes, whitespace, non-ASCII bytes, and `#` instead of trying to
/// repair a malformed target.
pub(crate) fn valid_target_byte(byte: u8) -> bool {
    (0x21..=0x7e).contains(&byte) && byte != b'#'
}

/// Validate a host and optional port, with no userinfo, path, or whitespace.
///
/// Both the Host field value and the authority of an absolute-form target use
/// this check. The host is not lowercased or otherwise rewritten.
pub(crate) fn valid_authority(value: &[u8]) -> bool {
    if value.is_empty() || !value.is_ascii() {
        return false;
    }

    if value[0] == b'[' {
        let Some(close) = memchr::memchr(b']', value) else {
            return false;
        };
        let host = &value[1..close];
        if host.is_empty() {
            return false;
        }
        let Ok(host) = std::str::from_utf8(host) else {
            return false;
        };
        if host.parse::<Ipv6Addr>().is_err() {
            return false;
        }

        let rest = &value[close + 1..];
        return match rest {
            [] => true,
            [b':', port @ ..] => valid_port(port),
            _ => false,
        };
    }

    let (host, port) = match memchr::memchr(b':', value) {
        Some(colon) => (&value[..colon], Some(&value[colon + 1..])),
        None => (value, None),
    };

    if host.is_empty() || memchr::memchr(b':', host).is_some() {
        return false;
    }

    if !host
        .iter()
        .all(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
    {
        return false;
    }

    match port {
        Some(port) => valid_port(port),
        None => true,
    }
}

fn valid_port(port: &[u8]) -> bool {
    if port.is_empty() || port.len() > 5 || !port.iter().all(u8::is_ascii_digit) {
        return false;
    }

    let mut value = 0u32;
    for &digit in port {
        value = value * 10 + u32::from(digit - b'0');
    }
    value <= 65_535
}

#[cfg(test)]
mod tests {
    use super::{is_token, trim_ows, valid_authority, valid_field_value};

    #[test]
    fn token_validation_matches_rfc_rules() {
        assert!(is_token(b"content-type"));
        assert!(is_token(b"GET"));
        assert!(is_token(b"!#$%&'*+-.^_`|~"));
        assert!(!is_token(b""));
        assert!(!is_token(b"bad name"));
        assert!(!is_token(b"bad:name"));
        assert!(!is_token("caf\u{e9}".as_bytes()));
    }

    #[test]
    fn ows_is_trimmed_but_internal_space_is_kept() {
        assert_eq!(trim_ows(b" \t value \t"), b"value");
        assert_eq!(trim_ows(b"a  b"), b"a  b");
        assert_eq!(trim_ows(b"\t"), b"");
    }

    #[test]
    fn field_values_reject_control_bytes() {
        assert!(valid_field_value(b""));
        assert!(valid_field_value(b"plain value\twith tab"));
        assert!(valid_field_value(&[0x80, 0xff]));
        assert!(!valid_field_value(b"line\rbreak"));
        assert!(!valid_field_value(b"nul\0byte"));
        assert!(!valid_field_value(&[0x7f]));
        assert!(!valid_field_value(&[0x1f]));
    }

    #[test]
    fn authority_accepts_hosts_and_ports() {
        for value in [
            b"example.com".as_slice(),
            b"example.com:8080",
            b"localhost",
            b"127.0.0.1:80",
            b"[::1]",
            b"[2001:db8::1]:443",
            b"internal_host:0",
            b"EXAMPLE.com:65535",
        ] {
            assert!(valid_authority(value), "{value:?} should be accepted");
        }
    }

    #[test]
    fn authority_rejects_userinfo_paths_and_bad_ports() {
        for value in [
            b"".as_slice(),
            b"user@example.com",
            b"example.com/path",
            b"example.com?query",
            b"example.com:",
            b"example.com:65536",
            b"example.com:abc",
            b"example.com:80:90",
            b"bad host",
            b"::1",
            b"[::1",
            b"[not-ipv6]",
            b"[::1]extra",
            b"example.com\n",
        ] {
            assert!(!valid_authority(value), "{value:?} should be rejected");
        }
    }
}
