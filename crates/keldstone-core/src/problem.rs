//! RFC 9457 problem details and validation issue types.

use std::fmt;

use http::StatusCode;
use serde::{Deserialize, Serialize};

/// One reason a request input failed validation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pointer: String,
    code: String,
    message: String,
}

impl ValidationIssue {
    /// Construct a validation issue.
    ///
    /// `pointer` identifies the input part and field, for example
    /// `#/query/page` or `#/body/user/name`.
    pub fn new(
        pointer: impl Into<String>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            pointer: pointer.into(),
            code: code.into(),
            message: message.into(),
        }
    }

    /// The input location this issue describes.
    pub fn pointer(&self) -> &str {
        &self.pointer
    }

    /// A stable, machine-readable issue code.
    pub fn code(&self) -> &str {
        &self.code
    }

    /// A human-readable explanation.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// A non-empty collection of validation issues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationErrors(Vec<ValidationIssue>);

impl ValidationErrors {
    /// Wrap one or more issues.
    pub fn new(issues: Vec<ValidationIssue>) -> Self {
        Self(issues)
    }

    /// Borrow the issues.
    pub fn issues(&self) -> &[ValidationIssue] {
        &self.0
    }

    /// Consume the collection and return the issues.
    pub fn into_issues(self) -> Vec<ValidationIssue> {
        self.0
    }
}

impl From<ValidationIssue> for ValidationErrors {
    fn from(issue: ValidationIssue) -> Self {
        Self(vec![issue])
    }
}

impl From<Vec<ValidationIssue>> for ValidationErrors {
    fn from(issues: Vec<ValidationIssue>) -> Self {
        Self(issues)
    }
}

impl fmt::Display for ValidationErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} validation issue(s)", self.0.len())
    }
}

impl std::error::Error for ValidationErrors {}

/// An RFC 9457 Problem Details object.
///
/// The instance is serialized as `application/problem+json`; the optional
/// fields are omitted when absent. The `errors` member is a Keldstone-defined
/// extension carrying request validation issues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProblemDetails {
    #[serde(rename = "type")]
    type_uri: Box<str>,
    title: Box<str>,
    status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instance: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    errors: Vec<ValidationIssue>,
}

impl ProblemDetails {
    /// Create a problem for an HTTP status and title.
    pub fn new(status: StatusCode, title: impl Into<String>) -> Self {
        Self {
            type_uri: "about:blank".into(),
            title: title.into().into_boxed_str(),
            status: status.as_u16(),
            detail: None,
            instance: None,
            errors: Vec::new(),
        }
    }

    /// Create a canonical problem for an HTTP status without a detail message.
    fn canonical(status: StatusCode, detail: impl Into<String>) -> Self {
        Self::new(status, status.canonical_reason().unwrap_or("Error")).with_detail(detail)
    }

    /// Create a 400 Bad Request problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include secrets, request bodies,
    /// or raw internal error values.
    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::BAD_REQUEST, detail)
    }

    /// Create a 401 Unauthorized problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include secrets, credentials, or
    /// raw internal error values.
    pub fn unauthorized(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::UNAUTHORIZED, detail)
    }

    /// Create a 403 Forbidden problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include secrets or internal
    /// authorization policy details.
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::FORBIDDEN, detail)
    }

    /// Create a 404 Not Found problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include request bodies, secrets,
    /// or internal lookup errors.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::NOT_FOUND, detail)
    }

    /// Create a 405 Method Not Allowed problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text.
    pub fn method_not_allowed(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::METHOD_NOT_ALLOWED, detail)
    }

    /// Create a 408 Request Timeout problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text.
    pub fn request_timeout(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::REQUEST_TIMEOUT, detail)
    }

    /// Create a 409 Conflict problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include raw database or internal
    /// conflict errors.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::CONFLICT, detail)
    }

    /// Create a 413 Payload Too Large problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text.
    pub fn payload_too_large(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::PAYLOAD_TOO_LARGE, detail)
    }

    /// Create a 415 Unsupported Media Type problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text.
    pub fn unsupported_media_type(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::UNSUPPORTED_MEDIA_TYPE, detail)
    }

    /// Create a 422 Unprocessable Entity problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. For field-level validation issues, use
    /// [`ProblemDetails::validation`] instead and attach
    /// [`ProblemDetails::with_errors`].
    pub fn unprocessable_entity(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::UNPROCESSABLE_ENTITY, detail)
    }

    /// Create a 429 Too Many Requests problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include account identifiers,
    /// tokens, or internal rate-limit state.
    pub fn too_many_requests(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::TOO_MANY_REQUESTS, detail)
    }

    /// Create a 500 Internal Server Error problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member.
    /// Prefer generic, safe text; never include secrets, tokens, request
    /// bodies, or raw internal error values. Development diagnostics belong in
    /// the optional `dev-errors` feature or logs, not in this message.
    pub fn internal(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::INTERNAL_SERVER_ERROR, detail)
    }

    /// Create a 502 Bad Gateway problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include upstream URLs,
    /// credentials, or raw upstream errors.
    pub fn bad_gateway(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::BAD_GATEWAY, detail)
    }

    /// Create a 503 Service Unavailable problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include dependency credentials,
    /// hostnames, or raw connection errors.
    pub fn service_unavailable(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::SERVICE_UNAVAILABLE, detail)
    }

    /// Create a 504 Gateway Timeout problem.
    ///
    /// `detail` is returned to clients as the Problem Details `detail` member,
    /// so pass safe, user-facing text. Do not include upstream URLs,
    /// credentials, or raw transport errors.
    pub fn gateway_timeout(detail: impl Into<String>) -> Self {
        Self::canonical(StatusCode::GATEWAY_TIMEOUT, detail)
    }

    /// Create a 400 Bad Request problem from validation errors.
    pub fn validation(errors: impl Into<ValidationErrors>) -> Self {
        let mut problem = Self::new(StatusCode::BAD_REQUEST, "Bad Request");
        problem.errors = errors.into().into_issues();
        problem
    }

    /// Set the problem type URI.
    pub fn with_type(mut self, type_uri: impl Into<String>) -> Self {
        self.type_uri = type_uri.into().into_boxed_str();
        self
    }

    /// Add human-readable detail.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into().into_boxed_str());
        self
    }

    /// Set the instance URI for this occurrence.
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.instance = Some(instance.into().into_boxed_str());
        self
    }

    /// Attach validation issues.
    pub fn with_errors(mut self, errors: impl Into<ValidationErrors>) -> Self {
        self.errors = errors.into().into_issues();
        self
    }

    /// The problem type URI.
    pub fn type_uri(&self) -> &str {
        &self.type_uri
    }

    /// The short summary.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The HTTP status.
    pub fn status(&self) -> StatusCode {
        StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }

    /// Optional detail text.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Optional instance identifier.
    pub fn instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }

    /// Validation issues attached to this problem.
    pub fn errors(&self) -> &[ValidationIssue] {
        &self.errors
    }
}

