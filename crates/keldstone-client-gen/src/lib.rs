//! Client generation for Keldstone contract manifests and OpenAPI 3.1.
//!
//! The default target is a self-contained Rust module backed by
//! [`keldstone-http-client`](https://docs.rs/keldstone-http-client). The optional
//! Python target emits a self-contained Python 3 module that uses only the
//! standard library. Both targets support buffered JSON HTTP operations,
//! path/query/header inputs, declared error statuses, base URL configuration,
//! and generic bearer/API-key header helpers.
//!
//! Nullable query and header parameters are accepted and rendered as
//! `Option<T>`; `None` omits the parameter. This also applies to required
//! nullable parameters because a null value has no wire representation.
//! Nullable path parameters are rejected because a path value cannot be null.
//!
//! Multipart uploads, form bodies, streaming responses and request bodies,
//! WebSockets, cookie inputs, and server generation are intentionally outside
//! this crate's supported subset. Strict generation rejects those constructs.
//! [`GenerationOptions`] can instead skip unsupported operations so a mixed
//! application document still yields a client for its supported buffered JSON
//! operations.
//!
//! # Library example
//!
//! ```no_run
//! let manifest = std::fs::read_to_string("contract-manifest.json")?;
//! let generated = keldstone_client_gen::generate_client(&manifest)?;
//! std::fs::write("src/api_client.rs", generated.source())?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Select the Python target explicitly:
//!
//! ```no_run
//! use keldstone_client_gen::{Language, generate_client_with_language};
//! let manifest = std::fs::read_to_string("contract-manifest.json")?;
//! let generated = generate_client_with_language(&manifest, Language::Python)?;
//! std::fs::write("api_client.py", generated.source())?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The command-line binary accepts `--input`, `--output-path`, `--language`,
//! `--check`, and `--skip-unsupported`. The default language is Rust.

mod codegen;
mod ir;
mod manifest;
mod naming;
mod openapi;
mod python;
mod python_naming;

use serde_json::Value;

/// The only supported Keldstone contract manifest version.
pub const SUPPORTED_MANIFEST_VERSION_V6: u32 = 6;

/// The only supported OpenAPI major/minor version.
pub const SUPPORTED_OPENAPI_VERSION: &str = "3.1";

/// Which supported input format produced a generated client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    /// Keldstone contract manifest version 6.
    ManifestV6,
    /// OpenAPI 3.1 JSON document.
    OpenApi31,
}

impl InputKind {
    /// A stable human-readable label for the input format.
    pub fn label(self) -> &'static str {
        match self {
            Self::ManifestV6 => "Keldstone contract manifest v6",
            Self::OpenApi31 => "OpenAPI 3.1",
        }
    }
}

/// The output language for a generated client module.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Language {
    /// A Rust module backed by `keldstone-http-client`.
    #[default]
    Rust,
    /// A self-contained Python 3 module using only the standard library.
    Python,
}

impl Language {
    /// Every supported output language, in documentation order.
    pub const ALL: [Self; 2] = [Self::Rust, Self::Python];

    /// A stable human-readable label for the output language.
    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Python => "Python 3",
        }
    }

    /// Parse a CLI-style language name.
    ///
    /// Names are matched case-insensitively. Unsupported names return `None`.
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "rust" => Some(Self::Rust),
            "python" => Some(Self::Python),
            _ => None,
        }
    }
}

impl std::fmt::Display for Language {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.label())
    }
}

/// Options that control client generation.
///
/// The default is strict generation: every operation in the input document
/// must use the supported buffered JSON subset, and unsupported constructs
/// fail generation with a diagnostic. Set [`skip_unsupported`] to `true` to
/// omit operations that use unsupported constructs instead. Operations that
/// are still generated are identical, and malformed document-level input still
/// fails.
///
/// [`skip_unsupported`]: GenerationOptions::skip_unsupported
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GenerationOptions {
    /// Skip unsupported operations or routes instead of failing the whole
    /// document.
    ///
    /// The skipped count is available from
    /// [`GeneratedClient::skipped_operation_count`].
    pub skip_unsupported: bool,
}

/// Generated source plus deterministic metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedClient {
    source: String,
    kind: InputKind,
    language: Language,
    operation_count: usize,
    skipped_operation_count: usize,
}

impl GeneratedClient {
    /// The generated module source.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Consume the result and return the generated module source.
    pub fn into_source(self) -> String {
        self.source
    }

    /// The input format the client was generated from.
    pub fn kind(&self) -> InputKind {
        self.kind
    }

