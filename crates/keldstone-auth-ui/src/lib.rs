//! Embedded account UI for Keldstone's JSON auth routes.

use std::future::{Ready, ready};
use std::sync::Arc;

use keldstone::http::header::{self, HeaderValue};
use keldstone::{App, RawCtx, RawHandler, Response, RouteError};

const INDEX: &str = include_str!("../assets/index.html");
const CSS: &str = include_str!("../assets/auth.css");
const JS: &str = include_str!("../assets/auth.js");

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

    /// Set the route prefix. Trailing slashes are removed.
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

    /// Set the absolute OAuth router prefix used by provider links.
    pub fn oauth_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.oauth_prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Set the absolute passkey router prefix used by browser ceremonies.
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
        if !prefix.starts_with('/') || prefix == "/" {
            return Err(AuthUiMountError::InvalidPrefix(prefix));
        }
        let config = serde_json::json!({
            "base": &prefix,
            "oauthProviders": self.oauth_providers,
            "passkeys": self.passkeys,
            "oauthBase": self.oauth_prefix,
            "passkeyBase": self.passkey_prefix,
        })
        .to_string()
        .replace('<', "\\u003c");
        let index = Arc::<str>::from(
            INDEX
                .replace("__AUTH_BASE__", &prefix)
                .replace("__AUTH_CONFIG__", &config),
        );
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
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        ready(response)
    }
}
