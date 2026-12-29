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

use futures_util::StreamExt;
use http::{HeaderMap, HeaderValue, Method, StatusCode};
use keldstone_http::{Response, ResponseBody, ResponseHeaders, Service};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use keldstone_http::in_process::{InProcessRequest, InProcessRequestError};

use crate::App;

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
}

impl<S> InProcessClient<S> {
    /// The default maximum buffered response body size (1 MiB).
    pub const DEFAULT_MAX_RESPONSE_BODY_BYTES: usize = 1024 * 1024;

    /// Wrap an app for bounded in-process invocation.
    pub fn new(app: App<S>) -> Self {
        Self {
            app,
            max_response_body_bytes: Self::DEFAULT_MAX_RESPONSE_BODY_BYTES,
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
        let mut request = InProcessRequest::new(self.method, self.target)?;
        for (name, value) in self.headers {
            request = request.header(&name, &value)?;
        }
        let request = request.body(self.body);
        self.client.invoke(request).await
    }
}
