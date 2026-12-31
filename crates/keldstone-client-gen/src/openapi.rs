//! OpenAPI 3.1 JSON parsing into the client contract model.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::ir::{
    BodySpec, ClientSpec, ErrorSpec, InputField, Operation, Schema, SchemaField, integer_rust_type,
};
use crate::naming;
use crate::{ClientGenError, InputKind, SUPPORTED_OPENAPI_VERSION, is_openapi_31};

pub(crate) fn parse(
    document: &Value,
    skip_unsupported: bool,
) -> Result<ClientSpec, ClientGenError> {
    let root = document
        .as_object()
        .ok_or_else(|| ClientGenError::new("OpenAPI input must be a JSON object"))?;
    let version = root
        .get("openapi")
        .and_then(Value::as_str)
        .ok_or_else(|| ClientGenError::new("OpenAPI input must have a string `openapi` field"))?;
    if !is_openapi_31(version) {
        return Err(ClientGenError::new(format!(
            "unsupported OpenAPI version `{version}`; expected {SUPPORTED_OPENAPI_VERSION}.x"
        )));
    }
    let paths = root
        .get("paths")
        .and_then(Value::as_object)
        .ok_or_else(|| ClientGenError::new("OpenAPI document has no `paths` object"))?;
    let mut operations = Vec::new();
    let mut skipped_operation_count = 0;
    for (path, path_item_value) in paths {
        let path_location = format!("path `{path}`");
        let path_item = resolve_object(document, path_item_value, &path_location)?;
        let path_parameters =
            parse_parameter_list(document, path_item.get("parameters"), &path_location)?;
        for (key, operation_value) in path_item {
            let method = match key.as_str() {
                "get" => "GET",
                "put" => "PUT",
                "post" => "POST",
                "delete" => "DELETE",
                "patch" => "PATCH",
                "head" | "options" | "trace" => {
                    if skip_unsupported {
                        skipped_operation_count += 1;
                        continue;
                    }
                    let method = key.to_ascii_uppercase();
                    return Err(ClientGenError::unsupported(format!(
                        "{method} {path}: method `{method}` is not supported; expected GET, POST, PUT, PATCH, or DELETE"
                    )));
                }
                "parameters" | "summary" | "description" | "servers" => continue,
                key if key.starts_with("x-") => continue,
                key => {
                    return Err(ClientGenError::new(format!(
                        "{path_location}: unsupported path item field `{key}`"
                    )));
                }
            };
            match parse_operation(document, path, method, operation_value, &path_parameters) {
                Ok(operation) => operations.push(operation),
                Err(error) if skip_unsupported && error.is_unsupported() => {
                    skipped_operation_count += 1;
                }
                Err(error) => return Err(error),
            }
        }
    }
    operations.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.method.cmp(&right.method))
            .then_with(|| left.operation_id.cmp(&right.operation_id))
    });
    Ok(ClientSpec {
        source: InputKind::OpenApi31,
        operations,
        skipped_operation_count,
    })
}

