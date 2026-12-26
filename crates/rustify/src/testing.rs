//! In-process and real-listener test helpers.
//!
//! Enable the `testing` feature to use this module.

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};

use futures_util::StreamExt;
use http::{HeaderValue, Method, StatusCode};
use rustify_http::testing::TestRequest as SyntheticRequest;
use rustify_http::{ResponseBody, ResponseHeaders, Service};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::task::JoinHandle;

use crate::{App, ServerConfig, ServerHandle};

/// A client that runs requests through the full app pipeline in-process.
pub struct TestClient<S> {
    app: App<S>,
}

impl<S> TestClient<S> {
    /// Wrap an app for in-process testing.
    pub fn new(app: App<S>) -> Self {
        Self { app }
    }

    /// Start a request for an arbitrary method.
    pub fn request(&self, method: Method, target: &str) -> TestRequestBuilder<'_, S> {
        TestRequestBuilder {
            client: self,
            method,
            target: target.to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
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
    client: &'a TestClient<S>,
    method: Method,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl<S> TestRequestBuilder<'_, S>
where
    S: Send + Sync + 'static,
{
    /// Add a request header.
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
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

    /// Run the request through the app and collect the response.
    pub async fn send(self) -> Result<TestResponse, TestClientError> {
        let mut request =
            SyntheticRequest::new(self.method, self.target).map_err(TestClientError::Request)?;
        for (name, value) in &self.headers {
            request = request
                .header(name, value)
                .map_err(TestClientError::Request)?;
        }
        let owner = request.body(self.body);
        let request = owner.request();
        let response = self.client.app.call(request).await;
        TestResponse::from_response(response).await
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
    async fn from_response(response: rustify_http::Response) -> Result<Self, TestClientError> {
        let status = response.status();
        let headers = response.headers().clone();
        let body = match response.into_body() {
            ResponseBody::Empty => Vec::new(),
            ResponseBody::Full(bytes) => bytes.to_vec(),
            ResponseBody::Stream(mut stream) => {
                let mut body = Vec::new();
                while let Some(chunk) = stream.next().await {
                    body.extend_from_slice(&chunk.map_err(TestClientError::Body)?);
                }
                body
            }
        };
        Ok(Self {
            status,
            headers,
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
}

/// A test-client error.
#[derive(Debug)]
pub enum TestClientError {
    /// The synthetic request could not be constructed.
    Request(rustify_http::testing::TestRequestError),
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
        let (server, handle) = app.bind("127.0.0.1:0", ServerConfig::default()).await?;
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
