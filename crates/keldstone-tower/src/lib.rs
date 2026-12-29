//! Opt-in Tower service bridge for Keldstone.
//!
//! This companion crate connects Keldstone's buffered raw request/response model
//! with Tower's `Service<http::Request<...>>` ecosystem in both directions:
//!
//! - [`TowerRoute`] implements [`RawHandler`] and forwards a Keldstone request to
//!   a Tower service. Mount it with `handle_raw`, `fallback`, or
//!   `method_not_allowed`.
//! - [`TowerMiddleware`] implements [`Middleware`] and forwards every request
//!   handled at the application boundary to a Tower service, short-circuiting
//!   the Keldstone route pipeline.
//! - [`KeldstoneService`] exposes a Keldstone [`App`] as a Tower service for
//!   embedding in another Tower/hyper server.
//!
//! # Example
//!
//! Mount a buffered Tower service on a Keldstone raw route:
//!
//! ```
//! use bytes::Bytes;
//! use http_body_util::Full;
//! use keldstone::App;
//! use keldstone_tower::TowerRoute;
//! use tower::service_fn;
//!
//! # fn main() -> Result<(), keldstone::RouteError> {
//! let upstream = service_fn(|request: http::Request<Full<Bytes>>| async move {
//!     let body = request.into_body().into_inner().unwrap_or_default();
//!     Ok::<_, std::convert::Infallible>(
//!         http::Response::builder()
//!             .status(202)
//!             .header("x-bridged", "yes")
//!             .body(Full::new(body))
//!             .expect("valid response"),
//!     )
//! });
//!
//! let mut app = App::new(());
//! app.post("/mounted").handle_raw(TowerRoute::new(upstream))?;
//! # Ok(())
//! # }
//! ```
//!
//! # Buffered bridge boundaries
//!
//! This first slice deliberately bridges buffered bodies only:
//!
//! - Request bodies are copied into [`http_body_util::Full<Bytes>`] before the
//!   Tower service is called. Keldstone streaming raw routes are rejected with
//!   `501 Not Implemented`.
//! - Tower response bodies of any [`http_body::Body`] type are collected in
//!   full, up to the configured byte limit. The Keldstone response is always a
//!   buffered full body; incremental response streaming is not preserved.
//! - WebSocket/`101 Switching Protocols` upgrades, gRPC transports, and
//!   request/response trailers are not transparently bridged.
//! - A Tower service error, readiness error, or response-body read failure is
//!   mapped to a fixed `502 Bad Gateway` Problem Details response. The original
//!   error is discarded, so internal error text cannot leak to clients.
//!
//! Limits default to 1 MiB in each direction and can be changed with
//! [`TowerRoute::max_request_body`], [`TowerRoute::max_response_body`],
//! [`KeldstoneService::max_request_body`], or a shared [`BridgeLimits`] value.
//! There is no unbounded mode.

use std::convert::Infallible;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::{Buf, BufMut, Bytes, BytesMut};
use http::header::{HeaderName, HeaderValue};
use http::{HeaderMap, Method, StatusCode, Uri};
use http_body::Body;
use http_body_util::Full;
use keldstone::{
    App, IntoResponse, Middleware, NextHttp, ProblemDetails, RawCtx, RawHandler, RawRequest,
    RequestContext, ResponseFuture,
};
use keldstone_http::testing::TestRequest;
use keldstone_http::{
    Request as KeldstoneRequest, RequestHeaders, Response as KeldstoneResponse, ResponseBody,
    Scheme, Service as EngineService, Version as KeldstoneVersion,
};
use tower::Service;

/// Default maximum forwarded request body size in bytes.
pub const DEFAULT_REQUEST_BODY_LIMIT: usize = 1024 * 1024;

/// Default maximum collected response body size in bytes.
pub const DEFAULT_RESPONSE_BODY_LIMIT: usize = 1024 * 1024;

