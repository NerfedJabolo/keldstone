//! Versioned, deterministic contract manifest export.
//!
//! Schema documents captured from schemars are lowered into a narrow,
//! client-facing schema model. Unsupported constructs fail manifest export
//! rather than being approximated.

use std::collections::BTreeSet;
use std::fmt;

use http::Method;
use keldstone_core::{
    BodyFormat, InputBound, InputConstraint, InputContract, InputField, JsonSchemaDocument,
    ResponseContract,
};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::catalog::{
    RequestStreamContractInfo, RouteContractInfo, StreamingFormat, WebSocketCodecInfo,
    WebSocketContractInfo,
};
use crate::contract::{InputContractV2, InputFieldV2};
use crate::error_contract::ErrorResponse;

/// Current manifest format version.
pub const MANIFEST_VERSION: u32 = 1;
/// Richer contract manifest format version.
pub const MANIFEST_VERSION_V2: u32 = 2;
/// Manifest format version with multipart file fields.
pub const MANIFEST_VERSION_V3: u32 = 3;
/// Manifest format version with explicit streaming response metadata.
pub const MANIFEST_VERSION_V4: u32 = 4;
/// Manifest format version with WebSocket and streaming-request metadata.
pub const MANIFEST_VERSION_V5: u32 = 5;
/// Manifest format version with declared error responses.
pub const MANIFEST_VERSION_V6: u32 = 6;

/// Explicit success-response kind for manifest v4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ResponseKind {
    /// Buffered JSON response.
    #[default]
    Json,
    /// Server-sent events.
    Sse,
    /// Newline-delimited JSON stream.
    Ndjson,
    /// Opaque byte stream.
    Bytes,
}

/// The client contract manifest for an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContractManifest {
    /// Manifest format version.
    pub version: u32,
    /// Contract routes sorted by path and method.
    pub routes: Vec<ManifestRoute>,
}

impl ContractManifest {
    /// Serialize the manifest as deterministic, pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        let mut json = serde_json::to_string_pretty(self)?;
        json.push('\n');
        Ok(json)
    }
}

/// The richer contract manifest, including constraints, headers, and cookies.
///
/// Version 1 remains the default for existing generated clients; this export
/// is additive metadata for newer consumers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContractManifestV2 {
    /// Manifest format version.
    pub version: u32,
    /// Contract routes sorted by path and method.
    pub routes: Vec<ManifestRouteV2>,
}

impl ContractManifestV2 {
    /// Serialize the manifest as deterministic, pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        let mut json = serde_json::to_string_pretty(self)?;
        json.push('\n');
        Ok(json)
    }
}

/// Manifest v3, adding multipart file fields to v2 input metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContractManifestV3 {
    /// Manifest format version.
    pub version: u32,
    /// Contract routes sorted by path and method.
    pub routes: Vec<ManifestRouteV3>,
}

impl ContractManifestV3 {
    /// Serialize the manifest as deterministic, pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        let mut json = serde_json::to_string_pretty(self)?;
        json.push('\n');
        Ok(json)
    }
}

/// Manifest v4, adding explicit response kind and media type.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContractManifestV4 {
    /// Manifest format version.
    pub version: u32,
    /// Contract routes sorted by path and method.
    pub routes: Vec<ManifestRouteV4>,
}

impl ContractManifestV4 {
    /// Serialize the manifest as deterministic, pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        let mut json = serde_json::to_string_pretty(self)?;
        json.push('\n');
        Ok(json)
    }
}

/// Transport kind for a manifest v5 route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteTransport {
    /// HTTP request/response route.
    Http,
    /// WebSocket handshake route.
    WebSocket,
}

/// Manifest v5, adding typed WebSocket and streaming-request metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContractManifestV5 {
    /// Manifest format version.
    pub version: u32,
    /// Contract routes sorted by path and method.
    pub routes: Vec<ManifestRouteV5>,
}

impl ContractManifestV5 {
    /// Serialize the manifest as deterministic, pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        let mut json = serde_json::to_string_pretty(self)?;
        json.push('\n');
        Ok(json)
    }
}

/// One contract route in manifest v5.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestRouteV5 {
    /// HTTP or WebSocket transport.
    pub kind: RouteTransport,
    /// Uppercase HTTP method; WebSocket routes use logical `GET`.
    pub method: String,
    /// Route pattern.
    pub path: String,
    /// Stable client method name.
    pub operation_id: String,
    /// Optional short summary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Optional longer description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Operation tags.
    pub tags: Vec<String>,
    /// Input/response/message metadata.
    #[serde(flatten)]
    pub contract: RouteContractInfo,
}

/// Manifest v6, adding typed error-response metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContractManifestV6 {
    /// Manifest format version.
    pub version: u32,
    /// Contract routes sorted by path and method.
    pub routes: Vec<ManifestRouteV6>,
}

impl ContractManifestV6 {
    /// Serialize the manifest as deterministic, pretty-printed JSON.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        let mut json = serde_json::to_string_pretty(self)?;
        json.push('\n');
        Ok(json)
    }
}

/// One contract route in manifest v6.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ManifestRouteV6 {
    /// Route fields from manifest v5.
    #[serde(flatten)]
    pub route: ManifestRouteV5,
    /// Declared error responses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<ErrorResponse>,
    /// Whether the operation is deprecated.
    #[serde(default, skip_serializing_if = "is_false")]
    pub deprecated: bool,
    /// Optional Sunset metadata for the operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sunset: Option<String>,
}

/// One schema-bearing contract route in manifest v4.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestRouteV4 {
    /// Uppercase HTTP method.
    pub method: String,
    /// Route pattern.
    pub path: String,
    /// Stable client method name.
    pub operation_id: String,
    /// Optional short summary.
    pub summary: Option<String>,
    /// Optional longer description.
    pub description: Option<String>,
    /// Operation tags.
    pub tags: Vec<String>,
    /// Typed input metadata.
    pub input: ManifestInputV3,
    /// Declared success response metadata.
    pub response: ManifestResponse,
    /// Response framing kind.
    pub response_kind: ResponseKind,
    /// Success response media type.
    pub media_type: String,
}

/// One schema-bearing contract route in manifest v3.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestRouteV3 {
    /// Uppercase HTTP method.
    pub method: String,
    /// Route pattern.
    pub path: String,
    /// Stable client method name.
    pub operation_id: String,
    /// Optional short summary.
    pub summary: Option<String>,
    /// Optional longer description.
    pub description: Option<String>,
    /// Operation tags.
    pub tags: Vec<String>,
    /// Typed input metadata.
    pub input: ManifestInputV3,
    /// Declared success response metadata.
    pub response: ManifestResponse,
}

/// Manifest v3 input metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ManifestInputV3 {
    /// Required path fields, sorted by name.
    pub path: Vec<ManifestFieldV2>,
    /// Query fields, sorted by name.
    pub query: Vec<ManifestFieldV2>,
    /// Header fields, sorted by name.
    pub headers: Vec<ManifestFieldV2>,
    /// Cookie fields, sorted by name.
    pub cookies: Vec<ManifestFieldV2>,
    /// The text body field, when the contract has one.
    pub body: Option<ManifestBodyV2>,
    /// Multipart file fields, sorted by name.
    pub files: Vec<ManifestFieldV2>,
}

