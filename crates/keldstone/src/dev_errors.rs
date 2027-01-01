//! Loopback-first HTML error pages for local development.

use std::net::{IpAddr, SocketAddr};

use http::header::{self, HeaderValue};
use http::{HeaderMap, Method, StatusCode};
use keldstone_http::{Response, ResponseBody};

use crate::ProblemDetails;
use crate::accept::accepted_quality;
use crate::catalog::RouteCatalog;
use crate::fallback::StatusContext;

/// Configuration for the development HTML error page.
#[derive(Debug, Clone)]
pub struct DevErrorPage {
    allow_remote: bool,
    allowed_hosts: Vec<String>,
    panel_path: Option<String>,
    catalog: Option<RouteCatalog>,
}

impl Default for DevErrorPage {
    fn default() -> Self {
        Self::new()
    }
}

impl DevErrorPage {
    /// Create a loopback-only error page.
    ///
    /// Loopback mode requires both a loopback peer and a loopback host name
    /// (`localhost` or a loopback IP literal) in the `Host` header or, for
    /// HTTP/2 and HTTP/3 requests that omit `Host`, the request `:authority`.
    /// A missing or non-loopback host keeps the normal Problem Details
    /// response.
    pub fn new() -> Self {
        Self {
            allow_remote: false,
            allowed_hosts: Vec::new(),
            panel_path: None,
            catalog: None,
        }
    }

    /// Allow remote HTML error pages. Intended only for local/demo networks.
    ///
    /// Pair this with [`DevErrorPage::allowed_hosts`] when the page is exposed
    /// deliberately; otherwise any host name is accepted while remote access is
    /// enabled, matching the developer panel's compatibility behavior.
    pub fn allow_remote(mut self) -> Self {
        self.allow_remote = true;
        self
    }

    /// Restrict the host names accepted by the error page.
    ///
    /// Loopback pages accept only loopback host names (`localhost` or a
    /// loopback IP literal) and reject other host names to mitigate DNS
    /// rebinding. The check reads the `Host` header and falls back to the
    /// request authority when `Host` is absent, so it also covers HTTP/2 and
    /// HTTP/3 `:authority` requests. When remote access is enabled with
    /// [`DevErrorPage::allow_remote`], this list can pin the expected public
    /// host names; it is empty by default for compatibility with explicitly
    /// remote deployments.
    pub fn allowed_hosts<I, S>(mut self, hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_hosts = hosts.into_iter().map(Into::into).collect();
        self
    }

    /// Add a link to a mounted developer panel path.
    pub fn panel_path(mut self, path: impl Into<String>) -> Self {
        self.panel_path = Some(path.into());
        self
    }

    pub(crate) fn with_catalog(mut self, catalog: RouteCatalog) -> Self {
        self.catalog = Some(catalog);
        self
    }

