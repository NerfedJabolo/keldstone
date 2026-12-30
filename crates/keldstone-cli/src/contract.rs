use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::Value;

pub(crate) const USAGE: &str = "usage: keldstone contract diff --base <old.json> --head <new.json> [--json] [--fail-on-breaking]";

#[derive(Debug, Clone)]
struct Operation {
    kind: String,
    operation_id: Option<String>,
    required_inputs: BTreeSet<String>,
    optional_inputs: BTreeSet<String>,
    input_constraints: BTreeMap<String, Value>,
    body_format: Option<String>,
    body: Option<Value>,
    response: Option<Value>,
    response_status: Option<u64>,
    response_kind: Option<String>,
    media_type: Option<String>,
    request_stream: Option<Value>,
    websocket: Option<Value>,
    security: Option<Value>,
}

#[derive(Debug, Clone)]
struct Finding {
    route: String,
    message: String,
    breaking: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Request,
    Response,
}

enum Family {
    Manifest,
    OpenApi,
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let mut base = None;
    let mut head = None;
    let mut json = false;
    let mut fail_on_breaking = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "diff" if index == 0 => {}
            "--base" => {
                index += 1;
                base = Some(
                    args.get(index)
                        .ok_or_else(|| "`--base` needs a value".to_owned())?
                        .clone(),
                );
            }
            "--head" => {
                index += 1;
                head = Some(
                    args.get(index)
                        .ok_or_else(|| "`--head` needs a value".to_owned())?
                        .clone(),
                );
            }
            "--json" => json = true,
            "--fail-on-breaking" => fail_on_breaking = true,
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unexpected contract diff argument `{other}`")),
        }
        index += 1;
    }
    let base = base.ok_or_else(|| USAGE.to_owned())?;
    let head = head.ok_or_else(|| USAGE.to_owned())?;
    let base_value: Value = read_json(&base)?;
    let head_value: Value = read_json(&head)?;
    let base_family = family(&base_value)?;
    let head_family = family(&head_value)?;
    if std::mem::discriminant(&base_family) != std::mem::discriminant(&head_family) {
        return Err(
            "`--base` and `--head` must use the same contract family (manifest or OpenAPI)"
                .to_owned(),
        );
    }
    let (base_ops, head_ops) = match base_family {
        Family::Manifest => (manifest_ops(&base_value)?, manifest_ops(&head_value)?),
        Family::OpenApi => (openapi_ops(&base_value)?, openapi_ops(&head_value)?),
    };
    let findings = compare(&base_ops, &head_ops);
    let breaking = findings.iter().filter(|finding| finding.breaking).count();
    let non_breaking = findings.len() - breaking;
    if json {
        let output = serde_json::json!({
            "breaking": breaking,
            "nonBreaking": non_breaking,
            "findings": findings.iter().map(|finding| serde_json::json!({
                "route": finding.route,
                "message": finding.message,
                "breaking": finding.breaking,
            })).collect::<Vec<_>>(),
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&output)
                .map_err(|error| format!("cannot format contract diff: {error}"))?
        );
    } else {
        if findings.is_empty() {
            println!("contracts are structurally identical");
        }
        for breaking in [true, false] {
            let items = findings
                .iter()
                .filter(|finding| finding.breaking == breaking)
                .collect::<Vec<_>>();
            if items.is_empty() {
                continue;
            }
            println!(
                "{} ({}):",
                if breaking {
                    "Breaking changes"
                } else {
                    "Non-breaking changes"
                },
                items.len()
            );
            for finding in items {
                println!("  {} — {}", finding.route, finding.message);
            }
        }
        println!("summary: {breaking} breaking, {non_breaking} non-breaking");
    }
    if fail_on_breaking && breaking > 0 {
        return Err(format!("contract diff found {breaking} breaking change(s)"));
    }
    Ok(())
}

fn read_json(path: &str) -> Result<Value, String> {
    let bytes = fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("invalid JSON in {path}: {error}"))
}

