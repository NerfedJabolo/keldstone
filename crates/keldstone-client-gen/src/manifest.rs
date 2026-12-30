//! Keldstone contract manifest v6 parsing.

use serde::Deserialize;
use serde_json::Value;

use crate::ir::{BodySpec, ClientSpec, ErrorSpec, InputField, Operation, Schema, SchemaField};
use crate::{ClientGenError, InputKind, SUPPORTED_MANIFEST_VERSION_V6};

#[derive(Debug, Deserialize)]
struct ManifestFile {
    version: u32,
    routes: Vec<ManifestRoute>,
}

fn default_http_kind() -> String {
    "http".to_owned()
}

fn default_json_kind() -> String {
    "json".to_owned()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestRoute {
    #[serde(default = "default_http_kind")]
    kind: String,
    method: String,
    path: String,
    operation_id: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    input: ManifestInput,
    #[serde(default)]
    response: Option<ManifestResponse>,
    #[serde(default = "default_json_kind")]
    response_kind: String,
    #[serde(default)]
    media_type: Option<String>,
    #[serde(default)]
    request_stream: Option<Value>,
    #[serde(default)]
    websocket: Option<Value>,
    #[serde(default)]
    errors: Vec<ManifestError>,
    #[serde(default)]
    deprecated: bool,
    #[serde(default)]
    sunset: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ManifestInput {
    #[serde(default)]
    path: Vec<ManifestField>,
    #[serde(default)]
    query: Vec<ManifestField>,
    #[serde(default)]
    headers: Vec<ManifestField>,
    #[serde(default)]
    cookies: Vec<ManifestField>,
    #[serde(default)]
    body: Option<ManifestBody>,
    #[serde(default)]
    files: Vec<ManifestField>,
}

#[derive(Debug, Deserialize)]
struct ManifestField {
    name: String,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    repeated: bool,
    schema: ManifestSchema,
}

#[derive(Debug, Deserialize)]
struct ManifestBody {
    name: String,
    #[serde(default = "default_json_kind")]
    format: String,
    schema: ManifestSchema,
}

#[derive(Debug, Deserialize)]
struct ManifestResponse {
    status: u16,
    #[serde(default)]
    body: Option<ManifestSchema>,
}

#[derive(Debug, Deserialize)]
struct ManifestError {
    status: u16,
    #[serde(rename = "type", default)]
    type_uri: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ManifestSchema {
    String,
    Integer { format: String },
    Number,
    Boolean,
    File,
    Null,
    Enum { values: Vec<String> },
    Array { items: Box<ManifestSchema> },
    Object { fields: Vec<ManifestSchemaField> },
    Map { values: Box<ManifestSchema> },
    Union { variants: Vec<ManifestSchema> },
    Nullable { schema: Box<ManifestSchema> },
}

#[derive(Debug, Deserialize)]
struct ManifestSchemaField {
    name: String,
    #[serde(default)]
    optional: bool,
    schema: ManifestSchema,
}

pub(crate) fn parse(value: &Value, skip_unsupported: bool) -> Result<ClientSpec, ClientGenError> {
    let document = serde_json::from_value::<ManifestFile>(value.clone())
        .map_err(|error| ClientGenError::new(format!("invalid contract manifest: {error}")))?;
    if document.version != SUPPORTED_MANIFEST_VERSION_V6 {
        return Err(ClientGenError::new(format!(
            "unsupported manifest version {}; expected {SUPPORTED_MANIFEST_VERSION_V6}",
            document.version
        )));
    }
    let mut operations = Vec::with_capacity(document.routes.len());
    let mut skipped_operation_count = 0;
    for route in document.routes {
        match convert_route(route) {
            Ok(operation) => operations.push(operation),
            Err(error) if skip_unsupported && error.is_unsupported() => {
                skipped_operation_count += 1;
            }
            Err(error) => return Err(error),
        }
    }
    operations.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.cmp(&right.method))
            .then_with(|| left.operation_id.cmp(&right.operation_id))
    });
    Ok(ClientSpec {
        source: InputKind::ManifestV6,
        operations,
        skipped_operation_count,
    })
}

