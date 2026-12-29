//! HTTP/1.1 engine and optional TLS/HTTP2 transports for Keldstone.
//!
//! This crate owns the initial in-house HTTP/1.1 parser, connection lifecycle,
//! response writer, and server limits. The public framework talks to it through
//! Keldstone-owned semantic request and response types so the engine can be
//! replaced under the fallback policy without changing user code.
//!
//! The optional `tls` feature adds a rustls transport and the optional `http2`
//! feature adds HTTP/2 over TLS or prior-knowledge h2c. HTTP/1.1 remains the
//! default transport. The optional `http3` feature adds HTTP/3 over QUIC on a
//! UDP socket alongside the TCP listener.
//!
//! The optional `in-process` feature adds owned, buffered synthetic requests
//! for framework-level invocation without a socket or wire parse. The optional
//! `uds` feature adds Unix-domain stream listeners; plain HTTP/1.1, TLS, and
//! HTTP/2 share the stream engine, while HTTP/3 is rejected because it needs
//! UDP. The optional `systemd` feature adds safe socket-activation access to
//! inherited TCP and Unix-domain stream listeners through the `listenfd`
//! crate. The `testing` feature aliases the in-process request builder while
//! keeping the test-only helpers in this crate's test module.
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
#[cfg(feature = "http2")]
mod http2;
#[cfg(feature = "http3")]
mod http3;
#[cfg(feature = "in-process")]
pub mod in_process;
mod parser;
mod request;
mod request_body;
mod response;
mod server;
mod service;
#[cfg(feature = "systemd")]
pub mod systemd;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(feature = "tls")]
mod tls;
mod transport;
#[cfg(all(feature = "uds", unix))]
pub mod uds;
mod upgrade;

pub use bytes::Bytes;
pub use config::{Limits, ServerConfig, Timeouts};
pub use error::{ProtocolError, ProtocolErrorKind};
pub use headers::{Header, RequestHeaderBuffer, RequestHeaders, RequestHeadersIter};
#[cfg(feature = "http2")]
pub use http2::Http2Config;
#[cfg(feature = "http3")]
pub use http3::Http3Config;
pub use request::{Request, RequestHead, Scheme, TargetKind, Version};
pub use request_body::{RequestBody, RequestBodyError};
pub use response::{Response, ResponseBody, ResponseHeaders, ResponseStream};
pub use server::{serve, serve_transport};
pub use service::Service;
#[cfg(feature = "tls")]
pub use tls::{CertificateReloader, TlsConfig};
pub use transport::TransportConfig;
pub use upgrade::{Upgrade, UpgradedIo, UpgradedStream};
