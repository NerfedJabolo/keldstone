//! Optional outbound HTTP client for service-to-service calls.
//!
//! With the `ssrf` feature, `UrlPolicy` validation is applied to the initial
//! URL and to every manually followed redirect. Hostnames are resolved through
//! the injectable `DnsResolver` (the operating-system resolver by default);
//! every answer is validated against the policy and the same addresses are
//! handed to reqwest's connection resolver, so the checked address is the
//! connected address. IP-literal hosts skip DNS but are validated directly.
//! When a policy is configured, environment and system proxies are disabled,
//! redirects are bounded by `HttpClientBuilder::max_redirects` and revalidated
//! per hop, `https`-to-`http` downgrades are rejected, and standard credential
//! headers are removed on cross-origin redirects. `UrlPolicy::allow_host` and
//! `UrlPolicy::allow_private` exemptions also apply to connection-time
//! resolution.
//!
//! Without a policy, the client keeps reqwest's default redirect, DNS, and
//! proxy behavior. See the crate README for the complete guarantees and limits.

#[cfg(feature = "resilience")]
use std::collections::HashMap;
use std::fmt;
#[cfg(feature = "ssrf")]
use std::future::Future;
#[cfg(feature = "ssrf")]
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
#[cfg(feature = "ssrf")]
use std::pin::Pin;
#[cfg(any(feature = "ssrf", feature = "resilience"))]
use std::sync::Arc;
#[cfg(feature = "resilience")]
use std::sync::Mutex;
use std::time::Duration;
#[cfg(feature = "resilience")]
use std::time::Instant;
#[cfg(feature = "fuzz")]
pub mod fuzz;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode, Url};
use serde::Serialize;
use serde::de::DeserializeOwned;

const DEFAULT_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
#[cfg(feature = "resilience")]
const DEFAULT_MAX_CIRCUIT_BREAKER_ORIGINS: usize = 4096;
#[cfg(feature = "ssrf")]
const DEFAULT_MAX_REDIRECTS: usize = 10;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Outbound HTTP failure. `Display` never includes request headers, bodies, or
/// full URLs that could contain secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpClientError {
    /// A URL or base path was invalid.
    InvalidUrl,
    /// A request header name or value was invalid.
    InvalidHeader,
    /// The URL, redirect target, resolved address, or redirect chain was
    /// rejected by the configured policy.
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
    /// Block every non-public and special-purpose destination.
    ///
    /// IPv4 blocks the unspecified, loopback, private, link-local, carrier-grade
    /// NAT, IETF protocol-assignment, documentation, benchmarking, multicast,
    /// and reserved/broadcast ranges.
    ///
    /// IPv6 blocks unspecified, loopback, unique-local, link-local, site-local,
    /// multicast, documentation, IPv4-compatible/translated, NAT64 local-use,
    /// 6to4, Teredo, and every other address outside global unicast
    /// (`2000::/3`). IPv4-mapped (`::ffff:0:0/96`) and well-known NAT64
    /// (`64:ff9b::/96`) addresses are judged by their embedded IPv4 address,
    /// so public destinations in those forms remain allowed.
    pub fn public_only() -> Self {
        Self::default()
    }

    /// Permit one host regardless of its resolved addresses.
    ///
    /// Host matching is ASCII case-insensitive and ignores the brackets of a
    /// literal IPv6 host. This exception also applies to connection-time
    /// resolution, so keep allowlists narrow.
    pub fn allow_host(mut self, host: impl Into<String>) -> Self {
        self.allow_hosts.push(normalize_host(&host.into()));
        self
    }

    /// Disable private-address blocking (use only with trusted URLs).
    pub fn allow_private(mut self) -> Self {
        self.allow_private = true;
        self
    }

    async fn validate(&self, url: &Url, resolver: &dyn DnsResolver) -> Result<(), HttpClientError> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(HttpClientError::BlockedUrl);
        }
        let host = url.host_str().ok_or(HttpClientError::BlockedUrl)?;
        if self.host_is_exempt(host) {
            return Ok(());
        }
        let literal_host = unbracket_host(host);
        // WHATWG URL parsing rejects IPv6 zone identifiers, but never hand a
        // scope-id-looking host to DNS (or to a resolver that might normalize
        // it) if one ever slips through.
        if literal_host.contains('%') {
            return Err(HttpClientError::BlockedUrl);
        }
        let addresses = if let Ok(ip) = literal_host.parse::<IpAddr>() {
            vec![ip]
        } else {
            resolver.resolve(host).await?
        };
        if addresses.is_empty() || addresses.iter().any(is_blocked_ip) {
            return Err(HttpClientError::BlockedUrl);
        }
        Ok(())
    }

    fn host_is_exempt(&self, host: &str) -> bool {
        if self.allow_private {
            return true;
        }
        let host = normalize_host(host);
        self.allow_hosts.iter().any(|allowed| allowed == &host)
    }
}

/// Future returned by [`DnsResolver::resolve`].
#[cfg(feature = "ssrf")]
pub type DnsResolveFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<IpAddr>, HttpClientError>> + Send + 'a>>;

/// Injectable hostname resolver used for SSRF validation and connection
/// pinning.
///
/// Implementations must be safe to call concurrently. The returned addresses
/// are validated against the configured [`UrlPolicy`] and then handed directly
/// to the HTTP connector, so a resolver cannot change the answer between the
/// policy check and the socket connection. Returning no addresses causes the
/// request to fail.
#[cfg(feature = "ssrf")]
pub trait DnsResolver: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe {
    /// Resolve `host` to IP addresses.
    ///
    /// The URL port is intentionally absent: this abstraction only supplies
    /// addresses and the client always uses the port from the request URL.
    fn resolve<'a>(&'a self, host: &'a str) -> DnsResolveFuture<'a>;
}