fn convert_route(route: ManifestRoute) -> Result<Operation, ClientGenError> {
    let location = format!("{} {}", route.method, route.path);
    let error = |message: String| ClientGenError::new(format!("{location}: {message}"));
    let unsupported =
        |message: String| ClientGenError::unsupported(format!("{location}: {message}"));
    if route.kind != "http" {
        if route.kind == "websocket" {
            return Err(unsupported(
                "WebSocket operations are not supported; only buffered JSON HTTP operations are generated"
                    .to_owned(),
            ));
        }
        return Err(unsupported(format!(
            "unsupported route kind `{}`; expected `http`",
            route.kind
        )));
    }
    if route.websocket.is_some() {
        return Err(unsupported(
            "WebSocket message contracts are not supported".to_owned(),
        ));
    }
    if route.request_stream.is_some() {
        return Err(unsupported(
            "streaming request bodies are not supported".to_owned(),
        ));
    }
    if !route.input.cookies.is_empty() {
        return Err(unsupported(
            "cookie input parameters are not supported".to_owned(),
        ));
    }
    if !route.input.files.is_empty() {
        return Err(unsupported(
            "multipart file uploads are not supported".to_owned(),
        ));
    }
    if route.response_kind != "json" {
        return Err(unsupported(format!(
            "response kind `{}` is not supported; only buffered JSON responses are generated",
            route.response_kind
        )));
    }
    if let Some(media_type) = &route.media_type
        && !is_json_media_type(media_type)
    {
        return Err(unsupported(format!(
            "response media type `{media_type}` is not supported; only JSON responses are generated"
        )));
    }
    let method = route.method.to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return Err(unsupported(format!(
            "method `{}` is not supported",
            route.method
        )));
    }
    let path = route.path;
    let response = route
        .response
        .ok_or_else(|| error("HTTP route is missing its success response".to_owned()))?;
    let response_body = response
        .body
        .map(|schema| convert_schema(schema, &format!("{location}: response")))
        .transpose()?;

    let mut path_fields = route
        .input
        .path
        .into_iter()
        .map(|field| convert_field(field, &location, "path"))
        .collect::<Result<Vec<_>, _>>()?;
    let mut query_fields = route
        .input
        .query
        .into_iter()
        .map(|field| convert_field(field, &location, "query"))
        .collect::<Result<Vec<_>, _>>()?;
    let mut header_fields = route
        .input
        .headers
        .into_iter()
        .map(|field| convert_field(field, &location, "header"))
        .collect::<Result<Vec<_>, _>>()?;
    path_fields.sort_by(|left, right| left.name.cmp(&right.name));
    query_fields.sort_by(|left, right| left.name.cmp(&right.name));
    header_fields.sort_by(|left, right| left.name.cmp(&right.name));

    let body = route
        .input
        .body
        .map(|body| {
            if body.format != "json" {
                return Err(unsupported(format!(
                    "`{}` request bodies are not supported; only JSON request bodies are generated",
                    body.format
                )));
            }
            let schema = convert_schema(
                body.schema,
                &format!("{location}: body field `{}`", body.name),
            )?;
            Ok(BodySpec {
                name: body.name,
                optional: false,
                schema,
            })
        })
        .transpose()?;

    let mut errors = route
        .errors
        .into_iter()
        .map(|error| ErrorSpec {
            status: error.status,
            type_uri: error.type_uri,
            title: error.title,
            description: error.description,
        })
        .collect::<Vec<_>>();
    errors.sort_by(|left, right| {
        left.status
            .cmp(&right.status)
            .then_with(|| left.type_uri.cmp(&right.type_uri))
            .then_with(|| left.title.cmp(&right.title))
    });

    Ok(Operation {
        method,
        path,
        operation_id: route.operation_id,
        summary: route.summary,
        description: route.description,
        tags: route.tags,
        deprecated: route.deprecated,
        sunset: route.sunset,
        path_fields,
        query_fields,
        header_fields,
        body,
        success_status: response.status,
        response: response_body,
        errors,
    })
}

fn convert_field(
    field: ManifestField,
    location: &str,
    kind: &str,
) -> Result<InputField, ClientGenError> {
    let name = field.name;
    let schema = convert_schema(field.schema, &format!("{location}: {kind} field `{name}`"))?;
    let (schema, nullable) = match schema {
        Schema::Nullable { schema } => (*schema, true),
        schema => (schema, false),
    };
    if nullable && kind == "path" {
        return Err(ClientGenError::unsupported(format!(
            "{location}: nullable path field `{name}` is not supported; path fields cannot be null"
        )));
    }
    Ok(InputField {
        name,
        // A nullable query/header field is represented as `Option<T>` and
        // omitted when `None`, matching the OpenAPI parameter behavior.
        optional: field.optional || (kind != "path" && nullable),
        repeated: field.repeated,
        schema,
    })
}

fn convert_schema(schema: ManifestSchema, location: &str) -> Result<Schema, ClientGenError> {
    let converted = match schema {
        ManifestSchema::String => Schema::String,
        ManifestSchema::Integer { format } => Schema::Integer { format },
        ManifestSchema::Number => Schema::Number,
        ManifestSchema::Boolean => Schema::Boolean,
        ManifestSchema::File => {
            return Err(ClientGenError::unsupported(format!(
                "{location}: multipart file schemas are not supported"
            )));
        }
        ManifestSchema::Null => Schema::Null,
        ManifestSchema::Enum { values } => Schema::Enum { values },
        ManifestSchema::Array { items } => Schema::Array {
            items: Box::new(convert_schema(*items, &format!("{location}: array item"))?),
        },
        ManifestSchema::Object { fields } => {
            let mut converted_fields = Vec::with_capacity(fields.len());
            for field in fields {
                let converted_field =
                    convert_schema(field.schema, &format!("{location}: field `{}`", field.name))?;
                converted_fields.push(SchemaField {
                    name: field.name,
                    optional: field.optional,
                    schema: converted_field,
                });
            }
            converted_fields.sort_by(|left, right| left.name.cmp(&right.name));
            Schema::Object {
                fields: converted_fields,
            }
        }
        ManifestSchema::Map { values } => Schema::Map {
            values: Box::new(convert_schema(*values, &format!("{location}: map value"))?),
        },
        ManifestSchema::Union { variants } => {
            let mut converted = Vec::with_capacity(variants.len());
            for (index, variant) in variants.into_iter().enumerate() {
                converted.push(convert_schema(
                    variant,
                    &format!("{location}: union variant {}", index + 1),
                )?);
            }
            Schema::Union {
                variants: converted,
            }
        }
        ManifestSchema::Nullable { schema } => Schema::Nullable {
            schema: Box::new(convert_schema(
                *schema,
                &format!("{location}: nullable value"),
            )?),
        },
    };
    Ok(converted)
}

fn is_json_media_type(value: &str) -> bool {
    let base = value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    base == "application/json" || base.ends_with("+json") || base.ends_with("/json")
}