fn parse_operation<'a>(
    document: &'a Value,
    path: &str,
    method: &str,
    value: &'a Value,
    path_parameters: &[&'a Map<String, Value>],
) -> Result<Operation, ClientGenError> {
    let location = format!("{method} {path}");
    let error = |message: String| ClientGenError::new(format!("{location}: {message}"));
    let operation = value
        .as_object()
        .ok_or_else(|| error("operation must be a JSON object".to_owned()))?;
    if operation.contains_key("x-keldstone-websocket") {
        return Err(ClientGenError::unsupported(format!(
            "{location}: WebSocket operations are not supported; only buffered JSON HTTP operations are generated"
        )));
    }
    let operation_id = match operation.get("operationId") {
        None | Some(Value::Null) => auto_operation_id(method, path),
        Some(Value::String(operation_id)) if !operation_id.is_empty() => operation_id.clone(),
        Some(Value::String(_)) => {
            return Err(error("operationId must not be empty".to_owned()));
        }
        Some(_) => return Err(error("operationId must be a string".to_owned())),
    };
    let summary = optional_string(operation, "summary", &location)?;
    let description = optional_string(operation, "description", &location)?;
    let sunset = optional_string(operation, "x-keldstone-sunset", &location)?;
    let deprecated = match operation.get("deprecated") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err(error("`deprecated` must be a boolean".to_owned())),
    };
    let tags = match operation.get("tags") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut tags = Vec::with_capacity(items.len());
            for item in items {
                let tag = item
                    .as_str()
                    .ok_or_else(|| error("operation tags must be strings".to_owned()))?;
                tags.push(tag.to_owned());
            }
            tags
        }
        Some(_) => return Err(error("`tags` must be an array of strings".to_owned())),
    };

    let operation_parameters =
        parse_parameter_list(document, operation.get("parameters"), &location)?;
    let mut merged_parameters = BTreeMap::<(u8, String), &Map<String, Value>>::new();
    for parameter in path_parameters
        .iter()
        .copied()
        .chain(operation_parameters.iter().copied())
    {
        let (order, name) = parameter_key(parameter, &location)?;
        merged_parameters.insert((order, name), parameter);
    }
    let mut path_fields = Vec::new();
    let mut query_fields = Vec::new();
    let mut header_fields = Vec::new();
    for ((order, name), parameter) in merged_parameters {
        let field = parameter_input_field(document, parameter, order, name, &location)?;
        match order {
            0 => path_fields.push(field),
            1 => query_fields.push(field),
            _ => header_fields.push(field),
        }
    }

    let body = parse_request_body(document, operation, &location)?;
    let (success_status, response, errors) = parse_responses(document, operation, &location)?;

    Ok(Operation {
        method: method.to_owned(),
        path: path.to_owned(),
        operation_id,
        summary,
        description,
        tags,
        deprecated,
        sunset,
        path_fields,
        query_fields,
        header_fields,
        body,
        success_status,
        response,
        errors,
    })
}

fn optional_string(
    object: &Map<String, Value>,
    key: &str,
    location: &str,
) -> Result<Option<String>, ClientGenError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(ClientGenError::new(format!(
            "{location}: `{key}` must be a string"
        ))),
    }
}

fn parameter_key(
    parameter: &Map<String, Value>,
    location: &str,
) -> Result<(u8, String), ClientGenError> {
    let name = parameter
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| ClientGenError::new(format!("{location}: parameter is missing `name`")))?;
    let position = parameter
        .get("in")
        .and_then(Value::as_str)
        .ok_or_else(|| ClientGenError::new(format!("{location}: parameter is missing `in`")))?;
    let order = match position {
        "path" => 0,
        "query" => 1,
        "header" => 2,
        "cookie" => {
            return Err(ClientGenError::unsupported(format!(
                "{location}: cookie parameter `{name}` is not supported"
            )));
        }
        other => {
            return Err(ClientGenError::unsupported(format!(
                "{location}: parameter `{name}` has unsupported location `{other}`"
            )));
        }
    };
    Ok((order, name.to_owned()))
}

fn parameter_input_field<'a>(
    document: &'a Value,
    parameter: &'a Map<String, Value>,
    order: u8,
    name: String,
    location: &str,
) -> Result<InputField, ClientGenError> {
    let required = match parameter.get("required") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(ClientGenError::new(format!(
                "{location}: parameter `{name}` has a non-boolean `required` field"
            )));
        }
    };
    let schema_value = parameter_schema(parameter, location)?;
    let mut references = Vec::new();
    let schema = convert_schema(
        document,
        schema_value,
        &format!("{location}: parameter `{name}`"),
        &mut references,
    )?;
    let (schema, nullable) = match schema {
        Schema::Nullable { schema } => (*schema, true),
        schema => (schema, false),
    };
    if nullable && order == 0 {
        return Err(ClientGenError::unsupported(format!(
            "{location}: nullable path parameter `{name}` is not supported; path parameters cannot be null"
        )));
    }
    // Query and header inputs represent nullability with `Option<T>`: `None`
    // omits the parameter entirely. This also applies to a required nullable
    // parameter, because a null value has no wire representation.
    let optional = order != 0 && (!required || nullable);
    let schema = match schema {
        Schema::Array { items } => {
            if order == 0 {
                return Err(ClientGenError::unsupported(format!(
                    "{location}: path parameter `{name}` must be a scalar"
                )));
            }
            InputField {
                name,
                optional,
                repeated: true,
                schema: *items,
            }
        }
        schema => InputField {
            name,
            optional,
            repeated: false,
            schema,
        },
    };
    Ok(schema)
}

