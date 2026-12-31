//! Opt-in application-level built-ins: request ids, CORS, compression, and
//! request tracing.
//!
//! The built-ins run at the application boundary, before routing for
//! preflight requests and after the route pipeline for response shaping. When
//! disabled they do not add a boxed future, timer, or allocation to the typed
//! request path.

use std::io::Write;
use std::time::Duration;

use flate2::Compression as GzipLevel;
use flate2::write::{GzEncoder, ZlibEncoder};
use futures_util::StreamExt;
use futures_util::stream;
use http::header::{self, HeaderName, HeaderValue};
use http::{Method, StatusCode};
use keldstone_http::{Request, Response, ResponseBody};
#[cfg(any(feature = "compression-brotli", feature = "compression-zstd"))]
use tokio::io::AsyncReadExt;
#[cfg(any(feature = "compression-brotli", feature = "compression-zstd"))]
use tokio_util::io::{ReaderStream, StreamReader};
use uuid::Uuid;

const DEFAULT_REQUEST_ID_HEADER: &str = "x-request-id";
const MAX_TRUSTED_REQUEST_ID_LEN: usize = 128;

const ACCESS_CONTROL_ALLOW_ORIGIN: HeaderName =
    HeaderName::from_static("access-control-allow-origin");
const ACCESS_CONTROL_ALLOW_CREDENTIALS: HeaderName =
    HeaderName::from_static("access-control-allow-credentials");
const ACCESS_CONTROL_ALLOW_METHODS: HeaderName =
    HeaderName::from_static("access-control-allow-methods");
const ACCESS_CONTROL_ALLOW_HEADERS: HeaderName =
    HeaderName::from_static("access-control-allow-headers");
const ACCESS_CONTROL_EXPOSE_HEADERS: HeaderName =
    HeaderName::from_static("access-control-expose-headers");
const ACCESS_CONTROL_MAX_AGE: HeaderName = HeaderName::from_static("access-control-max-age");
const VARY_ORIGIN: HeaderValue = HeaderValue::from_static("Origin");
const VARY_COMPRESSION: HeaderValue = HeaderValue::from_static("Accept-Encoding");
const VARY_PREFLIGHT: HeaderValue = HeaderValue::from_static(
    "Origin, Access-Control-Request-Method, Access-Control-Request-Headers",
);
const WILDCARD_VALUE: HeaderValue = HeaderValue::from_static("*");
const VALUE_TRUE: HeaderValue = HeaderValue::from_static("true");

/// HTTP content-coding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentEncoding {
    /// gzip coding.
    Gzip,
    /// zlib-wrapped "deflate" coding.
    Deflate,
    /// Brotli coding.
    Brotli,
    /// Zstandard coding.
    Zstd,
}

impl ContentEncoding {
    /// The wire token for this content coding.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gzip => "gzip",
            Self::Deflate => "deflate",
            Self::Brotli => "br",
            Self::Zstd => "zstd",
        }
    }

    /// Whether this build includes the codec for this content coding.
    pub const fn is_available(self) -> bool {
        match self {
            Self::Gzip | Self::Deflate => true,
            Self::Brotli => cfg!(feature = "compression-brotli"),
            Self::Zstd => cfg!(feature = "compression-zstd"),
        }
    }
}

/// Records that the framework decoded a request body before dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedContentEncoding(pub ContentEncoding);

/// Request-id generation and response-header configuration.
///
/// By default a new UUID v4 is generated for every request and returned in
/// `x-request-id`. The generated id is also available to handlers through
/// [`RequestId`] in the request extensions.
#[derive(Debug, Clone)]
pub struct RequestIdConfig {
    header_name: HeaderName,
    accept_incoming: bool,
}

impl Default for RequestIdConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestIdConfig {
    /// Create a configuration that generates fresh UUID v4 request ids.
    pub fn new() -> Self {
        Self {
            header_name: HeaderName::from_static(DEFAULT_REQUEST_ID_HEADER),
            accept_incoming: false,
        }
    }

    /// Change the request and response header name.
    pub fn header_name(mut self, header_name: HeaderName) -> Self {
        self.header_name = header_name;
        self
    }

