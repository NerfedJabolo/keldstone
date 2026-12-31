//! OpenAPI 3.1 export and a self-contained documentation page.
//!
//! Enable the `openapi` feature. The document is generated from the same
//! schema-bearing route contracts and v2 input metadata used by the client
//! manifest.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use http::StatusCode;
use http::header::{self, HeaderValue};
use keldstone_core::{
    BodyFormat, InputConstraint, InputPart, InputSecurity, InputSecurityScheme, JsonSchemaDocument,
};
use serde_json::{Map, Value, json};

use crate::contract::InputFieldV2;
use crate::manifest::{RouteContract, WebSocketContract, bound_value};
use crate::{RawCtx, RawHandler, Response};

/// Information for the OpenAPI `info` object.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenApiInfo {
    title: String,
    version: String,
    description: Option<String>,
    security_schemes: Vec<(String, OpenApiSecurityScheme)>,
}

impl OpenApiInfo {
    /// Create API information.
    pub fn new(title: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            version: version.into(),
            description: None,
            security_schemes: Vec::new(),
        }
    }

    /// Set the API description.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Define one named OpenAPI security scheme.
    pub fn security_scheme(
        mut self,
        name: impl Into<String>,
        scheme: OpenApiSecurityScheme,
    ) -> Self {
        self.security_schemes.push((name.into(), scheme));
        self
    }
}

/// Where an API key is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenApiApiKeyLocation {
    /// Request header.
    Header,
    /// Query parameter.
    Query,
    /// Cookie.
    Cookie,
}

/// An OpenAPI security scheme definition.
#[derive(Debug, Clone, PartialEq)]
pub enum OpenApiSecurityScheme {
    /// An HTTP authentication scheme.
    Http {
        /// HTTP authentication scheme.
        scheme: String,
        /// Optional bearer token format hint.
        bearer_format: Option<String>,
    },
    /// An API key in a header, query, or cookie.
    ApiKey {
        /// Parameter name.
        name: String,
        /// Parameter location.
        location: OpenApiApiKeyLocation,
    },
    /// OAuth2 flows using the OpenAPI flows object.
    OAuth2 {
        /// Raw OpenAPI OAuth2 `flows` object.
        flows: Value,
    },
    /// OpenID Connect discovery URL.
    OpenIdConnect {
        /// Discovery document URL.
        url: String,
    },
    /// Escape hatch for an application-provided scheme object.
    Raw(Value),
}

impl OpenApiSecurityScheme {
    /// Bearer token scheme.
    pub fn bearer() -> Self {
        Self::Http {
            scheme: "bearer".to_owned(),
            bearer_format: None,
        }
    }

    /// Basic authentication scheme.
    pub fn basic() -> Self {
        Self::Http {
            scheme: "basic".to_owned(),
            bearer_format: None,
        }
    }

    /// API key scheme.
    pub fn api_key(name: impl Into<String>, location: OpenApiApiKeyLocation) -> Self {
        Self::ApiKey {
            name: name.into(),
            location,
        }
    }

    /// OAuth2 scheme with an OpenAPI `flows` object.
    pub fn oauth2(flows: Value) -> Self {
        Self::OAuth2 { flows }
    }

    /// OpenID Connect scheme.
    pub fn openid_connect(url: impl Into<String>) -> Self {
        Self::OpenIdConnect { url: url.into() }
    }

    /// Raw OpenAPI scheme object.
    pub fn raw(value: Value) -> Self {
        Self::Raw(value)
    }

    fn to_value(&self) -> Value {
        match self {
            Self::Http {
                scheme,
                bearer_format,
            } => {
                let mut object = Map::new();
                object.insert("type".to_owned(), Value::String("http".to_owned()));
                object.insert("scheme".to_owned(), Value::String(scheme.clone()));
                if let Some(format) = bearer_format {
                    object.insert("bearerFormat".to_owned(), Value::String(format.clone()));
                }
                Value::Object(object)
            }
            Self::ApiKey { name, location } => json!({
                "type": "apiKey",
                "in": match location {
                    OpenApiApiKeyLocation::Header => "header",
                    OpenApiApiKeyLocation::Query => "query",
                    OpenApiApiKeyLocation::Cookie => "cookie",
                },
                "name": name,
            }),
            Self::OAuth2 { flows } => json!({"type": "oauth2", "flows": flows}),
            Self::OpenIdConnect { url } => {
                json!({"type": "openIdConnect", "openIdConnectUrl": url})
            }
            Self::Raw(value) => value.clone(),
        }
    }
}

/// One OpenAPI security requirement object.
///
/// Schemes inside one requirement are ANDed; separate requirements are ORed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenApiSecurityRequirement {
    schemes: BTreeMap<String, Vec<String>>,
}

impl OpenApiSecurityRequirement {
    /// Create an empty requirement.
    pub fn new() -> Self {
        Self::default()
    }

    /// Require a scheme with no scopes.
    pub fn scheme(mut self, name: impl Into<String>) -> Self {
        self.schemes.entry(name.into()).or_default();
        self
    }

    /// Require a scheme with scopes.
    pub fn scopes<I, S>(mut self, name: impl Into<String>, scopes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.schemes
            .insert(name.into(), scopes.into_iter().map(Into::into).collect());
        self
    }

    fn is_empty(&self) -> bool {
        self.schemes.is_empty()
    }

