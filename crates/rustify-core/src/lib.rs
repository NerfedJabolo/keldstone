//! Framework-independent pieces of Rustify.
//!
//! The router, typed input contracts, context, middleware stages, and RFC 9457
//! error model live here. The engine and the public facade depend on this crate;
//! this crate never depends on a particular HTTP wire implementation.
//!
//! The implementation is planned for milestone M2. This placeholder keeps the
//! workspace structure honest and gives the engine and facade a stable home.
