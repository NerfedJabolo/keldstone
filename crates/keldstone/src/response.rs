//! Response wrappers and the conversion trait used by handlers.

use http::{HeaderValue, StatusCode, header};
use keldstone_core::{ProblemDetails, ResponseContract, ValidationErrors};
use keldstone_http::{Response, ResponseBody};
use serde::Serialize;

use crate::schema::{JsonSchema, document_for};

const APPLICATION_JSON: &str = "application/json";
const APPLICATION_PROBLEM_JSON: &str = "application/problem+json";

/// Convert a handler's return value into an engine response.
pub trait IntoResponse {
    /// Build the response.
    fn into_response(self) -> Response;

    /// Metadata for generated clients, or `None` for a raw/opaque response.
    ///
    /// Schema-bearing wrappers override this. Raw responses and custom response
    /// types opt out by keeping the default.
    fn contract() -> Option<ResponseContract>
    where
        Self: Sized,
    {
        None
    }
}

impl IntoResponse for Response {
    fn into_response(self) -> Response {
        self
    }
}

impl<R: IntoResponse, E: IntoResponse> IntoResponse for Result<R, E> {
    fn into_response(self) -> Response {
        match self {
            Ok(response) => response.into_response(),
            Err(error) => error.into_response(),
        }
    }

    fn contract() -> Option<ResponseContract> {
        R::contract()
    }
}

impl IntoResponse for ProblemDetails {
    fn into_response(self) -> Response {
        problem_response(&self)
    }
}

impl IntoResponse for ValidationErrors {
    fn into_response(self) -> Response {
        ProblemDetails::validation(self).into_response()
    }
}

impl IntoResponse for keldstone_http::RequestBodyError {
    fn into_response(self) -> Response {
        let (status, title) = match self {
            Self::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "Payload Too Large"),
            Self::TimedOut => (StatusCode::REQUEST_TIMEOUT, "Request Timeout"),
            Self::Incomplete | Self::Malformed => (StatusCode::BAD_REQUEST, "Bad Request"),
            Self::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
        };
        problem_response(&ProblemDetails::new(status, title))
    }
}

/// A `200 OK` JSON response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Json<T>(pub T);

impl<T> Json<T> {
    /// Wrap a value as JSON.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

impl<T: Serialize + JsonSchema> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        json_response(StatusCode::OK, &self.0)
    }

    fn contract() -> Option<ResponseContract> {
        Some(ResponseContract {
            status: StatusCode::OK.as_u16(),
            body: Some(document_for::<T>()),
            media_type: "application/json",
        })
    }
}

/// A `201 Created` JSON response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Created<T>(pub T);

impl<T> Created<T> {
    /// Wrap a value as the body of a created resource representation.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

impl<T: Serialize + JsonSchema> IntoResponse for Created<T> {
    fn into_response(self) -> Response {
        json_response(StatusCode::CREATED, &self.0)
    }

    fn contract() -> Option<ResponseContract> {
        Some(ResponseContract {
            status: StatusCode::CREATED.as_u16(),
            body: Some(document_for::<T>()),
            media_type: "application/json",
        })
    }
}

/// A `204 No Content` response with no body.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NoContent;

impl IntoResponse for NoContent {
    fn into_response(self) -> Response {
        Response::empty(StatusCode::NO_CONTENT)
    }

    fn contract() -> Option<ResponseContract> {
        Some(ResponseContract {
            status: StatusCode::NO_CONTENT.as_u16(),
            body: None,
            media_type: "application/json",
        })
    }
}

/// A `200 OK` plain-text response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text<T>(pub T);

impl<T> Text<T> {
    /// Wrap a value as plain text.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

impl<T: Into<String>> IntoResponse for Text<T> {
    fn into_response(self) -> Response {
        text_response(StatusCode::OK, "text/plain; charset=utf-8", self.0.into())
    }
}

/// A `200 OK` HTML response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Html<T>(pub T);

impl<T> Html<T> {
    /// Wrap a value as HTML.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

impl<T: Into<String>> IntoResponse for Html<T> {
    fn into_response(self) -> Response {
        text_response(StatusCode::OK, "text/html; charset=utf-8", self.0.into())
    }
}

/// A `200 OK` byte response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bytes<T>(pub T);

impl<T> Bytes<T> {
    /// Wrap a value as an opaque byte response.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

impl<T: Into<Vec<u8>>> IntoResponse for Bytes<T> {
    fn into_response(self) -> Response {
        let mut response = Response::full(StatusCode::OK, self.0.into());
        response.headers_mut().append(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        response
    }
}

/// A redirect response with a validated `Location` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redirect {
    status: StatusCode,
    location: String,
}

impl Redirect {
    /// A `303 See Other` redirect, preserving safe follow-up GET semantics.
    pub fn to(location: impl Into<String>) -> Self {
        Self::with_status(StatusCode::SEE_OTHER, location)
    }

    /// A redirect with an explicit 3xx status.
    pub fn with_status(status: StatusCode, location: impl Into<String>) -> Self {
        Self {
            status,
            location: location.into(),
        }
    }

    /// A `302 Found` redirect.
    pub fn found(location: impl Into<String>) -> Self {
        Self::with_status(StatusCode::FOUND, location)
    }

    /// A `303 See Other` redirect.
    pub fn see_other(location: impl Into<String>) -> Self {
        Self::with_status(StatusCode::SEE_OTHER, location)
    }

