//! Borrowed request header and cookie access for input contracts.

use cookie::Cookie;
#[cfg(feature = "cookies")]
use cookie::CookieJar;
use keldstone_core::{InputError, RequestFields};
use keldstone_http::RequestHeaders;

pub(crate) struct RequestFieldSource<'a> {
    headers: RequestHeaders<'a>,
}

#[cfg(feature = "cookies")]
/// Build the request cookie jar from the `Cookie` headers.
///
/// Browsers order cookie pairs with the most specific path first (RFC 6265), so
/// the first occurrence of a name wins and later duplicates are ignored. This
/// keeps a trailing same-name cookie from overriding a session or signed
/// cookie; contract cookie extraction for scalar fields rejects duplicates
/// separately.
pub(crate) fn request_cookie_jar(headers: RequestHeaders<'_>) -> CookieJar {
    let mut jar = CookieJar::new();
    for header in headers.iter() {
        if !header.name_eq_ignore_ascii_case("cookie") {
            continue;
        }
        let Ok(text) = std::str::from_utf8(header.value) else {
            continue;
        };
        for cookie in Cookie::split_parse(text).flatten() {
            if jar.get(cookie.name()).is_some() {
                continue;
            }
            jar.add_original(Cookie::new(
                cookie.name().to_owned(),
                cookie.value().to_owned(),
            ));
        }
    }
    jar
}

impl<'a> RequestFieldSource<'a> {
    pub(crate) fn new(headers: RequestHeaders<'a>) -> Self {
        Self { headers }
    }
}

impl RequestFields for RequestFieldSource<'_> {
    fn header<'a>(&'a self, name: &str, visit: &mut dyn FnMut(&'a [u8])) -> Result<(), InputError> {
        for header in self.headers.iter() {
            if header.name_eq_ignore_ascii_case(name) {
                visit(header.value);
            }
        }
        Ok(())
    }

    fn cookie<'a>(&'a self, name: &str, visit: &mut dyn FnMut(&'a [u8])) -> Result<(), InputError> {
        for header in self.headers.iter() {
            if !header.name_eq_ignore_ascii_case("cookie") {
                continue;
            }
            let text = std::str::from_utf8(header.value).map_err(|_| {
                InputError::new("invalid_encoding", "cookie header is not valid UTF-8")
            })?;
            for parsed in Cookie::split_parse(text) {
                if let Ok(cookie) = parsed
                    && cookie.name() == name
                    && let Some(value) = cookie.value_raw()
                {
                    visit(value.as_bytes());
                }
            }
        }
        Ok(())
    }
}
