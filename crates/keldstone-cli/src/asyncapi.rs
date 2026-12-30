//! AsyncAPI 3.0 export for WebSocket and streaming routes.
//!
//! WebSocket message channels use the manifest's `websocket.codec`
//! `contentType` when present (`application/msgpack` for MessagePack codec
//! routes) and otherwise default to `application/json`. Codec metadata is also
//! carried on the channel as `x-keldstone-codec`, including the frame kind and
//! maximum message size, so generated documentation does not have to guess how
//! binary route payloads are framed.

use std::fs;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

pub(crate) const USAGE: &str = "usage: keldstone asyncapi [manifest.json] [--out asyncapi.json]";

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let mut input = None;
    let mut output = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--out" => {
                index += 1;
                output = Some(PathBuf::from(
                    args.get(index)
                        .ok_or_else(|| "`--out` needs a value".to_owned())?,
                ));
            }
            "-h" | "--help" => return Err(USAGE.to_owned()),
            value if value.starts_with('-') => return Err(format!("unexpected option `{value}`")),
            value => {
                if input.is_some() {
                    return Err(USAGE.to_owned());
                }
                input = Some(value.to_owned());
            }
        }
        index += 1;
    }
    let bytes = match input {
        Some(path) => fs::read(&path).map_err(|error| format!("cannot read {path}: {error}"))?,
        None => crate::load_default("--catalog")?,
    };
    let manifest: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("invalid JSON: {error}"))?;
    let document = build_asyncapi(&manifest)?;
    let mut pretty = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("cannot format AsyncAPI: {error}"))?;
    pretty.push('\n');
    if let Some(output) = output {
        if let Some(parent) = output.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        fs::write(&output, pretty)
            .map_err(|error| format!("cannot write {}: {error}", output.display()))?;
        eprintln!("wrote {}", output.display());
    } else {
        print!("{pretty}");
    }
    Ok(())
}

fn build_asyncapi(manifest: &Value) -> Result<Value, String> {
    let routes = manifest
        .get("routes")
        .and_then(Value::as_array)
        .ok_or_else(|| "manifest has no `routes` array".to_owned())?;
    let catalog_routes = routes.iter().any(|route| {
        route.get("contract").is_some()
            || route.get("contractError").is_some()
            || route.get("kind").and_then(Value::as_str) == Some("raw")
    });
    let normalized = if catalog_routes {
        routes
            .iter()
            .map(normalize_catalog_route)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
    } else {
        routes.to_vec()
    };
    let mut channels = Map::new();
    let mut operations = Map::new();
    for (index, route) in normalized.iter().enumerate() {
        let path = route.get("path").and_then(Value::as_str).unwrap_or("/");
        let kind = route.get("kind").and_then(Value::as_str).unwrap_or("http");
        let is_websocket = kind == "websocket";
        let has_request_stream = route
            .get("requestStream")
            .is_some_and(|value| !value.is_null());
        let has_stream_response = route
            .get("responseKind")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind == "sse" || kind == "ndjson");
        if !is_websocket && !has_request_stream && !has_stream_response {
            continue;
        }
        let method = route
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("GET")
            .to_ascii_lowercase();
        let operation_id = route
            .get("operationId")
            .and_then(Value::as_str)
            .unwrap_or("operation");
        let mut messages = Map::new();
        let mut channel_operations = Vec::new();
        if is_websocket {
            let websocket = route.get("websocket").cloned().unwrap_or(Value::Null);
            let codec = websocket.get("codec").filter(|codec| !codec.is_null());
            let content_type = codec
                .and_then(|codec| codec.get("contentType"))
                .and_then(Value::as_str)
                .unwrap_or("application/json");
            if let Some(schema) = websocket.get("clientMessage") {
                messages.insert(
                    format!("{operation_id}ClientMessage"),
                    json!({
                        "name": format!("{operation_id}ClientMessage"),
                        "contentType": content_type,
                        "payload": to_json_schema(schema),
                    }),
                );
            }
            if let Some(schema) = websocket.get("serverMessage") {
                messages.insert(
                    format!("{operation_id}ServerMessage"),
                    json!({
                        "name": format!("{operation_id}ServerMessage"),
                        "contentType": content_type,
                        "payload": to_json_schema(schema),
                    }),
                );
            }
            channel_operations.push(operation_id.to_owned());
        }
        if let Some(stream) = route.get("requestStream").filter(|value| !value.is_null()) {
            messages.insert(
                format!("{operation_id}Request"),
                json!({
                    "name": format!("{operation_id}Request"),
                    "contentType": "application/x-ndjson",
                    "payload": stream.get("schema").map(to_json_schema).unwrap_or(Value::Null),
                }),
            );
            channel_operations.push(operation_id.to_owned());
        }
        if has_stream_response {
            let schema = route
                .get("response")
                .and_then(|response| response.get("body"));
            messages.insert(
                format!("{operation_id}Response"),
                json!({
                    "name": format!("{operation_id}Response"),
                    "contentType": if route.get("responseKind").and_then(Value::as_str) == Some("sse") { "text/event-stream" } else { "application/x-ndjson" },
                    "payload": schema.map(to_json_schema).unwrap_or(Value::Null),
                }),
            );
            channel_operations.push(operation_id.to_owned());
        }
        if channel_operations.is_empty() {
            continue;
        }
        let channel_address = path.trim_start_matches('/');
        let channel_key = format!("{method}_{index}");
        let mut channel = json!({
            "address": channel_address,
            "x-keldstone-path": path,
            "x-keldstone-method": method.to_ascii_uppercase(),
            "x-keldstone-kind": if is_websocket { "websocket" } else { "streaming-http" },
            "messages": messages,
        });
        if is_websocket
            && let Some(codec) = route
                .get("websocket")
                .and_then(|websocket| websocket.get("codec"))
                .filter(|codec| !codec.is_null())
        {
            channel["x-keldstone-codec"] = codec.clone();
        }
        channels.insert(channel_key.clone(), channel);
        operations.insert(
            operation_id.to_owned(),
            json!({
                "action": "receive",
                "channel": { "$ref": format!("#/channels/{channel_key}") },
                "x-keldstone-route": format!("{} {path}", method.to_ascii_uppercase()),
            }),
        );
    }
    Ok(json!({
        "asyncapi": "3.0.0",
        "info": {
            "title": "Keldstone API",
            "version": "1.1.0",
        },
        "channels": channels,
        "operations": operations,
    }))
}

