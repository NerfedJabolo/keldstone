//! Security headers and trusted-proxy handling.
//!
//! Enable the `security` feature.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use forwarded_header_value::{ForwardedHeaderValue, Protocol};
use http::header::{HeaderName, HeaderValue, InvalidHeaderValue};
use ipnet::IpNet;
use keldstone_http::{RequestHeaders, Scheme};

use crate::{ClientIp, ForwardedScheme, Middleware, NextHttp, RequestContext, ResponseFuture};

const X_CONTENT_TYPE_OPTIONS: HeaderName = HeaderName::from_static("x-content-type-options");
const CONTENT_SECURITY_POLICY: HeaderName = HeaderName::from_static("content-security-policy");
const STRICT_TRANSPORT_SECURITY: HeaderName = HeaderName::from_static("strict-transport-security");
const X_FRAME_OPTIONS: HeaderName = HeaderName::from_static("x-frame-options");
const REFERRER_POLICY: HeaderName = HeaderName::from_static("referrer-policy");
const PERMISSIONS_POLICY: HeaderName = HeaderName::from_static("permissions-policy");
const CROSS_ORIGIN_OPENER_POLICY: HeaderName =
    HeaderName::from_static("cross-origin-opener-policy");

/// Security response-header policy.
pub struct SecurityHeaders {
    content_security_policy: Option<HeaderValue>,
    hsts: Option<HeaderValue>,
    frame_options: HeaderValue,
    referrer_policy: HeaderValue,
    permissions_policy: HeaderValue,
    cross_origin_opener_policy: HeaderValue,
    extra: Vec<(HeaderName, HeaderValue)>,
}

impl Default for SecurityHeaders {
    fn default() -> Self {
        Self::new()
    }
}

impl SecurityHeaders {
    /// Create a secure default policy:
    ///
    /// - `Content-Security-Policy: default-src 'none'; frame-ancestors 'none'; base-uri 'self'`
    /// - `Strict-Transport-Security: max-age=31536000; includeSubDomains` on HTTPS
    /// - `X-Content-Type-Options: nosniff`
    /// - `X-Frame-Options: DENY`
    /// - `Referrer-Policy: no-referrer`
    /// - `Permissions-Policy: camera=(), microphone=(), geolocation=()`
    /// - `Cross-Origin-Opener-Policy: same-origin`
    pub fn new() -> Self {
        Self {
            content_security_policy: Some(HeaderValue::from_static(
                "default-src 'none'; frame-ancestors 'none'; base-uri 'self'",
            )),
            hsts: Some(HeaderValue::from_static(
                "max-age=31536000; includeSubDomains",
            )),
            frame_options: HeaderValue::from_static("DENY"),
            referrer_policy: HeaderValue::from_static("no-referrer"),
            permissions_policy: HeaderValue::from_static(
                "camera=(), microphone=(), geolocation=()",
            ),
            cross_origin_opener_policy: HeaderValue::from_static("same-origin"),
            extra: Vec::new(),
        }
    }

    /// Replace the default Content-Security-Policy value.
    pub fn content_security_policy(
        mut self,
        value: impl AsRef<str>,
    ) -> Result<Self, InvalidHeaderValue> {
        self.content_security_policy = Some(HeaderValue::from_str(value.as_ref())?);
        Ok(self)
    }

    /// Disable the Content-Security-Policy header.
    pub fn without_content_security_policy(mut self) -> Self {
        self.content_security_policy = None;
        self
    }

    /// Configure Strict-Transport-Security for HTTPS responses.
    pub fn strict_transport_security(
        mut self,
        max_age: Duration,
        include_subdomains: bool,
    ) -> Self {
        let value = if include_subdomains {
            format!("max-age={}; includeSubDomains", max_age.as_secs())
        } else {
            format!("max-age={}", max_age.as_secs())
        };
        self.hsts = HeaderValue::from_str(&value).ok();
        self
    }

    /// Disable Strict-Transport-Security.
    pub fn without_strict_transport_security(mut self) -> Self {
        self.hsts = None;
        self
    }

