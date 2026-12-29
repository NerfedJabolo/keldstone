//! Server limits, timeouts, and configuration.

use std::time::Duration;

/// Resource limits applied by the HTTP/1.1 engine.
///
/// Every limit is a rejection boundary, never a truncation point. Changing a
/// limit changes the status code the engine can send (for example, 414, 431,
/// or 413), so limits are kept explicit and are part of the conformance tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Maximum request-line length in octets, excluding CRLF.
    ///
    /// RFC 9112 recommends supporting at least 8000 octets. The default is
    /// 8192 so an 8000-octet line still fits.
    pub max_request_line: usize,
    /// Maximum total bytes in the header section, including field lines and
    /// the terminating empty line's CRLF.
    pub max_header_bytes: usize,
    /// Maximum number of header fields.
    pub max_header_count: usize,
    /// Maximum number of empty CRLF lines ignored before a request line.
    pub max_leading_empty_lines: usize,
    /// Maximum decoded request-body size for Content-Length framing.
    pub max_body_bytes: u64,
    /// Maximum raw message-body bytes consumed while decoding a chunked body.
    ///
    /// This bounds chunk-size lines, extensions, chunk data, CRLFs, and
    /// trailers together. It is a second bound on top of the decoded-body
    /// limit, so many tiny chunks cannot force unbounded buffering.
    pub max_body_wire_bytes: u64,
    /// Maximum length in octets of one chunk-size line, including extensions
    /// and excluding CRLF.
    pub max_chunk_line_bytes: usize,
    /// Maximum total trailer-section bytes in a chunked request.
    pub max_trailer_bytes: usize,
    /// Maximum simultaneously open connections. Further accepts wait for a
    /// permit (kernel backlog pressure) rather than allocating an unbounded
    /// number of tasks.
    pub max_connections: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_request_line: 8 * 1024,
            max_header_bytes: 32 * 1024,
            max_header_count: 100,
            max_leading_empty_lines: 8,
            max_body_bytes: 1024 * 1024,
            max_body_wire_bytes: 2 * 1024 * 1024 + 64 * 1024,
            max_chunk_line_bytes: 4 * 1024,
            max_trailer_bytes: 8 * 1024,
            max_connections: 10_000,
        }
    }
}

/// Time budgets for connection phases.
///
/// A zero duration is treated as an immediately expired deadline. Use a large
/// value to effectively disable a timeout rather than zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timeouts {
    /// Total time to read and accept a request head after the first byte of a
    /// request is available.
    pub header_read: Duration,
    /// Total time to read and decode a request body after the head is accepted.
    pub body_read: Duration,
    /// Time an otherwise idle persistent connection may wait for the first
    /// byte of its next request.
    pub keep_alive_idle: Duration,
    /// Maximum time for one response write (head or one body chunk).
    pub write: Duration,
    /// After a final close-signalling response, how long to drain the peer's
    /// remaining input before fully closing the socket.
    ///
    /// This is the staged-close step that avoids a TCP reset discarding the
    /// final response when the client pipelined more bytes than the engine
    /// consumed.
    pub close_drain: Duration,
    /// Maximum time a graceful shutdown waits for in-flight responses.
    pub shutdown_grace: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            header_read: Duration::from_secs(10),
            body_read: Duration::from_secs(30),
            keep_alive_idle: Duration::from_secs(30),
            write: Duration::from_secs(10),
            close_drain: Duration::from_millis(250),
            shutdown_grace: Duration::from_secs(10),
        }
    }
}

/// Engine configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerConfig {
    /// Protocol and resource limits.
    pub limits: Limits,
    /// Phase timeouts.
    pub timeouts: Timeouts,
    /// Deliver request bodies as streams instead of buffering them first.
    ///
    /// The framework buffers non-streaming routes automatically. Enabling
    /// this is required for explicit streaming-body routes and uploads.
    pub stream_request_bodies: bool,
}

impl ServerConfig {
    /// Enable explicit streaming request bodies for this server.
    pub fn with_streaming_request_bodies(mut self) -> Self {
        self.stream_request_bodies = true;
        self
    }
}
