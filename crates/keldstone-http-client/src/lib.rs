//! Optional outbound HTTP client for service-to-service calls.

#[cfg(feature = "resilience")]
use std::collections::HashMap;
use std::fmt;
#[cfg(feature = "resilience")]
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(feature = "resilience")]
use std::time::Instant;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode, Url};
use serde::Serialize;
use serde::de::DeserializeOwned;

const DEFAULT_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Outbound HTTP failure. `Display` never includes request headers, bodies, or
/// full URLs that could contain secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpClientError {
    /// A URL or base path was invalid.
    InvalidUrl,
    /// A request header name or value was invalid.
    InvalidHeader,
    /// The URL was rejected by the configured SSRF policy.
    BlockedUrl,
    /// The per-origin circuit breaker is open.
    CircuitOpen,
    /// The transport failed before a response was available.
    Transport,
    /// The request timed out.
    Timeout,
    /// The response exceeded the configured body limit.
    BodyTooLarge { limit: usize },
    /// A JSON body could not be encoded.
    Encode,
    /// A JSON response could not be decoded.
    Decode,
    /// An HTTP error status was requested explicitly.
    Status(StatusCode),
}

impl fmt::Display for HttpClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl => formatter.write_str("outbound request URL is invalid"),
            Self::InvalidHeader => formatter.write_str("outbound request header is invalid"),
            Self::BlockedUrl => formatter.write_str("outbound request URL is blocked by policy"),
            Self::CircuitOpen => formatter.write_str("outbound circuit breaker is open"),
            Self::Transport => formatter.write_str("outbound request failed"),
            Self::Timeout => formatter.write_str("outbound request timed out"),
            Self::BodyTooLarge { limit } => {
                write!(
                    formatter,
                    "outbound response exceeded the {limit}-byte limit"
                )
            }
            Self::Encode => formatter.write_str("outbound request body could not be encoded"),
            Self::Decode => formatter.write_str("outbound response body could not be decoded"),
            Self::Status(status) => write!(formatter, "outbound request returned {status}"),
        }
    }
}

impl std::error::Error for HttpClientError {}

/// Retry configuration. Retries are opt-in and only apply to idempotent
/// methods unless a request explicitly marks itself idempotent.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    max_attempts: u32,
    base_delay: Duration,
    max_delay: Duration,
    retry_statuses: Vec<StatusCode>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(2),
            retry_statuses: vec![
                StatusCode::REQUEST_TIMEOUT,
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::INTERNAL_SERVER_ERROR,
                StatusCode::BAD_GATEWAY,
                StatusCode::SERVICE_UNAVAILABLE,
                StatusCode::GATEWAY_TIMEOUT,
            ],
        }
    }
}

impl RetryPolicy {
    /// Disable retries.
    pub fn none() -> Self {
        Self::default()
    }

    /// Three attempts with bounded exponential backoff.
    pub fn standard() -> Self {
        Self {
            max_attempts: 3,
            ..Self::default()
        }
    }

    /// Set the maximum total attempts.
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = attempts.max(1);
        self
    }

    /// Set the base delay and maximum delay for exponential backoff.
    pub fn backoff(mut self, base: Duration, max: Duration) -> Self {
        self.base_delay = base;
        self.max_delay = max.max(base);
        self
    }

    /// Replace the retryable HTTP status set.
    pub fn retry_statuses(mut self, statuses: impl IntoIterator<Item = StatusCode>) -> Self {
        self.retry_statuses = statuses.into_iter().collect();
        self
    }
}

/// Explicit outbound URL allow/deny policy.
#[cfg(feature = "ssrf")]
#[derive(Debug, Clone, Default)]
pub struct UrlPolicy {
    allow_hosts: Vec<String>,
    allow_private: bool,
}

#[cfg(feature = "ssrf")]
impl UrlPolicy {
    /// Block loopback, private, link-local, multicast, and metadata addresses.
    pub fn public_only() -> Self {
        Self::default()
    }

    /// Permit one host regardless of its resolved addresses.
    pub fn allow_host(mut self, host: impl Into<String>) -> Self {
        self.allow_hosts.push(host.into().to_ascii_lowercase());
        self
    }

    /// Disable private-address blocking (use only with trusted URLs).
    pub fn allow_private(mut self) -> Self {
        self.allow_private = true;
        self
    }