fn family(value: &Value) -> Result<Family, String> {
    if value.get("openapi").and_then(Value::as_str).is_some() {
        Ok(Family::OpenApi)
    } else if value.get("routes").and_then(Value::as_array).is_some() {
        Ok(Family::Manifest)
    } else {
        Err("contract must be an OpenAPI 3.1 document or a manifest with `routes`".to_owned())
    }
}

fn manifest_ops(value: &Value) -> Result<BTreeMap<String, Operation>, String> {
    let routes = value
        .get("routes")
        .and_then(Value::as_array)
        .ok_or_else(|| "manifest has no `routes` array".to_owned())?;
    let mut operations = BTreeMap::new();
    for route in routes {
        let method = route
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| "manifest route is missing `method`".to_owned())?
            .to_ascii_uppercase();
        let path = route
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "manifest route is missing `path`".to_owned())?
            .to_owned();
        let mut required_inputs = BTreeSet::new();
        let mut optional_inputs = BTreeSet::new();
        let mut input_constraints = BTreeMap::new();
        if let Some(input) = route.get("input") {
            for (part, key) in [
                ("path", "path"),
                ("query", "query"),
                ("headers", "header"),
                ("cookies", "cookie"),
                ("files", "file"),
            ] {
                if let Some(fields) = input.get(part).and_then(Value::as_array) {
                    for field in fields {
                        let Some(name) = field.get("name").and_then(Value::as_str) else {
                            continue;
                        };
                        let label = format!("{key}:{name}");
                        if field.get("optional").and_then(Value::as_bool) == Some(false) {
                            required_inputs.insert(label.clone());
                        } else {
                            optional_inputs.insert(label.clone());
                        }
                        if let Some(constraints) = field.get("constraints") {
                            input_constraints.insert(label, constraints.clone());
                        }
                    }
                }
            }
        }
        let body = route
            .get("input")
            .and_then(|input| input.get("body"))
            .and_then(|body| body.get("schema"))
            .cloned();
        let body_format = route
            .get("input")
            .and_then(|input| input.get("body"))
            .and_then(|body| body.get("format"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let response = route.get("response").cloned();
        let response_status = response
            .as_ref()
            .and_then(|response| response.get("status"))
            .and_then(Value::as_u64);
        let response_schema = response
            .as_ref()
            .and_then(|response| response.get("body"))
            .cloned();
        let operation = Operation {
            kind: route
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("http")
                .to_owned(),
            operation_id: route
                .get("operationId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            required_inputs,
            optional_inputs,
            input_constraints,
            body_format,
            body,
            response: response_schema,
            response_status,
            response_kind: route
                .get("responseKind")
                .and_then(Value::as_str)
                .map(str::to_owned),
            media_type: route
                .get("mediaType")
                .and_then(Value::as_str)
                .map(str::to_owned),
            request_stream: route.get("requestStream").cloned(),
            websocket: route.get("websocket").cloned(),
            security: None,
        };
        operations.insert(format!("{method} {path}"), operation);
    }
    Ok(operations)
}

fn openapi_ops(value: &Value) -> Result<BTreeMap<String, Operation>, String> {
    let paths = value
        .get("paths")
        .and_then(Value::as_object)
        .ok_or_else(|| "OpenAPI document has no `paths` object".to_owned())?;
    let mut operations = BTreeMap::new();
    for (path, item) in paths {
        let Some(item) = item.as_object() else {
            continue;
        };
        for method in [
            "get", "post", "put", "patch", "delete", "head", "options", "trace", "connect",
        ] {
            let Some(operation) = item.get(method) else {
                continue;
            };
            let method_upper = method.to_ascii_uppercase();
            let mut required_inputs = BTreeSet::new();
            let mut optional_inputs = BTreeSet::new();
            if let Some(parameters) = operation.get("parameters").and_then(Value::as_array) {
                for parameter in parameters {
                    let Some(name) = parameter.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(location) = parameter.get("in").and_then(Value::as_str) else {
                        continue;
                    };
                    let label = format!("{location}:{name}");
                    if parameter.get("required").and_then(Value::as_bool) == Some(true)
                        || location == "path"
                    {
                        required_inputs.insert(label);
                    } else {
                        optional_inputs.insert(label);
                    }
                }
            }
            if operation
                .get("requestBody")
                .and_then(|body| body.get("required"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                required_inputs.insert("body".to_owned());
            }
            let body = operation
                .get("requestBody")
                .and_then(|body| body.get("content"))
                .and_then(first_content_schema);
            let response = first_response(operation);
            let (response_status, response_schema, response_kind, media_type) = match response {
                Some((status, schema, media_type)) => {
                    let kind = if media_type.as_deref() == Some("text/event-stream") {
                        Some("sse".to_owned())
                    } else {
                        None
                    };
                    (Some(status), schema, kind, media_type)
                }
                None => (None, None, None, None),
            };
            let operation = Operation {
                kind: "http".to_owned(),
                operation_id: operation
                    .get("operationId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                required_inputs,
                optional_inputs,
                input_constraints: BTreeMap::new(),
                body_format: None,
                body,
                response: response_schema,
                response_status,
                response_kind,
                media_type,
                request_stream: None,
                websocket: None,
                security: operation.get("security").cloned(),
            };
            operations.insert(format!("{method_upper} {path}"), operation);
        }
    }
    Ok(operations)
}

fn first_content_schema(content: &Value) -> Option<Value> {
    content
        .as_object()?
        .values()
        .find_map(|media| media.get("schema").cloned())
}

fn first_response(operation: &Value) -> Option<(u64, Option<Value>, Option<String>)> {
    let responses = operation.get("responses")?.as_object()?;
    let mut keys = responses.keys().collect::<Vec<_>>();
    keys.sort_unstable();
    for key in keys {
        let Ok(status) = key.parse::<u64>() else {
            continue;
        };
        if !(200..300).contains(&status) {
            continue;
        }
        let response = &responses[key.as_str()];
        let content = response.get("content");
        let (media_type, schema) = content
            .and_then(Value::as_object)
            .and_then(|content| {
                content
                    .iter()
                    .next()
                    .map(|(media, value)| (media.clone(), value.get("schema").cloned()))
            })
            .map_or((None, None), |(media, schema)| (Some(media), schema));
        return Some((status, schema, media_type));
    }
    None
}

fn compare(base: &BTreeMap<String, Operation>, head: &BTreeMap<String, Operation>) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (key, old) in base {
        let Some(new) = head.get(key) else {
            findings.push(Finding {
                route: key.clone(),
                message: "operation removed".to_owned(),
                breaking: true,
            });
            continue;
        };
        compare_operation(key, old, new, &mut findings);
    }
    for key in head.keys().filter(|key| !base.contains_key(*key)) {
        findings.push(Finding {
            route: key.clone(),
            message: "operation added".to_owned(),
            breaking: false,
        });
    }
    findings
}

fn compare_operation(route: &str, base: &Operation, head: &Operation, findings: &mut Vec<Finding>) {
    if base.operation_id != head.operation_id {
        findings.push(Finding {
            route: route.to_owned(),
            message: format!(
                "operation id changed from {:?} to {:?}",
                base.operation_id, head.operation_id
            ),
            breaking: true,
        });
    }
    if base.kind != head.kind {
        findings.push(Finding {
            route: route.to_owned(),
            message: format!("route kind changed from `{}` to `{}`", base.kind, head.kind),
            breaking: true,
        });
    }
    for removed in base.required_inputs.difference(&head.required_inputs) {
        findings.push(Finding {
            route: route.to_owned(),
            message: format!("required input removed: {removed}"),
            breaking: true,
        });
    }
    for removed in base.optional_inputs.difference(&head.optional_inputs) {
        if !head.required_inputs.contains(removed) {
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("optional input removed: {removed}"),
                breaking: true,
            });
        }
    }
    for added in head.required_inputs.difference(&base.required_inputs) {
        if !base.optional_inputs.contains(added) {
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("required input added: {added}"),
                breaking: true,
            });
        }
    }
    for added in head.optional_inputs.difference(&base.optional_inputs) {
        if !base.required_inputs.contains(added) {
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("optional input added: {added}"),
                breaking: false,
            });
        }
    }
    for now_required in base.optional_inputs.intersection(&head.required_inputs) {
        findings.push(Finding {
            route: route.to_owned(),
            message: format!("optional input became required: {now_required}"),
            breaking: true,
        });
    }
    for now_optional in base.required_inputs.intersection(&head.optional_inputs) {
        findings.push(Finding {
            route: route.to_owned(),
            message: format!("required input became optional: {now_optional}"),
            breaking: false,
        });
    }
    for (field, old_constraints) in &base.input_constraints {
        let new_constraints = head.input_constraints.get(field);
        if new_constraints != Some(old_constraints) {
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("input constraints changed: {field}"),
                breaking: true,
            });
        }
    }
    if base.body_format != head.body_format {
        findings.push(Finding {
            route: route.to_owned(),
            message: format!(
                "request body format changed from {:?} to {:?}",
                base.body_format, head.body_format
            ),
            breaking: true,
        });
    }
    diff_optional_schema(
        route,
        "request body",
        base.body.as_ref(),
        head.body.as_ref(),
        Direction::Request,
        true,
        findings,
    );
    if base.response_status != head.response_status {
        findings.push(Finding {
            route: route.to_owned(),
            message: format!(
                "success status changed from {:?} to {:?}",
                base.response_status, head.response_status
            ),
            breaking: true,
        });
    }
    if base.response_kind != head.response_kind || base.media_type != head.media_type {
        findings.push(Finding {
            route: route.to_owned(),
            message: "response framing or media type changed".to_owned(),
            breaking: true,
        });
    }
    diff_optional_schema(
        route,
        "response body",
        base.response.as_ref(),
        head.response.as_ref(),
        Direction::Response,
        false,
        findings,
    );
    for (name, old, new) in [
        ("request stream", &base.request_stream, &head.request_stream),
        ("WebSocket contract", &base.websocket, &head.websocket),
    ] {
        if old != new {
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("{name} changed"),
                breaking: true,
            });
        }
    }
    if base.security != head.security {
        findings.push(Finding {
            route: route.to_owned(),
            message: "security requirements changed".to_owned(),
            breaking: true,
        });
    }
}

