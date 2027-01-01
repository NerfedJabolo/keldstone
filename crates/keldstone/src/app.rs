//! Application routing, typed dispatch, and server integration.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::future::Future;
use std::panic::{AssertUnwindSafe, Location};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use http::{HeaderValue, Method, StatusCode, header};
use keldstone_core::{
    BodyFormat, Input, PathParams, PatternError, ProblemDetails, QueryParams, RawInput,
    RouteConflict, RouteMatch, RoutePattern, Router, ValidationErrors, ValidationIssue,
    decode_path_params, expand_allowed_methods, parse_query,
};
use keldstone_http::{Request, Response, ServerConfig, Service, TargetKind, TransportConfig};
use tracing::Instrument;

#[cfg(feature = "form")]
use crate::MultipartLimits;
use crate::cancellation::{CancellationToken, cancel_streaming_response_on_drop};
use crate::catalog::{RouteCatalog, RouteDescriptor, RouteKind};
#[cfg(feature = "request-decompression")]
use crate::decompression::RequestDecompressionConfig;
#[cfg(feature = "dev-errors")]
use crate::dev_errors::DevErrorPage;
use crate::error::{ErrorContext, ErrorHook};
use crate::error_contract::ErrorResponse;
use crate::fallback::{AllowedMethods, FallbackEndpoint, StatusContext, StatusHandler, StatusMeta};
use crate::fields::RequestFieldSource;
use crate::layer::{Middleware, NextHttp, RequestContext, RouteInfo};
use crate::manifest::{
    ContractManifest, ContractManifestV2, ContractManifestV3, ContractManifestV4,
    ContractManifestV5, ContractManifestV6, ManifestError, ResponseKind, RouteContract,
    WebSocketContract, auto_operation_id, build_manifest, build_manifest_v2, build_manifest_v3,
    build_manifest_v4, build_manifest_v5, build_manifest_v6, build_websocket_route_info,
    validate_operation_id,
};
#[cfg(feature = "metrics")]
use crate::metrics::Metrics;
use crate::middleware::{
    AcceptedEncodings, CompressionConfig, ContentEncoding, CorsConfig, DecodedContentEncoding,
    RequestId, RequestIdConfig, TracingConfig, compress_response,
};
#[cfg(feature = "negotiation")]
use crate::negotiation::MediaType;
#[cfg(feature = "openapi")]
use crate::openapi::{OpenApi, OpenApiError, OpenApiInfo, OpenApiSecurityRequirement};
use crate::raw::{RawCtx, RawHandler, RawRequest};
use crate::response::{
    IntoResponse, handler_timeout as handler_timeout_response, internal_server_error,
    problem_response, validation_response,
};
use crate::schema::JsonSchema;
#[cfg(feature = "static-files")]
use crate::static_files::StaticFiles;
#[cfg(feature = "websocket-binary")]
use crate::websocket_codec::WebSocketCodec;
use crate::{Ctx, Extensions, Guard, Handler, Layer, Next};

/// Default budget for the user pipeline: app/group middleware, route matching,
/// input decoding, typed layers, guards, and the handler itself.
pub const DEFAULT_HANDLER_TIMEOUT: Duration = Duration::from_secs(30);

struct EndpointCall<'a> {
    request: Request<'a>,
    path: &'a str,
    query: Option<&'a str>,
    path_values: &'a [&'a str],
    extensions: Extensions,
}

struct TraceContext {
    started: Instant,
    method: Method,
    path: String,
    route: String,
    span: tracing::Span,
}

#[cfg(feature = "otel")]
fn incoming_trace_context(
    request: &keldstone_http::Request<'_>,
) -> Option<keldstone_trace::TraceContext> {
    let traceparent = request
        .headers()
        .get(keldstone_trace::TRACEPARENT_HEADER)
        .and_then(|value| std::str::from_utf8(value).ok());
    let tracestate = request
        .headers()
        .get(keldstone_trace::TRACESTATE_HEADER)
        .and_then(|value| std::str::from_utf8(value).ok());
    keldstone_trace::TraceContext::from_header_values(traceparent, tracestate)
}

fn short_type_name<T: ?Sized>() -> String {
    let name = std::any::type_name::<T>();
    name.rsplit("::").next().unwrap_or(name).to_owned()
}

/// Public metadata for one registered route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteMetadata {
    method: Method,
    template: String,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    kind: RouteKind,
    operation_id: Option<String>,
    request_streaming: bool,
    errors: Vec<ErrorResponse>,
    guards: Vec<String>,
    layers: Vec<String>,
    middleware: Vec<String>,
    source: Option<String>,
    deprecated: bool,
    sunset: Option<String>,
}

impl RouteMetadata {
    /// The registered HTTP method.
    pub fn method(&self) -> &Method {
        &self.method
    }

    /// The full route template, including group prefixes.
    pub fn template(&self) -> &str {
        &self.template
    }

    /// The optional route name.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Optional short operation summary.
    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    /// Optional operation description.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// Operation tags.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// The route classification.
    pub fn kind(&self) -> RouteKind {
        self.kind
    }

    /// The generated or explicit client operation id, when applicable.
    pub fn operation_id(&self) -> Option<&str> {
        self.operation_id.as_deref()
    }

    /// Whether this route reads a streaming request body.
    pub fn request_streaming(&self) -> bool {
        self.request_streaming
    }

    /// Declared error responses for this route.
    pub fn errors(&self) -> &[ErrorResponse] {
        &self.errors
    }

    /// Guard labels attached to this route.
    pub fn guards(&self) -> &[String] {
        &self.guards
    }

    /// Layer labels attached to this route.
    pub fn layers(&self) -> &[String] {
        &self.layers
    }

    /// Route-scoped middleware labels attached to this route.
    ///
    /// Application- and group-level middleware run outside the matched route
    /// and are not included here.
    pub fn middleware(&self) -> &[String] {
        &self.middleware
    }

    /// Source location of route registration, when available.
    pub fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    /// Whether this route is marked deprecated.
    pub fn deprecated(&self) -> bool {
        self.deprecated
    }

    /// Optional Sunset header value for this route.
    pub fn sunset(&self) -> Option<&str> {
        self.sunset.as_deref()
    }
}

/// Failure to generate a URL from a named route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteUrlError {
    /// No route has this name.
    UnknownRoute(String),
    /// Multiple distinct route templates share this name.
    AmbiguousRoute {
        /// Requested route name.
        name: String,
        /// Distinct matching templates.
        templates: Vec<String>,
    },
    /// A required path parameter is missing.
    MissingParameter {
        /// Route template.
        route: String,
        /// Parameter name.
        parameter: String,
    },
    /// A supplied parameter is not part of the route.
    UnexpectedParameter {
        /// Route template.
        route: String,
        /// Parameter name.
        parameter: String,
    },
    /// A path parameter value cannot be rendered.
    InvalidValue {
        /// Parameter name.
        parameter: String,
        /// Reason the value is invalid.
        reason: &'static str,
    },
}

impl fmt::Display for RouteUrlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRoute(name) => write!(formatter, "unknown route name `{name}`"),
            Self::AmbiguousRoute { name, templates } => {
                write!(formatter, "route name `{name}` is ambiguous: {templates:?}")
            }
            Self::MissingParameter { route, parameter } => {
                write!(
                    formatter,
                    "route `{route}` is missing parameter `{parameter}`"
                )
            }
            Self::UnexpectedParameter { route, parameter } => {
                write!(formatter, "route `{route}` has no parameter `{parameter}`")
            }
            Self::InvalidValue { parameter, reason } => {
                write!(
                    formatter,
                    "invalid value for parameter `{parameter}`: {reason}"
                )
            }
        }
    }
}

impl std::error::Error for RouteUrlError {}

fn combine_route_layers<S>(
    group: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    route: Vec<Arc<dyn Middleware<S>>>,
) -> Option<Arc<[Arc<dyn Middleware<S>>]>> {
    if route.is_empty() {
        return group;
    }
    let mut layers = group.map(|layers| layers.to_vec()).unwrap_or_default();
    layers.extend(route);
    Some(Arc::from(layers))
}

trait Endpoint: Send + Sync + 'static {
    fn template(&self) -> &str;

    fn call<'a>(
        &'a self,
        call: EndpointCall<'a>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>>;

    fn streams_request_body(&self) -> bool {
        false
    }
}

struct TypedEndpoint<C, S, H> {
    handler: H,
    state: Arc<S>,
    path_names: Vec<String>,
    guards: Vec<Arc<dyn Guard<C, S>>>,
    layers: Vec<Arc<dyn Layer<C, S>>>,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    template: String,
    name: Option<String>,
    include_raw: bool,
    #[cfg(feature = "form")]
    typed_multipart_limits: crate::MultipartLimits,
    #[cfg(feature = "negotiation")]
    produces: Vec<MediaType>,
    #[cfg(feature = "negotiation")]
    consumes: Vec<MediaType>,
}

impl<C, S, H> Endpoint for TypedEndpoint<C, S, H>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    H: Handler<C, S>,
{
    fn template(&self) -> &str {
        &self.template
    }

    fn call<'a>(
        &'a self,
        call: EndpointCall<'a>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        if self.group_layers.is_none() {
            return Box::pin(self.call_inner(call));
        }

        let EndpointCall {
            request,
            path,
            query,
            path_values,
            extensions,
        } = call;
        let route = RouteInfo::new(&self.template, self.name.as_deref());
        let ctx = RequestContext::new(request, self.state.as_ref(), extensions, Some(route));
        let mut next = NextHttp::new(move |ctx| {
            let (request, extensions) = ctx.into_parts();
            Box::pin(self.call_inner(EndpointCall {
                request,
                path,
                query,
                path_values,
                extensions,
            }))
        });
        for layer in self
            .group_layers
            .as_ref()
            .expect("group layers are present")
            .iter()
            .rev()
        {
            let layer = layer.as_ref();
            let inner = next;
            next = NextHttp::new(move |ctx| layer.call(ctx, inner));
        }
        next.run(ctx)
    }
}

impl<C, S, H> TypedEndpoint<C, S, H>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    H: Handler<C, S>,
{
    async fn call_inner<'a>(&'a self, call: EndpointCall<'a>) -> Response {
        #[cfg(feature = "negotiation")]
        let mut call = call;
        let request = call.request;
        let body_format = C::body_format();

        #[cfg(feature = "negotiation")]
        if let Err(response) = crate::negotiation::apply_route_constraints(
            &request,
            &mut call.extensions,
            &self.consumes,
            &self.produces,
        ) {
            return *response;
        }

        if C::HAS_BODY
            && !request
                .headers()
                .get("content-type")
                .is_some_and(|value| is_body_media_type(value, body_format))
        {
            return problem_response(&ProblemDetails::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Media Type",
            ));
        }

        let path_params = if self.path_names.is_empty() {
            PathParams::new()
        } else {
            match decode_path_params(&self.path_names, call.path_values) {
                Ok(params) => params,
                Err(issue) => {
                    return validation_response(ValidationErrors::from(issue));
                }
            }
        };

        let query = if C::QUERY_FIELDS.is_empty() {
            QueryParams::new()
        } else {
            match parse_query(call.query) {
                Ok(query) => query,
                Err(issue) => {
                    return validation_response(ValidationErrors::from(issue));
                }
            }
        };

        #[cfg(feature = "form")]
        let typed_multipart =
            if C::HAS_BODY && body_format == BodyFormat::Multipart && !C::FILE_FIELDS.is_empty() {
                let content_type = request
                    .headers()
                    .get("content-type")
                    .and_then(|value| std::str::from_utf8(value).ok())
                    .unwrap_or_default();
                match crate::multipart::parse_multipart_input(
                    content_type,
                    request.body(),
                    self.typed_multipart_limits.clone(),
                )
                .await
                {
                    Ok(parsed) => Some(parsed),
                    Err(error) => return error.into_response(),
                }
            } else {
                None
            };

        let form_fields =
            if C::HAS_BODY && body_format == BodyFormat::Multipart && C::FILE_FIELDS.is_empty() {
                let content_type = request
                    .headers()
                    .get("content-type")
                    .and_then(|value| std::str::from_utf8(value).ok())
                    .unwrap_or_default();
                match crate::form::parse_multipart_fields(content_type, request.body()).await {
                    Ok(fields) => Some(fields),
                    Err(error) => return error.into_response(),
                }
            } else {
                None
            };

        let raw = RawInput::new(&path_params, &query, request.body());
        #[cfg(feature = "form")]
        let raw = if let Some(parsed) = &typed_multipart {
            raw.with_form_fields(&parsed.fields)
                .with_uploads(&parsed.uploads)
        } else {
            raw
        };
        #[cfg(feature = "form")]
        let raw = match form_fields.as_ref() {
            Some(fields) => raw.with_form_fields(fields),
            None => raw,
        };
        #[cfg(not(feature = "form"))]
        let raw = match form_fields.as_ref() {
            Some(fields) => raw.with_form_fields(fields),
            None => raw,
        };
        let input = match if C::HEADER_FIELDS.is_empty() && C::COOKIE_FIELDS.is_empty() {
            C::decode(raw)
        } else {
            let fields = RequestFieldSource::new(request.headers());
            C::decode(raw.with_fields(&fields))
        } {
            Ok(input) => input,
            Err(errors) => return validation_response(errors),
        };

        let raw_request = self
            .include_raw
            .then(|| RawRequest::snapshot(request, call.path, call.query, &path_params));

        let ctx = Ctx::new(
            input,
            Arc::clone(&self.state),
            request.method().clone(),
            request.version(),
            request.peer_addr(),
            call.extensions,
            raw_request,
        );

        let response = if self.layers.is_empty() {
            match run_guards(&self.guards, ctx).await {
                Ok(ctx) => self.handler.call(ctx).await.into_response(),
                Err(problem) => problem_response(&problem),
            }
        } else {
            let mut next = base_next(&self.handler, &self.guards);
            for layer in self.layers.iter().rev() {
                let layer = layer.as_ref();
                let inner = next;
                next = Next::new(move |ctx| layer.call(ctx, inner));
            }
            next.run(ctx).await
        };
        #[cfg(feature = "negotiation")]
        let response = if self.produces.is_empty() {
            response
        } else {
            let mut response = response;
            crate::negotiation::append_vary_accept(response.headers_mut());
            response
        };
        response
    }
}

async fn run_guards<C: 'static, S: 'static>(
    guards: &[Arc<dyn Guard<C, S>>],
    mut ctx: Ctx<C, S>,
) -> Result<Ctx<C, S>, ProblemDetails> {
    for guard in guards {
        ctx = guard.check(ctx).await?;
    }
    Ok(ctx)
}

fn base_next<'a, C, S, H>(handler: &'a H, guards: &'a [Arc<dyn Guard<C, S>>]) -> Next<'a, C, S>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    H: Handler<C, S>,
{
    Next::new(move |ctx| {
        Box::pin(async move {
            match run_guards(guards, ctx).await {
                Ok(ctx) => handler.call(ctx).await.into_response(),
                Err(problem) => problem_response(&problem),
            }
        })
    })
}

struct RawEndpoint<S, H> {
    handler: H,
    state: Arc<S>,
    path_names: Vec<String>,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    template: String,
    name: Option<String>,
    streams_request_body: bool,
    #[cfg(feature = "negotiation")]
    produces: Vec<MediaType>,
    #[cfg(feature = "negotiation")]
    consumes: Vec<MediaType>,
}

impl<S, H> Endpoint for RawEndpoint<S, H>
where
    S: Send + Sync + 'static,
    H: RawHandler<S>,
{
    fn template(&self) -> &str {
        &self.template
    }

    fn streams_request_body(&self) -> bool {
        self.streams_request_body
    }

    fn call<'a>(
        &'a self,
        call: EndpointCall<'a>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        if self.group_layers.is_none() {
            return Box::pin(self.call_inner(call));
        }

        let EndpointCall {
            request,
            path,
            query,
            path_values,
            extensions,
        } = call;
        let route = RouteInfo::new(&self.template, self.name.as_deref());
        let ctx = RequestContext::new(request, self.state.as_ref(), extensions, Some(route));
        let mut next = NextHttp::new(move |ctx| {
            let (request, extensions) = ctx.into_parts();
            Box::pin(self.call_inner(EndpointCall {
                request,
                path,
                query,
                path_values,
                extensions,
            }))
        });
        for layer in self
            .group_layers
            .as_ref()
            .expect("group layers are present")
            .iter()
            .rev()
        {
            let layer = layer.as_ref();
            let inner = next;
            next = NextHttp::new(move |ctx| layer.call(ctx, inner));
        }
        next.run(ctx)
    }
}

