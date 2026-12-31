//! SCIM errors with RFC 7644 error bodies and safe HTTP mappings.

use std::fmt;

use keldstone::http::{HeaderValue, StatusCode, header};
use keldstone::{IntoResponse, Response};

use crate::model::SCIM_ERROR_SCHEMA;

/// The SCIM media type used by this crate's HTTP responses.
pub const SCIM_CONTENT_TYPE: &str = "application/scim+json";

/// A SCIM operation failure.
///
/// Errors have a bounded, non-sensitive detail message and an optional SCIM
/// `scimType`. The HTTP response is a SCIM Error resource with
/// `application/scim+json` content type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScimError {
    status: StatusCode,
    scim_type: Option<&'static str>,
    detail: String,
}

impl ScimError {
    /// A malformed filter.
    pub fn invalid_filter(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, Some("invalidFilter"), detail)
    }

    /// A malformed or unsupported PATCH path.
    pub fn invalid_path(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, Some("invalidPath"), detail)
    }

    /// An attribute value that is not valid for the requested operation.
    pub fn invalid_value(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, Some("invalidValue"), detail)
    }

    /// A malformed JSON body or PATCH operation.
    pub fn invalid_syntax(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, Some("invalidSyntax"), detail)
    }

    /// A uniqueness conflict, such as a duplicate userName or externalId.
    pub fn uniqueness(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, Some("uniqueness"), detail)
    }

    /// A missing SCIM resource.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, Some("notFound"), detail)
    }

    /// Missing or invalid bearer credentials.
    pub fn unauthorized(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, None, detail)
    }

    /// The authenticated caller is not allowed to perform the operation.
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, None, detail)
    }

    /// A state conflict without a SCIM `scimType`.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, None, detail)
    }

    /// A generic internal failure without store or database detail.
    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            "SCIM operation failed",
        )
    }

    /// The HTTP status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The optional SCIM error type.
    pub fn scim_type(&self) -> Option<&'static str> {
        self.scim_type
    }

    /// The safe error detail.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Build the SCIM Error resource.
    pub fn body(&self) -> serde_json::Value {
        let mut body = serde_json::Map::new();
        body.insert(
            "schemas".to_owned(),
            serde_json::Value::Array(vec![serde_json::Value::String(
                SCIM_ERROR_SCHEMA.to_owned(),
            )]),
        );
        body.insert(
            "detail".to_owned(),
            serde_json::Value::String(self.detail.clone()),
        );
        body.insert(
            "status".to_owned(),
            serde_json::Value::String(self.status.as_u16().to_string()),
        );
        if let Some(scim_type) = self.scim_type {
            body.insert(
                "scimType".to_owned(),
                serde_json::Value::String(scim_type.to_owned()),
            );
        }
        serde_json::Value::Object(body)
    }

    fn new(status: StatusCode, scim_type: Option<&'static str>, detail: impl Into<String>) -> Self {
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
            scim_type,
            detail,
        }
    }
}

impl fmt::Display for ScimError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for ScimError {}

impl IntoResponse for ScimError {
    fn into_response(self) -> Response {
        let body = self.body();
        let mut response = match serde_json::to_vec(&body) {
            Ok(body) => Response::full(self.status, body),
            Err(_) => Response::full(
                StatusCode::INTERNAL_SERVER_ERROR,
                br#"{"schemas":["urn:ietf:params:scim:api:messages:2.0:Error"],"detail":"SCIM operation failed","status":"500"}"#.to_vec(),
            ),
        };
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static(SCIM_CONTENT_TYPE),
        );
        apply_sensitive_headers(&mut response);
        if self.status == StatusCode::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                header::HeaderValue::from_static("Bearer"),
            );
        }
        response
    }
}

/// Result alias for SCIM operations.
pub type ScimResult<T> = Result<T, ScimError>;

/// Build a `application/scim+json` response from a JSON value.
pub(crate) fn scim_json_response(status: StatusCode, body: &serde_json::Value) -> Response {
    match serde_json::to_vec(body) {
        Ok(bytes) => {
            let mut response = Response::full(status, bytes);
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static(SCIM_CONTENT_TYPE),
            );
            apply_sensitive_headers(&mut response);
            response
        }
        Err(_) => ScimError::internal().into_response(),
    }
}

/// SCIM resources and tokens contain provisioning data and must not be cached
/// or MIME-sniffed.
fn apply_sensitive_headers(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_have_scim_shapes_and_statuses() {
        let error = ScimError::invalid_filter("bad filter");
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.scim_type(), Some("invalidFilter"));
        let body = error.body();
        assert_eq!(body["status"], "400");
        assert_eq!(body["scimType"], "invalidFilter");
    }

    #[test]
    fn long_details_are_bounded() {
        let error = ScimError::invalid_value("x".repeat(2_000));
        assert_eq!(error.detail().len(), 1024);
    }

    #[test]
    fn multibyte_details_truncate_on_a_character_boundary() {
        let error = ScimError::invalid_value("é".repeat(2_000));
        assert!(error.detail().len() <= 1024);
        assert!(error.detail().is_char_boundary(error.detail().len()));
    }
}
