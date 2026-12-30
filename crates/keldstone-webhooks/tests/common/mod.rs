//! Local scripted upstream support for webhook integration tests.
//!
//! Keeping this helper inside the test crate avoids a dev-dependency cycle
//! between webhooks, testkit, stack, and panel.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::future::ready;
use std::sync::{Arc, Mutex};

use keldstone::http::{HeaderName, HeaderValue, StatusCode};
use keldstone::testing::TestServer;
use keldstone::{App, RawCtx, Response};

#[derive(Debug, Clone)]
pub struct MockResponse {
    pub status: StatusCode,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl MockResponse {
    pub fn new(status: StatusCode) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn text(mut self, body: impl Into<String>) -> Self {
        self.body = body.into().into_bytes();
        self.headers.push((
            "content-type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        ));
        self
    }
}

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub method: String,
    pub target: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub struct MockUpstream {
    server: TestServer,
    responses: Arc<Mutex<VecDeque<MockResponse>>>,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl MockUpstream {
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

    pub fn base_url(&self) -> &str {
        self.server.base_url()
    }

    pub fn queue(&self, response: MockResponse) {
        if let Ok(mut responses) = self.responses.lock() {
            responses.push_back(response);
        }
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .map(|requests| requests.clone())
            .unwrap_or_default()
    }

    pub async fn shutdown(self) -> std::io::Result<()> {
        self.server.shutdown().await
    }
}