    fn to_value(&self) -> Value {
        Value::Object(
            self.schemes
                .iter()
                .map(|(name, scopes)| {
                    (
                        name.clone(),
                        Value::Array(scopes.iter().cloned().map(Value::String).collect()),
                    )
                })
                .collect(),
        )
    }
}

impl Default for OpenApiInfo {
    fn default() -> Self {
        Self::new("Keldstone API", "1.0.0")
    }
}

/// An OpenAPI export failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApiError {
    message: String,
}

impl OpenApiError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for OpenApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for OpenApiError {}

/// A generated OpenAPI 3.1 document.
#[derive(Debug, Clone)]
pub struct OpenApi {
    document: Value,
    json: String,
}

impl OpenApi {
    /// The OpenAPI document as JSON.
    pub fn document(&self) -> &Value {
        &self.document
    }

    /// The deterministic pretty-printed JSON document.
    pub fn to_json_pretty(&self) -> &str {
        &self.json
    }
}

impl<S> RawHandler<S> for OpenApi
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send + 'static>>;

    fn call(&self, _ctx: RawCtx<S>) -> Self::Future {
        let body = self.json.clone().into_bytes();
        Box::pin(async move {
            let mut response = Response::full(StatusCode::OK, body);
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            response
        })
    }
}

/// The default Scalar standalone bundle URL.
pub const SCALAR_SCRIPT_URL: &str = "https://cdn.jsdelivr.net/npm/@scalar/api-reference";
/// The default ReDoc standalone bundle URL.
pub const REDOC_SCRIPT_URL: &str =
    "https://cdn.jsdelivr.net/npm/redoc@2/bundles/redoc.standalone.js";
/// The default Swagger UI stylesheet URL.
pub const SWAGGER_UI_CSS_URL: &str =
    "https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui.css";
/// The default Swagger UI bundle URL.
pub const SWAGGER_UI_SCRIPT_URL: &str =
    "https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui-bundle.js";

/// The viewer used by [`OpenApiDocs`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OpenApiUi {
    /// The built-in self-contained viewer with no external assets.
    #[default]
    SelfContained,
    /// Scalar's standalone API reference script.
    Scalar {
        /// Script URL loaded by the page.
        script_url: String,
    },
    /// ReDoc's standalone bundle.
    Redoc {
        /// Script URL loaded by the page.
        script_url: String,
    },
    /// Swagger UI with its stylesheet and bundle.
    SwaggerUi {
        /// Stylesheet URL loaded by the page.
        css_url: String,
        /// Bundle URL loaded by the page.
        script_url: String,
    },
}

impl OpenApiUi {
    /// Use Scalar's default CDN script.
    pub fn scalar() -> Self {
        Self::Scalar {
            script_url: SCALAR_SCRIPT_URL.to_owned(),
        }
    }

    /// Use Scalar with a custom script URL.
    pub fn scalar_with_script(script_url: impl Into<String>) -> Self {
        Self::Scalar {
            script_url: script_url.into(),
        }
    }

    /// Use ReDoc's default CDN bundle.
    pub fn redoc() -> Self {
        Self::Redoc {
            script_url: REDOC_SCRIPT_URL.to_owned(),
        }
    }

    /// Use ReDoc with a custom script URL.
    pub fn redoc_with_script(script_url: impl Into<String>) -> Self {
        Self::Redoc {
            script_url: script_url.into(),
        }
    }

    /// Use Swagger UI's default CDN stylesheet and bundle.
    pub fn swagger_ui() -> Self {
        Self::SwaggerUi {
            css_url: SWAGGER_UI_CSS_URL.to_owned(),
            script_url: SWAGGER_UI_SCRIPT_URL.to_owned(),
        }
    }

    /// Use Swagger UI with custom stylesheet and bundle URLs.
    pub fn swagger_ui_with_assets(
        css_url: impl Into<String>,
        script_url: impl Into<String>,
    ) -> Self {
        Self::SwaggerUi {
            css_url: css_url.into(),
            script_url: script_url.into(),
        }
    }
}

/// A generated HTML viewer for an OpenAPI JSON URL.
///
/// The default is the self-contained viewer. Use [`OpenApiDocs::scalar`],
/// [`OpenApiDocs::redoc`], or [`OpenApiDocs::swagger_ui`] to load the
/// corresponding upstream UI bundle from a configurable URL. Presets that load
/// external assets require their asset origins in the application's
/// `SecurityHeaders` CSP (or a docs-only app/route policy).
#[derive(Debug, Clone)]
pub struct OpenApiDocs {
    json_url: String,
    ui: OpenApiUi,
    script_integrity: Option<String>,
    style_integrity: Option<String>,
    nonce: Option<String>,
}

impl OpenApiDocs {
    /// Create the self-contained docs page that fetches the given OpenAPI URL.
    pub fn new(json_url: impl Into<String>) -> Self {
        Self::with_ui(json_url, OpenApiUi::SelfContained)
    }

    /// Create a docs page with an explicit viewer preset and asset URLs.
    pub fn with_ui(json_url: impl Into<String>, ui: OpenApiUi) -> Self {
        Self {
            json_url: json_url.into(),
            ui,
            script_integrity: None,
            style_integrity: None,
            nonce: None,
        }
    }

