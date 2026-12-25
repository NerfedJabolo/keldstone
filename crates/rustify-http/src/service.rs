//! The raw dispatch seam between the HTTP engine and a framework or adapter.

use std::future::Future;

use crate::request::Request;
use crate::response::Response;

/// A request handler at the engine boundary.
///
/// Implementations receive a borrowed request and must return an owned
/// response. The future may borrow the request for its whole lifetime, which
/// lets the engine reuse its connection buffers. Anything that must outlive
/// the request (spawned tasks, a streaming body) has to be copied into owned
/// storage by the implementation.
pub trait Service {
    /// Handle one complete, buffered request.
    fn call<'a>(&'a self, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a;
}