fn parameter_schema<'a>(
    parameter: &'a Map<String, Value>,
    location: &str,
) -> Result<&'a Value, ClientGenError> {
    if let Some(schema) = parameter.get("schema") {
        return Ok(schema);
    }
    let content = parameter
        .get("content")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ClientGenError::new(format!(
                "{location}: parameter has neither `schema` nor `content`"
            ))
        })?;
    let media_type = choose_json_media_type(content).ok_or_else(|| {
        ClientGenError::unsupported(format!(
            "{location}: parameter content must use a JSON media type"
        ))
    })?;
    let entry = content
        .get(&media_type)
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ClientGenError::new(format!(
                "{location}: parameter content `{media_type}` must be an object"
            ))
        })?;
    let schema = entry.get("schema").ok_or_else(|| {
        ClientGenError::new(format!(
            "{location}: parameter content `{media_type}` has no schema"
        ))
    })?;
    Ok(schema)
}

fn parse_request_body<'a>(
    document: &'a Value,
    operation: &'a Map<String, Value>,
    location: &str,
) -> Result<Option<BodySpec>, ClientGenError> {
    let Some(request_body) = operation.get("requestBody") else {
        return Ok(None);
    };
    if request_body.is_null() {
        return Ok(None);
    }
    let request_body = resolve_object(document, request_body, location)?;
    if request_body.contains_key("x-keldstone-stream") {
        return Err(ClientGenError::unsupported(format!(
            "{location}: streaming request bodies are not supported"
        )));
    }
    let content = request_body
        .get("content")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ClientGenError::new(format!(
                "{location}: request body must have a `content` object"
            ))
        })?;
    if content.is_empty() {
        return Err(ClientGenError::new(format!(
            "{location}: request body has no content"
        )));
    }
    let media_type = match choose_json_media_type(content) {
        Some(media_type) => media_type,
        None => return Err(unsupported_media_types(location, "request body", content)),
    };
    let entry = content
        .get(&media_type)
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ClientGenError::new(format!(
                "{location}: request body content `{media_type}` must be an object"
            ))
        })?;
    let schema_value = entry.get("schema").ok_or_else(|| {
        ClientGenError::new(format!(
            "{location}: request body content `{media_type}` has no schema"
        ))
    })?;
    let mut references = Vec::new();
    let schema = convert_schema(
        document,
        schema_value,
        &format!("{location}: request body"),
        &mut references,
    )?;
    let required = match request_body.get("required") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(ClientGenError::new(format!(
                "{location}: request body `required` must be a boolean"
            )));
        }
    };
    Ok(Some(BodySpec {
        name: "body".to_owned(),
        optional: !required,
        schema,
    }))
}

