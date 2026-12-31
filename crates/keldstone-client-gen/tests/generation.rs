mod common;

use std::fs;
use std::process::Command;

use common::{MANIFEST_FIXTURE, OPENAPI_FIXTURE, TempDir};
use keldstone_client_gen::{
    ClientGenError, GeneratedClient, InputKind, generate_client, generate_manifest_v6,
    generate_openapi_31,
};
use serde_json::{Value, json};

fn manifest_value() -> Value {
    serde_json::from_str(MANIFEST_FIXTURE).unwrap()
}

fn replace_integer_formats(value: &mut Value, format: &str) {
    match value {
        Value::Object(object) => {
            if object.get("kind").and_then(Value::as_str) == Some("integer")
                && object.contains_key("format")
            {
                object.insert("format".to_owned(), json!(format));
            }
            for value in object.values_mut() {
                replace_integer_formats(value, format);
            }
        }
        Value::Array(values) => {
            for value in values {
                replace_integer_formats(value, format);
            }
        }
        _ => {}
    }
}

fn openapi_value() -> Value {
    serde_json::from_str(OPENAPI_FIXTURE).unwrap()
}

fn generate_value(value: &Value) -> Result<GeneratedClient, ClientGenError> {
    generate_client(&serde_json::to_string(value).unwrap())
}

fn error_text(result: Result<GeneratedClient, ClientGenError>) -> String {
    result.expect_err("generation should fail").to_string()
}

#[test]
fn manifest_generation_is_deterministic_and_canonical() {
    let first = generate_client(MANIFEST_FIXTURE).unwrap();
    let second = generate_client(MANIFEST_FIXTURE).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.kind(), InputKind::ManifestV6);
    assert_eq!(first.operation_count(), 4);
    let source = first.source();
    for expected in [
        "pub async fn admin_status",
        "pub async fn create_item",
        "pub async fn delete_item",
        "pub async fn get_item",
        "pub struct GetItemInput",
        "pub struct GetItemResponse",
        "pub enum GetItemResponseStatus",
        "pub enum GetItemError",
        "pub struct CreateItemBody",
        "pub struct Auth",
        "pub fn bearer_auth",
        "pub fn api_key_auth",
        "fn encode_path_segment",
        "fn decode_problem",
        "fn join_header_values",
    ] {
        assert!(source.contains(expected), "missing `{expected}`");
    }
    assert!(!source.contains("keldstone::"));
    assert!(!source.contains("reqwest::"));
    assert!(source.contains("use keldstone_http_client"));

    let mut reversed = manifest_value();
    reversed["routes"].as_array_mut().unwrap().reverse();
    let reversed = generate_value(&reversed).unwrap();
    assert_eq!(first.source(), reversed.source());
}

#[test]
fn manifest_generation_accepts_53_bit_safe_integer_formats() {
    let mut unsigned = manifest_value();
    replace_integer_formats(&mut unsigned, "uint53");
    let generated = generate_value(&unsigned).unwrap();
    assert!(generated.source().contains("u64"), "{}", generated.source());

    let mut signed = manifest_value();
    replace_integer_formats(&mut signed, "int53");
    let generated = generate_value(&signed).unwrap();
    assert!(generated.source().contains("i64"), "{}", generated.source());
}

#[test]
fn openapi_generation_supports_refs_auto_ids_and_errors() {
    let generated = generate_client(OPENAPI_FIXTURE).unwrap();
    assert_eq!(generated.kind(), InputKind::OpenApi31);
    assert_eq!(generated.operation_count(), 2);
    let source = generated.source();
    for expected in [
        "pub async fn get_item",
        "pub async fn post_items",
        "pub struct GetItemInput",
        "pub struct PostItemsBody",
        "BadRequest(ProblemDetails)",
        "NotFound(ProblemDetails)",
        "pub struct GetItemResponse",
        "pub enum GetItemError",
    ] {
        assert!(source.contains(expected), "missing `{expected}`");
    }
    assert!(!source.contains("keldstone::"));
    assert!(!source.contains("reqwest::"));

    let mut value = openapi_value();
    value["paths"]["/items"]["post"]["operationId"] = json!("createItem");
    let renamed = generate_value(&value).unwrap();
    assert!(renamed.source().contains("pub async fn create_item"));
}

#[test]
fn explicit_input_format_entry_points_validate_documents() {
    assert!(generate_manifest_v6(MANIFEST_FIXTURE).is_ok());
    assert!(generate_openapi_31(OPENAPI_FIXTURE).is_ok());

    let from_openapi = error_text(generate_manifest_v6(OPENAPI_FIXTURE));
    assert!(from_openapi.contains("expected a Keldstone contract manifest v6 document"));
    let from_manifest = error_text(generate_openapi_31(MANIFEST_FIXTURE));
    assert!(from_manifest.contains("expected an OpenAPI 3.1 document"));
}

