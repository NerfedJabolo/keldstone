//! Safe, version-independent route introspection.

use http::Method;
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Serialize, Serializer};

use crate::error_contract::ErrorResponse;
use crate::manifest::{ManifestInputV3, ManifestResponse, ResponseKind, Schema};

/// Public classification for one registered route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteKind {
    /// Typed HTTP route.
    Typed,
    /// Raw HTTP route.
    Raw,
    /// Typed WebSocket route.
    WebSocket,
}

/// Streaming request-body format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StreamingFormat {
    /// Newline-delimited JSON.
    Ndjson,
}

/// Streaming request-body contract metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestStreamContractInfo {
    /// Input field/wire name.
    pub name: String,
    /// Stream format.
    pub format: StreamingFormat,
    /// Schema for one item.
    pub schema: Schema,
}

/// Typed WebSocket message contract metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketContractInfo {
    /// Client-to-server message schema.
    pub client_message: Schema,
    /// Server-to-client message schema.
    pub server_message: Schema,
    /// Declared subprotocols.
    pub subprotocols: Vec<String>,
    /// Optional message codec metadata for routes registered through the
    /// codec-aware WebSocket builder. The default JSON typed route leaves this
    /// unset so manifest output remains unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<WebSocketCodecInfo>,
}

/// Wire framing used by a typed WebSocket message codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WebSocketFrameKind {
    /// UTF-8 text frames.
    Text,
    /// Binary frames.
    Binary,
}

impl WebSocketFrameKind {
    /// Lowercase wire name used in manifests and AsyncAPI documents.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Binary => "binary",
        }
    }
}

impl std::fmt::Display for WebSocketFrameKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Message codec metadata exported for typed WebSocket routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketCodecInfo {
    /// Stable codec identifier, such as `json` or `messagepack`.
    pub name: String,
    /// Media type describing the encoded message payload.
    pub content_type: String,
    /// WebSocket frame kind carrying encoded messages.
    pub frame: WebSocketFrameKind,
    /// Maximum accepted encoded or decoded message size in bytes.
    pub max_message_bytes: usize,
}

/// Schema metadata for one route, independent of manifest version.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteContractInfo {
    /// Typed request input metadata.
    pub input: ManifestInputV3,
    /// Declared success response for HTTP routes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<ManifestResponse>,
    /// Response framing kind for HTTP routes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_kind: Option<ResponseKind>,
    /// Success response media type for HTTP routes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// Typed streaming request body, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_stream: Option<RequestStreamContractInfo>,
    /// WebSocket message contract, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub websocket: Option<WebSocketContractInfo>,
}

/// One route exposed by the application catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteDescriptor {
    /// HTTP method (WebSocket routes use logical `GET`).
    pub method: Method,
    /// Full route template.
    pub path: String,
    /// Optional route name.
    pub name: Option<String>,
    /// Optional operation id.
    pub operation_id: Option<String>,
    /// Optional short summary.
    pub summary: Option<String>,
    /// Optional longer description.
    pub description: Option<String>,
    /// Route tags.
    pub tags: Vec<String>,
    /// Route classification.
    pub kind: RouteKind,
    /// Whether the request body is streamed.
    pub request_streaming: bool,
    /// Schema metadata when contract lowering succeeded.
    pub contract: Option<RouteContractInfo>,
    /// Per-route schema lowering or validation error, if any.
    pub contract_error: Option<String>,
    /// Declared error responses, when an error contract was attached.
    pub errors: Vec<ErrorResponse>,
    /// Guard labels attached to this route.
    pub guards: Vec<String>,
    /// Layer labels attached to this route.
    pub layers: Vec<String>,
    /// Registration source location, when available.
    pub source: Option<String>,
    /// Whether the route is deprecated.
    pub deprecated: bool,
    /// Optional Sunset metadata.
    pub sunset: Option<String>,
}

impl Serialize for RouteDescriptor {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.serialize_with(serializer, &[])
    }
}

