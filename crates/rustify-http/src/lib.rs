//! HTTP/1.1 protocol engine for Rustify.
//!
//! This crate owns the initial in-house HTTP/1.1 parser, connection lifecycle,
//! response writer, and server limits. The public framework talks to it through
//! Rustify-owned semantic request and response types so the engine can be
//! replaced under the fallback policy without changing user code.
//!
//! The engine is under active M1 implementation. Its API is not yet stable.

mod body;
mod config;
mod conn;
mod date;
mod error;
mod headers;
mod parser;
mod request;
mod response;
mod server;
mod service;

pub use config::{Limits, ServerConfig, Timeouts};
pub use error::{ProtocolError, ProtocolErrorKind};
pub use headers::{Header, RequestHeaders, RequestHeadersIter};
pub use request::{Request, RequestHead, Scheme, TargetKind, Version};
pub use response::{Response, ResponseBody, ResponseHeaders, ResponseStream};
pub use server::serve;
pub use service::Service;
