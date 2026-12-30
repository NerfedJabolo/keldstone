//! Bounded, buffered in-process application invocation.
//!
//! This module is available with the `in-process` feature and does not require
//! the `testing` feature. It invokes the same application dispatch path as a
//! real connection, so middleware, guards, route layers, request extensions,
//! and application state are preserved.
//!
//! This is deliberately **not** a TCP/HTTP transport. It does not open a
//! socket, run the HTTP parser or response writer, synthesize connection
//! headers, enforce transport timeouts, apply wire body limits, or add network
//! semantics. Requests are built from owned, buffered method, target, headers,
//! and body values. The client collects response bodies into memory with a
//! configurable byte limit; use [`App::invoke`] when the raw streaming response
//! is needed.

use std::fmt;
use std::io;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use keldstone_clock::{Clock, SystemClock};
use keldstone_http::{Response, ResponseBody, ResponseHeaders, Scheme, Service};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use keldstone_http::in_process::{InProcessRequest, InProcessRequestError};

use crate::App;

const DEFAULT_COOKIE_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
struct StoredCookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    expires_at: Option<u64>,
}

#[derive(Debug)]
struct CookieJarState {
    capacity: usize,
    cookies: Vec<StoredCookie>,
}

impl CookieJarState {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            cookies: Vec::new(),
        }
    }

    fn clear_expired(&mut self, now: u64) {
        self.cookies
            .retain(|cookie| cookie.expires_at.is_none_or(|expires| expires > now));
    }

    fn header_for(&mut self, host: &str, path: &str, scheme: Scheme, now: u64) -> String {
        self.clear_expired(now);
        let mut matching = self
            .cookies
            .iter()
            .filter(|cookie| {
                cookie_matches_host(cookie, host)
                    && path_matches(&cookie.path, path)
                    && (!cookie.secure || scheme == Scheme::Https)
            })
            .collect::<Vec<_>>();
        matching.sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
        matching
            .iter()
            .map(|cookie| format!("{}={}", cookie.name, cookie.value))
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn apply_set_cookie(&mut self, header: &str, host: &str, request_path: &str, now: u64) {
        let host = normalize_host(host);
        let Ok(parsed) = cookie::Cookie::parse(header) else {
            return;
        };
        let name = parsed.name().to_owned();
        if name.is_empty() {
            return;
        }
        let (host_only, domain) = match parsed.domain() {
            Some(domain) => {
                let domain = normalize_host(domain);
                if domain.is_empty() || !host_matches_domain(&host, &domain) {
                    return;
                }
                (false, domain)
            }
            None => (true, host.clone()),
        };
        let path = parsed
            .path()
            .filter(|path| path.starts_with('/'))
            .map(str::to_owned)
            .unwrap_or_else(|| default_cookie_path(request_path));
        let secure = parsed.secure().unwrap_or(false);
        let expires_at = parsed
            .max_age()
            .map(|duration| {
                let seconds = duration.whole_seconds();
                if seconds <= 0 {
                    Some(now.saturating_sub(1))
                } else {
                    Some(now.saturating_add(seconds as u64))
                }
            })
            .unwrap_or_else(|| {
                parsed
                    .expires_datetime()
                    .map(|expires| expires.unix_timestamp().max(0) as u64)
            });
        let matches = |cookie: &StoredCookie| {
            cookie.name == name
                && cookie.domain == domain
                && cookie.host_only == host_only
                && cookie.path == path
        };
        if expires_at.is_some_and(|expires| expires <= now) {
            self.cookies.retain(|cookie| !matches(cookie));
            return;
        }
        if let Some(existing) = self.cookies.iter_mut().find(|cookie| matches(cookie)) {
            existing.value = parsed.value().to_owned();
            existing.secure = secure;
            existing.expires_at = expires_at;
            return;
        }
        if self.capacity == 0 {
            return;
        }
        if self.cookies.len() >= self.capacity {
            self.cookies.remove(0);
        }
        self.cookies.push(StoredCookie {
            name,
            value: parsed.value().to_owned(),
            domain,
            host_only,
            path,
            secure,
            expires_at,
        });
    }
}