fn normalize_catalog_route(route: &Value) -> Result<Option<Value>, String> {
    let method = route.get("method").and_then(Value::as_str).unwrap_or("GET");
    let path = route.get("path").and_then(Value::as_str).unwrap_or("/");
    let is_websocket = route.get("kind").and_then(Value::as_str) == Some("websocket");
    let request_streaming = route
        .get("requestStreaming")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if let Some(error) = route.get("contractError").and_then(Value::as_str) {
        if is_websocket || request_streaming {
            return Err(format!("{method} {path}: {error}"));
        }
        return Ok(None);
    }
    let Some(contract) = route.get("contract").filter(|value| value.is_object()) else {
        if is_websocket {
            return Err(format!("{method} {path}: missing WebSocket contract"));
        }
        return Ok(None);
    };
    let request_stream = contract
        .get("requestStream")
        .filter(|value| !value.is_null());
    let has_stream_response = contract
        .get("responseKind")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind == "sse" || kind == "ndjson");
    if !is_websocket && request_stream.is_none() && !has_stream_response {
        return Ok(None);
    }
    let mut normalized = json!({
        "kind": if is_websocket { "websocket" } else { "http" },
        "method": method,
        "path": path,
        "operationId": route
            .get("operationId")
            .cloned()
            .unwrap_or_else(|| Value::String("operation".to_owned())),
    });
    for key in ["requestStream", "responseKind", "response", "websocket"] {
        if let Some(value) = contract.get(key) {
            normalized[key] = value.clone();
        }
    }
    Ok(Some(normalized))
}