    /// Replace X-Frame-Options.
    pub fn frame_options(mut self, value: impl AsRef<str>) -> Result<Self, InvalidHeaderValue> {
        self.frame_options = HeaderValue::from_str(value.as_ref())?;
        Ok(self)
    }

    /// Replace Referrer-Policy.
    pub fn referrer_policy(mut self, value: impl AsRef<str>) -> Result<Self, InvalidHeaderValue> {
        self.referrer_policy = HeaderValue::from_str(value.as_ref())?;
        Ok(self)
    }

    /// Replace Permissions-Policy.
    pub fn permissions_policy(
        mut self,
        value: impl AsRef<str>,
    ) -> Result<Self, InvalidHeaderValue> {
        self.permissions_policy = HeaderValue::from_str(value.as_ref())?;
        Ok(self)
    }

    /// Add or override one additional response header.
    pub fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.extra.push((name, value));
        self
    }
}

impl<S> Middleware<S> for SecurityHeaders
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        let scheme = ctx
            .extensions()
            .get::<ForwardedScheme>()
            .map(|forwarded| forwarded.scheme())
            .unwrap_or_else(|| ctx.scheme());
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            let headers = response.headers_mut();
            if let Some(csp) = &self.content_security_policy {
                headers.insert(CONTENT_SECURITY_POLICY, csp.clone());
            }
            if let Some(hsts) = &self.hsts
                && scheme == Scheme::Https
            {
                headers.insert(STRICT_TRANSPORT_SECURITY, hsts.clone());
            }
            headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
            headers.insert(X_FRAME_OPTIONS, self.frame_options.clone());
            headers.insert(REFERRER_POLICY, self.referrer_policy.clone());
            headers.insert(PERMISSIONS_POLICY, self.permissions_policy.clone());
            headers.insert(
                CROSS_ORIGIN_OPENER_POLICY,
                self.cross_origin_opener_policy.clone(),
            );
            for (name, value) in &self.extra {
                headers.insert(name.clone(), value.clone());
            }
            response
        })
    }
}

/// Trusted reverse-proxy `X-Forwarded-*` processing.
#[derive(Clone, Debug)]
pub struct TrustedProxies {
    trusted: HashSet<IpAddr>,
    networks: Vec<IpNet>,
}

impl TrustedProxies {
    /// Trust the listed peer addresses.
    pub fn new<I>(trusted: I) -> Self
    where
        I: IntoIterator<Item = IpAddr>,
    {
        Self {
            trusted: trusted.into_iter().collect(),
            networks: Vec::new(),
        }
    }

    /// Trust IPv4 and IPv6 loopback proxies.
    pub fn loopback() -> Self {
        Self::new([
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ])
    }

    /// Trust an IPv4 or IPv6 network.
    pub fn cidr(mut self, network: IpNet) -> Self {
        if !self.networks.contains(&network) {
            self.networks.push(network);
        }
        self
    }

    /// Parse and trust one CIDR network.
    pub fn parse_cidr(mut self, network: &str) -> Result<Self, ipnet::AddrParseError> {
        self.networks.push(network.parse()?);
        Ok(self)
    }

    fn trusts(&self, address: IpAddr) -> bool {
        self.trusted.contains(&address)
            || self
                .networks
                .iter()
                .any(|network| network.contains(&address))
    }
}

impl<S> Middleware<S> for TrustedProxies
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        let peer = ctx.peer_addr().map(|address| address.ip());
        if let Some(peer) = peer
            && self.trusts(peer)
        {
            match forwarded_headers(ctx.headers(), self) {
                ForwardedResolution::Valid { client, scheme } => {
                    if let Some(client) = client {
                        ctx.extensions_mut().insert(ClientIp(client));
                    }
                    if let Some(scheme) = scheme {
                        ctx.extensions_mut().insert(ForwardedScheme(scheme));
                    }
                }
                ForwardedResolution::Invalid => {}
                ForwardedResolution::Absent => {
                    if let Some(client) = client_from_forwarded_for(ctx.headers(), self) {
                        ctx.extensions_mut().insert(ClientIp(client));
                    }
                    if let Some(scheme) = scheme_from_forwarded_proto(ctx.headers(), self) {
                        ctx.extensions_mut().insert(ForwardedScheme(scheme));
                    }
                }
            }
        }
        next.run(ctx)
    }
}