    /// Add a Subresource Integrity value for the external script, if any.
    ///
    /// The generated tag includes `crossorigin="anonymous"` alongside the
    /// integrity value, as required by browsers. The viewer stylesheet, when
    /// present, uses [`Self::style_integrity`].
    pub fn script_integrity(mut self, integrity: impl Into<String>) -> Self {
        self.script_integrity = Some(integrity.into());
        self
    }

    /// Add a Subresource Integrity value for the external stylesheet, if any.
    pub fn style_integrity(mut self, integrity: impl Into<String>) -> Self {
        self.style_integrity = Some(integrity.into());
        self
    }

    /// Add a CSP nonce to generated script and style tags.
    ///
    /// The deployment must also include the matching `nonce-...` source in its
    /// CSP; this method only adds the HTML attributes.
    pub fn nonce(mut self, nonce: impl Into<String>) -> Self {
        self.nonce = Some(nonce.into());
        self
    }

    /// Create a docs page using Scalar with the default CDN script.
    pub fn scalar(json_url: impl Into<String>) -> Self {
        Self::with_ui(json_url, OpenApiUi::scalar())
    }

    /// Create a docs page using Scalar with a custom script URL.
    pub fn scalar_with_script(json_url: impl Into<String>, script_url: impl Into<String>) -> Self {
        Self::with_ui(json_url, OpenApiUi::scalar_with_script(script_url))
    }

    /// Create a docs page using ReDoc with the default CDN bundle.
    pub fn redoc(json_url: impl Into<String>) -> Self {
        Self::with_ui(json_url, OpenApiUi::redoc())
    }

    /// Create a docs page using ReDoc with a custom script URL.
    pub fn redoc_with_script(json_url: impl Into<String>, script_url: impl Into<String>) -> Self {
        Self::with_ui(json_url, OpenApiUi::redoc_with_script(script_url))
    }

    /// Create a docs page using Swagger UI with default CDN assets.
    pub fn swagger_ui(json_url: impl Into<String>) -> Self {
        Self::with_ui(json_url, OpenApiUi::swagger_ui())
    }

    /// Create a docs page using Swagger UI with custom asset URLs.
    pub fn swagger_ui_with_assets(
        json_url: impl Into<String>,
        css_url: impl Into<String>,
        script_url: impl Into<String>,
    ) -> Self {
        Self::with_ui(
            json_url,
            OpenApiUi::swagger_ui_with_assets(css_url, script_url),
        )
    }
}

impl Default for OpenApiDocs {
    fn default() -> Self {
        Self::new("/openapi.json")
    }
}

impl<S> RawHandler<S> for OpenApiDocs
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send + 'static>>;

    fn call(&self, _ctx: RawCtx<S>) -> Self::Future {
        let body = docs_html_for(
            &self.json_url,
            &self.ui,
            self.script_integrity.as_deref(),
            self.style_integrity.as_deref(),
            self.nonce.as_deref(),
        )
        .into_bytes();
        Box::pin(async move {
            let mut response = Response::full(StatusCode::OK, body);
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            response
        })
    }
}

