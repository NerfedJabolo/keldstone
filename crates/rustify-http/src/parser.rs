//! Incremental HTTP/1.1 request-head parsing.
//!
//! The parser operates on a connection-owned byte buffer. It stores offsets
//! into that buffer instead of copying fields, so a completed request can be
//! handed to the service as borrowed slices.
//!
//! The state machine stops at the first incomplete line. Bytes already
//! consumed are remembered, so a slow sender cannot force the parser to
//! rescan the whole header section.

use http::Method;
use memchr::{memchr, memchr2};
use smallvec::SmallVec;

use crate::config::Limits;
use crate::error::{ProtocolError, ProtocolErrorKind};
use crate::headers::{
    HeaderSpan, Span, is_ows, is_token, is_token_byte, trim_ows, valid_authority,
    valid_field_value, valid_target_byte,
};
use crate::request::{RequestHead, Scheme, TargetKind, Version};

const INLINE_HEADER_SPANS: usize = 16;

/// How a request body is framed on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BodyFraming {
    /// No Transfer-Encoding and no Content-Length.
    None,
    /// A Content-Length delimited body.
    ContentLength(u64),
    /// A chunked body.
    Chunked,
}

impl BodyFraming {
    /// Whether the framing indicates that body octets follow.
    pub(crate) fn has_body(self) -> bool {
        match self {
            Self::None => false,
            Self::ContentLength(0) => false,
            Self::ContentLength(_) | Self::Chunked => true,
        }
    }
}

/// Semantic fields extracted from a request head.
#[derive(Debug)]
pub(crate) struct HeadFields {
    pub(crate) spans: SmallVec<[HeaderSpan; INLINE_HEADER_SPANS]>,
    pub(crate) method: Option<Method>,
    pub(crate) version: Version,
    pub(crate) target_kind: TargetKind,
    raw_target: Span,
    path: Span,
    query: Option<Span>,
    authority: Option<Span>,
    pub(crate) framing: BodyFraming,
    pub(crate) expect_continue: bool,
    pub(crate) request_close: bool,
}

impl HeadFields {
    fn new() -> Self {
        Self {
            spans: SmallVec::new(),
            method: None,
            version: Version::Http11,
            target_kind: TargetKind::Origin,
            raw_target: Span::default(),
            path: Span::default(),
            query: None,
            authority: None,
            framing: BodyFraming::None,
            expect_continue: false,
            request_close: false,
        }
    }

    fn reset(&mut self) {
        self.spans.clear();
        self.method = None;
        self.version = Version::Http11;
        self.target_kind = TargetKind::Origin;
        self.raw_target = Span::default();
        self.path = Span::default();
        self.query = None;
        self.authority = None;
        self.framing = BodyFraming::None;
        self.expect_continue = false;
        self.request_close = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    RequestLine,
    Headers,
}

/// Progress of a head parse attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeadProgress {
    /// A complete request head is available.
    Complete,
    /// More bytes are needed before a decision can be made.
    Incomplete,
}

/// Reusable incremental request-head parser.
#[derive(Debug)]
pub(crate) struct HeadParser {
    fields: HeadFields,
    scheme: Scheme,
    state: State,
    line_start: usize,
    scan_pos: usize,
    headers_start: usize,
    header_bytes: usize,
    header_count: usize,
    leading_empty_lines: usize,
    head_end: usize,
    complete: bool,
}

