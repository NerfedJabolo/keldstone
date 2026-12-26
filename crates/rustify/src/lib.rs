//! Rustify is a Rust-first backend HTTP framework.
//!
//! Version 1.0 pairs the HTTP/1.1 engine with typed route contracts, scalar
//! input constraints, shared application state, JSON response wrappers, RFC
//! 9457 problem responses, and opt-in application built-ins.
//!
//! The optional `tls` feature adds TLS through `TlsConfig` and
//! `TransportConfig`; the optional `http2` feature adds HTTP/2 and h2c through
//! `Http2Config`.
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
pub mod extensions;
pub mod guard;
pub mod handler;
pub mod layer;
pub mod manifest;
pub mod middleware;
pub mod raw;
pub mod response;
pub mod schema;
pub mod server;

pub use app::{App, DEFAULT_HANDLER_TIMEOUT, RouteBuilder, RouteError, TypedRouteBuilder, serve};
pub use context::Ctx;
pub use extensions::Extensions;
pub use guard::{Guard, GuardFuture, GuardResult};
pub use handler::Handler;
pub use http;
pub use layer::{Layer, Next, ResponseFuture};
pub use manifest::{
    ContractManifest, MANIFEST_VERSION, ManifestBody, ManifestError, ManifestField, ManifestInput,
    ManifestResponse, ManifestRoute, Schema, SchemaField,
};
pub use middleware::{CompressionConfig, CorsConfig, RequestId, RequestIdConfig, TracingConfig};
pub use raw::{RawCtx, RawHandler, RawRequest};
pub use response::{Created, IntoResponse, Json, NoContent};
pub use rustify_core::{
    FromInput, Input, InputBody, InputBound, InputContract, InputError, InputField,
    JsonSchemaDocument, LengthConstraint, NumericConstraint, PathParams, PatternError,
    ProblemDetails, QueryParams, RawInput, ResponseContract, RouteConflict, Scalar,
    ValidationErrors, ValidationIssue,
};
pub use rustify_derive::Input;
#[cfg(feature = "http2")]
pub use rustify_http::Http2Config;
#[cfg(feature = "tls")]
pub use rustify_http::TlsConfig;
pub use rustify_http::{
    Limits, Response, ResponseBody, ResponseStream, Scheme, ServerConfig, Timeouts,
    TransportConfig, Version,
};
pub use schema::{JsonSchema, document_for};
pub use server::{Server, ServerHandle};
