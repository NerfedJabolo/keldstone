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
    #[cfg(feature = "private-cookies")]
    private_keys: Vec<Arc<Key>>,
}

impl CookieJar {
    fn new(
        jar: RawCookieJar,
        key: Option<Arc<Key>>,
        #[cfg(feature = "private-cookies")] private_keys: Vec<Arc<Key>>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(jar)),
            key,
            #[cfg(feature = "private-cookies")]
            private_keys,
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

    /// Look up and decrypt a private cookie.
    ///
    /// The current private key is tried first, then configured previous keys.
    /// A cookie verified with a previous key is re-encrypted with the current
    /// key and marked as a pending `Set-Cookie` change. Returns `None` when no
    /// private key is configured or decryption fails.
    #[cfg(feature = "private-cookies")]
    pub fn get_private(&self, name: &str) -> Option<Cookie<'static>> {
        let current = self.private_keys.first()?;
        let mut jar = self.inner.lock().ok()?;
        if let Some(cookie) = jar.private(current.as_ref()).get(name) {
            return Some(cookie);
        }
        for key in self.private_keys.iter().skip(1) {
            if let Some(cookie) = jar.private(key.as_ref()).get(name) {
                let reissued = cookie.clone();
                jar.private_mut(current.as_ref()).add(reissued);
                return Some(cookie);
            }
        }
        None
    }

    /// Add or replace a private cookie.
    ///
    /// The value is encrypted with authenticated encryption through the
    /// maintained `cookie` crate. Returns [`CookieJarError::PrivateKeyMissing`]
    /// when no private key is configured.
    #[cfg(feature = "private-cookies")]
    pub fn add_private(&self, cookie: impl Into<Cookie<'static>>) -> Result<(), CookieJarError> {
        let key = self
            .private_keys
            .first()
            .ok_or(CookieJarError::PrivateKeyMissing)?;
        if let Ok(mut jar) = self.inner.lock() {
            jar.private_mut(key.as_ref()).add(cookie);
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

#[cfg(feature = "fuzz")]
pub(crate) fn fuzz_cookie_header(input: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(input) else {
        return false;
    };
    let mut raw = RawCookieJar::new();
    let mut names = Vec::new();
    for cookie in Cookie::split_parse(text).flatten() {
        names.push(cookie.name().to_owned());
        raw.add_original(Cookie::new(
            cookie.name().to_owned(),
            cookie.value().to_owned(),
        ));
    }
    let current = Key::from(&[7_u8; 64]);
    let previous = Key::from(&[1_u8; 64]);
    let jar = CookieJar::new(
        raw,
        Some(Arc::new(current.clone())),
        vec![Arc::new(current), Arc::new(previous)],
    );
    for name in names {
        let _ = jar.get_signed(&name);
        let _ = jar.get_private(&name);
    }
    true
}

/// A cookie-jar error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieJarError {
    /// Signed cookies require a key in [`CookieManager`].
    SigningKeyMissing,
    /// Private cookies require an encryption key in [`CookieManager`].
    PrivateKeyMissing,
    /// The shared jar lock could not be acquired.
    Unavailable,
}

impl std::fmt::Display for CookieJarError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SigningKeyMissing => formatter.write_str("signed cookies require a signing key"),
            Self::PrivateKeyMissing => {
                formatter.write_str("private cookies require an encryption key")
            }
            Self::Unavailable => formatter.write_str("cookie jar is unavailable"),
        }
    }
}

impl std::error::Error for CookieJarError {}

/// Cookie parser and `Set-Cookie` writer middleware.
pub struct CookieManager {
    key: Option<Arc<Key>>,
    #[cfg(feature = "private-cookies")]
    private_keys: Vec<Arc<Key>>,
}

impl Default for CookieManager {
    fn default() -> Self {
        Self::new()
    }
}

impl CookieManager {
    /// Create a cookie manager without signed-cookie support.
    pub fn new() -> Self {
        Self {
            key: None,
            #[cfg(feature = "private-cookies")]
            private_keys: Vec::new(),
        }
    }

    /// Enable signed cookies with the supplied signing key.
    pub fn with_signing_key(mut self, key: Key) -> Self {
        self.key = Some(Arc::new(key));
        self
    }

    /// Enable private cookies with the supplied encryption key.
    ///
    /// The signing and encryption keys are intentionally separate builder
    /// inputs so applications can rotate and isolate them independently.
    #[cfg(feature = "private-cookies")]
    pub fn with_private_key(mut self, key: Key) -> Self {
        self.private_keys.insert(0, Arc::new(key));
        self
    }

    /// Accept a previous private-cookie encryption key.
    ///
    /// Cookies verified by a previous key are re-encrypted with the current key.
    #[cfg(feature = "private-cookies")]
    pub fn with_previous_private_key(mut self, key: Key) -> Self {
        self.private_keys.push(Arc::new(key));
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
        #[cfg(feature = "private-cookies")]
        let jar = CookieJar::new(
            request_cookie_jar(ctx.headers()),
            self.key.clone(),
            self.private_keys.clone(),
        );
        #[cfg(not(feature = "private-cookies"))]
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