impl HeadParser {
    pub(crate) fn new(scheme: Scheme) -> Self {
        Self {
            fields: HeadFields::new(),
            scheme,
            state: State::RequestLine,
            line_start: 0,
            scan_pos: 0,
            headers_start: 0,
            header_bytes: 0,
            header_count: 0,
            leading_empty_lines: 0,
            head_end: 0,
            complete: false,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.fields.reset();
        self.state = State::RequestLine;
        self.line_start = 0;
        self.scan_pos = 0;
        self.headers_start = 0;
        self.header_bytes = 0;
        self.header_count = 0;
        self.leading_empty_lines = 0;
        self.head_end = 0;
        self.complete = false;
    }

    pub(crate) fn fields(&self) -> &HeadFields {
        &self.fields
    }

    /// Offset just past the header section's terminating CRLF.
    pub(crate) fn head_end(&self) -> usize {
        self.head_end
    }

    pub(crate) fn head_request(&self) -> bool {
        self.fields
            .method
            .as_ref()
            .is_some_and(|method| method == Method::HEAD)
    }

    pub(crate) fn framing(&self) -> BodyFraming {
        self.fields.framing
    }

    pub(crate) fn expect_continue(&self) -> bool {
        self.fields.expect_continue
    }

    pub(crate) fn request_head<'a>(&'a self, buffer: &'a [u8]) -> RequestHead<'a> {
        debug_assert!(self.complete, "request head must be complete");
        let method = self
            .fields
            .method
            .as_ref()
            .expect("completed request head has a method");
        RequestHead::new(
            method,
            self.fields.version,
            self.scheme,
            self.fields.target_kind,
            buffer,
            self.fields.spans.as_slice(),
            self.fields.raw_target.get(buffer),
            self.fields.path.get(buffer),
            self.fields.query.map(|span| span.get(buffer)),
            self.fields.authority.map(|span| span.get(buffer)),
        )
    }

    /// Parse as much of `buf` as is available.
    ///
    /// `buf` starts at the beginning of the current unread data and grows
    /// append-only while a head is being parsed. On success, offsets stored in
    /// the parser refer to this buffer.
    pub(crate) fn parse(
        &mut self,
        buf: &[u8],
        limits: &Limits,
    ) -> Result<HeadProgress, ProtocolError> {
        if self.complete {
            return Ok(HeadProgress::Complete);
        }

        loop {
            match self.state {
                State::RequestLine => {
                    let Some(line_end) = self.find_line_end(buf)? else {
                        let pending = self.scan_pos.saturating_sub(self.line_start);
                        if pending > limits.max_request_line {
                            return Err(ProtocolError::new(ProtocolErrorKind::UriTooLong));
                        }
                        return Ok(HeadProgress::Incomplete);
                    };

                    let line_len = line_end - self.line_start;
                    if line_len == 0 {
                        self.leading_empty_lines += 1;
                        if self.leading_empty_lines > limits.max_leading_empty_lines {
                            return Err(ProtocolError::bad_request());
                        }
                        self.line_start = self.scan_pos;
                        continue;
                    }

                    if line_len > limits.max_request_line {
                        return Err(ProtocolError::new(ProtocolErrorKind::UriTooLong));
                    }

                    self.parse_request_line(buf, line_end)?;
                    self.state = State::Headers;
                    self.headers_start = self.scan_pos;
                    self.line_start = self.scan_pos;
                    self.header_bytes = 0;
                    self.header_count = 0;
                }
                State::Headers => {
                    let Some(line_end) = self.find_line_end(buf)? else {
                        let pending_line = self.scan_pos.saturating_sub(self.line_start);
                        if self
                            .header_bytes
                            .saturating_add(pending_line)
                            .saturating_add(2)
                            > limits.max_header_bytes
                        {
                            return Err(ProtocolError::new(
                                ProtocolErrorKind::HeaderFieldsTooLarge,
                            ));
                        }
                        return Ok(HeadProgress::Incomplete);
                    };

                    let line_len = line_end - self.line_start;
                    self.header_bytes = self.header_bytes.saturating_add(line_len + 2);
                    if self.header_bytes > limits.max_header_bytes {
                        return Err(ProtocolError::new(ProtocolErrorKind::HeaderFieldsTooLarge));
                    }

                    if line_len == 0 {
                        self.head_end = line_end + 2;
                        finalize_head(&mut self.fields, buf, limits)?;
                        self.complete = true;
                        return Ok(HeadProgress::Complete);
                    }

                    self.header_count += 1;
                    if self.header_count > limits.max_header_count {
                        return Err(ProtocolError::new(ProtocolErrorKind::HeaderFieldsTooLarge));
                    }

                    self.parse_header_line(buf, line_end)?;
                    self.line_start = self.scan_pos;
                }
            }
        }
    }

    /// Find the next CRLF. A bare LF or a CR not followed by LF is fatal.
    fn find_line_end(&mut self, buf: &[u8]) -> Result<Option<usize>, ProtocolError> {
        let pos = self.scan_pos;

        if let Some(relative) = memchr2(b'\r', b'\n', &buf[pos..]) {
            let index = pos + relative;
            match buf[index] {
                b'\n' => return Err(ProtocolError::bad_request()),
                b'\r' => {
                    if index + 1 >= buf.len() {
                        self.scan_pos = index;
                        return Ok(None);
                    }
                    if buf[index + 1] != b'\n' {
                        return Err(ProtocolError::bad_request());
                    }
                    self.scan_pos = index + 2;
                    return Ok(Some(index));
                }
                _ => unreachable!("memchr2 only returns CR or LF"),
            }
        }

        self.scan_pos = buf.len();
        Ok(None)
    }

    fn parse_request_line(&mut self, buf: &[u8], line_end: usize) -> Result<(), ProtocolError> {
        let line = &buf[self.line_start..line_end];
        let request_line_start = self.line_start;

        let Some(first_sp) = memchr(b' ', line) else {
            return Err(ProtocolError::bad_request());
        };
        let method_bytes = &line[..first_sp];
        if !is_token(method_bytes) {
            return Err(ProtocolError::bad_request());
        }
        let method = Method::from_bytes(method_bytes).map_err(|_| ProtocolError::bad_request())?;

        let rest = &line[first_sp + 1..];
        let Some(second_sp_relative) = memchr(b' ', rest) else {
            return Err(ProtocolError::bad_request());
        };
        let target_bytes = &rest[..second_sp_relative];
        let version_bytes = &rest[second_sp_relative + 1..];

        if target_bytes.is_empty() || version_bytes.is_empty() {
            return Err(ProtocolError::bad_request());
        }
        if memchr(b' ', version_bytes).is_some() {
            return Err(ProtocolError::bad_request());
        }

        let version = parse_version(version_bytes)?;
        let is_connect = method == Method::CONNECT;

        self.fields.method = Some(method);
        self.fields.version = version;

        if is_connect {
            // CONNECT tunneling is not part of the first-release engine. A
            // 501 avoids implying the method is implemented for this resource.
            return Err(ProtocolError::new(ProtocolErrorKind::NotImplemented));
        }

        let target_start = request_line_start + first_sp + 1;
        parse_target(&mut self.fields, self.scheme, target_bytes, target_start)
    }

    fn parse_header_line(&mut self, buf: &[u8], line_end: usize) -> Result<(), ProtocolError> {
        let line_start = self.line_start;
        let line = &buf[line_start..line_end];

        let Some(colon) = memchr(b':', line) else {
            return Err(ProtocolError::bad_request());
        };
        let name_bytes = &line[..colon];
        if !is_token(name_bytes) {
            return Err(ProtocolError::bad_request());
        }

        let raw_value = &line[colon + 1..];
        let mut value_start = 0usize;
        let mut value_end = raw_value.len();
        while value_start < value_end && is_ows(raw_value[value_start]) {
            value_start += 1;
        }
        while value_end > value_start && is_ows(raw_value[value_end - 1]) {
            value_end -= 1;
        }
        let value = &raw_value[value_start..value_end];
        if !valid_field_value(value) {
            return Err(ProtocolError::bad_request());
        }

        let name = Span::new(line_start, line_start + colon);
        let value = Span::new(
            line_start + colon + 1 + value_start,
            line_start + colon + 1 + value_end,
        );
        self.fields.spans.push(HeaderSpan { name, value });
        Ok(())
    }
}

fn parse_version(version: &[u8]) -> Result<Version, ProtocolError> {
    if version.len() == 8
        && version.starts_with(b"HTTP/")
        && version[5].is_ascii_digit()
        && version[6] == b'.'
        && version[7].is_ascii_digit()
    {
        return match version {
            b"HTTP/1.1" => Ok(Version::Http11),
            b"HTTP/1.0" => Ok(Version::Http10),
            _ => Err(ProtocolError::new(ProtocolErrorKind::VersionNotSupported)),
        };
    }

    Err(ProtocolError::bad_request())
}

fn valid_scheme(scheme: &[u8]) -> bool {
    let Some((first, rest)) = scheme.split_first() else {
        return false;
    };

    first.is_ascii_alphabetic()
        && rest
            .iter()
            .all(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

fn parse_target(
    fields: &mut HeadFields,
    scheme: Scheme,
    target: &[u8],
    target_start: usize,
) -> Result<(), ProtocolError> {
    if !target.iter().all(|&byte| valid_target_byte(byte)) {
        return Err(ProtocolError::bad_request());
    }

    let target_end = target_start + target.len();
    let raw_target = Span::new(target_start, target_end);

    if target[0] == b'/' {
        let query_start = memchr(b'?', target);
        let path_end = query_start.unwrap_or(target.len());
        let query = query_start.map(|index| Span::new(target_start + index + 1, target_end));

        fields.target_kind = TargetKind::Origin;
        fields.raw_target = raw_target;
        fields.path = Span::new(target_start, target_start + path_end);
        fields.query = query;
        fields.authority = None;
        return Ok(());
    }

    if target == b"*" {
        if fields.method.as_ref() != Some(&Method::OPTIONS) {
            return Err(ProtocolError::bad_request());
        }
        fields.target_kind = TargetKind::Asterisk;
        fields.raw_target = raw_target;
        fields.path = raw_target;
        fields.query = None;
        fields.authority = None;
        return Ok(());
    }

    let Some(colon) = memchr(b':', target) else {
        return Err(ProtocolError::bad_request());
    };
    let scheme_bytes = &target[..colon];
    if !valid_scheme(scheme_bytes) || target.get(colon + 1..colon + 3) != Some(b"//".as_slice()) {
        return Err(ProtocolError::bad_request());
    }
    if !scheme_bytes.eq_ignore_ascii_case(scheme.as_str().as_bytes()) {
        return Err(ProtocolError::bad_request());
    }

    let authority_start = colon + 3;
    let authority_end = memchr2(b'/', b'?', &target[authority_start..])
        .map(|relative| authority_start + relative)
        .unwrap_or(target.len());
    let authority = &target[authority_start..authority_end];
    if !valid_authority(authority) {
        return Err(ProtocolError::bad_request());
    }

    let (path_start, path_end, query) = if authority_end == target.len() {
        (authority_end, authority_end, None)
    } else if target[authority_end] == b'?' {
        (
            authority_end,
            authority_end,
            Some(Span::new(target_start + authority_end + 1, target_end)),
        )
    } else {
        let query_relative = memchr(b'?', &target[authority_end..]);
        let path_end = query_relative
            .map(|relative| authority_end + relative)
            .unwrap_or(target.len());
        let query = query_relative
            .map(|relative| Span::new(target_start + authority_end + relative + 1, target_end));
        (authority_end, path_end, query)
    };

    fields.target_kind = TargetKind::Absolute;
    fields.raw_target = raw_target;
    fields.path = Span::new(target_start + path_start, target_start + path_end);
    fields.query = query;
    fields.authority = Some(Span::new(
        target_start + authority_start,
        target_start + authority_end,
    ));
    Ok(())
}

fn finalize_head(
    fields: &mut HeadFields,
    buf: &[u8],
    limits: &Limits,
) -> Result<(), ProtocolError> {
    fields.expect_continue = false;
    fields.request_close = false;

    let mut host_span: Option<Span> = None;
    let mut host_count = 0usize;
    let mut content_length_span: Option<Span> = None;
    let mut content_length_count = 0usize;
    let mut has_transfer_encoding = false;

    for span in &fields.spans {
        let name = span.name.get(buf);
        if name.eq_ignore_ascii_case(b"host") {
            host_count += 1;
            if host_span.is_none() {
                host_span = Some(span.value);
            }
        } else if name.eq_ignore_ascii_case(b"content-length") {
            content_length_count += 1;
            if content_length_span.is_none() {
                content_length_span = Some(span.value);
            }
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            has_transfer_encoding = true;
        }
    }

    validate_host(fields, buf, host_count, host_span)?;

    if has_transfer_encoding && content_length_count > 0 {
        return Err(ProtocolError::bad_request());
    }
    if fields.version == Version::Http10 && has_transfer_encoding {
        return Err(ProtocolError::bad_request());
    }
    if content_length_count > 1 {
        return Err(ProtocolError::bad_request());
    }

    let framing = if has_transfer_encoding {
        parse_transfer_encoding(fields, buf)?
    } else if let Some(span) = content_length_span {
        let length = parse_content_length(span.get(buf))?;
        if length > limits.max_body_bytes {
            return Err(ProtocolError::new(ProtocolErrorKind::ContentTooLarge));
        }
        BodyFraming::ContentLength(length)
    } else {
        BodyFraming::None
    };
    fields.framing = framing;

    if fields.version == Version::Http11 {
        let mut continue_seen = false;
        for span in &fields.spans {
            if !span.name.get(buf).eq_ignore_ascii_case(b"expect") {
                continue;
            }
            for item in span.value.get(buf).split(|&byte| byte == b',') {
                let item = trim_ows(item);
                if item.is_empty() {
                    continue;
                }
                if !item.eq_ignore_ascii_case(b"100-continue") {
                    return Err(ProtocolError::new(ProtocolErrorKind::ExpectationFailed));
                }
                continue_seen = true;
            }
        }
        fields.expect_continue = continue_seen && fields.framing.has_body();
    }

    for span in &fields.spans {
        if !span.name.get(buf).eq_ignore_ascii_case(b"connection") {
            continue;
        }
        for item in span.value.get(buf).split(|&byte| byte == b',') {
            let item = trim_ows(item);
            if item.is_empty() {
                continue;
            }
            if !is_token(item) {
                return Err(ProtocolError::bad_request());
            }
            if item.eq_ignore_ascii_case(b"close") {
                fields.request_close = true;
            }
        }
    }

    Ok(())
}

fn validate_host(
    fields: &mut HeadFields,
    buf: &[u8],
    host_count: usize,
    host_span: Option<Span>,
) -> Result<(), ProtocolError> {
    if fields.version == Version::Http11 {
        let Some(host_span) = host_span else {
            return Err(ProtocolError::bad_request());
        };
        if host_count != 1 || !valid_authority(host_span.get(buf)) {
            return Err(ProtocolError::bad_request());
        }
    } else {
        if host_count > 1 {
            return Err(ProtocolError::bad_request());
        }
        if let Some(host_span) = host_span
            && !valid_authority(host_span.get(buf))
        {
            return Err(ProtocolError::bad_request());
        }
    }

    if fields.target_kind != TargetKind::Absolute {
        fields.authority = host_span;
    }
    Ok(())
}

fn parse_content_length(value: &[u8]) -> Result<u64, ProtocolError> {
    if value.is_empty() {
        return Err(ProtocolError::bad_request());
    }

    let mut length = 0u64;
    for &byte in value {
        if !byte.is_ascii_digit() {
            return Err(ProtocolError::bad_request());
        }
        length = length
            .checked_mul(10)
            .and_then(|current| current.checked_add(u64::from(byte - b'0')))
            .ok_or_else(ProtocolError::bad_request)?;
    }
    Ok(length)
}

#[derive(Debug, Clone, Copy)]
struct TransferCoding<'a> {
    name: &'a [u8],
    has_parameters: bool,
}

fn parse_transfer_encoding(fields: &HeadFields, buf: &[u8]) -> Result<BodyFraming, ProtocolError> {
    let mut codings: SmallVec<[TransferCoding<'_>; 4]> = SmallVec::new();

    for span in &fields.spans {
        if !span
            .name
            .get(buf)
            .eq_ignore_ascii_case(b"transfer-encoding")
        {
            continue;
        }
        parse_transfer_coding_list(span.value.get(buf), &mut codings)?;
    }

    if codings.is_empty() {
        return Err(ProtocolError::bad_request());
    }

    let mut chunked_count = 0usize;
    let mut chunked_has_parameters = false;
    let mut saw_other = false;

    for coding in &codings {
        if coding.name.eq_ignore_ascii_case(b"chunked") {
            chunked_count += 1;
            chunked_has_parameters |= coding.has_parameters;
        } else {
            saw_other = true;
        }
    }

    let last_is_chunked = codings
        .last()
        .is_some_and(|coding| coding.name.eq_ignore_ascii_case(b"chunked"));

    if chunked_count > 1 || chunked_has_parameters {
        return Err(ProtocolError::bad_request());
    }
    if !last_is_chunked {
        return Err(ProtocolError::bad_request());
    }
    if saw_other {
        return Err(ProtocolError::new(ProtocolErrorKind::NotImplemented));
    }

    Ok(BodyFraming::Chunked)
}

fn parse_transfer_coding_list<'a>(
    value: &'a [u8],
    codings: &mut SmallVec<[TransferCoding<'a>; 4]>,
) -> Result<(), ProtocolError> {
    let mut pos = 0usize;

    loop {
        skip_ows_and_commas(value, &mut pos);
        if pos >= value.len() {
            return Ok(());
        }

        let name_start = pos;
        while pos < value.len() && is_token_byte(value[pos]) {
            pos += 1;
        }
        if pos == name_start {
            return Err(ProtocolError::bad_request());
        }
        let name = &value[name_start..pos];
        let mut has_parameters = false;

        loop {
            skip_ows(value, &mut pos);
            if value.get(pos) != Some(&b';') {
                break;
            }

            has_parameters = true;
            pos += 1;
            skip_ows(value, &mut pos);
            parse_parameter_name(value, &mut pos)?;
            skip_ows(value, &mut pos);
            if value.get(pos) != Some(&b'=') {
                return Err(ProtocolError::bad_request());
            }
            pos += 1;
            skip_ows(value, &mut pos);
            parse_parameter_value(value, &mut pos)?;
        }

        skip_ows(value, &mut pos);
        codings.push(TransferCoding {
            name,
            has_parameters,
        });

        match value.get(pos) {
            None => return Ok(()),
            Some(b',') => pos += 1,
            Some(_) => return Err(ProtocolError::bad_request()),
        }
    }
}

fn skip_ows(bytes: &[u8], pos: &mut usize) {
    while bytes.get(*pos).is_some_and(|&byte| is_ows(byte)) {
        *pos += 1;
    }
}

fn skip_ows_and_commas(bytes: &[u8], pos: &mut usize) {
    while bytes
        .get(*pos)
        .is_some_and(|&byte| is_ows(byte) || byte == b',')
    {
        *pos += 1;
    }
}

fn parse_parameter_name(bytes: &[u8], pos: &mut usize) -> Result<(), ProtocolError> {
    let start = *pos;
    while bytes.get(*pos).is_some_and(|&byte| is_token_byte(byte)) {
        *pos += 1;
    }
    if *pos == start {
        return Err(ProtocolError::bad_request());
    }
    Ok(())
}

fn parse_parameter_value(bytes: &[u8], pos: &mut usize) -> Result<(), ProtocolError> {
    match bytes.get(*pos) {
        Some(&b'"') => {
            *pos += 1;
            loop {
                match bytes.get(*pos) {
                    None => return Err(ProtocolError::bad_request()),
                    Some(&b'\\') => {
                        *pos += 1;
                        if bytes.get(*pos).is_none() {
                            return Err(ProtocolError::bad_request());
                        }
                        *pos += 1;
                    }
                    Some(&b'"') => {
                        *pos += 1;
                        return Ok(());
                    }
                    Some(_) => *pos += 1,
                }
            }
        }
        Some(_) => parse_parameter_name(bytes, pos),
        None => Err(ProtocolError::bad_request()),
    }
}

#[cfg(test)]
mod tests;
