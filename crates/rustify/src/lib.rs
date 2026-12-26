//! Rustify is a Rust-first backend HTTP framework.
//!
//! Version 1.0 pairs the HTTP/1.1 engine with typed route contracts, scalar
//! input constraints, shared application state, JSON response wrappers, RFC
//! 9457 problem responses, and opt-in application built-ins.
//!
//! The optional `tls` feature adds TLS through `TlsConfig` and
//! `TransportConfig`; the optional `http2` feature adds HTTP/2 and h2c through
//! `Http2Config`. Post-M6 Wave 1 adds route groups and route-agnostic
//! middleware, typed header/cookie inputs, response helpers, and an error
//! hook. The `validation` feature adds pattern/format and nested `garde` body
//! validation; the `testing` feature adds in-process test helpers.
//!
//! # Example
//!
//! ```no_run
//! use rustify::{App, Ctx, Json};
//! # use serde::Serialize;
//!
//! #[derive(rustify::Input)]
//! struct GetUser {
//!     #[input(path)]
//!     id: u32,
//! }
//!
//! #[derive(Serialize, rustify::JsonSchema)]
//! struct User {
//!     id: u32,
//! }
//!
//! async fn get_user(ctx: Ctx<GetUser, ()>) -> Json<User> {
//!     Json(User { id: ctx.id })
//! }
//!
//! # async fn example() -> std::result::Result<(), Box<dyn std::error::Error>> {
//! let mut app = App::new(());
//! app.get("/users/{id}").input::<GetUser>().handle(get_user)?;
//! # Ok(())
//! # }
//! ```

extern crate self as rustify;

pub mod app;
pub mod context;
pub mod error;
pub mod extensions;
mod fields;
pub mod guard;
pub mod handler;
pub mod layer;
pub mod manifest;
pub mod middleware;
pub mod raw;
pub mod response;
pub mod schema;
pub mod server;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(feature = "validation")]
pub mod validation;

pub use app::{
    App, DEFAULT_HANDLER_TIMEOUT, Group, RouteBuilder, RouteError, RouteMetadata,
    TypedRouteBuilder, serve,
};
pub use context::Ctx;
pub use error::{ErrorContext, ErrorHook};
pub use extensions::Extensions;
pub use guard::{Guard, GuardFuture, GuardResult};
pub use handler::Handler;
pub use http;
pub use layer::{Layer, Middleware, Next, NextHttp, RequestContext, ResponseFuture, RouteInfo};
pub use manifest::{
    ContractManifest, MANIFEST_VERSION, ManifestBody, ManifestError, ManifestField, ManifestInput,
    ManifestResponse, ManifestRoute, Schema, SchemaField,
};
pub use middleware::{CompressionConfig, CorsConfig, RequestId, RequestIdConfig, TracingConfig};
pub use raw::{RawCtx, RawHandler, RawRequest};
pub use response::{Bytes, Created, Html, IntoResponse, Json, NoContent, Redirect, Text};
pub use rustify_core::{
    FromInput, Input, InputBody, InputBound, InputContract, InputError, InputField,
    JsonSchemaDocument, LengthConstraint, NumericConstraint, PathParams, PatternError,
    ProblemDetails, QueryParams, RawInput, RequestFields, ResponseContract, RouteConflict, Scalar,
    ValidationErrors, ValidationIssue, ValueInConstraint,
};
pub use rustify_derive::Input;
#[cfg(feature = "http2")]
pub use rustify_http::Http2Config;
#[cfg(feature = "tls")]
pub use rustify_http::TlsConfig;
pub use rustify_http::{
    Limits, RequestHeaders, Response, ResponseBody, ResponseHeaders, ResponseStream, Scheme,
    ServerConfig, Timeouts, TransportConfig, Version,
};
pub use schema::{JsonSchema, document_for};
pub use server::{Server, ServerHandle};

/// Commonly used Rustify types for route modules and applications.
pub mod prelude {
    pub use crate::{
        App, Bytes, Created, Ctx, ErrorContext, Group, Html, Input, IntoResponse, Json, JsonSchema,
        Layer, Middleware, Next, NextHttp, NoContent, ProblemDetails, Redirect, RequestContext,
        Response, RouteError, ServerConfig, Text, ValidationErrors,
    };
    pub use http::{Method, StatusCode};
}