    /// Trust a valid incoming header value instead of generating a new id.
    ///
    /// Incoming values are accepted only when they are 1–128 visible ASCII
    /// bytes. Invalid values are replaced with a generated id. The default is
    /// `false`, because accepting client-controlled correlation ids can inject
    /// attacker-chosen values into logs.
    pub fn accept_incoming(mut self, accept: bool) -> Self {
        self.accept_incoming = accept;
        self
    }

    pub(crate) fn header(&self) -> &HeaderName {
        &self.header_name
    }

    pub(crate) fn resolve(&self, request: &Request<'_>) -> String {
        if self.accept_incoming
            && let Some(value) = request.headers().get(self.header_name.as_str())
            && value.len() <= MAX_TRUSTED_REQUEST_ID_LEN
            && is_visible_ascii(value)
            && let Ok(text) = std::str::from_utf8(value)
        {
            return text.to_owned();
        }
        Uuid::new_v4().to_string()
    }
}

/// The request id for the current request, when request-id middleware is
/// enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(String);

impl RequestId {
    pub(crate) fn new(value: String) -> Self {
        Self(value)
    }

    /// Borrow the request id.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for RequestId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Debug, Clone)]
enum AllowedOrigins {
    Any,
    List(Vec<String>),
}

#[derive(Debug, Clone)]
enum AllowedHeaders {
    Any,
    List(Vec<HeaderName>),
}

/// CORS policy for browser-facing applications.
///
/// The default policy allows the standard HTTP methods and any requested
/// header from the configured origins, without credentials. Use
/// [`CorsConfig::allowed_headers`] to restrict cross-origin request headers,
/// [`CorsConfig::exposed_headers`] to expose response headers, and
/// [`CorsConfig::allow_credentials`] only for trusted origins.
///
/// Credentials are granted only to exact allowlisted origins. A wildcard
/// policy ([`CorsConfig::permissive`] or [`CorsConfig::allow_any_origin`])
/// cannot be combined with credentials: while credentials are enabled no
/// origin is granted. `Origin: null` is always rejected in credentialed mode,
/// even if it appears in the allowlist, because an opaque origin cannot be
/// trusted with credentials. Configure an explicit origin list for
/// credentialed browser access.
///
/// Preflight requests are answered before routing with `204 No Content`.
/// Disallowed preflights also receive `204` but without CORS grant headers, so
/// the browser does not proceed. Actual requests with a disallowed `Origin`
/// are still handled normally but receive no CORS headers.
#[derive(Debug, Clone)]
pub struct CorsConfig {
    origins: AllowedOrigins,
    methods: Vec<Method>,
    headers: AllowedHeaders,
    exposed_headers: Vec<HeaderName>,
    credentials: bool,
    max_age: Option<Duration>,
}

impl CorsConfig {
    /// Allow the listed exact origins.
    pub fn new<I, O>(origins: I) -> Self
    where
        I: IntoIterator<Item = O>,
        O: Into<String>,
    {
        Self::with_origins(AllowedOrigins::List(
            origins.into_iter().map(Into::into).collect(),
        ))
    }

    /// Allow any origin, with the default methods and any requested header.
    ///
    /// This policy enables any website to read responses and trigger
    /// cross-origin requests allowed by the routes. Use an exact origin list
    /// for authenticated applications. If credentials are enabled with this
    /// policy, no origins are granted; see [`Self::allow_credentials`].
    pub fn permissive() -> Self {
        Self::with_origins(AllowedOrigins::Any)
    }

    fn with_origins(origins: AllowedOrigins) -> Self {
        Self {
            origins,
            methods: standard_methods(),
            headers: AllowedHeaders::Any,
            exposed_headers: Vec::new(),
            credentials: false,
            max_age: None,
        }
    }

    /// Allow any origin instead of the exact list.
    pub fn allow_any_origin(mut self) -> Self {
        self.origins = AllowedOrigins::Any;
        self
    }

    /// Set the methods allowed in preflight responses.
    pub fn allowed_methods<I>(mut self, methods: I) -> Self
    where
        I: IntoIterator<Item = Method>,
    {
        self.methods = methods.into_iter().collect();
        self
    }

    /// Restrict preflight `Access-Control-Request-Headers` to this set.
    ///
    /// A requested header not in the set causes the preflight to be denied.
    /// The default allows any requested header.
    pub fn allowed_headers<I>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = HeaderName>,
    {
        self.headers = AllowedHeaders::List(headers.into_iter().collect());
        self
    }

