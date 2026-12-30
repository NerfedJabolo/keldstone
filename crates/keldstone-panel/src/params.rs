//! Bounded query-string parsing for read-only workbench views.

use keldstone::RawRequest;

const MAX_QUERY_BYTES: usize = 8 * 1024;
const MAX_QUERY_PAIRS: usize = 64;

/// Why a panel query string was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QueryError {
    /// The raw query exceeds the panel's bounded query limit.
    TooLarge,
    /// The query declares more pairs than the panel accepts.
    TooManyPairs,
}

/// Parse a request query into decoded key/value pairs.
///
/// The panel only supports small, flat filters. Oversized queries are rejected
/// instead of being decoded into unbounded allocations.
pub(crate) fn parse_query(request: &RawRequest) -> Result<Vec<(String, String)>, QueryError> {
    let Some(query) = request.query.as_deref() else {
        return Ok(Vec::new());
    };
    if query.len() > MAX_QUERY_BYTES {
        return Err(QueryError::TooLarge);
    }
    let raw_pairs: Vec<&str> = query.split('&').filter(|pair| !pair.is_empty()).collect();
    if raw_pairs.len() > MAX_QUERY_PAIRS {
        return Err(QueryError::TooManyPairs);
    }
    Ok(raw_pairs
        .into_iter()
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode_component(key), decode_component(value))
        })
        .collect())
}

/// Look up the first value for a query parameter.
pub(crate) fn value<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Look up the first non-empty value for a query parameter.
pub(crate) fn non_empty<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    value(pairs, name).filter(|value| !value.is_empty())
}

fn decode_component(component: &str) -> String {
    let bytes = component.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                    decoded.push((high << 4) | low);
                    index += 3;
                } else {
                    decoded.push(bytes[index]);
                    index += 1;
                }
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
