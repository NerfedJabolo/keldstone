//! Typed error-response contracts for routes.
//!
//! An error type declares the Problem Details responses it can emit. Route
//! builders attach that metadata explicitly with `.errors::<E>()`, so error
//! responses appear in the route catalog, OpenAPI, and manifest v6 without
//! inferring types from a handler's return type.

use http::StatusCode;
use serde::Serialize;

use crate::response::IntoResponse;

/// One declared error response for a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorResponse {
    /// HTTP status emitted for this error.
    pub status: u16,
    /// Stable problem type URI.
    #[serde(rename = "type")]
    pub type_uri: &'static str,
    /// Short human-readable problem title.
    pub title: &'static str,
    /// Optional longer description for documentation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<&'static str>,
}

impl ErrorResponse {
    /// Build one error response description.
    pub const fn new(
        status: u16,
        type_uri: &'static str,
        title: &'static str,
        description: Option<&'static str>,
    ) -> Self {
        Self {
            status,
            type_uri,
            title,
            description,
        }
    }

    /// The HTTP status as a [`StatusCode`].
    pub fn status_code(&self) -> StatusCode {
        StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

/// An error type whose responses can be declared on a route.
///
/// Implement this manually for dynamic Problem Details. The
/// `#[derive(ApiError)]` macro covers unit variants and unit structs with
/// static metadata and generates [`IntoResponse`] through
/// [`ProblemDetails`](crate::ProblemDetails).
pub trait ApiError: IntoResponse + Send + Sync + 'static {
    /// Error responses declared by this type.
    const RESPONSES: &'static [ErrorResponse];
}