    /// Allow any requested header again after calling [`Self::allowed_headers`].
    pub fn allow_any_header(mut self) -> Self {
        self.headers = AllowedHeaders::Any;
        self
    }

    /// Expose these response headers to browser scripts.
    pub fn exposed_headers<I>(mut self, headers: I) -> Self
    where
        I: IntoIterator<Item = HeaderName>,
    {
        self.exposed_headers = headers.into_iter().collect();
        self
    }

    /// Allow browser credentials (cookies and HTTP authentication) for the
    /// configured origins.
    ///
    /// Credentials require an exact origin allowlist. With
    /// [`Self::permissive`] or [`Self::allow_any_origin`] no origin is granted
    /// while credentials are enabled; a wildcard policy is never combined with
    /// a reflected origin. `Origin: null` is always rejected in credentialed
    /// mode, even if listed, because an opaque origin cannot be trusted. Only
    /// enable this for origins you trust; CORS is not authentication or CSRF
    /// protection.
    pub fn allow_credentials(mut self, allow: bool) -> Self {
        self.credentials = allow;
        self
    }

    /// Advertise a preflight cache lifetime.
    pub fn max_age(mut self, age: Duration) -> Self {
        self.max_age = Some(age);
        self
    }

    fn origin_allowed(&self, origin: &[u8]) -> bool {
        if !is_visible_ascii(origin) {
            return false;
        }
        if self.credentials {
            if origin.eq_ignore_ascii_case(b"null") {
                return false;
            }
            if matches!(self.origins, AllowedOrigins::Any) {
                return false;
            }
        }
        match &self.origins {
            AllowedOrigins::Any => true,
            AllowedOrigins::List(origins) => {
                origins.iter().any(|allowed| origin == allowed.as_bytes())
            }
        }
    }

    fn reflect_origin(&self) -> bool {
        self.credentials || matches!(self.origins, AllowedOrigins::List(_))
    }

    fn allow_origin_value(&self, origin: &[u8]) -> HeaderValue {
        if matches!(self.origins, AllowedOrigins::Any) && !self.credentials {
            WILDCARD_VALUE
        } else {
            HeaderValue::from_bytes(origin).expect("validated origin is a valid header value")
        }
    }

