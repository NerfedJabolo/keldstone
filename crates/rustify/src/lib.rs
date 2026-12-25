//! Rustify is a Rust-first backend HTTP framework.
//!
//! The crate is pre-release. It pairs the HTTP/1.1 engine with typed route
//! contracts, shared application state, JSON response wrappers, and RFC 9457
//! problem responses.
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
//!     id: u64,
//! }
//!
//! #[derive(Serialize)]
//! struct User {
//!     id: u64,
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
pub mod raw;
pub mod response;
pub mod server;

pub use app::{App, DEFAULT_HANDLER_TIMEOUT, RouteBuilder, RouteError, TypedRouteBuilder, serve};
pub use context::Ctx;
pub use extensions::Extensions;
pub use guard::{Guard, GuardFuture, GuardResult};
pub use handler::Handler;
pub use http;
pub use layer::{Layer, Next, ResponseFuture};
pub use raw::{RawCtx, RawHandler, RawRequest};
pub use response::{Created, IntoResponse, Json, NoContent};
pub use rustify_core::{
    FromInput, Input, InputError, PathParams, PatternError, ProblemDetails, QueryParams, RawInput,
    RouteConflict, Scalar, ValidationErrors, ValidationIssue,
};
pub use rustify_derive::Input;
pub use rustify_http::{
    Limits, Response, ResponseBody, ResponseStream, Scheme, ServerConfig, Timeouts, Version,
};
pub use server::{Server, ServerHandle};
