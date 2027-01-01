//! Keldstone is a Rust-first backend HTTP framework.
//!
//! Version 1.0 pairs the HTTP/1.1 engine with typed route contracts, scalar
//! input constraints, shared application state, JSON response wrappers, RFC
//! 9457 problem responses, and opt-in application built-ins.
//!
//! The optional `tls` feature adds TLS through `TlsConfig` and
//! `TransportConfig`; the optional `http2` feature adds HTTP/2 and h2c through
//! `Http2Config`; the optional `http3` feature adds HTTP/3 over QUIC through
//! `Http3Config` and `TransportConfig::http3`. Post-M6 Wave 1 adds route
//! groups and route-agnostic middleware, typed header/cookie inputs, response
//! helpers, and an error hook. The `validation` feature adds pattern/format
//! and nested `garde` body validation; the `testing` feature adds in-process
//! test helpers.
//!
//! Post-M6 Wave 2 adds optional static files, cookies, sessions, CSRF, auth
//! extractors, security headers/trusted proxies, rate limiting, and SSE.
//! Post-M6 Wave 3 adds optional OpenAPI 3.1/docs export, route-template
//! Prometheus metrics, health/readiness helpers, and an OpenTelemetry bridge,
//! plus additive manifest v2 metadata.
//!
//! Post-M6 Wave 4 adds opt-in streaming request bodies and gzip streaming
//! compression, optional multipart uploads with bounded spooling, optional
//! HTTP/1.1/TLS WebSocket upgrades, and cooperative cancellation tokens.
//! The optional `websocket-binary` feature adds typed WebSocket message codecs
//! (including MessagePack over binary frames), bounded codec sessions with raw
//! byte access, and codec metadata in route catalogs, manifests, OpenAPI, and
//! AsyncAPI exports; the default typed WebSocket route API remains JSON text.
//! With `websocket-deflate`, typed JSON and codec WebSocket routes can opt into
//! RFC 7692 `permessage-deflate` negotiation through their builder or
//! `WebSocketOptions`; compression is off by default and clients without a
//! supported offer stay on the ordinary uncompressed session.
//! Post-M6 Wave 5 adds the opt-in `batteries` meta-feature and companion CLI,
//! SQLx, and template integration crates.
//! The optional `in-process` feature adds production buffered invocation
//! through `InProcessClient` and `App::invoke` without the `testing` gate. The
//! optional `uds` feature adds plain HTTP/1.1 (plus TLS and HTTP/2 through the
//! shared stream engine) Unix-domain listeners with explicit path permissions,
//! filesystem address reporting, and cleanup. The optional `systemd` feature
//! adds socket activation for TCP and Unix-domain stream listeners.
//!
//! # Example
//!
//! ```no_run
//! use keldstone::{App, Ctx, Json};
//! # use serde::Serialize;
//!
//! #[derive(keldstone::Input)]
//! struct GetUser {
//!     #[input(path)]
//!     id: u32,
//! }
//!
//! #[derive(Serialize, keldstone::JsonSchema)]
//! struct User {
//!     id: u32,
//! }
//!
//! async fn get_user(ctx: Ctx<GetUser, ()>) -> Json<User> {
//!     Json(User { id: ctx.id })
//! }
//!
//! # async fn example() -> std::result::Result<(), Box<dyn std::error::Error>> {
//! let mut app = App::new(());
//! app.get("/users/{id}").input::<GetUser>().handle(get_user)?;
//! # Ok(())
//! # }
//! ```

extern crate self as keldstone;