    pub(crate) fn render<S>(&self, ctx: StatusContext<S>) -> Response {
        let loopback = ctx
            .peer_addr()
            .is_some_and(|address: SocketAddr| address.ip().to_canonical().is_loopback());
        if (!self.allow_remote && !loopback)
            || !self.host_allowed(ctx.headers(), ctx.authority())
            || !accepts_html(ctx.headers())
        {
            return ctx.into_response();
        }
        if ctx
            .original_response()
            .headers()
            .get(&header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/html"))
        {
            return ctx.into_response();
        }
        let status = ctx.original_response().status();
        let method = ctx.method().clone();
        let path = ctx.path().to_owned();
        let request_id = ctx.request_id().map(str::to_owned);
        let allowed = ctx
            .original_response()
            .headers()
            .iter()
            .find(|(name, _)| *name == header::ALLOW)
            .and_then(|(_, value)| value.to_str().ok())
            .map(str::to_owned);
        let problem = parse_problem(ctx.original_response());
        let html = self.html(
            status,
            &method,
            &path,
            request_id.as_deref(),
            allowed.as_deref(),
            problem.as_ref(),
        );
        let mut response = Response::full(status, html.into_bytes());
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        response
    }

    fn host_allowed(&self, headers: &HeaderMap, authority: Option<&str>) -> bool {
        if !self.allow_remote {
            return request_host(headers, authority).is_some_and(|host| is_loopback_host(&host));
        }
        if self.allowed_hosts.is_empty() {
            return true;
        }
        let Some(host) = request_host(headers, authority) else {
            return false;
        };
        self.allowed_hosts
            .iter()
            .any(|allowed| normalized_host(allowed) == host)
    }

    fn html(
        &self,
        status: StatusCode,
        method: &Method,
        path: &str,
        request_id: Option<&str>,
        allowed: Option<&str>,
        problem: Option<&ProblemDetails>,
    ) -> String {
        let title = problem.map_or_else(
            || {
                status
                    .canonical_reason()
                    .unwrap_or("Request failed")
                    .to_owned()
            },
            |problem| problem.title().to_owned(),
        );
        let detail = problem.and_then(ProblemDetails::detail).unwrap_or("");
        let issues = problem.map_or_else(Vec::new, |problem| problem.errors().to_vec());
        let mut out = String::new();
        out.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>");
        out.push_str(&escape(&format!("{status} {title}")));
        out.push_str("</title><style>body{margin:0;background:#100c09;color:#f8efe4;font:15px/1.6 ui-sans-serif,system-ui,sans-serif}main{max-width:52rem;margin:0 auto;padding:3rem 1.5rem}code,pre{font-family:ui-monospace,monospace}code{background:#231a14;color:#ffc27a;border-radius:.35rem;padding:.15rem .35rem}h1{font-size:2rem;line-height:1.1;margin:.5rem 0 1rem}.kicker{color:#ff9352;font-size:.7rem;letter-spacing:.16em;text-transform:uppercase}.card{border:1px solid #3a2b22;background:#1a130f;border-radius:1rem;padding:1rem 1.2rem;margin:1rem 0}.muted{color:#a8a29e}.issue{margin:.5rem 0}.link{color:#ffc27a}a{color:#ffc27a}details{margin-top:1rem}summary{cursor:pointer}</style></head><body><main>");
        out.push_str("<p class=\"kicker\">Keldstone development diagnostic</p><h1>");
        out.push_str(&escape(&format!("{status} {title}")));
        out.push_str("</h1><p><code>");
        out.push_str(&escape(method.as_str()));
        out.push(' ');
        out.push_str(&escape(path));
        out.push_str("</code></p>");
        if !detail.is_empty() {
            out.push_str("<p class=\"muted\">");
            out.push_str(&escape(detail));
            out.push_str("</p>");
        }
        if let Some(request_id) = request_id {
            out.push_str("<p class=\"muted\">request id: <code>");
            out.push_str(&escape(request_id));
            out.push_str("</code></p>");
        }
        if let Some(allowed) = allowed {
            out.push_str("<div class=\"card\"><strong>Allowed methods</strong><p><code>");
            out.push_str(&escape(allowed));
            out.push_str("</code></p></div>");
        }
        if !issues.is_empty() {
            out.push_str("<div class=\"card\"><strong>Validation issues</strong>");
            for issue in issues {
                out.push_str("<div class=\"issue\"><code>");
                out.push_str(&escape(issue.pointer()));
                out.push_str("</code> ");
                out.push_str(&escape(issue.message()));
                out.push(' ');
                out.push_str("<span class=\"muted\">(");
                out.push_str(&escape(issue.code()));
                out.push_str(")</span></div>");
            }
            out.push_str("</div>");
        }
        if let Some(catalog) = &self.catalog {
            let routes = catalog.routes();
            if !routes.is_empty() {
                out.push_str("<details><summary>Registered routes</summary><div class=\"card\">");
                for route in routes.iter().take(24) {
                    out.push_str("<div><code>");
                    out.push_str(&escape(route.method.as_str()));
                    out.push(' ');
                    out.push_str(&escape(&route.path));
                    out.push_str("</code>");
                    if let Some(summary) = &route.summary {
                        out.push_str("<span class=\"muted\"> — ");
                        out.push_str(&escape(summary));
                        out.push_str("</span>");
                    }
                    out.push_str("</div>");
                }
                out.push_str("</div></details>");
            }
        }
        if let Some(panel_path) = &self.panel_path {
            out.push_str("<p><a class=\"link\" href=\"");
            out.push_str(&escape(panel_path));
            out.push_str("\">Open the developer panel</a></p>");
        }
        out.push_str("<p class=\"muted\">This page is shown only for local HTML requests in debug builds. See the terminal logs and the requested endpoint for the authoritative Problem Details response.</p></main></body></html>");
        out
    }
}

/// Whether the request accepts HTML at least as strongly as JSON.
///
/// An absent `Accept` header keeps the normal Problem Details response. The
/// shared parser honors qvalues, wildcards, media parameters, and malformed
/// ranges instead of matching the `text/html` substring.
fn accepts_html(headers: &http::HeaderMap) -> bool {
    let mut values = Vec::new();
    let mut present = false;
    for value in headers.get_all(header::ACCEPT) {
        present = true;
        let Ok(value) = value.to_str() else {
            return false;
        };
        values.push(value);
    }
    if !present {
        return false;
    }
    let accept = values.join(", ");
    let html = accepted_quality(&accept, "text/html");
    if html.quality <= 0.0 {
        return false;
    }
    let json = accepted_quality(&accept, "application/json");
    if html.quality != json.quality {
        return html.quality > json.quality;
    }
    if html.specificity != json.specificity {
        return html.specificity > json.specificity;
    }
    html.specificity > 0
}

fn parse_problem(response: &Response) -> Option<ProblemDetails> {
    let ResponseBody::Full(bytes) = response.body() else {
        return None;
    };
    serde_json::from_slice(bytes).ok()
}

fn request_host(headers: &HeaderMap, authority: Option<&str>) -> Option<String> {
    let raw = match authority {
        Some(value) => value.trim(),
        None => headers.get(header::HOST)?.to_str().ok()?.trim(),
    };
    if raw.is_empty() || raw.contains(['/', '?', '#', '@']) {
        return None;
    }
    let authority = raw.parse::<http::uri::Authority>().ok()?;
    Some(normalized_host(authority.host()))
}

fn normalized_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.to_canonical().is_loopback())
}