fn parse_responses<'a>(
    document: &'a Value,
    operation: &'a Map<String, Value>,
    location: &str,
) -> Result<(u16, Option<Schema>, Vec<ErrorSpec>), ClientGenError> {
    let responses = operation
        .get("responses")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ClientGenError::new(format!("{location}: operation has no `responses` object"))
        })?;
    let mut successes = Vec::new();
    let mut error_candidates = Vec::new();
    for (key, value) in responses {
        if key.eq_ignore_ascii_case("default") {
            continue;
        }
        if !key.chars().all(|character| character.is_ascii_digit()) {
            return Err(ClientGenError::unsupported(format!(
                "{location}: response key `{key}` is not supported; use numeric status codes or `default`"
            )));
        }
        let status = key.parse::<u16>().map_err(|_| {
            ClientGenError::new(format!(
                "{location}: response status `{key}` is outside the supported range"
            ))
        })?;
        if (200..=299).contains(&status) {
            successes.push((status, value));
        } else if (300..=599).contains(&status) {
            error_candidates.push((status, value));
        }
    }
    successes.sort_by_key(|(status, _)| *status);
    if successes.is_empty() {
        return Err(ClientGenError::unsupported(format!(
            "{location}: operation has no 2xx success response"
        )));
    }
    if successes.len() > 1 {
        let statuses = successes
            .iter()
            .map(|(status, _)| status.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ClientGenError::unsupported(format!(
            "{location}: multiple 2xx success responses are not supported ({statuses})"
        )));
    }
    let (success_status, success_value) = successes[0];
    let success_response = resolve_object(document, success_value, location)?;
    if success_response.contains_key("x-keldstone-stream") {
        return Err(ClientGenError::unsupported(format!(
            "{location}: streaming success responses are not supported"
        )));
    }
    let response = success_response_body(document, success_response, location)?;

    let mut errors = Vec::new();
    for (status, value) in error_candidates {
        let response = resolve_object(document, value, location)?;
        let title = response
            .get("description")
            .and_then(Value::as_str)
            .filter(|description| !description.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("HTTP {status}"));
        let type_uri = match response.get("x-keldstone-error-type") {
            None | Some(Value::Null) => "about:blank".to_owned(),
            Some(Value::String(type_uri)) => type_uri.clone(),
            Some(_) => {
                return Err(ClientGenError::new(format!(
                    "{location}: error response {status} has a non-string `x-keldstone-error-type`"
                )));
            }
        };
        errors.push(ErrorSpec {
            status,
            type_uri,
            title,
            description: None,
        });
    }
    errors.sort_by(|left, right| {
        left.status
            .cmp(&right.status)
            .then_with(|| left.type_uri.cmp(&right.type_uri))
            .then_with(|| left.title.cmp(&right.title))
    });
    Ok((success_status, response, errors))
}

fn success_response_body<'a>(
    document: &'a Value,
    response: &'a Map<String, Value>,
    location: &str,
) -> Result<Option<Schema>, ClientGenError> {
    let Some(content_value) = response.get("content") else {
        return Ok(None);
    };
    if content_value.is_null() {
        return Ok(None);
    }
    let content = content_value.as_object().ok_or_else(|| {
        ClientGenError::new(format!(
            "{location}: success response `content` must be an object"
        ))
    })?;
    if content.is_empty() {
        return Ok(None);
    }
    let media_type = match choose_json_media_type(content) {
        Some(media_type) => media_type,
        None => {
            return Err(unsupported_media_types(
                location,
                "success response",
                content,
            ));
        }
    };
    let entry = content
        .get(&media_type)
        .and_then(Value::as_object)
        .ok_or_else(|| {
            ClientGenError::new(format!(
                "{location}: success response content `{media_type}` must be an object"
            ))
        })?;
    let schema_value = entry.get("schema").ok_or_else(|| {
        ClientGenError::new(format!(
            "{location}: success response content `{media_type}` has no schema"
        ))
    })?;
    let mut references = Vec::new();
    let schema = convert_schema(
        document,
        schema_value,
        &format!("{location}: success response"),
        &mut references,
    )?;
    Ok(Some(schema))
}

fn unsupported_media_types(
    location: &str,
    part: &str,
    content: &Map<String, Value>,
) -> ClientGenError {
    let mut media_types = content.keys().cloned().collect::<Vec<_>>();
    media_types.sort();
    ClientGenError::unsupported(format!(
        "{location}: {part} media types [{}] are not supported; only buffered JSON is generated",
        media_types.join(", ")
    ))
}