    fn methods_value(&self) -> Option<HeaderValue> {
        let value = self
            .methods
            .iter()
            .map(Method::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        (!value.is_empty())
            .then(|| HeaderValue::from_str(&value).ok())
            .flatten()
    }

    fn exposed_headers_value(&self) -> Option<HeaderValue> {
        (!self.exposed_headers.is_empty())
            .then(|| HeaderValue::from_str(&join_header_names(&self.exposed_headers)).ok())
            .flatten()
    }

    /// Build the response for a CORS preflight, or return `None` when the
    /// request is not a preflight.
    pub(crate) fn preflight_response(&self, request: &Request<'_>) -> Option<Response> {
        if *request.method() != Method::OPTIONS {
            return None;
        }
        let origin = request.headers().get("origin")?;
        let requested_method = request.headers().get("access-control-request-method")?;
        let requested_headers = request.headers().get("access-control-request-headers");

        // This Vary field is present on both granted and denied preflights so
        // caches never reuse a decision across origins or requested methods.
        let mut response = Response::empty(StatusCode::NO_CONTENT);
        response.headers_mut().append(header::VARY, VARY_PREFLIGHT);

        if !self.origin_allowed(origin) {
            return Some(response);
        }
        let Ok(method) = Method::from_bytes(requested_method) else {
            return Some(response);
        };
        if !self.methods.contains(&method) {
            return Some(response);
        }

        let allowed_headers = match &self.headers {
            AllowedHeaders::Any => match requested_headers {
                None => None,
                Some(value) => {
                    if value.is_empty() {
                        None
                    } else {
                        if requested_header_names(value).is_err() {
                            return Some(response);
                        }
                        let Ok(value) = HeaderValue::from_bytes(value) else {
                            return Some(response);
                        };
                        Some(value)
                    }
                }
            },
            AllowedHeaders::List(allowed) => {
                if let Some(value) = requested_headers {
                    let Ok(requested) = requested_header_names(value) else {
                        return Some(response);
                    };
                    if !requested
                        .iter()
                        .all(|name| allowed.iter().any(|allow| allow == name))
                    {
                        return Some(response);
                    }
                }
                if allowed.is_empty() {
                    None
                } else {
                    HeaderValue::from_str(&join_header_names(allowed)).ok()
                }
            }
        };

        response
            .headers_mut()
            .insert(ACCESS_CONTROL_ALLOW_ORIGIN, self.allow_origin_value(origin));
        if self.credentials {
            response
                .headers_mut()
                .insert(ACCESS_CONTROL_ALLOW_CREDENTIALS, VALUE_TRUE);
        }
        if let Some(methods) = self.methods_value() {
            response
                .headers_mut()
                .insert(ACCESS_CONTROL_ALLOW_METHODS, methods);
        }
        if let Some(headers) = allowed_headers {
            response
                .headers_mut()
                .insert(ACCESS_CONTROL_ALLOW_HEADERS, headers);
        }
        if let Some(max_age) = self.max_age {
            let seconds = max_age.as_secs().min(u64::from(u32::MAX)).to_string();
            if let Ok(value) = HeaderValue::from_str(&seconds) {
                response.headers_mut().insert(ACCESS_CONTROL_MAX_AGE, value);
            }
        }

        Some(response)
    }

    /// Build the CORS headers for an actual (non-preflight) response.
    pub(crate) fn actual_plan(&self, request: &Request<'_>) -> Option<CorsPlan> {
        let origin = request.headers().get("origin")?;
        if !self.origin_allowed(origin) {
            return None;
        }
        Some(CorsPlan {
            allow_origin: self.allow_origin_value(origin),
            reflect_origin: self.reflect_origin(),
            credentials: self.credentials,
            expose_headers: self.exposed_headers_value(),
        })
    }
}

pub(crate) struct CorsPlan {
    allow_origin: HeaderValue,
    reflect_origin: bool,
    credentials: bool,
    expose_headers: Option<HeaderValue>,
}

impl CorsPlan {
    pub(crate) fn apply(self, response: &mut Response) {
        if self.reflect_origin {
            response.headers_mut().append(header::VARY, VARY_ORIGIN);
        }
        response
            .headers_mut()
            .insert(ACCESS_CONTROL_ALLOW_ORIGIN, self.allow_origin);
        if self.credentials {
            response
                .headers_mut()
                .insert(ACCESS_CONTROL_ALLOW_CREDENTIALS, VALUE_TRUE);
        }
        if let Some(expose) = self.expose_headers {
            response
                .headers_mut()
                .insert(ACCESS_CONTROL_EXPOSE_HEADERS, expose);
        }
    }
}

fn standard_methods() -> Vec<Method> {
    vec![
        Method::GET,
        Method::HEAD,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::OPTIONS,
    ]
}

fn join_header_names(names: &[HeaderName]) -> String {
    names
        .iter()
        .map(HeaderName::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

fn requested_header_names(value: &[u8]) -> Result<Vec<HeaderName>, ()> {
    let text = std::str::from_utf8(value).map_err(|_| ())?;
    let mut names = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(());
        }
        names.push(HeaderName::from_bytes(part.as_bytes()).map_err(|_| ())?);
    }
    Ok(names)
}

fn is_visible_ascii(value: &[u8]) -> bool {
    !value.is_empty() && value.iter().all(|byte| (0x21..=0x7e).contains(byte))
}

/// Synchronous gzip policy for complete buffered responses.
///
/// Streaming bodies pass through unchanged. Compression is applied only to
/// responses with a compressible media type, a body at least `min_size` bytes,
/// no existing `Content-Encoding`, and an `Accept-Encoding` value that accepts
/// gzip. Buffered compression runs on the request task; use a large
/// [`Self::min_size`] and avoid it for very large bodies if tail latency
/// matters.
#[derive(Debug, Clone)]
pub struct CompressionConfig {
    min_size: usize,
    gzip_level: u32,
    deflate_level: u32,
    brotli_quality: u32,
    zstd_level: i32,
    encodings: Vec<ContentEncoding>,
    streaming: bool,
}

impl Default for CompressionConfig {
    fn default() -> Self {
        Self::new()
    }
}

impl CompressionConfig {
    /// Create a gzip policy with a 1 KiB minimum and level 6.
    pub fn new() -> Self {
        Self {
            min_size: 1024,
            gzip_level: 6,
            deflate_level: 6,
            brotli_quality: 4,
            zstd_level: 3,
            encodings: vec![ContentEncoding::Gzip],
            streaming: false,
        }
    }

