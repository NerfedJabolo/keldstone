//! Route layers that wrap the guard-and-handler pipeline.

use std::future::Future;
use std::pin::Pin;

use rustify_http::Response;

use crate::Ctx;

/// A boxed response future with a chosen lifetime.
pub type ResponseFuture<'a> = Pin<Box<dyn Future<Output = Response> + Send + 'a>>;

/// The rest of the route pipeline after a layer.
///
/// Calling [`Next::run`] consumes the continuation. It can be called at most
/// once, which prevents a layer from accidentally invoking the handler twice.
pub struct Next<'a, C, S> {
    run: Box<dyn FnOnce(Ctx<C, S>) -> ResponseFuture<'a> + Send + 'a>,
}

impl<'a, C, S> Next<'a, C, S> {
    pub(crate) fn new(run: impl FnOnce(Ctx<C, S>) -> ResponseFuture<'a> + Send + 'a) -> Self {
        Self { run: Box::new(run) }
    }

    /// Run the remaining guards and handler.
    pub fn run(self, ctx: Ctx<C, S>) -> ResponseFuture<'a> {
        (self.run)(ctx)
    }
}

/// A route layer that wraps the guard-and-handler pipeline.
///
/// Layers run after input extraction, in registration order, with the first
/// registered layer outermost. A layer can add typed extensions, rewrite the
/// context before calling [`Next::run`], short-circuit with a response, or
/// inspect and modify the response afterwards.
///
/// Implement this trait for a reusable middleware type. The returned future
/// may borrow the layer and the continuation for the lifetime of the call.
pub trait Layer<C, S>: Send + Sync + 'static {
    /// Invoke the layer.
    fn call<'a>(&'a self, ctx: Ctx<C, S>, next: Next<'a, C, S>) -> ResponseFuture<'a>;
}
