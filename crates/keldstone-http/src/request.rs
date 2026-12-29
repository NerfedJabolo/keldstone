//! Semantic request types handed to the raw dispatch seam.
//!
//! Requests borrow their bytes from the connection's reusable read buffer and,
//! for chunked bodies, from the connection's decoded-body scratch buffer. A
//! [`Service`](crate::Service) implementation must therefore finish using a
//! request before its returned future completes. Data that must outlive the
//! request (spawned work, streamed handlers) has to be copied into owned
//! storage by the service.

use std::net::SocketAddr;
use std::ops::Deref;

use http::{HeaderMap, Method};

use crate::headers::{HeaderSpan, RequestHeaders};
use crate::request_body::RequestBody;

/// HTTP protocol version negotiated for a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    /// HTTP/1.0
    Http10,
    /// HTTP/1.1
    Http11,
    /// HTTP/2.
    ///
    /// Present only when the `http2` feature is enabled. This opt-in variant
    /// is a documented compatibility exception while the default feature set
    /// remains HTTP/1.1-only.
    #[cfg(feature = "http2")]
    Http2,
    /// HTTP/3 over QUIC.
    ///
    /// Present only when the `http3` feature is enabled.
    #[cfg(feature = "http3")]
    Http3,
}

impl Version {
    /// The wire spelling of this version.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http10 => "HTTP/1.0",
            Self::Http11 => "HTTP/1.1",
            #[cfg(feature = "http2")]
            Self::Http2 => "HTTP/2",
            #[cfg(feature = "http3")]
            Self::Http3 => "HTTP/3",
        }
    }
}

/// URI scheme context of the listener that accepted a request.
///
/// The initial engine is cleartext-only and therefore constructs `Http`.
/// `Https` exists so a future TLS listener does not need to change request
/// semantics or the absolute-form scheme check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// The cleartext `http` scheme.
    Http,
    /// The `https` scheme, reserved for a TLS listener.
    Https,
}

impl Scheme {
    /// The scheme name used in absolute request targets.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

/// The syntactic form of the request target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    /// `/path?query`: the common origin-server form.
    Origin,
    /// `http://authority/path?query`: accepted from clients that speak the
    /// absolute form.
    Absolute,
    /// `*`: valid only for a server-wide OPTIONS request.
    Asterisk,
}

/// A borrowed request head.
///
/// The bytes are owned by the connection's read buffer. Header values are
/// exposed as bytes because HTTP permits opaque `obs-text`; callers decide
/// whether a particular field must be ASCII or UTF-8.
#[derive(Debug, Clone, Copy)]
pub struct RequestHead<'a> {
    method: &'a Method,
    version: Version,
    scheme: Scheme,
    target_kind: TargetKind,
    buffer: &'a [u8],
    spans: &'a [HeaderSpan],
    raw_target: &'a [u8],
    path: &'a [u8],
    query: Option<&'a [u8]>,
    authority: Option<&'a [u8]>,
}

impl<'a> RequestHead<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        method: &'a Method,
        version: Version,
        scheme: Scheme,
        target_kind: TargetKind,
        buffer: &'a [u8],
        spans: &'a [HeaderSpan],
        raw_target: &'a [u8],
        path: &'a [u8],
        query: Option<&'a [u8]>,
        authority: Option<&'a [u8]>,
    ) -> Self {
        Self {
            method,
            version,
            scheme,
            target_kind,
            buffer,
            spans,
            raw_target,
            path,
            query,
            authority,
        }
    }

    /// The case-sensitive request method.
    pub fn method(&self) -> &Method {
        self.method
    }

    /// The request's HTTP version.
    pub fn version(&self) -> Version {
        self.version
    }

    /// The scheme context of the accepting listener.
    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// The syntactic form of the request target.
    pub fn target_kind(&self) -> TargetKind {
        self.target_kind
    }

    /// The request target exactly as received, before path/query splitting.
    pub fn raw_target(&self) -> &'a [u8] {
        self.raw_target
    }

    /// The path portion of the target.
    ///
    /// For an origin-form request this begins with `/`. For an absolute-form
    /// target it can be empty. For `OPTIONS *` it is `*`. Percent escapes are
    /// not decoded at this layer.
    pub fn path(&self) -> &'a [u8] {
        self.path
    }

    /// The query component after the first `?`, if one was present.
    pub fn query(&self) -> Option<&'a [u8]> {
        self.query
    }

    /// The request authority used for routing.
    ///
    /// For origin-form and asterisk-form targets this is the Host field value.
    /// For absolute-form targets it is the target's authority, as RFC 9112
    /// requires; Host is still validated separately for HTTP/1.1. The bytes
    /// are not normalized.
    pub fn authority(&self) -> Option<&'a [u8]> {
        self.authority
    }

    /// The ordered, borrowed header view.
    pub fn headers(&self) -> RequestHeaders<'a> {
        RequestHeaders::new(self.buffer, self.spans)
    }
}