pub(crate) fn build_openapi(
    contracts: &[RouteContract],
    websocket_contracts: &[WebSocketContract],
    info: OpenApiInfo,
) -> Result<OpenApi, OpenApiError> {
    let OpenApiInfo {
        title,
        version,
        description,
        security_schemes: explicit_schemes,
    } = info;
    let mut ordered: Vec<&RouteContract> = contracts
        .iter()
        .filter(|route| route.method != http::Method::HEAD && route.method != http::Method::OPTIONS)
        .collect();
    ordered.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.as_str().cmp(right.method.as_str()))
    });

    let mut operation_ids = BTreeSet::new();
    let mut paths = Map::new();
    let mut tags = BTreeSet::new();
    let mut security_schemes = Map::new();
    for (name, scheme) in explicit_schemes {
        if security_schemes
            .insert(name.clone(), scheme.to_value())
            .is_some()
        {
            return Err(OpenApiError::new(format!(
                "duplicate OpenAPI security scheme `{name}`"
            )));
        }
    }
    let mut registry = SchemaRegistry::new();

    for route in ordered {
        if !operation_ids.insert(route.operation_id.clone()) {
            return Err(OpenApiError::new(format!(
                "{} {}: duplicate operation id `{}`",
                route.method, route.path, route.operation_id
            )));
        }

        let mut operation = Map::new();
        operation.insert(
            "operationId".to_owned(),
            Value::String(route.operation_id.clone()),
        );
        if let Some(summary) = &route.summary {
            operation.insert("summary".to_owned(), Value::String(summary.clone()));
        }
        if let Some(description) = &route.description {
            operation.insert("description".to_owned(), Value::String(description.clone()));
        }
        if route.deprecated {
            operation.insert("deprecated".to_owned(), Value::Bool(true));
        }
        if let Some(sunset) = &route.sunset {
            operation.insert(
                "x-keldstone-sunset".to_owned(),
                Value::String(sunset.clone()),
            );
        }
        if !route.tags.is_empty() {
            tags.extend(route.tags.iter().cloned());
            operation.insert(
                "tags".to_owned(),
                Value::Array(route.tags.iter().cloned().map(Value::String).collect()),
            );
        }
        if !route.explicit_security.is_empty() {
            let mut requirements = Vec::new();
            for requirement in &route.explicit_security {
                if requirement.is_empty() {
                    return Err(OpenApiError::new(format!(
                        "{} {}: explicit security requirement must name at least one scheme",
                        route.method, route.path
                    )));
                }
                for name in requirement.schemes.keys() {
                    if !security_schemes.contains_key(name) {
                        return Err(OpenApiError::new(format!(
                            "{} {}: unknown security scheme `{name}`; define it with OpenApiInfo::security_scheme",
                            route.method, route.path
                        )));
                    }
                }
                requirements.push(requirement.to_value());
            }
            operation.insert("security".to_owned(), Value::Array(requirements));
        } else if !route.security.is_empty() {
            let mut required = Vec::new();
            let mut optional = Vec::new();
            for security in &route.security {
                let Some((name, definition)) = security_scheme(security) else {
                    continue;
                };
                if let Some(existing) = security_schemes.get(&name) {
                    if existing != &definition {
                        return Err(OpenApiError::new(format!(
                            "{} {}: inferred security scheme `{name}` conflicts with the explicit definition",
                            route.method, route.path
                        )));
                    }
                } else {
                    security_schemes.insert(name.clone(), definition);
                }
                if security.optional {
                    optional.push(name);
                } else {
                    required.push(name);
                }
            }
            let requirements = security_requirements(required, optional);
            if !requirements.is_empty() {
                operation.insert("security".to_owned(), Value::Array(requirements));
            }
        }

        let mut parameters = Vec::new();
        add_parameters(
            &mut registry,
            &mut parameters,
            &route.input_v2.path,
            "path",
            true,
        )?;
        add_parameters(
            &mut registry,
            &mut parameters,
            &route.input_v2.query,
            "query",
            false,
        )?;
        add_parameters(
            &mut registry,
            &mut parameters,
            &route.input_v2.headers,
            "header",
            false,
        )?;
        add_parameters(
            &mut registry,
            &mut parameters,
            &route.input_v2.cookies,
            "cookie",
            false,
        )?;
        if !parameters.is_empty() {
            operation.insert("parameters".to_owned(), Value::Array(parameters));
        }

        if !route.input.files.is_empty() && route.body_format != BodyFormat::Multipart {
            return Err(OpenApiError::new(format!(
                "{} {}: multipart file fields require a multipart body",
                route.method, route.path
            )));
        }
        if let Some(stream) = &route.request_stream {
            let schema = registry.schema(
                &stream.schema,
                &format!("{}_request_stream_item", route.operation_id),
            );
            operation.insert(
                "requestBody".to_owned(),
                json!({
                    "required": true,
                    "content": {
                        "application/x-ndjson": {"schema": schema}
                    },
                    "x-keldstone-stream": {"kind": "ndjson"}
                }),
            );
        } else if route.input.body.is_some() || !route.input.files.is_empty() {
            let text_schema =
                route.input.body.as_ref().map(|body| {
                    registry.schema(&body.schema, &format!("{}_body", route.operation_id))
                });
            let file_schema = if route.input.files.is_empty() {
                None
            } else {
                let mut properties = Map::new();
                let mut required = Vec::new();
                for file in &route.input.files {
                    let scalar = json!({"type": "string", "format": "binary"});
                    let schema = if file.repeated {
                        json!({"type": "array", "items": scalar})
                    } else {
                        scalar
                    };
                    properties.insert(file.name.clone(), schema);
                    if !file.optional {
                        required.push(Value::String(file.name.clone()));
                    }
                }
                Some(json!({
                    "type": "object",
                    "properties": properties,
                    "required": required
                }))
            };
            let schema = match (text_schema, file_schema) {
                (Some(text), Some(files)) => json!({"allOf": [text, files]}),
                (Some(text), None) => text,
                (None, Some(files)) => files,
                (None, None) => unreachable!("body or file fields are present"),
            };
            let mut content = Map::new();
            content.insert(
                route.body_format.media_type().to_owned(),
                json!({"schema": schema}),
            );
            operation.insert(
                "requestBody".to_owned(),
                json!({
                    "required": true,
                    "content": content
                }),
            );
        }

        let success_status = route.response.status.to_string();
        let mut success = Map::new();
        success.insert(
            "description".to_owned(),
            Value::String("Success".to_owned()),
        );
        if let Some(body) = &route.response.body {
            let schema = registry.schema(
                body,
                &format!("{}_response_{}", route.operation_id, success_status),
            );
            let mut content = Map::new();
            content.insert(
                route.response.media_type.to_owned(),
                json!({"schema": schema}),
            );
            success.insert("content".to_owned(), Value::Object(content));
        }
        match route.response_kind {
            crate::manifest::ResponseKind::Json => {}
            crate::manifest::ResponseKind::Sse => {
                success.insert("x-keldstone-stream".to_owned(), json!({"kind": "sse"}));
            }
            crate::manifest::ResponseKind::Ndjson => {
                success.insert("x-keldstone-stream".to_owned(), json!({"kind": "ndjson"}));
            }
            crate::manifest::ResponseKind::Bytes => {
                success.insert(
                    "content".to_owned(),
                    json!({
                        "application/octet-stream": {
                            "schema": {"type": "string", "format": "binary"}
                        }
                    }),
                );
                success.insert("x-keldstone-stream".to_owned(), json!({"kind": "bytes"}));
            }
        }
        let mut responses = Map::new();
        responses.insert(success_status, Value::Object(success));
        for error in &route.errors {
            let description = error.description.unwrap_or(error.title);
            responses.insert(
                error.status.to_string(),
                json!({
                    "description": description,
                    "x-keldstone-error-type": error.type_uri,
                    "content": {
                        "application/problem+json": {
                            "schema": {"$ref": "#/components/schemas/ProblemDetails"}
                        }
                    }
                }),
            );
        }
        responses.insert("400".to_owned(), problem_response("Validation error"));
        responses.insert("default".to_owned(), problem_response("Error response"));
        operation.insert("responses".to_owned(), Value::Object(responses));

        let path_item = paths
            .entry(route.path.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(path_item) = path_item.as_object_mut() {
            path_item.insert(
                route.method.as_str().to_ascii_lowercase(),
                Value::Object(operation),
            );
        }
    }

    for route in websocket_contracts {
        if !operation_ids.insert(route.operation_id.clone()) {
            return Err(OpenApiError::new(format!(
                "GET {}: duplicate operation id `{}`",
                route.path, route.operation_id
            )));
        }
        let mut operation = Map::new();
        operation.insert(
            "operationId".to_owned(),
            Value::String(route.operation_id.clone()),
        );
        if let Some(summary) = &route.summary {
            operation.insert("summary".to_owned(), Value::String(summary.clone()));
        }
        if let Some(description) = &route.description {
            operation.insert("description".to_owned(), Value::String(description.clone()));
        }
        if !route.tags.is_empty() {
            tags.extend(route.tags.iter().cloned());
            operation.insert(
                "tags".to_owned(),
                Value::Array(route.tags.iter().cloned().map(Value::String).collect()),
            );
        }
        if !route.explicit_security.is_empty() {
            let mut requirements = Vec::new();
            for requirement in &route.explicit_security {
                if requirement.is_empty() {
                    return Err(OpenApiError::new(format!(
                        "GET {}: explicit security requirement must name at least one scheme",
                        route.path
                    )));
                }
                for name in requirement.schemes.keys() {
                    if !security_schemes.contains_key(name) {
                        return Err(OpenApiError::new(format!(
                            "GET {}: unknown security scheme `{name}`",
                            route.path
                        )));
                    }
                }
                requirements.push(requirement.to_value());
            }
            operation.insert("security".to_owned(), Value::Array(requirements));
        } else if !route.security.is_empty() {
            let mut required = Vec::new();
            let mut optional = Vec::new();
            for security in &route.security {
                let Some((name, definition)) = security_scheme(security) else {
                    continue;
                };
                if let Some(existing) = security_schemes.get(&name) {
                    if existing != &definition {
                        return Err(OpenApiError::new(format!(
                            "GET {}: inferred security scheme `{name}` conflicts with explicit definition",
                            route.path
                        )));
                    }
                } else {
                    security_schemes.insert(name.clone(), definition);
                }
                if security.optional {
                    optional.push(name);
                } else {
                    required.push(name);
                }
            }
            let requirements = security_requirements(required, optional);
            if !requirements.is_empty() {
                operation.insert("security".to_owned(), Value::Array(requirements));
            }
        }
        let mut parameters = Vec::new();
        add_parameters(
            &mut registry,
            &mut parameters,
            &route.input_v2.path,
            "path",
            true,
        )?;
        add_parameters(
            &mut registry,
            &mut parameters,
            &route.input_v2.query,
            "query",
            false,
        )?;
        add_parameters(
            &mut registry,
            &mut parameters,
            &route.input_v2.headers,
            "header",
            false,
        )?;
        add_parameters(
            &mut registry,
            &mut parameters,
            &route.input_v2.cookies,
            "cookie",
            false,
        )?;
        if !parameters.is_empty() {
            operation.insert("parameters".to_owned(), Value::Array(parameters));
        }
        let client_message = registry.schema(
            &route.client_message,
            &format!("{}_client_message", route.operation_id),
        );
        let server_message = registry.schema(
            &route.server_message,
            &format!("{}_server_message", route.operation_id),
        );
        let mut websocket_extension = json!({
            "clientMessage": client_message,
            "serverMessage": server_message,
            "subprotocols": route.subprotocols,
        });
        if let Some(codec) = &route.codec {
            websocket_extension["codec"] = json!({
                "name": codec.name,
                "contentType": codec.content_type,
                "frame": codec.frame.as_str(),
                "maxMessageBytes": codec.max_message_bytes,
            });
        }
        operation.insert("x-keldstone-websocket".to_owned(), websocket_extension);
        operation.insert(
            "responses".to_owned(),
            json!({
                "101": {"description": "Switching Protocols"},
                "400": problem_response("Validation error"),
                "default": problem_response("Error response"),
            }),
        );
        let path_item = paths
            .entry(route.path.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(path_item) = path_item.as_object_mut() {
            path_item.insert("get".to_owned(), Value::Object(operation));
        }
    }

    let mut root = Map::new();
    root.insert("openapi".to_owned(), Value::String("3.1.0".to_owned()));
    let mut info_object = Map::new();
    info_object.insert("title".to_owned(), Value::String(title));
    info_object.insert("version".to_owned(), Value::String(version));
    if let Some(description) = description {
        info_object.insert("description".to_owned(), Value::String(description));
    }
    root.insert("info".to_owned(), Value::Object(info_object));
    if !tags.is_empty() {
        root.insert(
            "tags".to_owned(),
            Value::Array(tags.into_iter().map(|name| json!({"name": name})).collect()),
        );
    }
    root.insert("paths".to_owned(), Value::Object(paths));
    let schemas = registry.into_components();
    let mut components = Map::new();
    if !schemas.is_empty() {
        components.insert("schemas".to_owned(), Value::Object(schemas));
    }
    if !security_schemes.is_empty() {
        components.insert(
            "securitySchemes".to_owned(),
            Value::Object(security_schemes),
        );
    }
    if !components.is_empty() {
        root.insert("components".to_owned(), Value::Object(components));
    }

    let document = Value::Object(root);
    let mut json = serde_json::to_string_pretty(&document)
        .map_err(|error| OpenApiError::new(format!("failed to serialize OpenAPI: {error}")))?;
    json.push('\n');
    Ok(OpenApi { document, json })
}

fn add_parameters(
    registry: &mut SchemaRegistry,
    output: &mut Vec<Value>,
    fields: &[InputFieldV2],
    location: &str,
    path_required: bool,
) -> Result<(), OpenApiError> {
    for field in fields {
        let mut schema = registry.schema(
            &field.field.schema,
            &format!("{}_{}_{}", location, field.field.name, registry.counter),
        );
        apply_constraints(&mut schema, field).map_err(|error| {
            OpenApiError::new(format!("{location} field `{}`: {error}", field.field.name))
        })?;
        output.push(json!({
            "name": field.field.name,
            "in": location,
            "required": path_required || !field.field.optional,
            "schema": schema
        }));
    }
    Ok(())
}

fn problem_response(description: &str) -> Value {
    json!({
        "description": description,
        "content": {
            "application/problem+json": {
                "schema": {"$ref": "#/components/schemas/ProblemDetails"}
            }
        }
    })
}

fn security_scheme(security: &InputSecurity) -> Option<(String, Value)> {
    match &security.scheme {
        InputSecurityScheme::Bearer => Some((
            "bearerAuth".to_owned(),
            json!({"type": "http", "scheme": "bearer"}),
        )),
        InputSecurityScheme::Basic => Some((
            "basicAuth".to_owned(),
            json!({"type": "http", "scheme": "basic"}),
        )),
        InputSecurityScheme::ApiKey { part, name } => {
            let location = match part {
                InputPart::Header => "header",
                InputPart::Query => "query",
                InputPart::Cookie => "cookie",
                InputPart::Path => return None,
            };
            Some((
                format!("apiKey_{}_{}", location, sanitize_component(name)),
                json!({"type": "apiKey", "in": location, "name": name}),
            ))
        }
    }
}

fn security_requirements(required: Vec<String>, optional: Vec<String>) -> Vec<Value> {
    if required.is_empty() && optional.is_empty() {
        return Vec::new();
    }
    let mut objects = vec![Map::new()];
    for name in required {
        for object in &mut objects {
            object.insert(name.clone(), Value::Array(Vec::new()));
        }
    }
    for name in optional {
        let mut with_optional = objects.clone();
        for object in &mut with_optional {
            object.insert(name.clone(), Value::Array(Vec::new()));
        }
        objects.extend(with_optional);
    }
    objects.into_iter().map(Value::Object).collect()
}

struct SchemaRegistry {
    components: Map<String, Value>,
    counter: usize,
}

impl SchemaRegistry {
    fn new() -> Self {
        let mut components = Map::new();
        components.insert(
            "ProblemDetails".to_owned(),
            json!({
                "type": "object",
                "properties": {
                    "type": {"type": "string"},
                    "title": {"type": "string"},
                    "status": {"type": "integer"},
                    "detail": {"type": "string"},
                    "errors": {
                        "type": "array",
                        "items": {"$ref": "#/components/schemas/ValidationIssue"}
                    }
                },
                "required": ["title", "status"]
            }),
        );
        components.insert(
            "ValidationIssue".to_owned(),
            json!({
                "type": "object",
                "properties": {
                    "pointer": {"type": "string"},
                    "code": {"type": "string"},
                    "message": {"type": "string"}
                },
                "required": ["pointer", "code", "message"]
            }),
        );
        Self {
            components,
            counter: 0,
        }
    }

    fn into_components(self) -> Map<String, Value> {
        self.components
    }

    fn schema(&mut self, document: &JsonSchemaDocument, hint: &str) -> Value {
        let mut root = document.as_value().clone();
        let mut defs = Map::new();
        if let Some(object) = root.as_object_mut() {
            object.remove("$schema");
            object.remove("$id");
            for key in ["$defs", "definitions"] {
                if let Some(Value::Object(definitions)) = object.remove(key) {
                    defs.extend(definitions);
                }
            }
        }
        if defs.is_empty() {
            return root;
        }

        self.counter += 1;
        let prefix = format!("schema_{}_{}", self.counter, sanitize_component(hint));
        let mapping = defs
            .keys()
            .map(|name| {
                (
                    name.clone(),
                    format!("{prefix}_{}", sanitize_component(name)),
                )
            })
            .collect::<HashMap<_, _>>();
        for (name, mut definition) in defs {
            rewrite_refs(&mut definition, &mapping);
            if let Some(component_name) = mapping.get(&name) {
                self.components.insert(component_name.clone(), definition);
            }
        }
        rewrite_refs(&mut root, &mapping);
        root
    }
}

fn apply_constraints(schema: &mut Value, field: &InputFieldV2) -> Result<(), String> {
    if field.constraints.is_empty() {
        return Ok(());
    }
    let repeated = field.field.repeated;
    for constraint in &field.constraints {
        let (key, value) = match constraint {
            InputConstraint::MinLength(value) if repeated => ("minItems", Value::from(*value)),
            InputConstraint::MaxLength(value) if repeated => ("maxItems", Value::from(*value)),
            InputConstraint::MinLength(value) => ("minLength", Value::from(*value)),
            InputConstraint::MaxLength(value) => ("maxLength", Value::from(*value)),
            _ => continue,
        };
        if let Some(object) = schema.as_object_mut() {
            object.insert(key.to_owned(), value);
        }
    }

    let scalar_constraints = field.constraints.iter().any(|constraint| {
        matches!(
            constraint,
            InputConstraint::Minimum(_)
                | InputConstraint::Maximum(_)
                | InputConstraint::Pattern(_)
                | InputConstraint::Format(_)
                | InputConstraint::In(_)
        )
    });
    if !scalar_constraints {
        return Ok(());
    }

    let target = if repeated {
        schema
            .get_mut("items")
            .ok_or_else(|| "repeated field schema has no items".to_owned())?
    } else {
        schema
    };
    let Some(object) = target.as_object_mut() else {
        return Err("field schema is not an object".to_owned());
    };
    let mut enumeration = None;
    for constraint in &field.constraints {
        match constraint {
            InputConstraint::Minimum(bound) => {
                object.insert("minimum".to_owned(), bound_value(*bound)?);
            }
            InputConstraint::Maximum(bound) => {
                object.insert("maximum".to_owned(), bound_value(*bound)?);
            }
            InputConstraint::Pattern(pattern) => {
                object.insert("pattern".to_owned(), Value::String(pattern.clone()));
            }
            InputConstraint::Format(format) => {
                object.insert("format".to_owned(), Value::String(format.clone()));
            }
            InputConstraint::In(values) => {
                enumeration = Some(values.clone());
            }
            InputConstraint::MinLength(_) | InputConstraint::MaxLength(_) => {}
        }
    }
    if let Some(values) = enumeration {
        let mut values = values.into_iter().map(Value::String).collect::<Vec<_>>();
        if !repeated && field.field.optional {
            values.push(Value::Null);
        }
        object.insert("enum".to_owned(), Value::Array(values));
    }
    Ok(())
}

fn rewrite_refs(value: &mut Value, mapping: &HashMap<String, String>) {
    match value {
        Value::Object(object) => {
            if let Some(Value::String(reference)) = object.get("$ref").cloned() {
                let name = reference
                    .strip_prefix("#/$defs/")
                    .or_else(|| reference.strip_prefix("#/definitions/"));
                if let Some(name) = name
                    && let Some(replacement) = mapping.get(name)
                {
                    object.insert(
                        "$ref".to_owned(),
                        Value::String(format!("#/components/schemas/{replacement}")),
                    );
                }
            }
            for child in object.values_mut() {
                rewrite_refs(child, mapping);
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_refs(item, mapping);
            }
        }
        _ => {}
    }
}

fn sanitize_component(value: &str) -> String {
    let sanitized = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    if sanitized.is_empty() {
        "schema".to_owned()
    } else {
        sanitized
    }
}

fn docs_html_for(
    json_url: &str,
    ui: &OpenApiUi,
    script_integrity: Option<&str>,
    style_integrity: Option<&str>,
    nonce: Option<&str>,
) -> String {
    let nonce = nonce_attr(nonce);
    let script_sri = integrity_attr(script_integrity);
    let style_sri = integrity_attr(style_integrity);
    match ui {
        OpenApiUi::SelfContained => docs_html(json_url, &nonce),
        OpenApiUi::Scalar { script_url } => format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>API docs</title></head><body>\
<script id=\"api-reference\" data-url=\"{}\"{}></script>\
<script src=\"{}\"{}{}></script>\
</body></html>",
            html_escape(json_url),
            nonce,
            html_escape(script_url),
            script_sri,
            nonce,
        ),
        OpenApiUi::Redoc { script_url } => format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>API docs</title></head><body>\
<redoc spec-url=\"{}\"></redoc>\
<script src=\"{}\"{}{}></script>\
</body></html>",
            html_escape(json_url),
            html_escape(script_url),
            script_sri,
            nonce,
        ),
        OpenApiUi::SwaggerUi {
            css_url,
            script_url,
        } => format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>API docs</title>\
<link rel=\"stylesheet\" href=\"{}\"{}></head><body>\
<div id=\"swagger-ui\"></div>\
<script src=\"{}\"{}{}></script>\
<script{}>window.ui = SwaggerUIBundle({{ url: {}, dom_id: \"#swagger-ui\" }});</script>\
</body></html>",
            html_escape(css_url),
            style_sri,
            html_escape(script_url),
            script_sri,
            nonce,
            nonce,
            js_string(json_url),
        ),
    }
}