/// One schema-bearing contract route in manifest v2.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestRouteV2 {
    /// Uppercase HTTP method.
    pub method: String,
    /// Route pattern.
    pub path: String,
    /// Stable client method name.
    pub operation_id: String,
    /// Optional short summary.
    pub summary: Option<String>,
    /// Optional longer description.
    pub description: Option<String>,
    /// Operation tags.
    pub tags: Vec<String>,
    /// Typed input metadata.
    pub input: ManifestInputV2,
    /// Declared success response metadata.
    pub response: ManifestResponse,
}

/// Manifest v2 input metadata.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ManifestInputV2 {
    /// Required path fields, sorted by name.
    pub path: Vec<ManifestFieldV2>,
    /// Query fields, sorted by name.
    pub query: Vec<ManifestFieldV2>,
    /// Header fields, sorted by name.
    pub headers: Vec<ManifestFieldV2>,
    /// Cookie fields, sorted by name.
    pub cookies: Vec<ManifestFieldV2>,
    /// The body field, when the contract has one.
    pub body: Option<ManifestBodyV2>,
}

/// One manifest v2 field with its runtime constraints.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ManifestFieldV2 {
    /// Wire field name.
    pub name: String,
    /// Whether the field may be omitted.
    pub optional: bool,
    /// Whether repeated values are collected.
    pub repeated: bool,
    /// Schema for one field value.
    pub schema: Schema,
    /// Runtime constraints in declaration order.
    pub constraints: Vec<ManifestConstraint>,
}

/// One runtime field constraint.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManifestConstraint {
    /// Minimum numeric value.
    Minimum {
        /// Constraint value.
        value: Value,
    },
    /// Maximum numeric value.
    Maximum {
        /// Constraint value.
        value: Value,
    },
    /// Minimum length.
    MinLength {
        /// Constraint value.
        value: usize,
    },
    /// Maximum length.
    MaxLength {
        /// Constraint value.
        value: usize,
    },
    /// Regular-expression pattern.
    Pattern {
        /// Constraint value.
        value: String,
    },
    /// Named format.
    Format {
        /// Constraint value.
        value: String,
    },
    /// Allowed values.
    In {
        /// Constraint values.
        values: Vec<String>,
    },
}

/// One schema-bearing contract route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestRoute {
    /// Uppercase HTTP method.
    pub method: String,
    /// Route pattern.
    pub path: String,
    /// Stable client method name.
    pub operation_id: String,
    /// Typed input metadata.
    pub input: ManifestInput,
    /// Declared success response metadata.
    pub response: ManifestResponse,
}

/// Manifest input metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManifestInput {
    /// Required path fields, sorted by name.
    pub path: Vec<ManifestField>,
    /// Query fields, sorted by name.
    pub query: Vec<ManifestField>,
    /// The body field, when the contract has one.
    pub body: Option<ManifestBody>,
}

/// One path or query field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManifestField {
    /// Field name.
    pub name: String,
    /// Whether the field may be omitted.
    pub optional: bool,
    /// Whether repeated query values are sent as an array.
    pub repeated: bool,
    /// Schema for one field value.
    pub schema: Schema,
}

/// The JSON body field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManifestBody {
    /// Contract field name.
    pub name: String,
    /// Schema for the complete JSON body.
    pub schema: Schema,
}

/// A version-2 body field with its serialization format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManifestBodyV2 {
    /// Contract field name.
    pub name: String,
    /// `json`, `urlencoded`, or `multipart`.
    pub format: String,
    /// Schema for the complete body or text-field object.
    pub schema: Schema,
}

/// The declared success response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ManifestResponse {
    /// Exact success status.
    pub status: u16,
    /// Success body schema, or `None` for a bodyless response.
    pub body: Option<Schema>,
}

/// The narrow schema model consumed by the TypeScript generator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schema {
    /// A JSON string.
    String,
    /// A JSON integer with a JavaScript-safe format.
    Integer {
        /// The integer format from the source schema.
        format: String,
    },
    /// A JSON number.
    Number,
    /// A JSON boolean.
    Boolean,
    /// A multipart upload value.
    File,
    /// JSON null.
    Null,
    /// A string enum.
    Enum {
        /// Allowed string values.
        values: Vec<String>,
    },
    /// A homogeneous array.
    Array {
        /// Item schema.
        items: Box<Schema>,
    },
    /// An object with known fields.
    Object {
        /// Fields sorted by name.
        fields: Vec<SchemaField>,
    },
    /// A string-keyed map.
    Map {
        /// Value schema.
        values: Box<Schema>,
    },
    /// A tagged union.
    Union {
        /// Variants in source order.
        variants: Vec<Schema>,
    },
    /// A nullable value.
    Nullable {
        /// The non-null schema.
        schema: Box<Schema>,
    },
}

/// One object field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SchemaField {
    /// Field name.
    pub name: String,
    /// Whether the field may be omitted.
    pub optional: bool,
    /// Field schema.
    pub schema: Schema,
}

/// A manifest export failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    message: String,
}

impl ManifestError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// The diagnostic message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ManifestError {}

#[derive(Debug, Clone)]
pub(crate) struct RouteContract {
    pub method: Method,
    pub path: String,
    pub operation_id: String,
    pub input: InputContract,
    pub input_v2: InputContractV2,
    pub body_format: BodyFormat,
    pub response: ResponseContract,
    pub response_kind: ResponseKind,
    pub request_stream: Option<RequestStreamContract>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    #[cfg(feature = "openapi")]
    pub security: Vec<keldstone_core::InputSecurity>,
    #[cfg(feature = "openapi")]
    pub explicit_security: Vec<crate::openapi::OpenApiSecurityRequirement>,
    pub errors: Vec<ErrorResponse>,
    pub deprecated: bool,
    pub sunset: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone)]
pub(crate) struct RequestStreamContract {
    pub name: String,
    pub format: StreamingFormat,
    pub schema: JsonSchemaDocument,
}

#[derive(Debug, Clone)]
pub(crate) struct WebSocketContract {
    pub path: String,
    pub operation_id: String,
    pub input: InputContract,
    pub input_v2: InputContractV2,
    pub client_message: JsonSchemaDocument,
    pub server_message: JsonSchemaDocument,
    pub subprotocols: Vec<String>,
    pub codec: Option<WebSocketCodecInfo>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub tags: Vec<String>,
    #[cfg(feature = "openapi")]
    pub security: Vec<keldstone_core::InputSecurity>,
    #[cfg(feature = "openapi")]
    pub explicit_security: Vec<crate::openapi::OpenApiSecurityRequirement>,
}

/// Validate a client operation id.
pub(crate) fn validate_operation_id(operation_id: &str) -> Result<(), String> {
    let mut chars = operation_id.chars();
    let Some(first) = chars.next() else {
        return Err("operation id must not be empty".to_owned());
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return Err(format!(
            "operation id `{operation_id}` must start with an ASCII letter or underscore"
        ));
    }
    if !chars.all(|character| character.is_ascii_alphanumeric() || character == '_') {
        return Err(format!(
            "operation id `{operation_id}` may contain only ASCII letters, digits, and underscores"
        ));
    }
    Ok(())
}

