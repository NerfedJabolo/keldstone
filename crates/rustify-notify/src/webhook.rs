//! Signed JSON webhook delivery.

use hmac::{Hmac, Mac};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use sha2::Sha256;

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
    constant_time_eq(signature.as_bytes(), expected.as_bytes())
}

/// A signed webhook sender.
#[derive(Clone)]
pub struct WebhookSender {
    client: reqwest::Client,
    url: String,
    secret: Option<Vec<u8>>,
    headers: HeaderMap,
}

impl WebhookSender {
    /// Create a webhook sender.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: url.into(),
            secret: None,
            headers: HeaderMap::new(),
        }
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
        let mut request = self
            .client
            .post(&self.url)
            .headers(self.headers.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.clone());
        if let Some(secret) = &self.secret {
            let signature = sign_webhook(secret, &body);
            request = request.header("x-rustify-signature", format!("sha256={signature}"));
        }
        let response = request
            .send()
            .await
            .map_err(|_| NotifyError::new("webhook request failed"))?;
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

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}