/// Bounded body limits shared by the forward and reverse adapters.
///
/// A limit of `0` permits only empty bodies. There is intentionally no
/// "unlimited" setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeLimits {
    max_request_body: usize,
    max_response_body: usize,
}

impl Default for BridgeLimits {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeLimits {
    /// Create limits with the default 1 MiB request and response bounds.
    pub const fn new() -> Self {
        Self {
            max_request_body: DEFAULT_REQUEST_BODY_LIMIT,
            max_response_body: DEFAULT_RESPONSE_BODY_LIMIT,
        }
    }

    /// Set the maximum request body size in bytes.
    pub const fn with_max_request_body(mut self, bytes: usize) -> Self {
        self.max_request_body = bytes;
        self
    }

    /// Set the maximum response body size in bytes.
    pub const fn with_max_response_body(mut self, bytes: usize) -> Self {
        self.max_response_body = bytes;
        self
    }

    /// The configured maximum request body size in bytes.
    pub const fn max_request_body(&self) -> usize {
        self.max_request_body
    }

    /// The configured maximum response body size in bytes.
    pub const fn max_response_body(&self) -> usize {
        self.max_response_body
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BridgeError {
    RequestTooLarge,
    ResponseTooLarge,
    StreamingUnsupported,
    InvalidRequest,
    UpstreamFailure,
}

impl BridgeError {
    fn status_and_title(self) -> (StatusCode, &'static str) {
        match self {
            Self::RequestTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "Payload Too Large"),
            Self::ResponseTooLarge | Self::UpstreamFailure => {
                (StatusCode::BAD_GATEWAY, "Bad Gateway")
            }
            Self::StreamingUnsupported => (StatusCode::NOT_IMPLEMENTED, "Not Implemented"),
            Self::InvalidRequest => (StatusCode::BAD_REQUEST, "Bad Request"),
        }
    }

    fn into_response(self) -> KeldstoneResponse {
        let (status, title) = self.status_and_title();
        ProblemDetails::new(status, title).into_response()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollectError {
    TooLarge,
    Body,
}

/// A Tower service mounted as a Keldstone raw route handler.
///
/// The service receives an [`http::Request`] whose body is
/// [`http_body_util::Full<Bytes>`]. Its response body may be any
/// [`http_body::Body`] and is collected into a buffered Keldstone response up to
/// the configured response limit.
///
/// The service is cloned for each request, and its readiness is checked before
/// the call. Dropping the Keldstone handler future drops the in-flight Tower
/// future; no background task is spawned.
pub struct TowerRoute<Svc> {
    service: Svc,
    limits: BridgeLimits,
}

impl<Svc> TowerRoute<Svc> {
    /// Wrap a Tower service.
    pub fn new(service: Svc) -> Self {
        Self {
            service,
            limits: BridgeLimits::default(),
        }
    }

    /// Replace both body limits.
    pub fn with_limits(mut self, limits: BridgeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Set the maximum accepted Keldstone request body size in bytes.
    pub fn max_request_body(mut self, bytes: usize) -> Self {
        self.limits = self.limits.with_max_request_body(bytes);
        self
    }

    /// Set the maximum collected Tower response body size in bytes.
    pub fn max_response_body(mut self, bytes: usize) -> Self {
        self.limits = self.limits.with_max_response_body(bytes);
        self
    }

    /// The configured body limits.
    pub fn limits(&self) -> BridgeLimits {
        self.limits
    }

    /// Borrow the wrapped service.
    pub fn service(&self) -> &Svc {
        &self.service
    }

    /// Consume the adapter and return the wrapped service.
    pub fn into_service(self) -> Svc {
        self.service
    }
}

impl<Svc> fmt::Debug for TowerRoute<Svc> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TowerRoute")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl<S, Svc, B> RawHandler<S> for TowerRoute<Svc>
where
    S: Send + Sync + 'static,
    Svc: Service<http::Request<Full<Bytes>>, Response = http::Response<B>>
        + Clone
        + Send
        + Sync
        + 'static,
    Svc::Future: Send + 'static,
    B: Body + Send + 'static,
    B::Data: Buf + Send,
{
    type Response = KeldstoneResponse;
    type Future = Pin<Box<dyn Future<Output = KeldstoneResponse> + Send + 'static>>;

    fn call(&self, ctx: RawCtx<S>) -> Self::Future {
        let limits = self.limits;
        let converted = request_from_raw(ctx.request, limits);
        let mut service = self.service.clone();
        Box::pin(async move {
            match converted {
                Ok(request) => forward_service(&mut service, limits, request).await,
                Err(error) => error.into_response(),
            }
        })
    }
}

/// A Tower service mounted as Keldstone application middleware.
///
/// The middleware converts each buffered Keldstone request, invokes the Tower
/// service, and returns the mapped response. The Keldstone route pipeline is
/// short-circuited: [`NextHttp`] is not called. This is intended for mounting
/// a complete Tower or axum-style router at the application boundary, not for
/// applying a Tower layer around the remaining Keldstone routes.
///
/// The same conversion, limit, error-mapping, and cancellation rules as
/// [`TowerRoute`] apply.
pub struct TowerMiddleware<Svc> {
    service: Svc,
    limits: BridgeLimits,
}

impl<Svc> TowerMiddleware<Svc> {
    /// Wrap a Tower service.
    pub fn new(service: Svc) -> Self {
        Self {
            service,
            limits: BridgeLimits::default(),
        }
    }

    /// Replace both body limits.
    pub fn with_limits(mut self, limits: BridgeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Set the maximum accepted Keldstone request body size in bytes.
    pub fn max_request_body(mut self, bytes: usize) -> Self {
        self.limits = self.limits.with_max_request_body(bytes);
        self
    }

    /// Set the maximum collected Tower response body size in bytes.
    pub fn max_response_body(mut self, bytes: usize) -> Self {
        self.limits = self.limits.with_max_response_body(bytes);
        self
    }

    /// The configured body limits.
    pub fn limits(&self) -> BridgeLimits {
        self.limits
    }

    /// Borrow the wrapped service.
    pub fn service(&self) -> &Svc {
        &self.service
    }

    /// Consume the adapter and return the wrapped service.
    pub fn into_service(self) -> Svc {
        self.service
    }
}

impl<Svc> fmt::Debug for TowerMiddleware<Svc> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TowerMiddleware")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl<S, Svc, B> Middleware<S> for TowerMiddleware<Svc>
where
    S: Send + Sync + 'static,
    Svc: Service<http::Request<Full<Bytes>>, Response = http::Response<B>>
        + Clone
        + Send
        + Sync
        + 'static,
    Svc::Future: Send + 'static,
    B: Body + Send + 'static,
    B::Data: Buf + Send,
{
    fn call<'a>(
        &'a self,
        ctx: RequestContext<'a, S>,
        _next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        let limits = self.limits;
        let converted = request_from_keldstone(ctx.request(), limits);
        let mut service = self.service.clone();
        Box::pin(async move {
            match converted {
                Ok(request) => forward_service(&mut service, limits, request).await,
                Err(error) => error.into_response(),
            }
        })
    }
}

/// A Keldstone [`App`] exposed as a Tower service.
///
/// Requests are buffered into a synthetic Keldstone request and dispatched
/// through the full application pipeline, including middleware, routing,
/// fallback, and app-level response shaping. The Tower response body is
/// [`http_body_util::Full<Bytes>`]; a Keldstone streaming response body is
/// collected up to the configured limit rather than exposed incrementally.
///
/// The service is always ready and its error type is [`Infallible`]. Bridge
/// failures are returned as fixed Problem Details responses:
///
/// - request body above the limit: `413 Payload Too Large`
/// - invalid request target/header or request body read failure: `400 Bad Request`
/// - unsupported HTTP version: `505 HTTP Version Not Supported` (enable the
///   crate's `http2`/`http3` pass-through features to bridge those versions)
/// - Keldstone response body above the limit or a response body read failure:
///   `502 Bad Gateway`
pub struct KeldstoneService<S> {
    app: Arc<App<S>>,
    limits: BridgeLimits,
}

impl<S> KeldstoneService<S> {
    /// Wrap an application for embedding in a Tower server.
    pub fn new(app: App<S>) -> Self {
        Self {
            app: Arc::new(app),
            limits: BridgeLimits::default(),
        }
    }

    /// Wrap an already shared application.
    pub fn from_shared(app: Arc<App<S>>) -> Self {
        Self {
            app,
            limits: BridgeLimits::default(),
        }
    }

    /// Replace both body limits.
    pub fn with_limits(mut self, limits: BridgeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Set the maximum accepted Tower request body size in bytes.
    pub fn max_request_body(mut self, bytes: usize) -> Self {
        self.limits = self.limits.with_max_request_body(bytes);
        self
    }

    /// Set the maximum collected Keldstone response body size in bytes.
    pub fn max_response_body(mut self, bytes: usize) -> Self {
        self.limits = self.limits.with_max_response_body(bytes);
        self
    }

    /// The configured body limits.
    pub fn limits(&self) -> BridgeLimits {
        self.limits
    }

    /// Borrow the wrapped application.
    pub fn app(&self) -> &App<S> {
        &self.app
    }
}

impl<S> Clone for KeldstoneService<S> {
    fn clone(&self) -> Self {
        Self {
            app: Arc::clone(&self.app),
            limits: self.limits,
        }
    }
}

impl<S> From<App<S>> for KeldstoneService<S> {
    fn from(app: App<S>) -> Self {
        Self::new(app)
    }
}

impl<S> fmt::Debug for KeldstoneService<S> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KeldstoneService")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl<S, B> Service<http::Request<B>> for KeldstoneService<S>
where
    S: Send + Sync + 'static,
    B: Body + Send + 'static,
    B::Data: Buf + Send,
{
    type Response = http::Response<Full<Bytes>>;
    type Error = Infallible;
    type Future =
        Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: http::Request<B>) -> Self::Future {
        let app = Arc::clone(&self.app);
        let limits = self.limits;
        Box::pin(async move { Ok(handle_request(app, limits, request).await) })
    }
}

fn http_version(version: KeldstoneVersion) -> http::Version {
    match version.as_str() {
        "HTTP/1.0" => http::Version::HTTP_10,
        "HTTP/2" => http::Version::HTTP_2,
        "HTTP/3" => http::Version::HTTP_3,
        _ => http::Version::HTTP_11,
    }
}

fn keldstone_version(version: http::Version) -> Option<KeldstoneVersion> {
    match version {
        http::Version::HTTP_10 => Some(KeldstoneVersion::Http10),
        http::Version::HTTP_11 => Some(KeldstoneVersion::Http11),
        #[cfg(feature = "http2")]
        http::Version::HTTP_2 => Some(KeldstoneVersion::Http2),
        #[cfg(feature = "http3")]
        http::Version::HTTP_3 => Some(KeldstoneVersion::Http3),
        _ => None,
    }
}

fn request_from_raw(
    request: RawRequest,
    limits: BridgeLimits,
) -> Result<http::Request<Full<Bytes>>, BridgeError> {
    let RawRequest {
        method,
        version,
        path,
        query,
        headers,
        body,
        body_stream,
        ..
    } = request;
    if body_stream.is_some() {
        return Err(BridgeError::StreamingUnsupported);
    }
    assemble_request(
        method,
        version,
        &path,
        query.as_deref(),
        headers,
        body,
        limits,
    )
}

fn request_from_keldstone(
    request: KeldstoneRequest<'_>,
    limits: BridgeLimits,
) -> Result<http::Request<Full<Bytes>>, BridgeError> {
    if request.body_stream().is_some() {
        return Err(BridgeError::StreamingUnsupported);
    }
    if request.body().len() > limits.max_request_body {
        return Err(BridgeError::RequestTooLarge);
    }
    let path = std::str::from_utf8(request.path()).map_err(|_| BridgeError::InvalidRequest)?;
    let query = match request.query() {
        Some(query) => Some(std::str::from_utf8(query).map_err(|_| BridgeError::InvalidRequest)?),
        None => None,
    };
    let headers = owned_headers(request.headers());
    assemble_request(
        request.method().clone(),
        request.version(),
        path,
        query,
        headers,
        request.body().to_vec(),
        limits,
    )
}

fn owned_headers(headers: RequestHeaders<'_>) -> HeaderMap {
    let mut owned = HeaderMap::with_capacity(headers.len());
    for header in headers.iter() {
        let Ok(name) = HeaderName::from_bytes(header.name) else {
            continue;
        };
        let Ok(value) = HeaderValue::from_bytes(header.value) else {
            continue;
        };
        owned.append(name, value);
    }
    owned
}

fn assemble_request(
    method: Method,
    version: KeldstoneVersion,
    path: &str,
    query: Option<&str>,
    headers: HeaderMap,
    body: Vec<u8>,
    limits: BridgeLimits,
) -> Result<http::Request<Full<Bytes>>, BridgeError> {
    if body.len() > limits.max_request_body {
        return Err(BridgeError::RequestTooLarge);
    }
    let mut target = String::with_capacity(path.len() + query.map_or(0, |value| value.len() + 1));
    target.push_str(path);
    if let Some(query) = query {
        target.push('?');
        target.push_str(query);
    }
    let uri: Uri = target.parse().map_err(|_| BridgeError::InvalidRequest)?;

    let mut request = http::Request::new(Full::new(Bytes::from(body)));
    *request.method_mut() = method;
    *request.uri_mut() = uri;
    *request.version_mut() = http_version(version);
    *request.headers_mut() = headers;
    Ok(request)
}

async fn forward_service<Svc, B>(
    service: &mut Svc,
    limits: BridgeLimits,
    request: http::Request<Full<Bytes>>,
) -> KeldstoneResponse
where
    Svc: Service<http::Request<Full<Bytes>>, Response = http::Response<B>>,
    B: Body,
    B::Data: Buf,
{
    if poll_fn(|cx| service.poll_ready(cx)).await.is_err() {
        return BridgeError::UpstreamFailure.into_response();
    }
    let response = match service.call(request).await {
        Ok(response) => response,
        Err(_) => return BridgeError::UpstreamFailure.into_response(),
    };

    let (parts, body) = response.into_parts();
    let bytes = match collect_bounded(body, limits.max_response_body).await {
        Ok(bytes) => bytes,
        Err(CollectError::TooLarge) => return BridgeError::ResponseTooLarge.into_response(),
        Err(CollectError::Body) => return BridgeError::UpstreamFailure.into_response(),
    };

    let mut response = KeldstoneResponse::full(parts.status, bytes);
    for (name, value) in parts.headers.iter() {
        response.headers_mut().append(name.clone(), value.clone());
    }
    response
}

async fn collect_bounded<B>(body: B, limit: usize) -> Result<Bytes, CollectError>
where
    B: Body,
    B::Data: Buf,
{
    let mut body = Box::pin(body);
    let mut collected = BytesMut::new();
    loop {
        match poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
            None => break,
            Some(Err(_)) => return Err(CollectError::Body),
            Some(Ok(frame)) => {
                let Ok(data) = frame.into_data() else {
                    continue;
                };
                if collected.len().saturating_add(data.remaining()) > limit {
                    return Err(CollectError::TooLarge);
                }
                collected.put(data);
            }
        }
    }
    Ok(collected.freeze())
}

async fn handle_request<S, B>(
    app: Arc<App<S>>,
    limits: BridgeLimits,
    request: http::Request<B>,
) -> http::Response<Full<Bytes>>
where
    S: Send + Sync + 'static,
    B: Body,
    B::Data: Buf,
{
    let (parts, body) = request.into_parts();
    let http::request::Parts {
        method,
        uri,
        version,
        headers,
        ..
    } = parts;

    let Some(version) = keldstone_version(version) else {
        return fixed_http_problem(
            StatusCode::HTTP_VERSION_NOT_SUPPORTED,
            "HTTP Version Not Supported",
        );
    };
    let scheme = match uri.scheme_str() {
        Some("https") => Scheme::Https,
        Some("http") | None => Scheme::Http,
        Some(_) => return fixed_http_problem(StatusCode::BAD_REQUEST, "Bad Request"),
    };
    let target = uri
        .path_and_query()
        .map_or_else(|| "/".to_owned(), |value| value.as_str().to_owned());

    let mut synthetic = match TestRequest::new(method, target) {
        Ok(builder) => builder.version(version).scheme(scheme),
        Err(_) => return fixed_http_problem(StatusCode::BAD_REQUEST, "Bad Request"),
    };
    for (name, value) in headers.iter() {
        let Ok(value) = value.to_str() else {
            return fixed_http_problem(StatusCode::BAD_REQUEST, "Bad Request");
        };
        synthetic = match synthetic.header(name.as_str(), value) {
            Ok(builder) => builder,
            Err(_) => return fixed_http_problem(StatusCode::BAD_REQUEST, "Bad Request"),
        };
    }

    let body = match collect_bounded(body, limits.max_request_body).await {
        Ok(body) => body,
        Err(CollectError::TooLarge) => {
            return fixed_http_problem(StatusCode::PAYLOAD_TOO_LARGE, "Payload Too Large");
        }
        Err(CollectError::Body) => {
            return fixed_http_problem(StatusCode::BAD_REQUEST, "Bad Request");
        }
    };

    let synthetic = synthetic.body(body.to_vec());
    let request = synthetic.request();
    let response = EngineService::call(app.as_ref(), request).await;
    match keldstone_response_to_http(response, limits.max_response_body).await {
        Ok(response) => response,
        Err(CollectError::TooLarge | CollectError::Body) => {
            fixed_http_problem(StatusCode::BAD_GATEWAY, "Bad Gateway")
        }
    }
}

async fn keldstone_response_to_http(
    response: KeldstoneResponse,
    limit: usize,
) -> Result<http::Response<Full<Bytes>>, CollectError> {
    let status = response.status();
    let mut headers = HeaderMap::new();
    for (name, value) in response.headers().iter() {
        headers.append(name.clone(), value.clone());
    }
    let body = match response.into_body() {
        ResponseBody::Empty => Bytes::new(),
        ResponseBody::Full(body) => {
            if body.len() > limit {
                return Err(CollectError::TooLarge);
            }
            body
        }
        ResponseBody::Stream(mut stream) => {
            let mut collected = BytesMut::new();
            loop {
                match poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
                    None => break,
                    Some(Err(_)) => return Err(CollectError::Body),
                    Some(Ok(chunk)) => {
                        if collected.len().saturating_add(chunk.len()) > limit {
                            return Err(CollectError::TooLarge);
                        }
                        collected.extend_from_slice(&chunk);
                    }
                }
            }
            collected.freeze()
        }
    };

    let mut response = http::Response::new(Full::new(body));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

fn fixed_http_problem(status: StatusCode, title: &'static str) -> http::Response<Full<Bytes>> {
    let response = ProblemDetails::new(status, title).into_response();
    let status = response.status();
    let mut headers = HeaderMap::new();
    for (name, value) in response.headers().iter() {
        headers.append(name.clone(), value.clone());
    }
    let body = match response.into_body() {
        ResponseBody::Empty => Bytes::new(),
        ResponseBody::Full(body) => body,
        ResponseBody::Stream(_) => Bytes::new(),
    };

    let mut response = http::Response::new(Full::new(body));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

#[cfg(test)]
mod tests;
