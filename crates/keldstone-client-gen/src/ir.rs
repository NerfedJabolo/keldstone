//! Input-independent client contract model.

use std::collections::{BTreeMap, BTreeSet};

use crate::ClientGenError;
use crate::InputKind;
use crate::Language;
use crate::naming;
use crate::python_naming;

/// A parsed client contract.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClientSpec {
    /// Which supported input format produced this contract.
    pub(crate) source: InputKind,
    /// Operations sorted by path, method, and operation id.
    pub(crate) operations: Vec<Operation>,
    /// Operations or routes omitted because they used unsupported constructs.
    pub(crate) skipped_operation_count: usize,
}

/// One buffered JSON HTTP operation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Operation {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) operation_id: String,
    pub(crate) summary: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) tags: Vec<String>,
    pub(crate) deprecated: bool,
    pub(crate) sunset: Option<String>,
    pub(crate) path_fields: Vec<InputField>,
    pub(crate) query_fields: Vec<InputField>,
    pub(crate) header_fields: Vec<InputField>,
    pub(crate) body: Option<BodySpec>,
    pub(crate) success_status: u16,
    pub(crate) response: Option<Schema>,
    pub(crate) errors: Vec<ErrorSpec>,
}

impl Operation {
    pub(crate) fn location(&self) -> String {
        format!("{} {}", self.method, self.path)
    }
}

/// One path, query, or header input field.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InputField {
    pub(crate) name: String,
    pub(crate) optional: bool,
    pub(crate) repeated: bool,
    pub(crate) schema: Schema,
}

/// The JSON request body.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BodySpec {
    pub(crate) name: String,
    pub(crate) optional: bool,
    pub(crate) schema: Schema,
}

/// One declared error response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ErrorSpec {
    pub(crate) status: u16,
    pub(crate) type_uri: String,
    pub(crate) title: String,
    pub(crate) description: Option<String>,
}

/// The closed schema model accepted from manifests and OpenAPI schemas.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Schema {
    String,
    Integer { format: String },
    Number,
    Boolean,
    Null,
    Enum { values: Vec<String> },
    Array { items: Box<Schema> },
    Object { fields: Vec<SchemaField> },
    Map { values: Box<Schema> },
    Union { variants: Vec<Schema> },
    Nullable { schema: Box<Schema> },
}

/// One object property.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SchemaField {
    pub(crate) name: String,
    pub(crate) optional: bool,
    pub(crate) schema: Schema,
}

/// One piece of a relative path template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PathToken {
    Literal(String),
    Parameter(String),
}

/// Convert a path template to a relative path with parameter tokens.
///
/// The leading slash is removed because `keldstone-http-client` joins relative
/// paths onto a configured base URL.
pub(crate) fn parse_path_template(path: &str) -> Result<Vec<PathToken>, String> {
    let Some(relative) = path.strip_prefix('/') else {
        return Err("path must start with `/`".to_owned());
    };
    let mut tokens = Vec::new();
    let mut literal = String::new();
    let push_literal = |tokens: &mut Vec<PathToken>, literal: &mut String| {
        if !literal.is_empty() {
            tokens.push(PathToken::Literal(std::mem::take(literal)));
        }
    };
    for (index, segment) in relative.split('/').enumerate() {
        if index > 0 {
            literal.push('/');
        }
        if segment.starts_with('{') && segment.ends_with('}') {
            let inner = &segment[1..segment.len() - 1];
            let name = inner.strip_prefix('*').unwrap_or(inner);
            if name.is_empty() {
                return Err("path has an empty parameter name".to_owned());
            }
            if name.contains('{') || name.contains('}') {
                return Err(format!("malformed path parameter `{{{inner}}}`"));
            }
            push_literal(&mut tokens, &mut literal);
            tokens.push(PathToken::Parameter(name.to_owned()));
        } else {
            if segment.contains('{') || segment.contains('}') {
                return Err(format!("malformed path segment `{segment}`"));
            }
            literal.push_str(segment);
        }
    }
    push_literal(&mut tokens, &mut literal);
    Ok(tokens)
}

/// Map a manifest/OpenAPI integer format to a Rust integer type.
pub(crate) fn integer_rust_type(format: &str) -> Option<&'static str> {
    Some(match format {
        "int8" | "i8" | "byte" => "i8",
        "uint8" | "u8" | "ubyte" => "u8",
        "int16" | "i16" | "short" => "i16",
        "uint16" | "u16" | "ushort" => "u16",
        "int32" | "i32" => "i32",
        "uint32" | "u32" => "u32",
        "int53" => "i64",
        "uint53" => "u64",
        "int64" | "i64" | "int" | "long" => "i64",
        "uint64" | "u64" | "uint" | "ulong" => "u64",
        _ => return None,
    })
}