/// Derive a deterministic operation id from a method and path pattern.
pub(crate) fn auto_operation_id(method: &Method, path: &str) -> String {
    let method_lower = method.as_str().to_ascii_lowercase();
    let parts: Vec<String> = method_lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .enumerate()
        .map(|(index, part)| {
            if index == 0 {
                part.to_owned()
            } else {
                capitalize(part)
            }
        })
        .collect();

    let mut method_id = parts.join("");
    if method_id.is_empty() {
        method_id.push_str("call");
    }
    if !method_id.starts_with(|character: char| character.is_ascii_alphabetic()) {
        method_id.insert(0, 'm');
    }

    let mut suffix = String::new();
    if path != "/" {
        let path = path.strip_prefix('/').unwrap_or(path);
        for segment in path.split('/') {
            if segment.is_empty() {
                continue;
            }
            if segment.starts_with('{') && segment.ends_with('}') {
                let mut name = &segment[1..segment.len() - 1];
                if let Some(rest) = name.strip_prefix('*') {
                    name = rest;
                }
                suffix.push_str("By");
                for word in words(name) {
                    suffix.push_str(&capitalize(word));
                }
            } else {
                for word in words(segment) {
                    suffix.push_str(&capitalize(word));
                }
            }
        }
    }
    if suffix.is_empty() {
        suffix.push_str("Root");
    }

    format!("{method_id}{suffix}")
}

fn words(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => {
            let mut capitalized = first.to_ascii_uppercase().to_string();
            capitalized.push_str(chars.as_str());
            capitalized
        }
        None => String::new(),
    }
}

fn ensure_client_body_format(route: &RouteContract) -> Result<(), ManifestError> {
    if matches!(
        route.body_format,
        BodyFormat::Xml | BodyFormat::Yaml | BodyFormat::MessagePack
    ) {
        return Err(route_error(
            route,
            format!(
                "request body format `{}` is not supported by generated clients",
                route.body_format.as_str()
            ),
        ));
    }
    Ok(())
}

fn ensure_no_file_fields(route: &RouteContract) -> Result<(), ManifestError> {
    if route.input.files.is_empty() {
        return Ok(());
    }
    Err(route_error(
        route,
        "multipart file fields require manifest version 3",
    ))
}

/// Build the manifest for the supplied contract routes.
pub(crate) fn build_manifest(
    contracts: &[RouteContract],
) -> Result<ContractManifest, ManifestError> {
    let mut ordered: Vec<&RouteContract> = contracts
        .iter()
        .filter(|route| {
            route.method != Method::HEAD
                && route.method != Method::OPTIONS
                && route.response_kind == ResponseKind::Json
                && route.request_stream.is_none()
        })
        .collect();
    ordered.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.as_str().cmp(right.method.as_str()))
    });

    let mut operation_ids = BTreeSet::new();
    let mut routes = Vec::with_capacity(ordered.len());

    for route in ordered {
        validate_manifest_route(route, &mut operation_ids)?;
        ensure_no_file_fields(route)?;
        ensure_client_body_format(route)?;

        routes.push(ManifestRoute {
            method: route.method.as_str().to_owned(),
            path: route.path.clone(),
            operation_id: route.operation_id.clone(),
            input: build_input(route)?,
            response: build_response(route)?,
        });
    }

    Ok(ContractManifest {
        version: MANIFEST_VERSION,
        routes,
    })
}

pub(crate) fn build_manifest_v2(
    contracts: &[RouteContract],
) -> Result<ContractManifestV2, ManifestError> {
    let mut ordered: Vec<&RouteContract> = contracts
        .iter()
        .filter(|route| {
            route.method != Method::HEAD
                && route.method != Method::OPTIONS
                && route.response_kind == ResponseKind::Json
                && route.request_stream.is_none()
        })
        .collect();
    ordered.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.as_str().cmp(right.method.as_str()))
    });

    let mut operation_ids = BTreeSet::new();
    let mut routes = Vec::with_capacity(ordered.len());
    for route in ordered {
        validate_manifest_route(route, &mut operation_ids)?;
        ensure_no_file_fields(route)?;
        ensure_client_body_format(route)?;
        let base_input = build_input(route)?;
        let path = base_input
            .path
            .into_iter()
            .map(|field| {
                let constraints = constraints_for(&route.input_v2.path, &field.name);
                field_v2(route, field, constraints)
            })
            .collect::<Result<Vec<_>, ManifestError>>()?;
        let query = base_input
            .query
            .into_iter()
            .map(|field| {
                let constraints = constraints_for(&route.input_v2.query, &field.name);
                field_v2(route, field, constraints)
            })
            .collect::<Result<Vec<_>, ManifestError>>()?;
        let headers = build_auxiliary_fields_v2(route, "header", &route.input_v2.headers)?;
        let cookies = build_auxiliary_fields_v2(route, "cookie", &route.input_v2.cookies)?;

        let body = base_input.body.map(|body| ManifestBodyV2 {
            name: body.name,
            format: route.body_format.as_str().to_owned(),
            schema: body.schema,
        });
        if let Some(body) = &body {
            validate_form_body(route, route.body_format, &body.schema)?;
        }

        routes.push(ManifestRouteV2 {
            method: route.method.as_str().to_owned(),
            path: route.path.clone(),
            operation_id: route.operation_id.clone(),
            summary: route.summary.clone(),
            description: route.description.clone(),
            tags: route.tags.clone(),
            input: ManifestInputV2 {
                path,
                query,
                headers,
                cookies,
                body,
            },
            response: build_response(route)?,
        });
    }

    Ok(ContractManifestV2 {
        version: MANIFEST_VERSION_V2,
        routes,
    })
}

fn build_routes_v3(
    contracts: &[RouteContract],
) -> Result<Vec<(ManifestRouteV3, ResponseKind, String)>, ManifestError> {
    let mut ordered: Vec<&RouteContract> = contracts
        .iter()
        .filter(|route| {
            route.method != Method::HEAD
                && route.method != Method::OPTIONS
                && route.request_stream.is_none()
        })
        .collect();
    ordered.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.as_str().cmp(right.method.as_str()))
    });

    let mut operation_ids = BTreeSet::new();
    let mut routes = Vec::with_capacity(ordered.len());
    for route in ordered {
        validate_manifest_route(route, &mut operation_ids)?;
        ensure_client_body_format(route)?;
        if !route.input.files.is_empty() && route.body_format != BodyFormat::Multipart {
            return Err(route_error(
                route,
                "multipart file fields require a multipart body",
            ));
        }
        let base_input = build_input(route)?;
        let path = base_input
            .path
            .into_iter()
            .map(|field| {
                let constraints = constraints_for(&route.input_v2.path, &field.name);
                field_v2(route, field, constraints)
            })
            .collect::<Result<Vec<_>, ManifestError>>()?;
        let query = base_input
            .query
            .into_iter()
            .map(|field| {
                let constraints = constraints_for(&route.input_v2.query, &field.name);
                field_v2(route, field, constraints)
            })
            .collect::<Result<Vec<_>, ManifestError>>()?;
        let headers = build_auxiliary_fields_v2(route, "header", &route.input_v2.headers)?;
        let cookies = build_auxiliary_fields_v2(route, "cookie", &route.input_v2.cookies)?;

        let body = base_input.body.map(|body| ManifestBodyV2 {
            name: body.name,
            format: route.body_format.as_str().to_owned(),
            schema: body.schema,
        });
        if let Some(body) = &body {
            validate_form_body(route, route.body_format, &body.schema)?;
        }
        let mut names = BTreeSet::new();
        for field in path
            .iter()
            .chain(query.iter())
            .chain(headers.iter())
            .chain(cookies.iter())
        {
            if !names.insert(field.name.clone()) {
                return Err(route_error(
                    route,
                    format!("duplicate input field name `{}`", field.name),
                ));
            }
        }
        if let Some(body) = &body
            && !names.insert(body.name.clone())
        {
            return Err(route_error(
                route,
                format!("duplicate input field name `{}`", body.name),
            ));
        }
        let mut files = Vec::with_capacity(route.input.files.len());
        for file in &route.input.files {
            if !names.insert(file.name.clone()) {
                return Err(route_error(
                    route,
                    format!("duplicate input field name `{}`", file.name),
                ));
            }
            if let Some(body) = &body
                && body.format == "multipart"
                && let Schema::Object { fields } = &body.schema
                && fields.iter().any(|field| field.name == file.name)
            {
                return Err(route_error(
                    route,
                    format!("file field `{}` collides with a form body field", file.name),
                ));
            }
            files.push(ManifestFieldV2 {
                name: file.name.clone(),
                optional: file.optional,
                repeated: file.repeated,
                schema: Schema::File,
                constraints: Vec::new(),
            });
        }
        files.sort_by(|left, right| left.name.cmp(&right.name));

        routes.push((
            ManifestRouteV3 {
                method: route.method.as_str().to_owned(),
                path: route.path.clone(),
                operation_id: route.operation_id.clone(),
                summary: route.summary.clone(),
                description: route.description.clone(),
                tags: route.tags.clone(),
                input: ManifestInputV3 {
                    path,
                    query,
                    headers,
                    cookies,
                    body,
                    files,
                },
                response: build_response(route)?,
            },
            route.response_kind,
            route.response.media_type.to_owned(),
        ));
    }

    Ok(routes)
}