/// Default [`DnsResolver`] backed by the operating system's resolver.
#[cfg(feature = "ssrf")]
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemDnsResolver;

#[cfg(feature = "ssrf")]
impl DnsResolver for SystemDnsResolver {
    fn resolve<'a>(&'a self, host: &'a str) -> DnsResolveFuture<'a> {
        let host = host.to_owned();
        Box::pin(async move {
            let host = unbracket_host(&host);
            if let Ok(ip) = host.parse::<IpAddr>() {
                return Ok(vec![ip]);
            }
            let addresses = tokio::net::lookup_host((host, 0))
                .await
                .map_err(|_| HttpClientError::Transport)?
                .map(|address| address.ip())
                .collect::<Vec<_>>();
            if addresses.is_empty() {
                return Err(HttpClientError::BlockedUrl);
            }
            Ok(addresses)
        })
    }
}

#[cfg(feature = "ssrf")]
fn normalize_host(host: &str) -> String {
    unbracket_host(host).to_ascii_lowercase()
}

#[cfg(feature = "ssrf")]
fn unbracket_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

/// Adapter between [`DnsResolver`] and reqwest's connection resolver hook.
///
/// A hostname is resolved once per connection attempt. The same addresses that
/// pass [`UrlPolicy`] are returned to the connector, so reqwest never falls
/// back to its built-in resolver and the checked address is the connected
/// address.
#[cfg(feature = "ssrf")]
struct PolicyDnsResolver {
    resolver: Arc<dyn DnsResolver>,
    policy: Option<UrlPolicy>,
}

#[cfg(feature = "ssrf")]
impl reqwest::dns::Resolve for PolicyDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let resolver = Arc::clone(&self.resolver);
        let policy = self.policy.clone();
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addresses = resolver
                .resolve(&host)
                .await
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)?;
            if addresses.is_empty() {
                return Err(Box::new(HttpClientError::BlockedUrl)
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            if let Some(policy) = &policy
                && !policy.host_is_exempt(&host)
                && addresses.iter().any(is_blocked_ip)
            {
                return Err(Box::new(HttpClientError::BlockedUrl)
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let addresses: Vec<SocketAddr> = addresses
                .into_iter()
                .map(|ip| SocketAddr::new(ip, 0))
                .collect();
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

#[cfg(feature = "ssrf")]
fn is_blocked_ip(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => is_blocked_ipv4(*ip),
        std::net::IpAddr::V6(ip) => is_blocked_ipv6(*ip),
    }
}

/// IPv4 special-purpose ranges that must never be reachable through the
/// outbound client. This deliberately covers more than the unstable standard
/// library `is_global` predicate, including every IANA special-purpose block
/// and the deprecated 6to4 relay anycast prefix.
#[cfg(feature = "ssrf")]
fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    a == 0 // 0.0.0.0/8: "this network"; 0.0.0.1 can route to loopback
        || ip.is_loopback() // 127.0.0.0/8
        || ip.is_private() // 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16
        || ip.is_link_local() // 169.254.0.0/16
        || (a == 100 && (b & 0xc0) == 64) // 100.64.0.0/10: CGNAT
        || (a == 192 && b == 0 && c == 0) // 192.0.0.0/24: IETF protocol assignments
        || ip.is_documentation() // 192.0.2.0/24, 198.51.100.0/24, 203.0.113.0/24
        || (a == 192 && b == 31 && c == 196) // 192.31.196.0/24: AS112-v4
        || (a == 192 && b == 52 && c == 193) // 192.52.193.0/24: AMT
        || (a == 192 && b == 88 && c == 99) // 192.88.99.0/24: deprecated 6to4 relay anycast
        || (a == 192 && b == 175 && c == 48) // 192.175.48.0/24: AS112 direct delegation
        || (a == 198 && (b & 0xfe) == 18) // 198.18.0.0/15: benchmarking
        || ip.is_multicast() // 224.0.0.0/4
        || a >= 240 // 240.0.0.0/4 reserved, including 255.255.255.255 broadcast
}

/// IPv6 special-purpose ranges and embedding forms. The only globally
/// routable IPv6 space is `2000::/3`; within it, IETF protocol assignments,
/// documentation, and 6to4 are removed. Embedded IPv4 forms with a legitimate
/// public meaning (IPv4-mapped and well-known NAT64) are inspected instead of
/// being rejected wholesale.
#[cfg(feature = "ssrf")]
fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    // ::ffff:0:0/96: preserve the mapped form for public IPv4 destinations
    // (existing clients use it), but judge the embedded address.
    if let Some(embedded) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(embedded);
    }
    // ::ffff:0:0:0/96: IPv4-translated (deprecated).
    if matches!(segments, [0, 0, 0, 0, 0xffff, 0, _, _]) {
        return true;
    }
    // ::/96: IPv4-compatible (deprecated), including :: and ::1.
    if matches!(segments, [0, 0, 0, 0, 0, 0, _, _]) {
        return true;
    }
    // 64:ff9b::/96: well-known NAT64, judge the embedded IPv4 address.
    if matches!(segments, [0x64, 0xff9b, 0, 0, 0, 0, _, _]) {
        return is_blocked_ipv4(Ipv4Addr::from(ip.to_bits() as u32));
    }
    // 64:ff9b:1::/48: local-use NAT64; never globally routable.
    if matches!(segments, [0x64, 0xff9b, 1, _, _, _, _, _]) {
        return true;
    }
    // 2001::/23: IETF protocol assignments, including Teredo (2001::/32) and
    // benchmarking (2001:2::/48), plus ORCHID and other special-use blocks.
    if segments[0] == 0x2001 && segments[1] < 0x0200 {
        return true;
    }
    // 2001:db8::/32 and 3fff::/20: documentation.
    if matches!(segments, [0x2001, 0x0db8, _, _, _, _, _, _])
        || (segments[0] == 0x3fff && segments[1] <= 0x0fff)
    {
        return true;
    }
    // 2002::/16: 6to4, deprecated and not globally reachable.
    if segments[0] == 0x2002 {
        return true;
    }
    // 2620:4f:8000::/48: Direct Delegation AS112 Service.
    if matches!(segments, [0x2620, 0x004f, 0x8000, _, _, _, _, _]) {
        return true;
    }
    // 100::/64 discard-only, 5f00::/16 SRv6, fc00::/7 unique-local,
    // fe80::/10 link-local, fec0::/10 site-local, ff00::/8 multicast, and all
    // other unallocated/reserved space are outside global unicast.
    segments[0] & 0xe000 != 0x2000
}

