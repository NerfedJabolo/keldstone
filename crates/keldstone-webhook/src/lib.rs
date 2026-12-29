//! Inbound signed webhook verification.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hmac::{Hmac, Mac};
use keldstone::{
    Middleware, NextHttp, ProblemDetails, RequestContext, ResponseFuture, http::StatusCode,
};
use keldstone_clock::{Clock, SystemClock};
use sha2::Sha256;
use subtle::ConstantTimeEq;

type HmacSha256 = Hmac<Sha256>;

/// Verify a webhook signature (`sha256=<hex>` or bare hex) against the body.
pub fn verify_signature(secret: &[u8], body: &[u8], signature: &str) -> bool {
    verify_message(secret, body, signature)
}

/// Sign a timestamped webhook payload. The signed message is
/// `"{timestamp}.{body}"`; use this when timestamp replay protection is
/// enabled so a captured body/signature pair cannot be replayed with a fresh
/// timestamp.
pub fn timestamped_signature(secret: &[u8], timestamp: &str, body: &[u8]) -> String {
    let mut message = Vec::with_capacity(timestamp.len() + 1 + body.len());
    message.extend_from_slice(timestamp.as_bytes());
    message.push(b'.');
    message.extend_from_slice(body);
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key");
    mac.update(&message);
    hex(mac.finalize().into_bytes().as_slice())
}

/// Verify a signature over `{timestamp}.{body}`.
pub fn verify_timestamped_signature(
    secret: &[u8],
    timestamp: &str,
    body: &[u8],
    signature: &str,
) -> bool {
    let mut message = Vec::with_capacity(timestamp.len() + 1 + body.len());
    message.extend_from_slice(timestamp.as_bytes());
    message.push(b'.');
    message.extend_from_slice(body);
    verify_message(secret, &message, signature)
}

fn verify_message(secret: &[u8], message: &[u8], signature: &str) -> bool {
    let signature = normalize_signature(signature);
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return false;
    };
    mac.update(message);
    let expected = hex(mac.finalize().into_bytes().as_slice());
    bool::from(signature.as_bytes().ct_eq(expected.as_bytes()))
}

fn normalize_signature(signature: &str) -> String {
    let trimmed = signature.trim();
    trimmed
        .strip_prefix("sha256=")
        .unwrap_or(trimmed)
        .trim()
        .to_ascii_lowercase()
}

/// Marker extension inserted after successful verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedWebhook;

/// Middleware that verifies inbound webhook signatures.
pub struct WebhookVerifier {
    secret: Vec<u8>,
    header: String,
    timestamp_header: Option<String>,
    tolerance: Option<Duration>,
    seen: Arc<Mutex<ReplayCache>>,
    max_seen: usize,
    clock: Arc<dyn Clock>,
}

struct ReplayCache {
    entries: BTreeMap<String, Duration>,
    capacity: usize,
}

impl ReplayCache {
    fn new(capacity: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            capacity: capacity.max(1),
        }
    }

    fn insert(&mut self, key: String, now: Duration, retain_for: Duration) -> bool {
        self.entries
            .retain(|_, seen_at| now.saturating_sub(*seen_at) <= retain_for);
        if let Some(entry) = self.entries.get_mut(&key) {
            *entry = now;
            return true;
        }
        if self.entries.len() >= self.capacity
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, seen_at)| **seen_at)
                .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(key, now);
        false
    }
}

