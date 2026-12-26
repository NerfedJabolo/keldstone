//! Cookie jar middleware and signed-cookie helpers.
//!
//! Enable the `cookies` feature. Register [`CookieManager`] with
//! `App::layer`/`Group::layer`, then access the request-scoped [`CookieJar`]
//! through typed extensions.

use std::sync::Arc;
use std::sync::Mutex;

use cookie::CookieJar as RawCookieJar;
pub use cookie::{Cookie, Key, SameSite};
use http::header;
use http::header::HeaderValue;

use crate::fields::request_cookie_jar;
use crate::{Middleware, NextHttp, RequestContext, ResponseFuture};

/// A request-scoped cookie jar shared with the cookie middleware.
///
/// Clones of the handle share the same jar and pending changes. Incoming
/// cookies are visible through [`CookieJar::get`]; mutations become
/// `Set-Cookie` headers when the middleware finishes the response.
#[derive(Clone)]
pub struct CookieJar {
    inner: Arc<Mutex<RawCookieJar>>,
    key: Option<Arc<Key>>,
}

impl CookieJar {
    fn new(jar: RawCookieJar, key: Option<Arc<Key>>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(jar)),
            key,
        }
    }

    /// Look up a plain or raw signed cookie value.
    pub fn get(&self, name: &str) -> Option<Cookie<'static>> {
        self.inner.lock().ok()?.get(name).cloned()
    }

    /// Look up and verify a signed cookie.
    ///
    /// Returns `None` when signing is not configured or verification fails.
    pub fn get_signed(&self, name: &str) -> Option<Cookie<'static>> {
        let key = self.key.as_ref()?;
        self.inner.lock().ok()?.signed(key).get(name)
    }

    /// Add or replace a cookie.
    pub fn add(&self, cookie: impl Into<Cookie<'static>>) {
        if let Ok(mut jar) = self.inner.lock() {
            jar.add(cookie);
        }
    }

    /// Add or replace a signed cookie.
    ///
    /// Returns [`CookieJarError::SigningKeyMissing`] when the middleware was
    /// constructed without a signing key.
    pub fn add_signed(&self, cookie: impl Into<Cookie<'static>>) -> Result<(), CookieJarError> {
        let key = self.key.as_ref().ok_or(CookieJarError::SigningKeyMissing)?;
        if let Ok(mut jar) = self.inner.lock() {
            jar.signed_mut(key).add(cookie);
            Ok(())
        } else {
            Err(CookieJarError::Unavailable)
        }
    }

    /// Remove a cookie by name, path, and domain attributes.
    pub fn remove(&self, cookie: impl Into<Cookie<'static>>) {
        if let Ok(mut jar) = self.inner.lock() {
            jar.remove(cookie);
        }
    }

    fn take_delta(&self) -> Vec<Cookie<'static>> {
        let Ok(jar) = self.inner.lock() else {
            return Vec::new();
        };
        jar.delta().cloned().collect()
    }
}

/// A cookie-jar error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieJarError {
    /// Signed cookies require a key in [`CookieManager`].
    SigningKeyMissing,
    /// The shared jar lock could not be acquired.
    Unavailable,
}

impl std::fmt::Display for CookieJarError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SigningKeyMissing => formatter.write_str("signed cookies require a signing key"),
            Self::Unavailable => formatter.write_str("cookie jar is unavailable"),
        }
    }
}

impl std::error::Error for CookieJarError {}

/// Cookie parser and `Set-Cookie` writer middleware.
pub struct CookieManager {
    key: Option<Arc<Key>>,
}

impl Default for CookieManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CookieManager {
    /// Create a cookie manager without signed-cookie support.
    pub fn new() -> Self {
        Self { key: None }
    }

    /// Enable signed cookies with the supplied signing/encryption key.
    pub fn with_signing_key(mut self, key: Key) -> Self {
        self.key = Some(Arc::new(key));
        self
    }
}

impl<S> Middleware<S> for CookieManager
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        let jar = CookieJar::new(request_cookie_jar(ctx.headers()), self.key.clone());
        ctx.extensions_mut().insert(jar.clone());
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            for cookie in jar.take_delta() {
                if let Ok(value) = HeaderValue::from_str(&cookie.to_string()) {
                    response.headers_mut().append(header::SET_COOKIE, value);
                }
            }
            response
        })
    }
}