fn insert_request_authority(request: &Request<'_>, extensions: &mut crate::Extensions) {
    if let Some(authority) = request
        .authority()
        .and_then(|authority| std::str::from_utf8(authority).ok())
    {
        extensions.insert(crate::raw::RequestAuthority(authority.to_owned()));
    }
}

impl<S, H> RawEndpoint<S, H>
where
    S: Send + Sync + 'static,
    H: RawHandler<S>,
{
    async fn call_inner<'a>(&'a self, mut call: EndpointCall<'a>) -> Response {
        insert_request_authority(&call.request, &mut call.extensions);
        #[cfg(feature = "negotiation")]
        if let Err(response) = crate::negotiation::apply_route_constraints(
            &call.request,
            &mut call.extensions,
            &self.consumes,
            &self.produces,
        ) {
            return *response;
        }
        let path_params = if self.path_names.is_empty() {
            PathParams::new()
        } else {
            match decode_path_params(&self.path_names, call.path_values) {
                Ok(params) => params,
                Err(issue) => {
                    return validation_response(ValidationErrors::from(issue));
                }
            }
        };

        let raw = RawRequest::snapshot(call.request, call.path, call.query, &path_params);
        let ctx = RawCtx::new(raw, Arc::clone(&self.state), call.extensions);
        let response = self.handler.call(ctx).await.into_response();
        #[cfg(feature = "negotiation")]
        let response = if self.produces.is_empty() {
            response
        } else {
            let mut response = response;
            crate::negotiation::append_vary_accept(response.headers_mut());
            response
        };
        response
    }
}

/// An application with typed routes and shared state.
pub struct App<S> {
    state: Arc<S>,
    router: Router<Arc<dyn Endpoint>>,
    registered_methods: Vec<Method>,
    contracts: Vec<RouteContract>,
    websocket_contracts: Vec<WebSocketContract>,
    route_metadata: Vec<RouteMetadata>,
    middlewares: Vec<Arc<dyn Middleware<S>>>,
    handler_timeout: Duration,
    request_id: Option<RequestIdConfig>,
    cors: Option<CorsConfig>,
    compression: Option<CompressionConfig>,
    #[cfg(feature = "request-decompression")]
    request_decompression: Option<RequestDecompressionConfig>,
    tracing: Option<TracingConfig>,
    cancellation: bool,
    #[cfg(feature = "metrics")]
    metrics: Option<Metrics>,
    error_hook: Option<ErrorHook>,
    #[cfg(feature = "negotiation")]
    negotiation: bool,
    #[cfg(feature = "form")]
    typed_multipart_limits: MultipartLimits,
    fallback: Option<Arc<dyn FallbackEndpoint<S>>>,
    method_not_allowed: Option<Arc<dyn FallbackEndpoint<S>>>,
    status_handlers: BTreeMap<StatusCode, Arc<dyn StatusHandler<S>>>,
    #[cfg(feature = "dev-errors")]
    dev_error_page: Option<DevErrorPage>,
}

impl<S> App<S> {
    /// Create an app with shared application state.
    pub fn new(state: S) -> Self {
        Self {
            state: Arc::new(state),
            router: Router::new(),
            registered_methods: Vec::new(),
            contracts: Vec::new(),
            websocket_contracts: Vec::new(),
            route_metadata: Vec::new(),
            middlewares: Vec::new(),
            handler_timeout: DEFAULT_HANDLER_TIMEOUT,
            request_id: None,
            cors: None,
            compression: None,
            #[cfg(feature = "request-decompression")]
            request_decompression: None,
            tracing: None,
            cancellation: false,
            #[cfg(feature = "metrics")]
            metrics: None,
            error_hook: None,
            #[cfg(feature = "negotiation")]
            negotiation: false,
            #[cfg(feature = "form")]
            typed_multipart_limits: MultipartLimits::default(),
            fallback: None,
            method_not_allowed: None,
            status_handlers: BTreeMap::new(),
            #[cfg(feature = "dev-errors")]
            dev_error_page: None,
        }
    }

    /// Set the budget for middleware, routing, input decoding, layers, guards,
    /// and handler execution.
    ///
    /// The default is [`DEFAULT_HANDLER_TIMEOUT`]. Exceeding the budget drops
    /// the pipeline future and returns a 504 Problem Details response.
    pub fn with_handler_timeout(mut self, timeout: Duration) -> Self {
        self.handler_timeout = timeout;
        self
    }

    /// Enable request-id generation and response headers for every route.
    ///
    /// The id is also inserted into request extensions as [`RequestId`].
    pub fn with_request_id(mut self, config: RequestIdConfig) -> Self {
        self.request_id = Some(config);
        self
    }

    /// Enable a per-request `CancellationToken` extension and cooperative
    /// cancellation on handler timeout/panic and streaming response drop.
    pub fn with_cancellation(mut self) -> Self {
        self.cancellation = true;
        self
    }

    /// Enable CORS handling for every route, including preflight requests.
    pub fn with_cors(mut self, config: CorsConfig) -> Self {
        self.cors = Some(config);
        self
    }

    /// Enable gzip compression for complete buffered responses.
    pub fn with_compression(mut self, config: CompressionConfig) -> Self {
        self.compression = Some(config);
        self
    }

    /// Decode request bodies carrying a configured `Content-Encoding`.
    #[cfg(feature = "request-decompression")]
    pub fn with_request_decompression(mut self, config: RequestDecompressionConfig) -> Self {
        self.request_decompression = Some(config);
        self
    }

    /// Emit one `tracing` info event per completed request.
    pub fn with_tracing(mut self, config: TracingConfig) -> Self {
        self.tracing = Some(config);
        self
    }

    /// Enable low-cardinality route-template metrics for every request.
    #[cfg(feature = "metrics")]
    pub fn with_metrics(mut self, metrics: Metrics) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Add route-agnostic middleware around the application pipeline.
    ///
    /// Middleware runs in registration order. App-level middleware wraps
    /// routing, including CORS preflight, unmatched routes, automatic OPTIONS,
    /// and 405 responses. It runs after request-id resolution and before
    /// input extraction.
    pub fn layer<M>(mut self, middleware: M) -> Self
    where
        M: Middleware<S>,
    {
        self.middlewares.push(Arc::new(middleware));
        self
    }

    /// Add middleware without consuming the app.
    ///
    /// This is useful for optional tooling mounted after route registration,
    /// such as the developer panel's metadata-only request log.
    pub fn push_middleware<M>(&mut self, middleware: M)
    where
        M: Middleware<S>,
    {
        self.middlewares.push(Arc::new(middleware));
    }

    /// Report responses with 4xx and 5xx statuses after response shaping.
    ///
    /// This includes validation failures, application problem responses,
    /// panics, and handler timeouts. A panic inside the hook is caught and
    /// ignored. The hook must not block for long on the request path.
    pub fn with_error_hook<F>(mut self, hook: F) -> Self
    where
        F: Fn(&ErrorContext) + Send + Sync + 'static,
    {
        self.error_hook = Some(Arc::new(hook));
        self
    }

    /// Install loopback-first HTML error pages after routes are registered.
    ///
    /// This runs after routing, handlers, fallback handlers, and custom status
    /// handlers, so custom status handlers are preserved. Call it after route
    /// registration. JSON requests and non-loopback peers keep the original
    /// Problem Details response.
    #[cfg(feature = "dev-errors")]
    pub fn with_dev_error_page(mut self, page: DevErrorPage) -> Self
    where
        S: Send + Sync + 'static,
    {
        self.dev_error_page = Some(page.with_catalog(self.route_catalog()));
        self
    }

    /// Insert a request-scoped [`crate::Accepted`] content-negotiation extension.
    ///
    /// The extension exposes the parsed `Accept` and `Content-Type` headers.
    /// It is opt-in so the default request path performs no negotiation work.
    #[cfg(feature = "negotiation")]
    pub fn with_content_negotiation(mut self) -> Self {
        self.negotiation = true;
        self
    }

    /// Configure limits for typed multipart form decoding.
    ///
    /// The default matches [`MultipartLimits::default`]. This affects typed
    /// multipart inputs, including file fields; the raw `MultipartForm` API
    /// continues to take its own limits.
    #[cfg(feature = "form")]
    pub fn with_multipart_limits(mut self, limits: MultipartLimits) -> Self {
        self.typed_multipart_limits = limits;
        self
    }

    /// Register a fallback handler for unmatched paths.
    ///
    /// The handler receives an owned [`RawRequest`] snapshot, application state,
    /// and request extensions. It is not part of OpenAPI or generated client
    /// contracts. App-level middleware wraps fallback responses; group middleware
    /// does not apply to unmatched paths. Automatic `OPTIONS` and `OPTIONS *`
    /// responses are not routed through the fallback handler.
    pub fn fallback<H>(mut self, handler: H) -> Self
    where
        S: Send + Sync + 'static,
        H: RawHandler<S>,
    {
        self.fallback = Some(Arc::new(handler));
        self
    }

    /// Register a handler for paths matched with an unsupported method.
    ///
    /// The computed method list is placed in request extensions as
    /// [`AllowedMethods`]. The framework overwrites the response `Allow` header
    /// with the computed list after the handler returns.
    pub fn method_not_allowed<H>(mut self, handler: H) -> Self
    where
        S: Send + Sync + 'static,
        H: RawHandler<S>,
    {
        self.method_not_allowed = Some(Arc::new(handler));
        self
    }

    /// Register a handler that can replace responses with one final status.
    ///
    /// Status handlers run after middleware, routing, handlers, fallback/405
    /// handlers, panics, and handler timeouts, but before CORS, compression,
    /// request-id, metrics, tracing, and the error hook. The request body is not
    /// part of [`StatusContext`]; request metadata is captured only when at least
    /// one status handler is registered. A handler returning a different status
    /// does not trigger another status handler.
    pub fn with_status_handler<F, Fut>(mut self, status: StatusCode, handler: F) -> Self
    where
        S: Send + Sync + 'static,
        F: Fn(StatusContext<S>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        self.status_handlers
            .insert(status, Arc::new(handler) as Arc<dyn StatusHandler<S>>);
        self
    }

    /// Metadata for routes registered in registration order.
    pub fn route_metadata(&self) -> &[RouteMetadata] {
        &self.route_metadata
    }