enum ForwardedResolution {
    Absent,
    Valid {
        client: Option<IpAddr>,
        scheme: Option<Scheme>,
    },
    Invalid,
}

fn forwarded_headers(headers: RequestHeaders<'_>, proxies: &TrustedProxies) -> ForwardedResolution {
    let mut values = Vec::new();
    for header in headers
        .iter()
        .filter(|header| header.name_eq_ignore_ascii_case("forwarded"))
    {
        let Ok(text) = std::str::from_utf8(header.value) else {
            return ForwardedResolution::Invalid;
        };
        values.push(text);
    }
    if values.is_empty() {
        return ForwardedResolution::Absent;
    }
    let combined = values.join(", ");
    let Ok(forwarded) = ForwardedHeaderValue::from_forwarded(&combined) else {
        return ForwardedResolution::Invalid;
    };
    let mut chain = Vec::new();
    for stanza in forwarded.iter() {
        let Some(identifier) = &stanza.forwarded_for else {
            return ForwardedResolution::Invalid;
        };
        let Some(address) = identifier.ip() else {
            return ForwardedResolution::Invalid;
        };
        let scheme = stanza.forwarded_proto.map(|protocol| match protocol {
            Protocol::Http => Scheme::Http,
            Protocol::Https => Scheme::Https,
        });
        chain.push((address, scheme));
    }
    if chain.is_empty() {
        return ForwardedResolution::Invalid;
    }
    let selected = chain
        .iter()
        .enumerate()
        .rev()
        .find(|(_, (address, _))| !proxies.trusts(*address))
        .map_or(0, |(index, _)| index);
    let (client, scheme) = chain[selected];
    ForwardedResolution::Valid {
        client: Some(client),
        scheme,
    }
}

fn client_from_forwarded_for(
    headers: RequestHeaders<'_>,
    trusted: &TrustedProxies,
) -> Option<IpAddr> {
    let chain = forwarded_for_chain(headers)?;
    Some(chain[selected_hop_index(&chain, trusted)])
}

fn forwarded_for_chain(headers: RequestHeaders<'_>) -> Option<Vec<IpAddr>> {
    let mut chain = Vec::new();
    for header in headers.iter() {
        if !header.name_eq_ignore_ascii_case("x-forwarded-for") {
            continue;
        }
        let text = std::str::from_utf8(header.value).ok()?;
        for part in text.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            chain.push(part.parse::<IpAddr>().ok()?);
        }
    }
    if chain.is_empty() {
        return None;
    }
    Some(chain)
}

fn selected_hop_index(chain: &[IpAddr], trusted: &TrustedProxies) -> usize {
    chain
        .iter()
        .rposition(|address| !trusted.trusts(*address))
        .unwrap_or(0)
}

fn forwarded_proto_chain<'a>(headers: RequestHeaders<'a>) -> Option<Vec<&'a str>> {
    let mut protocols = Vec::new();
    for header in headers
        .iter()
        .filter(|header| header.name_eq_ignore_ascii_case("x-forwarded-proto"))
    {
        let text = std::str::from_utf8(header.value).ok()?;
        for part in text.split(',') {
            let part = part.trim();
            if !part.is_empty() {
                protocols.push(part);
            }
        }
    }
    if protocols.is_empty() {
        return None;
    }
    Some(protocols)
}

fn scheme_from_forwarded_proto(
    headers: RequestHeaders<'_>,
    trusted: &TrustedProxies,
) -> Option<Scheme> {
    let protocols = forwarded_proto_chain(headers)?;
    let index = match forwarded_for_chain(headers) {
        Some(chain) if chain.len() == protocols.len() => selected_hop_index(&chain, trusted),
        _ => protocols.len() - 1,
    };
    let scheme = *protocols.get(index)?;
    if scheme.eq_ignore_ascii_case("https") {
        Some(Scheme::Https)
    } else if scheme.eq_ignore_ascii_case("http") {
        Some(Scheme::Http)
    } else {
        None
    }
}