pub(crate) fn build_manifest_v3(
    contracts: &[RouteContract],
) -> Result<ContractManifestV3, ManifestError> {
    let routes = build_routes_v3(contracts)?
        .into_iter()
        .filter(|(_, kind, _)| *kind == ResponseKind::Json)
        .map(|(route, _, _)| route)
        .collect();
    Ok(ContractManifestV3 {
        version: MANIFEST_VERSION_V3,
        routes,
    })
}

pub(crate) fn build_manifest_v4(
    contracts: &[RouteContract],
) -> Result<ContractManifestV4, ManifestError> {
    let routes = build_routes_v3(contracts)?
        .into_iter()
        .map(|(route, response_kind, media_type)| ManifestRouteV4 {
            method: route.method,
            path: route.path,
            operation_id: route.operation_id,
            summary: route.summary,
            description: route.description,
            tags: route.tags,
            input: route.input,
            response: route.response,
            response_kind,
            media_type,
        })
        .collect();
    Ok(ContractManifestV4 {
        version: MANIFEST_VERSION_V4,
        routes,
    })
}

pub(crate) fn build_websocket_route_info(
    contract: &WebSocketContract,
) -> Result<RouteContractInfo, ManifestError> {
    let synthetic = RouteContract {
        method: Method::GET,
        path: contract.path.clone(),
        operation_id: contract.operation_id.clone(),
        input: contract.input.clone(),
        input_v2: contract.input_v2.clone(),
        body_format: BodyFormat::Json,
        response: ResponseContract {
            status: 200,
            body: None,
            media_type: "application/json",
        },
        response_kind: ResponseKind::Json,
        request_stream: None,
        summary: contract.summary.clone(),
        description: contract.description.clone(),
        tags: contract.tags.clone(),
        #[cfg(feature = "openapi")]
        security: contract.security.clone(),
        #[cfg(feature = "openapi")]
        explicit_security: contract.explicit_security.clone(),
        errors: Vec::new(),
        deprecated: false,
        sunset: None,
    };
    validate_route_shape(&synthetic)?;
    let input = build_input_v3(&synthetic)?;
    let client_message = lower_document(&contract.client_message)
        .map_err(|error| route_error(&synthetic, format!("client message: {error}")))?;
    let server_message = lower_document(&contract.server_message)
        .map_err(|error| route_error(&synthetic, format!("server message: {error}")))?;
    Ok(RouteContractInfo {
        input,
        response: None,
        response_kind: None,
        media_type: None,
        request_stream: None,
        websocket: Some(WebSocketContractInfo {
            client_message,
            server_message,
            subprotocols: contract.subprotocols.clone(),
            codec: contract.codec.clone(),
        }),
    })
}

pub(crate) fn build_manifest_v5(
    http_contracts: &[RouteContract],
    websocket_contracts: &[WebSocketContract],
) -> Result<ContractManifestV5, ManifestError> {
    let mut operation_ids = BTreeSet::new();
    let mut routes = Vec::new();
    for route in http_contracts
        .iter()
        .filter(|route| route.method != Method::HEAD && route.method != Method::OPTIONS)
    {
        validate_manifest_route(route, &mut operation_ids)?;
        routes.push(ManifestRouteV5 {
            kind: RouteTransport::Http,
            method: route.method.as_str().to_owned(),
            path: route.path.clone(),
            operation_id: route.operation_id.clone(),
            summary: route.summary.clone(),
            description: route.description.clone(),
            tags: route.tags.clone(),
            contract: build_http_route_info(route)?,
        });
    }
    for contract in websocket_contracts {
        if let Err(message) = validate_operation_id(&contract.operation_id) {
            return Err(ManifestError::new(format!(
                "GET {}: {message}",
                contract.path
            )));
        }
        if !operation_ids.insert(contract.operation_id.clone()) {
            return Err(ManifestError::new(format!(
                "GET {}: duplicate operation id `{}`",
                contract.path, contract.operation_id
            )));
        }
        routes.push(ManifestRouteV5 {
            kind: RouteTransport::WebSocket,
            method: "GET".to_owned(),
            path: contract.path.clone(),
            operation_id: contract.operation_id.clone(),
            summary: contract.summary.clone(),
            description: contract.description.clone(),
            tags: contract.tags.clone(),
            contract: build_websocket_route_info(contract)?,
        });
    }
    routes.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.cmp(&right.method))
    });
    Ok(ContractManifestV5 {
        version: MANIFEST_VERSION_V5,
        routes,
    })
}

pub(crate) fn build_manifest_v6(
    http_contracts: &[RouteContract],
    websocket_contracts: &[WebSocketContract],
) -> Result<ContractManifestV6, ManifestError> {
    let mut operation_ids = BTreeSet::new();
    let mut routes = Vec::new();
    for route in http_contracts
        .iter()
        .filter(|route| route.method != Method::HEAD && route.method != Method::OPTIONS)
    {
        validate_manifest_route(route, &mut operation_ids)?;
        routes.push(ManifestRouteV6 {
            route: ManifestRouteV5 {
                kind: RouteTransport::Http,
                method: route.method.as_str().to_owned(),
                path: route.path.clone(),
                operation_id: route.operation_id.clone(),
                summary: route.summary.clone(),
                description: route.description.clone(),
                tags: route.tags.clone(),
                contract: build_http_route_info(route)?,
            },
            errors: route.errors.clone(),
            deprecated: route.deprecated,
            sunset: route.sunset.clone(),
        });
    }
    for contract in websocket_contracts {
        if let Err(message) = validate_operation_id(&contract.operation_id) {
            return Err(ManifestError::new(format!(
                "GET {}: {message}",
                contract.path
            )));
        }
        if !operation_ids.insert(contract.operation_id.clone()) {
            return Err(ManifestError::new(format!(
                "GET {}: duplicate operation id `{}`",
                contract.path, contract.operation_id
            )));
        }
        routes.push(ManifestRouteV6 {
            route: ManifestRouteV5 {
                kind: RouteTransport::WebSocket,
                method: "GET".to_owned(),
                path: contract.path.clone(),
                operation_id: contract.operation_id.clone(),
                summary: contract.summary.clone(),
                description: contract.description.clone(),
                tags: contract.tags.clone(),
                contract: build_websocket_route_info(contract)?,
            },
            errors: Vec::new(),
            deprecated: false,
            sunset: None,
        });
    }
    routes.sort_by(|left, right| {
        left.route
            .path
            .cmp(&right.route.path)
            .then_with(|| left.route.method.cmp(&right.route.method))
    });
    Ok(ContractManifestV6 {
        version: MANIFEST_VERSION_V6,
        routes,
    })
}

