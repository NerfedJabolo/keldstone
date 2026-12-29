//! Owned, buffered requests for in-process invocation.
//!
//! This module is available with the `in-process` feature. It builds the same
//! borrowed semantic [`Request`] type used by the wire engine, without opening
//! a socket or running the HTTP parser. The framework-level `InProcessClient`
//! and `App::invoke` use these requests to run the full application pipeline.
//!
//! This is not an HTTP transport: request framing, listener scheme inference,
//! connection headers, and response framing are not synthesized. Callers set
//! the method, target, headers, and body they want the application to observe.

use std::fmt;
use std::net::SocketAddr;

use http::{HeaderName, HeaderValue, Method};

use crate::headers::{HeaderSpan, Span};
use crate::{Request, RequestHead, Scheme, TargetKind, Version};

/// A buffered in-process request builder error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InProcessRequestError(String);

impl InProcessRequestError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The diagnostic message.
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InProcessRequestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for InProcessRequestError {}

/// An owned synthetic request that can lend a semantic [`Request`].
///
/// Headers and the body are fully buffered. The builder intentionally accepts
/// only origin-form targets (`/path?query`) and the asterisk target `*`, the
/// same forms the synthetic request seam has always supported.
#[derive(Debug)]
pub struct InProcessRequest {
    method: Method,
    version: Version,
    scheme: Scheme,
    target: String,
    target_kind: TargetKind,
    header_buffer: Vec<u8>,
    header_spans: Vec<HeaderSpan>,
    host: Option<String>,
    body: Vec<u8>,
    peer_addr: Option<SocketAddr>,
}

impl InProcessRequest {
    /// Start a request with a method and an origin-form target (`/path?query`).
    ///
    /// The asterisk target `*` is accepted for `OPTIONS *`. Absolute-form
    /// targets are intentionally not synthesized.
    pub fn new(method: Method, target: impl Into<String>) -> Result<Self, InProcessRequestError> {
        let target = target.into();
        let target_kind = if target == "*" {
            TargetKind::Asterisk
        } else if target.starts_with('/') {
            TargetKind::Origin
        } else {
            return Err(InProcessRequestError::new(
                "in-process request target must be origin-form (`/path?query`) or `*`",
            ));
        };
        Ok(Self {
            method,
            version: Version::Http11,
            scheme: Scheme::Http,
            target,
            target_kind,
            header_buffer: Vec::new(),
            header_spans: Vec::new(),
            host: None,
            body: Vec::new(),
            peer_addr: None,
        })
    }

    /// Add one header field.
    ///
    /// Header names and values are validated before they enter the buffered
    /// request. Values are trimmed of leading and trailing optional whitespace,
    /// matching the wire parser's field-value handling.
    pub fn header(mut self, name: &str, value: &str) -> Result<Self, InProcessRequestError> {
        let parsed_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|error| InProcessRequestError::new(format!("invalid header name: {error}")))?;
        let trimmed = value.trim_matches([' ', '\t']);
        HeaderValue::from_str(trimmed).map_err(|error| {
            InProcessRequestError::new(format!("invalid header value: {error}"))
        })?;

        let name_start = self.header_buffer.len();
        self.header_buffer.extend_from_slice(name.as_bytes());
        let name_end = self.header_buffer.len();
        let value_start = self.header_buffer.len();
        self.header_buffer.extend_from_slice(trimmed.as_bytes());
        let value_end = self.header_buffer.len();
        self.header_spans.push(HeaderSpan {
            name: Span::new(name_start, name_end),
            value: Span::new(value_start, value_end),
        });
        if parsed_name.as_str() == "host" && self.host.is_none() {
            self.host = Some(trimmed.to_owned());
        }
        Ok(self)
    }

    /// Set the buffered request body.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    /// Override the request version.
    pub fn version(mut self, version: Version) -> Self {
        self.version = version;
        self
    }

    /// Override the listener scheme context.
    pub fn scheme(mut self, scheme: Scheme) -> Self {
        self.scheme = scheme;
        self
    }

    /// Override the peer address.
    pub fn peer_addr(mut self, peer_addr: SocketAddr) -> Self {
        self.peer_addr = Some(peer_addr);
        self
    }

    /// Lend the borrowed semantic request.
    pub fn request(&self) -> Request<'_> {
        let target = self.target.as_bytes();
        let (path, query) = match self.target_kind {
            TargetKind::Asterisk => (target, None),
            _ => match self.target.as_bytes().iter().position(|byte| *byte == b'?') {
                Some(index) => (&target[..index], Some(&target[index + 1..])),
                None => (target, None),
            },
        };
        let authority = self.host.as_deref().map(str::as_bytes);
        let head = RequestHead::new(
            &self.method,
            self.version,
            self.scheme,
            self.target_kind,
            &self.header_buffer,
            &self.header_spans,
            target,
            path,
            query,
            authority,
        );
        Request::new(head, &self.body, self.peer_addr)
    }
}

#[cfg(test)]
mod tests {
    use super::InProcessRequest;
    use crate::Version;
    use http::Method;

    #[test]
    fn builds_borrowed_request_parts() {
        let request = InProcessRequest::new(Method::POST, "/items/42?page=2")
            .unwrap()
            .header("X-Test", " yes ")
            .unwrap()
            .header("Host", "example.test")
            .unwrap()
            .body(b"body".to_vec());
        let request = request.request();

        assert_eq!(request.method(), &Method::POST);
        assert_eq!(request.version(), Version::Http11);
        assert_eq!(request.path(), b"/items/42");
        assert_eq!(request.query(), Some(&b"page=2"[..]));
        assert_eq!(request.body(), b"body");
        assert_eq!(request.headers().get("x-test"), Some(&b"yes"[..]));
        assert_eq!(request.authority(), Some(&b"example.test"[..]));
    }

    #[test]
    fn rejects_non_origin_targets() {
        assert!(InProcessRequest::new(Method::GET, "users/1").is_err());
    }
}