impl WebhookVerifier {
    /// Create a verifier using the standard `x-keldstone-signature` header.
    pub fn new(secret: impl Into<Vec<u8>>) -> Self {
        Self {
            secret: secret.into(),
            header: "x-keldstone-signature".to_owned(),
            timestamp_header: None,
            tolerance: None,
            seen: Arc::new(Mutex::new(ReplayCache::new(4096))),
            max_seen: 4096,
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Replace the clock used for timestamp validation and replay retention.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Select a different signature header.
    pub fn header(mut self, header: impl Into<String>) -> Self {
        self.header = header.into().to_ascii_lowercase();
        self
    }

    /// Require a Unix-seconds timestamp header and enable replay protection.
    pub fn timestamp_header(mut self, header: impl Into<String>) -> Self {
        self.timestamp_header = Some(header.into().to_ascii_lowercase());
        self
    }

    /// Set the accepted timestamp skew. Defaults to five minutes when a
    /// timestamp header is configured.
    pub fn tolerance(mut self, tolerance: Duration) -> Self {
        self.tolerance = Some(tolerance);
        self
    }

    /// Bound the in-memory replay cache. The default is 4096 entries.
    pub fn max_seen(mut self, capacity: usize) -> Self {
        self.max_seen = capacity.max(1);
        let entries = self
            .seen
            .lock()
            .map(|cache| cache.entries.clone())
            .unwrap_or_default();
        let mut cache = ReplayCache::new(self.max_seen);
        cache.entries = entries;
        if cache.entries.len() > cache.capacity {
            let excess = cache.entries.len() - cache.capacity;
            for _ in 0..excess {
                if let Some(oldest) = cache
                    .entries
                    .iter()
                    .min_by_key(|(_, seen_at)| **seen_at)
                    .map(|(key, _)| key.clone())
                {
                    cache.entries.remove(&oldest);
                }
            }
        }
        self.seen = Arc::new(Mutex::new(cache));
        self
    }

    fn verify<S>(&self, ctx: &RequestContext<'_, S>) -> Result<(), ProblemDetails> {
        let signature = ctx
            .headers()
            .get(&self.header)
            .and_then(|value| std::str::from_utf8(value).ok())
            .ok_or_else(|| unauthorized("missing webhook signature"))?;
        if let Some(header) = &self.timestamp_header {
            let timestamp = ctx
                .headers()
                .get(header)
                .and_then(|value| std::str::from_utf8(value).ok())
                .map(str::trim)
                .ok_or_else(|| unauthorized("missing or invalid webhook timestamp"))?;
            let timestamp_value = timestamp
                .parse::<u64>()
                .ok()
                .ok_or_else(|| unauthorized("missing or invalid webhook timestamp"))?;
            if !verify_timestamped_signature(&self.secret, timestamp, ctx.body(), signature) {
                return Err(unauthorized("invalid webhook signature"));
            }
            let now = self.clock.now_unix();
            let tolerance = self.tolerance.unwrap_or(Duration::from_secs(300)).as_secs();
            if now.abs_diff(timestamp_value) > tolerance {
                return Err(unauthorized(
                    "webhook timestamp is outside the allowed window",
                ));
            }
            let key = format!("{timestamp}:{}", normalize_signature(signature));
            let now_instant = self.clock.monotonic();
            let mut seen = self
                .seen
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if seen.insert(key, now_instant, Duration::from_secs(tolerance.max(60))) {
                return Err(unauthorized("webhook replay detected"));
            }
        } else if !verify_signature(&self.secret, ctx.body(), signature) {
            return Err(unauthorized("invalid webhook signature"));
        }
        Ok(())
    }
}

impl<S> Middleware<S> for WebhookVerifier
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        match self.verify(&ctx) {
            Ok(()) => {
                ctx.extensions_mut().insert(VerifiedWebhook);
                Box::pin(async move { next.run(ctx).await })
            }
            Err(problem) => {
                Box::pin(async move { keldstone::IntoResponse::into_response(problem) })
            }
        }
    }
}

fn unauthorized(detail: &'static str) -> ProblemDetails {
    ProblemDetails::new(StatusCode::UNAUTHORIZED, "Unauthorized").with_detail(detail)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(char::from(DIGITS[(byte >> 4) as usize]));
        output.push(char::from(DIGITS[(byte & 0x0f) as usize]));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_round_trip_and_reject_tampering() {
        let secret = b"shared-secret";
        let body = b"{\"event\":\"created\"}";
        let mut mac = HmacSha256::new_from_slice(secret).unwrap();
        mac.update(body);
        let signature = hex(mac.finalize().into_bytes().as_slice());
        assert!(verify_signature(secret, body, &signature));
        assert!(verify_signature(
            secret,
            body,
            &format!("sha256={signature}")
        ));
        assert!(!verify_signature(
            secret,
            b"{\"event\":\"other\"}",
            &signature
        ));
        assert!(!verify_signature(b"wrong", body, &signature));
    }

    #[test]
    fn timestamp_is_bound_to_the_signature() {
        let secret = b"shared-secret";
        let body = b"{\"event\":\"created\"}";
        let signature = timestamped_signature(secret, "1700000000", body);
        assert!(verify_timestamped_signature(
            secret,
            "1700000000",
            body,
            &format!("sha256={signature}")
        ));
        assert!(!verify_timestamped_signature(
            secret,
            "1700000001",
            body,
            &signature
        ));
        assert!(!verify_timestamped_signature(
            secret,
            "1700000000",
            b"{\"event\":\"other\"}",
            &signature
        ));
    }

    #[test]
    fn replay_cache_is_bounded() {
        let mut cache = ReplayCache::new(2);
        let now = Duration::ZERO;
        assert!(!cache.insert("a".to_owned(), now, Duration::from_secs(300)));
        assert!(!cache.insert("b".to_owned(), now, Duration::from_secs(300)));
        assert!(!cache.insert("c".to_owned(), now, Duration::from_secs(300)));
        assert_eq!(cache.entries.len(), 2);
        assert!(cache.insert("c".to_owned(), now, Duration::from_secs(300)));
        let mut full = ReplayCache::new(1);
        assert!(!full.insert("a".to_owned(), now, Duration::from_secs(300)));
        assert!(full.insert("a".to_owned(), now, Duration::from_secs(300)));
    }

    #[test]
    fn signature_formatting_does_not_create_distinct_replay_keys() {
        assert_eq!(normalize_signature("  sha256=ABCDEF  "), "abcdef");
        assert_eq!(normalize_signature("abcdef"), "abcdef");
    }
}
