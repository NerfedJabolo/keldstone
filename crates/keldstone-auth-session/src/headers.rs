//! Shared response headers for sensitive authentication responses.

use keldstone::Response;
use keldstone::http::header::{self, HeaderValue};

/// Mark a response as containing sensitive authentication state.
///
/// Sensitive auth responses are never cached or MIME-sniffed, including error
/// responses that may describe account state.
pub(crate) fn apply_sensitive_headers(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
}