    /// Build a safe introspection snapshot of every registered route.
    ///
    /// Route contract lowering failures are reported per route instead of
    /// failing the whole catalog.
    pub fn route_catalog(&self) -> RouteCatalog {
        let mut descriptors = Vec::with_capacity(self.route_metadata.len());
        for metadata in &self.route_metadata {
            let mut contract = None;
            let mut contract_error = None;
            if metadata.kind == RouteKind::Typed {
                if let Some(route) = self.contracts.iter().find(|route| {
                    route.method == metadata.method && route.path == metadata.template
                }) {
                    match crate::manifest::build_http_route_info(route) {
                        Ok(info) => contract = Some(info),
                        Err(error) => contract_error = Some(error.to_string()),
                    }
                }
            } else if metadata.kind == RouteKind::WebSocket
                && let Some(route) = self.websocket_contracts.iter().find(|route| {
                    route.path == metadata.template
                        && metadata.operation_id.as_deref() == Some(route.operation_id.as_str())
                })
            {
                match build_websocket_route_info(route) {
                    Ok(info) => contract = Some(info),
                    Err(error) => contract_error = Some(error.to_string()),
                }
            }
            descriptors.push(RouteDescriptor {
                method: metadata.method.clone(),
                path: metadata.template.clone(),
                name: metadata.name.clone(),
                operation_id: metadata.operation_id.clone(),
                summary: metadata.summary.clone(),
                description: metadata.description.clone(),
                tags: metadata.tags.clone(),
                kind: metadata.kind,
                request_streaming: metadata.request_streaming,
                contract,
                contract_error,
                errors: metadata.errors.clone(),
                guards: metadata.guards.clone(),
                layers: metadata.layers.clone(),
                source: metadata.source.clone(),
                deprecated: metadata.deprecated,
                sunset: metadata.sunset.clone(),
            });
        }
        descriptors.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.method.as_str().cmp(right.method.as_str()))
                .then_with(|| left.kind.cmp(&right.kind))
        });
        let middleware = self
            .route_metadata
            .iter()
            .filter(|metadata| !metadata.middleware.is_empty())
            .map(|metadata| {
                (
                    metadata.method.clone(),
                    metadata.template.clone(),
                    metadata.middleware.clone(),
                )
            })
            .collect();
        RouteCatalog::new(descriptors, middleware)
    }

    /// Serialize the route catalog as deterministic pretty JSON.
    pub fn route_catalog_json(&self) -> Result<String, serde_json::Error> {
        self.route_catalog().to_json_pretty()
    }

    /// Generate a path for a named route.
    pub fn url_for<'a, I>(&self, name: &str, params: I) -> Result<String, RouteUrlError>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let templates = self
            .route_metadata
            .iter()
            .filter(|metadata| metadata.name() == Some(name))
            .map(|metadata| metadata.template())
            .collect::<BTreeSet<_>>();
        let mut templates = templates.into_iter().collect::<Vec<_>>();
        templates.sort_unstable();
        let template = match templates.as_slice() {
            [] => return Err(RouteUrlError::UnknownRoute(name.to_owned())),
            [template] => *template,
            _ => {
                return Err(RouteUrlError::AmbiguousRoute {
                    name: name.to_owned(),
                    templates: templates.into_iter().map(str::to_owned).collect(),
                });
            }
        };
        let pattern = RoutePattern::parse(template)
            .expect("registered route patterns are validated at registration");
        pattern.render(params).map_err(|error| match error {
            keldstone_core::RouteRenderError::MissingParameter(parameter) => {
                RouteUrlError::MissingParameter {
                    route: template.to_owned(),
                    parameter,
                }
            }
            keldstone_core::RouteRenderError::UnknownParameter(parameter) => {
                RouteUrlError::UnexpectedParameter {
                    route: template.to_owned(),
                    parameter,
                }
            }
            keldstone_core::RouteRenderError::InvalidValue { parameter, reason } => {
                RouteUrlError::InvalidValue { parameter, reason }
            }
        })
    }

    /// Register a group of routes under a common prefix.
    ///
    /// Group layers added before route registration apply to later routes in
    /// the group, including routes in nested groups created afterward. Group
    /// middleware runs only for matched endpoints (and an implicit HEAD for a
    /// GET route), not for automatic OPTIONS, 404, or 405 responses.
    pub fn group<F>(&mut self, prefix: &str, configure: F) -> Result<(), RouteError>
    where
        F: FnOnce(&mut Group<'_, S>) -> Result<(), RouteError>,
    {
        let prefix = validate_group_prefix(prefix)?;
        let mut group = Group {
            app: self,
            prefix,
            layers: None,
            tags: Vec::new(),
        };
        configure(&mut group)
    }

    /// Register a static-file service at a mount prefix.
    ///
    /// Registers the exact prefix (serving its index) and a `{*path}`
    /// catch-all route. Use `prefix = "/"` for a root/SPA mount.
    #[cfg(feature = "static-files")]
    pub fn serve_static(&mut self, prefix: &str, files: StaticFiles) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
    {
        let prefix = validate_group_prefix(prefix)?;
        let parameter = files.path_parameter_name().to_owned();
        let (exact, catch_all) = static_route_paths(&prefix, &parameter);
        self.get(&exact).handle_raw(files.clone())?;
        self.get(&catch_all).handle_raw(files)?;
        Ok(())
    }

    /// Borrow application state.
    pub fn state(&self) -> &S {
        &self.state
    }

    /// Export the versioned client contract manifest without binding a socket.
    ///
    /// Only schema-bearing typed routes are included. Raw routes, routes with
    /// raw responses, HEAD, and OPTIONS are omitted. Unsupported schema
    /// constructs fail the export instead of being approximated.
    pub fn contract_manifest(&self) -> Result<ContractManifest, ManifestError> {
        build_manifest(&self.contracts)
    }

    /// Export the client contract manifest as deterministic pretty JSON.
    pub fn contract_manifest_json(&self) -> Result<String, ManifestError> {
        self.contract_manifest()?
            .to_json_pretty()
            .map_err(|error| ManifestError::new(format!("failed to serialize manifest: {error}")))
    }

    /// Export the richer version-2 contract manifest.
    pub fn contract_manifest_v2(&self) -> Result<ContractManifestV2, ManifestError> {
        build_manifest_v2(&self.contracts)
    }

    /// Export the richer version-2 manifest as deterministic pretty JSON.
    pub fn contract_manifest_v2_json(&self) -> Result<String, ManifestError> {
        self.contract_manifest_v2()?
            .to_json_pretty()
            .map_err(|error| ManifestError::new(format!("failed to serialize manifest: {error}")))
    }

    /// Export the version-3 contract manifest, including multipart file fields.
    pub fn contract_manifest_v3(&self) -> Result<ContractManifestV3, ManifestError> {
        build_manifest_v3(&self.contracts)
    }

    /// Export the version-3 manifest as deterministic pretty JSON.
    pub fn contract_manifest_v3_json(&self) -> Result<String, ManifestError> {
        self.contract_manifest_v3()?
            .to_json_pretty()
            .map_err(|error| ManifestError::new(format!("failed to serialize manifest: {error}")))
    }

    /// Export the version-4 manifest with explicit response framing metadata.
    pub fn contract_manifest_v4(&self) -> Result<ContractManifestV4, ManifestError> {
        build_manifest_v4(&self.contracts)
    }

    /// Export the version-4 manifest as deterministic pretty JSON.
    pub fn contract_manifest_v4_json(&self) -> Result<String, ManifestError> {
        self.contract_manifest_v4()?
            .to_json_pretty()
            .map_err(|error| ManifestError::new(format!("failed to serialize manifest: {error}")))
    }

    /// Export the version-5 manifest, including WebSocket and streaming metadata.
    pub fn contract_manifest_v5(&self) -> Result<ContractManifestV5, ManifestError> {
        build_manifest_v5(&self.contracts, &self.websocket_contracts)
    }

    /// Export the version-5 manifest as deterministic pretty JSON.
    pub fn contract_manifest_v5_json(&self) -> Result<String, ManifestError> {
        self.contract_manifest_v5()?
            .to_json_pretty()
            .map_err(|error| ManifestError::new(format!("failed to serialize manifest: {error}")))
    }

    /// Export the version-6 manifest, including declared error responses.
    pub fn contract_manifest_v6(&self) -> Result<ContractManifestV6, ManifestError> {
        build_manifest_v6(&self.contracts, &self.websocket_contracts)
    }

    /// Export the version-6 manifest as deterministic pretty JSON.
    pub fn contract_manifest_v6_json(&self) -> Result<String, ManifestError> {
        self.contract_manifest_v6()?
            .to_json_pretty()
            .map_err(|error| ManifestError::new(format!("failed to serialize manifest: {error}")))
    }

    /// Build an OpenAPI 3.1 document from schema-bearing routes.
    #[cfg(feature = "openapi")]
    pub fn openapi(&self) -> Result<OpenApi, OpenApiError> {
        self.openapi_with(OpenApiInfo::default())
    }

    /// Build an OpenAPI 3.1 document with custom API information.
    #[cfg(feature = "openapi")]
    pub fn openapi_with(&self, info: OpenApiInfo) -> Result<OpenApi, OpenApiError> {
        crate::openapi::build_openapi(&self.contracts, &self.websocket_contracts, info)
    }

    /// Build and serialize an OpenAPI 3.1 document.
    #[cfg(feature = "openapi")]
    pub fn openapi_json(&self) -> Result<String, OpenApiError> {
        Ok(self.openapi()?.to_json_pretty().to_owned())
    }

    /// Register a GET liveness endpoint.
    #[cfg(feature = "health")]
    pub fn serve_liveness(&mut self, path: &str) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
    {
        self.get(path).handle_raw(crate::health::Liveness)?;
        Ok(())
    }

    /// Register a GET readiness endpoint backed by `health`.
    #[cfg(feature = "health")]
    pub fn serve_readiness(
        &mut self,
        path: &str,
        health: crate::health::Health,
    ) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
    {
        self.get(path).handle_raw(health)?;
        Ok(())
    }

    /// Register a GET Prometheus metrics endpoint backed by `metrics`.
    #[cfg(feature = "metrics")]
    pub fn serve_metrics(
        &mut self,
        path: &str,
        metrics: crate::metrics::Metrics,
    ) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
    {
        self.get(path).handle_raw(metrics)?;
        Ok(())
    }

    /// Begin a GET route.
    #[track_caller]
    pub fn get(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::GET, path)
    }

    /// Begin a typed WebSocket route.
    #[cfg(feature = "websocket")]
    pub fn websocket(&mut self, path: &str) -> WebSocketRouteBuilder<'_, S> {
        WebSocketRouteBuilder {
            app: self,
            path: path.to_owned(),
            group_layers: None,
            name: None,
            summary: None,
            description: None,
            tags: Vec::new(),
            operation_id: None,
            options: crate::websocket::WebSocketOptions::new(),
            #[cfg(feature = "openapi")]
            explicit_security: Vec::new(),
        }
    }

    /// Begin a POST route.
    #[track_caller]
    pub fn post(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::POST, path)
    }

    /// Begin a PUT route.
    #[track_caller]
    pub fn put(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::PUT, path)
    }

    /// Begin a PATCH route.
    #[track_caller]
    pub fn patch(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::PATCH, path)
    }

    /// Begin a DELETE route.
    #[track_caller]
    pub fn delete(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::DELETE, path)
    }

    /// Begin an explicit HEAD route.
    #[track_caller]
    pub fn head(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::HEAD, path)
    }

    /// Begin an explicit OPTIONS route.
    #[track_caller]
    pub fn options(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::OPTIONS, path)
    }

    /// Begin a CONNECT route.
    #[track_caller]
    pub fn connect(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::CONNECT, path)
    }

    /// Begin a route for an arbitrary method.
    #[track_caller]
    pub fn route(&mut self, method: Method, path: &str) -> RouteBuilder<'_, S> {
        RouteBuilder {
            app: self,
            method,
            path: path.to_owned(),
            group_layers: None,
            middleware: Vec::new(),
            middleware_names: Vec::new(),
            name: None,
            summary: None,
            description: None,
            tags: Vec::new(),
            source: format!(
                "{}:{}",
                Location::caller().file(),
                Location::caller().line()
            ),
            deprecated: false,
            sunset: None,
            stream_request_body: false,
            #[cfg(feature = "negotiation")]
            produces: Vec::new(),
            #[cfg(feature = "negotiation")]
            consumes: Vec::new(),
        }
    }

    fn record_method(&mut self, method: &Method) {
        if !self
            .registered_methods
            .iter()
            .any(|registered| registered == method)
        {
            self.registered_methods.push(method.clone());
        }
    }

    async fn dispatch<'a>(&'a self, request: Request<'a>) -> Response
    where
        S: Send + Sync + 'static,
    {
        #[cfg(feature = "request-decompression")]
        if let Some(config) = &self.request_decompression {
            return self.dispatch_decompressed(request, config).await;
        }
        self.dispatch_inner(request, None).await
    }

    #[cfg(feature = "request-decompression")]
    async fn dispatch_decompressed<'a>(
        &'a self,
        request: Request<'a>,
        config: &RequestDecompressionConfig,
    ) -> Response
    where
        S: Send + Sync + 'static,
    {
        let encoding = match crate::decompression::resolve_encoding(&request, config) {
            Ok(Some(encoding)) => encoding,
            Ok(None) => return self.dispatch_inner(request, None).await,
            Err(error) => return error.into_response(),
        };
        let headers = crate::decompression::filtered_headers(&request);
        if let Some(source) = request.body_stream().cloned() {
            let (body, task) = crate::decompression::spawn_stream_decode(
                source,
                encoding,
                config.max_body_bytes_limit(),
            );
            let response = {
                let decoded = request.with_body_stream_and_headers(&body, &headers);
                self.dispatch_inner(decoded, Some(encoding)).await
            };
            task.abort();
            response
        } else {
            let body = match crate::decompression::decode_buffered(
                request.body(),
                encoding,
                config.max_body_bytes_limit(),
            )
            .await
            {
                Ok(body) => body,
                Err(error) => return error.into_response(),
            };
            let decoded = request.with_body_and_headers(&body, &headers);
            self.dispatch_inner(decoded, Some(encoding)).await
        }
    }

    async fn dispatch_inner<'a>(
        &'a self,
        request: Request<'a>,
        decoded_encoding: Option<ContentEncoding>,
    ) -> Response
    where
        S: Send + Sync + 'static,
    {
        if let Some(body) = request.body_stream()
            && !self.endpoint_streams_request_body(request)
        {
            return match body.read_to_end().await {
                Ok(bytes) => {
                    let buffered = request.with_body(&bytes);
                    self.dispatch_buffered(buffered, decoded_encoding).await
                }
                Err(error) => error.into_response(),
            };
        }
        self.dispatch_buffered(request, decoded_encoding).await
    }

    fn endpoint_streams_request_body(&self, request: Request<'_>) -> bool {
        let Ok(path) = std::str::from_utf8(request.path()) else {
            return false;
        };
        if request.target_kind() == TargetKind::Asterisk {
            return false;
        }
        let path = if request.target_kind() == TargetKind::Absolute && path.is_empty() {
            "/"
        } else {
            path
        };
        matches!(
            self.router.match_route(request.method(), path),
            RouteMatch::Found { endpoint, .. } if endpoint.streams_request_body()
        )
    }

    async fn dispatch_buffered<'a>(
        &'a self,
        request: Request<'a>,
        decoded_encoding: Option<ContentEncoding>,
    ) -> Response
    where
        S: Send + Sync + 'static,
    {
        #[cfg(feature = "metrics")]
        let metrics_started = self.metrics.as_ref().map(|_| Instant::now());
        let request_id = self
            .request_id
            .as_ref()
            .map(|config| config.resolve(&request));
        let status_meta = (!self.status_handlers.is_empty())
            .then(|| StatusMeta::capture(&request, request_id.as_deref()));
        #[cfg(feature = "dev-errors")]
        let dev_meta = self
            .dev_error_page
            .is_some()
            .then(|| StatusMeta::capture(&request, request_id.as_deref()));
        #[cfg(feature = "otel")]
        let incoming_trace = incoming_trace_context(&request);
        let trace = self.tracing.as_ref().map(|_| {
            let started = Instant::now();
            let method = request.method().clone();
            let path = String::from_utf8_lossy(request.path()).into_owned();
            let route = self.route_label(request).to_owned();
            let span = tracing::info_span!(
                "keldstone.request",
                method = %method,
                path = %path,
                route = %route,
                request_id = tracing::field::Empty,
                status = tracing::field::Empty,
                latency_ms = tracing::field::Empty,
            );
            if let Some(request_id) = &request_id {
                span.record("request_id", request_id.as_str());
            }
            #[cfg(feature = "otel")]
            if let Some(context) = &incoming_trace {
                let _ = context.set_parent(&span);
            }
            TraceContext {
                started,
                method,
                path,
                route,
                span,
            }
        });

        let mut extensions = Extensions::new();
        let cancellation = self.cancellation.then(CancellationToken::new);
        if let Some(token) = &cancellation {
            extensions.insert(token.clone());
        }
        if let Some(request_id) = &request_id {
            extensions.insert(RequestId::new(request_id.clone()));
        }
        #[cfg(feature = "otel")]
        if let Some(context) = incoming_trace {
            extensions.insert(context);
        }
        if let Some(encoding) = decoded_encoding {
            extensions.insert(DecodedContentEncoding(encoding));
        }
        #[cfg(feature = "negotiation")]
        if self.negotiation {
            extensions.insert(crate::negotiation::Accepted::from_request(&request));
        }

        let request_snapshot = request;
        let preflight = self
            .cors
            .as_ref()
            .and_then(|cors| cors.preflight_response(&request));
        let cors_plan = if preflight.is_some() {
            None
        } else {
            self.cors
                .as_ref()
                .and_then(|cors| cors.actual_plan(&request))
        };
        let accepted_encodings = if preflight.is_none() {
            self.compression
                .as_ref()
                .map(|_| AcceptedEncodings::from_request(&request))
        } else {
            None
        };

        let trace_span = trace.as_ref().map(|trace| trace.span.clone());
        let pipeline = AssertUnwindSafe(async move {
            let future = async move {
                if self.middlewares.is_empty() {
                    match preflight {
                        Some(response) => response,
                        None => self.dispatch_route(request, extensions).await,
                    }
                } else {
                    let ctx = RequestContext::new(request, self.state.as_ref(), extensions, None);
                    let mut next = NextHttp::new(move |ctx| {
                        let (request, extensions) = ctx.into_parts();
                        Box::pin(async move {
                            match preflight {
                                Some(response) => response,
                                None => self.dispatch_route(request, extensions).await,
                            }
                        })
                    });
                    for middleware in self.middlewares.iter().rev() {
                        let middleware = middleware.as_ref();
                        let inner = next;
                        next = NextHttp::new(move |ctx| middleware.call(ctx, inner));
                    }
                    next.run(ctx).await
                }
            };
            if let Some(span) = trace_span {
                future.instrument(span).await
            } else {
                future.await
            }
        });
        let mut response =
            match tokio::time::timeout(self.handler_timeout, pipeline.catch_unwind()).await {
                Ok(Ok(response)) => response,
                Ok(Err(_panic)) => {
                    if let Some(token) = &cancellation {
                        token.cancel();
                    }
                    internal_server_error()
                }
                Err(_) => {
                    if let Some(token) = &cancellation {
                        token.cancel();
                    }
                    handler_timeout_response()
                }
            };
        if !response.status().is_informational()
            && let (Some(handler), Some(meta)) = (
                self.status_handlers.get(&response.status()).cloned(),
                status_meta,
            )
        {
            let context = StatusContext::from_meta(meta, Arc::clone(&self.state), response);
            response = match AssertUnwindSafe(handler.call(context)).catch_unwind().await {
                Ok(response) => response,
                Err(_panic) => internal_server_error(),
            };
        }
        #[cfg(feature = "dev-errors")]
        if let (Some(page), Some(meta)) = (self.dev_error_page.as_ref(), dev_meta) {
            let context = StatusContext::from_meta(meta, Arc::clone(&self.state), response);
            response = page.render(context);
        }
        if let Some(plan) = cors_plan {
            plan.apply(&mut response);
        }
        if let Some(compression) = &self.compression {
            compress_response(&mut response, accepted_encodings.as_ref(), compression).await;
        }
        self.apply_request_id(&mut response, request_id.as_deref());
        if let Some(token) = cancellation {
            cancel_streaming_response_on_drop(&mut response, token);
        }
        #[cfg(feature = "metrics")]
        if let (Some(metrics), Some(started)) = (&self.metrics, metrics_started) {
            let route = self.route_label(request_snapshot);
            metrics.record(
                request_snapshot.method(),
                route,
                response.status(),
                started.elapsed(),
            );
        }
        Self::finish_trace(trace.as_ref(), request_id.as_deref(), response.status());
        self.report_error(request_snapshot, request_id.as_deref(), &response);
        response
    }

    fn route_label<'a>(&'a self, request: Request<'_>) -> &'a str {
        let Ok(path) = std::str::from_utf8(request.path()) else {
            return "<invalid-path>";
        };
        if request.target_kind() == TargetKind::Asterisk {
            return if *request.method() == Method::OPTIONS {
                "<options-star>"
            } else {
                "<invalid-target>"
            };
        }
        let path = if request.target_kind() == TargetKind::Absolute && path.is_empty() {
            "/"
        } else {
            path
        };
        match self.router.match_route(request.method(), path) {
            RouteMatch::Found { endpoint, .. } => endpoint.template(),
            RouteMatch::OptionsAutomatic { .. } => "<auto-options>",
            RouteMatch::MethodNotAllowed { .. } => "<method-not-allowed>",
            RouteMatch::NotFound => "<not-found>",
        }
    }

    fn report_error(&self, request: Request<'_>, request_id: Option<&str>, response: &Response) {
        let Some(hook) = &self.error_hook else {
            return;
        };
        let status = response.status();
        if !(status.is_client_error() || status.is_server_error()) {
            return;
        }
        let context = ErrorContext {
            method: request.method().clone(),
            path: String::from_utf8_lossy(request.path()).into_owned(),
            status,
            request_id: request_id.map(str::to_owned),
        };
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| hook(&context)));
    }

    fn apply_request_id(&self, response: &mut Response, request_id: Option<&str>) {
        if let (Some(config), Some(request_id)) = (&self.request_id, request_id)
            && let Ok(value) = HeaderValue::from_str(request_id)
        {
            response
                .headers_mut()
                .insert(config.header().clone(), value);
        }
    }

    fn finish_trace(trace: Option<&TraceContext>, request_id: Option<&str>, status: StatusCode) {
        let Some(trace) = trace else {
            return;
        };
        let latency_ms = trace.started.elapsed().as_secs_f64() * 1000.0;
        trace.span.record("status", u64::from(status.as_u16()));
        trace.span.record("latency_ms", latency_ms);
        let _entered = trace.span.enter();
        if let Some(request_id) = request_id {
            tracing::info!(
                method = %trace.method,
                path = %trace.path,
                route = %trace.route,
                status = status.as_u16(),
                latency_ms,
                request_id,
                "keldstone request completed"
            );
        } else {
            tracing::info!(
                method = %trace.method,
                path = %trace.path,
                route = %trace.route,
                status = status.as_u16(),
                latency_ms,
                "keldstone request completed"
            );
        }
    }

    async fn dispatch_route<'a>(
        &'a self,
        request: Request<'a>,
        extensions: Extensions,
    ) -> Response {
        let method = request.method();

        let path = match std::str::from_utf8(request.path()) {
            Ok(path) => path,
            Err(_) => {
                return validation_response(ValidationErrors::from(ValidationIssue::new(
                    "#/path",
                    "invalid_encoding",
                    "request path is not valid UTF-8",
                )));
            }
        };

        if request.target_kind() == TargetKind::Asterisk {
            if *method != Method::OPTIONS {
                return validation_response(ValidationErrors::from(ValidationIssue::new(
                    "#/path",
                    "invalid_target",
                    "the asterisk target is valid only for OPTIONS",
                )));
            }
            let allowed = expand_allowed_methods(self.registered_methods.iter().cloned());
            return no_content_with_allow(&allowed);
        }

        let path = if request.target_kind() == TargetKind::Absolute && path.is_empty() {
            "/"
        } else {
            path
        };

        let raw_query = match request.query() {
            Some(bytes) => match std::str::from_utf8(bytes) {
                Ok(query) => Some(query),
                Err(_) => {
                    return validation_response(ValidationErrors::from(ValidationIssue::new(
                        "#/query",
                        "invalid_encoding",
                        "query string is not valid UTF-8",
                    )));
                }
            },
            None => None,
        };

        match self.router.match_route(method, path) {
            RouteMatch::Found { endpoint, captures } => {
                let deprecation = self
                    .route_metadata
                    .iter()
                    .find(|metadata| {
                        metadata.method == *method && metadata.template == endpoint.template()
                    })
                    .map_or((false, None), |metadata| {
                        (metadata.deprecated, metadata.sunset.as_deref())
                    });
                let call = EndpointCall {
                    request,
                    path,
                    query: raw_query,
                    path_values: captures.as_slice(),
                    extensions,
                };
                let mut response = endpoint.call(call).await;
                if deprecation.0 {
                    response.headers_mut().insert(
                        http::HeaderName::from_static("deprecation"),
                        HeaderValue::from_static("true"),
                    );
                }
                if let Some(sunset) = deprecation.1
                    && let Ok(value) = HeaderValue::from_str(sunset)
                {
                    response
                        .headers_mut()
                        .insert(http::HeaderName::from_static("sunset"), value);
                }
                response
            }
            RouteMatch::OptionsAutomatic { allowed } => no_content_with_allow(&allowed),
            RouteMatch::MethodNotAllowed { allowed } => {
                let allow = allow_header_value(&allowed);
                if let Some(handler) = &self.method_not_allowed {
                    let mut extensions = extensions;
                    extensions.insert(AllowedMethods::new(allowed));
                    insert_request_authority(&request, &mut extensions);
                    let raw = RawRequest::snapshot(request, path, raw_query, &PathParams::new());
                    let ctx = RawCtx::new(raw, Arc::clone(&self.state), extensions);
                    let mut response = handler.call(ctx).await;
                    response.headers_mut().insert(header::ALLOW, allow);
                    response
                } else {
                    let mut response = problem_response(&ProblemDetails::new(
                        StatusCode::METHOD_NOT_ALLOWED,
                        "Method Not Allowed",
                    ));
                    response.headers_mut().insert(header::ALLOW, allow);
                    response
                }
            }
            RouteMatch::NotFound => {
                if let Some(handler) = &self.fallback {
                    let mut extensions = extensions;
                    insert_request_authority(&request, &mut extensions);
                    let raw = RawRequest::snapshot(request, path, raw_query, &PathParams::new());
                    let ctx = RawCtx::new(raw, Arc::clone(&self.state), extensions);
                    handler.call(ctx).await
                } else {
                    problem_response(&ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found"))
                }
            }
        }
    }
}

