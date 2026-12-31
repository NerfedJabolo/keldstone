//! Authentication errors with safe HTTP mappings.

use std::fmt;
use std::time::Duration;

use http::{HeaderValue, StatusCode, header};
use keldstone::{IntoResponse, ProblemDetails, Response};

use crate::headers::apply_sensitive_headers;

/// An authentication operation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthError {
    status: StatusCode,
    title: &'static str,
    detail: String,
    retry_after: Option<u64>,
}

impl AuthError {
    /// Invalid email/password or token; deliberately generic.
    pub fn invalid_credentials() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
            "invalid credentials",
        )
    }

    /// Missing or expired authentication.
    pub fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
            "authentication required",
        )
    }

    /// The caller must perform a recent step-up authentication before the
    /// requested operation is allowed.
    pub fn step_up_required() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "Forbidden",
            "recent step-up authentication is required",
        )
    }

    /// Too many failed authentication attempts; retry after the given delay.
    ///
    /// The delay is rounded up to whole seconds in the `Retry-After` response
    /// header. The detail stays generic so locked and unknown accounts cannot
    /// be distinguished by the response body.
    pub fn too_many_requests(detail: impl Into<String>, retry_after: Duration) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "Too Many Requests", detail)
            .with_retry_after(retry_after)
    }

    /// A conflict such as an existing email address.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "Conflict", detail)
    }

    /// A generic invalid request.
    pub fn invalid_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "Bad Request", detail)
    }

    /// A forbidden operation, such as unverified email login.
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "Forbidden", detail)
    }

    /// An internal service failure without sensitive detail.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            detail,
        )
    }

    /// Replace the `Retry-After` delay, rounded up to whole seconds.
    pub fn with_retry_after(mut self, retry_after: Duration) -> Self {
        self.retry_after = Some(retry_after_seconds(retry_after));
        self
    }

    fn new(status: StatusCode, title: &'static str, detail: impl Into<String>) -> Self {
        let mut detail = detail.into();
        if detail.len() > 1024 {
            detail.truncate(detail.floor_char_boundary(1024));
        }
        Self {
            status,
            title,
            detail,
            retry_after: None,
        }
    }

    /// The HTTP status used for route responses.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The generic error detail.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// The `Retry-After` delay in whole seconds, when one is set.
    pub fn retry_after(&self) -> Option<u64> {
        self.retry_after
    }

    /// Build the RFC 9457 problem response body for this error.
    ///
    /// This is useful for guards that can only return [`ProblemDetails`].
    /// Header information such as `Retry-After` is applied by
    /// [`IntoResponse`] when the error is used as a handler error.
    pub fn problem_details(&self) -> ProblemDetails {
        ProblemDetails::new(self.status, self.title).with_detail(self.detail.clone())
    }
}

impl fmt::Display for AuthError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for AuthError {}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let retry_after = self.retry_after;
        let mut response = self.problem_details().into_response();
        if let Some(seconds) = retry_after
            && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        apply_sensitive_headers(&mut response);
        response
    }
}

fn retry_after_seconds(duration: Duration) -> u64 {
    let mut seconds = duration.as_secs();
    if duration.subsec_nanos() > 0 {
        seconds = seconds.saturating_add(1);
    }
    seconds.max(1)
}

/// Authentication result alias.
pub type AuthResult<T> = Result<T, AuthError>;

#[cfg(test)]
mod tests {
    use keldstone::IntoResponse;

    use super::*;

    #[test]
    fn too_many_requests_rounds_up_and_sets_retry_after_header() {
        let error = AuthError::too_many_requests("slow down", Duration::from_millis(1_500));
        assert_eq!(error.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(error.retry_after(), Some(2));
        let response = error.into_response();
        assert_eq!(
            response
                .headers()
                .get(&http::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("2")
        );
    }

    #[test]
    fn step_up_required_is_forbidden() {
        let error = AuthError::step_up_required();
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
        assert_eq!(error.problem_details().status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn long_multibyte_details_truncate_on_character_boundaries() {
        // 1 + 512 * 2 = 1025 bytes; byte 1024 falls inside the final "é".
        let crossing = || format!("a{}", "é".repeat(512));
        let errors = [
            AuthError::too_many_requests(crossing(), Duration::from_secs(1)),
            AuthError::conflict(crossing()),
            AuthError::invalid_request(crossing()),
            AuthError::forbidden(crossing()),
            AuthError::internal(crossing()),
        ];
        for error in errors {
            assert_eq!(error.detail().len(), 1023);
            assert!(error.detail().starts_with('a'));
        }
    }
}