    /// Set the minimum body size in bytes; smaller responses stay uncompressed.
    pub fn min_size(mut self, min_size: usize) -> Self {
        self.min_size = min_size;
        self
    }

    /// Set the gzip level, clamped to 0–9.
    pub fn level(mut self, level: u32) -> Self {
        self.gzip_level = level.min(9);
        self
    }

    /// Set the gzip level, clamped to 0–9.
    pub fn gzip_level(mut self, level: u32) -> Self {
        self.gzip_level = level.min(9);
        self
    }

    /// Set the deflate/zlib level, clamped to 0–9.
    pub fn deflate_level(mut self, level: u32) -> Self {
        self.deflate_level = level.min(9);
        self
    }

    /// Set the Brotli quality, clamped to 0–11.
    pub fn brotli_quality(mut self, quality: u32) -> Self {
        self.brotli_quality = quality.min(11);
        self
    }

    /// Set the Zstandard compression level.
    pub fn zstd_level(mut self, level: i32) -> Self {
        self.zstd_level = level.clamp(-7, 22);
        self
    }

    /// Select response content codings in server preference order.
    ///
    /// An empty list disables response compression. Codecs not compiled into
    /// this build are skipped for negotiation.
    pub fn encodings<I>(mut self, encodings: I) -> Self
    where
        I: IntoIterator<Item = ContentEncoding>,
    {
        self.encodings.clear();
        for encoding in encodings {
            if !self.encodings.contains(&encoding) {
                self.encodings.push(encoding);
            }
        }
        self
    }

