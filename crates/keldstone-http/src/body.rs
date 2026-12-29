//! Chunked request-body decoding.
//!
//! The decoder runs against the growing connection buffer. It never consumes
//! bytes itself; it advances an offset and appends decoded content to a scratch
//! buffer. The connection advances its read buffer only after the response is
//! finished, so request slices stay stable while a handler runs.

use http::{HeaderMap, HeaderName, HeaderValue};
use memchr::{memchr, memchr2};

use crate::config::Limits;
use crate::error::{ProtocolError, ProtocolErrorKind};
use crate::headers::{is_ows, is_token, is_token_byte, trim_ows, valid_field_value};

/// Result of one decoding attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeOutcome {
    /// The chunked message ended. `raw_len` counts raw bytes from the start of
    /// the chunked message through the final trailer-section CRLF.
    Complete { raw_len: usize },
    /// More input is needed.
    NeedMore,
}

#[derive(Debug, Clone, Copy)]
enum State {
    SizeLine,
    Data { remaining: usize },
    DataCrlf,
    Trailers,
    Done,
}

/// Incremental chunked-body decoder.
pub(crate) struct ChunkedDecoder {
    state: State,
    pos: usize,
    trailer_bytes: usize,
    decoded: u64,
    trailers: HeaderMap,
}

impl ChunkedDecoder {
    pub(crate) fn new() -> Self {
        Self {
            state: State::SizeLine,
            pos: 0,
            trailer_bytes: 0,
            decoded: 0,
            trailers: HeaderMap::new(),
        }
    }

    /// Decode as much as possible from `input`.
    ///
    /// `input` begins at the first byte after the request head and may grow
    /// between calls. The decoder's offset is relative to that start.
    pub(crate) fn decode(
        &mut self,
        input: &[u8],
        scratch: &mut Vec<u8>,
        limits: &Limits,
    ) -> Result<DecodeOutcome, ProtocolError> {
        loop {
            match self.state {
                State::SizeLine => {
                    let Some(line_end) = find_crlf(input, self.pos)? else {
                        let pending_end = if input.last() == Some(&b'\r') {
                            input.len().saturating_sub(1)
                        } else {
                            input.len()
                        };
                        if pending_end.saturating_sub(self.pos) > limits.max_chunk_line_bytes {
                            return Err(content_too_large());
                        }
                        return Ok(DecodeOutcome::NeedMore);
                    };

                    let line_len = line_end - self.pos;
                    if line_len > limits.max_chunk_line_bytes {
                        return Err(content_too_large());
                    }

                    let size = parse_chunk_size(&input[self.pos..line_end])?;
                    self.pos = line_end + 2;
                    check_wire_limit(self.pos, limits)?;

                    if size == 0 {
                        self.trailer_bytes = 0;
                        self.state = State::Trailers;
                    } else {
                        if size > limits.max_body_bytes.saturating_sub(self.decoded) {
                            return Err(content_too_large());
                        }
                        let remaining = usize::try_from(size).map_err(|_| content_too_large())?;
                        self.state = State::Data { remaining };
                    }
                }
                State::Data { remaining } => {
                    let available = input.len().saturating_sub(self.pos);
                    if available == 0 {
                        return Ok(DecodeOutcome::NeedMore);
                    }

                    let take = remaining.min(available);
                    let next_pos = self.pos.checked_add(take).ok_or_else(content_too_large)?;
                    check_wire_limit(next_pos, limits)?;
                    scratch.extend_from_slice(&input[self.pos..next_pos]);
                    self.decoded = self.decoded.saturating_add(take as u64);
                    self.pos = next_pos;

                    if take == remaining {
                        self.state = State::DataCrlf;
                    } else {
                        self.state = State::Data {
                            remaining: remaining - take,
                        };
                        return Ok(DecodeOutcome::NeedMore);
                    }
                }
                State::DataCrlf => {
                    let available = input.len().saturating_sub(self.pos);
                    if available == 0 {
                        return Ok(DecodeOutcome::NeedMore);
                    }
                    if input[self.pos] != b'\r' {
                        return Err(ProtocolError::bad_request());
                    }
                    if available == 1 {
                        return Ok(DecodeOutcome::NeedMore);
                    }
                    if input[self.pos + 1] != b'\n' {
                        return Err(ProtocolError::bad_request());
                    }
                    self.pos += 2;
                    check_wire_limit(self.pos, limits)?;
                    self.state = State::SizeLine;
                }
                State::Trailers => {
                    let Some(line_end) = find_crlf(input, self.pos)? else {
                        let pending_end = if input.last() == Some(&b'\r') {
                            input.len().saturating_sub(1)
                        } else {
                            input.len()
                        };
                        let pending_line = pending_end.saturating_sub(self.pos);
                        if self
                            .trailer_bytes
                            .saturating_add(pending_line)
                            .saturating_add(2)
                            > limits.max_trailer_bytes
                        {
                            return Err(content_too_large());
                        }
                        return Ok(DecodeOutcome::NeedMore);
                    };

                    let line_len = line_end - self.pos;
                    let next_trailer_bytes = self
                        .trailer_bytes
                        .saturating_add(line_len)
                        .saturating_add(2);
                    if next_trailer_bytes > limits.max_trailer_bytes {
                        return Err(content_too_large());
                    }

                    if line_len == 0 {
                        self.pos = line_end + 2;
                        check_wire_limit(self.pos, limits)?;
                        self.state = State::Done;
                        return Ok(DecodeOutcome::Complete { raw_len: self.pos });
                    }

                    validate_trailer_line(&input[self.pos..line_end])?;
                    let (name, value) = parse_trailer_line(&input[self.pos..line_end])?;
                    self.trailers.append(name, value);
                    self.trailer_bytes = next_trailer_bytes;
                    self.pos = line_end + 2;
                    check_wire_limit(self.pos, limits)?;
                }
                State::Done => {
                    return Ok(DecodeOutcome::Complete { raw_len: self.pos });
                }
            }
        }
    }

