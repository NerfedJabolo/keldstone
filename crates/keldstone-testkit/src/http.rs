//! Explicit scripted HTTP upstream for tests.
//!
//! Keldstone does not own the application's outbound HTTP client, so this is an
//! intentional base-URL target rather than transparent interception.

use std::collections::VecDeque;
use std::future::ready;
use std::sync::{Arc, Mutex};

use keldstone::http::{HeaderName, HeaderValue, StatusCode};
use keldstone::testing::TestServer;
use keldstone::{App, RawCtx, Response};

/// A scripted upstream response.
#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: StatusCode,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl MockResponse {
    /// Create a response with the given status and an empty body.
    pub fn new(status: StatusCode) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// Add a response header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Set a text body and content type.
    pub fn text(mut self, body: impl Into<String>) -> Self {
        self.body = body.into().into_bytes();
        self.headers.push((
            "content-type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        ));
        self
    }

    /// Set a JSON body and content type.
    pub fn json(mut self, body: impl Into<String>) -> Self {
        self.body = body.into().into_bytes();
        self.headers
            .push(("content-type".to_owned(), "application/json".to_owned()));
        self
    }
}

/// A request observed by the mock upstream.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub target: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// A running local HTTP server that records requests and serves scripted
/// responses in FIFO order.
pub struct MockUpstream {
    server: TestServer,
    responses: Arc<Mutex<VecDeque<MockResponse>>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl MockUpstream {
    /// Start a mock upstream on an ephemeral loopback port.
    pub async fn start() -> std::io::Result<Self> {
        let responses = Arc::new(Mutex::new(VecDeque::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let fallback_responses = Arc::clone(&responses);
        let fallback_requests = Arc::clone(&requests);
        let app = App::new(()).fallback(move |ctx: RawCtx<()>| {
            let scripted = {
                let record = RecordedRequest {
                    method: ctx.request.method.to_string(),
                    target: ctx.request.target.clone(),
                    path: ctx.request.path.clone(),
                    query: ctx.request.query.clone(),
                    headers: ctx
                        .request
                        .headers
                        .iter()
                        .filter_map(|(name, value)| {
                            Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
                        })
                        .collect(),
                    body: ctx.request.body.clone(),
                };
                if let Ok(mut requests) = fallback_requests.lock() {
                    requests.push(record);
                }
                fallback_responses
                    .lock()
                    .ok()
                    .and_then(|mut responses| responses.pop_front())
                    .unwrap_or_else(|| {
                        MockResponse::new(StatusCode::SERVICE_UNAVAILABLE)
                            .text("no scripted mock response")
                    })
            };
            let mut response = Response::new(scripted.status, scripted.body);
            for (name, value) in scripted.headers {
                if let (Ok(name), Ok(value)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_str(&value),
                ) {
                    response.headers_mut().insert(name, value);
                }
            }
            ready(response)
        });
        let server = TestServer::start(app).await?;
        Ok(Self {
            server,
            responses,
            requests,
        })
    }

    /// Base URL to hand to an application HTTP client.
    pub fn base_url(&self) -> &str {
        self.server.base_url()
    }

    /// Queue one response for the next request.
    pub fn queue(&self, response: MockResponse) {
        if let Ok(mut responses) = self.responses.lock() {
            responses.push_back(response);
        }
    }

    /// Snapshot of requests received so far.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .map(|requests| requests.clone())
            .unwrap_or_default()
    }

    /// Gracefully stop the server.
    pub async fn shutdown(self) -> std::io::Result<()> {
        self.server.shutdown().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn records_requests_and_serves_scripted_responses() {
        let upstream = MockUpstream::start().await.unwrap();
        upstream.queue(MockResponse::new(StatusCode::CREATED).json("{\"ok\":true}"));
        let address = upstream.base_url().trim_start_matches("http://");
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(
                b"POST /hello?tenant=acme HTTP/1.1\r\nHost: test\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
            )
            .await
            .unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.starts_with("HTTP/1.1 201"), "{text}");
        assert!(text.contains("content-type: application/json"), "{text}");
        assert!(text.ends_with("{\"ok\":true}"), "{text}");
        let requests = upstream.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/hello");
        assert_eq!(requests[0].query.as_deref(), Some("tenant=acme"));
        assert_eq!(requests[0].body, b"hello");
        upstream.shutdown().await.unwrap();
    }
}
