//! Feature-gated entry points used by the coverage-guided fuzz harness.
//!
//! These functions are not part of the supported API. They exist only when
//! the `fuzz` feature is enabled so the fuzz crate can exercise internal
//! parser state machines without duplicating them.

use crate::body::{ChunkedDecoder, DecodeOutcome};
use crate::config::Limits;
use crate::parser::{HeadParser, HeadProgress};
use crate::request::Scheme;

#[cfg(feature = "http2")]
use crate::http2::{
    classify_target, copy_h2_response_headers, copy_request_headers, expect_state, host_conflicts,
    is_h2_managed_response_header,
};
#[cfg(feature = "http2")]
use crate::response::Response;
#[cfg(feature = "http2")]
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};

/// Run the one-shot request-head parser on arbitrary bytes.
///
/// Returns `true` when the input formed a complete valid request head. Errors
/// are expected for most fuzz inputs and are discarded.
pub fn parse_request_head(input: &[u8]) -> bool {
    HeadParser::new(Scheme::Http)
        .parse(input, &Limits::default())
        .is_ok_and(|progress| progress == HeadProgress::Complete)
}

/// Feed the request-head parser one byte at a time.
///
/// This exercises the incremental state machine, including pending request
/// lines, partial headers, and limits checked before a line is complete.
pub fn parse_request_head_incremental(input: &[u8]) -> bool {
    let mut parser = HeadParser::new(Scheme::Http);
    let mut buffer = Vec::with_capacity(input.len());
    for byte in input {
        buffer.push(*byte);
        match parser.parse(&buffer, &Limits::default()) {
            Ok(HeadProgress::Complete) => return true,
            Ok(HeadProgress::Incomplete) => {}
            Err(_) => return false,
        }
    }
    false
}

/// Run the chunked request-body decoder on arbitrary bytes.
///
/// The decoded scratch buffer is intentionally discarded; the target is
/// parser/framing safety rather than body semantics.
pub fn decode_chunked_body(input: &[u8]) -> bool {
    let mut decoder = ChunkedDecoder::new();
    let mut scratch = Vec::new();
    decoder
        .decode(input, &mut scratch, &Limits::default())
        .is_ok()
}

/// Feed the chunked request-body decoder one byte at a time.
///
/// Exercises incomplete chunk size lines, partial chunk data, and trailers.
pub fn decode_chunked_body_incremental(input: &[u8]) -> bool {
    let mut decoder = ChunkedDecoder::new();
    let mut scratch = Vec::new();
    let mut buffer = Vec::with_capacity(input.len());
    for byte in input {
        buffer.push(*byte);
        match decoder.decode(&buffer, &mut scratch, &Limits::default()) {
            Ok(DecodeOutcome::Complete { .. }) => return true,
            Ok(DecodeOutcome::NeedMore) => {}
            Err(_) => return false,
        }
    }
    false
}

#[cfg(feature = "http2")]
const FUZZ_HEADER_NAMES: &[&str] = &[
    "host",
    "expect",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "proxy-connection",
    "upgrade",
    "te",
    "trailer",
    "date",
    "x-multi",
    "x-value",
    "cookie",
];

#[cfg(feature = "http2")]
fn fuzz_headers(input: &[u8]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (index, chunk) in input.split(|&byte| byte == b'\n').take(32).enumerate() {
        let value: Vec<u8> = chunk
            .iter()
            .copied()
            .filter(|byte| byte.is_ascii_graphic() || *byte == b' ' || *byte == b'\t')
            .collect();
        let name = HeaderName::from_static(FUZZ_HEADER_NAMES[index % FUZZ_HEADER_NAMES.len()]);
        if let Ok(value) = HeaderValue::from_bytes(&value) {
            headers.append(name, value);
        }
    }
    headers
}

/// Exercise Keldstone's HTTP/2 request-header and target conversion helpers.
///
/// The h2 crate owns framing and HPACK parsing. This target covers Keldstone's
/// own semantic conversion: header-buffer/span construction, outer-whitespace
/// trimming, authority/Host comparison, target classification, and Expect
/// parsing.
#[cfg(feature = "http2")]
pub fn http2_request_conversion(input: &[u8]) -> bool {
    let headers = fuzz_headers(input);
    let method = match input.first().copied().unwrap_or_default() % 5 {
        0 => Method::GET,
        1 => Method::OPTIONS,
        2 => Method::POST,
        3 => Method::CONNECT,
        _ => Method::HEAD,
    };
    let target = input.get(1..).unwrap_or_default();
    let authority = input
        .split(|&byte| byte == b'\n')
        .nth(1)
        .unwrap_or_default();

    let _ = classify_target(&method, target);
    let _ = host_conflicts(authority, &headers);
    let _ = expect_state(&headers);
    let (buffer, spans) = copy_request_headers(&headers);
    spans.iter().all(|span| {
        span.name.start() <= span.name.end()
            && span.value.start() <= span.value.end()
            && span.value.end() <= buffer.len()
    })
}

/// Exercise Keldstone's HTTP/2 response-header sanitization helper.
///
/// Upstream h2 validates frame/header encoding. This target verifies that the
/// Keldstone-owned filter never lets an engine-managed or connection-specific
/// field through.
#[cfg(feature = "http2")]
pub fn http2_response_header_filter(input: &[u8]) -> bool {
    let mut response = Response::new(StatusCode::OK, b"body".as_slice());
    for (name, value) in fuzz_headers(input).iter() {
        response.headers_mut().append(name.clone(), value.clone());
    }
    let mut output = HeaderMap::new();
    copy_h2_response_headers(response.headers(), &mut output);
    output
        .iter()
        .all(|(name, _)| !is_h2_managed_response_header(name))
}
