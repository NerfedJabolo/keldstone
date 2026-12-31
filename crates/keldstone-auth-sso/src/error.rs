//! SSO errors with safe HTTP mappings.

use std::fmt;

use keldstone::http::StatusCode;
use keldstone::{IntoResponse, ProblemDetails, Response};

/// An SSO operation failure with a safe, bounded detail message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoError {
    status: StatusCode,
    title: &'static str,
    detail: String,
}

impl SsoError {
    /// A malformed request or invalid connection configuration.
    pub fn invalid_input(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "Bad Request", detail)
    }

    /// Missing authentication.
    pub fn unauthenticated() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "Unauthorized",
            "authentication required",
        )
    }

    /// A failed or rejected login.
    pub fn unauthorized(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Unauthorized", detail)
    }

    /// An authenticated caller is not allowed to perform the operation.
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "Forbidden", detail)
    }

    /// The connection, organization, or SSO state does not exist.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "Not Found", detail)
    }

    /// A conflicting configuration, duplicate identity, or ambiguous domain.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "Conflict", detail)
    }

    /// An identity provider is unreachable or returned an unusable response.
    pub fn bad_gateway(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, "Bad Gateway", detail)
    }

    /// An internal failure without store or database detail.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            detail,
        )
    }

    /// The HTTP status used for route responses.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The safe error detail.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Build the RFC 9457 problem response body for this error.
    pub fn problem_details(&self) -> ProblemDetails {
        ProblemDetails::new(self.status, self.title).with_detail(self.detail.clone())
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
        }
    }
}

impl fmt::Display for SsoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for SsoError {}

impl IntoResponse for SsoError {
    fn into_response(self) -> Response {
        self.problem_details().into_response()
    }
}

/// Result alias for SSO operations.
pub type SsoResult<T> = Result<T, SsoError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_multibyte_details_truncate_on_character_boundaries() {
        // 1 + 512 * 2 = 1025 bytes; byte 1024 falls inside the final "é".
        let crossing = || format!("a{}", "é".repeat(512));
        let errors = [
            SsoError::invalid_input(crossing()),
            SsoError::unauthorized(crossing()),
            SsoError::forbidden(crossing()),
            SsoError::not_found(crossing()),
            SsoError::conflict(crossing()),
            SsoError::bad_gateway(crossing()),
            SsoError::internal(crossing()),
        ];
        for error in errors {
            assert_eq!(error.detail().len(), 1023);
            assert!(error.detail().starts_with('a'));
        }
    }

    #[test]
    fn short_details_are_preserved() {
        assert_eq!(SsoError::invalid_input("boom").detail(), "boom");
    }
}
