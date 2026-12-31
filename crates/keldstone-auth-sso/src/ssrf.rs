//! Outbound endpoint policy for server-side provider fetches.
//!
//! Issuer URLs, discovery metadata, token endpoints, user-info endpoints, and
//! remote JWKS URLs can be influenced by tenant administrators or by the
//! provider itself. Every server-side URL is checked for HTTPS and a public
//! destination, and reqwest resolves hostnames through [`PolicyResolver`] so
//! the address that passes the policy is the address that is connected to.
//! Redirects and environment/system proxies are disabled by [`build_client`].

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use openidconnect::reqwest::dns::{Addrs, Name, Resolve, Resolving};
use openidconnect::reqwest::{Client, Url};

/// A provider URL or address rejected by the outbound policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EgressError {
    /// The URL could not be parsed or did not use HTTP(S).
    InvalidUrl,
    /// Plaintext HTTP was not explicitly allowed.
    InsecureScheme,
    /// The URL embedded credentials.
    Credentials,
    /// The URL had a fragment, which is never sent to a server.
    Fragment,
    /// The host was syntactically unsafe (for example an IPv6 zone id).
    BlockedHost,
    /// The host or one of its resolved addresses is not public.
    BlockedAddress,
    /// The host could not be resolved.
    Dns,
    /// The HTTP client could not be constructed.
    Client,
}

impl fmt::Display for EgressError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidUrl => "outbound URL is invalid",
            Self::InsecureScheme => "outbound URL must use HTTPS",
            Self::Credentials => "outbound URL must not contain credentials",
            Self::Fragment => "outbound URL must not contain a fragment",
            Self::BlockedHost => "outbound host is not allowed",
            Self::BlockedAddress => "outbound address is not public",
            Self::Dns => "outbound host could not be resolved",
            Self::Client => "outbound HTTP client is unavailable",
        })
    }
}

impl std::error::Error for EgressError {}

/// An outbound public-address and HTTPS policy.
///
/// The default is public-only HTTPS. `allow_insecure_http`,
/// `allow_private_addresses`, and `allow_host` are explicit escape hatches for
/// local development or isolated tests and should not be enabled for
/// tenant-controlled provider configuration.
#[derive(Debug, Clone, Default)]
pub(crate) struct NetworkPolicy {
    allow_insecure_http: bool,
    allow_private_addresses: bool,
    allow_hosts: Vec<String>,
}

impl NetworkPolicy {
    /// Permit only HTTPS URLs whose host is a public address.
    pub(crate) const fn public_only() -> Self {
        Self {
            allow_insecure_http: false,
            allow_private_addresses: false,
            allow_hosts: Vec::new(),
        }
    }

    /// Allow plaintext HTTP for every endpoint.
    pub(crate) fn allow_insecure_http(mut self, allow: bool) -> Self {
        self.allow_insecure_http = allow;
        self
    }

    /// Allow hosts to resolve to private, loopback, or link-local addresses.
    pub(crate) fn allow_private_addresses(mut self, allow: bool) -> Self {
        self.allow_private_addresses = allow;
        self
    }

    /// Permit one host regardless of its resolved addresses.
    ///
    /// Matching is ASCII case-insensitive, ignores IPv6 brackets and a trailing
    /// dot, and also exempts the host from connection-time address checks.
    pub(crate) fn allow_host(mut self, host: impl Into<String>) -> Self {
        let host = normalize_host(&host.into());
        if !host.is_empty() && !self.allow_hosts.contains(&host) {
            self.allow_hosts.push(host);
        }
        self
    }

    /// Validate a server-side endpoint URL without resolving hostnames.
    ///
    /// Hostnames are validated when reqwest resolves them through
    /// [`PolicyResolver`], so the same answer is used for the policy check and
    /// the socket connection. IP literals are checked here.
    pub(crate) fn validate_url(&self, raw: &str) -> Result<Url, EgressError> {
        let url = Url::parse(raw.trim()).map_err(|_| EgressError::InvalidUrl)?;
        match url.scheme() {
            "https" => {}
            "http" if self.allow_insecure_http => {}
            "http" => return Err(EgressError::InsecureScheme),
            _ => return Err(EgressError::InvalidUrl),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(EgressError::Credentials);
        }
        if url.fragment().is_some() {
            return Err(EgressError::Fragment);
        }
        let host = url.host_str().ok_or(EgressError::InvalidUrl)?;
        if host.contains('%') {
            return Err(EgressError::BlockedHost);
        }
        let literal = unbracket_host(host);
        if literal.is_empty() {
            return Err(EgressError::InvalidUrl);
        }
        if let Ok(address) = literal.parse::<IpAddr>()
            && !self.host_is_exempt(host)
            && !is_public_ip(&address)
        {
            return Err(EgressError::BlockedAddress);
        }
        Ok(url)
    }

    fn host_is_exempt(&self, host: &str) -> bool {
        if self.allow_private_addresses {
            return true;
        }
        let host = normalize_host(host);
        self.allow_hosts.iter().any(|allowed| allowed == &host)
    }
}

