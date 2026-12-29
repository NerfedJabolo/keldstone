//! Application-level error reporting hooks.

use std::sync::Arc;

use http::{Method, StatusCode};

/// Information passed to an application error hook.
///
/// Hooks run after CORS, compression, request-id, and other response shaping,
/// for every response with a 4xx or 5xx status. This includes validation
/// failures, application Problem Details, panics, and handler timeouts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorContext {
    /// The request method.
    pub method: Method,
    /// The raw request path, lossily decoded as UTF-8 for reporting.
    pub path: String,
    /// The final response status.
    pub status: StatusCode,
    /// The resolved request id, when request-id support is enabled.
    pub request_id: Option<String>,
}

/// A boxed error hook.
pub type ErrorHook = Arc<dyn Fn(&ErrorContext) + Send + Sync>;
