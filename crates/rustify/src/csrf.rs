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

const CSRF_SESSION_KEY: &str = "__rustify_csrf";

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
        }
    }

    /// Change the request header carrying the CSRF token.
    pub fn header_name(mut self, header: HeaderName) -> Self {
        self.header = header;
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
                let actual = ctx
                    .headers()
                    .get(self.header.as_str())
                    .and_then(|value| std::str::from_utf8(value).ok());
                if actual.is_none_or(|actual| !constant_time_eq(actual, &expected)) {
                    return forbidden();
                }
                expected
            };
            ctx.extensions_mut().insert(CsrfToken(token));
            next.run(ctx).await
        })
    }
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