fn choose_json_media_type(content: &Map<String, Value>) -> Option<String> {
    if content.contains_key("application/json") {
        return Some("application/json".to_owned());
    }
    let mut media_types = content
        .keys()
        .filter(|media_type| is_json_media_type(media_type))
        .cloned()
        .collect::<Vec<_>>();
    media_types.sort();
    media_types.into_iter().next()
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

fn parse_parameter_list<'a>(
    document: &'a Value,
    value: Option<&'a Value>,
    location: &str,
) -> Result<Vec<&'a Map<String, Value>>, ClientGenError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let array = value
        .as_array()
        .ok_or_else(|| ClientGenError::new(format!("{location}: `parameters` must be an array")))?;
    let mut parameters = Vec::with_capacity(array.len());
    for (index, value) in array.iter().enumerate() {
        parameters.push(resolve_object(
            document,
            value,
            &format!("{location} parameter {}", index + 1),
        )?);
    }
    Ok(parameters)
}

fn resolve_object<'a>(
    document: &'a Value,
    value: &'a Value,
    location: &str,
) -> Result<&'a Map<String, Value>, ClientGenError> {
    let mut current = value;
    let mut seen = Vec::new();
    loop {
        let object = current
            .as_object()
            .ok_or_else(|| ClientGenError::new(format!("{location}: expected a JSON object")))?;
        let Some(reference) = object.get("$ref") else {
            return Ok(object);
        };
        let reference = reference
            .as_str()
            .ok_or_else(|| ClientGenError::new(format!("{location}: `$ref` must be a string")))?;
        if seen.iter().any(|entry: &String| entry == reference) {
            return Err(ClientGenError::unsupported(format!(
                "{location}: recursive reference `{reference}` is not supported"
            )));
        }
        seen.push(reference.to_owned());
        current = resolve_pointer(document, reference, location)?;
    }
}

fn resolve_pointer<'a>(
    document: &'a Value,
    reference: &str,
    location: &str,
) -> Result<&'a Value, ClientGenError> {
    let Some(pointer) = reference.strip_prefix('#') else {
        return Err(ClientGenError::unsupported(format!(
            "{location}: external reference `{reference}` is not supported; only local `#/...` references are supported"
        )));
    };
    if pointer.is_empty() {
        return Ok(document);
    }
    if !pointer.starts_with('/') {
        return Err(ClientGenError::new(format!(
            "{location}: reference `{reference}` is not a JSON pointer"
        )));
    }
    document.pointer(pointer).ok_or_else(|| {
        ClientGenError::new(format!(
            "{location}: cannot resolve reference `{reference}`"
        ))
    })
}