fn validate_form_body(
    route: &RouteContract,
    format: BodyFormat,
    schema: &Schema,
) -> Result<(), ManifestError> {
    if format == BodyFormat::Json {
        return Ok(());
    }
    let Schema::Object { fields } = schema else {
        return Err(route_error(
            route,
            "form bodies must be flat JSON objects of scalar or repeated scalar fields",
        ));
    };
    for field in fields {
        if !is_form_scalar(&field.schema) {
            return Err(route_error(
                route,
                format!(
                    "form body field `{}` must be a scalar, enum, nullable scalar, or array of scalars",
                    field.name
                ),
            ));
        }
    }
    Ok(())
}

fn is_form_scalar(schema: &Schema) -> bool {
    match schema {
        Schema::String
        | Schema::Integer { .. }
        | Schema::Number
        | Schema::Boolean
        | Schema::Enum { .. }
        | Schema::Null => true,
        Schema::Nullable { schema } => is_form_scalar(schema),
        Schema::Array { items } => is_form_scalar(items),
        Schema::File | Schema::Object { .. } | Schema::Map { .. } | Schema::Union { .. } => false,
    }
}

fn validate_manifest_route(
    route: &RouteContract,
    operation_ids: &mut BTreeSet<String>,
) -> Result<(), ManifestError> {
    validate_route_shape(route)?;
    if !operation_ids.insert(route.operation_id.clone()) {
        return Err(route_error(
            route,
            format!("duplicate operation id `{}`", route.operation_id),
        ));
    }
    Ok(())
}

fn validate_route_shape(route: &RouteContract) -> Result<(), ManifestError> {
    if let Err(message) = validate_operation_id(&route.operation_id) {
        return Err(route_error(route, message));
    }
    if route.method == Method::GET && route.input.body.is_some() {
        return Err(route_error(
            route,
            "GET routes with a JSON body are not supported by the generated fetch client",
        ));
    }
    if route.method == Method::GET && route.request_stream.is_some() {
        return Err(route_error(
            route,
            "GET routes with a streaming request body are not supported by the generated client",
        ));
    }
    if !(200..300).contains(&route.response.status) {
        return Err(route_error(
            route,
            format!(
                "success status {} is not a 2xx status",
                route.response.status
            ),
        ));
    }
    Ok(())
}

pub(crate) fn build_http_route_info(
    route: &RouteContract,
) -> Result<RouteContractInfo, ManifestError> {
    validate_route_shape(route)?;
    let input = build_input_v3(route)?;
    let response = build_response(route)?;
    let request_stream = route
        .request_stream
        .as_ref()
        .map(|stream| {
            let schema = lower_document(&stream.schema)
                .map_err(|error| route_error(route, format!("request stream: {error}")))?;
            Ok::<_, ManifestError>(RequestStreamContractInfo {
                name: stream.name.clone(),
                format: stream.format,
                schema,
            })
        })
        .transpose()?;
    Ok(RouteContractInfo {
        input,
        response: Some(response),
        response_kind: Some(route.response_kind),
        media_type: Some(route.response.media_type.to_owned()),
        request_stream,
        websocket: None,
    })
}

fn build_input_v3(route: &RouteContract) -> Result<ManifestInputV3, ManifestError> {
    ensure_client_body_format(route)?;
    if !route.input.files.is_empty() && route.body_format != BodyFormat::Multipart {
        return Err(route_error(
            route,
            "multipart file fields require a multipart body",
        ));
    }
    let base_input = build_input(route)?;
    let path = base_input
        .path
        .into_iter()
        .map(|field| {
            let constraints = constraints_for(&route.input_v2.path, &field.name);
            field_v2(route, field, constraints)
        })
        .collect::<Result<Vec<_>, ManifestError>>()?;
    let query = base_input
        .query
        .into_iter()
        .map(|field| {
            let constraints = constraints_for(&route.input_v2.query, &field.name);
            field_v2(route, field, constraints)
        })
        .collect::<Result<Vec<_>, ManifestError>>()?;
    let headers = build_auxiliary_fields_v2(route, "header", &route.input_v2.headers)?;
    let cookies = build_auxiliary_fields_v2(route, "cookie", &route.input_v2.cookies)?;

    let body = base_input.body.map(|body| ManifestBodyV2 {
        name: body.name,
        format: route.body_format.as_str().to_owned(),
        schema: body.schema,
    });
    if let Some(body) = &body {
        validate_form_body(route, route.body_format, &body.schema)?;
    }
    let mut names = BTreeSet::new();
    for field in path
        .iter()
        .chain(query.iter())
        .chain(headers.iter())
        .chain(cookies.iter())
    {
        if !names.insert(field.name.clone()) {
            return Err(route_error(
                route,
                format!("duplicate input field name `{}`", field.name),
            ));
        }
    }
    if let Some(body) = &body
        && !names.insert(body.name.clone())
    {
        return Err(route_error(
            route,
            format!("duplicate input field name `{}`", body.name),
        ));
    }
    let mut files = Vec::with_capacity(route.input.files.len());
    for file in &route.input.files {
        if !names.insert(file.name.clone()) {
            return Err(route_error(
                route,
                format!("duplicate input field name `{}`", file.name),
            ));
        }
        if let Some(body) = &body
            && body.format == "multipart"
            && let Schema::Object { fields } = &body.schema
            && fields.iter().any(|field| field.name == file.name)
        {
            return Err(route_error(
                route,
                format!("file field `{}` collides with a form body field", file.name),
            ));
        }
        files.push(ManifestFieldV2 {
            name: file.name.clone(),
            optional: file.optional,
            repeated: file.repeated,
            schema: Schema::File,
            constraints: Vec::new(),
        });
    }
    files.sort_by(|left, right| left.name.cmp(&right.name));

    Ok(ManifestInputV3 {
        path,
        query,
        headers,
        cookies,
        body,
        files,
    })
}

fn constraints_for<'a>(fields: &'a [InputFieldV2], name: &str) -> &'a [InputConstraint] {
    fields
        .iter()
        .find(|field| field.field.name == name)
        .map(|field| field.constraints.as_slice())
        .unwrap_or(&[])
}

fn field_v2(
    route: &RouteContract,
    field: ManifestField,
    constraints: &[InputConstraint],
) -> Result<ManifestFieldV2, ManifestError> {
    let constraints = constraints
        .iter()
        .map(convert_constraint)
        .collect::<Result<Vec<_>, String>>()
        .map_err(|error| route_error(route, format!("field `{}`: {error}", field.name)))?;
    Ok(ManifestFieldV2 {
        name: field.name,
        optional: field.optional,
        repeated: field.repeated,
        schema: field.schema,
        constraints,
    })
}