    async fn validate(&self, url: &Url) -> Result<(), HttpClientError> {
        use std::net::IpAddr;

        if !matches!(url.scheme(), "http" | "https") {
            return Err(HttpClientError::BlockedUrl);
        }
        if self.allow_private {
            return Ok(());
        }
        let host = url.host_str().ok_or(HttpClientError::BlockedUrl)?;
        if self
            .allow_hosts
            .iter()
            .any(|allowed| allowed == &host.to_ascii_lowercase())
        {
            return Ok(());
        }
        let port = url.port_or_known_default().unwrap_or(80);
        let addresses = if let Ok(ip) = host.parse::<IpAddr>() {
            vec![ip]
        } else {
            tokio::net::lookup_host((host, port))
                .await
                .map_err(|_| HttpClientError::Transport)?
                .map(|address| address.ip())
                .collect::<Vec<_>>()
        };
        if addresses.is_empty() || addresses.iter().any(is_blocked_ip) {
            return Err(HttpClientError::BlockedUrl);
        }
        Ok(())
    }
}

#[cfg(feature = "ssrf")]
fn is_blocked_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_multicast()
                || ip.octets()[0] == 100 && (ip.octets()[1] & 0xc0) == 64
        }
        std::net::IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.segments()[0] & 0xffc0 == 0xfe80
                || ip.segments()[0] & 0xfe00 == 0xfc00
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|ip| is_blocked_ip(&std::net::IpAddr::V4(ip)))
        }
    }
}

/// Per-origin circuit-breaker settings.
#[cfg(feature = "resilience")]
#[derive(Debug, Clone)]
pub struct CircuitBreakerPolicy {
    failure_threshold: u32,
    reset_timeout: Duration,
}

#[cfg(feature = "resilience")]
impl CircuitBreakerPolicy {
    /// Open after `failure_threshold` failures for `reset_timeout`.
    pub fn new(failure_threshold: u32, reset_timeout: Duration) -> Self {
        Self {
            failure_threshold: failure_threshold.max(1),
            reset_timeout,
        }
    }
}

#[cfg(feature = "resilience")]
struct CircuitBreaker {
    policy: CircuitBreakerPolicy,
    states: Mutex<HashMap<String, CircuitState>>,
}

#[cfg(feature = "resilience")]
#[derive(Default)]
struct CircuitState {
    failures: u32,
    opened_until: Option<Instant>,
}

#[cfg(feature = "resilience")]
impl CircuitBreaker {
    fn new(policy: CircuitBreakerPolicy) -> Self {
        Self {
            policy,
            states: Mutex::new(HashMap::new()),
        }
    }

    fn allow(&self, origin: &str) -> bool {
        let Ok(states) = self.states.lock() else {
            return true;
        };
        let Some(state) = states.get(origin) else {
            return true;
        };
        state
            .opened_until
            .is_none_or(|until| Instant::now() >= until)
    }

    fn success(&self, origin: &str) {
        if let Ok(mut states) = self.states.lock() {
            states.remove(origin);
        }
    }

    fn failure(&self, origin: &str) {
        if let Ok(mut states) = self.states.lock() {
            let state = states.entry(origin.to_owned()).or_default();
            state.failures = state.failures.saturating_add(1);
            if state.failures >= self.policy.failure_threshold {
                state.opened_until = Some(Instant::now() + self.policy.reset_timeout);
            }
        }
    }
}

/// Builder for [`HttpClient`].
pub struct HttpClientBuilder {
    base_url: Option<Url>,
    default_headers: HeaderMap,
    timeout: Duration,
    max_response_bytes: usize,
    retry: RetryPolicy,
    user_agent: Option<String>,
    connect_timeout: Option<Duration>,
    #[cfg(feature = "ssrf")]
    url_policy: Option<UrlPolicy>,
    #[cfg(feature = "resilience")]
    circuit_breaker: Option<CircuitBreakerPolicy>,
}

impl Default for HttpClientBuilder {
    fn default() -> Self {
        Self {
            base_url: None,
            default_headers: HeaderMap::new(),
            timeout: DEFAULT_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            retry: RetryPolicy::default(),
            user_agent: None,
            connect_timeout: None,
            #[cfg(feature = "ssrf")]
            url_policy: None,
            #[cfg(feature = "resilience")]
            circuit_breaker: None,
        }
    }
}

impl HttpClientBuilder {
    /// Set a base URL for relative request paths.
    pub fn base_url(mut self, base_url: impl AsRef<str>) -> Result<Self, HttpClientError> {
        let mut url = Url::parse(base_url.as_ref()).map_err(|_| HttpClientError::InvalidUrl)?;
        if !url.path().ends_with('/') {
            let path = format!("{}/", url.path());
            url.set_path(&path);
        }
        self.base_url = Some(url);
        Ok(self)
    }

