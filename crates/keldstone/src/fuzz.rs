//! Feature-gated entry points used by the coverage-guided fuzz harness.
//!
//! These functions are not part of the supported API. They exist only when
//! the `fuzz` feature is enabled so the fuzz crate can exercise internal
//! path-normalization and cookie helpers without duplicating them.

use std::path::PathBuf;

/// Normalize a static-file request path exactly as [`StaticFiles`](crate::StaticFiles)
/// does before resolving it against the canonical root.
///
/// Returns `None` when the input is not UTF-8 or contains a NUL or backslash
/// byte or a traversal, absolute, or prefix component. A returned path
/// contains only normal components, with current-directory components removed.
pub fn static_relative_path(input: &[u8]) -> Option<PathBuf> {
    let input = std::str::from_utf8(input).ok()?;
    crate::static_files::relative_path(input)
}

/// Parse a `Cookie` header and verify signed and private cookies through the
/// Keldstone cookie jar with fixed current and previous keys.
#[cfg(feature = "private-cookies")]
pub fn cookie_decisions(input: &[u8]) -> bool {
    crate::cookies::fuzz_cookie_header(input)
}
