//! Safe, stable errors for API Gateway event handling.

use std::fmt;

use http::StatusCode;
use serde_json::Value;

use crate::response::{LambdaResponse, LambdaResponseFormat};

/// An API Gateway event conversion or invocation failure.
///
/// Errors intentionally carry no underlying parser, request-builder, or stream
/// error detail. `Display` and [`LambdaError::to_response`] expose only the
/// stable error code and, for limit failures, the configured limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LambdaError {
    /// The event or one of its fields was malformed or unsupported.
    InvalidEvent,
    /// The decoded request body exceeded the configured limit.
    RequestBodyTooLarge {
        /// The configured maximum number of request body bytes.
        limit: usize,
    },
    /// The request headers exceeded the configured total byte limit.
    HeadersTooLarge {
        /// The configured maximum total header name and value bytes.
        limit: usize,
    },
    /// The request contained more header fields than configured.
    TooManyHeaders {
        /// The configured maximum number of header fields.
        limit: usize,
    },
    /// The buffered application response body exceeded the configured limit.
    ResponseBodyTooLarge {
        /// The configured maximum number of response body bytes.
        limit: usize,
    },
    /// The application request pipeline or its body stream failed.
    InvocationFailed,
}

impl LambdaError {
    /// A stable, safe error code suitable for logs and JSON responses.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidEvent => "invalid_event",
            Self::RequestBodyTooLarge { .. } => "request_body_too_large",
            Self::HeadersTooLarge { .. } => "headers_too_large",
            Self::TooManyHeaders { .. } => "too_many_headers",
            Self::ResponseBodyTooLarge { .. } => "response_body_too_large",
            Self::InvocationFailed => "invocation_failed",
        }
    }

    /// The safe HTTP status code that should be returned to the client.
    pub fn status_code(&self) -> u16 {
        self.status().as_u16()
    }

    /// Build a safe Lambda response describing this error.
    ///
    /// The response uses the generic API Gateway proxy shape (`statusCode`,
    /// `headers`, `body`, and `isBase64Encoded`) accepted by both HTTP API v2
    /// and REST API v1. The body is a small JSON document containing only the
    /// stable error code; no parser or application detail is included.
    pub fn to_response(&self) -> LambdaResponse {
        let body = serde_json::json!({ "error": self.code() })
            .to_string()
            .into_bytes();
        LambdaResponse::new(
            LambdaResponseFormat::HttpApiV2,
            self.status(),
            vec![("content-type".to_owned(), "application/json".to_owned())],
            body,
        )
    }

    /// Convert this error into a safe API Gateway response JSON value.
    pub fn to_value(&self) -> Value {
        self.to_response().to_value()
    }

    fn status(&self) -> StatusCode {
        match self {
            Self::InvalidEvent => StatusCode::BAD_REQUEST,
            Self::RequestBodyTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::HeadersTooLarge { .. } | Self::TooManyHeaders { .. } => {
                StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE
            }
            Self::ResponseBodyTooLarge { .. } | Self::InvocationFailed => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }
}

impl fmt::Display for LambdaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEvent => formatter.write_str("invalid API Gateway event"),
            Self::RequestBodyTooLarge { limit } => {
                write!(
                    formatter,
                    "request body exceeds the configured {limit}-byte limit"
                )
            }
            Self::HeadersTooLarge { limit } => {
                write!(
                    formatter,
                    "request headers exceed the configured {limit}-byte limit"
                )
            }
            Self::TooManyHeaders { limit } => {
                write!(
                    formatter,
                    "request exceeds the configured {limit}-header limit"
                )
            }
            Self::ResponseBodyTooLarge { limit } => {
                write!(
                    formatter,
                    "response body exceeds the configured {limit}-byte limit"
                )
            }
            Self::InvocationFailed => formatter.write_str("application invocation failed"),
        }
    }
}

impl std::error::Error for LambdaError {}
