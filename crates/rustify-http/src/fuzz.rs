//! Feature-gated entry points used by the coverage-guided fuzz harness.
//!
//! These functions are not part of the supported API. They exist only when
//! the `fuzz` feature is enabled so the fuzz crate can exercise internal
//! parser state machines without duplicating them.

use crate::body::{ChunkedDecoder, DecodeOutcome};
use crate::config::Limits;
use crate::parser::{HeadParser, HeadProgress};
use crate::request::Scheme;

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