impl<S> Service for App<S>
where
    S: Send + Sync + 'static,
{
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        self.dispatch(request).await
    }
}

impl<S> App<S>
where
    S: Send + Sync + 'static,
{
    /// Bind a listener and prepare a [`Server`](crate::Server).
    pub async fn bind<A: tokio::net::ToSocketAddrs>(
        self,
        addr: A,
        config: ServerConfig,
    ) -> std::io::Result<(crate::Server<S>, crate::ServerHandle)> {
        crate::Server::bind(addr, self, config).await
    }

    /// Bind a listener with an explicit transport and prepare a
    /// [`Server`](crate::Server).
    ///
    /// The default [`TransportConfig`] preserves plain HTTP/1.1. With the
    /// `tls` feature, `TransportConfig::tls` enables HTTP/1.1 over TLS. The
    /// `http2` and `http3` features select HTTP/2 and HTTP/3 on the same
    /// transport; HTTP/3 binds UDP on the listener's port.
    pub async fn bind_transport<A: tokio::net::ToSocketAddrs>(
        self,
        addr: A,
        config: ServerConfig,
        transport: TransportConfig,
    ) -> std::io::Result<(crate::Server<S>, crate::ServerHandle)> {
        crate::Server::bind_transport(addr, self, config, transport).await
    }
}

#[cfg(all(feature = "uds", unix))]
impl<S> App<S>
where
    S: Send + Sync + 'static,
{
    /// Bind a Unix-domain listener and prepare a
    /// [`UnixServer`](crate::UnixServer).
    ///
    /// The default socket mode is `0660`, cleanup is enabled, and the default
    /// transport is plain HTTP/1.1. The path must not already exist.
    pub async fn bind_uds(
        self,
        path: impl AsRef<std::path::Path>,
        config: ServerConfig,
    ) -> std::io::Result<(crate::UnixServer<S>, crate::UnixServerHandle)> {
        crate::UnixServer::bind_uds(path, self, config).await
    }

    /// Bind a Unix-domain listener with explicit permissions, cleanup, and
    /// transport options.
    pub async fn bind_uds_with(
        self,
        path: impl AsRef<std::path::Path>,
        config: ServerConfig,
        options: crate::UnixBindOptions,
    ) -> std::io::Result<(crate::UnixServer<S>, crate::UnixServerHandle)> {
        crate::UnixServer::bind_uds_with(path, self, config, options).await
    }
}

#[cfg(feature = "systemd")]
impl<S> App<S>
where
    S: Send + Sync + 'static,
{
    /// Take the listeners supplied by systemd socket activation and prepare a
    /// [`crate::SystemdServer`].
    ///
    /// Returns `None` when no descriptors are available. The app is consumed in
    /// either case, so check [`crate::systemd::ListenFd::is_empty`] first when
    /// fallback binding is needed.
    pub async fn bind_systemd(
        self,
        inherited: &mut crate::systemd::ListenFd,
        config: ServerConfig,
    ) -> std::io::Result<Option<(crate::SystemdServer<S>, crate::SystemdServerHandle)>> {
        crate::SystemdServer::bind(self, inherited, config).await
    }

    /// Like [`App::bind_systemd`] with an explicit transport.
    pub async fn bind_systemd_transport(
        self,
        inherited: &mut crate::systemd::ListenFd,
        config: ServerConfig,
        transport: TransportConfig,
    ) -> std::io::Result<Option<(crate::SystemdServer<S>, crate::SystemdServerHandle)>> {
        crate::SystemdServer::bind_transport(self, inherited, config, transport).await
    }
}

/// A route being built before its input contract is chosen.
#[must_use = "call .input::<C>() or .handle_raw(...) to complete the route"]
pub struct RouteBuilder<'a, S> {
    app: &'a mut App<S>,
    method: Method,
    path: String,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    middleware: Vec<Arc<dyn Middleware<S>>>,
    middleware_names: Vec<String>,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    source: String,
    deprecated: bool,
    sunset: Option<String>,
    stream_request_body: bool,
    #[cfg(feature = "negotiation")]
    produces: Vec<String>,
    #[cfg(feature = "negotiation")]
    consumes: Vec<String>,
}

impl<'a, S> RouteBuilder<'a, S> {
    /// Add middleware scoped to this route.
    ///
    /// Route middleware runs after app- and group-level middleware and before
    /// typed input extraction, guards, layers, and the handler. This makes it
    /// suitable for short-circuiting middleware such as idempotency and rate
    /// limiting.
    pub fn middleware<M>(mut self, middleware: M) -> Self
    where
        M: Middleware<S>,
    {
        self.middleware.push(Arc::new(middleware));
        self.middleware_names.push(short_type_name::<M>());
        self
    }

    /// Set an optional route name for metadata and future API documentation.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the short OpenAPI operation summary.
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Set the longer OpenAPI operation description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Mark this route deprecated in metadata and add a Deprecation header.
    pub fn deprecated(mut self) -> Self {
        self.deprecated = true;
        self
    }

    /// Set a Sunset value (for example an HTTP-date) for this route.
    pub fn sunset(mut self, value: impl Into<String>) -> Self {
        self.sunset = Some(value.into());
        self
    }

    /// Add one OpenAPI operation tag.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Add OpenAPI operation tags.
    pub fn tags<I, T>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Restrict acceptable response media types for this route.
    ///
    /// The request's `Accept` header is negotiated against the list. Requests
    /// with no acceptable type receive 406 Problem Details, matching responses
    /// receive `Vary: Accept`, and the route-scoped `Accepted` extension is
    /// available to the handler.
    #[cfg(feature = "negotiation")]
    pub fn produces(mut self, media_type: impl Into<String>) -> Self {
        self.produces.push(media_type.into());
        self
    }

    /// Restrict acceptable request body media types for this route.
    ///
    /// When a body is present, its `Content-Type` must match one of the listed
    /// media types (parameters are ignored; wildcard subtypes are supported).
    /// Other requests receive 415 Problem Details.
    #[cfg(feature = "negotiation")]
    pub fn consumes(mut self, media_type: impl Into<String>) -> Self {
        self.consumes.push(media_type.into());
        self
    }

    /// Mark this raw route as accepting a streamed request body.
    ///
    /// The handler reads [`RawRequest::body_stream`](crate::RawRequest). The
    /// server must also be configured with
    /// [`ServerConfig::with_streaming_request_bodies`](keldstone_http::ServerConfig::with_streaming_request_bodies);
    /// otherwise the body is buffered as usual.
    pub fn stream_request_body(mut self) -> Self {
        self.stream_request_body = true;
        self
    }

    /// Attach a typed input contract.
    pub fn input<C: Input + 'static>(self) -> TypedRouteBuilder<'a, S, C> {
        TypedRouteBuilder {
            app: self.app,
            method: self.method,
            path: self.path,
            group_layers: self.group_layers,
            middleware: self.middleware,
            middleware_names: self.middleware_names,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            source: self.source,
            deprecated: self.deprecated,
            sunset: self.sunset,
            guards: Vec::new(),
            layers: Vec::new(),
            guard_names: Vec::new(),
            layer_names: Vec::new(),
            include_raw: false,
            operation_id: None,
            response_kind: ResponseKind::Json,
            response_override: None,
            errors: Vec::new(),
            #[cfg(feature = "openapi")]
            explicit_security: Vec::new(),
            #[cfg(feature = "negotiation")]
            produces: self.produces,
            #[cfg(feature = "negotiation")]
            consumes: self.consumes,
        }
    }

    /// Register a raw handler with full request and response control.
    ///
    /// Raw routes do not participate in typed input decoding or generated
    /// client contracts. Path parameters are still matched and decoded into the
    /// request snapshot.
    pub fn handle_raw<H>(self, handler: H) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
        H: RawHandler<S>,
    {
        let pattern = RoutePattern::parse(&self.path).map_err(RouteError::Pattern)?;
        let path_names = pattern.params().to_vec();
        #[cfg(feature = "negotiation")]
        let produces = parse_route_media_types(&self.produces)?;
        #[cfg(feature = "negotiation")]
        let consumes = parse_route_media_types(&self.consumes)?;
        let endpoint: Arc<dyn Endpoint> = Arc::new(RawEndpoint::<S, H> {
            handler,
            state: Arc::clone(&self.app.state),
            path_names,
            group_layers: combine_route_layers(self.group_layers, self.middleware),
            template: self.path.clone(),
            name: self.name.clone(),
            streams_request_body: self.stream_request_body,
            #[cfg(feature = "negotiation")]
            produces,
            #[cfg(feature = "negotiation")]
            consumes,
        });

        self.app
            .router
            .insert(self.method.clone(), &pattern, endpoint)
            .map_err(RouteError::Conflict)?;
        self.app.record_method(&self.method);
        self.app.route_metadata.push(RouteMetadata {
            method: self.method,
            template: self.path,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            kind: RouteKind::Raw,
            operation_id: None,
            request_streaming: self.stream_request_body,
            errors: Vec::new(),
            guards: Vec::new(),
            layers: Vec::new(),
            middleware: self.middleware_names,
            source: Some(self.source),
            deprecated: self.deprecated,
            sunset: self.sunset,
        });
        Ok(())
    }
}

/// A typed route being built.
#[must_use = "call .handle(...) to complete the route"]
pub struct TypedRouteBuilder<'a, S, C> {
    app: &'a mut App<S>,
    method: Method,
    path: String,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    middleware: Vec<Arc<dyn Middleware<S>>>,
    middleware_names: Vec<String>,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    source: String,
    deprecated: bool,
    sunset: Option<String>,
    guards: Vec<Arc<dyn Guard<C, S>>>,
    layers: Vec<Arc<dyn Layer<C, S>>>,
    guard_names: Vec<String>,
    layer_names: Vec<String>,
    include_raw: bool,
    operation_id: Option<String>,
    #[cfg(feature = "openapi")]
    explicit_security: Vec<OpenApiSecurityRequirement>,
    #[cfg(feature = "negotiation")]
    produces: Vec<String>,
    #[cfg(feature = "negotiation")]
    consumes: Vec<String>,
    response_kind: ResponseKind,
    response_override: Option<keldstone_core::ResponseContract>,
    errors: Vec<ErrorResponse>,
}

impl<'a, S, C> TypedRouteBuilder<'a, S, C>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
{
    /// Add middleware scoped to this route.
    ///
    /// Route middleware runs after app- and group-level middleware and before
    /// input extraction, guards, layers, and the handler.
    pub fn middleware<M>(mut self, middleware: M) -> Self
    where
        M: Middleware<S>,
    {
        self.middleware.push(Arc::new(middleware));
        self.middleware_names.push(short_type_name::<M>());
        self
    }