    /// The language of the generated module.
    pub fn language(&self) -> Language {
        self.language
    }

    /// The number of generated operations.
    pub fn operation_count(&self) -> usize {
        self.operation_count
    }

    /// The number of operations or routes skipped because they used
    /// constructs outside the supported subset.
    ///
    /// This is always `0` unless generation used
    /// [`GenerationOptions`] with `skip_unsupported` enabled.
    pub fn skipped_operation_count(&self) -> usize {
        self.skipped_operation_count
    }
}

/// A client contract could not be parsed or generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientGenError {
    message: String,
    kind: ErrorKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorKind {
    Invalid,
    Unsupported,
}

impl ClientGenError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: ErrorKind::Invalid,
        }
    }

    pub(crate) fn unsupported(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: ErrorKind::Unsupported,
        }
    }

    pub(crate) fn is_unsupported(&self) -> bool {
        self.kind == ErrorKind::Unsupported
    }

    /// The diagnostic message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for ClientGenError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ClientGenError {}

/// Generate a Rust client from a Keldstone manifest v6 or OpenAPI 3.1 JSON input.
///
/// The input format is detected from the top-level document: an `openapi`
/// string selects OpenAPI 3.1, and a `version` number selects a Keldstone
/// manifest. Only manifest version 6 is accepted.
///
/// This function is equivalent to
/// [`generate_client_with_language`] with [`Language::Rust`].
pub fn generate_client(input_json: &str) -> Result<GeneratedClient, ClientGenError> {
    generate_client_with_options(input_json, GenerationOptions::default())
}

/// Generate a Rust client with explicit generation options.
///
/// This is equivalent to [`generate_client_with_language_and_options`] with
/// [`Language::Rust`]. See [`GenerationOptions`] for the default strict
/// behavior and the opt-in skip mode.
pub fn generate_client_with_options(
    input_json: &str,
    options: GenerationOptions,
) -> Result<GeneratedClient, ClientGenError> {
    generate_client_with_language_and_options(input_json, Language::Rust, options)
}

/// Generate a client in `language` from a manifest v6 or OpenAPI 3.1 input.
///
/// The input format is detected exactly as for [`generate_client`]. The Rust
/// target is the default API; pass [`Language::Python`] for a self-contained
/// standard-library Python 3 module.
pub fn generate_client_with_language(
    input_json: &str,
    language: Language,
) -> Result<GeneratedClient, ClientGenError> {
    generate_client_with_language_and_options(input_json, language, GenerationOptions::default())
}

/// Generate a client in `language` with explicit generation options.
///
/// The input format is detected exactly as for [`generate_client`]. The
/// default remains strict; set [`GenerationOptions::skip_unsupported`] to skip
/// unsupported operations instead of failing the whole document.
pub fn generate_client_with_language_and_options(
    input_json: &str,
    language: Language,
    options: GenerationOptions,
) -> Result<GeneratedClient, ClientGenError> {
    let value = parse_json(input_json)?;
    let kind = detect_kind(&value)?;
    generate_value(&value, kind, language, options)
}

/// Generate a Rust client from a Keldstone contract manifest version 6.
///
/// This function is equivalent to [`generate_manifest_v6_with_language`] with
/// [`Language::Rust`].
pub fn generate_manifest_v6(input_json: &str) -> Result<GeneratedClient, ClientGenError> {
    generate_manifest_v6_with_options(input_json, GenerationOptions::default())
}

/// Generate a Rust client from a manifest v6 document with explicit options.
pub fn generate_manifest_v6_with_options(
    input_json: &str,
    options: GenerationOptions,
) -> Result<GeneratedClient, ClientGenError> {
    generate_manifest_v6_with_language_and_options(input_json, Language::Rust, options)
}

/// Generate a client in `language` from a Keldstone contract manifest version 6.
pub fn generate_manifest_v6_with_language(
    input_json: &str,
    language: Language,
) -> Result<GeneratedClient, ClientGenError> {
    generate_manifest_v6_with_language_and_options(
        input_json,
        language,
        GenerationOptions::default(),
    )
}

/// Generate a client in `language` from a manifest v6 document with explicit
/// options.
pub fn generate_manifest_v6_with_language_and_options(
    input_json: &str,
    language: Language,
    options: GenerationOptions,
) -> Result<GeneratedClient, ClientGenError> {
    let value = parse_json(input_json)?;
    if let Some(object) = value.as_object()
        && let Some(version) = object.get("openapi")
    {
        return Err(ClientGenError::new(format!(
            "expected a Keldstone contract manifest v6 document, found OpenAPI version {}",
            version
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| version.to_string())
        )));
    }
    generate_value(&value, InputKind::ManifestV6, language, options)
}