fn convert_schema(
    document: &Value,
    value: &Value,
    location: &str,
    references: &mut Vec<String>,
) -> Result<Schema, ClientGenError> {
    let object = value.as_object().ok_or_else(|| {
        ClientGenError::unsupported(format!(
            "{location}: boolean and non-object schemas are not supported"
        ))
    })?;
    if object.contains_key("allOf") {
        return Err(ClientGenError::unsupported(format!(
            "{location}: `allOf` schemas are not supported; flatten the schema before generation"
        )));
    }
    for unsupported in ["not", "if", "then", "else"] {
        if object.contains_key(unsupported) {
            return Err(ClientGenError::unsupported(format!(
                "{location}: JSON Schema keyword `{unsupported}` is not supported"
            )));
        }
    }
    for unsupported in ["patternProperties", "propertyNames", "prefixItems"] {
        if object.contains_key(unsupported) {
            return Err(ClientGenError::unsupported(format!(
                "{location}: JSON Schema keyword `{unsupported}` is not supported"
            )));
        }
    }
    let nullable_flag = match object.get("nullable") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return Err(ClientGenError::new(format!(
                "{location}: `nullable` must be a boolean"
            )));
        }
    };

    if let Some(reference_value) = object.get("$ref") {
        let reference = reference_value
            .as_str()
            .ok_or_else(|| ClientGenError::new(format!("{location}: `$ref` must be a string")))?;
        for key in object.keys() {
            if key != "$ref"
                && key != "nullable"
                && matches!(
                    key.as_str(),
                    "type"
                        | "properties"
                        | "required"
                        | "items"
                        | "additionalProperties"
                        | "allOf"
                        | "anyOf"
                        | "oneOf"
                        | "enum"
                        | "const"
                        | "format"
                )
            {
                return Err(ClientGenError::unsupported(format!(
                    "{location}: `$ref` with sibling schema keyword `{key}` is not supported"
                )));
            }
        }
        if references.iter().any(|entry| entry == reference) {
            return Err(ClientGenError::unsupported(format!(
                "{location}: recursive schema reference `{reference}` is not supported"
            )));
        }
        references.push(reference.to_owned());
        let target = resolve_pointer(document, reference, location)?;
        let converted = convert_schema(document, target, location, references);
        references.pop();
        let schema = converted?;
        return Ok(apply_nullable(schema, nullable_flag));
    }

    if object.contains_key("anyOf") || object.contains_key("oneOf") {
        if object.contains_key("anyOf") && object.contains_key("oneOf") {
            return Err(ClientGenError::unsupported(format!(
                "{location}: a schema cannot combine `anyOf` and `oneOf`"
            )));
        }
        let key = if object.contains_key("anyOf") {
            "anyOf"
        } else {
            "oneOf"
        };
        let variants = object
            .get(key)
            .and_then(Value::as_array)
            .ok_or_else(|| ClientGenError::new(format!("{location}: `{key}` must be an array")))?;
        if variants.is_empty() {
            return Err(ClientGenError::new(format!(
                "{location}: `{key}` must contain at least one schema"
            )));
        }
        let mut converted = Vec::with_capacity(variants.len());
        for variant in variants {
            converted.push(convert_schema(
                document,
                variant,
                &format!("{location}: {key} variant"),
                references,
            )?);
        }
        let has_null = converted
            .iter()
            .any(|schema| matches!(schema, Schema::Null));
        let non_null = converted
            .into_iter()
            .filter(|schema| !matches!(schema, Schema::Null))
            .collect::<Vec<_>>();
        let schema = match non_null.len() {
            0 => Schema::Null,
            1 => non_null.into_iter().next().unwrap_or(Schema::Null),
            _ => Schema::Union { variants: non_null },
        };
        let nullable = has_null || nullable_flag;
        return Ok(apply_nullable(schema, nullable));
    }

    let mut types = Vec::new();
    let mut nullable = nullable_flag;
    if let Some(type_value) = object.get("type") {
        match type_value {
            Value::String(type_name) => types.push(type_name.clone()),
            Value::Array(items) => {
                for item in items {
                    let type_name = item.as_str().ok_or_else(|| {
                        ClientGenError::new(format!(
                            "{location}: schema type names must be strings"
                        ))
                    })?;
                    if type_name == "null" {
                        nullable = true;
                    } else if !types.iter().any(|existing| existing == type_name) {
                        types.push(type_name.to_owned());
                    }
                }
            }
            _ => {
                return Err(ClientGenError::new(format!(
                    "{location}: schema `type` must be a string or array of strings"
                )));
            }
        }
    } else if object.contains_key("properties")
        || object.contains_key("required")
        || object.contains_key("additionalProperties")
    {
        types.push("object".to_owned());
    } else if object.contains_key("items") {
        types.push("array".to_owned());
    } else if let Some(constant) = object.get("const") {
        if constant.is_string() {
            types.push("string".to_owned());
        } else if constant.is_null() {
            return Ok(Schema::Null);
        } else {
            return Err(ClientGenError::unsupported(format!(
                "{location}: only string `const` schemas are supported"
            )));
        }
    } else if let Some(values) = object.get("enum").and_then(Value::as_array) {
        if values.iter().any(Value::is_string) {
            types.push("string".to_owned());
        } else {
            return Err(ClientGenError::unsupported(format!(
                "{location}: only string enums are supported"
            )));
        }
    } else {
        return Err(ClientGenError::unsupported(format!(
            "{location}: schema has no supported `type`"
        )));
    }
    if types.is_empty() {
        return Ok(Schema::Null);
    }
    let schema = if types.len() == 1 {
        convert_typed_schema(document, object, &types[0], location, references)?
    } else {
        let mut variants = Vec::with_capacity(types.len());
        for type_name in &types {
            variants.push(convert_typed_schema(
                document, object, type_name, location, references,
            )?);
        }
        Schema::Union { variants }
    };
    Ok(apply_nullable(schema, nullable))
}