    /// Set the default per-request timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Set the TCP connect timeout.
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = Some(timeout);
        self
    }

    /// Bound buffered response bodies.
    pub fn max_response_bytes(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes.max(1);
        self
    }

    /// Configure retry behavior.
    pub fn retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Set a default header.
    pub fn default_header(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, HttpClientError> {
        let name = HeaderName::from_bytes(name.into().as_bytes())
            .map_err(|_| HttpClientError::InvalidHeader)?;
        let value =
            HeaderValue::from_str(&value.into()).map_err(|_| HttpClientError::InvalidHeader)?;
        self.default_headers.insert(name, value);
        Ok(self)
    }

    /// Set the default user-agent header.
    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    /// Reject outbound URLs according to an SSRF policy.
    #[cfg(feature = "ssrf")]
    pub fn url_policy(mut self, policy: UrlPolicy) -> Self {
        self.url_policy = Some(policy);
        self
    }

    /// Add a per-origin circuit breaker.
    #[cfg(feature = "resilience")]
    pub fn circuit_breaker(mut self, policy: CircuitBreakerPolicy) -> Self {
        self.circuit_breaker = Some(policy);
        self
    }

    /// Build the client.
    pub fn build(self) -> Result<HttpClient, HttpClientError> {
        let mut builder = reqwest::Client::builder();
        if let Some(timeout) = self.connect_timeout {
            builder = builder.connect_timeout(timeout);
        }
        if let Some(user_agent) = &self.user_agent {
            builder = builder.user_agent(user_agent);
        }
        #[cfg(feature = "ssrf")]
        if self.url_policy.is_some() {
            builder = builder.redirect(reqwest::redirect::Policy::none());
        }
        let client = builder.build().map_err(|_| HttpClientError::Transport)?;
        Ok(HttpClient {
            client,
            base_url: self.base_url,
            default_headers: self.default_headers,
            timeout: self.timeout,
            max_response_bytes: self.max_response_bytes,
            retry: self.retry,
            #[cfg(feature = "ssrf")]
            url_policy: self.url_policy,
            #[cfg(feature = "resilience")]
            circuit_breaker: self
                .circuit_breaker
                .map(|policy| Arc::new(CircuitBreaker::new(policy))),
        })
    }
}

/// Buffered HTTP response.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl HttpResponse {
    /// Response status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// Response headers.
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// Buffered body.
    pub fn bytes(&self) -> &[u8] {
        &self.body
    }

    /// Decode a UTF-8 body.
    pub fn text(&self) -> Result<&str, HttpClientError> {
        std::str::from_utf8(&self.body).map_err(|_| HttpClientError::Decode)
    }

    /// Decode a JSON body.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, HttpClientError> {
        serde_json::from_slice(&self.body).map_err(|_| HttpClientError::Decode)
    }

    /// Turn a non-success status into an error.
    pub fn error_for_status(self) -> Result<Self, HttpClientError> {
        if self.status.is_success() {
            Ok(self)
        } else {
            Err(HttpClientError::Status(self.status))
        }
    }
}

/// Outbound HTTP client.
#[derive(Clone)]
pub struct HttpClient {
    client: reqwest::Client,
    base_url: Option<Url>,
    default_headers: HeaderMap,
    timeout: Duration,
    max_response_bytes: usize,
    retry: RetryPolicy,
    #[cfg(feature = "ssrf")]
    url_policy: Option<UrlPolicy>,
    #[cfg(feature = "resilience")]
    circuit_breaker: Option<Arc<CircuitBreaker>>,
}

impl HttpClient {
    /// Start a client builder.
    pub fn builder() -> HttpClientBuilder {
        HttpClientBuilder::default()
    }

    /// Start a GET request.
    pub fn get(&self, path: impl Into<String>) -> RequestBuilder<'_> {
        self.request(Method::GET, path)
    }

    /// Start a POST request.
    pub fn post(&self, path: impl Into<String>) -> RequestBuilder<'_> {
        self.request(Method::POST, path)
    }

    /// Start a request with an arbitrary method.
    pub fn request(&self, method: Method, path: impl Into<String>) -> RequestBuilder<'_> {
        RequestBuilder {
            client: self,
            method,
            path: path.into(),
            headers: HeaderMap::new(),
            query: Vec::new(),
            body: None,
            timeout: None,
            idempotent: None,
            request_id: None,
        }
    }

    fn url(&self, path: &str) -> Result<Url, HttpClientError> {
        let parsed = Url::parse(path);
        match (parsed, &self.base_url) {
            (Ok(url), _) => Ok(url),
            (Err(_), Some(base)) => base.join(path).map_err(|_| HttpClientError::InvalidUrl),
            (Err(_), None) => Err(HttpClientError::InvalidUrl),
        }
    }
}