fn build_auxiliary_fields_v2(
    route: &RouteContract,
    part: &str,
    fields: &[InputFieldV2],
) -> Result<Vec<ManifestFieldV2>, ManifestError> {
    let mut names = BTreeSet::new();
    let mut output = Vec::with_capacity(fields.len());
    for field in fields {
        if !names.insert(field.field.name.clone()) {
            return Err(route_error(
                route,
                format!("duplicate {part} field name `{}`", field.field.name),
            ));
        }
        let schema = lower_document(&field.field.schema).map_err(|error| {
            route_error(
                route,
                format!("{part} field `{}`: {error}", field.field.name),
            )
        })?;
        let schema = normalize_query_value(&field.field, schema).map_err(|error| {
            route_error(
                route,
                format!("{part} field `{}`: {error}", field.field.name),
            )
        })?;
        output.push(field_v2(
            route,
            ManifestField {
                name: field.field.name.clone(),
                optional: field.field.optional,
                repeated: field.field.repeated,
                schema,
            },
            &field.constraints,
        )?);
    }
    output.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(output)
}

fn convert_constraint(constraint: &InputConstraint) -> Result<ManifestConstraint, String> {
    Ok(match constraint {
        InputConstraint::Minimum(bound) => ManifestConstraint::Minimum {
            value: bound_value(*bound)?,
        },
        InputConstraint::Maximum(bound) => ManifestConstraint::Maximum {
            value: bound_value(*bound)?,
        },
        InputConstraint::MinLength(value) => ManifestConstraint::MinLength { value: *value },
        InputConstraint::MaxLength(value) => ManifestConstraint::MaxLength { value: *value },
        InputConstraint::Pattern(value) => ManifestConstraint::Pattern {
            value: value.clone(),
        },
        InputConstraint::Format(value) => ManifestConstraint::Format {
            value: value.clone(),
        },
        InputConstraint::In(values) => ManifestConstraint::In {
            values: values.clone(),
        },
    })
}

pub(crate) fn bound_value(bound: InputBound) -> Result<Value, String> {
    match bound {
        InputBound::Integer(value) => serde_json::Number::from_i128(value)
            .map(Value::Number)
            .ok_or_else(|| "integer constraint is outside the JSON number range".to_owned()),
        InputBound::Float(value) => serde_json::Number::from_f64(value)
            .map(Value::Number)
            .ok_or_else(|| "floating-point constraint must be finite".to_owned()),
    }
}

fn route_error(route: &RouteContract, message: impl Into<String>) -> ManifestError {
    ManifestError::new(format!(
        "{} {}: {}",
        route.method,
        route.path,
        message.into()
    ))
}

fn build_input(route: &RouteContract) -> Result<ManifestInput, ManifestError> {
    let mut names = BTreeSet::new();
    for field in route.input.path.iter().chain(route.input.query.iter()) {
        if !names.insert(field.name.clone()) {
            return Err(route_error(
                route,
                format!("duplicate input field name `{}`", field.name),
            ));
        }
    }
    if let Some(body) = &route.input.body
        && !names.insert(body.name.clone())
    {
        return Err(route_error(
            route,
            format!("duplicate input field name `{}`", body.name),
        ));
    }

    let mut path = Vec::with_capacity(route.input.path.len());
    for field in &route.input.path {
        if field.optional || field.repeated {
            return Err(route_error(
                route,
                format!("path field `{}` must be a required scalar", field.name),
            ));
        }
        let schema = lower_document(&field.schema)
            .map_err(|error| route_error(route, format!("path field `{}`: {error}", field.name)))?;
        if !is_scalar_value_schema(&schema) {
            return Err(route_error(
                route,
                format!(
                    "path field `{}` must be a scalar or string enum",
                    field.name
                ),
            ));
        }
        path.push(ManifestField {
            name: field.name.clone(),
            optional: false,
            repeated: false,
            schema,
        });
    }
    path.sort_by(|left, right| left.name.cmp(&right.name));

    let mut query = Vec::with_capacity(route.input.query.len());
    for field in &route.input.query {
        let schema = lower_document(&field.schema).map_err(|error| {
            route_error(route, format!("query field `{}`: {error}", field.name))
        })?;
        let schema = normalize_query_value(field, schema).map_err(|error| {
            route_error(route, format!("query field `{}`: {error}", field.name))
        })?;
        query.push(ManifestField {
            name: field.name.clone(),
            optional: field.optional,
            repeated: field.repeated,
            schema,
        });
    }
    query.sort_by(|left, right| left.name.cmp(&right.name));

    let body = match &route.input.body {
        Some(body) => {
            let schema = lower_document(&body.schema).map_err(|error| {
                route_error(route, format!("body field `{}`: {error}", body.name))
            })?;
            Some(ManifestBody {
                name: body.name.clone(),
                schema,
            })
        }
        None => None,
    };

    Ok(ManifestInput { path, query, body })
}

fn build_response(route: &RouteContract) -> Result<ManifestResponse, ManifestError> {
    let expected_media_type = match route.response_kind {
        ResponseKind::Json => "application/json",
        ResponseKind::Sse => "text/event-stream",
        ResponseKind::Ndjson => "application/x-ndjson",
        ResponseKind::Bytes => "application/octet-stream",
    };
    if route.response.media_type != expected_media_type {
        return Err(route_error(
            route,
            format!(
                "response media type `{}` does not match response kind (expected `{expected_media_type}`)",
                route.response.media_type,
            ),
        ));
    }
    let body = route
        .response
        .body
        .as_ref()
        .map(lower_document)
        .transpose()
        .map_err(|error| route_error(route, format!("response: {error}")))?;
    Ok(ManifestResponse {
        status: route.response.status,
        body,
    })
}

fn normalize_query_value(field: &InputField, mut schema: Schema) -> Result<Schema, String> {
    if field.optional
        && let Schema::Nullable { schema: inner } = schema
    {
        schema = *inner;
    }
    if field.repeated {
        match schema {
            Schema::Array { items } => schema = *items,
            _ => {
                return Err("repeated query fields must have an array schema".to_owned());
            }
        }
    }
    if matches!(schema, Schema::Nullable { .. }) {
        return Err(
            "nullable query values are not supported; express optionality with Option<T>"
                .to_owned(),
        );
    }
    if !is_scalar_value_schema(&schema) {
        return Err("query values must be scalars or string enums".to_owned());
    }
    Ok(schema)
}

fn is_scalar_value_schema(schema: &Schema) -> bool {
    matches!(
        schema,
        Schema::String
            | Schema::Integer { .. }
            | Schema::Number
            | Schema::Boolean
            | Schema::Enum { .. }
    )
}

fn lower_document(document: &JsonSchemaDocument) -> Result<Schema, String> {
    let root = document.as_value();
    let mut references = Vec::new();
    lower_node(root, root, &mut references)
}

const SUPPORTED_KEYWORDS: &[&str] = &[
    "$schema",
    "$id",
    "$defs",
    "definitions",
    "$comment",
    "title",
    "description",
    "default",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
    "$ref",
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "anyOf",
    "oneOf",
    "const",
    "enum",
    "format",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minLength",
    "maxLength",
    "pattern",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minProperties",
    "maxProperties",
    "contentEncoding",
    "contentMediaType",
];

const STRUCTURAL_KEYS: &[&str] = &[
    "$ref",
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "anyOf",
    "oneOf",
    "const",
    "enum",
    "format",
];