fn convert_typed_schema(
    document: &Value,
    object: &Map<String, Value>,
    type_name: &str,
    location: &str,
    references: &mut Vec<String>,
) -> Result<Schema, ClientGenError> {
    match type_name {
        "string" => convert_string_schema(object, location),
        "integer" => {
            reject_non_string_enum(object, "integer", location)?;
            let format = match object.get("format") {
                None | Some(Value::Null) => "int64".to_owned(),
                Some(Value::String(format)) => {
                    if integer_rust_type(format).is_none() {
                        return Err(ClientGenError::unsupported(format!(
                            "{location}: unsupported integer format `{format}`"
                        )));
                    }
                    format.clone()
                }
                Some(_) => {
                    return Err(ClientGenError::new(format!(
                        "{location}: integer `format` must be a string"
                    )));
                }
            };
            Ok(Schema::Integer { format })
        }
        "number" => {
            reject_non_string_enum(object, "number", location)?;
            Ok(Schema::Number)
        }
        "boolean" => {
            reject_non_string_enum(object, "boolean", location)?;
            Ok(Schema::Boolean)
        }
        "null" => Ok(Schema::Null),
        "array" => {
            if object.contains_key("prefixItems") {
                return Err(ClientGenError::unsupported(format!(
                    "{location}: tuple arrays are not supported"
                )));
            }
            let items = object.get("items").ok_or_else(|| {
                ClientGenError::new(format!("{location}: array schema has no `items`"))
            })?;
            if items.is_boolean() {
                return Err(ClientGenError::unsupported(format!(
                    "{location}: boolean array items schemas are not supported"
                )));
            }
            let converted = convert_schema(
                document,
                items,
                &format!("{location}: array item"),
                references,
            )?;
            Ok(Schema::Array {
                items: Box::new(converted),
            })
        }
        "object" => convert_object_schema(document, object, location, references),
        other => Err(ClientGenError::unsupported(format!(
            "{location}: unsupported schema type `{other}`"
        ))),
    }
}

fn reject_non_string_enum(
    object: &Map<String, Value>,
    type_name: &str,
    location: &str,
) -> Result<(), ClientGenError> {
    if object.contains_key("enum") || object.contains_key("const") {
        return Err(ClientGenError::unsupported(format!(
            "{location}: only string enums are supported, not `{type_name}` enums"
        )));
    }
    Ok(())
}

fn convert_string_schema(
    object: &Map<String, Value>,
    location: &str,
) -> Result<Schema, ClientGenError> {
    if object.contains_key("const") && object.contains_key("enum") {
        return Err(ClientGenError::new(format!(
            "{location}: `const` and `enum` cannot both be used"
        )));
    }
    if let Some(constant) = object.get("const") {
        return match constant {
            Value::String(value) => Ok(Schema::Enum {
                values: vec![value.clone()],
            }),
            Value::Null => Ok(Schema::Null),
            _ => Err(ClientGenError::unsupported(format!(
                "{location}: only string `const` schemas are supported"
            ))),
        };
    }
    let Some(enum_value) = object.get("enum") else {
        return Ok(Schema::String);
    };
    let values = enum_value
        .as_array()
        .ok_or_else(|| ClientGenError::new(format!("{location}: `enum` must be an array")))?;
    if values.is_empty() {
        return Err(ClientGenError::new(format!(
            "{location}: string enum must contain at least one value"
        )));
    }
    let mut strings = Vec::with_capacity(values.len());
    let mut has_null = false;
    for value in values {
        match value {
            Value::String(value) => strings.push(value.clone()),
            Value::Null => has_null = true,
            _ => {
                return Err(ClientGenError::unsupported(format!(
                    "{location}: only string enum values are supported"
                )));
            }
        }
    }
    if strings.is_empty() {
        return Ok(Schema::Null);
    }
    let schema = Schema::Enum { values: strings };
    Ok(apply_nullable(schema, has_null))
}

