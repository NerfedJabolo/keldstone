//! Runtime metadata attached to schema-bearing contracts.
//!
//! The documents here are schemars JSON Schema output captured from Rust types
//! at compile time. The facade lowers them into the narrow manifest schema
//! when it exports a client manifest.

use serde::Serialize;

/// Request-body serialization format for typed inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum BodyFormat {
    /// `application/json` (or a `+json` media type).
    #[default]
    Json,
    /// `application/x-www-form-urlencoded`.
    UrlEncoded,
    /// `multipart/form-data` text fields.
    Multipart,
    /// `application/xml` (and XML media types); requires Keldstone's `xml` feature.
    Xml,
    /// `application/yaml`; requires Keldstone's `yaml` feature.
    Yaml,
    /// `application/msgpack`; requires Keldstone's `messagepack` feature.
    MessagePack,
}

impl BodyFormat {
    /// Stable manifest spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::UrlEncoded => "urlencoded",
            Self::Multipart => "multipart",
            Self::Xml => "xml",
            Self::Yaml => "yaml",
            Self::MessagePack => "messagepack",
        }
    }

    /// OpenAPI/request media type.
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::Json => "application/json",
            Self::UrlEncoded => "application/x-www-form-urlencoded",
            Self::Multipart => "multipart/form-data",
            Self::Xml => "application/xml",
            Self::Yaml => "application/yaml",
            Self::MessagePack => "application/msgpack",
        }
    }
}

/// A JSON Schema document generated for one Rust type.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JsonSchemaDocument(pub serde_json::Value);

impl JsonSchemaDocument {
    /// Wrap a JSON Schema value.
    pub fn new(value: serde_json::Value) -> Self {
        Self(value)
    }

    /// Borrow the JSON Schema value.
    pub fn as_value(&self) -> &serde_json::Value {
        &self.0
    }

    /// Consume the wrapper and return the JSON Schema value.
    pub fn into_value(self) -> serde_json::Value {
        self.0
    }
}

/// One path or query field in a schema-bearing input contract.
///
/// `schema` describes the complete Rust field type, including any nullable or
/// sequence wrapper. `optional` and `repeated` come from the input parser's
/// type semantics, not from JSON Schema.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InputField {
    /// Contract and wire field name.
    pub name: String,
    /// Whether a missing value is accepted.
    pub optional: bool,
    /// Whether repeated query values are collected into a sequence.
    pub repeated: bool,
    /// Schema for the complete field type.
    pub schema: JsonSchemaDocument,
}

/// One multipart file field in a schema-bearing input contract.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InputFile {
    /// Contract and wire field name.
    pub name: String,
    /// Whether a missing file is accepted.
    pub optional: bool,
    /// Whether repeated file parts are collected into a sequence.
    pub repeated: bool,
}

/// The JSON body field of an input contract.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InputBody {
    /// Contract field name. The JSON request body is this field's value.
    pub name: String,
    /// Schema for the complete body type.
    pub schema: JsonSchemaDocument,
}

/// Schema metadata for one typed input contract.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct InputContract {
    /// Path fields in declaration order.
    pub path: Vec<InputField>,
    /// Query fields in declaration order.
    pub query: Vec<InputField>,
    /// The single optional JSON body field.
    pub body: Option<InputBody>,
    /// Multipart file fields in declaration order.
    #[serde(default)]
    pub files: Vec<InputFile>,
}

/// Schema metadata for one handler response.
///
/// This describes the declared success response, not error responses. Errors
/// use the framework's Problem Details shape.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResponseContract {
    /// Exact success status emitted by the response wrapper.
    pub status: u16,
    /// Success body schema, or `None` for a bodyless response.
    pub body: Option<JsonSchemaDocument>,
    /// Response media type used by the success wrapper.
    pub media_type: &'static str,
}
