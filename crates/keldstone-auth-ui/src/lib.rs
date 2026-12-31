//! Embedded account UI for Keldstone's JSON auth routes.

use std::future::{Ready, ready};
use std::sync::Arc;

use keldstone::http::header::{self, HeaderValue};
use keldstone::{App, RawCtx, RawHandler, Response, RouteError};

const INDEX: &str = include_str!("../assets/index.html");
const CSS: &str = include_str!("../assets/auth.css");
const JS: &str = include_str!("../assets/auth.js");

/// Content-Security-Policy compatible with the embedded auth UI pages.
///
/// The embedded pages include one inline configuration script. Applications
/// that enable `SecurityHeaders` must configure this policy (or an equivalent
/// one) because the default `default-src 'none'` policy blocks the UI.
pub const RECOMMENDED_CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; \
style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; \
frame-ancestors 'none'; form-action 'self'";

/// Embedded account UI mount configuration.
#[derive(Debug, Clone)]
pub struct AuthUi {
    prefix: String,
    oauth_providers: Vec<String>,
    passkeys: bool,
    oauth_prefix: String,
    passkey_prefix: String,
}

impl Default for AuthUi {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthUi {
    /// Create an account UI at the default `/auth` prefix.
    pub fn new() -> Self {
        Self {
            prefix: "/auth".to_owned(),
            oauth_providers: Vec::new(),
            passkeys: false,
            oauth_prefix: "/auth/oauth".to_owned(),
            passkey_prefix: "/auth/passkeys".to_owned(),
        }
    }

    /// Set the root-relative route prefix. Trailing slashes are removed.
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Show OAuth provider start links on the login/register pages.
    pub fn oauth_providers<I, T>(mut self, providers: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.oauth_providers = providers
            .into_iter()
            .map(Into::into)
            .filter(|name| !name.trim().is_empty())
            .collect();
        self.oauth_providers.sort();
        self.oauth_providers.dedup();
        self
    }

    /// Enable passkey controls that call the passkey router.
    pub fn passkeys(mut self, enabled: bool) -> Self {
        self.passkeys = enabled;
        self
    }

    /// Set the root-relative OAuth router prefix used by provider links.
    pub fn oauth_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.oauth_prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Set the root-relative passkey router prefix used by browser ceremonies.
    pub fn passkey_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.passkey_prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Mount the UI's GET pages and embedded assets.
    ///
    /// Mount after `AuthRouter` when using the default prefix; the GET pages
    /// intentionally share paths with the JSON POST endpoints used by email
    /// links, but use distinct HTTP methods.
    pub fn mount<S>(&self, app: &mut App<S>) -> Result<(), AuthUiMountError>
    where
        S: Send + Sync + 'static,
    {
        let prefix = self.prefix.clone();
        for candidate in [&prefix, &self.oauth_prefix, &self.passkey_prefix] {
            if !safe_path_prefix(candidate) {
                return Err(AuthUiMountError::InvalidPrefix(candidate.clone()));
            }
        }
        let config = js_json_literal(&serde_json::json!({
            "base": &prefix,
            "oauthProviders": self.oauth_providers,
            "passkeys": self.passkeys,
            "oauthBase": self.oauth_prefix,
            "passkeyBase": self.passkey_prefix,
        }));
        let base_html = escape_html(&prefix);
        let base_js = js_json_literal(&serde_json::Value::String(prefix.clone()));
        let index = Arc::<str>::from(render_index(INDEX, &base_html, &base_js, &config));
        let css = Arc::<str>::from(CSS);
        let js = Arc::<str>::from(JS);
        let pages = [
            prefix.clone(),
            format!("{prefix}/"),
            format!("{prefix}/login"),
            format!("{prefix}/register"),
            format!("{prefix}/account"),
            format!("{prefix}/verify-email"),
            format!("{prefix}/password/forgot"),
            format!("{prefix}/password/reset"),
            format!("{prefix}/magic-link"),
        ];
        for page in pages {
            app.get(&page)
                .handle_raw(Asset::html(Arc::clone(&index)))
                .map_err(AuthUiMountError::Route)?;
        }
        app.get(&format!("{prefix}/ui.css"))
            .handle_raw(Asset::css(css))
            .map_err(AuthUiMountError::Route)?;
        app.get(&format!("{prefix}/ui.js"))
            .handle_raw(Asset::js(js))
            .map_err(AuthUiMountError::Route)?;
        Ok(())
    }
}

/// An auth UI mount failure.
#[derive(Debug)]
pub enum AuthUiMountError {
    /// The prefix is not a usable path.
    InvalidPrefix(String),
    /// A page or asset conflicted with an existing route.
    Route(RouteError),
}

impl std::fmt::Display for AuthUiMountError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPrefix(prefix) => {
                write!(formatter, "invalid auth UI prefix `{prefix}`")
            }
            Self::Route(error) => write!(formatter, "auth UI route registration failed: {error}"),
        }
    }
}

