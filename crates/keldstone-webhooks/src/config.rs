//! Webhook dispatcher configuration.

use std::time::Duration;

use keldstone_http_client::UrlPolicy;

/// Default job queue used for deliveries.
pub const DEFAULT_QUEUE: &str = "webhooks";

pub(crate) const USER_AGENT: &str = concat!("keldstone-webhooks/", env!("CARGO_PKG_VERSION"));

const DEFAULT_MAX_RESPONSE_BYTES: usize = 64 * 1024;
const DEFAULT_MAX_PAYLOAD_BYTES: usize = 64 * 1024;
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAX_ATTEMPTS: u32 = 5;
const DEFAULT_RETRY_BACKOFF: Duration = Duration::from_secs(30);
const DEFAULT_MAX_CONSECUTIVE_FAILURES: u32 = 10;
const DEFAULT_SECRET_GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Configuration for endpoint delivery and retry behavior.
///
/// Defaults are conservative: public-only SSRF policy, bounded response
/// bodies, five job attempts, and automatic disabling after ten consecutive
/// failed attempts. Values are normalized to at least one attempt, one byte,
/// and a 1 ms timeout when a dispatcher is built.
#[derive(Debug, Clone)]
pub struct WebhookConfig {
    /// Outbound URL policy. Defaults to
    /// [`keldstone_http_client::UrlPolicy::public_only`].
    pub url_policy: UrlPolicy,
    /// Maximum buffered response body in bytes. A receiver that exceeds this
    /// limit (even with a success status) fails the attempt.
    pub max_response_bytes: usize,
    /// Per-request timeout for one delivery attempt.
    pub request_timeout: Duration,
    /// TCP connect timeout for one delivery attempt.
    pub connect_timeout: Duration,
    /// Maximum job attempts before a delivery is dead-lettered.
    pub max_attempts: u32,
    /// Base delay for the jobs backend's exponential retry backoff.
    pub retry_backoff: Duration,
    /// Consecutive failed attempts after which an active endpoint is disabled.
    pub max_consecutive_failures: u32,
    /// Maximum serialized event payload size accepted by `dispatch`.
    pub max_payload_bytes: usize,
    /// How long the previous signing secret remains usable after rotation.
    /// Zero retires the previous secret immediately.
    pub secret_grace: Duration,
    /// Job queue name used for delivery jobs.
    pub queue: String,
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            url_policy: UrlPolicy::public_only(),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            request_timeout: DEFAULT_REQUEST_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry_backoff: DEFAULT_RETRY_BACKOFF,
            max_consecutive_failures: DEFAULT_MAX_CONSECUTIVE_FAILURES,
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
            secret_grace: DEFAULT_SECRET_GRACE,
            queue: DEFAULT_QUEUE.to_owned(),
        }
    }
}

impl WebhookConfig {
    /// Create a default configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the outbound URL policy.
    pub fn url_policy(mut self, policy: UrlPolicy) -> Self {
        self.url_policy = policy;
        self
    }

    /// Explicitly allow one host in the outbound URL policy, for example a
    /// loopback receiver in tests or a trusted internal service.
    pub fn allow_host(mut self, host: impl Into<String>) -> Self {
        self.url_policy = self.url_policy.allow_host(host);
        self
    }

    /// Bound buffered response bodies.
    pub fn max_response_bytes(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes.max(1);
        self
    }

    /// Set the per-request timeout.
    pub fn request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Set the TCP connect timeout.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Set the maximum number of job attempts.
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = attempts.max(1);
        self
    }

    /// Set the base retry backoff.
    pub fn retry_backoff(mut self, backoff: Duration) -> Self {
        self.retry_backoff = backoff;
        self
    }

    /// Set the consecutive-failure auto-disable threshold.
    pub fn max_consecutive_failures(mut self, failures: u32) -> Self {
        self.max_consecutive_failures = failures.max(1);
        self
    }

    /// Bound serialized event payloads.
    pub fn max_payload_bytes(mut self, bytes: usize) -> Self {
        self.max_payload_bytes = bytes.max(1);
        self
    }

    /// Set the previous-secret grace period.
    pub fn secret_grace(mut self, grace: Duration) -> Self {
        self.secret_grace = grace;
        self
    }

    /// Set the job queue name.
    pub fn queue(mut self, queue: impl Into<String>) -> Self {
        self.queue = queue.into();
        self
    }

    pub(crate) fn normalized(mut self) -> Self {
        self.max_response_bytes = self.max_response_bytes.max(1);
        self.max_payload_bytes = self.max_payload_bytes.max(1);
        self.max_attempts = self.max_attempts.max(1);
        self.max_consecutive_failures = self.max_consecutive_failures.max(1);
        self.request_timeout = self.request_timeout.max(Duration::from_millis(1));
        self.connect_timeout = self.connect_timeout.max(Duration::from_millis(1));
        self
    }
}