    /// Compress streaming response bodies as well as complete bodies.
    pub fn streaming(mut self, streaming: bool) -> Self {
        self.streaming = streaming;
        self
    }
}

/// Enable request tracing events.
///
/// When enabled, each completed request emits a `tracing` info event with
/// `method`, `path`, `status`, `latency_ms`, and, when request-id middleware is
/// enabled, `request_id` fields. Install a `tracing` subscriber to collect the
/// events; without one the events are no-ops. This is opt-in so the default
/// typed path remains allocation-free.
#[derive(Debug, Clone, Copy, Default)]
pub struct TracingConfig;

impl TracingConfig {
    /// Create a tracing configuration.
    pub const fn new() -> Self {
        Self
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AcceptedEncodings {
    gzip: Option<f32>,
    deflate: Option<f32>,
    brotli: Option<f32>,
    zstd: Option<f32>,
    wildcard: Option<f32>,
}

impl AcceptedEncodings {
    pub(crate) fn from_request(request: &Request<'_>) -> Self {
        let mut accepted = Self::default();
        for header in request
            .headers()
            .iter()
            .filter(|header| header.name_eq_ignore_ascii_case("accept-encoding"))
        {
            let Ok(text) = std::str::from_utf8(header.value) else {
                continue;
            };
            for item in text.split(',') {
                let mut parts = item.split(';');
                let coding = parts.next().unwrap_or("").trim().to_ascii_lowercase();
                if coding.is_empty() {
                    continue;
                }
                let mut quality = 1.0_f32;
                for parameter in parts {
                    let parameter = parameter.trim();
                    if let Some(value) = parameter
                        .strip_prefix("q=")
                        .or_else(|| parameter.strip_prefix("Q="))
                    {
                        quality = value
                            .trim()
                            .parse::<f32>()
                            .ok()
                            .filter(|quality| quality.is_finite())
                            .unwrap_or(0.0)
                            .clamp(0.0, 1.0);
                    }
                }
                let slot = match coding.as_str() {
                    "gzip" => Some(&mut accepted.gzip),
                    "deflate" => Some(&mut accepted.deflate),
                    "br" => Some(&mut accepted.brotli),
                    "zstd" => Some(&mut accepted.zstd),
                    "*" => Some(&mut accepted.wildcard),
                    _ => None,
                };
                if let Some(slot) = slot {
                    *slot = Some(slot.map_or(quality, |previous| previous.max(quality)));
                }
            }
        }
        accepted
    }

    fn quality(&self, encoding: ContentEncoding) -> f32 {
        let explicit = match encoding {
            ContentEncoding::Gzip => self.gzip,
            ContentEncoding::Deflate => self.deflate,
            ContentEncoding::Brotli => self.brotli,
            ContentEncoding::Zstd => self.zstd,
        };
        explicit.or(self.wildcard).unwrap_or(0.0)
    }

    fn select(&self, config: &CompressionConfig) -> Option<ContentEncoding> {
        config
            .encodings
            .iter()
            .copied()
            .find(|encoding| encoding.is_available() && self.quality(*encoding) > 0.0)
    }
}

pub(crate) async fn compress_response(
    response: &mut Response,
    accepted: Option<&AcceptedEncodings>,
    config: &CompressionConfig,
) {
    if response.status().is_informational()
        || matches!(
            response.status(),
            StatusCode::NO_CONTENT | StatusCode::RESET_CONTENT | StatusCode::NOT_MODIFIED
        )
        || response.status() == StatusCode::PARTIAL_CONTENT
        || response.headers().get(&header::CONTENT_RANGE).is_some()
    {
        return;
    }
    if response.headers().get(&header::CONTENT_ENCODING).is_some() {
        return;
    }
    if !content_type_compressible(response.headers().get(&header::CONTENT_TYPE)) {
        return;
    }
    if config.encodings.is_empty() {
        return;
    }
    let encoding = accepted.and_then(|accepted| accepted.select(config));
    let ResponseBody::Full(body) = response.body() else {
        if config.streaming
            && matches!(response.body(), ResponseBody::Stream(_))
            && !is_event_stream(response.headers().get(&header::CONTENT_TYPE))
        {
            response
                .headers_mut()
                .append(header::VARY, VARY_COMPRESSION);
            let Some(encoding) = encoding else {
                return;
            };
            let ResponseBody::Stream(stream_body) =
                std::mem::replace(response.body_mut(), ResponseBody::Empty)
            else {
                return;
            };
            response.headers_mut().remove(&header::CONTENT_LENGTH);
            response.clear_content_length_hint();
            response
                .headers_mut()
                .insert(header::CONTENT_ENCODING, encoding_header(encoding));
            weaken_etag(response);
            *response.body_mut() =
                ResponseBody::stream(compressed_stream(stream_body, encoding, config));
        }
        return;
    };
    let original_len = body.len();
    if original_len == 0 || original_len < config.min_size {
        return;
    }

    // Responses that might be compressed vary by Accept-Encoding even when
    // this particular request receives the identity representation.
    response
        .headers_mut()
        .append(header::VARY, VARY_COMPRESSION);
    let Some(encoding) = encoding else {
        return;
    };

    let compressed = {
        let ResponseBody::Full(body) = response.body() else {
            return;
        };
        let Ok(compressed) = compress_bytes(body.as_ref(), encoding, config).await else {
            return;
        };
        if compressed.len() >= original_len {
            return;
        }
        compressed
    };
    response.headers_mut().remove(&header::CONTENT_LENGTH);
    response
        .headers_mut()
        .insert(header::CONTENT_ENCODING, encoding_header(encoding));
    weaken_etag(response);
    *response.body_mut() = ResponseBody::full(compressed);
}

/// Weaken a strong entity tag when content coding changes the representation
/// bytes sent to the client. The weak validator stays usable for cache
/// revalidation without claiming byte equality with the identity encoding.
fn weaken_etag(response: &mut Response) {
    let replacement = {
        let mut first = None;
        let mut duplicate = false;
        for (name, candidate) in response.headers().iter() {
            if name.as_str() != header::ETAG.as_str() {
                continue;
            }
            if first.is_some() {
                duplicate = true;
                break;
            }
            first = Some(candidate);
        }
        if duplicate {
            None
        } else {
            let Some(value) = first else {
                return;
            };
            let bytes = value.as_bytes();
            if bytes.starts_with(b"W/") {
                return;
            }
            if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
                None
            } else {
                let mut weakened = Vec::with_capacity(bytes.len() + 2);
                weakened.extend_from_slice(b"W/");
                weakened.extend_from_slice(bytes);
                HeaderValue::from_bytes(&weakened).ok()
            }
        }
    };
    match replacement {
        Some(value) => {
            response.headers_mut().insert(header::ETAG, value);
        }
        None => {
            response.headers_mut().remove(&header::ETAG);
        }
    }
}

fn encoding_header(encoding: ContentEncoding) -> HeaderValue {
    match encoding {
        ContentEncoding::Gzip => HeaderValue::from_static("gzip"),
        ContentEncoding::Deflate => HeaderValue::from_static("deflate"),
        ContentEncoding::Brotli => HeaderValue::from_static("br"),
        ContentEncoding::Zstd => HeaderValue::from_static("zstd"),
    }
}

async fn compress_bytes(
    body: &[u8],
    encoding: ContentEncoding,
    config: &CompressionConfig,
) -> std::io::Result<Vec<u8>> {
    match encoding {
        ContentEncoding::Gzip => gzip(body, config.gzip_level),
        ContentEncoding::Deflate => deflate(body, config.deflate_level),
        ContentEncoding::Brotli => compress_brotli(body, config.brotli_quality).await,
        ContentEncoding::Zstd => compress_zstd(body, config.zstd_level).await,
    }
}

fn gzip(body: &[u8], level: u32) -> std::io::Result<Vec<u8>> {
    let mut encoder = GzEncoder::new(Vec::new(), GzipLevel::new(level));
    encoder.write_all(body)?;
    encoder.finish()
}

fn deflate(body: &[u8], level: u32) -> std::io::Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), GzipLevel::new(level));
    encoder.write_all(body)?;
    encoder.finish()
}