fn convert_object_schema(
    document: &Value,
    object: &Map<String, Value>,
    location: &str,
    references: &mut Vec<String>,
) -> Result<Schema, ClientGenError> {
    let required = match object.get("required") {
        None | Some(Value::Null) => BTreeSet::new(),
        Some(Value::Array(items)) => {
            let mut required = BTreeSet::new();
            for item in items {
                let name = item.as_str().ok_or_else(|| {
                    ClientGenError::new(format!("{location}: `required` entries must be strings"))
                })?;
                required.insert(name.to_owned());
            }
            required
        }
        Some(_) => {
            return Err(ClientGenError::new(format!(
                "{location}: `required` must be an array of strings"
            )));
        }
    };
    let properties = match object.get("properties") {
        None | Some(Value::Null) => None,
        Some(Value::Object(properties)) => Some(properties),
        Some(_) => {
            return Err(ClientGenError::new(format!(
                "{location}: `properties` must be an object"
            )));
        }
    };
    let additional = object.get("additionalProperties");
    if let Some(properties) = properties
        && !properties.is_empty()
    {
        if matches!(additional, Some(Value::Object(_))) {
            return Err(ClientGenError::unsupported(format!(
                "{location}: objects that combine `properties` with an `additionalProperties` schema are not supported"
            )));
        }
        let mut entries = properties.iter().collect::<Vec<_>>();
        entries.sort_by(|left, right| left.0.cmp(right.0));
        let mut fields = Vec::with_capacity(entries.len());
        for (name, value) in entries {
            fields.push(SchemaField {
                name: name.clone(),
                optional: !required.contains(name),
                schema: convert_schema(
                    document,
                    value,
                    &format!("{location}: field `{name}`"),
                    references,
                )?,
            });
        }
        return Ok(Schema::Object { fields });
    }
    match additional {
        Some(Value::Object(_)) => {
            let additional = additional.ok_or_else(|| {
                ClientGenError::new(format!("{location}: missing additionalProperties"))
            })?;
            let values = convert_schema(
                document,
                additional,
                &format!("{location}: additionalProperties"),
                references,
            )?;
            Ok(Schema::Map {
                values: Box::new(values),
            })
        }
        Some(Value::Bool(false)) => Ok(Schema::Object { fields: Vec::new() }),
        Some(Value::Bool(true)) | Some(Value::Null) | None => {
            Err(ClientGenError::unsupported(format!(
                "{location}: free-form objects are not supported; declare properties or a typed `additionalProperties` schema"
            )))
        }
        Some(_) => Err(ClientGenError::new(format!(
            "{location}: `additionalProperties` must be a schema or boolean"
        ))),
    }
}

fn apply_nullable(schema: Schema, nullable: bool) -> Schema {
    if !nullable {
        return schema;
    }
    match schema {
        Schema::Nullable { .. } => schema,
        schema => Schema::Nullable {
            schema: Box::new(schema),
        },
    }
}

fn auto_operation_id(method: &str, path: &str) -> String {
    let mut operation_id = method.to_ascii_lowercase();
    let mut suffix = String::new();
    if path != "/" {
        let relative = path.strip_prefix('/').unwrap_or(path);
        for segment in relative.split('/') {
            if segment.is_empty() {
                continue;
            }
            if segment.starts_with('{') && segment.ends_with('}') {
                let inner = &segment[1..segment.len() - 1];
                let name = inner.strip_prefix('*').unwrap_or(inner);
                suffix.push_str("By");
                for word in naming::split_words(name) {
                    suffix.push_str(&capitalize_word(&word));
                }
            } else {
                for word in naming::split_words(segment) {
                    suffix.push_str(&capitalize_word(&word));
                }
            }
        }
    }
    if suffix.is_empty() {
        suffix.push_str("Root");
    }
    operation_id.push_str(&suffix);
    operation_id
}

fn capitalize_word(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => {
            let mut word = first.to_ascii_uppercase().to_string();
            word.push_str(chars.as_str());
            word
        }
        None => String::new(),
    }
}