#[cfg(any(feature = "dev-errors", feature = "negotiation"))]
mod accept;
pub mod alt_svc;
pub mod app;
#[cfg(feature = "auth")]
pub mod auth;
#[cfg(feature = "authorization")]
pub mod authorization;
#[cfg(feature = "response-cache")]
pub mod cache;
pub mod cancellation;
pub mod catalog;
pub mod client;
pub mod context;
mod contract;
#[cfg(feature = "cookies")]
pub mod cookies;
#[cfg(feature = "csrf")]
pub mod csrf;
#[cfg(feature = "request-decompression")]
mod decompression;
#[cfg(feature = "dev-errors")]
pub mod dev_errors;
pub mod error;
pub mod error_contract;
pub mod extensions;
pub mod fallback;
mod fields;
#[cfg(feature = "flash")]
pub mod flash;
pub mod form;
#[cfg(feature = "fuzz")]
pub mod fuzz;
pub mod guard;
pub mod handler;
#[cfg(feature = "health")]
pub mod health;
pub mod host;
#[cfg(feature = "idempotency")]
pub mod idempotency;
#[cfg(feature = "in-process")]
pub mod in_process;
pub mod layer;
#[cfg(feature = "request-limits")]
pub mod limits;
pub mod manifest;
#[cfg(feature = "metrics")]
pub mod metrics;
pub mod middleware;
#[cfg(feature = "multipart")]
pub mod multipart;
#[cfg(feature = "negotiation")]
pub mod negotiation;
#[cfg(feature = "openapi")]
pub mod openapi;
#[cfg(feature = "rate-limit")]
pub mod rate_limit;
pub mod raw;
pub mod response;
#[cfg(feature = "streaming-response")]
pub mod response_stream;
pub mod safe_int;
pub mod schema;
#[cfg(feature = "security")]
pub mod security;
pub mod server;
#[cfg(feature = "sessions")]
pub mod sessions;
#[cfg(feature = "sse")]
pub mod sse;
#[cfg(feature = "static-files")]
pub mod static_files;
#[cfg(feature = "streaming-input")]
pub mod streaming;
#[cfg(feature = "systemd")]
pub mod systemd;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(feature = "validation")]
pub mod validation;
#[cfg(feature = "websocket")]
pub mod websocket;
#[cfg(feature = "websocket-binary")]
pub mod websocket_codec;
#[cfg(feature = "websocket")]
mod websocket_route;

