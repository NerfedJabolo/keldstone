//! AWS Lambda / API Gateway adapter for Keldstone.
//!
//! This crate converts buffered AWS API Gateway events into the production
//! Keldstone in-process request representation and converts the application
//! response back into the JSON shape expected by API Gateway. It uses the
//! production `in-process` feature of `keldstone` (not the `testing` feature):
//! middleware, guards, route layers, request extensions, and application state
//! all run through the normal application dispatch path.
//!
//! Supported event shapes:
//!
//! - API Gateway HTTP API payload format 2.0 ([`ApiGatewayV2Event`]).
//! - API Gateway REST API Lambda proxy integration ([`ApiGatewayV1Event`]).
//!
//! No AWS SDK or Lambda runtime dependency is required. Feed a parsed event
//! value (for example from a runtime crate) to [`LambdaAdapter::invoke_value`],
//! or parse the event yourself and call [`LambdaAdapter::handle`].
//!
//! # Not a server or a Lambda runtime
//!
//! This adapter is deliberately not a TCP/HTTP server. It does not bind a
//! listener, run a Lambda runtime event loop, poll for events, manage Lambda
//! lifecycle or retries, stream request or response bodies, support response
//! streaming, or support WebSockets. Bodies are buffered in full in both
//! directions and bounded by [`LambdaLimits`] (6 MiB by default).
//!
//! API Gateway supplies HTTP API v2 query strings already encoded and REST API
//! v1 query parameters already decoded. The v1 path re-encodes query parameters
//! with form encoding, so byte-for-byte query formatting is not guaranteed for
//! v1. The in-process invocation uses Keldstone's default request scheme (`http`)
//! and HTTP/1.1 version because API Gateway events do not carry a trustworthy
//! scheme for the listener context. Event `requestContext` metadata is not
//! forwarded as request extensions.
//!
//! # Example
//!
//! ```
//! use keldstone::{App, Ctx, Response};
//! use keldstone_lambda::{ApiGatewayEvent, LambdaAdapter};
//! use serde_json::json;
//!
//! async fn hello(_ctx: Ctx<(), ()>) -> Response {
//!     Response::full(http::StatusCode::OK, b"hello".to_vec())
//! }
//!
//! fn app() -> App<()> {
//!     let mut app = App::new(());
//!     app.get("/hello").input::<()>().handle(hello).unwrap();
//!     app
//! }
//!
//! # async fn run() -> Result<(), keldstone_lambda::LambdaError> {
//! let adapter = LambdaAdapter::new(app());
//! let event = ApiGatewayEvent::from_value(json!({
//!     "version": "2.0",
//!     "rawPath": "/hello",
//!     "rawQueryString": "",
//!     "requestContext": { "http": { "method": "GET" } }
//! }))?;
//! let response = adapter.handle(event).await?;
//! assert_eq!(response.status_code(), 200);
//! # Ok(())
//! # }
//! ```
//!
//! To return a value from a Lambda runtime, use [`LambdaAdapter::invoke_value`]
//! and map errors with [`LambdaError::to_value`]:
//!
//! ```
//! use keldstone::{App, Ctx, Response};
//! use keldstone_lambda::LambdaAdapter;
//! use serde_json::json;
//!
//! async fn hello(_ctx: Ctx<(), ()>) -> Response {
//!     Response::full(http::StatusCode::OK, b"hello".to_vec())
//! }
//!
//! fn app() -> App<()> {
//!     let mut app = App::new(());
//!     app.get("/hello").input::<()>().handle(hello).unwrap();
//!     app
//! }
//!
//! # async fn run() -> Result<(), keldstone_lambda::LambdaError> {
//! let adapter = LambdaAdapter::new(app());
//! let event = json!({
//!     "version": "2.0",
//!     "rawPath": "/hello",
//!     "rawQueryString": "",
//!     "requestContext": { "http": { "method": "GET" } }
//! });
//! let response = adapter
//!     .invoke_value(event)
//!     .await
//!     .unwrap_or_else(|error| error.to_value());
//! # let _ = response;
//! # Ok(())
//! # }
//! ```
#![warn(missing_docs)]

