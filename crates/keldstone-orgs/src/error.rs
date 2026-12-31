//! Organization errors with safe HTTP mappings.

use std::fmt;

use keldstone::http::StatusCode;
use keldstone::{IntoResponse, ProblemDetails, Response};

/// An organization operation failure with a safe, bounded detail message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgError {
    status: StatusCode,
    title: &'static str,
    detail: String,
}

impl OrgError {
    /// A malformed request or domain value.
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

    /// The caller is authenticated but the organization policy denies the
    /// operation.
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "Forbidden", detail)
    }

    /// The organization, membership, or invitation does not exist for this
    /// caller.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "Not Found", detail)
    }

    /// A state conflict such as an existing membership or the last owner
    /// constraint.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "Conflict", detail)
    }

    /// A generic invalid, expired, revoked, or already-used invitation token.
    ///
    /// The detail deliberately does not distinguish these cases.
    pub fn invitation_invalid() -> Self {
        Self::invalid_input("invitation token is invalid or expired")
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

impl fmt::Display for OrgError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for OrgError {}

impl IntoResponse for OrgError {
    fn into_response(self) -> Response {
        self.problem_details().into_response()
    }
}

/// Result alias for organization operations.
pub type OrgResult<T> = Result<T, OrgError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_have_stable_statuses_and_problem_bodies() {
        let invalid = OrgError::invitation_invalid();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        assert_eq!(invalid.problem_details().status(), StatusCode::BAD_REQUEST);
        assert_eq!(OrgError::forbidden("no").status(), StatusCode::FORBIDDEN);
        assert_eq!(
            OrgError::internal("store failed").status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn long_details_are_bounded() {
        let error = OrgError::invalid_input("x".repeat(2_000));
        assert_eq!(error.detail().len(), 1024);
    }

    #[test]
    fn long_multibyte_details_truncate_on_character_boundaries() {
        // 1 + 512 * 2 = 1025 bytes; byte 1024 falls inside the final "é".
        let crossing = || format!("a{}", "é".repeat(512));
        let errors = [
            OrgError::invalid_input(crossing()),
            OrgError::forbidden(crossing()),
            OrgError::not_found(crossing()),
            OrgError::conflict(crossing()),
            OrgError::internal(crossing()),
        ];
        for error in errors {
            assert_eq!(error.detail().len(), 1023);
            assert!(error.detail().starts_with('a'));
        }
    }
}