/// Per-origin circuit-breaker settings.
#[cfg(feature = "resilience")]
#[derive(Debug, Clone)]
pub struct CircuitBreakerPolicy {
    failure_threshold: u32,
    reset_timeout: Duration,
    max_origins: usize,
}

#[cfg(feature = "resilience")]
impl CircuitBreakerPolicy {
    /// Open after `failure_threshold` failures for `reset_timeout`.
    pub fn new(failure_threshold: u32, reset_timeout: Duration) -> Self {
        Self {
            failure_threshold: failure_threshold.max(1),
            reset_timeout,
            max_origins: DEFAULT_MAX_CIRCUIT_BREAKER_ORIGINS,
        }
    }

    /// Retain at most `max_origins` per-origin states.
    ///
    /// At the cap, expired entries are evicted first, then the least recently
    /// seen closed state, then the least recently seen open state. Defaults to
    /// 4096; zero is treated as one.
    pub fn max_origins(mut self, max_origins: usize) -> Self {
        self.max_origins = max_origins.max(1);
        self
    }
}

#[cfg(feature = "resilience")]
struct CircuitBreaker {
    policy: CircuitBreakerPolicy,
    states: Mutex<HashMap<String, CircuitState>>,
}

#[cfg(feature = "resilience")]
struct CircuitState {
    failures: u32,
    opened_until: Option<Instant>,
    last_seen: Instant,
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
        let Ok(mut states) = self.states.lock() else {
            return true;
        };
        let now = Instant::now();
        let Some(state) = states.get_mut(origin) else {
            return true;
        };
        state.last_seen = now;
        state.opened_until.is_none_or(|until| now >= until)
    }

    fn success(&self, origin: &str) {
        if let Ok(mut states) = self.states.lock() {
            states.remove(origin);
        }
    }

    fn failure(&self, origin: &str) {
        if let Ok(mut states) = self.states.lock() {
            let now = Instant::now();
            if !states.contains_key(origin) && states.len() >= self.policy.max_origins {
                Self::evict_one(&mut states, now);
            }
            let state = states
                .entry(origin.to_owned())
                .or_insert_with(|| CircuitState {
                    failures: 0,
                    opened_until: None,
                    last_seen: now,
                });
            state.last_seen = now;
            state.failures = state.failures.saturating_add(1);
            if state.failures >= self.policy.failure_threshold {
                state.opened_until = Some(now + self.policy.reset_timeout);
            }
        }
    }

    fn evict_one(states: &mut HashMap<String, CircuitState>, now: Instant) {
        let Some(origin) = states
            .iter()
            .min_by_key(|(_, state)| {
                let class = match state.opened_until {
                    Some(until) if now >= until => 0_u8,
                    None => 1_u8,
                    Some(_) => 2_u8,
                };
                (class, state.last_seen)
            })
            .map(|(origin, _)| origin.clone())
        else {
            return;
        };
        states.remove(&origin);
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
    #[cfg(feature = "ssrf")]
    dns_resolver: Option<Arc<dyn DnsResolver>>,
    #[cfg(feature = "ssrf")]
    max_redirects: usize,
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
            #[cfg(feature = "ssrf")]
            dns_resolver: None,
            #[cfg(feature = "ssrf")]
            max_redirects: DEFAULT_MAX_REDIRECTS,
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

    /// Inject the DNS resolver used for SSRF validation and connection pinning.
    ///
    /// When a URL policy is configured, the resolver's answer is validated and
    /// the same addresses are handed to the outbound connector. Without a
    /// policy, an injected resolver still replaces the operating-system
    /// resolver but no address policy is applied.
    #[cfg(feature = "ssrf")]
    pub fn dns_resolver(mut self, resolver: Arc<dyn DnsResolver>) -> Self {
        self.dns_resolver = Some(resolver);
        self
    }

    /// Set the maximum number of redirects followed when a URL policy is
    /// configured. Defaults to 10. Each request attempt restarts the count.
    #[cfg(feature = "ssrf")]
    pub fn max_redirects(mut self, max_redirects: usize) -> Self {
        self.max_redirects = max_redirects;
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
            // Redirects are revalidated and followed manually, and environment
            // proxies must not resolve or fetch the target behind the policy's
            // back.
            builder = builder
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy();
        }
        #[cfg(feature = "ssrf")]
        let resolver: Arc<dyn DnsResolver> = self
            .dns_resolver
            .clone()
            .unwrap_or_else(|| Arc::new(SystemDnsResolver));
        #[cfg(feature = "ssrf")]
        if self.url_policy.is_some() || self.dns_resolver.is_some() {
            builder = builder.dns_resolver(Arc::new(PolicyDnsResolver {
                resolver: Arc::clone(&resolver),
                policy: self.url_policy.clone(),
            }));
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
            #[cfg(feature = "ssrf")]
            dns_resolver: resolver,
            #[cfg(feature = "ssrf")]
            max_redirects: self.max_redirects,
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
    #[cfg(feature = "ssrf")]
    dns_resolver: Arc<dyn DnsResolver>,
    #[cfg(feature = "ssrf")]
    max_redirects: usize,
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
            policy
                .validate(&url, self.client.dns_resolver.as_ref())
                .await?;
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
        let mut request_url = url.clone();
        for (name, value) in &self.query {
            request_url.query_pairs_mut().append_pair(name, value);
        }
        let mut base_headers = merge_headers(self.client.default_headers.clone(), &self.headers);
        if let Some(request_id) = &self.request_id {
            base_headers.insert(
                HeaderName::from_static("x-request-id"),
                HeaderValue::from_str(request_id).map_err(|_| HttpClientError::InvalidHeader)?,
            );
        }
        #[cfg(feature = "otel")]
        if let Some(context) = &injected_trace {
            base_headers.insert(
                HeaderName::from_static("traceparent"),
                HeaderValue::from_str(context.traceparent())
                    .map_err(|_| HttpClientError::InvalidHeader)?,
            );
            if let Some(tracestate) = context.tracestate() {
                base_headers.insert(
                    HeaderName::from_static("tracestate"),
                    HeaderValue::from_str(tracestate)
                        .map_err(|_| HttpClientError::InvalidHeader)?,
                );
            }
        }
        for attempt in 1..=attempts {
            #[cfg(feature = "resilience")]
            if let Some(breaker) = &self.client.circuit_breaker
                && !breaker.allow(&origin)
            {
                return Err(HttpClientError::CircuitOpen);
            }
            let result = self.send_chain(&request_url, &base_headers, attempt).await;
            match result {
                Ok(response) => {
                    let status = response.status();
                    let headers = response.headers().clone();
                    let retryable_status = self.client.retry.retry_statuses.contains(&status);
                    if retryable_status && attempt < attempts {
                        #[cfg(feature = "resilience")]
                        if let Some(breaker) = &self.client.circuit_breaker {
                            breaker.failure(&origin);
                        }
                        let delay = retry_delay(&self.client.retry, &headers, attempt);
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    match read_limited(response, self.client.max_response_bytes).await {
                        Ok(body) => {
                            #[cfg(feature = "resilience")]
                            if let Some(breaker) = &self.client.circuit_breaker {
                                if status.is_server_error() || retryable_status {
                                    breaker.failure(&origin);
                                } else {
                                    breaker.success(&origin);
                                }
                            }
                            return Ok(HttpResponse {
                                status,
                                headers,
                                body,
                            });
                        }
                        Err(error) => {
                            #[cfg(feature = "resilience")]
                            if let Some(breaker) = &self.client.circuit_breaker {
                                breaker.failure(&origin);
                            }
                            if matches!(
                                error,
                                HttpClientError::Timeout | HttpClientError::Transport
                            ) && attempt < attempts
                            {
                                tokio::time::sleep(exponential_backoff(
                                    &self.client.retry,
                                    attempt,
                                ))
                                .await;
                                continue;
                            }
                            return Err(error);
                        }
                    }
                }
                Err(HttpClientError::Timeout) => {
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
                Err(HttpClientError::Transport) => {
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
                Err(error) => return Err(error),
            }
        }
        Err(HttpClientError::Transport)
    }

    async fn send_chain(
        &self,
        initial_url: &Url,
        initial_headers: &HeaderMap,
        attempt: u32,
    ) -> Result<reqwest::Response, HttpClientError> {
        #[cfg(feature = "ssrf")]
        {
            let mut url = initial_url.clone();
            let mut method = self.method.clone();
            let mut headers = initial_headers.clone();
            let mut body = self.body.clone();
            let mut followed_redirects = 0_usize;
            loop {
                let response = self
                    .send_one(&url, &method, &headers, body.as_deref(), attempt)
                    .await?;
                if let Some(policy) = &self.client.url_policy
                    && is_redirect_status(response.status())
                {
                    let Some(location) = response.headers().get(reqwest::header::LOCATION) else {
                        return Ok(response);
                    };
                    let Ok(location) = location.to_str() else {
                        return Ok(response);
                    };
                    let Ok(next_url) = url.join(location) else {
                        return Ok(response);
                    };
                    if followed_redirects >= self.client.max_redirects {
                        return Err(HttpClientError::BlockedUrl);
                    }
                    reject_scheme_downgrade(&url, &next_url)?;
                    policy
                        .validate(&next_url, self.client.dns_resolver.as_ref())
                        .await?;
                    if !same_origin(&url, &next_url) {
                        remove_sensitive_headers(&mut headers);
                    }
                    apply_redirect(response.status(), &mut method, &mut body, &mut headers);
                    followed_redirects += 1;
                    url = next_url;
                    continue;
                }
                return Ok(response);
            }
        }
        #[cfg(not(feature = "ssrf"))]
        {
            self.send_one(
                initial_url,
                &self.method,
                initial_headers,
                self.body.as_deref(),
                attempt,
            )
            .await
        }
    }

    async fn send_one(
        &self,
        url: &Url,
        method: &Method,
        headers: &HeaderMap,
        body: Option<&[u8]>,
        attempt: u32,
    ) -> Result<reqwest::Response, HttpClientError> {
        #[cfg(not(feature = "tracing"))]
        let _ = attempt;
        let mut request = self.client.client.request(method.clone(), url.clone());
        for (name, value) in headers {
            request = request.header(name, value);
        }
        if let Some(body) = body {
            request = request.body(body.to_vec());
        }
        request = request.timeout(self.timeout.unwrap_or(self.client.timeout));
        #[cfg(feature = "tracing")]
        let span = tracing::info_span!(
            "http.client.request",
            method = %method,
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
            Ok(response) => Ok(response),
            Err(error) => Err(map_reqwest_error(error)),
        }
    }
}

#[cfg(feature = "ssrf")]
fn is_redirect_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    )
}

#[cfg(feature = "ssrf")]
fn same_origin(previous: &Url, next: &Url) -> bool {
    previous.scheme() == next.scheme()
        && previous.host_str() == next.host_str()
        && previous.port_or_known_default() == next.port_or_known_default()
}

#[cfg(feature = "ssrf")]
fn reject_scheme_downgrade(previous: &Url, next: &Url) -> Result<(), HttpClientError> {
    if previous.scheme() == "https" && next.scheme() == "http" {
        return Err(HttpClientError::BlockedUrl);
    }
    Ok(())
}

#[cfg(feature = "ssrf")]
fn remove_sensitive_headers(headers: &mut HeaderMap) {
    headers.remove(reqwest::header::AUTHORIZATION);
    headers.remove(reqwest::header::COOKIE);
    headers.remove("cookie2");
    headers.remove(reqwest::header::PROXY_AUTHORIZATION);
    headers.remove(reqwest::header::WWW_AUTHENTICATE);
}

#[cfg(feature = "ssrf")]
fn apply_redirect(
    status: StatusCode,
    method: &mut Method,
    body: &mut Option<Vec<u8>>,
    headers: &mut HeaderMap,
) {
    let switch_to_get = match status {
        StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND => *method == Method::POST,
        StatusCode::SEE_OTHER => *method != Method::HEAD,
        _ => false,
    };
    if switch_to_get {
        *method = Method::GET;
    }
    if switch_to_get || status == StatusCode::SEE_OTHER {
        *body = None;
        headers.remove(reqwest::header::CONTENT_TYPE);
        headers.remove(reqwest::header::CONTENT_LENGTH);
        headers.remove(reqwest::header::CONTENT_ENCODING);
        headers.remove(reqwest::header::TRANSFER_ENCODING);
    }
}

fn merge_headers(mut defaults: HeaderMap, overrides: &HeaderMap) -> HeaderMap {
    for name in overrides.keys() {
        defaults.remove(name);
    }
    for (name, value) in overrides {
        defaults.append(name.clone(), value.clone());
    }
    defaults
}

#[cfg(feature = "ssrf")]
fn error_contains_blocked_url(error: &reqwest::Error) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = current {
        if let Some(client_error) = error.downcast_ref::<HttpClientError>()
            && matches!(client_error, HttpClientError::BlockedUrl)
        {
            return true;
        }
        current = error.source();
    }
    false
}