#[cfg(feature = "compression-brotli")]
async fn compress_brotli(body: &[u8], quality: u32) -> std::io::Result<Vec<u8>> {
    let reader = tokio::io::BufReader::new(body);
    let mut encoder = async_compression::tokio::bufread::BrotliEncoder::with_quality(
        reader,
        async_compression::Level::Precise(quality as i32),
    );
    let mut output = Vec::new();
    encoder.read_to_end(&mut output).await?;
    Ok(output)
}

#[cfg(not(feature = "compression-brotli"))]
async fn compress_brotli(_body: &[u8], _quality: u32) -> std::io::Result<Vec<u8>> {
    Err(unsupported_compression(ContentEncoding::Brotli))
}

#[cfg(feature = "compression-zstd")]
async fn compress_zstd(body: &[u8], level: i32) -> std::io::Result<Vec<u8>> {
    let reader = tokio::io::BufReader::new(body);
    let mut encoder = async_compression::tokio::bufread::ZstdEncoder::with_quality(
        reader,
        async_compression::Level::Precise(level),
    );
    let mut output = Vec::new();
    encoder.read_to_end(&mut output).await?;
    Ok(output)
}

#[cfg(not(feature = "compression-zstd"))]
async fn compress_zstd(_body: &[u8], _level: i32) -> std::io::Result<Vec<u8>> {
    Err(unsupported_compression(ContentEncoding::Zstd))
}

fn compressed_stream(
    stream_body: keldstone_http::ResponseStream,
    encoding: ContentEncoding,
    config: &CompressionConfig,
) -> keldstone_http::ResponseStream {
    match encoding {
        ContentEncoding::Gzip => {
            sync_stream(stream_body, SyncStreamEncoder::gzip(config.gzip_level))
        }
        ContentEncoding::Deflate => sync_stream(
            stream_body,
            SyncStreamEncoder::deflate(config.deflate_level),
        ),
        ContentEncoding::Brotli => compressed_brotli_stream(stream_body, config.brotli_quality),
        ContentEncoding::Zstd => compressed_zstd_stream(stream_body, config.zstd_level),
    }
}

enum SyncStreamEncoder {
    Gzip(GzEncoder<Vec<u8>>),
    Deflate(ZlibEncoder<Vec<u8>>),
}

impl SyncStreamEncoder {
    fn gzip(level: u32) -> Self {
        Self::Gzip(GzEncoder::new(Vec::new(), GzipLevel::new(level)))
    }

    fn deflate(level: u32) -> Self {
        Self::Deflate(ZlibEncoder::new(Vec::new(), GzipLevel::new(level)))
    }

    fn write_all(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Gzip(encoder) => encoder.write_all(chunk),
            Self::Deflate(encoder) => encoder.write_all(chunk),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Gzip(encoder) => encoder.flush(),
            Self::Deflate(encoder) => encoder.flush(),
        }
    }

    fn try_finish(&mut self) -> std::io::Result<()> {
        match self {
            Self::Gzip(encoder) => encoder.try_finish(),
            Self::Deflate(encoder) => encoder.try_finish(),
        }
    }

    fn take_output(&mut self) -> Vec<u8> {
        match self {
            Self::Gzip(encoder) => std::mem::take(encoder.get_mut()),
            Self::Deflate(encoder) => std::mem::take(encoder.get_mut()),
        }
    }
}