    /// A `307 Temporary Redirect` redirect.
    pub fn temporary(location: impl Into<String>) -> Self {
        Self::with_status(StatusCode::TEMPORARY_REDIRECT, location)
    }

    /// A `308 Permanent Redirect` redirect.
    pub fn permanent(location: impl Into<String>) -> Self {
        Self::with_status(StatusCode::PERMANENT_REDIRECT, location)
    }

    /// The response status.
    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The target location.
    pub fn location(&self) -> &str {
        &self.location
    }
}

impl IntoResponse for Redirect {
    fn into_response(self) -> Response {
        match HeaderValue::from_str(&self.location) {
            Ok(location) => Response::empty(self.status).with_header(header::LOCATION, location),
            Err(_) => internal_server_error(),
        }
    }
}

fn text_response(status: StatusCode, content_type: &'static str, body: String) -> Response {
    let mut response = Response::full(status, body.into_bytes());
    response
        .headers_mut()
        .append(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

fn json_response<T: Serialize>(status: StatusCode, value: &T) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => {
            let mut response = Response::full(status, body);
            response.headers_mut().append(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static(APPLICATION_JSON),
            );
            response
        }
        Err(_) => internal_server_error(),
    }
}

pub(crate) fn problem_response(problem: &ProblemDetails) -> Response {
    match serde_json::to_vec(problem) {
        Ok(body) => {
            let mut response = Response::new(problem.status(), ResponseBody::full(body));
            response.headers_mut().append(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static(APPLICATION_PROBLEM_JSON),
            );
            response
        }
        Err(_) => internal_server_error(),
    }
}

pub(crate) fn validation_response(errors: ValidationErrors) -> Response {
    problem_response(&ProblemDetails::validation(errors))
}

pub(crate) fn internal_server_error() -> Response {
    const BODY: &[u8] = br#"{"type":"about:blank","title":"Internal Server Error","status":500}"#;
    let mut response = Response::full(StatusCode::INTERNAL_SERVER_ERROR, BODY.to_vec());
    response.headers_mut().append(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(APPLICATION_PROBLEM_JSON),
    );
    response
}

pub(crate) fn handler_timeout() -> Response {
    problem_response(
        &ProblemDetails::new(StatusCode::GATEWAY_TIMEOUT, "Gateway Timeout")
            .with_detail("the application handler exceeded its execution budget"),
    )
}

/// A `200 OK` XML response.
#[cfg(feature = "xml")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Xml<T>(pub T);

#[cfg(feature = "xml")]
impl<T> Xml<T> {
    /// Wrap a value as XML.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

#[cfg(feature = "xml")]
impl<T: Serialize + JsonSchema> IntoResponse for Xml<T> {
    fn into_response(self) -> Response {
        match quick_xml::se::to_string(&self.0) {
            Ok(body) => xml_response(StatusCode::OK, body.into_bytes()),
            Err(_) => internal_server_error(),
        }
    }

    fn contract() -> Option<ResponseContract> {
        Some(ResponseContract {
            status: StatusCode::OK.as_u16(),
            body: Some(document_for::<T>()),
            media_type: "application/xml",
        })
    }
}

/// A `200 OK` YAML response.
#[cfg(feature = "yaml")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Yaml<T>(pub T);

#[cfg(feature = "yaml")]
impl<T> Yaml<T> {
    /// Wrap a value as YAML.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

#[cfg(feature = "yaml")]
impl<T: Serialize + JsonSchema> IntoResponse for Yaml<T> {
    fn into_response(self) -> Response {
        match yaml_serde::to_string(&self.0) {
            Ok(body) => text_response(StatusCode::OK, "application/yaml", body),
            Err(_) => internal_server_error(),
        }
    }

    fn contract() -> Option<ResponseContract> {
        Some(ResponseContract {
            status: StatusCode::OK.as_u16(),
            body: Some(document_for::<T>()),
            media_type: "application/yaml",
        })
    }
}

/// A `200 OK` MessagePack response.
#[cfg(feature = "messagepack")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessagePack<T>(pub T);

#[cfg(feature = "messagepack")]
impl<T> MessagePack<T> {
    /// Wrap a value as named-key MessagePack.
    pub fn new(value: T) -> Self {
        Self(value)
    }
}

#[cfg(feature = "messagepack")]
impl<T: Serialize + JsonSchema> IntoResponse for MessagePack<T> {
    fn into_response(self) -> Response {
        match rmp_serde::to_vec_named(&self.0) {
            Ok(body) => binary_response(StatusCode::OK, "application/msgpack", body),
            Err(_) => internal_server_error(),
        }
    }

    fn contract() -> Option<ResponseContract> {
        Some(ResponseContract {
            status: StatusCode::OK.as_u16(),
            body: Some(document_for::<T>()),
            media_type: "application/msgpack",
        })
    }
}

#[cfg(feature = "xml")]
fn xml_response(status: StatusCode, body: Vec<u8>) -> Response {
    binary_response(status, "application/xml", body)
}

#[cfg(any(feature = "xml", feature = "messagepack"))]
fn binary_response(status: StatusCode, content_type: &'static str, body: Vec<u8>) -> Response {
    let mut response = Response::full(status, body);
    response
        .headers_mut()
        .append(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}
