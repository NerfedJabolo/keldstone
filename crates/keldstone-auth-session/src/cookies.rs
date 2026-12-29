//! Remember-me cookie helpers.

use cookie::{Cookie, SameSite};
use keldstone::CookieJar;

use crate::service::AuthConfig;

pub(crate) const SESSION_USER_KEY: &str = "__keldstone_auth_user";

pub(crate) fn remember_cookie(config: &AuthConfig, token: &str) -> Cookie<'static> {
    Cookie::build((config.remember_cookie_name.clone(), token.to_owned()))
        .path("/")
        .http_only(true)
        .secure(config.secure_cookies)
        .same_site(SameSite::Lax)
        .max_age(cookie::time::Duration::seconds(
            i64::try_from(config.remember_ttl.as_secs()).unwrap_or(i64::MAX),
        ))
        .build()
}

pub(crate) fn clear_remember_cookie(config: &AuthConfig) -> Cookie<'static> {
    Cookie::build((config.remember_cookie_name.clone(), String::new()))
        .path("/")
        .http_only(true)
        .secure(config.secure_cookies)
        .same_site(SameSite::Lax)
        .max_age(cookie::time::Duration::ZERO)
        .build()
}

pub(crate) fn read_remember(jar: &CookieJar, config: &AuthConfig) -> Option<String> {
    jar.get(&config.remember_cookie_name)
        .map(|cookie| cookie.value().to_owned())
        .filter(|value| !value.is_empty())
}