fn normalize_host(host: &str) -> String {
    let host = host.trim();
    let host = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn cookie_matches_host(cookie: &StoredCookie, host: &str) -> bool {
    let host = normalize_host(host);
    if cookie.host_only {
        host == cookie.domain
    } else {
        host_matches_domain(&host, &cookie.domain)
    }
}

fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    request_path == cookie_path
        || (request_path.starts_with(cookie_path)
            && (cookie_path.ends_with('/')
                || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')))
}

fn default_cookie_path(request_path: &str) -> String {
    if !request_path.starts_with('/') {
        return "/".to_owned();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(index) => request_path[..index].to_owned(),
    }
}

/// An in-process invocation error.
#[derive(Debug)]
pub enum InProcessError {
    /// The buffered request could not be constructed.
    Request(InProcessRequestError),
    /// A streaming response body failed while it was being collected.
    Body(io::Error),
    /// The response body exceeded the client's configured byte limit.
    BodyTooLarge {
        /// The configured maximum number of response body bytes.
        limit: usize,
    },
}

impl fmt::Display for InProcessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(error) => write!(formatter, "request error: {error}"),
            Self::Body(error) => write!(formatter, "response body error: {error}"),
            Self::BodyTooLarge { limit } => {
                write!(formatter, "response body exceeded the {limit}-byte limit")
            }
        }
    }
}

impl std::error::Error for InProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Request(error) => Some(error),
            Self::Body(error) => Some(error),
            Self::BodyTooLarge { .. } => None,
        }
    }
}

impl From<InProcessRequestError> for InProcessError {
    fn from(error: InProcessRequestError) -> Self {
        Self::Request(error)
    }
}

/// A collected in-process response.
#[derive(Debug)]
pub struct InProcessResponse {
    status: StatusCode,
    headers: ResponseHeaders,
    trailers: HeaderMap,
    body: Vec<u8>,
}

impl InProcessResponse {
    async fn collect(response: Response, max_body_bytes: usize) -> Result<Self, InProcessError> {
        let status = response.status();
        let headers = response.headers().clone();
        let trailers = response.trailers().clone();
        let body = match response.into_body() {
            ResponseBody::Empty => Vec::new(),
            ResponseBody::Full(bytes) => {
                if bytes.len() > max_body_bytes {
                    return Err(InProcessError::BodyTooLarge {
                        limit: max_body_bytes,
                    });
                }
                bytes.to_vec()
            }
            ResponseBody::Stream(mut stream) => {
                let mut body = Vec::new();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(InProcessError::Body)?;
                    if chunk.len() > max_body_bytes.saturating_sub(body.len()) {
                        return Err(InProcessError::BodyTooLarge {
                            limit: max_body_bytes,
                        });
                    }
                    body.extend_from_slice(&chunk);
                }
                body
            }
        };
        Ok(Self {
            status,
            headers,
            trailers,
            body,
        })
    }

    /// The final response status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The final response headers.
    pub fn headers(&self) -> &ResponseHeaders {
        &self.headers
    }

    /// Look up one response header by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&HeaderValue> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.as_str().eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// The response trailer fields, captured before the body was collected.
    pub fn trailers(&self) -> &HeaderMap {
        &self.trailers
    }

    /// The buffered response body.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Consume the response and return its owned body.
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }

    /// Decode the body as UTF-8.
    pub fn text(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.body)
    }

    /// Deserialize the body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }
}

/// A production client that runs requests through the full app pipeline
/// in-process.
///
/// The client buffers every response body, including streaming responses, up
/// to [`InProcessClient::DEFAULT_MAX_RESPONSE_BODY_BYTES`]. Configure a
/// different bound with [`InProcessClient::with_max_response_body_bytes`].
pub struct InProcessClient<S> {
    app: App<S>,
    max_response_body_bytes: usize,
    cookie_jar: Option<Arc<Mutex<CookieJarState>>>,
    clock: Arc<dyn Clock>,
}

