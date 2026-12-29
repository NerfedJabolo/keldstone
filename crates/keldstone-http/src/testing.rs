//! Safe synthesized requests for framework-level tests.
//!
//! This module is available with the `testing` feature. The test-only names are
//! aliases of the production `in-process` request builder so tests exercise the
//! same request construction path without adding a second implementation.

/// A test request-builder alias.
pub use crate::in_process::InProcessRequest as TestRequest;
/// A test request-builder error alias.
pub use crate::in_process::InProcessRequestError as TestRequestError;