fn escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(host: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_str(host).unwrap());
        headers
    }

    #[test]
    fn loopback_hosts_are_exact_and_normalized() {
        assert_eq!(
            request_host(&headers("LOCALHOST.:3000"), None).as_deref(),
            Some("localhost")
        );
        assert_eq!(
            request_host(&headers("[::1]:3000"), None).as_deref(),
            Some("::1")
        );
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::ffff:127.0.0.1"));
        assert!(!is_loopback_host("localhost.evil.test"));
        assert!(!is_loopback_host("127.0.0.1.evil.test"));
        assert_eq!(
            request_host(&headers("evil.test"), None),
            Some("evil.test".into())
        );
        assert_eq!(request_host(&headers("localhost/path"), None), None);
        assert_eq!(request_host(&headers("evil.test@localhost"), None), None);
        assert_eq!(request_host(&headers(""), None), None);
    }

    #[test]
    fn request_host_falls_back_to_authority_when_host_is_absent() {
        let empty = HeaderMap::new();
        assert_eq!(
            request_host(&empty, Some("LOCALHOST.:3000")).as_deref(),
            Some("localhost")
        );
        assert_eq!(
            request_host(&empty, Some("[::ffff:127.0.0.1]:3000")).as_deref(),
            Some("::ffff:127.0.0.1")
        );
        assert_eq!(
            request_host(&empty, Some("evil.test:3000")).as_deref(),
            Some("evil.test")
        );
        assert_eq!(request_host(&empty, Some("evil.test@localhost")), None);
        assert_eq!(request_host(&empty, None), None);

        // The effective authority wins over a conflicting Host header.
        assert_eq!(
            request_host(&headers("evil.test"), Some("localhost")).as_deref(),
            Some("localhost")
        );
        assert_eq!(
            request_host(&headers("evil.test"), Some("localhost/path")),
            None
        );
        assert_eq!(
            request_host(&headers("localhost"), Some("evil.test")).as_deref(),
            Some("evil.test")
        );
    }

    #[test]
    fn host_gate_accepts_loopback_authority_and_rejects_remote_authority() {
        let page = DevErrorPage::new();
        let empty = HeaderMap::new();
        assert!(page.host_allowed(&empty, Some("localhost:3000")));
        assert!(page.host_allowed(&empty, Some("[::1]:3000")));
        assert!(page.host_allowed(&empty, Some("[::ffff:127.0.0.1]:3000")));
        assert!(!page.host_allowed(&empty, Some("evil.test:3000")));
        assert!(!page.host_allowed(&empty, None));

        let pinned = DevErrorPage::new()
            .allow_remote()
            .allowed_hosts(["dev.example"]);
        assert!(pinned.host_allowed(&empty, Some("DEV.example:3000")));
        assert!(!pinned.host_allowed(&empty, Some("evil.test:3000")));
    }
}