impl RouteDescriptor {
    fn serialize_with<S>(&self, serializer: S, middleware: &[String]) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let field_count = 6
            + usize::from(self.name.is_some())
            + usize::from(self.operation_id.is_some())
            + usize::from(self.summary.is_some())
            + usize::from(self.description.is_some())
            + usize::from(self.contract.is_some())
            + usize::from(self.contract_error.is_some())
            + usize::from(!self.errors.is_empty())
            + usize::from(!self.guards.is_empty())
            + usize::from(!self.layers.is_empty())
            + usize::from(!middleware.is_empty())
            + usize::from(self.source.is_some())
            + usize::from(self.deprecated)
            + usize::from(self.sunset.is_some());
        let mut state = serializer.serialize_struct("RouteDescriptor", field_count)?;
        state.serialize_field("method", self.method.as_str())?;
        state.serialize_field("path", &self.path)?;
        if let Some(name) = &self.name {
            state.serialize_field("name", name)?;
        }
        if let Some(operation_id) = &self.operation_id {
            state.serialize_field("operationId", operation_id)?;
        }
        if let Some(summary) = &self.summary {
            state.serialize_field("summary", summary)?;
        }
        if let Some(description) = &self.description {
            state.serialize_field("description", description)?;
        }
        state.serialize_field("tags", &self.tags)?;
        state.serialize_field("kind", &self.kind)?;
        state.serialize_field("requestStreaming", &self.request_streaming)?;
        if let Some(contract) = &self.contract {
            state.serialize_field("contract", contract)?;
        }
        if let Some(error) = &self.contract_error {
            state.serialize_field("contractError", error)?;
        }
        if !self.errors.is_empty() {
            state.serialize_field("errors", &self.errors)?;
        }
        if !self.guards.is_empty() {
            state.serialize_field("guards", &self.guards)?;
        }
        if !self.layers.is_empty() {
            state.serialize_field("layers", &self.layers)?;
        }
        if !middleware.is_empty() {
            state.serialize_field("middleware", middleware)?;
        }
        if let Some(source) = &self.source {
            state.serialize_field("source", source)?;
        }
        if self.deprecated {
            state.serialize_field("deprecated", &true)?;
        }
        if let Some(sunset) = &self.sunset {
            state.serialize_field("sunset", sunset)?;
        }
        state.end()
    }
}

/// Introspection snapshot for all routes registered in an application.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteCatalog {
    routes: Vec<RouteDescriptor>,
    middleware: Vec<(Method, String, Vec<String>)>,
}

impl RouteCatalog {
    pub(crate) fn new(
        routes: Vec<RouteDescriptor>,
        middleware: Vec<(Method, String, Vec<String>)>,
    ) -> Self {
        Self { routes, middleware }
    }

    /// Routes in deterministic path/method/kind order.
    pub fn routes(&self) -> &[RouteDescriptor] {
        &self.routes
    }

    /// Serialize as deterministic pretty JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        let mut json = serde_json::to_string_pretty(self)?;
        json.push('\n');
        Ok(json)
    }
}

impl Serialize for RouteCatalog {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        struct RouteWithMiddleware<'a> {
            route: &'a RouteDescriptor,
            middleware: &'a [String],
        }

        impl Serialize for RouteWithMiddleware<'_> {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                self.route.serialize_with(serializer, self.middleware)
            }
        }

        struct Routes<'a> {
            routes: &'a [RouteDescriptor],
            middleware: &'a [(Method, String, Vec<String>)],
        }

        impl Serialize for Routes<'_> {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: Serializer,
            {
                let mut sequence = serializer.serialize_seq(Some(self.routes.len()))?;
                for route in self.routes {
                    let middleware = self
                        .middleware
                        .iter()
                        .find_map(|(method, path, names)| {
                            (method == route.method && *path == route.path)
                                .then_some(names.as_slice())
                        })
                        .unwrap_or(&[]);
                    sequence.serialize_element(&RouteWithMiddleware { route, middleware })?;
                }
                sequence.end()
            }
        }

        let mut state = serializer.serialize_struct("RouteCatalog", 1)?;
        state.serialize_field(
            "routes",
            &Routes {
                routes: &self.routes,
                middleware: &self.middleware,
            },
        )?;
        state.end()
    }
}