fn is_scalar_value(schema: &Schema) -> bool {
    matches!(
        schema,
        Schema::String
            | Schema::Integer { .. }
            | Schema::Number
            | Schema::Boolean
            | Schema::Enum { .. }
    )
}

pub(crate) fn validate_spec(spec: &ClientSpec, language: Language) -> Result<(), ClientGenError> {
    let mut operation_ids = BTreeSet::new();
    for operation in &spec.operations {
        validate_operation(operation, language)?;
        if !operation_ids.insert(operation.operation_id.clone()) {
            return Err(ClientGenError::new(format!(
                "{}: duplicate operation id `{}`",
                operation.location(),
                operation.operation_id
            )));
        }
    }
    Ok(())
}

/// Normalize documentation-only operation metadata at the IR boundary.
///
/// Tags are rendered into generated doc comments and docstrings. Collapse
/// whitespace and control characters to single spaces so a tag can never add a
/// new line, or a raw control byte, to generated source.
pub(crate) fn normalize_documentation(spec: &mut ClientSpec) {
    for operation in &mut spec.operations {
        operation.tags = operation
            .tags
            .iter()
            .map(|tag| {
                tag.split(|character: char| character.is_control() || character.is_whitespace())
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|tag| !tag.is_empty())
            .collect();
    }
}

/// Remove operations that use unsupported constructs, accumulating the
/// skipped count on the contract.
///
/// Operations rejected for malformed or inconsistent contracts still fail.
pub(crate) fn retain_supported_operations(
    spec: &mut ClientSpec,
    language: Language,
) -> Result<(), ClientGenError> {
    let mut kept = Vec::with_capacity(spec.operations.len());
    let mut operation_ids = BTreeSet::new();
    for operation in std::mem::take(&mut spec.operations) {
        match validate_operation(&operation, language) {
            Ok(()) => {
                if !operation_ids.insert(operation.operation_id.clone()) {
                    return Err(ClientGenError::new(format!(
                        "{}: duplicate operation id `{}`",
                        operation.location(),
                        operation.operation_id
                    )));
                }
                kept.push(operation);
            }
            Err(error) if error.is_unsupported() => {
                spec.skipped_operation_count += 1;
            }
            Err(error) => return Err(error),
        }
    }
    spec.operations = kept;
    Ok(())
}

fn validate_operation(operation: &Operation, language: Language) -> Result<(), ClientGenError> {
    let location = operation.location();
    let operation_error = |message: String| ClientGenError::new(format!("{location}: {message}"));
    if operation.operation_id.is_empty() {
        return Err(operation_error("operation id must not be empty".to_owned()));
    }
    if operation.operation_id.chars().any(char::is_control) {
        return Err(operation_error(
            "operation id must not contain control characters".to_owned(),
        ));
    }
    for tag in &operation.tags {
        if tag.chars().any(char::is_control) {
            return Err(operation_error(
                "operation tags must not contain control characters".to_owned(),
            ));
        }
    }
    if !matches!(
        operation.method.as_str(),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE"
    ) {
        return Err(ClientGenError::unsupported(format!(
            "{location}: method `{}` is not supported; expected GET, POST, PUT, PATCH, or DELETE",
            operation.method
        )));
    }
    if !(200..=299).contains(&operation.success_status) {
        return Err(operation_error(format!(
            "success status {} is not a 2xx status",
            operation.success_status
        )));
    }
    if operation.method == "GET" && operation.body.is_some() {
        return Err(ClientGenError::unsupported(format!(
            "{location}: GET operations with a JSON body are not supported"
        )));
    }
    for error in &operation.errors {
        if !(300..=599).contains(&error.status) {
            return Err(operation_error(format!(
                "declared error status {} must be a non-success status between 300 and 599",
                error.status
            )));
        }
    }
    for field in &operation.path_fields {
        validate_input_field(field, &location, "path", language)?;
        if field.optional || field.repeated {
            return Err(operation_error(format!(
                "path field `{}` must be required and non-repeated",
                field.name
            )));
        }
    }
    for field in &operation.query_fields {
        validate_input_field(field, &location, "query", language)?;
    }
    for field in &operation.header_fields {
        validate_input_field(field, &location, "header", language)?;
    }
    if let Some(body) = &operation.body {
        if body.name.is_empty() {
            return Err(operation_error(
                "request body field name must not be empty".to_owned(),
            ));
        }
        validate_schema(
            &body.schema,
            &format!("{location}: body `{}`", body.name),
            language,
        )?;
    }
    if let Some(response) = &operation.response {
        validate_schema(response, &format!("{location}: response"), language)?;
    }

    let tokens = parse_path_template(&operation.path).map_err(&operation_error)?;
    let mut placeholders = BTreeSet::new();
    for token in &tokens {
        if let PathToken::Parameter(name) = token
            && !placeholders.insert(name.as_str())
        {
            return Err(operation_error(format!(
                "duplicate path parameter `{name}`"
            )));
        }
    }
    for field in &operation.path_fields {
        if !placeholders.contains(field.name.as_str()) {
            return Err(operation_error(format!(
                "path field `{}` does not appear in the route path",
                field.name
            )));
        }
    }
    for placeholder in placeholders {
        if !operation
            .path_fields
            .iter()
            .any(|field| field.name == placeholder)
        {
            return Err(operation_error(format!(
                "path parameter `{{{placeholder}}}` has no input field"
            )));
        }
    }
    Ok(())
}

fn validate_input_field(
    field: &InputField,
    location: &str,
    kind: &str,
    language: Language,
) -> Result<(), ClientGenError> {
    if field.name.is_empty() {
        return Err(ClientGenError::new(format!(
            "{location}: {kind} field name must not be empty"
        )));
    }
    validate_schema(
        &field.schema,
        &format!("{location}: {kind} field `{}`", field.name),
        language,
    )?;
    if !is_scalar_value(&field.schema) {
        return Err(ClientGenError::unsupported(format!(
            "{location}: {kind} field `{}` must be a scalar or string enum",
            field.name
        )));
    }
    Ok(())
}

fn validate_schema(
    schema: &Schema,
    location: &str,
    language: Language,
) -> Result<(), ClientGenError> {
    match schema {
        Schema::String | Schema::Number | Schema::Boolean | Schema::Null => Ok(()),
        Schema::Integer { format } => {
            if integer_rust_type(format).is_none() {
                return Err(ClientGenError::unsupported(format!(
                    "{location}: unsupported integer format `{format}`"
                )));
            }
            Ok(())
        }
        Schema::Enum { values } => {
            if values.is_empty() {
                return Err(ClientGenError::new(format!(
                    "{location}: string enum must declare at least one value"
                )));
            }
            let mut values_by_name = BTreeMap::new();
            let mut variants = BTreeMap::new();
            for value in values {
                if values_by_name.insert(value.as_str(), ()).is_some() {
                    return Err(ClientGenError::new(format!(
                        "{location}: duplicate enum value `{value}`"
                    )));
                }
                let variant = target_enum_identifier(language, value);
                if let Some(previous) = variants.insert(variant.clone(), value.as_str()) {
                    return Err(ClientGenError::new(format!(
                        "{location}: enum values `{previous}` and `{value}` both map to {} `{variant}`",
                        target_enum_label(language)
                    )));
                }
            }
            Ok(())
        }
        Schema::Array { items } => {
            validate_schema(items, &format!("{location}: array item"), language)
        }
        Schema::Object { fields } => {
            let mut raw_names = BTreeSet::new();
            let mut mapped_names = BTreeMap::new();
            for field in fields {
                if field.name.is_empty() {
                    return Err(ClientGenError::new(format!(
                        "{location}: object field name must not be empty"
                    )));
                }
                if !raw_names.insert(field.name.as_str()) {
                    return Err(ClientGenError::new(format!(
                        "{location}: duplicate object field `{}`",
                        field.name
                    )));
                }
                let mapped_name = target_field_identifier(language, &field.name);
                if let Some(previous) =
                    mapped_names.insert(mapped_name.clone(), field.name.as_str())
                {
                    return Err(ClientGenError::new(format!(
                        "{location}: object fields `{previous}` and `{}` both map to {} `{mapped_name}`",
                        field.name,
                        target_field_label(language)
                    )));
                }
                validate_schema(
                    &field.schema,
                    &format!("{location}: field `{}`", field.name),
                    language,
                )?;
            }
            Ok(())
        }
        Schema::Map { values } => {
            validate_schema(values, &format!("{location}: map value"), language)
        }
        Schema::Union { variants } => {
            if variants.is_empty() {
                return Err(ClientGenError::new(format!(
                    "{location}: union must declare at least one variant"
                )));
            }
            for (index, variant) in variants.iter().enumerate() {
                validate_schema(
                    variant,
                    &format!("{location}: union variant {}", index + 1),
                    language,
                )?;
            }
            Ok(())
        }
        Schema::Nullable { schema } => {
            validate_schema(schema, &format!("{location}: nullable"), language)
        }
    }
}

fn target_field_identifier(language: Language, value: &str) -> String {
    match language {
        Language::Rust => naming::field_identifier(value),
        Language::Python => python_naming::field_identifier(value),
    }
}

fn target_enum_identifier(language: Language, value: &str) -> String {
    match language {
        Language::Rust => naming::enum_variant_identifier(value),
        Language::Python => python_naming::enum_member_identifier(value),
    }
}

fn target_field_label(language: Language) -> &'static str {
    match language {
        Language::Rust => "Rust field",
        Language::Python => "Python field",
    }
}

fn target_enum_label(language: Language) -> &'static str {
    match language {
        Language::Rust => "Rust variant",
        Language::Python => "Python enum member",
    }
}