impl<S> InProcessClient<S> {
    /// The default maximum buffered response body size (1 MiB).
    pub const DEFAULT_MAX_RESPONSE_BODY_BYTES: usize = 1024 * 1024;

    /// Wrap an app for bounded in-process invocation.
    pub fn new(app: App<S>) -> Self {
        Self {
            app,
            max_response_body_bytes: Self::DEFAULT_MAX_RESPONSE_BODY_BYTES,
            cookie_jar: None,
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Set the maximum number of response body bytes collected before an
    /// [`InProcessError::BodyTooLarge`] error is returned.
    ///
    /// A limit of zero permits only empty bodies. Collection stops at the first
    /// chunk that would exceed the limit; the remainder of the stream is
    /// dropped.
    #[must_use]
    pub fn with_max_response_body_bytes(mut self, limit: usize) -> Self {
        self.max_response_body_bytes = limit;
        self
    }

    /// Enable a bounded cookie jar for subsequent in-process requests.
    ///
    /// The jar uses a deliberately small browser-compatible subset: host,
    /// domain, path, secure, expiry, replacement, and deletion. It has no
    /// public-suffix database and does not enforce SameSite or HttpOnly (the
    /// test client is not a browser). Requests without a `Host` header use
    /// `localhost` as the jar host.
    #[must_use]
    pub fn with_cookie_jar(self) -> Self {
        self.with_cookie_jar_capacity(DEFAULT_COOKIE_CAPACITY)
    }

    /// Enable a cookie jar with an explicit maximum cookie count.
    #[must_use]
    pub fn with_cookie_jar_capacity(mut self, capacity: usize) -> Self {
        self.cookie_jar = Some(Arc::new(Mutex::new(CookieJarState::new(capacity))));
        self
    }

    /// Use an injected clock for cookie expiry.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Clear all cookies held by the enabled cookie jar.
    pub fn clear_cookies(&self) {
        if let Some(jar) = &self.cookie_jar
            && let Ok(mut jar) = jar.lock()
        {
            jar.cookies.clear();
        }
    }

    /// Start a request for an arbitrary method.
    pub fn request(
        &self,
        method: Method,
        target: impl Into<String>,
    ) -> InProcessRequestBuilder<'_, S> {
        InProcessRequestBuilder {
            client: self,
            method,
            target: target.into(),
            headers: Vec::new(),
            body: Vec::new(),
            scheme: Scheme::Http,
        }
    }

    /// Start a GET request.
    pub fn get(&self, target: &str) -> InProcessRequestBuilder<'_, S> {
        self.request(Method::GET, target)
    }

    /// Start a POST request.
    pub fn post(&self, target: &str) -> InProcessRequestBuilder<'_, S> {
        self.request(Method::POST, target)
    }

    /// Start a PUT request.
    pub fn put(&self, target: &str) -> InProcessRequestBuilder<'_, S> {
        self.request(Method::PUT, target)
    }

    /// Start a PATCH request.
    pub fn patch(&self, target: &str) -> InProcessRequestBuilder<'_, S> {
        self.request(Method::PATCH, target)
    }

    /// Start a DELETE request.
    pub fn delete(&self, target: &str) -> InProcessRequestBuilder<'_, S> {
        self.request(Method::DELETE, target)
    }

    /// Start a HEAD request.
    pub fn head(&self, target: &str) -> InProcessRequestBuilder<'_, S> {
        self.request(Method::HEAD, target)
    }

    /// Start an OPTIONS request.
    pub fn options(&self, target: &str) -> InProcessRequestBuilder<'_, S> {
        self.request(Method::OPTIONS, target)
    }
}