fn lower_node(node: &Value, root: &Value, references: &mut Vec<String>) -> Result<Schema, String> {
    let Some(object) = node.as_object() else {
        return Err("schemas of any value (boolean schemas) are not supported".to_owned());
    };

    if object.contains_key("patternProperties") || object.contains_key("propertyNames") {
        return Err(
            "map keys other than JSON strings are not supported in client contracts".to_owned(),
        );
    }
    for key in object.keys() {
        if !SUPPORTED_KEYWORDS.contains(&key.as_str()) {
            return Err(format!("unsupported schema keyword `{key}`"));
        }
    }

    if let Some(reference_value) = object.get("$ref") {
        ensure_structural_keys(object, "$ref", &["$ref"])?;
        let reference = reference_value
            .as_str()
            .ok_or_else(|| "`$ref` must be a string".to_owned())?;
        if references.iter().any(|existing| existing == reference) {
            return Err(format!(
                "recursive schema reference `{reference}` is not supported"
            ));
        }
        let target = resolve_reference(root, reference)?;
        references.push(reference.to_owned());
        let result = lower_node(target, root, references);
        references.pop();
        return result;
    }

    if object.contains_key("anyOf") {
        ensure_structural_keys(object, "anyOf", &["anyOf"])?;
        return lower_any_of(object, root, references);
    }
    if object.contains_key("oneOf") {
        ensure_structural_keys(object, "oneOf", &["oneOf"])?;
        return lower_one_of(object, root, references);
    }

    let Some(type_value) = object.get("type") else {
        return Err("schema has no supported `type`".to_owned());
    };
    let (type_name, nullable) = parse_type(type_value)?;
    let schema = lower_typed(object, type_name, root, references)?;
    if nullable {
        Ok(Schema::Nullable {
            schema: Box::new(schema),
        })
    } else {
        Ok(schema)
    }
}

fn ensure_structural_keys(
    object: &Map<String, Value>,
    form: &str,
    allowed: &[&str],
) -> Result<(), String> {
    for key in STRUCTURAL_KEYS {
        if object.contains_key(*key) && !allowed.contains(key) {
            return Err(format!("`{key}` is not supported alongside `{form}`"));
        }
    }
    Ok(())
}

fn lower_any_of(
    object: &Map<String, Value>,
    root: &Value,
    references: &mut Vec<String>,
) -> Result<Schema, String> {
    let variants = lower_variants(object, "anyOf", root, references)?;
    let null_count = variants
        .iter()
        .filter(|schema| matches!(schema, Schema::Null))
        .count();
    let non_null: Vec<Schema> = variants
        .into_iter()
        .filter(|schema| !matches!(schema, Schema::Null))
        .collect();

    if null_count == 1 && non_null.len() == 1 {
        Ok(Schema::Nullable {
            schema: Box::new(non_null.into_iter().next().expect("one variant")),
        })
    } else if null_count == 0 {
        Err("untagged unions (anyOf) are not supported; use a tagged enum".to_owned())
    } else {
        Err("`anyOf` is supported only as a nullable wrapper around one schema".to_owned())
    }
}

fn lower_one_of(
    object: &Map<String, Value>,
    root: &Value,
    references: &mut Vec<String>,
) -> Result<Schema, String> {
    let variants = lower_variants(object, "oneOf", root, references)?;
    let null_count = variants
        .iter()
        .filter(|schema| matches!(schema, Schema::Null))
        .count();
    let non_null: Vec<Schema> = variants
        .into_iter()
        .filter(|schema| !matches!(schema, Schema::Null))
        .collect();

    if null_count == 0 {
        Ok(Schema::Union { variants: non_null })
    } else if null_count == 1 && non_null.len() == 1 {
        Ok(Schema::Nullable {
            schema: Box::new(non_null.into_iter().next().expect("one variant")),
        })
    } else {
        Err("`oneOf` with null is supported only around one non-null variant".to_owned())
    }
}

fn lower_variants(
    object: &Map<String, Value>,
    key: &str,
    root: &Value,
    references: &mut Vec<String>,
) -> Result<Vec<Schema>, String> {
    let values = object
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("`{key}` must be an array"))?;
    if values.is_empty() {
        return Err(format!("`{key}` must not be empty"));
    }
    let mut variants = Vec::with_capacity(values.len());
    for value in values {
        variants.push(lower_node(value, root, references)?);
    }
    Ok(variants)
}

fn parse_type(value: &Value) -> Result<(&str, bool), String> {
    match value {
        Value::String(name) => Ok((name.as_str(), false)),
        Value::Array(items) => {
            let mut names = Vec::with_capacity(items.len());
            for item in items {
                names.push(
                    item.as_str()
                        .ok_or_else(|| "`type` array entries must be strings".to_owned())?,
                );
            }
            if names.is_empty() {
                return Err("`type` array must not be empty".to_owned());
            }
            let nullable = names.contains(&"null");
            let non_null: Vec<&str> = names
                .iter()
                .copied()
                .filter(|name| *name != "null")
                .collect();
            match non_null.as_slice() {
                [single] => Ok((*single, nullable)),
                [] if nullable => Ok(("null", false)),
                _ => Err(
                    "unions of JSON Schema types are not supported; use a tagged enum".to_owned(),
                ),
            }
        }
        _ => Err("`type` must be a string or an array of strings".to_owned()),
    }
}

fn lower_typed(
    object: &Map<String, Value>,
    type_name: &str,
    root: &Value,
    references: &mut Vec<String>,
) -> Result<Schema, String> {
    match type_name {
        "object" => lower_object(object, root, references),
        "array" => lower_array(object, root, references),
        "string" => lower_string(object),
        "integer" => lower_integer(object),
        "number" => {
            ensure_scalar_shape(object, type_name)?;
            ensure_no_literals(object, type_name)?;
            Ok(Schema::Number)
        }
        "boolean" => {
            ensure_scalar_shape(object, type_name)?;
            ensure_no_literals(object, type_name)?;
            Ok(Schema::Boolean)
        }
        "null" => {
            ensure_scalar_shape(object, type_name)?;
            ensure_no_literals(object, type_name)?;
            Ok(Schema::Null)
        }
        other => Err(format!("unsupported JSON Schema type `{other}`")),
    }
}

fn lower_object(
    object: &Map<String, Value>,
    root: &Value,
    references: &mut Vec<String>,
) -> Result<Schema, String> {
    if object.contains_key("items") {
        return Err("`items` is not supported on an object schema".to_owned());
    }
    if object.contains_key("enum") || object.contains_key("const") {
        return Err("`enum` and `const` object schemas are not supported".to_owned());
    }
    if object.contains_key("format") {
        return Err("`format` is not supported on an object schema".to_owned());
    }

    let empty = Map::new();
    let properties = match object.get("properties") {
        Some(value) => value
            .as_object()
            .ok_or_else(|| "`properties` must be an object".to_owned())?,
        None => &empty,
    };

    let mut required = BTreeSet::new();
    if let Some(value) = object.get("required") {
        let items = value
            .as_array()
            .ok_or_else(|| "`required` must be an array".to_owned())?;
        for item in items {
            let name = item
                .as_str()
                .ok_or_else(|| "`required` entries must be strings".to_owned())?;
            required.insert(name.to_owned());
        }
    }

    for name in &required {
        if !properties.contains_key(name) {
            return Err(format!("required property `{name}` has no property schema"));
        }
    }

    let additional = object.get("additionalProperties");

    if properties.is_empty() {
        match additional {
            None | Some(Value::Bool(false)) => {
                return Ok(Schema::Object { fields: Vec::new() });
            }
            Some(Value::Bool(true)) => {
                return Err(
                    "untyped additional properties are not supported; use a typed map or object schema"
                        .to_owned(),
                );
            }
            Some(schema @ Value::Object(_)) => {
                let values = lower_node(schema, root, references)?;
                return Ok(Schema::Map {
                    values: Box::new(values),
                });
            }
            Some(_) => {
                return Err("`additionalProperties` must be a boolean or schema".to_owned());
            }
        }
    }

    match additional {
        None | Some(Value::Bool(false)) => {}
        Some(Value::Bool(true)) => {
            return Err(
                "untyped additional properties are not supported; use a typed map or object schema"
                    .to_owned(),
            );
        }
        Some(Value::Object(_)) => {
            return Err(
                "objects with both named properties and an additional-properties schema are not supported"
                    .to_owned(),
            );
        }
        Some(_) => return Err("`additionalProperties` must be a boolean or schema".to_owned()),
    }

    let mut names: Vec<&String> = properties.keys().collect();
    names.sort();
    let mut fields = Vec::with_capacity(names.len());
    for name in names {
        let value = properties
            .get(name)
            .expect("property name came from the property map");
        fields.push(SchemaField {
            name: name.clone(),
            optional: !required.contains(name),
            schema: lower_node(value, root, references)?,
        });
    }
    Ok(Schema::Object { fields })
}