    /// Set an optional route name for metadata and future API documentation.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the short OpenAPI operation summary.
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Set the longer OpenAPI operation description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Add one OpenAPI operation tag.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Declare an SSE response whose event data matches `T`.
    pub fn response_sse<T: JsonSchema + 'static>(mut self) -> Self {
        self.response_override = Some(keldstone_core::ResponseContract {
            status: 200,
            body: Some(crate::schema::document_for::<T>()),
            media_type: "text/event-stream",
        });
        self.response_kind = ResponseKind::Sse;
        self
    }

    /// Declare a newline-delimited JSON stream whose items match `T`.
    pub fn response_ndjson<T: JsonSchema + 'static>(mut self) -> Self {
        self.response_override = Some(keldstone_core::ResponseContract {
            status: 200,
            body: Some(crate::schema::document_for::<T>()),
            media_type: "application/x-ndjson",
        });
        self.response_kind = ResponseKind::Ndjson;
        self
    }

    /// Declare an opaque byte-stream response.
    pub fn response_bytes(mut self) -> Self {
        self.response_override = Some(keldstone_core::ResponseContract {
            status: 200,
            body: None,
            media_type: "application/octet-stream",
        });
        self.response_kind = ResponseKind::Bytes;
        self
    }

    /// Declare a typed NDJSON streaming request body.
    ///
    /// The route still uses the buffered input contract for path/query/header/
    /// cookie fields, and the handler receives an [`NdjsonStream`](crate::streaming::NdjsonStream)
    /// instead of a buffered body.
    #[cfg(feature = "streaming-input")]
    pub fn ndjson_body<T>(self) -> StreamingRouteBuilder<'a, S, C, T>
    where
        T: serde::de::DeserializeOwned + JsonSchema + Send + 'static,
    {
        StreamingRouteBuilder {
            app: self.app,
            method: self.method,
            path: self.path,
            group_layers: self.group_layers,
            middleware: self.middleware,
            middleware_names: self.middleware_names,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            guards: self.guards,
            layers: self.layers,
            include_raw: self.include_raw,
            operation_id: self.operation_id,
            response_kind: self.response_kind,
            response_override: self.response_override,
            #[cfg(feature = "openapi")]
            explicit_security: self.explicit_security,
            #[cfg(feature = "negotiation")]
            produces: self.produces,
            #[cfg(feature = "negotiation")]
            consumes: self.consumes,
            max_line_bytes: 1024 * 1024,
            _marker: std::marker::PhantomData,
        }
    }

    /// Mark this route deprecated in metadata and add a Deprecation header.
    pub fn deprecated(mut self) -> Self {
        self.deprecated = true;
        self
    }

    /// Set a Sunset value (for example an HTTP-date) for this route.
    pub fn sunset(mut self, value: impl Into<String>) -> Self {
        self.sunset = Some(value.into());
        self
    }

    /// Add OpenAPI operation tags.
    pub fn tags<I, T>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Add a guard after input extraction.
    ///
    /// Guards run in registration order. A guard that returns a
    /// [`ProblemDetails`] short-circuits the remaining guards and handler.
    pub fn guard<G>(mut self, guard: G) -> Self
    where
        G: Guard<C, S>,
    {
        let guard: Arc<dyn Guard<C, S>> = Arc::new(guard);
        self.guards.push(guard);
        self.guard_names.push(short_type_name::<G>());
        self
    }

    /// Add a guard with a stable diagnostic label.
    pub fn guard_named<G>(mut self, name: impl Into<String>, guard: G) -> Self
    where
        G: Guard<C, S>,
    {
        self.guards.push(Arc::new(guard));
        self.guard_names.push(name.into());
        self
    }

    /// Add a layer around the guard-and-handler pipeline.
    ///
    /// The first registered layer is outermost. Layers run after input
    /// extraction and in registration order.
    pub fn layer<L>(mut self, layer: L) -> Self
    where
        L: Layer<C, S>,
    {
        let layer: Arc<dyn Layer<C, S>> = Arc::new(layer);
        self.layers.push(layer);
        self.layer_names.push(short_type_name::<L>());
        self
    }

    /// Add a layer with a stable diagnostic label.
    pub fn layer_named<L>(mut self, name: impl Into<String>, layer: L) -> Self
    where
        L: Layer<C, S>,
    {
        self.layers.push(Arc::new(layer));
        self.layer_names.push(name.into());
        self
    }

    /// Capture an owned raw request snapshot in the typed context.
    ///
    /// This opts into copying headers, body, and path parameters per request;
    /// the default typed pipeline stays copy-free.
    pub fn with_raw_request(mut self) -> Self {
        self.include_raw = true;
        self
    }

    /// Restrict acceptable response media types for this route.
    ///
    /// The request's `Accept` header is negotiated against the list. Requests
    /// with no acceptable type receive 406 Problem Details, matching responses
    /// receive `Vary: Accept`, and the route-scoped `Accepted` extension is
    /// available to the handler.
    #[cfg(feature = "negotiation")]
    pub fn produces(mut self, media_type: impl Into<String>) -> Self {
        self.produces.push(media_type.into());
        self
    }

    /// Restrict acceptable request body media types for this route.
    ///
    /// When a body is present, its `Content-Type` must match one of the listed
    /// media types (parameters are ignored; wildcard subtypes are supported).
    /// Other requests receive 415 Problem Details.
    #[cfg(feature = "negotiation")]
    pub fn consumes(mut self, media_type: impl Into<String>) -> Self {
        self.consumes.push(media_type.into());
        self
    }

    /// Set the generated client's operation id for this route.
    ///
    /// A deterministic id is derived from the method and path when this is not
    /// called. Operation ids must be unique among schema-bearing routes and
    /// use ASCII letters, digits, and underscores, starting with a letter or
    /// underscore.
    pub fn operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.operation_id = Some(operation_id.into());
        self
    }

    /// Declare the error responses emitted by this route.
    ///
    /// The error type must implement [`crate::ApiError`], usually through
    /// `#[derive(keldstone::ApiError)]`. Declared errors are added to the route
    /// catalog, OpenAPI, and manifest v6. They do not change runtime handling.
    pub fn errors<E: crate::ApiError>(mut self) -> Self {
        self.errors = E::RESPONSES.to_vec();
        self
    }

    /// Add an explicit OpenAPI security requirement alternative.
    ///
    /// When any explicit requirement is present it replaces security inferred
    /// from canonical auth input extractors for this route. Multiple calls add
    /// OR alternatives; multiple schemes in one requirement are ANDed.
    #[cfg(feature = "openapi")]
    pub fn security(mut self, requirement: OpenApiSecurityRequirement) -> Self {
        self.explicit_security.push(requirement);
        self
    }

    /// Validate and register the handler.
    ///
    /// Returns an error if the pattern is invalid, the contract's path fields
    /// do not match the path parameters, or the method is already registered
    /// at the same structural path.
    pub fn handle<H>(self, handler: H) -> Result<(), RouteError>
    where
        H: Handler<C, S>,
    {
        let TypedRouteBuilder {
            app,
            method,
            path,
            group_layers,
            middleware,
            middleware_names,
            name,
            summary,
            description,
            tags,
            source,
            deprecated,
            sunset,
            guards,
            layers,
            guard_names,
            layer_names,
            include_raw,
            operation_id,
            #[cfg(feature = "openapi")]
            explicit_security,
            #[cfg(feature = "negotiation")]
            produces,
            #[cfg(feature = "negotiation")]
            consumes,
            response_kind,
            response_override,
            errors,
        } = self;

        let pattern = RoutePattern::parse(&path).map_err(RouteError::Pattern)?;
        validate_path_contract::<C>(&pattern)?;
        let path_names = pattern.params().to_vec();

        let operation_id = operation_id.unwrap_or_else(|| auto_operation_id(&method, &path));
        validate_operation_id(&operation_id).map_err(RouteError::InvalidOperationId)?;

        let contract = if method == Method::HEAD || method == Method::OPTIONS {
            None
        } else {
            match response_override.or_else(<H::Response as IntoResponse>::contract) {
                Some(response) => {
                    match (C::contract(), crate::contract::input_contract_v2::<C>()) {
                        (Some(input), Some(input_v2)) => Some(RouteContract {
                            method: method.clone(),
                            path: path.clone(),
                            operation_id: operation_id.clone(),
                            input,
                            input_v2,
                            body_format: C::body_format(),
                            response,
                            response_kind,
                            request_stream: None,
                            summary: summary.clone(),
                            description: description.clone(),
                            tags: tags.clone(),
                            #[cfg(feature = "openapi")]
                            security: C::security_metadata(),
                            #[cfg(feature = "openapi")]
                            explicit_security,
                            errors: errors.clone(),
                            deprecated,
                            sunset: sunset.clone(),
                        }),
                        _ => None,
                    }
                }
                None => None,
            }
        };
        #[cfg(feature = "negotiation")]
        let produces = parse_route_media_types(&produces)?;
        #[cfg(feature = "negotiation")]
        let consumes = parse_route_media_types(&consumes)?;
        let endpoint: Arc<dyn Endpoint> = Arc::new(TypedEndpoint::<C, S, H> {
            handler,
            state: Arc::clone(&app.state),
            path_names,
            guards,
            layers,
            group_layers: combine_route_layers(group_layers, middleware),
            template: path.clone(),
            name: name.clone(),
            include_raw,
            #[cfg(feature = "form")]
            typed_multipart_limits: app.typed_multipart_limits.clone(),
            #[cfg(feature = "negotiation")]
            produces,
            #[cfg(feature = "negotiation")]
            consumes,
        });

        app.router
            .insert(method.clone(), &pattern, endpoint)
            .map_err(RouteError::Conflict)?;
        if let Some(contract) = contract {
            app.contracts.push(contract);
        }
        app.record_method(&method);
        app.route_metadata.push(RouteMetadata {
            method,
            template: path,
            name,
            summary,
            description,
            tags,
            kind: RouteKind::Typed,
            operation_id: Some(operation_id),
            request_streaming: false,
            errors,
            guards: guard_names,
            layers: layer_names,
            middleware: middleware_names,
            source: Some(source),
            deprecated,
            sunset,
        });
        Ok(())
    }
}

/// A WebSocket route being configured before its input/message types are chosen.
#[cfg(feature = "websocket")]
#[must_use = "call .messages::<In, Out>() and .handle(...) to complete the route"]
pub struct WebSocketRouteBuilder<'a, S> {
    app: &'a mut App<S>,
    path: String,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    operation_id: Option<String>,
    options: crate::websocket::WebSocketOptions,
    #[cfg(feature = "openapi")]
    explicit_security: Vec<OpenApiSecurityRequirement>,
}

#[cfg(feature = "websocket")]
impl<'a, S> WebSocketRouteBuilder<'a, S> {
    /// Set the route name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the short OpenAPI summary.
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Set the longer OpenAPI description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Add one OpenAPI tag.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Add OpenAPI tags.
    pub fn tags<I, T>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Set the generated client operation id.
    pub fn operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.operation_id = Some(operation_id.into());
        self
    }

    /// Configure the managed WebSocket session.
    pub fn options(mut self, options: crate::websocket::WebSocketOptions) -> Self {
        self.options = options;
        self
    }

    /// Enable or disable RFC 7692 `permessage-deflate` negotiation.
    ///
    /// Compression is off by default. When enabled, clients that offer a
    /// supported `permessage-deflate` alternative get compressed messages and
    /// clients that do not get the ordinary uncompressed session.
    #[cfg(feature = "websocket-deflate")]
    pub fn permessage_deflate(mut self, enabled: bool) -> Self {
        self.options = self.options.permessage_deflate(enabled);
        self
    }

    /// Set the maximum decompressed message size for this route.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_message_size(bytes);
        self
    }

    /// Set the maximum incoming wire frame payload size for this route.
    pub fn max_frame_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_frame_size(bytes);
        self
    }

    /// Add an explicit OpenAPI security requirement.
    #[cfg(feature = "openapi")]
    pub fn security(mut self, requirement: OpenApiSecurityRequirement) -> Self {
        self.explicit_security.push(requirement);
        self
    }

    /// Select typed handshake input.
    pub fn input<C: Input + 'static>(self) -> InputWebSocketRouteBuilder<'a, S, C> {
        InputWebSocketRouteBuilder {
            app: self.app,
            path: self.path,
            group_layers: self.group_layers,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            operation_id: self.operation_id,
            options: self.options,
            #[cfg(feature = "openapi")]
            explicit_security: self.explicit_security,
            _marker: std::marker::PhantomData,
        }
    }

    /// Select JSON message types with the default empty handshake input.
    pub fn messages<In, Out>(self) -> TypedWebSocketRouteBuilder<'a, S, (), In, Out> {
        let builder = InputWebSocketRouteBuilder::<S, ()> {
            app: self.app,
            path: self.path,
            group_layers: self.group_layers,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            operation_id: self.operation_id,
            options: self.options,
            #[cfg(feature = "openapi")]
            explicit_security: self.explicit_security,
            _marker: std::marker::PhantomData,
        };
        builder.messages::<In, Out>()
    }

    /// Select a message codec with the default empty handshake input.
    #[cfg(feature = "websocket-binary")]
    pub fn codec<K>(self, codec: K) -> CodecWebSocketRouteBuilder<'a, S, (), K>
    where
        K: WebSocketCodec,
    {
        CodecWebSocketRouteBuilder {
            app: self.app,
            path: self.path,
            group_layers: self.group_layers,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            operation_id: self.operation_id,
            options: self.options,
            #[cfg(feature = "openapi")]
            explicit_security: self.explicit_security,
            codec,
            _marker: std::marker::PhantomData,
        }
    }
}

/// A WebSocket route with typed handshake input.
#[cfg(feature = "websocket")]
#[must_use = "call .messages::<In, Out>() and .handle(...) to complete the route"]
pub struct InputWebSocketRouteBuilder<'a, S, C> {
    app: &'a mut App<S>,
    path: String,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    operation_id: Option<String>,
    options: crate::websocket::WebSocketOptions,
    #[cfg(feature = "openapi")]
    explicit_security: Vec<OpenApiSecurityRequirement>,
    _marker: std::marker::PhantomData<fn() -> C>,
}

#[cfg(feature = "websocket")]
impl<'a, S, C> InputWebSocketRouteBuilder<'a, S, C> {
    /// Enable or disable RFC 7692 `permessage-deflate` negotiation.
    ///
    /// Compression is off by default. When enabled, clients that offer a
    /// supported `permessage-deflate` alternative get compressed messages and
    /// clients that do not get the ordinary uncompressed session.
    #[cfg(feature = "websocket-deflate")]
    pub fn permessage_deflate(mut self, enabled: bool) -> Self {
        self.options = self.options.permessage_deflate(enabled);
        self
    }

    /// Set the maximum decompressed message size for this route.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_message_size(bytes);
        self
    }

    /// Set the maximum incoming wire frame payload size for this route.
    pub fn max_frame_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_frame_size(bytes);
        self
    }

    /// Select JSON message types.
    pub fn messages<In, Out>(self) -> TypedWebSocketRouteBuilder<'a, S, C, In, Out> {
        TypedWebSocketRouteBuilder {
            app: self.app,
            path: self.path,
            group_layers: self.group_layers,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            operation_id: self.operation_id,
            options: self.options,
            guards: Vec::new(),
            include_raw: false,
            #[cfg(feature = "openapi")]
            explicit_security: self.explicit_security,
            _marker: std::marker::PhantomData,
        }
    }

    /// Select a message codec for the typed WebSocket route.
    #[cfg(feature = "websocket-binary")]
    pub fn codec<K>(self, codec: K) -> CodecWebSocketRouteBuilder<'a, S, C, K>
    where
        K: WebSocketCodec,
    {
        CodecWebSocketRouteBuilder {
            app: self.app,
            path: self.path,
            group_layers: self.group_layers,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            operation_id: self.operation_id,
            options: self.options,
            #[cfg(feature = "openapi")]
            explicit_security: self.explicit_security,
            codec,
            _marker: std::marker::PhantomData,
        }
    }
}

/// A WebSocket route with a message codec selected before choosing message
/// types.
#[cfg(feature = "websocket-binary")]
#[must_use = "call .messages::<In, Out>() and .handle(...) to complete the route"]
pub struct CodecWebSocketRouteBuilder<'a, S, C, K> {
    app: &'a mut App<S>,
    path: String,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    operation_id: Option<String>,
    options: crate::websocket::WebSocketOptions,
    #[cfg(feature = "openapi")]
    explicit_security: Vec<OpenApiSecurityRequirement>,
    codec: K,
    _marker: std::marker::PhantomData<fn() -> C>,
}

