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
    #[serde(skip_serializing_if = "Vec::is_empty")]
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