/// Per-request builder.
pub struct RequestBuilder<'a> {
    client: &'a HttpClient,
    method: Method,
    path: String,
    headers: HeaderMap,
    query: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    timeout: Option<Duration>,
    idempotent: Option<bool>,
    request_id: Option<String>,
}

impl<'a> RequestBuilder<'a> {
    /// Add one header.
    pub fn header(
        mut self,
        name: impl AsRef<str>,
        value: impl AsRef<str>,
    ) -> Result<Self, HttpClientError> {
        let name = HeaderName::from_bytes(name.as_ref().as_bytes())
            .map_err(|_| HttpClientError::InvalidHeader)?;
        let value =
            HeaderValue::from_str(value.as_ref()).map_err(|_| HttpClientError::InvalidHeader)?;
        self.headers.insert(name, value);
        Ok(self)
    }

    /// Add a bearer authorization header.
    pub fn bearer_auth(mut self, token: impl AsRef<str>) -> Result<Self, HttpClientError> {
        let mut value = HeaderValue::from_str(&format!("Bearer {}", token.as_ref()))
            .map_err(|_| HttpClientError::InvalidHeader)?;
        value.set_sensitive(true);
        self.headers.insert(reqwest::header::AUTHORIZATION, value);
        Ok(self)
    }

    /// Add one query parameter.
    pub fn query(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.push((name.into(), value.into()));
        self
    }

    /// Send a JSON body.
    pub fn json<T: Serialize>(mut self, value: &T) -> Result<Self, HttpClientError> {
        self.body = Some(serde_json::to_vec(value).map_err(|_| HttpClientError::Encode)?);
        self.headers.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        Ok(self)
    }

    /// Send a UTF-8 text body.
    pub fn text_body(mut self, value: impl Into<String>) -> Self {
        self.body = Some(value.into().into_bytes());
        self
    }

    /// Override the request timeout.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Mark whether this request may be retried. GET/HEAD/OPTIONS/PUT/DELETE
    /// are idempotent by default; POST/PATCH require this explicit opt-in.
    pub fn idempotent(mut self, idempotent: bool) -> Self {
        self.idempotent = Some(idempotent);
        self
    }

