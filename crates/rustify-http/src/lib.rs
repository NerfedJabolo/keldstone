//! HTTP/1.1 protocol engine for Rustify.
//!
//! This crate owns the initial in-house HTTP/1.1 parser, connection lifecycle,
//! response writer, and server limits. The public framework talks to it through
//! Rustify-owned semantic request and response types so the engine can be
//! replaced under the fallback policy without changing user code.
//!
//! The initial implementation is being built under milestone M1. Until the
//! protocol scope in `docs/http11-requirements.md` is implemented and verified,
//! this crate intentionally exposes no engine API.