/// Build a provider HTTP client with timeouts, no redirects, no proxies, and
/// connection-time DNS filtering.
pub(crate) fn build_client(
    policy: NetworkPolicy,
    timeout: Duration,
) -> Result<Client, EgressError> {
    Client::builder()
        .timeout(timeout)
        .redirect(openidconnect::reqwest::redirect::Policy::none())
        .no_proxy()
        .dns_resolver(Arc::new(PolicyResolver { policy }))
        .build()
        .map_err(|_| EgressError::Client)
}

/// Adapter that applies [`NetworkPolicy`] to reqwest's connection resolver.
///
/// A hostname is resolved once per connection attempt, every answer is
/// checked, and the same addresses are handed to the connector. Redirects are
/// disabled, so a validated URL cannot lead to a second unchecked request.
struct PolicyResolver {
    policy: NetworkPolicy,
}

impl Resolve for PolicyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = self.policy.clone();
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let literal = unbracket_host(&host);
            if literal.contains('%') {
                return Err(
                    Box::new(EgressError::BlockedHost) as Box<dyn std::error::Error + Send + Sync>
                );
            }
            let addresses: Vec<SocketAddr> = if let Ok(address) = literal.parse::<IpAddr>() {
                vec![SocketAddr::new(address, 0)]
            } else {
                tokio::net::lookup_host((literal, 0))
                    .await
                    .map_err(|_| EgressError::Dns)?
                    .collect()
            };
            if addresses.is_empty() {
                return Err(Box::new(EgressError::Dns) as Box<dyn std::error::Error + Send + Sync>);
            }
            if !policy.host_is_exempt(&host)
                && addresses.iter().any(|address| !is_public_ip(&address.ip()))
            {
                return Err(Box::new(EgressError::BlockedAddress)
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

fn normalize_host(host: &str) -> String {
    unbracket_host(host)
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn unbracket_host(host: &str) -> &str {
    host.strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host)
}

pub(crate) fn is_public_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => !is_blocked_ipv4(*ip),
        IpAddr::V6(ip) => !is_blocked_ipv6(*ip),
    }
}

/// IPv4 special-purpose ranges that must never be reachable through a
/// provider fetch. This deliberately covers every IANA special-purpose block
/// rather than only `Ipv4Addr::is_global`.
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

/// IPv6 special-purpose ranges and embedding forms. Globally routable IPv6 is
/// `2000::/3`; IETF protocol assignments, documentation, and 6to4 are removed.
/// IPv4-mapped and well-known NAT64 forms are judged by their embedded IPv4
/// address so public destinations in those forms remain allowed.
fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_public_and_special_addresses() {
        for public in ["93.184.216.34", "2606:2800:220:1:248:1893:25c8:1946"] {
            assert!(
                is_public_ip(&public.parse().unwrap()),
                "{public} should be public"
            );
        }
        for blocked in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "64:ff9b::127.0.0.1",
            "2002::1",
        ] {
            assert!(
                !is_public_ip(&blocked.parse().unwrap()),
                "{blocked} should be blocked"
            );
        }
    }

    #[test]
    fn requires_https_and_public_addresses() {
        let policy = NetworkPolicy::public_only();
        assert!(policy.validate_url("https://93.184.216.34/issuer").is_ok());
        assert_eq!(
            policy.validate_url("https://127.0.0.1/issuer").unwrap_err(),
            EgressError::BlockedAddress
        );
        assert_eq!(
            policy
                .validate_url("http://93.184.216.34/issuer")
                .unwrap_err(),
            EgressError::InsecureScheme
        );
        assert_eq!(
            policy
                .validate_url("https://user:pass@93.184.216.34/issuer")
                .unwrap_err(),
            EgressError::Credentials
        );
        assert_eq!(
            policy
                .validate_url("https://example.test/issuer#frag")
                .unwrap_err(),
            EgressError::Fragment
        );
    }

    #[test]
    fn explicit_escapes_are_narrow() {
        let local = NetworkPolicy::public_only()
            .allow_insecure_http(true)
            .allow_host("127.0.0.1");
        assert!(local.validate_url("http://127.0.0.1:8080/issuer").is_ok());
        assert_eq!(
            local.validate_url("http://10.0.0.1/issuer").unwrap_err(),
            EgressError::BlockedAddress
        );
        assert!(
            NetworkPolicy::public_only()
                .validate_url("http://127.0.0.1/issuer")
                .is_err()
        );
    }

    #[tokio::test]
    async fn resolver_blocks_loopback_names_but_honors_allowlists() {
        let blocked = PolicyResolver {
            policy: NetworkPolicy::public_only(),
        };
        let name: Name = "localhost".parse().expect("valid name");
        assert!(blocked.resolve(name).await.is_err());

        let allowed = PolicyResolver {
            policy: NetworkPolicy::public_only().allow_host("localhost"),
        };
        let name: Name = "localhost".parse().expect("valid name");
        assert!(allowed.resolve(name).await.is_ok());
    }
}
