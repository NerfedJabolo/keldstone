//! Generic JSON-over-HTTP mail transport for provider adapters and tests.

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use crate::error::{MailError, MailResult};
use crate::message::Message;
use crate::transport::{MailTransport, MailTransportFuture};

/// A generic HTTP transport that POSTs the serialized message as JSON.
#[derive(Clone)]
pub struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: HeaderMap,
}

impl HttpTransport {
    /// Create a transport targeting a URL.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: url.into(),
            headers: HeaderMap::new(),
        }
    }

    /// Add a static request header.
    pub fn header(mut self, name: &str, value: &str) -> MailResult<Self> {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| MailError::new("invalid HTTP mail header name"))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| MailError::new("invalid HTTP mail header value"))?;
        self.headers.insert(name, value);
        Ok(self)
    }

    /// Add an authorization bearer token.
    pub fn bearer(mut self, token: impl Into<String>) -> MailResult<Self> {
        let value = format!("Bearer {}", token.into());
        let value = HeaderValue::from_str(&value)
            .map_err(|_| MailError::new("invalid HTTP authorization header"))?;
        self.headers.insert(reqwest::header::AUTHORIZATION, value);
        Ok(self)
    }
}

impl MailTransport for HttpTransport {
    fn send<'a>(&'a self, message: &'a Message) -> MailTransportFuture<'a> {
        Box::pin(async move {
            let response = self
                .client
                .post(&self.url)
                .headers(self.headers.clone())
                .json(message)
                .send()
                .await
                .map_err(|_| MailError::new("HTTP mail provider request failed"))?;
            if !response.status().is_success() {
                return Err(MailError::new(format!(
                    "HTTP mail provider returned {}",
                    response.status()
                )));
            }
            Ok(())
        })
    }
}