fn diff_optional_schema(
    route: &str,
    label: &str,
    base: Option<&Value>,
    head: Option<&Value>,
    direction: Direction,
    request_added_is_breaking: bool,
    findings: &mut Vec<Finding>,
) {
    match (base, head) {
        (None, None) => {}
        (None, Some(_)) => findings.push(Finding {
            route: route.to_owned(),
            message: format!("{label} added"),
            breaking: request_added_is_breaking,
        }),
        (Some(_), None) => findings.push(Finding {
            route: route.to_owned(),
            message: format!("{label} removed"),
            breaking: true,
        }),
        (Some(base), Some(head)) => diff_schema(route, label, base, head, direction, findings),
    }
}

fn diff_schema(
    route: &str,
    path: &str,
    base: &Value,
    head: &Value,
    direction: Direction,
    findings: &mut Vec<Finding>,
) {
    if base == head {
        return;
    }
    if let (Some(base_kind), Some(head_kind)) = (
        base.get("kind").and_then(Value::as_str),
        head.get("kind").and_then(Value::as_str),
    ) {
        if base_kind != head_kind {
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("{path}: schema kind changed from `{base_kind}` to `{head_kind}`"),
                breaking: true,
            });
            return;
        }
        match (base_kind, base, head) {
            ("object", Value::Object(_), Value::Object(_)) => {
                diff_field_list(route, path, base, head, direction, findings);
                return;
            }
            ("array", Value::Object(_), Value::Object(_)) => {
                if let (Some(base_items), Some(head_items)) = (base.get("items"), head.get("items"))
                {
                    diff_schema(
                        route,
                        &format!("{path}[]"),
                        base_items,
                        head_items,
                        direction,
                        findings,
                    );
                }
                return;
            }
            ("enum", Value::Object(_), Value::Object(_)) => {
                let base_values = base.get("values").and_then(Value::as_array);
                let head_values = head.get("values").and_then(Value::as_array);
                if base_values != head_values {
                    findings.push(Finding {
                        route: route.to_owned(),
                        message: format!("{path}: enum values changed"),
                        breaking: true,
                    });
                }
                return;
            }
            _ => {
                findings.push(Finding {
                    route: route.to_owned(),
                    message: format!("{path}: {base_kind} schema changed"),
                    breaking: true,
                });
                return;
            }
        }
    }
    if let (Some(base_props), Some(head_props)) = (
        base.get("properties").and_then(Value::as_object),
        head.get("properties").and_then(Value::as_object),
    ) {
        let base_required = json_string_set(base.get("required"));
        let head_required = json_string_set(head.get("required"));
        for (name, base_schema) in base_props {
            let Some(head_schema) = head_props.get(name) else {
                findings.push(Finding {
                    route: route.to_owned(),
                    message: format!("{path}.{name}: property removed"),
                    breaking: true,
                });
                continue;
            };
            diff_schema(
                route,
                &format!("{path}.{name}"),
                base_schema,
                head_schema,
                direction,
                findings,
            );
            if direction == Direction::Response
                && !base_required.contains(name)
                && head_required.contains(name)
            {
                findings.push(Finding {
                    route: route.to_owned(),
                    message: format!("{path}.{name}: response property became required"),
                    breaking: true,
                });
            }
        }
        for (name, _) in head_props
            .iter()
            .filter(|(name, _)| !base_props.contains_key(*name))
        {
            let required = head_required.contains(name);
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("{path}.{name}: property added"),
                breaking: direction == Direction::Request && required,
            });
        }
        return;
    }
    findings.push(Finding {
        route: route.to_owned(),
        message: format!("{path}: schema changed"),
        breaking: true,
    });
}

