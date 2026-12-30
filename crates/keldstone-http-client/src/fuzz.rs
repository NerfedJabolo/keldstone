//! Feature-gated entry points used by the coverage-guided fuzz harness.
//!
//! These functions are not part of the supported API. They exist only when
//! the `fuzz` feature is enabled so the fuzz crate can exercise URL parsing
//! and policy decisions without DNS or network access.

use std::future::Future;
use std::net::IpAddr;
use std::sync::OnceLock;

use reqwest::Url;
use tokio::runtime::{Builder, Runtime};

use crate::{DnsResolveFuture, DnsResolver, UrlPolicy};

fn block_on<F: Future>(future: F) -> F::Output {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| Builder::new_current_thread().build().expect("fuzz runtime"))
        .block_on(future)
}

/// Deterministic resolver that never touches the operating system resolver.
struct FuzzResolver(Vec<IpAddr>);

impl DnsResolver for FuzzResolver {
    fn resolve<'a>(&'a self, _host: &'a str) -> DnsResolveFuture<'a> {
        let addresses = self.0.clone();
        Box::pin(async move { Ok(addresses) })
    }
}

/// Parse a URL and evaluate outbound policy decisions against IP addresses
/// taken from the input.
///
/// The first line is a URL; each following line is an optional IP address.
/// Resolver answers are derived only from the input and a fixed public
/// address, so no DNS query or socket is opened.
pub fn url_policy_decisions(input: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(input) else {
        return false;
    };
    let mut lines = text.lines();
    let url_text = lines.next().unwrap_or_default();
    let Ok(url) = Url::parse(url_text) else {
        return false;
    };
    let addresses = lines
        .take(8)
        .filter_map(|line| line.trim().parse::<IpAddr>().ok())
        .collect::<Vec<_>>();

    let mut mixed = addresses.clone();
    mixed.push(IpAddr::from([93, 184, 216, 34]));
    let resolvers = [
        FuzzResolver(addresses),
        FuzzResolver(mixed),
        FuzzResolver(Vec::new()),
    ];

    for resolver in &resolvers {
        let public = UrlPolicy::public_only();
        let public_result = block_on(public.validate(&url, resolver));

        let private = UrlPolicy::public_only().allow_private();
        let private_result = block_on(private.validate(&url, resolver));
        if public_result.is_ok() {
            assert!(
                private_result.is_ok(),
                "allow_private must not reject a URL allowed by public_only"
            );
        }

        if let Some(host) = url.host_str() {
            let allowlisted = UrlPolicy::public_only().allow_host(host);
            let allowlisted_result = block_on(allowlisted.validate(&url, resolver));
            if matches!(url.scheme(), "http" | "https") {
                assert!(
                    allowlisted_result.is_ok(),
                    "an exact host allowlist entry must bypass address checks"
                );
            }
        }
    }
    true
}

/// Parse two URLs and evaluate the redirect scheme/origin rules.
///
/// The first line is the previous URL and the second line is the redirect
/// target. No request is performed.
pub fn redirect_policy_decisions(input: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(input) else {
        return false;
    };
    let mut lines = text.lines();
    let Ok(previous) = lines.next().unwrap_or_default().parse::<Url>() else {
        return false;
    };
    let Ok(next) = lines.next().unwrap_or_default().parse::<Url>() else {
        return false;
    };

    let downgrade = crate::reject_scheme_downgrade(&previous, &next);
    let same_origin = crate::same_origin(&previous, &next);
    let expected_same_origin = previous.scheme().eq_ignore_ascii_case(next.scheme())
        && previous
            .host_str()
            .zip(next.host_str())
            .is_some_and(|(left, right)| left.eq_ignore_ascii_case(right))
        && previous.port_or_known_default() == next.port_or_known_default();
    assert_eq!(
        same_origin, expected_same_origin,
        "same_origin must compare scheme, host, and effective port"
    );
    if previous.scheme() == "https" && next.scheme() == "http" {
        assert!(
            downgrade.is_err(),
            "https to http redirects must be rejected"
        );
        assert!(
            !same_origin,
            "an https to http redirect cannot be same-origin"
        );
    }
    true
}
