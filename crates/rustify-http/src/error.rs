//! Protocol-level failures and their wire status mapping.
//!
//! A [`ProtocolError`] always means the connection cannot safely continue
//! parsing. The connection layer sends the mapped status (when a response can
//! still be sent) and closes the connection.

use std::fmt;

use http::StatusCode;

/// Categories of HTTP/1.1 protocol failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolErrorKind {
    /// The message was syntactically invalid or ambiguously framed.
    BadRequest,
    /// The request line or request target exceeded its configured limit.
    UriTooLong,
    /// The header field section or field count exceeded its configured limit.
    HeaderFieldsTooLarge,
    /// A request body exceeded its configured limit.
    ContentTooLarge,
    /// The request used an HTTP version this engine does not support.
    VersionNotSupported,
    /// The request carried an expectation that is not supported.
    ExpectationFailed,
    /// The method or transfer coding is not implemented by this engine.
    NotImplemented,
    /// Reading a request did not complete within its time budget.
    RequestTimeout,
}

impl ProtocolErrorKind {
    /// The HTTP status sent for this failure.
    pub fn status(self) -> StatusCode {
        match self {
            Self::BadRequest => StatusCode::BAD_REQUEST,
            Self::UriTooLong => StatusCode::URI_TOO_LONG,
            Self::HeaderFieldsTooLarge => StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            Self::ContentTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::VersionNotSupported => StatusCode::HTTP_VERSION_NOT_SUPPORTED,
            Self::ExpectationFailed => StatusCode::EXPECTATION_FAILED,
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::RequestTimeout => StatusCode::REQUEST_TIMEOUT,
        }
    }
}

impl fmt::Display for ProtocolErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BadRequest => "bad request",
            Self::UriTooLong => "request target too long",
            Self::HeaderFieldsTooLarge => "header fields too large",
            Self::ContentTooLarge => "content too large",
            Self::VersionNotSupported => "HTTP version not supported",
            Self::ExpectationFailed => "expectation failed",
            Self::NotImplemented => "not implemented",
            Self::RequestTimeout => "request timeout",
        })
    }
}

/// A fatal HTTP/1.1 parsing or framing failure.
///
/// Errors are intentionally small and carry no request bytes, so they cannot
/// accidentally leak or reflect attacker-controlled data into logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProtocolError {
    kind: ProtocolErrorKind,
}

impl ProtocolError {
    /// Construct an error from a kind.
    pub const fn new(kind: ProtocolErrorKind) -> Self {
        Self { kind }
    }

    /// Construct a 400 Bad Request error.
    pub const fn bad_request() -> Self {
        Self::new(ProtocolErrorKind::BadRequest)
    }

    /// The failure category.
    pub const fn kind(self) -> ProtocolErrorKind {
        self.kind
    }

    /// The status that should be sent if a response can still be written.
    pub fn status(self) -> StatusCode {
        self.kind.status()
    }
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.kind.fmt(f)
    }
}

impl std::error::Error for ProtocolError {}