#[cfg(feature = "websocket-binary")]
impl<'a, S, C, K> CodecWebSocketRouteBuilder<'a, S, C, K>
where
    K: WebSocketCodec,
{
    /// Enable or disable RFC 7692 `permessage-deflate` negotiation.
    ///
    /// Compression is off by default. When enabled, clients that offer a
    /// supported `permessage-deflate` alternative get compressed messages and
    /// clients that do not get the ordinary uncompressed session.
    #[cfg(feature = "websocket-deflate")]
    pub fn permessage_deflate(mut self, enabled: bool) -> Self {
        self.options = self.options.permessage_deflate(enabled);
        self
    }

    /// Set the maximum decompressed message size for this route.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_message_size(bytes);
        self
    }

    /// Set the maximum incoming wire frame payload size for this route.
    pub fn max_frame_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_frame_size(bytes);
        self
    }

    /// Select the typed client and server message types.
    pub fn messages<In, Out>(self) -> TypedCodecWebSocketRouteBuilder<'a, S, C, In, Out, K> {
        TypedCodecWebSocketRouteBuilder {
            app: self.app,
            path: self.path,
            group_layers: self.group_layers,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            operation_id: self.operation_id,
            options: self.options,
            guards: Vec::new(),
            include_raw: false,
            codec: self.codec,
            #[cfg(feature = "openapi")]
            explicit_security: self.explicit_security,
            _marker: std::marker::PhantomData,
        }
    }
}

/// A fully typed WebSocket route ready for a handler.
#[cfg(feature = "websocket")]
#[must_use = "call .handle(...) to complete the route"]
pub struct TypedWebSocketRouteBuilder<'a, S, C, In, Out> {
    app: &'a mut App<S>,
    path: String,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    operation_id: Option<String>,
    options: crate::websocket::WebSocketOptions,
    guards: Vec<Arc<dyn Guard<C, S>>>,
    include_raw: bool,
    #[cfg(feature = "openapi")]
    explicit_security: Vec<OpenApiSecurityRequirement>,
    _marker: std::marker::PhantomData<fn() -> (In, Out)>,
}

#[cfg(feature = "websocket")]
impl<'a, S, C, In, Out> TypedWebSocketRouteBuilder<'a, S, C, In, Out>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    In: serde::de::DeserializeOwned + JsonSchema + Send + 'static,
    Out: serde::Serialize + JsonSchema + Send + 'static,
{
    /// Set the route name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the short OpenAPI summary.
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Set the longer OpenAPI description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Add one OpenAPI tag.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Add OpenAPI tags.
    pub fn tags<I, T>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Set the generated client operation id.
    pub fn operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.operation_id = Some(operation_id.into());
        self
    }

    /// Configure the managed WebSocket session.
    pub fn options(mut self, options: crate::websocket::WebSocketOptions) -> Self {
        self.options = options;
        self
    }

    /// Enable or disable RFC 7692 `permessage-deflate` negotiation.
    ///
    /// Compression is off by default. When enabled, clients that offer a
    /// supported `permessage-deflate` alternative get compressed messages and
    /// clients that do not get the ordinary uncompressed session.
    #[cfg(feature = "websocket-deflate")]
    pub fn permessage_deflate(mut self, enabled: bool) -> Self {
        self.options = self.options.permessage_deflate(enabled);
        self
    }

    /// Set the maximum decompressed message size for this route.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_message_size(bytes);
        self
    }

    /// Set the maximum incoming wire frame payload size for this route.
    pub fn max_frame_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_frame_size(bytes);
        self
    }

    /// Add an explicit OpenAPI security requirement.
    #[cfg(feature = "openapi")]
    pub fn security(mut self, requirement: OpenApiSecurityRequirement) -> Self {
        self.explicit_security.push(requirement);
        self
    }

    /// Capture an owned raw request snapshot in the handshake context.
    pub fn with_raw_request(mut self) -> Self {
        self.include_raw = true;
        self
    }

    /// Add a guard checked before the WebSocket upgrade.
    pub fn guard<G>(mut self, guard: G) -> Self
    where
        G: Guard<C, S>,
    {
        self.guards.push(Arc::new(guard));
        self
    }

    /// Register the WebSocket route.
    pub fn handle<H>(self, handler: H) -> Result<(), RouteError>
    where
        H: crate::websocket_route::WebSocketHandler<C, S, In, Out>,
    {
        if C::HAS_BODY || !C::FILE_FIELDS.is_empty() {
            return Err(RouteError::InvalidWebSocketInput(
                "WebSocket handshake input cannot contain a body or file fields".to_owned(),
            ));
        }
        let pattern = RoutePattern::parse(&self.path).map_err(RouteError::Pattern)?;
        validate_path_contract::<C>(&pattern)?;
        let path_names = pattern.params().to_vec();
        let operation_id = self
            .operation_id
            .unwrap_or_else(|| auto_operation_id(&http::Method::GET, &self.path));
        validate_operation_id(&operation_id).map_err(RouteError::InvalidOperationId)?;

        let contract = match (C::contract(), crate::contract::input_contract_v2::<C>()) {
            (Some(input), Some(input_v2)) => Some(WebSocketContract {
                path: self.path.clone(),
                operation_id: operation_id.clone(),
                input,
                input_v2,
                client_message: crate::schema::document_for::<In>(),
                server_message: crate::schema::document_for::<Out>(),
                subprotocols: self.options.subprotocols().to_vec(),
                codec: None,
                summary: self.summary.clone(),
                description: self.description.clone(),
                tags: self.tags.clone(),
                #[cfg(feature = "openapi")]
                security: C::security_metadata(),
                #[cfg(feature = "openapi")]
                explicit_security: self.explicit_security,
            }),
            _ => None,
        };
        let endpoint: Arc<dyn Endpoint> = Arc::new(WebSocketEndpoint::<C, S, In, Out, H> {
            handler: Arc::new(handler),
            state: Arc::clone(&self.app.state),
            path_names,
            guards: self.guards,
            group_layers: self.group_layers,
            template: self.path.clone(),
            name: self.name.clone(),
            include_raw: self.include_raw,
            options: self.options,
            _marker: std::marker::PhantomData,
        });
        self.app
            .router
            .insert(http::Method::GET, &pattern, Arc::clone(&endpoint))
            .map_err(RouteError::Conflict)?;
        #[cfg(feature = "websocket-http2")]
        self.app
            .router
            .insert(http::Method::CONNECT, &pattern, endpoint)
            .map_err(RouteError::Conflict)?;
        if let Some(contract) = contract {
            self.app.websocket_contracts.push(contract);
        }
        self.app.record_method(&http::Method::GET);
        #[cfg(feature = "websocket-http2")]
        self.app.record_method(&http::Method::CONNECT);
        self.app.route_metadata.push(RouteMetadata {
            method: http::Method::GET,
            template: self.path,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            kind: RouteKind::WebSocket,
            operation_id: Some(operation_id),
            request_streaming: false,
            errors: Vec::new(),
            guards: Vec::new(),
            layers: Vec::new(),
            middleware: Vec::new(),
            source: None,
            deprecated: false,
            sunset: None,
        });
        Ok(())
    }
}

/// A fully typed WebSocket route backed by a message codec ready for a handler.
#[cfg(feature = "websocket-binary")]
#[must_use = "call .handle(...) to complete the route"]
pub struct TypedCodecWebSocketRouteBuilder<'a, S, C, In, Out, K> {
    app: &'a mut App<S>,
    path: String,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    operation_id: Option<String>,
    options: crate::websocket::WebSocketOptions,
    guards: Vec<Arc<dyn Guard<C, S>>>,
    include_raw: bool,
    codec: K,
    #[cfg(feature = "openapi")]
    explicit_security: Vec<OpenApiSecurityRequirement>,
    _marker: std::marker::PhantomData<fn() -> (In, Out)>,
}

#[cfg(feature = "websocket-binary")]
impl<'a, S, C, In, Out, K> TypedCodecWebSocketRouteBuilder<'a, S, C, In, Out, K>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    In: serde::de::DeserializeOwned + JsonSchema + Send + 'static,
    Out: serde::Serialize + JsonSchema + Send + 'static,
    K: WebSocketCodec,
{
    /// Set the route name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the short OpenAPI summary.
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Set the longer OpenAPI description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Add one OpenAPI tag.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Add OpenAPI tags.
    pub fn tags<I, T>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Set the generated client operation id.
    pub fn operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.operation_id = Some(operation_id.into());
        self
    }

    /// Configure the managed WebSocket session.
    pub fn options(mut self, options: crate::websocket::WebSocketOptions) -> Self {
        self.options = options;
        self
    }

    /// Enable or disable RFC 7692 `permessage-deflate` negotiation.
    ///
    /// Compression is off by default. When enabled, clients that offer a
    /// supported `permessage-deflate` alternative get compressed messages and
    /// clients that do not get the ordinary uncompressed session.
    #[cfg(feature = "websocket-deflate")]
    pub fn permessage_deflate(mut self, enabled: bool) -> Self {
        self.options = self.options.permessage_deflate(enabled);
        self
    }

    /// Set the maximum decompressed message size for this route.
    pub fn max_message_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_message_size(bytes);
        self
    }

    /// Set the maximum incoming wire frame payload size for this route.
    pub fn max_frame_size(mut self, bytes: usize) -> Self {
        self.options = self.options.max_frame_size(bytes);
        self
    }

    /// Add an explicit OpenAPI security requirement.
    #[cfg(feature = "openapi")]
    pub fn security(mut self, requirement: OpenApiSecurityRequirement) -> Self {
        self.explicit_security.push(requirement);
        self
    }

    /// Capture an owned raw request snapshot in the handshake context.
    pub fn with_raw_request(mut self) -> Self {
        self.include_raw = true;
        self
    }

    /// Add a guard checked before the WebSocket upgrade.
    pub fn guard<G>(mut self, guard: G) -> Self
    where
        G: Guard<C, S>,
    {
        self.guards.push(Arc::new(guard));
        self
    }

    /// Register the codec-backed typed WebSocket route.
    pub fn handle<H>(self, handler: H) -> Result<(), RouteError>
    where
        H: crate::websocket_route::WebSocketCodecHandler<C, S, In, Out, K>,
    {
        if C::HAS_BODY || !C::FILE_FIELDS.is_empty() {
            return Err(RouteError::InvalidWebSocketInput(
                "WebSocket handshake input cannot contain a body or file fields".to_owned(),
            ));
        }
        let pattern = RoutePattern::parse(&self.path).map_err(RouteError::Pattern)?;
        validate_path_contract::<C>(&pattern)?;
        let path_names = pattern.params().to_vec();
        let operation_id = self
            .operation_id
            .unwrap_or_else(|| auto_operation_id(&http::Method::GET, &self.path));
        validate_operation_id(&operation_id).map_err(RouteError::InvalidOperationId)?;
        let codec_info = self.codec.metadata();

        let contract = match (C::contract(), crate::contract::input_contract_v2::<C>()) {
            (Some(input), Some(input_v2)) => Some(WebSocketContract {
                path: self.path.clone(),
                operation_id: operation_id.clone(),
                input,
                input_v2,
                client_message: crate::schema::document_for::<In>(),
                server_message: crate::schema::document_for::<Out>(),
                subprotocols: self.options.subprotocols().to_vec(),
                codec: Some(codec_info),
                summary: self.summary.clone(),
                description: self.description.clone(),
                tags: self.tags.clone(),
                #[cfg(feature = "openapi")]
                security: C::security_metadata(),
                #[cfg(feature = "openapi")]
                explicit_security: self.explicit_security,
            }),
            _ => None,
        };
        let codec = Arc::new(self.codec);
        let endpoint: Arc<dyn Endpoint> = Arc::new(CodecWebSocketEndpoint::<C, S, In, Out, K, H> {
            handler: Arc::new(handler),
            state: Arc::clone(&self.app.state),
            path_names,
            guards: self.guards,
            group_layers: self.group_layers,
            template: self.path.clone(),
            name: self.name.clone(),
            include_raw: self.include_raw,
            options: self.options,
            codec,
            _marker: std::marker::PhantomData,
        });
        self.app
            .router
            .insert(http::Method::GET, &pattern, Arc::clone(&endpoint))
            .map_err(RouteError::Conflict)?;
        #[cfg(feature = "websocket-http2")]
        self.app
            .router
            .insert(http::Method::CONNECT, &pattern, endpoint)
            .map_err(RouteError::Conflict)?;
        if let Some(contract) = contract {
            self.app.websocket_contracts.push(contract);
        }
        self.app.record_method(&http::Method::GET);
        #[cfg(feature = "websocket-http2")]
        self.app.record_method(&http::Method::CONNECT);
        self.app.route_metadata.push(RouteMetadata {
            method: http::Method::GET,
            template: self.path,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            kind: RouteKind::WebSocket,
            operation_id: Some(operation_id),
            request_streaming: false,
            errors: Vec::new(),
            guards: Vec::new(),
            layers: Vec::new(),
            middleware: Vec::new(),
            source: None,
            deprecated: false,
            sunset: None,
        });
        Ok(())
    }
}

#[cfg(feature = "websocket")]
type WebSocketMarker<C, In, Out> = fn() -> (C, In, Out);

#[cfg(feature = "websocket")]
struct WebSocketEndpoint<C, S, In, Out, H> {
    handler: Arc<H>,
    state: Arc<S>,
    path_names: Vec<String>,
    guards: Vec<Arc<dyn Guard<C, S>>>,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    template: String,
    name: Option<String>,
    include_raw: bool,
    options: crate::websocket::WebSocketOptions,
    _marker: std::marker::PhantomData<WebSocketMarker<C, In, Out>>,
}

#[cfg(feature = "websocket")]
impl<C, S, In, Out, H> Endpoint for WebSocketEndpoint<C, S, In, Out, H>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    In: serde::de::DeserializeOwned + JsonSchema + Send + 'static,
    Out: serde::Serialize + JsonSchema + Send + 'static,
    H: crate::websocket_route::WebSocketHandler<C, S, In, Out>,
{
    fn template(&self) -> &str {
        &self.template
    }

    fn call<'a>(
        &'a self,
        call: EndpointCall<'a>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        if self.group_layers.is_none() {
            return Box::pin(self.call_inner(call));
        }
        let EndpointCall {
            request,
            path,
            query,
            path_values,
            extensions,
        } = call;
        let route = RouteInfo::new(&self.template, self.name.as_deref());
        let ctx = RequestContext::new(request, self.state.as_ref(), extensions, Some(route));
        let mut next = NextHttp::new(move |ctx| {
            let (request, extensions) = ctx.into_parts();
            Box::pin(self.call_inner(EndpointCall {
                request,
                path,
                query,
                path_values,
                extensions,
            }))
        });
        for layer in self
            .group_layers
            .as_ref()
            .expect("group layers are present")
            .iter()
            .rev()
        {
            let layer = layer.as_ref();
            let inner = next;
            next = NextHttp::new(move |ctx| layer.call(ctx, inner));
        }
        next.run(ctx)
    }
}

#[cfg(feature = "websocket")]
impl<C, S, In, Out, H> WebSocketEndpoint<C, S, In, Out, H>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    In: serde::de::DeserializeOwned + JsonSchema + Send + 'static,
    Out: serde::Serialize + JsonSchema + Send + 'static,
    H: crate::websocket_route::WebSocketHandler<C, S, In, Out>,
{
    async fn call_inner<'a>(&'a self, call: EndpointCall<'a>) -> Response {
        let request = call.request;
        let path_params = if self.path_names.is_empty() {
            PathParams::new()
        } else {
            match decode_path_params(&self.path_names, call.path_values) {
                Ok(params) => params,
                Err(issue) => return validation_response(ValidationErrors::from(issue)),
            }
        };
        let query = if C::QUERY_FIELDS.is_empty() {
            QueryParams::new()
        } else {
            match parse_query(call.query) {
                Ok(query) => query,
                Err(issue) => return validation_response(ValidationErrors::from(issue)),
            }
        };
        let raw = RawInput::new(&path_params, &query, &[]);
        let input = match if C::HEADER_FIELDS.is_empty() && C::COOKIE_FIELDS.is_empty() {
            C::decode(raw)
        } else {
            let fields = RequestFieldSource::new(request.headers());
            C::decode(raw.with_fields(&fields))
        } {
            Ok(input) => input,
            Err(errors) => return validation_response(errors),
        };
        let raw_for_ctx = self
            .include_raw
            .then(|| RawRequest::snapshot(request, call.path, call.query, &path_params));
        let ctx = Ctx::new(
            input,
            Arc::clone(&self.state),
            request.method().clone(),
            request.version(),
            request.peer_addr(),
            call.extensions,
            raw_for_ctx,
        );
        let ctx = match run_guards(&self.guards, ctx).await {
            Ok(ctx) => ctx,
            Err(problem) => return problem_response(&problem),
        };
        let raw_request = RawRequest::snapshot(request, call.path, call.query, &path_params);
        let handler = Arc::clone(&self.handler);
        let options = self.options.clone();
        match crate::websocket::accept_with_options(&raw_request, options, move |socket| {
            let session = crate::websocket_route::WebSocketSession::new(ctx, socket);
            async move {
                handler.call(session).await;
            }
        }) {
            Ok(response) => response,
            Err(error) => error.into_response(),
        }
    }
}