/// A complete request, including its already-decoded buffered body.
#[derive(Debug, Clone, Copy)]
pub struct Request<'a> {
    head: RequestHead<'a>,
    body: &'a [u8],
    body_stream: Option<&'a RequestBody>,
    peer_addr: Option<SocketAddr>,
    early_data: bool,
    trailers: Option<&'a HeaderMap>,
    protocol: Option<&'a str>,
}

impl<'a> Request<'a> {
    pub(crate) fn new(
        head: RequestHead<'a>,
        body: &'a [u8],
        peer_addr: Option<SocketAddr>,
    ) -> Self {
        Self {
            head,
            body,
            body_stream: None,
            peer_addr,
            early_data: false,
            trailers: None,
            protocol: None,
        }
    }

    /// Construct a request whose body is streamed through `body_stream`.
    pub(crate) fn new_streaming(
        head: RequestHead<'a>,
        body_stream: &'a RequestBody,
        peer_addr: Option<SocketAddr>,
    ) -> Self {
        Self {
            head,
            body: &[],
            body_stream: Some(body_stream),
            peer_addr,
            early_data: false,
            trailers: None,
            protocol: None,
        }
    }

    /// The request head.
    pub fn head(&self) -> &RequestHead<'a> {
        &self.head
    }

    /// The fully decoded body. Empty when the request carries no body.
    pub fn body(&self) -> &'a [u8] {
        self.body
    }

    /// The streamed request body, when the server is in streaming mode and the
    /// request carries a body.
    pub fn body_stream(&self) -> Option<&'a RequestBody> {
        self.body_stream
    }

    /// Return a request with a different buffered body and no body stream.
    pub fn with_body<'b>(&self, body: &'b [u8]) -> Request<'b>
    where
        'a: 'b,
    {
        Request {
            head: self.head,
            body,
            body_stream: None,
            peer_addr: self.peer_addr,
            early_data: self.early_data,
            trailers: self.trailers,
            protocol: self.protocol,
        }
    }

    /// Return a request with a replaced buffered body and owned header view.
    pub fn with_body_and_headers<'b>(
        &self,
        body: &'b [u8],
        headers: &'b crate::headers::RequestHeaderBuffer,
    ) -> Request<'b>
    where
        'a: 'b,
    {
        Request {
            head: RequestHead::new(
                self.head.method,
                self.head.version,
                self.head.scheme,
                self.head.target_kind,
                headers.buffer(),
                headers.spans(),
                self.head.raw_target,
                self.head.path,
                self.head.query,
                self.head.authority,
            ),
            body,
            body_stream: None,
            peer_addr: self.peer_addr,
            early_data: self.early_data,
            trailers: self.trailers,
            protocol: self.protocol,
        }
    }

    /// Return a request with a replaced streamed body and owned header view.
    pub fn with_body_stream_and_headers<'b>(
        &self,
        body_stream: &'b RequestBody,
        headers: &'b crate::headers::RequestHeaderBuffer,
    ) -> Request<'b>
    where
        'a: 'b,
    {
        Request {
            head: RequestHead::new(
                self.head.method,
                self.head.version,
                self.head.scheme,
                self.head.target_kind,
                headers.buffer(),
                headers.spans(),
                self.head.raw_target,
                self.head.path,
                self.head.query,
                self.head.authority,
            ),
            body: &[],
            body_stream: Some(body_stream),
            peer_addr: self.peer_addr,
            early_data: self.early_data,
            trailers: self.trailers,
            protocol: self.protocol,
        }
    }

    /// The peer address of the connection, when it has one.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.peer_addr
    }

    /// Whether this request arrived in QUIC 0-RTT early data.
    pub fn is_early_data(&self) -> bool {
        self.early_data
    }

    /// The extended-connect protocol name, when the request used one.
    ///
    /// HTTP/2 requests can carry `:protocol` on an extended CONNECT request;
    /// HTTP/1.1 and HTTP/3 requests currently return `None`.
    pub fn protocol(&self) -> Option<&'a str> {
        self.protocol
    }

    #[cfg(feature = "http2")]
    pub(crate) fn with_protocol(mut self, protocol: Option<&'a str>) -> Self {
        self.protocol = protocol;
        self
    }

    /// Trailer fields received after the buffered request body, when present.
    ///
    /// Streaming requests do not expose trailers through this accessor because
    /// the body has not finished when the request is handed to the handler.
    pub fn trailers(&self) -> Option<&'a HeaderMap> {
        self.trailers
    }

    pub(crate) fn with_trailers(mut self, trailers: &'a HeaderMap) -> Self {
        if !trailers.is_empty() {
            self.trailers = Some(trailers);
        }
        self
    }

    #[cfg(feature = "http3")]
    pub(crate) fn with_early_data(mut self, early_data: bool) -> Self {
        self.early_data = early_data;
        self
    }

    /// Consume the request and return its body.
    pub fn into_body(self) -> &'a [u8] {
        self.body
    }
}

impl<'a> Deref for Request<'a> {
    type Target = RequestHead<'a>;

    fn deref(&self) -> &Self::Target {
        &self.head
    }
}