pub use alt_svc::AltSvc;
#[cfg(feature = "streaming-input")]
pub use app::StreamingRouteBuilder;
pub use app::{
    App, DEFAULT_HANDLER_TIMEOUT, Group, RouteBuilder, RouteError, RouteMetadata, RouteUrlError,
    TypedRouteBuilder, serve,
};
#[cfg(feature = "websocket-binary")]
pub use app::{CodecWebSocketRouteBuilder, TypedCodecWebSocketRouteBuilder};
#[cfg(feature = "websocket")]
pub use app::{InputWebSocketRouteBuilder, TypedWebSocketRouteBuilder, WebSocketRouteBuilder};
#[cfg(feature = "auth")]
pub use auth::{ApiKey, BasicCredentials, BearerToken};
#[cfg(feature = "authorization")]
pub use authorization::{
    AuthorizationError, AuthorizationRequest, Authorizer, Principal, Require, RequireAuthenticated,
    RequireRole, RequireScope,
};
#[cfg(feature = "response-cache")]
pub use cache::{
    CacheControl, CachedResponse, MemoryResponseCacheStore, ResponseCache, ResponseCacheConfig,
    ResponseCacheStore,
};
pub use cancellation::CancellationToken;
pub use catalog::{
    RequestStreamContractInfo, RouteCatalog, RouteContractInfo, RouteDescriptor, RouteKind,
    StreamingFormat, WebSocketCodecInfo, WebSocketContractInfo, WebSocketFrameKind,
};
pub use client::{ClientIp, ForwardedScheme};
pub use context::{Ctx, CtxParts};
#[cfg(feature = "cookies")]
pub use cookies::{CookieJar, CookieJarError, CookieManager};
#[cfg(feature = "csrf")]
pub use csrf::{Csrf, CsrfToken};
#[cfg(feature = "request-decompression")]
pub use decompression::RequestDecompressionConfig;
#[cfg(feature = "dev-errors")]
pub use dev_errors::DevErrorPage;
pub use error::{ErrorContext, ErrorHook};
pub use error_contract::{ApiError, ErrorResponse};
pub use extensions::Extensions;
pub use fallback::{AllowedMethods, StatusContext};
#[cfg(feature = "flash")]
pub use flash::{FLASH_SESSION_KEY, Flash, FlashError, FlashLimits, FlashMessages};
#[cfg(feature = "form")]
pub use form::FromFileInput;
#[cfg(feature = "validation")]
#[doc(hidden)]
pub use garde as __keldstone_garde;
pub use guard::{Guard, GuardFuture, GuardResult};
pub use handler::Handler;
#[cfg(feature = "health")]
pub use health::{Health, Liveness};
pub use http;
#[cfg(feature = "idempotency")]
pub use idempotency::{
    Idempotency, IdempotencyClaim, IdempotencyConfig, IdempotencyResponse, IdempotencyScope,
    IdempotencyStore, IdempotencyStoreError, MemoryIdempotencyStore,
};
#[cfg(feature = "in-process")]
pub use in_process::{
    InProcessClient, InProcessError, InProcessRequest, InProcessRequestError, InProcessResponse,
};
pub use keldstone_core::{
    BodyFormat, FromInput, Input, InputBody, InputBound, InputConstraint, InputContract,
    InputError, InputField, InputFieldConstraints, InputFile, InputPart, InputSecurity,
    InputSecurityScheme, JsonSchemaDocument, KeyBuilder, LengthConstraint, NumericConstraint,
    PathParams, PatternError, ProblemDetails, QueryParams, RawInput, RequestFields,
    ResponseContract, RouteConflict, Scalar, ValidationErrors, ValidationIssue, ValueInConstraint,
    hex_lower, truncate_utf8, truncate_utf8_str,
};
pub use keldstone_derive::{ApiError, Input};
#[cfg(feature = "http2")]
pub use keldstone_http::Http2Config;
#[cfg(feature = "http3")]
pub use keldstone_http::Http3Config;
#[cfg(feature = "tls")]
pub use keldstone_http::{CertificateReloader, TlsConfig};
pub use keldstone_http::{
    Limits, Request, RequestBody, RequestBodyError, RequestHeaders, Response, ResponseBody,
    ResponseHeaders, ResponseStream, Scheme, ServerConfig, Timeouts, TransportConfig, Upgrade,
    UpgradedIo, UpgradedStream, Version,
};
#[cfg(feature = "otel")]
pub use keldstone_trace::TraceContext;
pub use layer::{Layer, Middleware, Next, NextHttp, RequestContext, ResponseFuture, RouteInfo};
#[cfg(feature = "request-limits")]
pub use limits::{BodyLimit, ConcurrencyLimit, Timeout};
pub use manifest::{
    ContractManifest, ContractManifestV2, ContractManifestV3, ContractManifestV4,
    ContractManifestV5, ContractManifestV6, MANIFEST_VERSION, MANIFEST_VERSION_V2,
    MANIFEST_VERSION_V3, MANIFEST_VERSION_V4, MANIFEST_VERSION_V5, MANIFEST_VERSION_V6,
    ManifestBody, ManifestBodyV2, ManifestConstraint, ManifestError, ManifestField,
    ManifestFieldV2, ManifestInput, ManifestInputV2, ManifestInputV3, ManifestResponse,
    ManifestRoute, ManifestRouteV2, ManifestRouteV3, ManifestRouteV4, ManifestRouteV5,
    ManifestRouteV6, ResponseKind, RouteTransport, Schema, SchemaField,
};
#[cfg(feature = "metrics")]
pub use metrics::Metrics;
pub use middleware::{
    CompressionConfig, ContentEncoding, CorsConfig, DecodedContentEncoding, RequestId,
    RequestIdConfig, TracingConfig,
};
#[cfg(feature = "multipart")]
pub use multipart::{
    MultipartError, MultipartField, MultipartForm, MultipartLimits, Upload, UploadData,
};
#[cfg(feature = "negotiation")]
pub use negotiation::{Accept, Accepted, MediaType, MediaTypeError, not_acceptable};
#[cfg(feature = "openapi")]
pub use openapi::{
    OpenApi, OpenApiApiKeyLocation, OpenApiDocs, OpenApiError, OpenApiInfo,
    OpenApiSecurityRequirement, OpenApiSecurityScheme, OpenApiUi,
};
#[cfg(feature = "rate-limit")]
pub use rate_limit::{
    RateLimit, RateLimitAlgorithm, RateLimitDecision, RateLimitStore, RateLimitStoreError,
    RateLimitStoreErrorKind, RateLimitStoreFuture,
};
pub use raw::{RawCtx, RawHandler, RawRequest, RequestAuthority};
#[cfg(feature = "messagepack")]
pub use response::MessagePack;
#[cfg(feature = "xml")]
pub use response::Xml;
#[cfg(feature = "yaml")]
pub use response::Yaml;
pub use response::{Bytes, Created, Html, IntoResponse, Json, NoContent, Redirect, Text};
#[cfg(feature = "streaming-response")]
pub use response_stream::{CsvResponse, NdjsonResponse, neutralize_csv_formula};
pub use safe_int::{MAX_SAFE_INTEGER, MIN_SAFE_INTEGER, SafeI53, SafeIntegerError, SafeU53};
pub use schema::{JsonSchema, document_for};
#[cfg(feature = "security")]
pub use security::{SecurityHeaders, TrustedProxies};
#[doc(hidden)]
pub use serde as __keldstone_serde;
pub use server::{Server, ServerHandle};
#[cfg(feature = "systemd")]
pub use server::{SystemdAddress, SystemdServer, SystemdServerHandle};
#[cfg(all(feature = "uds", unix))]
pub use server::{UnixBindOptions, UnixServer, UnixServerHandle};
#[cfg(feature = "sessions")]
pub use sessions::{
    MemorySessionStore, Session, SessionRecord, SessionStore, SessionStoreError, Sessions,
};
#[cfg(feature = "sse")]
pub use sse::{Sse, SseEvent};
#[cfg(feature = "sse")]
pub use sse::{SseEventLog, SseReplayError, last_event_id};
#[cfg(feature = "static-files")]
pub use static_files::{StaticFileError, StaticFiles};
#[cfg(feature = "streaming-input")]
pub use streaming::{NdjsonStream, StreamingBodyError, StreamingHandler};
#[cfg(feature = "systemd")]
pub use systemd::{ActivatedListener, ListenFd};
#[cfg(feature = "websocket")]
pub use websocket::{
    CloseCode, CloseFrame, ManagedWebSocket, Message, WebSocket, WebSocketConfig, WebSocketError,
    WebSocketOptions, WebSocketSessionError,
};
#[cfg(feature = "websocket-deflate")]
pub use websocket::{DeflateWebSocket, DeflateWebSocketOptions, accept_deflate_with_options};
#[cfg(feature = "websocket-binary")]
pub use websocket_codec::{
    DEFAULT_MAX_MESSAGE_BYTES, JsonWebSocketCodec, MessagePackCodec, WebSocketCodec,
    WebSocketCodecError,
};
#[cfg(feature = "websocket-binary")]
pub use websocket_route::{WebSocketCodecHandler, WebSocketCodecSession};
#[cfg(feature = "websocket")]
pub use websocket_route::{WebSocketHandler, WebSocketMessageError, WebSocketSession};

