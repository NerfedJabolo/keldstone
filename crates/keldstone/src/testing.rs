//! In-process and real-listener test helpers.
//!
//! Enable the `testing` feature to use this module. The in-process request
//! builder and response collection are shared with the production `in-process`
//! feature; test-only error and assertion types stay in this module.

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use http::{HeaderValue, Method, StatusCode};
use keldstone_clock::Clock;
use keldstone_http::{ResponseHeaders, Scheme};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::task::JoinHandle;

use crate::in_process::{
    InProcessClient, InProcessError, InProcessRequestBuilder, InProcessResponse,
};
use crate::{App, ServerConfig, ServerHandle};

/// A client that runs requests through the full app pipeline in-process.
pub struct TestClient<S> {
    client: InProcessClient<S>,
}

impl<S> TestClient<S> {
    /// Wrap an app for in-process testing.
    pub fn new(app: App<S>) -> Self {
        Self {
            // Test helpers historically collect streaming responses without a
            // byte budget. The production client keeps its bounded default.
            client: InProcessClient::new(app).with_max_response_body_bytes(usize::MAX),
        }
    }

    /// Enable a bounded cookie jar for this test client.
    #[must_use]
    pub fn with_cookie_jar(mut self) -> Self {
        self.client = self.client.with_cookie_jar();
        self
    }

    /// Enable a cookie jar with an explicit maximum cookie count.
    #[must_use]
    pub fn with_cookie_jar_capacity(mut self, capacity: usize) -> Self {
        self.client = self.client.with_cookie_jar_capacity(capacity);
        self
    }

    /// Use an injected clock for cookie expiry.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.client = self.client.with_clock(clock);
        self
    }

    /// Clear all cookies currently held by the cookie jar.
    pub fn clear_cookies(&self) {
        self.client.clear_cookies();
    }

    /// Start a request for an arbitrary method.
    pub fn request(&self, method: Method, target: &str) -> TestRequestBuilder<'_, S> {
        TestRequestBuilder {
            inner: self.client.request(method, target),
        }
    }

    /// Start a GET request.
    pub fn get(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::GET, target)
    }

    /// Start a POST request.
    pub fn post(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::POST, target)
    }

    /// Start a PUT request.
    pub fn put(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::PUT, target)
    }

    /// Start a PATCH request.
    pub fn patch(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::PATCH, target)
    }

    /// Start a DELETE request.
    pub fn delete(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::DELETE, target)
    }

    /// Start a HEAD request.
    pub fn head(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::HEAD, target)
    }

    /// Start an OPTIONS request.
    pub fn options(&self, target: &str) -> TestRequestBuilder<'_, S> {
        self.request(Method::OPTIONS, target)
    }
}

impl<S> App<S> {
    /// Wrap this app in an in-process test client.
    pub fn test_client(self) -> TestClient<S> {
        TestClient::new(self)
    }
}

/// An in-process request builder.
pub struct TestRequestBuilder<'a, S> {
    inner: InProcessRequestBuilder<'a, S>,
}

impl<S> TestRequestBuilder<'_, S>
where
    S: Send + Sync + 'static,
{
    /// Add a request header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.inner = self.inner.header(name, value);
        self
    }

    /// Add a bearer token Authorization header.
    pub fn bearer(mut self, token: &str) -> Self {
        self.inner = self.inner.bearer(token);
        self
    }

    /// Add one Cookie header value.
    pub fn cookie(mut self, name: &str, value: &str) -> Self {
        self.inner = self.inner.cookie(name, value);
        self
    }

    /// Set the synthetic listener scheme used for secure-cookie matching.
    pub fn scheme(mut self, scheme: Scheme) -> Self {
        self.inner = self.inner.scheme(scheme);
        self
    }

    /// Ask for a JSON response.
    pub fn accept_json(mut self) -> Self {
        self.inner = self.inner.accept_json();
        self
    }

    /// Set the request body.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.inner = self.inner.body(body);
        self
    }

    /// Serialize a JSON request body and set the content type when absent.
    pub fn json<T: Serialize>(mut self, value: &T) -> Result<Self, serde_json::Error> {
        self.inner = self.inner.json(value)?;
        Ok(self)
    }

    /// Run the request through the app and collect the response.
    pub async fn send(self) -> Result<TestResponse, TestClientError> {
        match self.inner.send().await {
            Ok(response) => Ok(TestResponse::from_in_process(response)),
            Err(InProcessError::Request(error)) => Err(TestClientError::Request(error)),
            Err(InProcessError::Body(error)) => Err(TestClientError::Body(error)),
            Err(InProcessError::BodyTooLarge { limit }) => {
                Err(TestClientError::Body(io::Error::other(format!(
                    "in-process response body exceeded the {limit}-byte limit"
                ))))
            }
        }
    }
}

