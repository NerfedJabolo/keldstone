//! Route layers that wrap the guard-and-handler pipeline.

use std::future::Future;
use std::pin::Pin;

use http::Method;
use keldstone_http::{Request, RequestHeaders, Response, Scheme, Version};

use crate::{Ctx, Extensions};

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

/// Metadata for the matched route, available to group middleware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteInfo<'a> {
    template: &'a str,
    name: Option<&'a str>,
}

impl<'a> RouteInfo<'a> {
    pub(crate) fn new(template: &'a str, name: Option<&'a str>) -> Self {
        Self { template, name }
    }

    /// The full route pattern, including group prefixes.
    pub fn template(&self) -> &'a str {
        self.template
    }

    /// The optional route name.
    pub fn name(&self) -> Option<&'a str> {
        self.name
    }
}

/// A route-agnostic request context for [`Middleware`].
///
/// The context owns the copied semantic request and typed extensions, and
/// borrows application state. Group middleware also sees matched-route
/// metadata through [`RequestContext::route`]. App-level middleware runs
/// before routing and therefore sees `None`.
pub struct RequestContext<'a, S> {
    request: Request<'a>,
    state: &'a S,
    extensions: Extensions,
    route: Option<RouteInfo<'a>>,
}

impl<'a, S> RequestContext<'a, S> {
    pub(crate) fn new(
        request: Request<'a>,
        state: &'a S,
        extensions: Extensions,
        route: Option<RouteInfo<'a>>,
    ) -> Self {
        Self {
            request,
            state,
            extensions,
            route,
        }
    }

    /// The semantic request.
    pub fn request(&self) -> Request<'_> {
        self.request
    }

    /// The request method.
    pub fn method(&self) -> &Method {
        self.request.method()
    }

    /// The negotiated HTTP version.
    pub fn version(&self) -> Version {
        self.request.version()
    }

    /// The listener scheme context.
    pub fn scheme(&self) -> Scheme {
        self.request.scheme()
    }

    /// The raw request path.
    pub fn path(&self) -> &[u8] {
        self.request.path()
    }

    /// The raw query component, when present.
    pub fn query(&self) -> Option<&[u8]> {
        self.request.query()
    }

    /// The borrowed header view.
    pub fn headers(&self) -> RequestHeaders<'_> {
        self.request.headers()
    }

    /// The buffered request body.
    pub fn body(&self) -> &[u8] {
        self.request.body()
    }

    /// The peer address, when the transport exposes one.
    pub fn peer_addr(&self) -> Option<std::net::SocketAddr> {
        self.request.peer_addr()
    }

    /// Borrow application state.
    pub fn state(&self) -> &S {
        self.state
    }

    /// Borrow typed request extensions.
    pub fn extensions(&self) -> &Extensions {
        &self.extensions
    }

    /// Mutably access typed request extensions.
    pub fn extensions_mut(&mut self) -> &mut Extensions {
        &mut self.extensions
    }

    /// Matched route metadata for group middleware.
    pub fn route(&self) -> Option<RouteInfo<'_>> {
        self.route
    }

    pub(crate) fn into_parts(self) -> (Request<'a>, Extensions) {
        (self.request, self.extensions)
    }
}

/// The rest of the application pipeline after route-agnostic middleware.
///
/// Calling [`NextHttp::run`] consumes the continuation. It can be called at
/// most once, so middleware cannot accidentally run the route twice.
pub struct NextHttp<'a, S> {
    run: Box<dyn FnOnce(RequestContext<'a, S>) -> ResponseFuture<'a> + Send + 'a>,
}

impl<'a, S> NextHttp<'a, S> {
    pub(crate) fn new(
        run: impl FnOnce(RequestContext<'a, S>) -> ResponseFuture<'a> + Send + 'a,
    ) -> Self {
        Self { run: Box::new(run) }
    }

    /// Run the remaining middleware and route pipeline.
    pub fn run(self, ctx: RequestContext<'a, S>) -> ResponseFuture<'a> {
        (self.run)(ctx)
    }
}

/// Route-agnostic middleware registered with `App::layer` or `Group::layer`.
///
/// Unlike [`Layer<C, S>`], this trait runs before typed input extraction, so
/// it can inspect the request, add extensions, reject the request, or modify
/// the response without knowing the route's input type.
pub trait Middleware<S>: Send + Sync + 'static {
    /// Invoke the middleware.
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a>;
}