fn lower_array(
    object: &Map<String, Value>,
    root: &Value,
    references: &mut Vec<String>,
) -> Result<Schema, String> {
    ensure_not_object_keywords(object, "array")?;
    if object.contains_key("enum") || object.contains_key("const") {
        return Err("`enum` and `const` array schemas are not supported".to_owned());
    }
    if object.contains_key("format") {
        return Err("`format` is not supported on an array schema".to_owned());
    }
    let Some(items) = object.get("items") else {
        return Err("array schemas must declare `items`".to_owned());
    };
    if !items.is_object() {
        return Err("untyped array items are not supported".to_owned());
    }
    Ok(Schema::Array {
        items: Box::new(lower_node(items, root, references)?),
    })
}

fn lower_string(object: &Map<String, Value>) -> Result<Schema, String> {
    ensure_scalar_shape(object, "string")?;
    if object.contains_key("const") && object.contains_key("enum") {
        return Err("`const` and `enum` cannot both be used on a string schema".to_owned());
    }
    if let Some(constant) = object.get("const") {
        let text = constant
            .as_str()
            .ok_or_else(|| "only string literal constants are supported".to_owned())?;
        return Ok(Schema::Enum {
            values: vec![text.to_owned()],
        });
    }
    if let Some(values) = object.get("enum") {
        let values = values
            .as_array()
            .ok_or_else(|| "`enum` must be an array".to_owned())?;
        if values.is_empty() {
            return Err("`enum` must not be empty".to_owned());
        }
        let mut strings = Vec::new();
        let mut nullable = false;
        for value in values {
            match value {
                Value::String(text) => {
                    if !strings.iter().any(|existing| existing == text) {
                        strings.push(text.clone());
                    }
                }
                Value::Null => nullable = true,
                _ => {
                    return Err("string enum schemas may contain only strings or null".to_owned());
                }
            }
        }
        if strings.is_empty() {
            return Ok(Schema::Null);
        }
        let schema = Schema::Enum { values: strings };
        return if nullable {
            Ok(Schema::Nullable {
                schema: Box::new(schema),
            })
        } else {
            Ok(schema)
        };
    }
    Ok(Schema::String)
}

fn lower_integer(object: &Map<String, Value>) -> Result<Schema, String> {
    ensure_scalar_shape(object, "integer")?;
    ensure_no_literals(object, "integer")?;
    let format = object
        .get("format")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            "integer schemas must declare a JavaScript-safe format; larger values must be encoded as strings"
                .to_owned()
        })?;
    match format {
        "int8" | "uint8" | "int16" | "uint16" | "int32" | "uint32" | "int53" | "uint53" => {
            Ok(Schema::Integer {
                format: format.to_owned(),
            })
        }
        "int64" | "uint64" | "int" | "uint" => Err(format!(
            "integer format `{format}` is outside the JavaScript safe integer range; use a 32-bit or 53-bit integer format or encode the value as a string"
        )),
        other => Err(format!(
            "unsupported integer format `{other}`; use a 32-bit or 53-bit integer format or encode larger values as strings"
        )),
    }
}

fn ensure_scalar_shape(object: &Map<String, Value>, type_name: &str) -> Result<(), String> {
    if object.contains_key("properties")
        || object.contains_key("required")
        || object.contains_key("additionalProperties")
        || object.contains_key("items")
    {
        return Err(format!(
            "object/array keywords are not supported on a `{type_name}` schema"
        ));
    }
    Ok(())
}

fn ensure_not_object_keywords(object: &Map<String, Value>, type_name: &str) -> Result<(), String> {
    if object.contains_key("properties")
        || object.contains_key("required")
        || object.contains_key("additionalProperties")
    {
        return Err(format!(
            "object keywords are not supported on a `{type_name}` schema"
        ));
    }
    Ok(())
}

fn ensure_no_literals(object: &Map<String, Value>, type_name: &str) -> Result<(), String> {
    if object.contains_key("enum") || object.contains_key("const") {
        return Err(format!(
            "literal values are not supported for `{type_name}` schemas"
        ));
    }
    Ok(())
}

fn resolve_reference<'a>(root: &'a Value, reference: &str) -> Result<&'a Value, String> {
    let Some(fragment) = reference.strip_prefix('#') else {
        return Err(format!(
            "external schema reference `{reference}` is not supported"
        ));
    };
    if fragment.is_empty() {
        return Ok(root);
    }
    if !fragment.starts_with('/') {
        return Err(format!(
            "schema reference `{reference}` must be a local JSON Pointer"
        ));
    }

    let mut current = root;
    for raw in fragment[1..].split('/') {
        let part = raw.replace("~1", "/").replace("~0", "~");
        current = match current {
            Value::Object(map) => map
                .get(&part)
                .ok_or_else(|| format!("schema reference `{reference}` cannot be resolved"))?,
            Value::Array(items) => {
                let index: usize = part
                    .parse()
                    .map_err(|_| format!("schema reference `{reference}` has an invalid index"))?;
                items
                    .get(index)
                    .ok_or_else(|| format!("schema reference `{reference}` cannot be resolved"))?
            }
            _ => {
                return Err(format!("schema reference `{reference}` cannot be resolved"));
            }
        };
    }
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_ids_are_deterministic_and_readable() {
        assert_eq!(
            auto_operation_id(&Method::GET, "/users/{id}"),
            "getUsersById"
        );
        assert_eq!(auto_operation_id(&Method::GET, "/"), "getRoot");
        assert_eq!(auto_operation_id(&Method::POST, "/users"), "postUsers");
        assert_eq!(
            auto_operation_id(&Method::PATCH, "/orgs/{org_id}/users/{user_id}"),
            "patchOrgsByOrgIdUsersByUserId"
        );
        assert_eq!(
            auto_operation_id(&Method::from_bytes(b"M-SEARCH").unwrap(), "/x"),
            "mSearchX"
        );
    }

    #[test]
    fn operation_id_validation_is_ascii_identifier_only() {
        assert!(validate_operation_id("getUser").is_ok());
        assert!(validate_operation_id("_internal").is_ok());
        assert!(validate_operation_id("").is_err());
        assert!(validate_operation_id("get-user").is_err());
        assert!(validate_operation_id("1get").is_err());
        assert!(validate_operation_id("get user").is_err());
    }
}