/// Commonly used Keldstone types for route modules and applications.
pub mod prelude {
    #[cfg(feature = "form")]
    pub use crate::FromFileInput;
    #[cfg(feature = "metrics")]
    pub use crate::Metrics;
    #[cfg(feature = "static-files")]
    pub use crate::StaticFiles;
    pub use crate::{
        AllowedMethods, App, Bytes, CancellationToken, ClientIp, Created, Ctx, CtxParts,
        ErrorContext, ForwardedScheme, Group, Html, Input, IntoResponse, Json, JsonSchema, Layer,
        Middleware, Next, NextHttp, NoContent, ProblemDetails, Redirect, RequestContext, Response,
        RouteError, SafeI53, SafeU53, ServerConfig, StatusContext, Text, ValidationErrors,
    };
    #[cfg(feature = "auth")]
    pub use crate::{ApiKey, BasicCredentials, BearerToken};
    #[cfg(feature = "cookies")]
    pub use crate::{CookieJar, CookieManager};
    #[cfg(feature = "csrf")]
    pub use crate::{Csrf, CsrfToken};
    #[cfg(feature = "health")]
    pub use crate::{Health, Liveness};
    #[cfg(feature = "websocket")]
    pub use crate::{
        ManagedWebSocket, Message, WebSocket, WebSocketError, WebSocketOptions,
        WebSocketSessionError,
    };
    #[cfg(feature = "multipart")]
    pub use crate::{MultipartError, MultipartForm, MultipartLimits, Upload, UploadData};
    #[cfg(feature = "openapi")]
    pub use crate::{OpenApi, OpenApiDocs, OpenApiError, OpenApiInfo};
    #[cfg(feature = "rate-limit")]
    pub use crate::{RateLimit, RateLimitDecision, RateLimitStore, RateLimitStoreError};
    #[cfg(feature = "security")]
    pub use crate::{SecurityHeaders, TrustedProxies};
    #[cfg(feature = "sessions")]
    pub use crate::{Session, Sessions};
    #[cfg(feature = "sse")]
    pub use crate::{Sse, SseEvent};
    pub use http::{Method, StatusCode};
}