fn integrity_attr(integrity: Option<&str>) -> String {
    integrity
        .map(|integrity| {
            format!(
                " integrity=\"{}\" crossorigin=\"anonymous\"",
                html_escape(integrity)
            )
        })
        .unwrap_or_default()
}

fn nonce_attr(nonce: Option<&str>) -> String {
    nonce
        .map(|nonce| format!(" nonce=\"{}\"", html_escape(nonce)))
        .unwrap_or_default()
}

fn html_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn js_string(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"/openapi.json\"".to_owned())
        .replace('<', "\\u003c")
}

fn docs_html(json_url: &str, nonce: &str) -> String {
    let url = serde_json::to_string(json_url)
        .unwrap_or_else(|_| "\"/openapi.json\"".to_owned())
        .replace('<', "\\u003c");
    let mut html = String::from(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>API docs</title><style__KELDSTONE_NONCE__>\
body{font-family:system-ui,sans-serif;margin:0;background:#f7f8fa;color:#17202a}\
main{max-width:1000px;margin:0 auto;padding:2rem 1rem}h1{margin:0 0 .25rem}\
#meta{color:#566573;margin-top:0}section{background:#fff;border:1px solid #d5dbdb;\
border-radius:8px;padding:1rem;margin:1rem 0}section h2{font-size:1rem;margin:0 0 .5rem}\
.method{display:inline-block;min-width:4rem;text-align:center;border-radius:4px;\
padding:.15rem .4rem;margin-right:.5rem;color:#fff;font-size:.8rem;text-transform:uppercase}\
.get{background:#2471a3}.post{background:#1e8449}.put{background:#b9770e}\
.patch{background:#7d3c98}.delete{background:#a93226}.head,.options,.trace{background:#566573}\
.meta{color:#566573;font-size:.9rem}details{margin:.5rem 0}pre{overflow:auto;\
background:#f4f6f7;padding:.75rem;border-radius:4px;font-size:.8rem}\
</style></head><body><main><h1 id=\"title\">API docs</h1>\
<p id=\"meta\">Loading OpenAPI document…</p><div id=\"operations\"></div></main><script__KELDSTONE_NONCE__>\n\
const specUrl = ",
    );
    html = html.replace("__KELDSTONE_NONCE__", nonce);
    html.push_str(&url);
    html.push_str(
        ";\n\
const operations = document.getElementById('operations');\n\
const methods = ['get','post','put','patch','delete','head','options','trace'];\n\
function el(tag, text, className) {\n\
  const node = document.createElement(tag);\n\
  if (text !== undefined) node.textContent = text;\n\
  if (className) node.className = className;\n\
  return node;\n\
}\n\
fetch(specUrl).then(response => {\n\
  if (!response.ok) throw new Error('HTTP ' + response.status);\n\
  return response.json();\n\
}).then(doc => {\n\
  const info = doc.info || {};\n\
  document.getElementById('title').textContent = info.title || 'API docs';\n\
  document.getElementById('meta').textContent = [info.version, info.description]\n\
    .filter(Boolean).join(' — ');\n\
  for (const [path, item] of Object.entries(doc.paths || {})) {\n\
    for (const method of methods) {\n\
      const operation = item[method];\n\
      if (!operation) continue;\n\
      const section = el('section');\n\
      const heading = el('h2');\n\
      heading.appendChild(el('span', method, 'method ' + method));\n\
      heading.appendChild(document.createTextNode(' ' + path));\n\
      section.appendChild(heading);\n\
      if (operation.summary) section.appendChild(el('p', operation.summary));\n\
      if (operation.description) section.appendChild(el('p', operation.description, 'meta'));\n\
      const security = (operation.security || [])\n\
        .map(requirement => Object.keys(requirement).join(' & ') || 'none')\n\
        .join(' | ');\n\
      const metadata = [operation.operationId ? 'operationId: ' + operation.operationId : null,\n\
        (operation.tags || []).length ? 'tags: ' + operation.tags.join(', ') : null,\n\
        security ? 'security: ' + security : null]\n\
        .filter(Boolean).join(' · ');\n\
      if (metadata) section.appendChild(el('p', metadata, 'meta'));\n\
      const parameters = operation.parameters || [];\n\
      if (parameters.length) {\n\
        const details = el('details'); details.open = true;\n\
        details.appendChild(el('summary', 'Parameters (' + parameters.length + ')'));\n\
        const list = el('ul');\n\
        for (const parameter of parameters) {\n\
          const flags = [parameter.in, parameter.required ? 'required' : 'optional'].join(', ');\n\
          list.appendChild(el('li', parameter.name + ' (' + flags + ')'));\n\
        }\n\
        details.appendChild(list); section.appendChild(details);\n\
      }\n\
      const responses = operation.responses || {};\n\
      const details = el('details'); details.open = true;\n\
      details.appendChild(el('summary', 'Responses'));\n\
      const list = el('ul');\n\
      for (const [status, response] of Object.entries(responses)) {\n\
        list.appendChild(el('li', status + ': ' + (response.description || 'response')));\n\
      }\n\
      details.appendChild(list); section.appendChild(details);\n\
      operations.appendChild(section);\n\
    }\n\
  }\n\
}).catch(error => {\n\
  document.getElementById('meta').textContent = 'Failed to load OpenAPI document: ' + error;\n\
});\n\
</script></body></html>",
    );
    html
}