fn to_json_schema(schema: &Value) -> Value {
    let Some(kind) = schema.get("kind").and_then(Value::as_str) else {
        return schema.clone();
    };
    match kind {
        "string" => json!({"type": "string"}),
        "integer" => {
            json!({"type": "integer", "format": schema.get("format").and_then(Value::as_str).unwrap_or("int64")})
        }
        "number" => json!({"type": "number"}),
        "boolean" => json!({"type": "boolean"}),
        "null" => json!({"type": "null"}),
        "file" => json!({"type": "string", "format": "binary"}),
        "enum" => json!({"enum": schema.get("values").cloned().unwrap_or_else(|| json!([]))}),
        "array" => {
            json!({"type": "array", "items": schema.get("items").map(to_json_schema).unwrap_or(Value::Null)})
        }
        "object" => {
            let mut properties = Map::new();
            let mut required = Vec::new();
            for field in schema
                .get("fields")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(name) = field.get("name").and_then(Value::as_str) else {
                    continue;
                };
                properties.insert(
                    name.to_owned(),
                    field
                        .get("schema")
                        .map(to_json_schema)
                        .unwrap_or(Value::Null),
                );
                if field.get("optional").and_then(Value::as_bool) == Some(false) {
                    required.push(Value::String(name.to_owned()));
                }
            }
            json!({"type": "object", "properties": properties, "required": required})
        }
        "map" => {
            json!({"type": "object", "additionalProperties": schema.get("values").map(to_json_schema).unwrap_or(Value::Null)})
        }
        "union" => {
            json!({"anyOf": schema.get("variants").and_then(Value::as_array).into_iter().flatten().map(to_json_schema).collect::<Vec<_>>()})
        }
        "nullable" => {
            json!({"anyOf": [schema.get("schema").map(to_json_schema).unwrap_or(Value::Null), {"type": "null"}]})
        }
        _ => schema.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn websocket_manifest(codec: Option<Value>) -> Value {
        let mut websocket = json!({
            "clientMessage": {
                "kind": "object",
                "fields": [{"name": "text", "optional": false, "schema": {"kind": "string"}}]
            },
            "serverMessage": {
                "kind": "object",
                "fields": [{"name": "text", "optional": false, "schema": {"kind": "string"}}]
            },
            "subprotocols": []
        });
        if let Some(codec) = codec {
            websocket["codec"] = codec;
        }
        json!({
            "routes": [{
                "kind": "websocket",
                "method": "GET",
                "path": "/events",
                "operationId": "events",
                "websocket": websocket,
            }]
        })
    }

    #[test]
    fn default_websocket_routes_keep_json_content_type() {
        let document = build_asyncapi(&websocket_manifest(None)).expect("asyncapi");
        let channel = &document["channels"]["get_0"];
        assert_eq!(
            channel["messages"]["eventsClientMessage"]["contentType"],
            "application/json"
        );
        assert_eq!(
            channel["messages"]["eventsServerMessage"]["contentType"],
            "application/json"
        );
        assert!(channel.get("x-keldstone-codec").is_none());
    }

    #[test]
    fn binary_codec_websocket_routes_export_content_type_and_codec_metadata() {
        let codec = json!({
            "name": "messagepack",
            "contentType": "application/msgpack",
            "frame": "binary",
            "maxMessageBytes": 65536
        });
        let document = build_asyncapi(&websocket_manifest(Some(codec.clone()))).expect("asyncapi");
        let channel = &document["channels"]["get_0"];
        assert_eq!(
            channel["messages"]["eventsClientMessage"]["contentType"],
            "application/msgpack"
        );
        assert_eq!(
            channel["messages"]["eventsServerMessage"]["contentType"],
            "application/msgpack"
        );
        assert_eq!(channel["x-keldstone-codec"], codec);
        assert_eq!(channel["x-keldstone-kind"], "websocket");
    }

    #[test]
    fn catalog_ignores_rest_contract_errors_but_exports_async_routes() {
        let catalog = json!({
            "routes": [
                {
                    "method": "GET",
                    "path": "/orgs",
                    "kind": "typed",
                    "operationId": "listOrgs",
                    "requestStreaming": false,
                    "contractError": "integer format `uint64` is outside the JavaScript safe integer range"
                },
                {
                    "method": "GET",
                    "path": "/events",
                    "kind": "websocket",
                    "operationId": "events",
                    "requestStreaming": false,
                    "contract": {
                        "websocket": {
                            "clientMessage": {
                                "kind": "object",
                                "fields": [{"name": "text", "optional": false, "schema": {"kind": "string"}}]
                            },
                            "serverMessage": {
                                "kind": "object",
                                "fields": [{"name": "text", "optional": false, "schema": {"kind": "string"}}]
                            },
                            "subprotocols": []
                        }
                    }
                }
            ]
        });
        let document =
            build_asyncapi(&catalog).expect("AsyncAPI should ignore REST-only contract errors");
        assert!(
            document["channels"].get("get_0").is_some(),
            "websocket channel should be present"
        );
    }

    #[test]
    fn catalog_reports_contract_errors_on_async_routes() {
        let catalog = json!({
            "routes": [{
                "method": "GET",
                "path": "/events",
                "kind": "websocket",
                "operationId": "events",
                "requestStreaming": false,
                "contractError": "unsupported WebSocket message schema"
            }]
        });
        let error = build_asyncapi(&catalog).expect_err("websocket contract error must fail");
        assert!(error.contains("GET /events"), "unexpected error: {error}");
    }
}