#[cfg(feature = "websocket-binary")]
type CodecWebSocketMarker<C, In, Out, K> = fn() -> (C, In, Out, K);

#[cfg(feature = "websocket-binary")]
struct CodecWebSocketEndpoint<C, S, In, Out, K, H> {
    handler: Arc<H>,
    state: Arc<S>,
    path_names: Vec<String>,
    guards: Vec<Arc<dyn Guard<C, S>>>,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    template: String,
    name: Option<String>,
    include_raw: bool,
    options: crate::websocket::WebSocketOptions,
    codec: Arc<K>,
    _marker: std::marker::PhantomData<CodecWebSocketMarker<C, In, Out, K>>,
}

#[cfg(feature = "websocket-binary")]
impl<C, S, In, Out, K, H> Endpoint for CodecWebSocketEndpoint<C, S, In, Out, K, H>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    In: serde::de::DeserializeOwned + JsonSchema + Send + 'static,
    Out: serde::Serialize + JsonSchema + Send + 'static,
    K: WebSocketCodec,
    H: crate::websocket_route::WebSocketCodecHandler<C, S, In, Out, K>,
{
    fn template(&self) -> &str {
        &self.template
    }

    fn call<'a>(
        &'a self,
        call: EndpointCall<'a>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        if self.group_layers.is_none() {
            return Box::pin(self.call_inner(call));
        }
        let EndpointCall {
            request,
            path,
            query,
            path_values,
            extensions,
        } = call;
        let route = RouteInfo::new(&self.template, self.name.as_deref());
        let ctx = RequestContext::new(request, self.state.as_ref(), extensions, Some(route));
        let mut next = NextHttp::new(move |ctx| {
            let (request, extensions) = ctx.into_parts();
            Box::pin(self.call_inner(EndpointCall {
                request,
                path,
                query,
                path_values,
                extensions,
            }))
        });
        for layer in self
            .group_layers
            .as_ref()
            .expect("group layers are present")
            .iter()
            .rev()
        {
            let layer = layer.as_ref();
            let inner = next;
            next = NextHttp::new(move |ctx| layer.call(ctx, inner));
        }
        next.run(ctx)
    }
}

#[cfg(feature = "websocket-binary")]
impl<C, S, In, Out, K, H> CodecWebSocketEndpoint<C, S, In, Out, K, H>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    In: serde::de::DeserializeOwned + JsonSchema + Send + 'static,
    Out: serde::Serialize + JsonSchema + Send + 'static,
    K: WebSocketCodec,
    H: crate::websocket_route::WebSocketCodecHandler<C, S, In, Out, K>,
{
    async fn call_inner<'a>(&'a self, call: EndpointCall<'a>) -> Response {
        let request = call.request;
        let path_params = if self.path_names.is_empty() {
            PathParams::new()
        } else {
            match decode_path_params(&self.path_names, call.path_values) {
                Ok(params) => params,
                Err(issue) => return validation_response(ValidationErrors::from(issue)),
            }
        };
        let query = if C::QUERY_FIELDS.is_empty() {
            QueryParams::new()
        } else {
            match parse_query(call.query) {
                Ok(query) => query,
                Err(issue) => return validation_response(ValidationErrors::from(issue)),
            }
        };
        let raw = RawInput::new(&path_params, &query, &[]);
        let input = match if C::HEADER_FIELDS.is_empty() && C::COOKIE_FIELDS.is_empty() {
            C::decode(raw)
        } else {
            let fields = RequestFieldSource::new(request.headers());
            C::decode(raw.with_fields(&fields))
        } {
            Ok(input) => input,
            Err(errors) => return validation_response(errors),
        };
        let raw_for_ctx = self
            .include_raw
            .then(|| RawRequest::snapshot(request, call.path, call.query, &path_params));
        let ctx = Ctx::new(
            input,
            Arc::clone(&self.state),
            request.method().clone(),
            request.version(),
            request.peer_addr(),
            call.extensions,
            raw_for_ctx,
        );
        let ctx = match run_guards(&self.guards, ctx).await {
            Ok(ctx) => ctx,
            Err(problem) => return problem_response(&problem),
        };
        let raw_request = RawRequest::snapshot(request, call.path, call.query, &path_params);
        let handler = Arc::clone(&self.handler);
        let options = self.options.clone();
        let codec = Arc::clone(&self.codec);
        match crate::websocket::accept_with_options(&raw_request, options, move |socket| {
            let session = crate::websocket_route::WebSocketCodecSession::new(ctx, socket, codec);
            async move {
                handler.call(session).await;
            }
        }) {
            Ok(response) => response,
            Err(error) => error.into_response(),
        }
    }
}

#[cfg(feature = "streaming-input")]
/// A typed route with a streaming NDJSON request body.
#[must_use = "call .handle(...) to complete the route"]
pub struct StreamingRouteBuilder<'a, S, C, T> {
    app: &'a mut App<S>,
    method: Method,
    path: String,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    middleware: Vec<Arc<dyn Middleware<S>>>,
    middleware_names: Vec<String>,
    name: Option<String>,
    summary: Option<String>,
    description: Option<String>,
    tags: Vec<String>,
    guards: Vec<Arc<dyn Guard<C, S>>>,
    layers: Vec<Arc<dyn Layer<C, S>>>,
    include_raw: bool,
    operation_id: Option<String>,
    response_kind: ResponseKind,
    response_override: Option<keldstone_core::ResponseContract>,
    #[cfg(feature = "openapi")]
    explicit_security: Vec<OpenApiSecurityRequirement>,
    #[cfg(feature = "negotiation")]
    produces: Vec<String>,
    #[cfg(feature = "negotiation")]
    consumes: Vec<String>,
    max_line_bytes: usize,
    _marker: std::marker::PhantomData<fn() -> (C, T)>,
}

#[cfg(feature = "streaming-input")]
impl<'a, S, C, T> StreamingRouteBuilder<'a, S, C, T>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    T: serde::de::DeserializeOwned + JsonSchema + Send + 'static,
{
    /// Set the route name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Set the short OpenAPI summary.
    pub fn summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    /// Set the longer OpenAPI description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Add one OpenAPI tag.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Add OpenAPI tags.
    pub fn tags<I, R>(mut self, tags: I) -> Self
    where
        I: IntoIterator<Item = R>,
        R: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Set the generated client operation id.
    pub fn operation_id(mut self, operation_id: impl Into<String>) -> Self {
        self.operation_id = Some(operation_id.into());
        self
    }

    /// Set the maximum bytes buffered for one NDJSON line.
    pub fn max_line_bytes(mut self, bytes: usize) -> Self {
        self.max_line_bytes = bytes.max(1);
        self
    }

    /// Capture an owned raw request snapshot in the handler context.
    pub fn with_raw_request(mut self) -> Self {
        self.include_raw = true;
        self
    }

    /// Add a typed guard.
    pub fn guard<G>(mut self, guard: G) -> Self
    where
        G: Guard<C, S>,
    {
        self.guards.push(Arc::new(guard));
        self
    }

    /// Add a typed layer.
    pub fn layer<L>(mut self, layer: L) -> Self
    where
        L: Layer<C, S>,
    {
        self.layers.push(Arc::new(layer));
        self
    }

    /// Declare an SSE response.
    pub fn response_sse<Out: JsonSchema + 'static>(mut self) -> Self {
        self.response_override = Some(keldstone_core::ResponseContract {
            status: 200,
            body: Some(crate::schema::document_for::<Out>()),
            media_type: "text/event-stream",
        });
        self.response_kind = ResponseKind::Sse;
        self
    }

    /// Declare an NDJSON response.
    pub fn response_ndjson<Out: JsonSchema + 'static>(mut self) -> Self {
        self.response_override = Some(keldstone_core::ResponseContract {
            status: 200,
            body: Some(crate::schema::document_for::<Out>()),
            media_type: "application/x-ndjson",
        });
        self.response_kind = ResponseKind::Ndjson;
        self
    }

    /// Declare a byte-stream response.
    pub fn response_bytes(mut self) -> Self {
        self.response_override = Some(keldstone_core::ResponseContract {
            status: 200,
            body: None,
            media_type: "application/octet-stream",
        });
        self.response_kind = ResponseKind::Bytes;
        self
    }

    /// Add an explicit OpenAPI security requirement.
    #[cfg(feature = "openapi")]
    pub fn security(mut self, requirement: OpenApiSecurityRequirement) -> Self {
        self.explicit_security.push(requirement);
        self
    }

    /// Restrict acceptable response media types for this route.
    #[cfg(feature = "negotiation")]
    pub fn produces(mut self, media_type: impl Into<String>) -> Self {
        self.produces.push(media_type.into());
        self
    }

    /// Restrict acceptable request body media types for this route.
    #[cfg(feature = "negotiation")]
    pub fn consumes(mut self, media_type: impl Into<String>) -> Self {
        self.consumes.push(media_type.into());
        self
    }

    /// Register the streaming-input route.
    pub fn handle<H>(self, handler: H) -> Result<(), RouteError>
    where
        H: crate::streaming::StreamingHandler<C, S, T>,
    {
        if C::HAS_BODY || !C::FILE_FIELDS.is_empty() {
            return Err(RouteError::InvalidStreamingInput(
                "streaming input contracts cannot also declare a body or file fields".to_owned(),
            ));
        }
        if let Some(input) = crate::contract::input_contract_v2::<C>()
            && input
                .path
                .iter()
                .chain(&input.query)
                .chain(&input.headers)
                .chain(&input.cookies)
                .any(|field| field.field.name == "body")
        {
            return Err(RouteError::InvalidStreamingInput(
                "streaming field `body` collides with another input field".to_owned(),
            ));
        }
        let pattern = RoutePattern::parse(&self.path).map_err(RouteError::Pattern)?;
        validate_path_contract::<C>(&pattern)?;
        let path_names = pattern.params().to_vec();
        let operation_id = self
            .operation_id
            .clone()
            .unwrap_or_else(|| auto_operation_id(&self.method, &self.path));
        validate_operation_id(&operation_id).map_err(RouteError::InvalidOperationId)?;
        let contract = if self.method == Method::HEAD || self.method == Method::OPTIONS {
            None
        } else {
            match self
                .response_override
                .clone()
                .or_else(<H::Response as IntoResponse>::contract)
            {
                Some(response) => {
                    match (C::contract(), crate::contract::input_contract_v2::<C>()) {
                        (Some(input), Some(input_v2)) => Some(RouteContract {
                            method: self.method.clone(),
                            path: self.path.clone(),
                            operation_id: operation_id.clone(),
                            input,
                            input_v2,
                            body_format: C::body_format(),
                            response,
                            response_kind: self.response_kind,
                            request_stream: Some(crate::manifest::RequestStreamContract {
                                name: "body".to_owned(),
                                format: crate::catalog::StreamingFormat::Ndjson,
                                schema: crate::schema::document_for::<T>(),
                            }),
                            summary: self.summary.clone(),
                            description: self.description.clone(),
                            tags: self.tags.clone(),
                            #[cfg(feature = "openapi")]
                            security: C::security_metadata(),
                            #[cfg(feature = "openapi")]
                            explicit_security: self.explicit_security,
                            errors: Vec::new(),
                            deprecated: false,
                            sunset: None,
                        }),
                        _ => None,
                    }
                }
                None => None,
            }
        };
        #[cfg(feature = "negotiation")]
        let produces = parse_route_media_types(&self.produces)?;
        #[cfg(feature = "negotiation")]
        let consumes = parse_route_media_types(&self.consumes)?;
        let endpoint: Arc<dyn Endpoint> = Arc::new(StreamingEndpoint::<C, S, T, H> {
            handler: Arc::new(handler),
            state: Arc::clone(&self.app.state),
            path_names,
            guards: self.guards,
            layers: self.layers,
            group_layers: combine_route_layers(self.group_layers, self.middleware),
            template: self.path.clone(),
            name: self.name.clone(),
            include_raw: self.include_raw,
            max_line_bytes: self.max_line_bytes,
            #[cfg(feature = "negotiation")]
            produces,
            #[cfg(feature = "negotiation")]
            consumes,
            _marker: std::marker::PhantomData,
        });
        self.app
            .router
            .insert(self.method.clone(), &pattern, endpoint)
            .map_err(RouteError::Conflict)?;
        if let Some(contract) = contract {
            self.app.contracts.push(contract);
        }
        self.app.record_method(&self.method);
        self.app.route_metadata.push(RouteMetadata {
            method: self.method,
            template: self.path,
            name: self.name,
            summary: self.summary,
            description: self.description,
            tags: self.tags,
            kind: RouteKind::Typed,
            operation_id: Some(operation_id),
            request_streaming: true,
            errors: Vec::new(),
            guards: Vec::new(),
            layers: Vec::new(),
            middleware: self.middleware_names,
            source: None,
            deprecated: false,
            sunset: None,
        });
        Ok(())
    }
}

#[cfg(feature = "streaming-input")]
struct StreamingEndpoint<C, S, T, H> {
    handler: Arc<H>,
    state: Arc<S>,
    path_names: Vec<String>,
    guards: Vec<Arc<dyn Guard<C, S>>>,
    layers: Vec<Arc<dyn Layer<C, S>>>,
    group_layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    template: String,
    name: Option<String>,
    include_raw: bool,
    max_line_bytes: usize,
    #[cfg(feature = "negotiation")]
    produces: Vec<MediaType>,
    #[cfg(feature = "negotiation")]
    consumes: Vec<MediaType>,
    _marker: std::marker::PhantomData<fn() -> (C, T)>,
}

#[cfg(feature = "streaming-input")]
struct StreamingHandlerAdapter<C, S, T, H> {
    handler: Arc<H>,
    stream: Arc<std::sync::Mutex<Option<crate::streaming::NdjsonStream<T>>>>,
    _marker: std::marker::PhantomData<fn() -> (C, S)>,
}

#[cfg(feature = "streaming-input")]
impl<C, S, T, H> Handler<C, S> for StreamingHandlerAdapter<C, S, T, H>
where
    C: Send + 'static,
    S: Send + Sync + 'static,
    T: Send + 'static,
    H: crate::streaming::StreamingHandler<C, S, T>,
{
    type Response = H::Response;
    type Future = Pin<Box<dyn Future<Output = Self::Response> + Send>>;

    fn call(&self, ctx: Ctx<C, S>) -> Self::Future {
        let handler = Arc::clone(&self.handler);
        let stream = self
            .stream
            .lock()
            .expect("streaming input lock poisoned")
            .take()
            .expect("streaming handler called more than once");
        Box::pin(async move { handler.call(ctx, stream).await })
    }
}

#[cfg(feature = "streaming-input")]
impl<C, S, T, H> Endpoint for StreamingEndpoint<C, S, T, H>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    T: serde::de::DeserializeOwned + Send + 'static,
    H: crate::streaming::StreamingHandler<C, S, T>,
{
    fn template(&self) -> &str {
        &self.template
    }

    fn streams_request_body(&self) -> bool {
        true
    }

    fn call<'a>(
        &'a self,
        call: EndpointCall<'a>,
    ) -> Pin<Box<dyn Future<Output = Response> + Send + 'a>> {
        if self.group_layers.is_none() {
            return Box::pin(self.call_inner(call));
        }
        let EndpointCall {
            request,
            path,
            query,
            path_values,
            extensions,
        } = call;
        let route = RouteInfo::new(&self.template, self.name.as_deref());
        let ctx = RequestContext::new(request, self.state.as_ref(), extensions, Some(route));
        let mut next = NextHttp::new(move |ctx| {
            let (request, extensions) = ctx.into_parts();
            Box::pin(self.call_inner(EndpointCall {
                request,
                path,
                query,
                path_values,
                extensions,
            }))
        });
        for layer in self
            .group_layers
            .as_ref()
            .expect("group layers are present")
            .iter()
            .rev()
        {
            let layer = layer.as_ref();
            let inner = next;
            next = NextHttp::new(move |ctx| layer.call(ctx, inner));
        }
        next.run(ctx)
    }
}

