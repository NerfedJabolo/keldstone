//! HTTP/1.1 protocol engine for Rustify.
//!
//! This crate owns the initial in-house HTTP/1.1 parser, connection lifecycle,
//! response writer, and server limits. The public framework talks to it through
//! Rustify-owned semantic request and response types so the engine can be
//! replaced under the fallback policy without changing user code.
//!
//! The engine API is stable for Rust v1 and is the seam used by the fallback
//! policy described in ADR 0004.

mod body;
mod config;
mod conn;
mod date;
mod error;
#[cfg(feature = "fuzz")]
pub mod fuzz;
mod headers;
mod parser;
mod request;
mod response;
mod server;
mod service;
#[cfg(feature = "tls")]
mod tls;
mod transport;
#[cfg(all(test, feature = "tls", feature = "http2"))]
mod transport_spike;

pub use config::{Limits, ServerConfig, Timeouts};
pub use error::{ProtocolError, ProtocolErrorKind};
pub use headers::{Header, RequestHeaders, RequestHeadersIter};
pub use request::{Request, RequestHead, Scheme, TargetKind, Version};
pub use response::{Response, ResponseBody, ResponseHeaders, ResponseStream};
pub use server::{serve, serve_transport};
pub use service::Service;
#[cfg(feature = "tls")]
pub use tls::TlsConfig;
pub use transport::TransportConfig;
