//! Configurable bounds for API Gateway event conversion.

/// Limits applied while turning an API Gateway event into a Keldstone request and
/// while buffering the application response.
///
/// Limits are enforced before the corresponding data is handed to the
/// application (request body and headers) or before the response body is
/// returned to the Lambda runtime. Defaults align with the synchronous AWS
/// Lambda invocation payload limit (6 MiB) and use conservative header bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LambdaLimits {
    max_request_body_bytes: usize,
    max_response_body_bytes: usize,
    max_header_bytes: usize,
    max_header_count: usize,
}

impl LambdaLimits {
    /// The default maximum decoded request body size (6 MiB).
    pub const DEFAULT_MAX_REQUEST_BODY_BYTES: usize = 6 * 1024 * 1024;
    /// The default maximum buffered response body size (6 MiB).
    pub const DEFAULT_MAX_RESPONSE_BODY_BYTES: usize = 6 * 1024 * 1024;
    /// The default maximum total request header name and value bytes (64 KiB).
    pub const DEFAULT_MAX_HEADER_BYTES: usize = 64 * 1024;
    /// The default maximum number of request header fields (256).
    pub const DEFAULT_MAX_HEADER_COUNT: usize = 256;

    /// Create limits with the documented defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the maximum decoded request body size.
    ///
    /// The limit applies after base64 decoding, so a smaller encoded event can
    /// still be rejected. A limit of zero permits only empty request bodies.
    #[must_use]
    pub fn with_max_request_body_bytes(mut self, limit: usize) -> Self {
        self.max_request_body_bytes = limit;
        self
    }

    /// Set the maximum buffered response body size.
    ///
    /// A limit of zero permits only empty response bodies.
    #[must_use]
    pub fn with_max_response_body_bytes(mut self, limit: usize) -> Self {
        self.max_response_body_bytes = limit;
        self
    }

    /// Set the maximum total request header name and value bytes.
    ///
    /// The count covers every field handed to the application, including the
    /// `cookie` field synthesized from HTTP API v2's `cookies` array. Header
    /// names and values are counted without separators.
    #[must_use]
    pub fn with_max_header_bytes(mut self, limit: usize) -> Self {
        self.max_header_bytes = limit;
        self
    }

    /// Set the maximum number of request header fields.
    ///
    /// The `cookie` field synthesized from HTTP API v2's `cookies` array counts
    /// as one field.
    #[must_use]
    pub fn with_max_header_count(mut self, limit: usize) -> Self {
        self.max_header_count = limit;
        self
    }

    /// The maximum decoded request body size.
    pub fn max_request_body_bytes(&self) -> usize {
        self.max_request_body_bytes
    }

    /// The maximum buffered response body size.
    pub fn max_response_body_bytes(&self) -> usize {
        self.max_response_body_bytes
    }

    /// The maximum total request header name and value bytes.
    pub fn max_header_bytes(&self) -> usize {
        self.max_header_bytes
    }

    /// The maximum number of request header fields.
    pub fn max_header_count(&self) -> usize {
        self.max_header_count
    }
}

impl Default for LambdaLimits {
    fn default() -> Self {
        Self {
            max_request_body_bytes: Self::DEFAULT_MAX_REQUEST_BODY_BYTES,
            max_response_body_bytes: Self::DEFAULT_MAX_RESPONSE_BODY_BYTES,
            max_header_bytes: Self::DEFAULT_MAX_HEADER_BYTES,
            max_header_count: Self::DEFAULT_MAX_HEADER_COUNT,
        }
    }
}