impl<S> InProcessClient<S>
where
    S: Send + Sync + 'static,
{
    /// Invoke a fully built request and collect its response with the
    /// configured body limit.
    pub async fn invoke(
        &self,
        request: InProcessRequest,
    ) -> Result<InProcessResponse, InProcessError> {
        let response = self.app.call(request.request()).await;
        InProcessResponse::collect(response, self.max_response_body_bytes).await
    }
}

impl<S> App<S>
where
    S: Send + Sync + 'static,
{
    /// Invoke this app in-process and return its raw response.
    ///
    /// The request is fully buffered. The response is the same semantic
    /// response the wire engine receives and may include a streaming body; it
    /// is not collected or size-bounded here. Use [`InProcessClient`] for
    /// bounded buffered collection, or consume the response body directly.
    ///
    /// This does not open a socket or add TCP/HTTP transport semantics.
    pub async fn invoke(&self, request: &InProcessRequest) -> Response {
        self.call(request.request()).await
    }

    /// Wrap this app in a production in-process client.
    pub fn in_process_client(self) -> InProcessClient<S> {
        InProcessClient::new(self)
    }
}

/// An in-process request builder.
pub struct InProcessRequestBuilder<'a, S> {
    client: &'a InProcessClient<S>,
    method: Method,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    scheme: Scheme,
}

impl<S> InProcessRequestBuilder<'_, S>
where
    S: Send + Sync + 'static,
{
    /// Add a request header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// Add a bearer token Authorization header.
    pub fn bearer(mut self, token: &str) -> Self {
        self.headers
            .push(("authorization".to_owned(), format!("Bearer {token}")));
        self
    }

    /// Add one Cookie header value.
    pub fn cookie(mut self, name: &str, value: &str) -> Self {
        self.headers
            .push(("cookie".to_owned(), format!("{name}={value}")));
        self
    }

    /// Set the synthetic listener scheme used for secure-cookie matching.
    pub fn scheme(mut self, scheme: Scheme) -> Self {
        self.scheme = scheme;
        self
    }

    /// Ask for a JSON response.
    pub fn accept_json(mut self) -> Self {
        self.headers
            .push(("accept".to_owned(), "application/json".to_owned()));
        self
    }

    /// Set the request body.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    /// Serialize a JSON request body and set the content type when absent.
    pub fn json<T: Serialize>(mut self, value: &T) -> Result<Self, serde_json::Error> {
        self.body = serde_json::to_vec(value)?;
        if !self
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        {
            self.headers
                .push(("content-type".to_owned(), "application/json".to_owned()));
        }
        Ok(self)
    }

    /// Run the request through the app and collect the bounded response.
    pub async fn send(self) -> Result<InProcessResponse, InProcessError> {
        let scheme = self.scheme;
        let target_path = self.target.split('?').next().unwrap_or("/").to_owned();
        let host = self
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("host"))
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| "localhost".to_owned());
        let explicit_cookie = self
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("cookie"));
        let now = self.client.clock.now_unix();
        let mut headers = self.headers;
        if !explicit_cookie
            && let Some(jar) = &self.client.cookie_jar
            && let Ok(mut jar) = jar.lock()
        {
            let cookie_header = jar.header_for(&host, &target_path, scheme, now);
            if !cookie_header.is_empty() {
                headers.push(("cookie".to_owned(), cookie_header));
            }
        }
        let mut request = InProcessRequest::new(self.method, self.target)?;
        for (name, value) in headers {
            request = request.header(&name, &value)?;
        }
        let request = request.scheme(scheme).body(self.body);
        let response = self.client.invoke(request).await;
        if let Ok(response) = &response
            && let Some(jar) = &self.client.cookie_jar
            && let Ok(mut jar) = jar.lock()
        {
            for (name, value) in response.headers().iter() {
                if name.as_str().eq_ignore_ascii_case("set-cookie")
                    && let Ok(value) = value.to_str()
                {
                    jar.apply_set_cookie(value, &host, &target_path, now);
                }
            }
        }
        response
    }
}
