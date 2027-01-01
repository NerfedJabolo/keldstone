//! Shared effective-authority, loopback, and same-origin helpers.
//!
//! The HTTP parser selects one effective authority for each request: HTTP/2
//! and HTTP/3 `:authority`, an HTTP/1 absolute-form target authority, or the
//! validated `Host` header for origin-form requests. This module keeps the
//! framework's host gates on that single value instead of re-reading `Host`
//! independently.

use http::{HeaderMap, header};

/// Normalize a host for allowlist and loopback comparison.
///
/// This is intentionally not used for same-origin identity: `localhost` and
/// `localhost.` remain distinct browser origins.
pub fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// Whether a normalized host is `localhost` or a loopback IP literal.
pub fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.to_canonical().is_loopback())
}

/// Select the raw effective authority, preferring the parser-selected value
/// over the `Host` header.
pub fn effective_authority<'a>(
    authority: Option<&'a str>,
    headers: &'a HeaderMap,
) -> Option<&'a str> {
    let raw = match authority {
        Some(value) => value.trim(),
        None => headers.get(header::HOST)?.to_str().ok()?.trim(),
    };
    Some(raw)
}

/// Return the normalized host from the effective authority.
///
/// Invalid authorities and authorities with path, fragment, query, or userinfo
/// characters are rejected.
pub fn request_host(authority: Option<&str>, headers: &HeaderMap) -> Option<String> {
    let raw = effective_authority(authority, headers)?;
    if raw.is_empty() || raw.contains(['/', '?', '#', '@']) {
        return None;
    }
    let authority = raw.parse::<http::uri::Authority>().ok()?;
    Some(normalize_host(authority.host()))
}

/// Whether an `Origin` header names the same scheme and effective authority.
///
/// Default ports are treated as equivalent for the matching scheme; host
/// spellings are otherwise kept distinct.
pub fn origin_matches_authority(origin: &str, scheme: &str, authority: &str) -> bool {
    let Some((origin_scheme, origin_authority)) = origin.split_once("://") else {
        return false;
    };
    if !origin_scheme.eq_ignore_ascii_case(scheme) {
        return false;
    }
    if origin_authority.is_empty()
        || authority.is_empty()
        || origin_authority.contains(['/', '?', '#', '@'])
        || authority.contains(['/', '?', '#', '@'])
    {
        return false;
    }
    strip_default_port(origin_authority, scheme) == strip_default_port(authority, scheme)
}

fn strip_default_port(authority: &str, scheme: &str) -> String {
    let authority = authority.to_ascii_lowercase();
    let default_port = if scheme.eq_ignore_ascii_case("https") {
        ":443"
    } else {
        ":80"
    };
    authority
        .strip_suffix(default_port)
        .unwrap_or(&authority)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(host: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, host.parse().unwrap());
        headers
    }

    #[test]
    fn request_host_prefers_authority_and_normalizes() {
        let headers = headers("evil.test");
        assert_eq!(
            request_host(Some("LOCALHOST.:3000"), &headers).as_deref(),
            Some("localhost")
        );
        assert_eq!(
            request_host(Some("evil.test:3000"), &headers).as_deref(),
            Some("evil.test")
        );
        assert_eq!(request_host(None, &headers).as_deref(), Some("evil.test"));
        assert_eq!(request_host(Some("evil.test@localhost"), &headers), None);
        assert_eq!(request_host(Some("localhost/path"), &headers), None);
        assert_eq!(request_host(Some(""), &headers), None);
    }

    #[test]
    fn loopback_hosts_are_exact_and_normalized() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::ffff:127.0.0.1"));
        assert!(!is_loopback_host("localhost.evil.test"));
        assert!(!is_loopback_host("127.0.0.1.evil.test"));
        assert_eq!(normalize_host("LOCALHOST."), "localhost");
        assert_eq!(normalize_host("[::1]"), "::1");
    }

    #[test]
    fn origin_matching_keeps_host_spellings_distinct() {
        assert!(origin_matches_authority(
            "https://example.test",
            "https",
            "example.test:443"
        ));
        assert!(origin_matches_authority("http://[::1]:80", "http", "[::1]"));
        assert!(!origin_matches_authority(
            "http://localhost",
            "http",
            "localhost."
        ));
        assert!(!origin_matches_authority(
            "https://evil.test",
            "http",
            "evil.test"
        ));
        assert!(!origin_matches_authority(
            "http://user@localhost",
            "http",
            "localhost"
        ));
    }
}
