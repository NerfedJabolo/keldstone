//! Signed JSON webhook delivery.

use hmac::{Hmac, Mac};
use http::header::{HeaderMap, HeaderName, HeaderValue};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::error::{NotifyError, NotifyResult};

type HmacSha256 = Hmac<Sha256>;

/// Sign a webhook body with HMAC-SHA256 and return lowercase hex.
pub fn sign_webhook(secret: &[u8], body: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key size");
    mac.update(body);
    let bytes = mac.finalize().into_bytes();
    hex_encode(&bytes)
}

/// Verify a webhook signature value (`sha256=<hex>` or bare hex).
pub fn verify_webhook_signature(secret: &[u8], body: &[u8], signature: &str) -> bool {
    let signature = signature.strip_prefix("sha256=").unwrap_or(signature);
    let expected = sign_webhook(secret, body);
    bool::from(signature.as_bytes().ct_eq(expected.as_bytes()))
}

/// A signed webhook sender.
#[derive(Clone)]
pub struct WebhookSender {
    client: Result<keldstone_http_client::HttpClient, keldstone_http_client::HttpClientError>,
    url: String,
    secret: Option<Vec<u8>>,
    headers: HeaderMap,
    timestamped: bool,
}

impl WebhookSender {
    /// Create a webhook sender.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            client: keldstone_http_client::HttpClient::builder().build(),
            url: url.into(),
            secret: None,
            headers: HeaderMap::new(),
            timestamped: false,
        }
    }

    /// Replace the outbound transport client (for shared SSRF, circuit-breaker,
    /// timeout, and trace policy).
    pub fn with_http_client(mut self, client: keldstone_http_client::HttpClient) -> Self {
        self.client = Ok(client);
        self
    }

    /// Sign timestamped webhook payloads (`{timestamp}.{body}`) and emit
    /// `x-keldstone-timestamp`.
    pub fn timestamped(mut self) -> Self {
        self.timestamped = true;
        self
    }

    /// Sign outgoing requests with a shared secret.
    pub fn with_secret(mut self, secret: impl Into<Vec<u8>>) -> Self {
        self.secret = Some(secret.into());
        self
    }

    /// Add a static request header.
    pub fn header(mut self, name: &str, value: &str) -> NotifyResult<Self> {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| NotifyError::new("invalid webhook header name"))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| NotifyError::new("invalid webhook header value"))?;
        self.headers.insert(name, value);
        Ok(self)
    }

    /// POST a JSON payload, signing the exact serialized body when configured.
    pub async fn send(&self, payload: &serde_json::Value) -> NotifyResult<()> {
        let body = serde_json::to_vec(payload)
            .map_err(|_| NotifyError::new("notification payload could not be serialized"))?;
        let client = self
            .client
            .as_ref()
            .map_err(|_| NotifyError::new("webhook client could not be created"))?;
        let mut request =
            client
                .post(&self.url)
                .header("content-type", "application/json")
                .map_err(|_| NotifyError::new("webhook request could not be built"))?
                .text_body(String::from_utf8(body.clone()).map_err(|_| {
                    NotifyError::new("notification payload could not be serialized")
                })?);
        for (name, value) in &self.headers {
            let value = value
                .to_str()
                .map_err(|_| NotifyError::new("invalid webhook header value"))?;
            request = request
                .header(name.as_str(), value)
                .map_err(|_| NotifyError::new("invalid webhook header"))?;
        }
        #[cfg(feature = "otel")]
        if !self
            .headers
            .contains_key(keldstone_trace::TRACEPARENT_HEADER)
            && let Some(trace) = keldstone_trace::TraceContext::current()
        {
            request = request
                .header(keldstone_trace::TRACEPARENT_HEADER, trace.traceparent())
                .map_err(|_| NotifyError::new("webhook request could not be built"))?;
            if let Some(tracestate) = trace.tracestate() {
                request = request
                    .header(keldstone_trace::TRACESTATE_HEADER, tracestate)
                    .map_err(|_| NotifyError::new("webhook request could not be built"))?;
            }
        }
        if let Some(secret) = &self.secret {
            if self.timestamped {
                let timestamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    .to_string();
                let signature = keldstone_webhook::timestamped_signature(secret, &timestamp, &body);
                request = request
                    .header("x-keldstone-timestamp", timestamp)
                    .map_err(|_| NotifyError::new("webhook request could not be built"))?
                    .header("x-keldstone-signature", format!("sha256={signature}"))
                    .map_err(|_| NotifyError::new("webhook request could not be built"))?;
            } else {
                let signature = sign_webhook(secret, &body);
                request = request
                    .header("x-keldstone-signature", format!("sha256={signature}"))
                    .map_err(|_| NotifyError::new("webhook request could not be built"))?;
            }
        }
        let response = request
            .send()
            .await
            .map_err(|error| NotifyError::new(error.to_string()))?;
        if !response.status().is_success() {
            return Err(NotifyError::new(format!(
                "webhook returned HTTP {}",
                response.status()
            )));
        }
        Ok(())
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}
