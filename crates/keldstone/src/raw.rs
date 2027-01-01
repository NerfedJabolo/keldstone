//! Owned raw request access for typed contexts and raw routes.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use http::{HeaderMap, HeaderName, HeaderValue, Method};
use keldstone_core::PathParams;
use keldstone_http::{Request, RequestBody, Scheme, Version};

use crate::{Extensions, IntoResponse};

/// The effective request authority selected by the HTTP parser.
///
/// For HTTP/1 origin-form and HTTP/2/HTTP/3 requests this is the validated
/// `Host` or `:authority` value. For HTTP/1 absolute-form requests this is the
/// target authority; the HTTP/1 `Host` header is not authoritative in that
/// form. The value is inserted into raw-route request extensions as a
/// convenience for raw handlers and middleware that need the same host
/// decision as the router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestAuthority(pub String);

/// A fully owned snapshot of one request.
///
/// Typed handlers receive this only when the route opts in with
/// [`TypedRouteBuilder::with_raw_request`](crate::TypedRouteBuilder::with_raw_request).
/// Raw routes always receive it. The snapshot copies headers, body, and path
/// parameters, so it is not part of the zero-allocation typed baseline.
pub struct RawRequest {
    /// The request method.
    pub method: Method,
    /// The HTTP version.
    pub version: Version,
    /// The scheme context supplied by the listener.
    pub scheme: Scheme,
    /// The request target exactly as received.
    pub target: String,
    /// The raw path portion of the target.
    pub path: String,
    /// The raw query portion, without the leading `?`.
    pub query: Option<String>,
    /// All request header fields in wire order.
    pub headers: HeaderMap,
    /// Trailer fields received after the buffered request body.
    pub trailers: HeaderMap,
    /// The extended-connect protocol name, when present.
    pub protocol: Option<String>,
    /// The buffered request body.
    pub body: Vec<u8>,
    /// The streamed request body for explicitly streaming raw routes.
    pub body_stream: Option<RequestBody>,
    /// The peer address, when the transport exposes one.
    pub peer_addr: Option<SocketAddr>,
    /// Decoded path parameters in route-pattern order.
    pub path_params: Vec<(String, String)>,
}

impl RawRequest {
    /// Look up one decoded path parameter.
    pub fn path_param(&self, name: &str) -> Option<&str> {
        self.path_params
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn snapshot(
        request: Request<'_>,
        path: &str,
        query: Option<&str>,
        path_params: &PathParams,
    ) -> Self {
        let mut headers = HeaderMap::new();
        for header in request.headers().iter() {
            let Ok(name) = HeaderName::from_bytes(header.name) else {
                continue;
            };
            let Ok(value) = HeaderValue::from_bytes(header.value) else {
                continue;
            };
            headers.append(name, value);
        }

        Self {
            method: request.method().clone(),
            version: request.version(),
            scheme: request.scheme(),
            target: String::from_utf8_lossy(request.raw_target()).into_owned(),
            path: path.to_owned(),
            query: query.map(str::to_owned),
            headers,
            trailers: request.trailers().cloned().unwrap_or_default(),
            protocol: request.protocol().map(str::to_owned),
            body: request.body().to_vec(),
            body_stream: request.body_stream().cloned(),
            peer_addr: request.peer_addr(),
            path_params: path_params
                .entries()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect(),
        }
    }
}

/// The context passed to raw route handlers.
pub struct RawCtx<S> {
    /// The owned raw request.
    pub request: RawRequest,
    state: Arc<S>,
    extensions: Extensions,
}

impl<S> RawCtx<S> {
    pub(crate) fn new(request: RawRequest, state: Arc<S>, extensions: Extensions) -> Self {
        Self {
            request,
            state,
            extensions,
        }
    }

    /// Borrow application state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// Borrow typed request extensions, including built-in request ids.
    pub fn extensions(&self) -> &Extensions {
        &self.extensions
    }

    /// Mutably access typed request extensions.
    pub fn extensions_mut(&mut self) -> &mut Extensions {
        &mut self.extensions
    }
}

/// A handler for a raw route.
///
/// Raw handlers receive the owned request snapshot, have full response
/// control, and are excluded from generated client contracts.
pub trait RawHandler<S>: Send + Sync + 'static {
    /// The handler's return value.
    type Response: IntoResponse + 'static;
    /// The handler's future.
    type Future: Future<Output = Self::Response> + Send + 'static;

    /// Invoke the handler.
    fn call(&self, ctx: RawCtx<S>) -> Self::Future;
}

impl<S, F, Fut, R> RawHandler<S> for F
where
    S: Send + Sync + 'static,
    F: Fn(RawCtx<S>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: IntoResponse + 'static,
{
    type Response = R;
    type Future = Fut;

    fn call(&self, ctx: RawCtx<S>) -> Self::Future {
        self(ctx)
    }
}
