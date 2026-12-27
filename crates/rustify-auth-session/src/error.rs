//! Authentication errors with safe HTTP mappings.

use std::fmt;

use http::StatusCode;
use rustify::{IntoResponse, ProblemDetails, Response};

/// An authentication operation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthError {
    status: StatusCode,
    title: &'static str,
    detail: String,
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

    fn new(status: StatusCode, title: &'static str, detail: impl Into<String>) -> Self {
        let mut detail = detail.into();
        if detail.len() > 1024 {
            detail.truncate(1024);
        }
        Self {
            status,
            title,
            detail,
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
}

impl fmt::Display for AuthError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for AuthError {}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        ProblemDetails::new(self.status, self.title)
            .with_detail(self.detail)
            .into_response()
    }
}

/// Authentication result alias.
pub type AuthResult<T> = Result<T, AuthError>;