fn sync_stream(
    stream_body: keldstone_http::ResponseStream,
    encoder: SyncStreamEncoder,
) -> keldstone_http::ResponseStream {
    Box::pin(stream::unfold(
        (stream_body, Some(encoder), false),
        |(mut stream_body, mut encoder, ended)| async move {
            if ended {
                return None;
            }
            loop {
                match stream_body.next().await {
                    Some(Ok(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        let Some(active) = encoder.as_mut() else {
                            return Some((
                                Err(std::io::Error::other("compression stream missing encoder")),
                                (stream_body, encoder, true),
                            ));
                        };
                        if let Err(error) = active.write_all(&chunk) {
                            return Some((Err(error), (stream_body, None, true)));
                        }
                        if let Err(error) = active.flush() {
                            return Some((Err(error), (stream_body, None, true)));
                        }
                        let output = active.take_output();
                        return Some((Ok(output.into()), (stream_body, encoder, false)));
                    }
                    Some(Err(error)) => {
                        return Some((Err(error), (stream_body, None, true)));
                    }
                    None => {
                        let active = encoder.as_mut()?;
                        if let Err(error) = active.try_finish() {
                            return Some((Err(error), (stream_body, encoder, true)));
                        }
                        let output = active.take_output();
                        if output.is_empty() {
                            return None;
                        }
                        return Some((Ok(output.into()), (stream_body, encoder, true)));
                    }
                }
            }
        },
    ))
}

#[cfg(feature = "compression-brotli")]
fn compressed_brotli_stream(
    stream_body: keldstone_http::ResponseStream,
    quality: u32,
) -> keldstone_http::ResponseStream {
    let reader = StreamReader::new(stream_body);
    let encoder = async_compression::tokio::bufread::BrotliEncoder::with_quality(
        reader,
        async_compression::Level::Precise(quality as i32),
    );
    Box::pin(ReaderStream::new(encoder))
}

#[cfg(not(feature = "compression-brotli"))]
fn compressed_brotli_stream(
    _stream_body: keldstone_http::ResponseStream,
    _quality: u32,
) -> keldstone_http::ResponseStream {
    unsupported_stream(ContentEncoding::Brotli)
}

#[cfg(feature = "compression-zstd")]
fn compressed_zstd_stream(
    stream_body: keldstone_http::ResponseStream,
    level: i32,
) -> keldstone_http::ResponseStream {
    let reader = StreamReader::new(stream_body);
    let encoder = async_compression::tokio::bufread::ZstdEncoder::with_quality(
        reader,
        async_compression::Level::Precise(level),
    );
    Box::pin(ReaderStream::new(encoder))
}

#[cfg(not(feature = "compression-zstd"))]
fn compressed_zstd_stream(
    _stream_body: keldstone_http::ResponseStream,
    _level: i32,
) -> keldstone_http::ResponseStream {
    unsupported_stream(ContentEncoding::Zstd)
}

#[cfg(any(not(feature = "compression-brotli"), not(feature = "compression-zstd")))]
fn unsupported_compression(encoding: ContentEncoding) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        format!(
            "{} compression is not enabled in this build",
            encoding.as_str()
        ),
    )
}

#[cfg(any(not(feature = "compression-brotli"), not(feature = "compression-zstd")))]
fn unsupported_stream(encoding: ContentEncoding) -> keldstone_http::ResponseStream {
    Box::pin(stream::once(async move {
        Err(unsupported_compression(encoding))
    }))
}

fn is_event_stream(header: Option<&HeaderValue>) -> bool {
    header
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("text/event-stream"))
}

fn content_type_compressible(header: Option<&HeaderValue>) -> bool {
    let Some(header) = header else {
        return false;
    };
    let Ok(value) = header.to_str() else {
        return false;
    };
    let media_type = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media_type.is_empty() {
        return false;
    }
    media_type.starts_with("text/")
        || matches!(
            media_type.as_str(),
            "application/json"
                | "application/problem+json"
                | "application/javascript"
                | "application/xml"
                | "image/svg+xml"
        )
        || media_type.starts_with("application/")
            && (media_type.ends_with("+json") || media_type.ends_with("+xml"))
}