fn map_reqwest_error(error: reqwest::Error) -> HttpClientError {
    if error.is_timeout() {
        return HttpClientError::Timeout;
    }
    #[cfg(feature = "ssrf")]
    if error_contains_blocked_url(&error) {
        return HttpClientError::BlockedUrl;
    }
    let _ = error;
    HttpClientError::Transport
}

fn retry_delay(policy: &RetryPolicy, headers: &HeaderMap, attempt: u32) -> Duration {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .map(|delay| delay.min(policy.max_delay))
        .unwrap_or_else(|| exponential_backoff(policy, attempt))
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
    while let Some(chunk) = response.chunk().await.map_err(map_reqwest_error)? {
        if chunk.len() > limit - body.len() {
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

    fn header_values<'a>(request: &'a str, name: &str) -> Vec<&'a str> {
        request
            .split("\r\n")
            .skip(1)
            .take_while(|line| !line.is_empty())
            .filter_map(|line| {
                let (header, value) = line.split_once(':')?;
                header.eq_ignore_ascii_case(name).then_some(value.trim())
            })
            .collect()
    }

    /// Accept `connections` requests, send response headers, and then stall
    /// without delivering the promised body.
    async fn stall_server(connections: usize) -> (String, tokio::task::JoinHandle<usize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut accepted = 0;
            for _ in 0..connections {
                let (mut stream, _) = listener.accept().await.unwrap();
                accepted += 1;
                tokio::spawn(async move {
                    let mut buffer = [0_u8; 4096];
                    let _ = stream.read(&mut buffer).await;
                    if stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\n",
                        )
                        .await
                        .is_ok()
                    {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                });
            }
            accepted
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
    async fn per_request_headers_replace_defaults_without_duplicates() {
        let (base, handle) = responses(vec!["{}"]).await;
        let default_traceparent = "00-11111111111111111111111111111111-1111111111111111-01";
        let request_traceparent = "00-22222222222222222222222222222222-2222222222222222-01";
        let client = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .default_header("Authorization", "Bearer default-token")
            .unwrap()
            .default_header("Content-Type", "text/plain")
            .unwrap()
            .default_header("Cookie", "default=1")
            .unwrap()
            .default_header("X-Request-Id", "default-request")
            .unwrap()
            .default_header("Traceparent", default_traceparent)
            .unwrap()
            .default_header("X-Default", "kept")
            .unwrap()
            .build()
            .unwrap();
        let response = client
            .post("/headers")
            .bearer_auth("request-token")
            .unwrap()
            .json(&serde_json::json!({"ok": true}))
            .unwrap()
            .header("cookie", "session=request")
            .unwrap()
            .header("traceparent", request_traceparent)
            .unwrap()
            .request_id("request-id")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let requests = handle.await.unwrap();
        let request = &requests[0];
        assert_eq!(
            header_values(request, "authorization"),
            vec!["Bearer request-token"]
        );
        assert_eq!(
            header_values(request, "content-type"),
            vec!["application/json"]
        );
        assert_eq!(header_values(request, "cookie"), vec!["session=request"]);
        assert_eq!(header_values(request, "x-request-id"), vec!["request-id"]);
        assert_eq!(
            header_values(request, "traceparent"),
            vec![request_traceparent]
        );
        assert_eq!(header_values(request, "x-default"), vec!["kept"]);
        assert!(!request.contains("default-token"));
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
    async fn body_timeouts_are_retried_for_idempotent_requests() {
        let (base, server) = stall_server(3).await;
        let client = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .timeout(Duration::from_millis(25))
            .retry(
                RetryPolicy::standard().backoff(Duration::from_millis(1), Duration::from_millis(2)),
            )
            .build()
            .unwrap();
        let error = client.get("/stall").send().await.unwrap_err();
        assert_eq!(error, HttpClientError::Timeout);
        let accepted = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("server should accept every retry attempt")
            .unwrap();
        assert_eq!(accepted, 3);
    }

    #[tokio::test]
    async fn body_timeouts_are_not_retried_for_non_idempotent_requests() {
        let (base, server) = stall_server(1).await;
        let client = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .timeout(Duration::from_millis(25))
            .retry(RetryPolicy::standard())
            .build()
            .unwrap();
        let error = client.post("/stall").send().await.unwrap_err();
        assert_eq!(error, HttpClientError::Timeout);
        let accepted = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("server should accept the only attempt")
            .unwrap();
        assert_eq!(accepted, 1);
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

    #[cfg(feature = "ssrf")]
    struct FixedResolver(Vec<std::net::IpAddr>);

    #[cfg(feature = "ssrf")]
    impl DnsResolver for FixedResolver {
        fn resolve<'a>(&'a self, _host: &'a str) -> DnsResolveFuture<'a> {
            let addresses = self.0.clone();
            Box::pin(async move { Ok(addresses) })
        }
    }

    #[cfg(feature = "ssrf")]
    #[tokio::test]
    async fn policy_accepts_public_answers_and_rejects_blocked_or_empty_answers() {
        use std::net::{Ipv4Addr, Ipv6Addr};

        let policy = UrlPolicy::public_only();
        let url = Url::parse("http://public.test/").unwrap();
        let public = FixedResolver(vec![
            std::net::IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            std::net::IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x0808, 0x0808)),
        ]);
        assert!(policy.validate(&url, &public).await.is_ok());

        let mixed = FixedResolver(vec![
            std::net::IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
            std::net::IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        ]);
        assert!(matches!(
            policy.validate(&url, &mixed).await,
            Err(HttpClientError::BlockedUrl)
        ));

        let mapped_private = FixedResolver(vec![std::net::IpAddr::V6(Ipv6Addr::new(
            0, 0, 0, 0, 0, 0xffff, 0x7f00, 0x0001,
        ))]);
        assert!(matches!(
            policy.validate(&url, &mapped_private).await,
            Err(HttpClientError::BlockedUrl)
        ));

        let empty = FixedResolver(Vec::new());
        assert!(matches!(
            policy.validate(&url, &empty).await,
            Err(HttpClientError::BlockedUrl)
        ));
    }

    #[cfg(feature = "ssrf")]
    #[test]
    fn ip_classification_blocks_special_purpose_ranges_and_allows_public_controls() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

        fn v4(octets: [u8; 4]) -> IpAddr {
            IpAddr::V4(Ipv4Addr::from(octets))
        }

        fn v6(segments: [u16; 8]) -> IpAddr {
            IpAddr::V6(Ipv6Addr::from(segments))
        }

        // Non-public IPv4 ranges, including both ends of each CIDR where a
        // regression could otherwise slip through.
        let blocked_v4 = [
            [0, 0, 0, 0],
            [0, 0, 0, 1],
            [0, 255, 255, 255],
            [10, 0, 0, 0],
            [10, 255, 255, 255],
            [100, 64, 0, 0],
            [100, 127, 255, 255],
            [127, 0, 0, 0],
            [127, 255, 255, 255],
            [169, 254, 0, 0],
            [169, 254, 255, 255],
            [172, 16, 0, 0],
            [172, 31, 255, 255],
            [192, 0, 0, 0],
            [192, 0, 0, 9],
            [192, 0, 0, 255],
            [192, 0, 2, 0],
            [192, 0, 2, 255],
            [192, 31, 196, 0],
            [192, 31, 196, 255],
            [192, 52, 193, 0],
            [192, 52, 193, 255],
            [192, 88, 99, 0],
            [192, 88, 99, 255],
            [192, 168, 0, 0],
            [192, 168, 255, 255],
            [192, 175, 48, 0],
            [192, 175, 48, 255],
            [198, 18, 0, 0],
            [198, 19, 255, 255],
            [198, 51, 100, 0],
            [198, 51, 100, 255],
            [203, 0, 113, 0],
            [203, 0, 113, 255],
            [224, 0, 0, 0],
            [239, 255, 255, 255],
            [240, 0, 0, 0],
            [255, 255, 255, 255],
        ];
        for octets in blocked_v4 {
            let ip = Ipv4Addr::from(octets);
            assert!(
                is_blocked_ip(&v4(octets)),
                "{ip} must be blocked by public_only()"
            );
        }

        // Public controls immediately around every blocked IPv4 boundary.
        let public_v4 = [
            [1, 1, 1, 1],
            [8, 8, 8, 8],
            [9, 255, 255, 255],
            [11, 0, 0, 0],
            [93, 184, 216, 34],
            [100, 63, 255, 255],
            [100, 128, 0, 0],
            [172, 15, 255, 255],
            [172, 32, 0, 0],
            [192, 0, 1, 1],
            [192, 0, 3, 1],
            [192, 31, 195, 255],
            [192, 31, 197, 1],
            [192, 52, 192, 255],
            [192, 52, 194, 1],
            [192, 88, 98, 255],
            [192, 88, 100, 1],
            [192, 167, 255, 255],
            [192, 169, 0, 0],
            [192, 175, 47, 255],
            [192, 175, 49, 1],
            [198, 17, 255, 255],
            [198, 20, 0, 0],
            [198, 51, 99, 255],
            [198, 51, 101, 1],
            [203, 0, 112, 255],
            [203, 0, 114, 1],
            [223, 255, 255, 255],
        ];
        for octets in public_v4 {
            let ip = Ipv4Addr::from(octets);
            assert!(
                !is_blocked_ip(&v4(octets)),
                "{ip} is public and must remain allowed"
            );
        }

        // IPv6 special-purpose space, embedding forms, and unallocated space
        // outside global unicast (2000::/3).
        let blocked_v6 = [
            [0, 0, 0, 0, 0, 0, 0, 0],                   // ::
            [0, 0, 0, 0, 0, 0, 0, 1],                   // ::1
            [0, 0, 0, 0, 0, 0, 0x7f00, 1],              // IPv4-compatible 127.0.0.1
            [0, 0, 0, 0, 0, 0, 0x0808, 0x0808],         // IPv4-compatible 8.8.8.8
            [0, 0, 0, 0, 0, 0xffff, 0, 1],              // mapped 0.0.0.1
            [0, 0, 0, 0, 0, 0xffff, 0x7f00, 1],         // mapped 127.0.0.1
            [0, 0, 0, 0, 0, 0xffff, 0xa9fe, 0xa9fe],    // mapped 169.254.169.254
            [0, 0, 0, 0, 0xffff, 0, 0, 1],              // IPv4-translated 0.0.0.1
            [0, 0, 0, 0, 0xffff, 0, 0x7f00, 1],         // IPv4-translated 127.0.0.1
            [0, 0, 0, 0, 0xffff, 0, 0x0808, 0x0808],    // IPv4-translated 8.8.8.8
            [0x64, 0xff9b, 0, 0, 0, 0, 0, 1],           // NAT64 0.0.0.1
            [0x64, 0xff9b, 0, 0, 0, 0, 0x7f00, 1],      // NAT64 127.0.0.1
            [0x64, 0xff9b, 0, 0, 0, 0, 0xa9fe, 0xa9fe], // NAT64 169.254.169.254
            [0x64, 0xff9b, 1, 0, 0, 0, 0, 1],           // local-use NAT64
            [0x64, 0xff9b, 1, 0, 0, 0, 0x0808, 0x0808], // local-use NAT64, public IPv4
            [0x100, 0, 0, 0, 0, 0, 0, 1],               // 100::/64 discard-only
            [0x2001, 0, 0, 0, 0, 0, 0, 1],              // Teredo 2001::/32
            [0x2001, 1, 0, 0, 0, 0, 0, 1],              // 2001:1::1 PCP anycast
            [0x2001, 2, 0, 0, 0, 0, 0, 1],              // 2001:2::/48 benchmarking
            [0x2001, 0x10, 0, 0, 0, 0, 0, 1],           // ORCHID
            [0x2001, 0x0db8, 0, 0, 0, 0, 0, 1],         // 2001:db8::/32 documentation
            [0x2002, 0x7f00, 1, 0, 0, 0, 0, 0],         // 6to4 127.0.0.1
            [0x2002, 0x0808, 0x0808, 0, 0, 0, 0, 0],    // 6to4 8.8.8.8
            [0x2620, 0x004f, 0x8000, 0, 0, 0, 0, 1],    // Direct Delegation AS112 Service
            [0x3fff, 0, 0, 0, 0, 0, 0, 1],              // 3fff::/20 documentation
            [0x5f00, 0, 0, 0, 0, 0, 0, 1],              // SRv6 SIDs
            [0xfc00, 0, 0, 0, 0, 0, 0, 1],              // unique-local
            [0xfd00, 0, 0, 0, 0, 0, 0, 1],              // unique-local
            [0xfe80, 0, 0, 0, 0, 0, 0, 1],              // link-local
            [0xfec0, 0, 0, 0, 0, 0, 0, 1],              // site-local
            [0xff02, 0, 0, 0, 0, 0, 0, 1],              // multicast
            [0x4000, 0, 0, 0, 0, 0, 0, 1],              // reserved outside 2000::/3
        ];
        for segments in blocked_v6 {
            let ip = Ipv6Addr::from(segments);
            assert!(
                is_blocked_ip(&v6(segments)),
                "{ip} must be blocked by public_only()"
            );
        }

        // Public IPv6, plus the two embedding forms whose public addresses are
        // intentionally preserved.
        let public_v6 = [
            [0x2001, 0x0db9, 0, 0, 0, 0, 0, 1], // just outside 2001::/23 and documentation
            [0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888],
            [0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111],
            [0x2a00, 0x1450, 0x4001, 0x081b, 0, 0, 0, 0x200e],
            [0, 0, 0, 0, 0, 0xffff, 0x0808, 0x0808], // IPv4-mapped 8.8.8.8
            [0x64, 0xff9b, 0, 0, 0, 0, 0x0808, 0x0808], // NAT64 8.8.8.8
        ];
        for segments in public_v6 {
            let ip = Ipv6Addr::from(segments);
            assert!(
                !is_blocked_ip(&v6(segments)),
                "{ip} is public and must remain allowed"
            );
        }
    }

    #[cfg(feature = "ssrf")]
    #[tokio::test]
    async fn url_host_normalization_cannot_bypass_ip_checks() {
        use std::net::{IpAddr, Ipv4Addr};

        let policy = UrlPolicy::public_only();
        let public = FixedResolver(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]);
        for url in [
            "http://2130706433/",              // decimal 127.0.0.1
            "http://0x7f000001/",              // hex 127.0.0.1
            "http://0177.0.0.1/",              // octal 127.0.0.1
            "http://127.1/",                   // short form 127.0.0.1
            "http://127.0.0.1./",              // trailing dot on an IPv4 literal
            "http://0/",                       // 0.0.0.0
            "http://%31%32%37.0.0.1/",         // percent-encoded host digits
            "http://user:password@127.0.0.1/", // userinfo must not hide the host
            "http://127.0.0.1@127.0.0.1/",
            "http://[::ffff:127.0.0.1]/",
            "http://[64:ff9b::7f00:1]/",
            "http://[2002:7f00:1::]/",
            "http://[2620:4f:8000::1]/",
        ] {
            let parsed = Url::parse(url).unwrap();
            let result = policy.validate(&parsed, &public).await;
            assert!(
                matches!(result, Err(HttpClientError::BlockedUrl)),
                "{url} (host {:?}) produced {result:?}",
                parsed.host_str()
            );
        }

        for url in [
            "http://public.test/",
            "http://user:password@public.test/",
            "http://127.0.0.1@public.test/",
            "http://public.test./",
        ] {
            let parsed = Url::parse(url).unwrap();
            assert!(
                policy.validate(&parsed, &public).await.is_ok(),
                "{url} should validate against the public resolver"
            );
        }

        // IPv6 zone identifiers are rejected while parsing the URL, so they
        // never reach the policy or a resolver.
        for url in [
            "http://[fe80::1%25eth0]/",
            "http://[::ffff:127.0.0.1%25eth0]/",
        ] {
            assert!(
                Url::parse(url).is_err(),
                "{url} must be rejected by URL parsing"
            );
        }
    }

    #[cfg(feature = "ssrf")]
    #[test]
    fn redirects_may_upgrade_to_https_but_never_downgrade_to_http() {
        let https = Url::parse("https://example.test/").unwrap();
        let http = Url::parse("http://example.test/").unwrap();
        assert_eq!(
            reject_scheme_downgrade(&https, &http),
            Err(HttpClientError::BlockedUrl)
        );
        assert_eq!(reject_scheme_downgrade(&http, &https), Ok(()));
        assert_eq!(reject_scheme_downgrade(&http, &http), Ok(()));
        assert_eq!(reject_scheme_downgrade(&https, &https), Ok(()));
    }

    #[cfg(feature = "ssrf")]
    #[test]
    fn redirect_method_conversion_drops_body_and_payload_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(
            reqwest::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            reqwest::header::CONTENT_LENGTH,
            HeaderValue::from_static("7"),
        );
        let mut method = Method::POST;
        let mut body = Some(b"payload".to_vec());
        apply_redirect(StatusCode::SEE_OTHER, &mut method, &mut body, &mut headers);
        assert_eq!(method, Method::GET);
        assert!(body.is_none());
        assert!(!headers.contains_key(reqwest::header::CONTENT_TYPE));
        assert!(!headers.contains_key(reqwest::header::CONTENT_LENGTH));

        let mut method = Method::POST;
        let mut body = Some(b"payload".to_vec());
        apply_redirect(
            StatusCode::TEMPORARY_REDIRECT,
            &mut method,
            &mut body,
            &mut headers,
        );
        assert_eq!(method, Method::POST);
        assert_eq!(body.as_deref(), Some(&b"payload"[..]));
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

    #[cfg(feature = "resilience")]
    #[tokio::test]
    async fn body_timeouts_count_against_the_circuit_breaker() {
        let (base, server) = stall_server(1).await;
        let client = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .timeout(Duration::from_millis(25))
            .circuit_breaker(CircuitBreakerPolicy::new(1, Duration::from_secs(30)))
            .build()
            .unwrap();
        let error = client.get("/stall").send().await.unwrap_err();
        assert_eq!(error, HttpClientError::Timeout);
        let accepted = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .expect("server should accept the initial attempt")
            .unwrap();
        assert_eq!(accepted, 1);
        assert!(matches!(
            client.get("/again").send().await.unwrap_err(),
            HttpClientError::CircuitOpen
        ));
    }

    #[cfg(feature = "resilience")]
    #[tokio::test]
    async fn body_limit_failures_are_not_retried_and_count_against_the_breaker() {
        let (base, handle) = responses(vec!["0123456789"]).await;
        let client = HttpClient::builder()
            .base_url(base)
            .unwrap()
            .max_response_bytes(4)
            .retry(RetryPolicy::standard())
            .circuit_breaker(CircuitBreakerPolicy::new(1, Duration::from_secs(30)))
            .build()
            .unwrap();
        let error = client.get("/large").send().await.unwrap_err();
        assert!(matches!(error, HttpClientError::BodyTooLarge { limit: 4 }));
        assert_eq!(handle.await.unwrap().len(), 1);
        assert!(matches!(
            client.get("/again").send().await.unwrap_err(),
            HttpClientError::CircuitOpen
        ));
    }

    #[cfg(feature = "resilience")]
    #[test]
    fn circuit_breaker_bounds_tracked_origins() {
        let breaker = CircuitBreaker::new(
            CircuitBreakerPolicy::new(1, Duration::from_secs(30)).max_origins(4),
        );
        for index in 0..100 {
            breaker.failure(&format!("http://origin-{index}.example"));
        }
        let states = breaker.states.lock().unwrap();
        assert_eq!(states.len(), 4);
    }

    #[cfg(feature = "resilience")]
    #[test]
    fn circuit_breaker_evicts_the_least_recently_seen_origin() {
        let breaker = CircuitBreaker::new(
            CircuitBreakerPolicy::new(1, Duration::from_secs(30)).max_origins(2),
        );
        breaker.failure("http://a.example");
        std::thread::sleep(Duration::from_millis(2));
        breaker.failure("http://b.example");
        std::thread::sleep(Duration::from_millis(2));
        // Touching a marks it as more recently used than b.
        assert!(!breaker.allow("http://a.example"));
        std::thread::sleep(Duration::from_millis(2));
        breaker.failure("http://c.example");
        let states = breaker.states.lock().unwrap();
        assert_eq!(states.len(), 2);
        assert!(states.contains_key("http://a.example"));
        assert!(states.contains_key("http://c.example"));
        assert!(!states.contains_key("http://b.example"));
    }
}