    pub(crate) fn trailers(&self) -> &HeaderMap {
        &self.trailers
    }
}

fn parse_trailer_line(line: &[u8]) -> Result<(HeaderName, HeaderValue), ProtocolError> {
    let Some(colon) = line.iter().position(|&byte| byte == b':') else {
        return Err(ProtocolError::bad_request());
    };
    let name = HeaderName::from_bytes(&line[..colon]).map_err(|_| ProtocolError::bad_request())?;
    let value = HeaderValue::from_bytes(trim_ows(&line[colon + 1..]))
        .map_err(|_| ProtocolError::bad_request())?;
    Ok((name, value))
}

fn content_too_large() -> ProtocolError {
    ProtocolError::new(ProtocolErrorKind::ContentTooLarge)
}

fn check_wire_limit(pos: usize, limits: &Limits) -> Result<(), ProtocolError> {
    if pos as u64 > limits.max_body_wire_bytes {
        return Err(content_too_large());
    }
    Ok(())
}

fn find_crlf(input: &[u8], start: usize) -> Result<Option<usize>, ProtocolError> {
    let Some(relative) = memchr2(b'\r', b'\n', input.get(start..).unwrap_or_default()) else {
        return Ok(None);
    };
    let index = start + relative;

    match input[index] {
        b'\n' => Err(ProtocolError::bad_request()),
        b'\r' => {
            if index + 1 >= input.len() {
                Ok(None)
            } else if input[index + 1] == b'\n' {
                Ok(Some(index))
            } else {
                Err(ProtocolError::bad_request())
            }
        }
        _ => unreachable!("memchr2 only returns CR or LF"),
    }
}

fn parse_chunk_size(line: &[u8]) -> Result<u64, ProtocolError> {
    let mut pos = 0usize;
    let mut size = 0u64;
    let mut digits = 0usize;

    while let Some(&byte) = line.get(pos) {
        let Some(digit) = hex_value(byte) else {
            break;
        };
        size = size
            .checked_mul(16)
            .and_then(|value| value.checked_add(u64::from(digit)))
            .ok_or_else(ProtocolError::bad_request)?;
        digits += 1;
        pos += 1;
    }

    if digits == 0 {
        return Err(ProtocolError::bad_request());
    }

    validate_chunk_extensions(&line[pos..])?;
    Ok(size)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn validate_chunk_extensions(bytes: &[u8]) -> Result<(), ProtocolError> {
    let mut pos = 0usize;
    loop {
        skip_ows(bytes, &mut pos);
        if pos == bytes.len() {
            return Ok(());
        }
        if bytes[pos] != b';' {
            return Err(ProtocolError::bad_request());
        }
        pos += 1;
        skip_ows(bytes, &mut pos);
        parse_ext_token(bytes, &mut pos)?;
        skip_ows(bytes, &mut pos);
        if bytes.get(pos) == Some(&b'=') {
            pos += 1;
            skip_ows(bytes, &mut pos);
            parse_ext_value(bytes, &mut pos)?;
        }
    }
}

fn parse_ext_token(bytes: &[u8], pos: &mut usize) -> Result<(), ProtocolError> {
    let start = *pos;
    while bytes.get(*pos).is_some_and(|&byte| is_token_byte(byte)) {
        *pos += 1;
    }
    if *pos == start {
        return Err(ProtocolError::bad_request());
    }
    Ok(())
}

fn parse_ext_value(bytes: &[u8], pos: &mut usize) -> Result<(), ProtocolError> {
    match bytes.get(*pos) {
        Some(&b'"') => {
            *pos += 1;
            loop {
                match bytes.get(*pos) {
                    None => return Err(ProtocolError::bad_request()),
                    Some(&b'\\') => {
                        *pos += 1;
                        match bytes.get(*pos) {
                            Some(&byte)
                                if byte == b'\t'
                                    || (0x20..=0x7e).contains(&byte)
                                    || byte >= 0x80 =>
                            {
                                *pos += 1;
                            }
                            _ => return Err(ProtocolError::bad_request()),
                        }
                    }
                    Some(&b'"') => {
                        *pos += 1;
                        return Ok(());
                    }
                    Some(&byte)
                        if byte == b'\t'
                            || byte == b' '
                            || (0x21..=0x7e).contains(&byte)
                            || byte >= 0x80 =>
                    {
                        *pos += 1;
                    }
                    Some(_) => return Err(ProtocolError::bad_request()),
                }
            }
        }
        Some(_) => parse_ext_token(bytes, pos),
        None => Err(ProtocolError::bad_request()),
    }
}

fn skip_ows(bytes: &[u8], pos: &mut usize) {
    while bytes.get(*pos).is_some_and(|&byte| is_ows(byte)) {
        *pos += 1;
    }
}

fn validate_trailer_line(line: &[u8]) -> Result<(), ProtocolError> {
    let Some(colon) = memchr(b':', line) else {
        return Err(ProtocolError::bad_request());
    };
    if !is_token(&line[..colon]) {
        return Err(ProtocolError::bad_request());
    }
    let value = trim_ows(&line[colon + 1..]);
    if !valid_field_value(value) {
        return Err(ProtocolError::bad_request());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