impl fmt::Display for ProblemDetails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.status, self.title, self.type_uri)
    }
}

impl std::error::Error for ProblemDetails {}

#[cfg(test)]
mod tests {
    use super::{ProblemDetails, ValidationErrors, ValidationIssue};
    use http::StatusCode;

    #[test]
    fn canonical_constructors_set_status_title_and_detail() {
        let cases = [
            (
                ProblemDetails::bad_request("bad input"),
                StatusCode::BAD_REQUEST,
                "Bad Request",
            ),
            (
                ProblemDetails::unauthorized("sign in first"),
                StatusCode::UNAUTHORIZED,
                "Unauthorized",
            ),
            (
                ProblemDetails::forbidden("not allowed"),
                StatusCode::FORBIDDEN,
                "Forbidden",
            ),
            (
                ProblemDetails::not_found("no such user"),
                StatusCode::NOT_FOUND,
                "Not Found",
            ),
            (
                ProblemDetails::method_not_allowed("use POST"),
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
            ),
            (
                ProblemDetails::request_timeout("deadline exceeded"),
                StatusCode::REQUEST_TIMEOUT,
                "Request Timeout",
            ),
            (
                ProblemDetails::conflict("already exists"),
                StatusCode::CONFLICT,
                "Conflict",
            ),
            (
                ProblemDetails::payload_too_large("body is too large"),
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
            ),
            (
                ProblemDetails::unsupported_media_type("send JSON"),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Media Type",
            ),
            (
                ProblemDetails::unprocessable_entity("semantically invalid"),
                StatusCode::UNPROCESSABLE_ENTITY,
                "Unprocessable Entity",
            ),
            (
                ProblemDetails::too_many_requests("slow down"),
                StatusCode::TOO_MANY_REQUESTS,
                "Too Many Requests",
            ),
            (
                ProblemDetails::internal("something went wrong"),
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
            ),
            (
                ProblemDetails::bad_gateway("upstream failed"),
                StatusCode::BAD_GATEWAY,
                "Bad Gateway",
            ),
            (
                ProblemDetails::service_unavailable("try again later"),
                StatusCode::SERVICE_UNAVAILABLE,
                "Service Unavailable",
            ),
            (
                ProblemDetails::gateway_timeout("upstream timed out"),
                StatusCode::GATEWAY_TIMEOUT,
                "Gateway Timeout",
            ),
        ];

        for (problem, status, title) in cases {
            assert_eq!(problem.status(), status);
            assert_eq!(problem.title(), title);
            assert!(problem.detail().is_some());
            assert_eq!(problem.type_uri(), "about:blank");
            assert!(problem.errors().is_empty());
        }
    }

    #[test]
    fn validation_constructor_keeps_existing_shape() {
        let problem =
            ProblemDetails::validation(ValidationErrors::new(vec![ValidationIssue::new(
                "#/body/name",
                "too_short",
                "name is too short",
            )]));
        assert_eq!(problem.status(), StatusCode::BAD_REQUEST);
        assert_eq!(problem.title(), "Bad Request");
        assert_eq!(problem.errors().len(), 1);
        assert_eq!(problem.errors()[0].code(), "too_short");
    }

    #[test]
    fn serialized_problems_without_errors_round_trip() {
        let problem = ProblemDetails::internal("something went wrong");
        let json = serde_json::to_string(&problem).unwrap();
        assert!(!json.contains("\"errors\""));
        let decoded: ProblemDetails = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, problem);

        let validation =
            ProblemDetails::validation(ValidationErrors::new(vec![ValidationIssue::new(
                "#/body/name",
                "too_short",
                "name is too short",
            )]));
        let json = serde_json::to_string(&validation).unwrap();
        assert!(json.contains("\"errors\""));
        let decoded: ProblemDetails = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, validation);
    }
}
