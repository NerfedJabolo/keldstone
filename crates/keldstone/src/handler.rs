//! The handler abstraction used by typed and raw route registration.

use std::future::Future;

use crate::{Ctx, IntoResponse};

/// A route handler that receives a typed context.
///
/// A blanket implementation covers async functions and closures shaped as
/// `Fn(Ctx<C, S>) -> Fut`. The returned future is owned and `'static`, so it
/// may not borrow the handler itself.
pub trait Handler<C, S>: Send + Sync + 'static {
    /// The value returned by the handler.
    type Response: IntoResponse + 'static;
    /// The future returned by the handler.
    type Future: Future<Output = Self::Response> + Send + 'static;

    /// Invoke the handler.
    fn call(&self, ctx: Ctx<C, S>) -> Self::Future;
}

impl<C, S, F, Fut, R> Handler<C, S> for F
where
    C: Send + 'static,
    S: Send + Sync + 'static,
    F: Fn(Ctx<C, S>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: IntoResponse + 'static,
{
    type Response = R;
    type Future = Fut;

    fn call(&self, ctx: Ctx<C, S>) -> Self::Future {
        self(ctx)
    }
}