#[test]
fn unsupported_document_versions_and_inputs_are_rejected() {
    let error = error_text(generate_client(r#"{"version":5,"routes":[]}"#));
    assert!(error.contains("unsupported manifest version 5"));
    let error = error_text(generate_client(r#"{"version":6}"#));
    assert!(error.contains("invalid contract manifest"));
    let error = error_text(generate_client(r#"{"openapi":"3.0.3","paths":{}}"#));
    assert!(error.contains("unsupported OpenAPI version `3.0.3`"));
    let error = error_text(generate_client("not json"));
    assert!(error.contains("invalid JSON input"));
    let error = error_text(generate_client(r#"{"unrelated":true}"#));
    assert!(error.contains("neither a Keldstone contract manifest v6"));
    let error = error_text(generate_client("[]"));
    assert!(error.contains("client input must be a JSON object"));
}

#[test]
fn manifest_subset_errors_are_explicit() {
    let mut websocket = manifest_value();
    websocket["routes"][0]["kind"] = json!("websocket");
    assert!(
        error_text(generate_value(&websocket)).contains("WebSocket operations are not supported")
    );

    let mut stream = manifest_value();
    stream["routes"][0]["requestStream"] = json!({
        "name": "body",
        "format": "ndjson",
        "schema": {"kind": "string"}
    });
    assert!(
        error_text(generate_value(&stream)).contains("streaming request bodies are not supported")
    );

    let mut sse = manifest_value();
    sse["routes"][0]["responseKind"] = json!("sse");
    assert!(error_text(generate_value(&sse)).contains("response kind `sse` is not supported"));

    let mut media_type = manifest_value();
    media_type["routes"][0]["mediaType"] = json!("application/xml");
    assert!(error_text(generate_value(&media_type)).contains("response media type"));

    let mut cookie = manifest_value();
    cookie["routes"][0]["input"]["cookies"] = json!([
        {
            "name": "session",
            "optional": true,
            "repeated": false,
            "schema": {"kind": "string"},
            "constraints": []
        }
    ]);
    assert!(
        error_text(generate_value(&cookie)).contains("cookie input parameters are not supported")
    );

    let mut file = manifest_value();
    file["routes"][1]["input"]["files"] = json!([
        {
            "name": "upload",
            "optional": false,
            "repeated": false,
            "schema": {"kind": "file"},
            "constraints": []
        }
    ]);
    assert!(error_text(generate_value(&file)).contains("multipart file uploads are not supported"));

    let mut form = manifest_value();
    form["routes"][1]["input"]["body"]["format"] = json!("urlencoded");
    assert!(
        error_text(generate_value(&form)).contains("`urlencoded` request bodies are not supported")
    );

    let mut file_schema = manifest_value();
    file_schema["routes"][1]["input"]["body"]["schema"] = json!({"kind": "file"});
    assert!(
        error_text(generate_value(&file_schema))
            .contains("multipart file schemas are not supported")
    );

    let mut error_status = manifest_value();
    error_status["routes"][2]["errors"] = json!([
        {
            "status": 200,
            "type": "https://example.test/problems/not-allowed",
            "title": "Not allowed"
        }
    ]);
    assert!(error_text(generate_value(&error_status)).contains("declared error status 200"));
}

#[test]
fn openapi_subset_errors_are_explicit() {
    let mut websocket = openapi_value();
    websocket["paths"]["/items"]["post"]["x-keldstone-websocket"] = json!({
        "clientMessage": {"type": "string"},
        "serverMessage": {"type": "string"},
        "subprotocols": []
    });
    assert!(
        error_text(generate_value(&websocket)).contains("WebSocket operations are not supported")
    );

    let mut stream = openapi_value();
    stream["paths"]["/items/{item_id}"]["get"]["responses"]["200"]["x-keldstone-stream"] =
        json!({"kind": "sse"});
    assert!(
        error_text(generate_value(&stream))
            .contains("streaming success responses are not supported")
    );

    let mut multipart = openapi_value();
    multipart["paths"]["/items"]["post"]["requestBody"] = json!({
        "required": true,
        "content": {
            "multipart/form-data": {
                "schema": {"type": "object", "properties": {"file": {"type": "string", "format": "binary"}}}
            }
        }
    });
    assert!(error_text(generate_value(&multipart)).contains("request body media types"));

    let mut cookie = openapi_value();
    cookie["paths"]["/items/{item_id}"]["get"]["parameters"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "name": "session",
            "in": "cookie",
            "required": false,
            "schema": {"type": "string"}
        }));
    assert!(
        error_text(generate_value(&cookie)).contains("cookie parameter `session` is not supported")
    );

    let mut multiple_success = openapi_value();
    multiple_success["paths"]["/items/{item_id}"]["get"]["responses"]["204"] =
        json!({"description": "No content"});
    assert!(
        error_text(generate_value(&multiple_success)).contains("multiple 2xx success responses")
    );

    let mut external_ref = openapi_value();
    external_ref["components"]["schemas"]["Item"]["properties"]["name"] =
        json!({"$ref": "https://example.test/item.json"});
    assert!(error_text(generate_value(&external_ref)).contains("external reference"));

    let mut free_form = openapi_value();
    free_form["components"]["schemas"]["CreatedItem"] = json!({"type": "object"});
    assert!(error_text(generate_value(&free_form)).contains("free-form objects are not supported"));
}

#[test]
fn collisions_and_path_mismatches_fail_clearly() {
    let mut reserved_method = manifest_value();
    reserved_method["routes"][0]["operationId"] = json!("new");
    let error = error_text(generate_value(&reserved_method));
    assert!(error.contains("generated method name `new` collides"));

    let mut duplicate_operation = manifest_value();
    duplicate_operation["routes"][0]["operationId"] = json!("getItem");
    let error = error_text(generate_value(&duplicate_operation));
    assert!(error.contains("duplicate operation id `getItem`"));

    let mut enum_collision = manifest_value();
    enum_collision["routes"][3]["input"]["query"][1]["schema"]["values"] =
        json!(["in-progress", "in_progress"]);
    let error = error_text(generate_value(&enum_collision));
    assert!(error.contains("both map to Rust variant"));

    let mut object_collision = manifest_value();
    object_collision["routes"][0]["response"]["body"]["fields"] = json!([
        {"name": "user-id", "optional": false, "schema": {"kind": "string"}},
        {"name": "user_id", "optional": false, "schema": {"kind": "string"}}
    ]);
    let error = error_text(generate_value(&object_collision));
    assert!(
        error.contains("object fields `user-id` and `user_id` both map to Rust field `user_id`"),
        "{error}"
    );
    assert!(!error.contains("Python"), "{error}");

    let mut normalized_operation = manifest_value();
    normalized_operation["routes"][0]["operationId"] = json!("getUser");
    normalized_operation["routes"][1]["operationId"] = json!("get_user");
    let error = error_text(generate_value(&normalized_operation));
    assert!(
        error.contains("generated method name `get_user` collides"),
        "{error}"
    );

    let mut input_collision = manifest_value();
    input_collision["routes"][3]["input"]["query"][0]["name"] = json!("user-id");
    input_collision["routes"][3]["input"]["headers"][0]["name"] = json!("user_id");
    let error = error_text(generate_value(&input_collision));
    assert!(
        error.contains("input fields `user-id` and `user_id` both map to Rust field `user_id`"),
        "{error}"
    );

    let mut path_mismatch = manifest_value();
    path_mismatch["routes"][3]["path"] = json!("/items/{other_id}");
    let error = error_text(generate_value(&path_mismatch));
    assert!(error.contains("path field `item_id` does not appear"));

    let mut duplicate_input = manifest_value();
    duplicate_input["routes"][3]["input"]["headers"][1]["name"] = json!("q");
    let error = error_text(generate_value(&duplicate_input));
    assert!(error.contains("duplicate input field wire name `q`"));
}

#[test]
fn operation_metadata_cannot_escape_generated_comments() {
    let mut newline_operation = manifest_value();
    newline_operation["routes"][0]["operationId"] =
        json!("adminStatus\npub async fn injected() {}");
    let error = error_text(generate_value(&newline_operation));
    assert!(
        error.contains("operation id must not contain control characters"),
        "{error}"
    );

    let mut control_operation = manifest_value();
    control_operation["routes"][0]["operationId"] = json!("adminStatus\u{7}");
    let error = error_text(generate_value(&control_operation));
    assert!(
        error.contains("operation id must not contain control characters"),
        "{error}"
    );

    let mut tagged = manifest_value();
    tagged["routes"][0]["tags"] = json!(["admin\npub async fn injected() {}", "ops\u{7}\t/team"]);
    let generated = generate_value(&tagged).unwrap();
    let source = generated.source();
    assert!(
        source.contains("    /// Tags: admin pub async fn injected() {}, ops /team."),
        "{source}"
    );
    assert!(!source.contains("\npub async fn injected"), "{source}");
    for line in source
        .lines()
        .filter(|line| line.contains("pub async fn injected"))
    {
        assert!(
            line.trim_start().starts_with("///"),
            "operation metadata escaped its doc comment: {line}"
        );
    }
}

#[test]
fn generated_fixtures_are_rustfmt_clean_when_rustfmt_is_available() {
    let available = Command::new("rustfmt")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if !available {
        return;
    }
    let temp = TempDir::new("rustfmt");
    for (name, input) in [
        ("manifest.rs", MANIFEST_FIXTURE),
        ("openapi.rs", OPENAPI_FIXTURE),
    ] {
        let generated = generate_client(input).unwrap();
        let path = temp.join(name);
        fs::write(&path, generated.source()).unwrap();
        let output = Command::new("rustfmt")
            .args(["--edition", "2024", "--check"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "rustfmt rejected {name}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
