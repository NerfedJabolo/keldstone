//! Session-backed CSRF protection.
//!
//! Enable the `csrf` feature and register [`Sessions`](crate::sessions::Sessions)
//! before [`Csrf`]. Safe methods create/expose a token; unsafe methods require
//! that token in the configured header.

use http::header::HeaderName;
use http::{HeaderValue, Method, StatusCode};
use subtle::ConstantTimeEq;
use uuid::Uuid;

use crate::ProblemDetails;
use crate::sessions::Session;
use crate::{Middleware, NextHttp, RequestContext, ResponseFuture};

const CSRF_SESSION_KEY: &str = "__keldstone_csrf";

/// The current request's CSRF token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsrfToken(pub String);

impl CsrfToken {
    /// Borrow the token string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// CSRF middleware using a token stored in the server-side session.
pub struct Csrf {
    header: HeaderName,
    form_field: Option<String>,
    max_form_bytes: usize,
}

impl Default for Csrf {
    fn default() -> Self {
        Self::new()
    }
}

impl Csrf {
    /// Create CSRF middleware checking `x-csrf-token`.
    pub fn new() -> Self {
        Self {
            header: HeaderName::from_static("x-csrf-token"),
            form_field: None,
            max_form_bytes: 64 * 1024,
        }
    }

    /// Change the request header carrying the CSRF token.
    pub fn header_name(mut self, header: HeaderName) -> Self {
        self.header = header;
        self
    }

    /// Also accept the token from a buffered URL-encoded form field.
    pub fn form_field(mut self, field: impl Into<String>) -> Self {
        self.form_field = Some(field.into());
        self
    }

    /// Bound the URL-encoded form body parsed for a CSRF token.
    pub fn max_form_bytes(mut self, bytes: usize) -> Self {
        self.max_form_bytes = bytes;
        self
    }
}

impl<S> Middleware<S> for Csrf
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let Some(session) = ctx.extensions().get::<Session>().cloned() else {
                return crate::response::internal_server_error();
            };
            let existing = session.get::<String>(CSRF_SESSION_KEY);
            let token = if is_safe_method(ctx.method()) {
                let token = existing.unwrap_or_else(|| Uuid::new_v4().to_string());
                if session.get::<String>(CSRF_SESSION_KEY).is_none() {
                    let _ = session.set(CSRF_SESSION_KEY, &token);
                }
                token
            } else {
                let Some(expected) = existing else {
                    return forbidden();
                };
                let mut csrf_headers = ctx
                    .headers()
                    .iter()
                    .filter(|header| header.name_eq_ignore_ascii_case(self.header.as_str()));
                let header = csrf_headers.next().map(|header| header.value);
                let duplicate_header = csrf_headers.next().is_some();
                let matches = !duplicate_header
                    && match header {
                        Some(value) => std::str::from_utf8(value)
                            .is_ok_and(|actual| constant_time_eq(actual, &expected)),
                        None => self.form_field.as_deref().is_some_and(|field| {
                            form_token_matches(&ctx, field, &expected, self.max_form_bytes)
                        }),
                    };
                if !matches {
                    return forbidden();
                }
                expected
            };
            ctx.extensions_mut().insert(CsrfToken(token));
            next.run(ctx).await
        })
    }
}

fn form_token_matches<S>(
    ctx: &RequestContext<'_, S>,
    field: &str,
    expected: &str,
    max_form_bytes: usize,
) -> bool {
    if ctx.request().body_stream().is_some() {
        return false;
    }
    let body = ctx.body();
    if body.is_empty() || body.len() > max_form_bytes {
        return false;
    }
    let content_type = ctx
        .headers()
        .get("content-type")
        .and_then(|value| std::str::from_utf8(value).ok())
        .unwrap_or_default();
    let media = content_type.split(';').next().unwrap_or_default().trim();
    if !media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return false;
    }
    let mut seen = false;
    let mut matched = false;
    for (name, value) in form_urlencoded::parse(body) {
        if name != field {
            continue;
        }
        if seen {
            return false;
        }
        seen = true;
        matched = constant_time_eq(value.as_ref(), expected);
    }
    seen && matched
}

fn is_safe_method(method: &Method) -> bool {
    *method == Method::GET
        || *method == Method::HEAD
        || *method == Method::OPTIONS
        || *method == Method::TRACE
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    left.len() == right.len() && bool::from(left.ct_eq(right))
}

fn forbidden() -> crate::Response {
    let mut response = crate::response::problem_response(
        &ProblemDetails::new(StatusCode::FORBIDDEN, "Forbidden")
            .with_detail("CSRF token is missing or invalid"),
    );
    response.headers_mut().insert(
        http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    response
}
