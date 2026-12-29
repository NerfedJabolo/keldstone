//! Typed route guards that run after input extraction and before the handler.

use std::future::Future;
use std::pin::Pin;

use keldstone_core::ProblemDetails;

use crate::Ctx;

/// The result a guard returns to the pipeline.
pub type GuardResult<C, S> = Result<Ctx<C, S>, ProblemDetails>;

/// A boxed guard future that owns the typed context.
pub type GuardFuture<C, S> = Pin<Box<dyn Future<Output = GuardResult<C, S>> + Send + 'static>>;

/// A guard that can reject a request or add typed extensions.
///
/// A guard receives the typed context and returns it on success. Returning a
/// [`ProblemDetails`] short-circuits with that problem response. Guards run in
/// registration order after layers have called into the guarded pipeline.
pub trait Guard<C, S>: Send + Sync + 'static {
    /// Check the request and return the context for the next guard or handler.
    fn check(&self, ctx: Ctx<C, S>) -> GuardFuture<C, S>;
}

impl<C, S, F, Fut> Guard<C, S> for F
where
    C: Send + 'static,
    S: Send + Sync + 'static,
    F: Fn(Ctx<C, S>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = GuardResult<C, S>> + Send + 'static,
{
    fn check(&self, ctx: Ctx<C, S>) -> GuardFuture<C, S> {
        Box::pin(self(ctx))
    }
}
