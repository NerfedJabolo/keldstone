//! Response wrappers and the conversion trait used by handlers.

use http::{StatusCode, header};
use rustify_core::{ProblemDetails, ResponseContract, ValidationErrors};
use rustify_http::{Response, ResponseBody};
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
        })
    }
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
