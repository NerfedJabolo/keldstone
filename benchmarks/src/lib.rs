//! Shared benchmark fixtures for Keldstone baselines.
//!
//! Keeping the workload bodies in one crate makes the Keldstone server and the
//! reference servers answer the same bytes for the same request.

/// Body returned by `GET /static`.
pub const STATIC_BODY: &[u8] = b"hello from keldstone\n";

/// Content type returned by `GET /static`.
pub const STATIC_CONTENT_TYPE: &str = "text/plain; charset=utf-8";

/// Body returned by `GET /json`.
pub const JSON_BODY: &[u8] = br#"{"message":"hello","items":[1,2,3]}"#;

/// Content type returned by `GET /json`.
pub const JSON_CONTENT_TYPE: &str = "application/json";

/// Content type returned by `POST /echo`.
pub const ECHO_CONTENT_TYPE: &str = "application/octet-stream";

/// Path used by the parameterized GET workload.
pub const PARAM_PATH: &str = "/users/42";