/// Generate a Rust client from an OpenAPI 3.1 JSON document.
///
/// This function is equivalent to [`generate_openapi_31_with_language`] with
/// [`Language::Rust`].
pub fn generate_openapi_31(input_json: &str) -> Result<GeneratedClient, ClientGenError> {
    generate_openapi_31_with_options(input_json, GenerationOptions::default())
}

/// Generate a Rust client from an OpenAPI 3.1 document with explicit options.
pub fn generate_openapi_31_with_options(
    input_json: &str,
    options: GenerationOptions,
) -> Result<GeneratedClient, ClientGenError> {
    generate_openapi_31_with_language_and_options(input_json, Language::Rust, options)
}

/// Generate a client in `language` from an OpenAPI 3.1 JSON document.
pub fn generate_openapi_31_with_language(
    input_json: &str,
    language: Language,
) -> Result<GeneratedClient, ClientGenError> {
    generate_openapi_31_with_language_and_options(
        input_json,
        language,
        GenerationOptions::default(),
    )
}

/// Generate a client in `language` from an OpenAPI 3.1 document with explicit
/// options.
pub fn generate_openapi_31_with_language_and_options(
    input_json: &str,
    language: Language,
    options: GenerationOptions,
) -> Result<GeneratedClient, ClientGenError> {
    let value = parse_json(input_json)?;
    let openapi = value
        .as_object()
        .and_then(|object| object.get("openapi"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ClientGenError::new("expected an OpenAPI 3.1 document with a string `openapi` field")
        })?;
    if !is_openapi_31(openapi) {
        return Err(ClientGenError::new(format!(
            "unsupported OpenAPI version `{openapi}`; expected {SUPPORTED_OPENAPI_VERSION}.x"
        )));
    }
    generate_value(&value, InputKind::OpenApi31, language, options)
}

fn parse_json(input_json: &str) -> Result<Value, ClientGenError> {
    serde_json::from_str(input_json)
        .map_err(|error| ClientGenError::new(format!("invalid JSON input: {error}")))
}

fn detect_kind(value: &Value) -> Result<InputKind, ClientGenError> {
    let object = value
        .as_object()
        .ok_or_else(|| ClientGenError::new("client input must be a JSON object"))?;
    if let Some(openapi) = object.get("openapi") {
        let version = openapi.as_str().ok_or_else(|| {
            ClientGenError::new("OpenAPI input must have a string `openapi` field")
        })?;
        if !is_openapi_31(version) {
            return Err(ClientGenError::new(format!(
                "unsupported OpenAPI version `{version}`; expected {SUPPORTED_OPENAPI_VERSION}.x"
            )));
        }
        return Ok(InputKind::OpenApi31);
    }
    if let Some(version) = object.get("version") {
        let version = version
            .as_u64()
            .ok_or_else(|| ClientGenError::new("manifest `version` must be an unsigned integer"))?;
        if version != u64::from(SUPPORTED_MANIFEST_VERSION_V6) {
            return Err(ClientGenError::new(format!(
                "unsupported manifest version {version}; expected {SUPPORTED_MANIFEST_VERSION_V6}"
            )));
        }
        return Ok(InputKind::ManifestV6);
    }
    Err(ClientGenError::new(
        "input is neither a Keldstone contract manifest v6 document nor an OpenAPI 3.1 document",
    ))
}

fn generate_value(
    value: &Value,
    kind: InputKind,
    language: Language,
    options: GenerationOptions,
) -> Result<GeneratedClient, ClientGenError> {
    let mut spec = match kind {
        InputKind::ManifestV6 => manifest::parse(value, options.skip_unsupported)?,
        InputKind::OpenApi31 => openapi::parse(value, options.skip_unsupported)?,
    };
    ir::normalize_documentation(&mut spec);
    if options.skip_unsupported {
        ir::retain_supported_operations(&mut spec, language)?;
    } else {
        ir::validate_spec(&spec, language)?;
    }
    let source = match language {
        Language::Rust => codegen::generate(&spec)?,
        Language::Python => python::generate(&spec)?,
    };
    Ok(GeneratedClient {
        source,
        kind,
        language,
        operation_count: spec.operations.len(),
        skipped_operation_count: spec.skipped_operation_count,
    })
}

pub(crate) fn is_openapi_31(version: &str) -> bool {
    version.split('.').take(2).eq(["3", "1"])
}