#[cfg(feature = "streaming-input")]
impl<C, S, T, H> StreamingEndpoint<C, S, T, H>
where
    C: Input + 'static,
    S: Send + Sync + 'static,
    T: serde::de::DeserializeOwned + Send + 'static,
    H: crate::streaming::StreamingHandler<C, S, T>,
{
    async fn call_inner<'a>(&'a self, call: EndpointCall<'a>) -> Response {
        #[cfg(feature = "negotiation")]
        let mut call = call;
        let request = call.request;
        #[cfg(feature = "negotiation")]
        if let Err(response) = crate::negotiation::apply_route_constraints(
            &request,
            &mut call.extensions,
            &self.consumes,
            &self.produces,
        ) {
            return *response;
        }
        let content_type = request.headers().get("content-type").unwrap_or_default();
        if !is_ndjson_media_type(content_type) {
            return problem_response(&ProblemDetails::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Media Type",
            ));
        }
        let Some(body) = request.body_stream().cloned() else {
            return crate::streaming::StreamingBodyError::StreamingDisabled.into_response();
        };
        let path_params = if self.path_names.is_empty() {
            PathParams::new()
        } else {
            match decode_path_params(&self.path_names, call.path_values) {
                Ok(params) => params,
                Err(issue) => return validation_response(ValidationErrors::from(issue)),
            }
        };
        let query = if C::QUERY_FIELDS.is_empty() {
            QueryParams::new()
        } else {
            match parse_query(call.query) {
                Ok(query) => query,
                Err(issue) => return validation_response(ValidationErrors::from(issue)),
            }
        };
        let raw = RawInput::new(&path_params, &query, &[]);
        let input = match if C::HEADER_FIELDS.is_empty() && C::COOKIE_FIELDS.is_empty() {
            C::decode(raw)
        } else {
            let fields = RequestFieldSource::new(request.headers());
            C::decode(raw.with_fields(&fields))
        } {
            Ok(input) => input,
            Err(errors) => return validation_response(errors),
        };
        let raw_for_ctx = self
            .include_raw
            .then(|| RawRequest::snapshot(request, call.path, call.query, &path_params));
        let ctx = Ctx::new(
            input,
            Arc::clone(&self.state),
            request.method().clone(),
            request.version(),
            request.peer_addr(),
            call.extensions,
            raw_for_ctx,
        );
        let stream = Arc::new(std::sync::Mutex::new(Some(
            crate::streaming::NdjsonStream::new(body, self.max_line_bytes),
        )));
        let adapter = StreamingHandlerAdapter::<C, S, T, H> {
            handler: Arc::clone(&self.handler),
            stream,
            _marker: std::marker::PhantomData,
        };
        let response = if self.layers.is_empty() {
            match run_guards(&self.guards, ctx).await {
                Ok(ctx) => adapter.call(ctx).await.into_response(),
                Err(problem) => problem_response(&problem),
            }
        } else {
            let mut next = base_next(&adapter, &self.guards);
            for layer in self.layers.iter().rev() {
                let layer = layer.as_ref();
                let inner = next;
                next = Next::new(move |ctx| layer.call(ctx, inner));
            }
            next.run(ctx).await
        };
        #[cfg(feature = "negotiation")]
        let response = if self.produces.is_empty() {
            response
        } else {
            let mut response = response;
            crate::negotiation::append_vary_accept(response.headers_mut());
            response
        };
        response
    }
}

#[cfg(feature = "streaming-input")]
fn is_ndjson_media_type(value: &[u8]) -> bool {
    let media = value.split(|byte| *byte == b';').next().unwrap_or(&[]);
    trim_ows(media).eq_ignore_ascii_case(b"application/x-ndjson")
}

/// A route group with a common prefix and route-agnostic middleware.
///
/// Group layers apply to routes registered after the layer is added, including
/// routes in nested groups created afterward.
pub struct Group<'a, S> {
    app: &'a mut App<S>,
    prefix: String,
    layers: Option<Arc<[Arc<dyn Middleware<S>>]>>,
    tags: Vec<String>,
}

impl<S> Group<'_, S> {
    /// Add middleware for subsequently registered routes in this group.
    ///
    /// The first registered layer is outermost.
    pub fn layer<M>(&mut self, middleware: M) -> &mut Self
    where
        M: Middleware<S>,
    {
        let mut layers = self
            .layers
            .as_ref()
            .map(|layers| layers.to_vec())
            .unwrap_or_default();
        layers.push(Arc::new(middleware));
        self.layers = Some(Arc::from(layers));
        self
    }

    /// Add an OpenAPI/documentation tag inherited by routes in this group.
    pub fn tag(&mut self, tag: impl Into<String>) -> &mut Self {
        self.tags.push(tag.into());
        self
    }

    /// Add OpenAPI/documentation tags inherited by routes in this group.
    pub fn tags<I, T>(&mut self, tags: I) -> &mut Self
    where
        I: IntoIterator<Item = T>,
        T: Into<String>,
    {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Begin a GET route in this group.
    #[track_caller]
    pub fn get(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::GET, path)
    }

    /// Begin a typed WebSocket route in this group.
    #[cfg(feature = "websocket")]
    pub fn websocket(&mut self, path: &str) -> WebSocketRouteBuilder<'_, S> {
        let path = group_route_path(&self.prefix, path);
        WebSocketRouteBuilder {
            app: &mut *self.app,
            path,
            group_layers: self.layers.clone(),
            name: None,
            summary: None,
            description: None,
            tags: self.tags.clone(),
            operation_id: None,
            options: crate::websocket::WebSocketOptions::new(),
            #[cfg(feature = "openapi")]
            explicit_security: Vec::new(),
        }
    }

    /// Begin a POST route in this group.
    #[track_caller]
    pub fn post(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::POST, path)
    }

    /// Begin a PUT route in this group.
    #[track_caller]
    pub fn put(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::PUT, path)
    }

    /// Begin a PATCH route in this group.
    #[track_caller]
    pub fn patch(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::PATCH, path)
    }

    /// Begin a DELETE route in this group.
    #[track_caller]
    pub fn delete(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::DELETE, path)
    }

    /// Begin an explicit HEAD route in this group.
    #[track_caller]
    pub fn head(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::HEAD, path)
    }

    /// Begin an explicit OPTIONS route in this group.
    #[track_caller]
    pub fn options(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::OPTIONS, path)
    }

    /// Begin a CONNECT route in this group.
    #[track_caller]
    pub fn connect(&mut self, path: &str) -> RouteBuilder<'_, S> {
        self.route(Method::CONNECT, path)
    }

    /// Begin a route for an arbitrary method in this group.
    #[track_caller]
    pub fn route(&mut self, method: Method, path: &str) -> RouteBuilder<'_, S> {
        let path = group_route_path(&self.prefix, path);
        RouteBuilder {
            app: &mut *self.app,
            method,
            path,
            group_layers: self.layers.clone(),
            middleware: Vec::new(),
            middleware_names: Vec::new(),
            name: None,
            summary: None,
            description: None,
            tags: self.tags.clone(),
            source: format!(
                "{}:{}",
                Location::caller().file(),
                Location::caller().line()
            ),
            deprecated: false,
            sunset: None,
            stream_request_body: false,
            #[cfg(feature = "negotiation")]
            produces: Vec::new(),
            #[cfg(feature = "negotiation")]
            consumes: Vec::new(),
        }
    }

    /// Register a nested route group.
    pub fn group<F>(&mut self, prefix: &str, configure: F) -> Result<(), RouteError>
    where
        F: FnOnce(&mut Group<'_, S>) -> Result<(), RouteError>,
    {
        let prefix = join_group_prefix(&self.prefix, prefix)?;
        let mut group = Group {
            app: &mut *self.app,
            prefix,
            layers: self.layers.clone(),
            tags: self.tags.clone(),
        };
        configure(&mut group)
    }

    /// Register a static-file service within this group.
    #[cfg(feature = "static-files")]
    pub fn serve_static(&mut self, prefix: &str, files: StaticFiles) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
    {
        let prefix = validate_group_prefix(prefix)?;
        let parameter = files.path_parameter_name().to_owned();
        let (exact, catch_all) = static_route_paths(&prefix, &parameter);
        self.get(&exact).handle_raw(files.clone())?;
        self.get(&catch_all).handle_raw(files)?;
        Ok(())
    }
}

#[cfg(feature = "static-files")]
fn static_route_paths(prefix: &str, parameter: &str) -> (String, String) {
    if prefix == "/" {
        ("/".to_owned(), format!("/{{*{parameter}}}"))
    } else {
        (prefix.to_owned(), format!("{prefix}/{{*{parameter}}}"))
    }
}

fn validate_group_prefix(prefix: &str) -> Result<String, RouteError> {
    if prefix.is_empty() || !prefix.starts_with('/') {
        return Err(RouteError::InvalidGroupPrefix(
            "group prefix must start with `/`".to_owned(),
        ));
    }
    if prefix.len() > 1 && prefix.ends_with('/') {
        return Err(RouteError::InvalidGroupPrefix(
            "group prefix must not end with `/` unless it is exactly `/`".to_owned(),
        ));
    }
    if prefix.contains("{*") {
        return Err(RouteError::InvalidGroupPrefix(
            "group prefixes cannot contain catch-all parameters".to_owned(),
        ));
    }
    RoutePattern::parse(prefix).map_err(RouteError::Pattern)?;
    Ok(prefix.to_owned())
}

fn join_group_prefix(parent: &str, child: &str) -> Result<String, RouteError> {
    let child = validate_group_prefix(child)?;
    if child == "/" {
        return Ok(parent.to_owned());
    }
    if parent == "/" {
        return Ok(child);
    }
    Ok(format!("{parent}{child}"))
}

fn join_route_path(prefix: &str, path: &str) -> String {
    if prefix == "/" {
        path.to_owned()
    } else {
        format!("{prefix}{path}")
    }
}

fn group_route_path(prefix: &str, path: &str) -> String {
    if path.is_empty() {
        prefix.to_owned()
    } else if path.starts_with('/') {
        join_route_path(prefix, path)
    } else {
        // Preserve the invalid relative path so route registration reports
        // the normal pattern error instead of silently treating it as a
        // suffix of the group prefix.
        path.to_owned()
    }
}

fn validate_path_contract<C: Input>(pattern: &RoutePattern) -> Result<(), RouteError> {
    let expected: BTreeSet<&str> = pattern.params().iter().map(String::as_str).collect();
    let mut provided = BTreeSet::new();
    for field in C::PATH_FIELDS {
        if !provided.insert(*field) {
            return Err(RouteError::DuplicatePathField((*field).to_owned()));
        }
    }

    let missing = expected
        .difference(&provided)
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    let unexpected = provided
        .difference(&expected)
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();

    if missing.is_empty() && unexpected.is_empty() {
        Ok(())
    } else {
        Err(RouteError::PathContractMismatch {
            missing,
            unexpected,
        })
    }
}

/// A route registration failure.
#[derive(Debug)]
pub enum RouteError {
    /// The path pattern is invalid.
    Pattern(PatternError),
    /// A route-group prefix is invalid.
    InvalidGroupPrefix(String),
    /// The input contract's path fields do not match the pattern parameters.
    PathContractMismatch {
        /// Pattern parameters absent from the contract.
        missing: Vec<String>,
        /// Contract path fields absent from the pattern.
        unexpected: Vec<String>,
    },
    /// The contract lists a path field more than once.
    DuplicatePathField(String),
    /// A client operation id is syntactically invalid.
    InvalidOperationId(String),
    /// A route already exists for this method at the same structural path.
    Conflict(RouteConflict),
    /// A route media type could not be parsed.
    InvalidMediaType(String),
    /// A typed WebSocket handshake input cannot be represented.
    InvalidWebSocketInput(String),
    /// A typed streaming request input cannot be represented.
    InvalidStreamingInput(String),
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pattern(error) => write!(f, "invalid route pattern: {error}"),
            Self::InvalidGroupPrefix(message) => write!(f, "invalid group prefix: {message}"),
            Self::PathContractMismatch {
                missing,
                unexpected,
            } => {
                write!(
                    f,
                    "path contract mismatch (missing: {missing:?}, unexpected: {unexpected:?})"
                )
            }
            Self::DuplicatePathField(field) => {
                write!(f, "duplicate contract path field {field:?}")
            }
            Self::InvalidOperationId(message) => {
                write!(f, "invalid client operation id: {message}")
            }
            Self::Conflict(error) => write!(f, "route conflict: {error}"),
            Self::InvalidMediaType(media_type) => {
                write!(f, "invalid route media type {media_type:?}")
            }
            Self::InvalidWebSocketInput(message) => {
                write!(f, "invalid WebSocket input: {message}")
            }
            Self::InvalidStreamingInput(message) => {
                write!(f, "invalid streaming input: {message}")
            }
        }
    }
}

impl std::error::Error for RouteError {}

#[cfg(feature = "negotiation")]
fn parse_route_media_types(values: &[String]) -> Result<Vec<MediaType>, RouteError> {
    values
        .iter()
        .map(|value| {
            MediaType::parse(value).map_err(|_| RouteError::InvalidMediaType(value.clone()))
        })
        .collect()
}

fn no_content_with_allow(allowed: &[Method]) -> Response {
    let mut response = Response::empty(StatusCode::NO_CONTENT);
    response
        .headers_mut()
        .append(header::ALLOW, allow_header_value(allowed));
    response
}

fn allow_header_value(allowed: &[Method]) -> HeaderValue {
    let joined = allowed
        .iter()
        .map(Method::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    HeaderValue::from_str(&joined).unwrap_or_else(|_| HeaderValue::from_static("OPTIONS"))
}

fn is_json_media_type(value: &[u8]) -> bool {
    let media = value.split(|byte| *byte == b';').next().unwrap_or(&[]);
    let media = trim_ows(media);
    if media.eq_ignore_ascii_case(b"application/json") {
        return true;
    }
    media
        .rsplit(|byte| *byte == b'/')
        .next()
        .is_some_and(|subtype| {
            subtype.len() >= 5 && subtype[subtype.len() - 5..].eq_ignore_ascii_case(b"+json")
        })
}

fn is_body_media_type(value: &[u8], format: BodyFormat) -> bool {
    let media = value.split(|byte| *byte == b';').next().unwrap_or(&[]);
    let media = trim_ows(media);
    match format {
        BodyFormat::Json => is_json_media_type(value),
        BodyFormat::UrlEncoded => media.eq_ignore_ascii_case(b"application/x-www-form-urlencoded"),
        BodyFormat::Multipart => media.eq_ignore_ascii_case(b"multipart/form-data"),
        BodyFormat::Xml => {
            media.eq_ignore_ascii_case(b"application/xml")
                || media.eq_ignore_ascii_case(b"text/xml")
                || media
                    .rsplit(|byte| *byte == b'/')
                    .next()
                    .is_some_and(|subtype| {
                        subtype.len() >= 4
                            && subtype[subtype.len() - 4..].eq_ignore_ascii_case(b"+xml")
                    })
        }
        BodyFormat::Yaml => {
            media.eq_ignore_ascii_case(b"application/yaml")
                || media.eq_ignore_ascii_case(b"text/yaml")
                || media.eq_ignore_ascii_case(b"application/x-yaml")
        }
        BodyFormat::MessagePack => {
            media.eq_ignore_ascii_case(b"application/msgpack")
                || media.eq_ignore_ascii_case(b"application/x-msgpack")
        }
    }
}

fn trim_ows(mut value: &[u8]) -> &[u8] {
    while let Some((first, rest)) = value.split_first() {
        if *first == b' ' || *first == b'\t' {
            value = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = value.split_last() {
        if *last == b' ' || *last == b'\t' {
            value = rest;
        } else {
            break;
        }
    }
    value
}

/// Serve an app on an already-bound listener until shutdown is signaled.
pub async fn serve<S>(
    listener: tokio::net::TcpListener,
    app: App<S>,
    config: ServerConfig,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> std::io::Result<()>
where
    S: Send + Sync + 'static,
{
    keldstone_http::serve(listener, Arc::new(app), config, shutdown).await
}