mod error;
mod event;
mod limits;
mod response;

pub use error::LambdaError;
pub use event::{
    ApiGatewayEvent, ApiGatewayV1Event, ApiGatewayV2Event, ApiGatewayV2HttpContext,
    ApiGatewayV2RequestContext,
};
pub use limits::LambdaLimits;
pub use response::LambdaResponse;

use futures_util::StreamExt;
use keldstone::{App, ResponseBody};
use serde_json::Value;

use crate::response::map_response_headers;

/// Adapts a Keldstone application to buffered AWS API Gateway events.
///
/// The adapter owns the application and enforces [`LambdaLimits`] on each
/// invocation. The application still receives the full Keldstone pipeline,
/// including middleware, guards, extensions, and its shared state.
///
/// See the [crate documentation](crate) for supported event formats and
/// limitations.
pub struct LambdaAdapter<S> {
    app: App<S>,
    limits: LambdaLimits,
}

impl<S> LambdaAdapter<S> {
    /// Wrap an application with the default [`LambdaLimits`].
    pub fn new(app: App<S>) -> Self {
        Self {
            app,
            limits: LambdaLimits::default(),
        }
    }

    /// Replace the configured request, response, and header limits.
    #[must_use]
    pub fn with_limits(mut self, limits: LambdaLimits) -> Self {
        self.limits = limits;
        self
    }

    /// The configured limits.
    pub fn limits(&self) -> &LambdaLimits {
        &self.limits
    }
}

impl<S> LambdaAdapter<S>
where
    S: Send + Sync + 'static,
{
    /// Convert an event, invoke the application, and return the mapped
    /// response.
    ///
    /// The application is invoked through Keldstone's production in-process
    /// dispatch path. The response body is buffered and checked against
    /// [`LambdaLimits::max_response_body_bytes`]; the body limit is enforced
    /// while collecting streaming responses.
    ///
    /// # Errors
    ///
    /// Returns a safe [`LambdaError`] when the event is malformed, exceeds the
    /// configured body or header limits, or the application body stream fails.
    /// Error values do not expose parser, request-builder, or stream details.
    pub async fn handle(&self, event: ApiGatewayEvent) -> Result<LambdaResponse, LambdaError> {
        let format = event.format();
        let request = event.into_request(&self.limits)?;
        let response = self.app.invoke(&request).await;
        let status = response.status();
        let headers = map_response_headers(response.headers());
        let body =
            collect_response_body(response.into_body(), self.limits.max_response_body_bytes())
                .await?;
        Ok(LambdaResponse::new(format, status, headers, body))
    }

    /// Parse a JSON event value, invoke the application, and return the
    /// serialized API Gateway response value.
    ///
    /// This is the most direct entry point for a Lambda runtime that provides
    /// the event as [`serde_json::Value`] and expects a JSON value back.
    ///
    /// # Errors
    ///
    /// Returns a safe [`LambdaError`] under the same conditions as
    /// [`LambdaAdapter::handle`], plus [`LambdaError::InvalidEvent`] when the
    /// value is not a supported API Gateway event.
    pub async fn invoke_value(&self, event: Value) -> Result<Value, LambdaError> {
        let event = ApiGatewayEvent::from_value(event)?;
        let response = self.handle(event).await?;
        Ok(response.to_value())
    }
}

async fn collect_response_body(body: ResponseBody, limit: usize) -> Result<Vec<u8>, LambdaError> {
    match body {
        ResponseBody::Empty => Ok(Vec::new()),
        ResponseBody::Full(bytes) => {
            if bytes.len() > limit {
                return Err(LambdaError::ResponseBodyTooLarge { limit });
            }
            Ok(bytes.to_vec())
        }
        ResponseBody::Stream(mut stream) => {
            let mut body = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| LambdaError::InvocationFailed)?;
                if chunk.len() > limit.saturating_sub(body.len()) {
                    return Err(LambdaError::ResponseBodyTooLarge { limit });
                }
                body.extend_from_slice(&chunk);
            }
            Ok(body)
        }
    }
}