impl std::error::Error for AuthUiMountError {}

/// Reject prefixes that could escape a URL path, HTML attribute, or inline
/// JavaScript string.
fn safe_path_prefix(prefix: &str) -> bool {
    prefix.starts_with('/')
        && prefix.len() > 1
        && prefix.split('/').skip(1).all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
                })
        })
}

fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Serialize a value as a JavaScript/JSON literal that is safe inside an
/// inline `<script>` element.
fn js_json_literal(value: &serde_json::Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Substitute auth UI placeholders in one pass so inserted values are never
/// interpreted as template markers themselves.
fn render_index(template: &str, base_html: &str, base_js: &str, config: &str) -> String {
    let mut rendered = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("__AUTH_") {
        rendered.push_str(&rest[..start]);
        let marker = &rest[start..];
        if let Some(next) = marker.strip_prefix("__AUTH_BASE_HTML__") {
            rendered.push_str(base_html);
            rest = next;
        } else if let Some(next) = marker.strip_prefix("__AUTH_BASE_JS__") {
            rendered.push_str(base_js);
            rest = next;
        } else if let Some(next) = marker.strip_prefix("__AUTH_CONFIG__") {
            rendered.push_str(config);
            rest = next;
        } else {
            rendered.push_str("__AUTH_");
            rest = &marker["__AUTH_".len()..];
        }
    }
    rendered.push_str(rest);
    rendered
}

fn apply_ui_headers(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(RECOMMENDED_CSP),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

#[derive(Clone)]
struct Asset {
    body: Arc<str>,
    content_type: &'static str,
}

impl Asset {
    fn html(body: Arc<str>) -> Self {
        Self {
            body,
            content_type: "text/html; charset=utf-8",
        }
    }

    fn css(body: Arc<str>) -> Self {
        Self {
            body,
            content_type: "text/css; charset=utf-8",
        }
    }

    fn js(body: Arc<str>) -> Self {
        Self {
            body,
            content_type: "text/javascript; charset=utf-8",
        }
    }
}

impl<S: Send + Sync + 'static> RawHandler<S> for Asset {
    type Response = Response;
    type Future = Ready<Response>;

    fn call(&self, _ctx: RawCtx<S>) -> Self::Future {
        let mut response = Response::full(
            keldstone::http::StatusCode::OK,
            self.body.as_bytes().to_vec(),
        );
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(self.content_type),
        );
        apply_ui_headers(&mut response);
        ready(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_path_prefixes_reject_html_js_and_traversal_characters() {
        for prefix in ["/auth", "/auth/v2", "/auth-v2_1.0~"] {
            assert!(safe_path_prefix(prefix), "{prefix:?} should be accepted");
        }
        for prefix in [
            "",
            "/",
            "auth",
            "/auth/",
            "//auth",
            "/auth//ui",
            "/auth\"",
            "/auth'",
            "/auth</script>",
            "/auth\nlogin",
            "/auth login",
            "/auth?next=/",
            "/auth#fragment",
            "/../auth",
            "/auth/..",
            "/auth/%2e%2e",
            "/auth/\u{e9}",
        ] {
            assert!(!safe_path_prefix(prefix), "{prefix:?} should be rejected");
        }
    }

    #[test]
    fn interpolation_escapes_prefixes_and_configuration() {
        let template = "<link href=\"__AUTH_BASE_HTML__/ui.css\">\
            <script>window.__KELDSTONE_AUTH_BASE__ = __AUTH_BASE_JS__; \
            window.__KELDSTONE_AUTH_CONFIG__ = __AUTH_CONFIG__;</script>";
        let hostile = "/auth\"><script>\n";
        let base_html = escape_html(hostile);
        let base_js = js_json_literal(&serde_json::Value::String(hostile.to_owned()));
        let config = js_json_literal(&serde_json::json!({
            "base": hostile,
            "oauthProviders": ["</script><script>alert(1)</script>"],
            "note": "line\u{2028}separator&",
        }));
        let rendered = render_index(template, &base_html, &base_js, &config);
        assert!(!rendered.contains("<script>\n"));
        assert!(!rendered.contains("</script><script>"));
        assert!(!rendered.contains("line\u{2028}"));
        assert!(rendered.contains("&lt;script&gt;"));
        assert!(rendered.contains("\\u003cscript\\u003e"));
        assert!(rendered.contains("\\u2028"));
        assert!(rendered.contains("\\u0026"));
    }

    #[test]
    fn inserted_values_are_not_treated_as_placeholders() {
        let rendered = render_index(
            "__AUTH_BASE_HTML__|__AUTH_CONFIG__|__AUTH_BASE_JS__",
            "__AUTH_CONFIG__",
            "\"__AUTH_BASE_HTML__\"",
            "\"__AUTH_BASE_JS__\"",
        );
        assert_eq!(
            rendered,
            "__AUTH_CONFIG__|\"__AUTH_BASE_JS__\"|\"__AUTH_BASE_HTML__\""
        );
    }
}