/// A collected in-process response.
#[derive(Debug)]
pub struct TestResponse {
    status: StatusCode,
    headers: ResponseHeaders,
    body: Vec<u8>,
}

impl TestResponse {
    fn from_in_process(response: InProcessResponse) -> Self {
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.into_body();
        Self {
            status,
            headers,
            body,
        }
    }

    /// The final response status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The final response headers.
    pub fn headers(&self) -> &ResponseHeaders {
        &self.headers
    }

    /// Look up one header value by case-insensitive name.
    pub fn header(&self, name: &str) -> Option<&HeaderValue> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.as_str().eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// The response body bytes.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Decode the body as UTF-8.
    pub fn text(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.body)
    }

    /// Deserialize the body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// Consume the response and return its body.
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }

    /// Assert the response status, including the body in the panic message.
    pub fn assert_status(&self, expected: StatusCode) -> &Self {
        assert_eq!(
            self.status,
            expected,
            "expected status {expected}, got {} with body: {}",
            self.status,
            String::from_utf8_lossy(&self.body)
        );
        self
    }

    /// Assert one response header value.
    pub fn assert_header(&self, name: &str, expected: &str) -> &Self {
        let actual = self
            .header(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        assert_eq!(actual, expected, "unexpected `{name}` header");
        self
    }

    /// Assert the UTF-8 response body.
    pub fn assert_text(&self, expected: &str) -> &Self {
        let actual = self.text().unwrap_or("<invalid utf-8>");
        assert_eq!(actual, expected);
        self
    }

    /// Assert a Problem Details response and return the parsed problem.
    pub fn assert_problem(&self, expected: StatusCode) -> crate::ProblemDetails {
        self.assert_status(expected);
        let problem: crate::ProblemDetails = self
            .json()
            .unwrap_or_else(|error| panic!("response is not a Problem Details body: {error}"));
        assert_eq!(problem.status(), expected);
        problem
    }
}

/// A test-client error.
#[derive(Debug)]
pub enum TestClientError {
    /// The synthetic request could not be constructed.
    Request(keldstone_http::testing::TestRequestError),
    /// A streaming response body failed.
    Body(io::Error),
}

impl fmt::Display for TestClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(error) => write!(formatter, "request error: {error}"),
            Self::Body(error) => write!(formatter, "response body error: {error}"),
        }
    }
}

impl std::error::Error for TestClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Request(error) => Some(error),
            Self::Body(error) => Some(error),
        }
    }
}

/// A real TCP-backed test server.
pub struct TestServer {
    address: SocketAddr,
    base_url: String,
    handle: Option<ServerHandle>,
    task: Option<JoinHandle<io::Result<()>>>,
}

impl TestServer {
    /// Bind and start an app on `127.0.0.1:0`.
    pub async fn start<S>(app: App<S>) -> io::Result<Self>
    where
        S: Send + Sync + 'static,
    {
        Self::start_with_config(app, ServerConfig::default()).await
    }

    /// Bind and start an app with an explicit server configuration.
    pub async fn start_with_config<S>(app: App<S>, config: ServerConfig) -> io::Result<Self>
    where
        S: Send + Sync + 'static,
    {
        let (server, handle) = app.bind("127.0.0.1:0", config).await?;
        let address = handle.local_addr();
        let task = tokio::spawn(server.serve());
        let host = match address.ip() {
            IpAddr::V4(ip) => ip.to_string(),
            IpAddr::V6(ip) => format!("[{}]", ip),
        };
        let base_url = format!("http://{host}:{}", address.port());
        Ok(Self {
            address,
            base_url,
            handle: Some(handle),
            task: Some(task),
        })
    }

    /// The bound socket address.
    pub fn addr(&self) -> SocketAddr {
        self.address
    }

    /// The HTTP base URL for the bound listener.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Request graceful shutdown and wait for the server task.
    pub async fn shutdown(mut self) -> io::Result<()> {
        if let Some(handle) = self.handle.take() {
            handle.shutdown();
        }
        let Some(task) = self.task.take() else {
            return Ok(());
        };
        match task.await {
            Ok(result) => result,
            Err(error) => Err(io::Error::other(format!(
                "test server task failed: {error}"
            ))),
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.shutdown();
        }
    }
}