fn diff_field_list(
    route: &str,
    path: &str,
    base: &Value,
    head: &Value,
    direction: Direction,
    findings: &mut Vec<Finding>,
) {
    let base_fields = base
        .get("fields")
        .and_then(Value::as_array)
        .map(|fields| {
            fields
                .iter()
                .filter_map(|field| Some((field.get("name")?.as_str()?.to_owned(), field.clone())))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    let head_fields = head
        .get("fields")
        .and_then(Value::as_array)
        .map(|fields| {
            fields
                .iter()
                .filter_map(|field| Some((field.get("name")?.as_str()?.to_owned(), field.clone())))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();
    for (name, old) in &base_fields {
        let Some(new) = head_fields.get(name) else {
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("{path}.{name}: field removed"),
                breaking: true,
            });
            continue;
        };
        if old.get("optional") != new.get("optional")
            && old.get("optional").and_then(Value::as_bool) == Some(true)
            && new.get("optional").and_then(Value::as_bool) == Some(false)
        {
            findings.push(Finding {
                route: route.to_owned(),
                message: format!("{path}.{name}: field changed from optional to required"),
                breaking: true,
            });
        }
        if let (Some(old_schema), Some(new_schema)) = (old.get("schema"), new.get("schema")) {
            diff_schema(
                route,
                &format!("{path}.{name}"),
                old_schema,
                new_schema,
                direction,
                findings,
            );
        }
    }
    for (name, new) in &head_fields {
        if base_fields.contains_key(name) {
            continue;
        }
        let required = new.get("optional").and_then(Value::as_bool) == Some(false);
        findings.push(Finding {
            route: route.to_owned(),
            message: format!("{path}.{name}: field added"),
            breaking: direction == Direction::Request && required,
        });
    }
}

fn json_string_set(value: Option<&Value>) -> BTreeSet<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
