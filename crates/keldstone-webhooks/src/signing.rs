//! Header names and signature formatting for outbound deliveries.

use keldstone_webhook::timestamped_signature;

/// Unix-seconds timestamp header.
pub const TIMESTAMP_HEADER: &str = "x-keldstone-timestamp";
/// Current timestamped signature as `sha256=<lowercase hex>`.
pub const SIGNATURE_HEADER: &str = "x-keldstone-signature";
/// Key id identifying the current signing secret.
pub const KEY_ID_HEADER: &str = "x-keldstone-key-id";
/// Timestamped signature made with the previous secret during rotation grace.
pub const PREVIOUS_SIGNATURE_HEADER: &str = "x-keldstone-signature-previous";
/// Key id identifying the previous signing secret.
pub const PREVIOUS_KEY_ID_HEADER: &str = "x-keldstone-key-id-previous";

pub(crate) fn signature_header(secret: &[u8], timestamp: &str, body: &[u8]) -> String {
    format!("sha256={}", timestamped_signature(secret, timestamp, body))
}
