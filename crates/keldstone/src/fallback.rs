//! Fallback, method-not-allowed, and status-handler support.
//!
//! Custom fallback handlers are raw handlers and receive the complete owned
//! request snapshot. Status handlers run after routing and the handler
//! pipeline, but before response shaping and observability.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use http::{HeaderMap, Method};
use keldstone_http::{Request, Response, Version};

use crate::{IntoResponse, RawCtx, RawHandler};

/// The methods computed by the router for a 405 Method Not Allowed response.
///
/// The value is available to a `method_not_allowed` handler through request
/// extensions. The framework always writes the same method list into the
/// response's `Allow` header after the handler returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedMethods {
    methods: Vec<Method>,
}

impl AllowedMethods {
    pub(crate) fn new(methods: Vec<Method>) -> Self {
        Self { methods }
    }

    /// The allowed methods in router order.
    pub fn methods(&self) -> &[Method] {
        &self.methods
    }

    /// Whether `method` is included in the computed list.
    pub fn contains(&self, method: &Method) -> bool {
        self.methods.iter().any(|allowed| allowed == method)
    }
}

impl<'a> IntoIterator for &'a AllowedMethods {
    type Item = &'a Method;
    type IntoIter = std::slice::Iter<'a, Method>;

    fn into_iter(self) -> Self::IntoIter {
        self.methods.iter()
    }
}

/// Lightweight request metadata captured only when a status handler exists.
pub(crate) struct StatusMeta {
    method: Method,
    path: String,
    query: Option<String>,
    version: Version,
    authority: Option<String>,
    headers: HeaderMap,
    peer_addr: Option<SocketAddr>,
    request_id: Option<String>,
}

impl StatusMeta {
    pub(crate) fn capture(request: &Request<'_>, request_id: Option<&str>) -> Self {
        let mut headers = HeaderMap::new();
        for header in request.headers().iter() {
            let Ok(name) = http::HeaderName::from_bytes(header.name) else {
                continue;
            };
            let Ok(value) = http::HeaderValue::from_bytes(header.value) else {
                continue;
            };
            headers.append(name, value);
        }
        Self {
            method: request.method().clone(),
            path: String::from_utf8_lossy(request.path()).into_owned(),
            query: request
                .query()
                .map(|query| String::from_utf8_lossy(query).into_owned()),
            version: request.version(),
            authority: request
                .authority()
                .map(|authority| String::from_utf8_lossy(authority).into_owned()),
            headers,
            peer_addr: request.peer_addr(),
            request_id: request_id.map(str::to_owned),
        }
    }
}

/// Request metadata and the original response passed to a status handler.
///
/// The request body is intentionally not copied into this context. Status
/// handlers are intended for error pages, JSON envelopes, and observability
/// responses; handlers that need the body should use normal routes or
/// middleware. The application state is available through [`Self::state`].
pub struct StatusContext<S> {
    state: Arc<S>,
    method: Method,
    path: String,
    query: Option<String>,
    version: Version,
    authority: Option<String>,
    headers: HeaderMap,
    peer_addr: Option<SocketAddr>,
    request_id: Option<String>,
    /// The response produced by the route/middleware pipeline.
    ///
    /// A handler may mutate and return this response or construct a replacement.
    pub response: Response,
}

impl<S> StatusContext<S> {
    pub(crate) fn from_meta(meta: StatusMeta, state: Arc<S>, response: Response) -> Self {
        Self {
            state,
            method: meta.method,
            path: meta.path,
            query: meta.query,
            version: meta.version,
            authority: meta.authority,
            headers: meta.headers,
            peer_addr: meta.peer_addr,
            request_id: meta.request_id,
            response,
        }
    }

    /// Borrow application state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// The request method.
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// The raw request path, lossily decoded for display.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The raw query string, lossily decoded for display.
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// The request HTTP version.
    pub fn version(&self) -> Version {
        self.version
    }

    /// The request authority used for routing, lossily decoded for display.
    ///
    /// For HTTP/1 this is the `Host` field value (or the target authority for
    /// absolute-form requests). HTTP/2 and HTTP/3 carry the equivalent
    /// `:authority` pseudo-header, which is not present in [`Self::headers`].
    /// This method exposes that value so host-based gates can cover all
    /// supported HTTP versions.
    pub fn authority(&self) -> Option<&str> {
        self.authority.as_deref()
    }

    /// A copy of the request headers captured before dispatch.
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    /// The peer address when the transport exposes one.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.peer_addr
    }

    /// The resolved request ID, when request IDs are enabled.
    pub fn request_id(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    /// Borrow the original response before replacing it.
    pub fn original_response(&self) -> &Response {
        &self.response
    }

    /// Consume the context and return the original response.
    pub fn into_response(self) -> Response {
        self.response
    }
}

/// Type-erased fallback handler used by the application pipeline.
pub(crate) trait FallbackEndpoint<S>: Send + Sync {
    fn call<'a>(&'a self, ctx: RawCtx<S>) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>>;
}

impl<S, H> FallbackEndpoint<S> for H
where
    S: Send + Sync + 'static,
    H: RawHandler<S>,
{
    fn call<'a>(&'a self, ctx: RawCtx<S>) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        Box::pin(async move { RawHandler::call(self, ctx).await.into_response() })
    }
}

/// Type-erased status handler.
pub(crate) trait StatusHandler<S>: Send + Sync {
    fn call<'a>(
        &'a self,
        ctx: StatusContext<S>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>>;
}

impl<S, F, Fut> StatusHandler<S> for F
where
    S: Send + Sync + 'static,
    F: Fn(StatusContext<S>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response> + Send + 'static,
{
    fn call<'a>(
        &'a self,
        ctx: StatusContext<S>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        Box::pin(async move { self(ctx).await })
    }
}