    /// Add an `x-request-id` header.
    pub fn request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    /// Execute the request, applying bounded retries when configured.
    pub async fn send(self) -> Result<HttpResponse, HttpClientError> {
        let url = self.client.url(&self.path)?;
        #[cfg(feature = "ssrf")]
        if let Some(policy) = &self.client.url_policy {
            policy.validate(&url).await?;
        }
        #[cfg(feature = "resilience")]
        let origin = url.origin().ascii_serialization();
        let idempotent = self.idempotent.unwrap_or({
            matches!(
                self.method,
                Method::GET | Method::HEAD | Method::OPTIONS | Method::PUT | Method::DELETE
            )
        });
        let attempts = if idempotent {
            self.client.retry.max_attempts
        } else {
            1
        };
        #[cfg(feature = "otel")]
        let injected_trace = (!self
            .headers
            .contains_key(keldstone_trace::TRACEPARENT_HEADER)
            && !self
                .client
                .default_headers
                .contains_key(keldstone_trace::TRACEPARENT_HEADER))
        .then(keldstone_trace::TraceContext::current)
        .flatten();
        for attempt in 1..=attempts {
            #[cfg(feature = "resilience")]
            if let Some(breaker) = &self.client.circuit_breaker
                && !breaker.allow(&origin)
            {
                return Err(HttpClientError::CircuitOpen);
            }
            let mut request = self.client.client.request(self.method.clone(), url.clone());
            for (name, value) in &self.client.default_headers {
                request = request.header(name, value);
            }
            for (name, value) in &self.headers {
                request = request.header(name, value);
            }
            if let Some(request_id) = &self.request_id {
                request = request.header("x-request-id", request_id);
            }
            #[cfg(feature = "otel")]
            if let Some(context) = &injected_trace {
                request =
                    request.header(keldstone_trace::TRACEPARENT_HEADER, context.traceparent());
                if let Some(tracestate) = context.tracestate() {
                    request = request.header(keldstone_trace::TRACESTATE_HEADER, tracestate);
                }
            }
            for (name, value) in &self.query {
                request = request.query(&[(name, value)]);
            }
            if let Some(body) = &self.body {
                request = request.body(body.clone());
            }
            request = request.timeout(self.timeout.unwrap_or(self.client.timeout));
            #[cfg(feature = "tracing")]
            let span = tracing::info_span!(
                "http.client.request",
                method = %self.method,
                path = url.path(),
                attempt
            );
            let result = {
                #[cfg(feature = "tracing")]
                {
                    use tracing::Instrument;
                    request.send().instrument(span).await
                }
                #[cfg(not(feature = "tracing"))]
                {
                    request.send().await
                }
            };
            match result {
                Ok(response) => {
                    let status = response.status();
                    #[cfg(feature = "resilience")]
                    if let Some(breaker) = &self.client.circuit_breaker {
                        if status.is_server_error() {
                            breaker.failure(&origin);
                        } else {
                            breaker.success(&origin);
                        }
                    }
                    if self.client.retry.retry_statuses.contains(&status) && attempt < attempts {
                        let retry_after = response
                            .headers()
                            .get(reqwest::header::RETRY_AFTER)
                            .and_then(|value| value.to_str().ok())
                            .and_then(|value| value.trim().parse::<u64>().ok())
                            .map(Duration::from_secs)
                            .map(|delay| delay.min(self.client.retry.max_delay));
                        let delay = retry_after
                            .unwrap_or_else(|| exponential_backoff(&self.client.retry, attempt));
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    let headers = response.headers().clone();
                    let body = read_limited(response, self.client.max_response_bytes).await?;
                    return Ok(HttpResponse {
                        status,
                        headers,
                        body,
                    });
                }
                Err(error) if error.is_timeout() => {
                    #[cfg(feature = "resilience")]
                    if let Some(breaker) = &self.client.circuit_breaker {
                        breaker.failure(&origin);
                    }
                    if attempt < attempts {
                        tokio::time::sleep(exponential_backoff(&self.client.retry, attempt)).await;
                        continue;
                    }
                    return Err(HttpClientError::Timeout);
                }
                Err(_) => {
                    #[cfg(feature = "resilience")]
                    if let Some(breaker) = &self.client.circuit_breaker {
                        breaker.failure(&origin);
                    }
                    if attempt < attempts {
                        tokio::time::sleep(exponential_backoff(&self.client.retry, attempt)).await;
                        continue;
                    }
                    return Err(HttpClientError::Transport);
                }
            }
        }
        Err(HttpClientError::Transport)
    }
}

fn exponential_backoff(policy: &RetryPolicy, attempt: u32) -> Duration {
    let multiplier = 1_u32
        .checked_shl(attempt.saturating_sub(1))
        .unwrap_or(u32::MAX);
    let ceiling = policy
        .base_delay
        .saturating_mul(multiplier)
        .min(policy.max_delay);
    let ceiling_nanos = ceiling.as_nanos().min(u128::from(u64::MAX));
    if ceiling_nanos == 0 {
        return Duration::ZERO;
    }
    // Full jitter avoids synchronized retry storms without adding a random
    // number dependency to this optional client crate.
    let entropy = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
        ^ u128::from(attempt).saturating_mul(0x9e37_79b9_7f4a_7c15);
    Duration::from_nanos((entropy % (ceiling_nanos + 1)) as u64)
}

async fn read_limited(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, HttpClientError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(HttpClientError::BodyTooLarge { limit });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| HttpClientError::Transport)?
    {
        if body.len() + chunk.len() > limit {
            return Err(HttpClientError::BodyTooLarge { limit });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn responses(
        bodies: Vec<&'static str>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut requests = Vec::new();
            for body in bodies {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = vec![0_u8; 16 * 1024];
                let read = stream.read(&mut buffer).await.unwrap();
                requests.push(String::from_utf8_lossy(&buffer[..read]).to_string());
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
            requests
        });
        (format!("http://{address}"), handle)
    }

    #[tokio::test]
    async fn sends_json_headers_and_decodes_responses() {
        let (base, handle) = responses(vec![r#"{"ok":true}"#]).await;
        let client = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .build()
            .unwrap();
        let response = client
            .get("/users")
            .header("x-test", "yes")
            .unwrap()
            .request_id("request-1")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = response.json().unwrap();
        assert_eq!(body["ok"], true);
        let requests = handle.await.unwrap();
        assert!(requests[0].starts_with("GET /users HTTP/1.1"));
        assert!(requests[0].to_ascii_lowercase().contains("x-test: yes"));
        assert!(
            requests[0]
                .to_ascii_lowercase()
                .contains("x-request-id: request-1")
        );
    }

    #[tokio::test]
    async fn bearer_auth_adds_the_bearer_scheme_and_rejects_bad_headers() {
        let (base, handle) = responses(vec!["{}"]).await;
        let client = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .build()
            .unwrap();
        client
            .get("/auth")
            .bearer_auth("token-123")
            .unwrap()
            .send()
            .await
            .unwrap();
        let requests = handle.await.unwrap();
        assert!(
            requests[0]
                .to_ascii_lowercase()
                .contains("authorization: bearer token-123")
        );
        let error = client.get("/bad").bearer_auth("bad\nheader").err().unwrap();
        assert!(matches!(error, HttpClientError::InvalidHeader));
        let error = HttpClient::builder()
            .default_header("bad\nname", "value")
            .err()
            .unwrap();
        assert!(matches!(error, HttpClientError::InvalidHeader));
    }

    #[tokio::test]
    async fn honors_retry_after_for_retryable_statuses() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for index in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = [0_u8; 4096];
                let _ = stream.read(&mut buffer).await.unwrap();
                let response = if index == 0 {
                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                };
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
        });
        let client = HttpClient::builder()
            .base_url(format!("http://{address}"))
            .unwrap()
            .retry(RetryPolicy::standard())
            .build()
            .unwrap();
        let response = client.get("/limited").send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.bytes(), b"ok");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn retries_idempotent_requests_only_when_configured() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let retry_handle = tokio::spawn(async move {
            for body in ["busy", r#"{"ok":true}"#] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = [0_u8; 4096];
                let _ = stream.read(&mut buffer).await.unwrap();
                let response = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    if body == "busy" { 503 } else { 200 },
                    if body == "busy" {
                        "Service Unavailable"
                    } else {
                        "OK"
                    },
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
        });
        let client = HttpClient::builder()
            .base_url(format!("http://{address}"))
            .unwrap()
            .retry(
                RetryPolicy::standard().backoff(Duration::from_millis(1), Duration::from_millis(2)),
            )
            .build()
            .unwrap();
        let response = client.get("/retry").send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        retry_handle.await.unwrap();

        let (post_base, post_handle) = responses(vec!["busy"]).await;
        let client = HttpClient::builder()
            .base_url(post_base)
            .unwrap()
            .retry(RetryPolicy::standard())
            .build()
            .unwrap();
        let response = client.post("/once").send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(post_handle.await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn bounds_response_bodies() {
        let (base, handle) = responses(vec!["0123456789"]).await;
        let client = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .max_response_bytes(4)
            .build()
            .unwrap();
        let error = client.get("/large").send().await.unwrap_err();
        assert!(matches!(error, HttpClientError::BodyTooLarge { limit: 4 }));
        handle.await.unwrap();
    }

    #[cfg(feature = "ssrf")]
    #[tokio::test]
    async fn policy_blocks_loopback_by_default_and_allows_explicit_hosts() {
        let (base, handle) = responses(vec!["{}"]).await;
        let blocked = HttpClient::builder()
            .base_url(base.clone())
            .unwrap()
            .url_policy(UrlPolicy::public_only())
            .build()
            .unwrap();
        assert!(matches!(
            blocked.get("/").send().await.unwrap_err(),
            HttpClientError::BlockedUrl
        ));
        let allowed = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .url_policy(UrlPolicy::public_only().allow_host("127.0.0.1"))
            .build()
            .unwrap();
        assert_eq!(
            allowed.get("/").send().await.unwrap().status(),
            StatusCode::OK
        );
        handle.await.unwrap();
    }

    #[cfg(feature = "resilience")]
    #[tokio::test]
    async fn circuit_breaker_fails_fast_after_a_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0_u8; 4096];
            let _ = stream.read(&mut buffer).await.unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            stream.shutdown().await.unwrap();
        });
        let client = HttpClient::builder()
            .base_url(format!("http://{address}"))
            .unwrap()
            .circuit_breaker(CircuitBreakerPolicy::new(1, Duration::from_secs(30)))
            .build()
            .unwrap();
        let response = client.get("/first").send().await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(matches!(
            client.get("/second").send().await.unwrap_err(),
            HttpClientError::CircuitOpen
        ));
        server.await.unwrap();
    }
}
