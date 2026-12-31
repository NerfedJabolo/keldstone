//! SAML errors with safe HTTP mappings.

use std::fmt;

use keldstone::http::StatusCode;
use keldstone::{IntoResponse, ProblemDetails, Response};

use crate::headers::apply_sensitive_headers;

/// A SAML operation failure with a safe, bounded detail message.
///
/// Protocol errors from samael are never copied into the detail text. Callers
/// receive stable, generic messages so XML, assertion, issuer, audience, or
/// signature diagnostics cannot leak through HTTP responses or logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamlError {
    status: StatusCode,
    title: &'static str,
    detail: String,
}

impl SamlError {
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

    /// A failed or rejected SAML login.
    pub fn unauthorized(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Unauthorized", detail)
    }

    /// An authenticated caller is not allowed to perform the operation.
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "Forbidden", detail)
    }

    /// The connection, organization, or SAML state does not exist.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "Not Found", detail)
    }

    /// A conflicting configuration or duplicate identity.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "Conflict", detail)
    }

    /// An identity provider is unreachable, expired, or returned an unusable
    /// response.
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
            let mut boundary = 1024;
            while !detail.is_char_boundary(boundary) {
                boundary -= 1;
            }
            detail.truncate(boundary);
        }
        Self {
            status,
            title,
            detail,
        }
    }
}

impl fmt::Display for SamlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for SamlError {}

impl IntoResponse for SamlError {
    fn into_response(self) -> Response {
        let mut response = self.problem_details().into_response();
        apply_sensitive_headers(&mut response);
        response
    }
}

/// Result alias for SAML operations.
pub type SamlResult<T> = Result<T, SamlError>;
