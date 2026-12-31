mod common;

use std::fs;
use std::process::Command;

use common::{
    MANIFEST_FIXTURE, MIXED_MANIFEST_FIXTURE, MIXED_OPENAPI_FIXTURE, OPENAPI_FIXTURE, TempDir,
};
use keldstone_client_gen::{
    ClientGenError, GeneratedClient, GenerationOptions, InputKind, Language, generate_client,
    generate_client_with_language, generate_client_with_language_and_options,
    generate_client_with_options, generate_manifest_v6_with_language_and_options,
    generate_manifest_v6_with_options, generate_openapi_31_with_language_and_options,
    generate_openapi_31_with_options,
};
use serde_json::{Value, json};

fn skip_unsupported() -> GenerationOptions {
    GenerationOptions {
        skip_unsupported: true,
    }
}

fn error_text(result: Result<GeneratedClient, ClientGenError>) -> String {
    result.expect_err("generation should fail").to_string()
}

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_keldstone-client-gen")
}

#[test]
fn mixed_openapi_skips_unsupported_operations_for_both_targets() {
    let rust = generate_openapi_31_with_options(MIXED_OPENAPI_FIXTURE, skip_unsupported()).unwrap();
    assert_eq!(rust.kind(), InputKind::OpenApi31);
    assert_eq!(rust.language(), Language::Rust);
    assert_eq!(rust.operation_count(), 2);
    assert_eq!(rust.skipped_operation_count(), 5);
    assert_eq!(
        rust.operation_count() + rust.skipped_operation_count(),
        7,
        "every operation in the mixed document should be generated or counted as skipped"
    );
    for expected in [
        "pub async fn list_entries",
        "pub async fn create_entry",
        "pub enum ListEntriesInputStatus",
        "NotFound(ProblemDetails)",
    ] {
        assert!(rust.source().contains(expected), "missing `{expected}`");
    }
    for unexpected in [
        "pub async fn chat",
        "pub async fn stream_events",
        "pub async fn export_csv",
        "pub async fn ingest_ndjson",
        "pub async fn upload_attachment",
    ] {
        assert!(
            !rust.source().contains(unexpected),
            "unexpected `{unexpected}`"
        );
    }

    let python = generate_client_with_language_and_options(
        MIXED_OPENAPI_FIXTURE,
        Language::Python,
        skip_unsupported(),
    )
    .unwrap();
    assert_eq!(python.kind(), InputKind::OpenApi31);
    assert_eq!(python.language(), Language::Python);
    assert_eq!(python.operation_count(), 2);
    assert_eq!(python.skipped_operation_count(), 5);
    for expected in [
        "def list_entries(self, input: ListEntriesInput) -> ListEntriesResponse:",
        "def create_entry(self, input: CreateEntryInput) -> CreateEntryResponse:",
        "class ListEntriesInputStatus(str, Enum):",
        "class ListEntriesNotFoundError(ListEntriesError):",
    ] {
        assert!(python.source().contains(expected), "missing `{expected}`");
    }
    for unexpected in [
        "def chat(self,",
        "def stream_events(self,",
        "def export_csv(self,",
        "def ingest_ndjson(self,",
        "def upload_attachment(self,",
    ] {
        assert!(
            !python.source().contains(unexpected),
            "unexpected `{unexpected}`"
        );
    }

    let strict_rust = error_text(generate_client_with_options(
        MIXED_OPENAPI_FIXTURE,
        GenerationOptions::default(),
    ));
    assert!(strict_rust.contains("WebSocket operations are not supported"));
    let strict_python = error_text(generate_client_with_language_and_options(
        MIXED_OPENAPI_FIXTURE,
        Language::Python,
        GenerationOptions::default(),
    ));
    assert!(strict_python.contains("WebSocket operations are not supported"));
}

#[test]
fn nullable_openapi_parameters_generate_option_fields() {
    let rust = generate_openapi_31_with_options(MIXED_OPENAPI_FIXTURE, skip_unsupported()).unwrap();
    let source = rust.source();
    for expected in [
        "    pub q: Option<String>,",
        "    pub cursor: Option<String>,",
        "    pub tenant: Option<String>,",
        "    pub status: Option<ListEntriesInputStatus>,",
        "    pub include_archived: Option<bool>,",
        "    pub tags: Option<Vec<String>>,",
        "    pub x_ledger_tenant: Option<String>,",
        "    pub x_trace: Option<String>,",
        "        let builder = if let Some(value) = &input.q {",
        "        let builder = if let Some(value) = &input.tenant {",
        "        let builder = if let Some(value) = &input.x_ledger_tenant {",
    ] {
        assert!(source.contains(expected), "missing `{expected}`");
    }
    assert!(
        !source.contains("Option<Option<"),
        "nullable query fields must not double-wrap `Option`"
    );
    assert!(
        !source.contains("builder.query(\"q\", input.q.to_string())"),
        "nullable query parameters must be omitted when `None`"
    );

    let python = generate_client_with_language_and_options(
        MIXED_OPENAPI_FIXTURE,
        Language::Python,
        skip_unsupported(),
    )
    .unwrap();
    let source = python.source();
    for expected in [
        "    q: Optional[str] = None",
        "    cursor: Optional[str] = None",
        "    tenant: Optional[str] = None",
        "    status: Optional[ListEntriesInputStatus] = None",
        "    include_archived: Optional[bool] = None",
        "    tags: Optional[List[str]] = None",
        "    x_ledger_tenant: Optional[str] = None",
        "    x_trace: Optional[str] = None",
        "        if input.q is not None:",
        "        if input.tenant is not None:",
        "        if input.x_ledger_tenant is not None:",
    ] {
        assert!(source.contains(expected), "missing `{expected}`");
    }
    assert!(
        !source.contains("Optional[Optional["),
        "nullable query fields must not double-wrap `Optional`"
    );
    assert!(
        !source.contains("\n        query.append((\"q\", _scalar_to_str(input.q)))"),
        "nullable query parameters must be omitted when `None`"
    );
}

#[test]
fn nullable_path_parameters_fail_strictly_and_are_skipped_when_opted_in() {
    let mut openapi: Value = serde_json::from_str(OPENAPI_FIXTURE).unwrap();
    openapi["paths"]["/items/{item_id}"]["parameters"][0]["schema"] =
        json!({"type": ["string", "null"]});
    let document = serde_json::to_string(&openapi).unwrap();

    let strict = error_text(generate_client(&document));
    assert!(strict.contains("nullable path parameter `item_id`"));
    let strict_python = error_text(generate_client_with_language(&document, Language::Python));
    assert!(strict_python.contains("nullable path parameter `item_id`"));
    let skipped = generate_client_with_options(&document, skip_unsupported()).unwrap();
    assert_eq!(skipped.operation_count(), 1);
    assert_eq!(skipped.skipped_operation_count(), 1);
    assert!(skipped.source().contains("pub async fn post_items"));
    assert!(!skipped.source().contains("pub async fn get_item"));

    let mut manifest: Value = serde_json::from_str(MANIFEST_FIXTURE).unwrap();
    let route = manifest["routes"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|route| route["operationId"] == "deleteItem")
        .expect("deleteItem route");
    route["input"]["path"][0]["schema"] = json!({
        "kind": "nullable",
        "schema": {"kind": "string"}
    });
    let document = serde_json::to_string(&manifest).unwrap();
    let strict = error_text(generate_client(&document));
    assert!(strict.contains("nullable path field `item_id`"));
    let skipped = generate_client_with_options(&document, skip_unsupported()).unwrap();
    assert_eq!(skipped.operation_count(), 3);
    assert_eq!(skipped.skipped_operation_count(), 1);
    assert!(!skipped.source().contains("pub async fn delete_item"));
    assert!(skipped.source().contains("pub async fn get_item"));
}

#[test]
fn openapi_head_options_trace_are_rejected_strictly_and_counted_when_skipped() {
    let mut openapi: Value = serde_json::from_str(OPENAPI_FIXTURE).unwrap();
    openapi["paths"]["/items"]["head"] = json!({
        "operationId": "headItem",
        "responses": {"200": {"description": "No content"}}
    });
    openapi["paths"]["/items"]["options"] = json!({
        "operationId": "optionsItem",
        "responses": {"204": {"description": "No content"}}
    });
    openapi["paths"]["/items"]["trace"] = json!({
        "operationId": "traceItem",
        "responses": {"200": {"description": "No content"}}
    });
    let document = serde_json::to_string(&openapi).unwrap();

    for language in Language::ALL {
        let strict = error_text(generate_client_with_language(&document, language));
        assert!(
            strict.contains("method `HEAD` is not supported"),
            "{strict}"
        );
        let skipped =
            generate_client_with_language_and_options(&document, language, skip_unsupported())
                .unwrap();
        assert_eq!(skipped.operation_count(), 2);
        assert_eq!(skipped.skipped_operation_count(), 3);
        assert!(!skipped.source().contains("head_item"));
        assert!(!skipped.source().contains("options_item"));
        assert!(!skipped.source().contains("trace_item"));
    }
}

#[test]
fn mixed_manifest_skips_unsupported_routes_and_keeps_filters() {
    let rust =
        generate_manifest_v6_with_options(MIXED_MANIFEST_FIXTURE, skip_unsupported()).unwrap();
    assert_eq!(rust.kind(), InputKind::ManifestV6);
    assert_eq!(rust.operation_count(), 2);
    assert_eq!(rust.skipped_operation_count(), 4);
    for expected in [
        "pub async fn list_entries",
        "pub async fn create_entry",
        "    pub q: Option<String>,",
        "    pub tenant: Option<String>,",
        "    pub tags: Option<Vec<String>>,",
        "    pub x_trace: Option<String>,",
    ] {
        assert!(rust.source().contains(expected), "missing `{expected}`");
    }
    for unexpected in [
        "pub async fn chat",
        "pub async fn ingest_ndjson",
        "pub async fn stream_events",
        "pub async fn download_export",
    ] {
        assert!(
            !rust.source().contains(unexpected),
            "unexpected `{unexpected}`"
        );
    }

    let python = generate_manifest_v6_with_language_and_options(
        MIXED_MANIFEST_FIXTURE,
        Language::Python,
        skip_unsupported(),
    )
    .unwrap();
    assert_eq!(python.operation_count(), 2);
    assert_eq!(python.skipped_operation_count(), 4);
    for expected in [
        "def list_entries(self, input: ListEntriesInput) -> ListEntriesResponse:",
        "def create_entry(self, input: CreateEntryInput) -> CreateEntryResponse:",
        "    q: Optional[str] = None",
        "    tenant: Optional[str] = None",
        "    tags: Optional[List[str]] = None",
        "    x_trace: Optional[str] = None",
    ] {
        assert!(python.source().contains(expected), "missing `{expected}`");
    }
    for unexpected in [
        "def chat(self,",
        "def ingest_ndjson(self,",
        "def stream_events(self,",
        "def download_export(self,",
    ] {
        assert!(
            !python.source().contains(unexpected),
            "unexpected `{unexpected}`"
        );
    }

    let strict_rust = error_text(generate_client_with_options(
        MIXED_MANIFEST_FIXTURE,
        GenerationOptions::default(),
    ));
    assert!(strict_rust.contains("WebSocket operations are not supported"));
    let strict_python = error_text(generate_client_with_language_and_options(
        MIXED_MANIFEST_FIXTURE,
        Language::Python,
        GenerationOptions::default(),
    ));
    assert!(strict_python.contains("WebSocket operations are not supported"));
}

#[test]
fn skip_mode_still_rejects_malformed_inputs() {
    let invalid_json = error_text(generate_client_with_options("not json", skip_unsupported()));
    assert!(invalid_json.contains("invalid JSON input"));

    let no_paths = error_text(generate_client_with_options(
        r#"{"openapi":"3.1.0"}"#,
        skip_unsupported(),
    ));
    assert!(no_paths.contains("OpenAPI document has no `paths` object"));

    let mut malformed_operation: Value = serde_json::from_str(MIXED_OPENAPI_FIXTURE).unwrap();
    malformed_operation["paths"]["/ledger/{ledger_id}"]["get"]["operationId"] = json!(7);
    let error = error_text(generate_client_with_options(
        &serde_json::to_string(&malformed_operation).unwrap(),
        skip_unsupported(),
    ));
    assert!(error.contains("operationId must be a string"));

    let malformed_manifest = error_text(generate_client_with_options(
        r#"{"version":6,"routes":[{"kind":"http","method":"GET","path":"/x"}]}"#,
        skip_unsupported(),
    ));
    assert!(malformed_manifest.contains("invalid contract manifest"));
}

#[test]
fn generation_options_are_additive_and_strict_by_default() {
    assert_eq!(
        GenerationOptions::default(),
        GenerationOptions {
            skip_unsupported: false
        }
    );
    assert_eq!(
        error_text(generate_client_with_options(
            MIXED_OPENAPI_FIXTURE,
            GenerationOptions::default()
        )),
        error_text(generate_client(MIXED_OPENAPI_FIXTURE))
    );
    assert_eq!(
        generate_client(MANIFEST_FIXTURE)
            .unwrap()
            .skipped_operation_count(),
        0
    );
    assert_eq!(
        generate_client(MANIFEST_FIXTURE).unwrap().operation_count(),
        4
    );

    let rust = generate_client_with_options(MIXED_OPENAPI_FIXTURE, skip_unsupported()).unwrap();
    assert_eq!(
        rust,
        generate_openapi_31_with_options(MIXED_OPENAPI_FIXTURE, skip_unsupported()).unwrap()
    );
    assert_eq!(
        rust,
        generate_openapi_31_with_language_and_options(
            MIXED_OPENAPI_FIXTURE,
            Language::Rust,
            skip_unsupported(),
        )
        .unwrap()
    );
    assert_eq!(rust.skipped_operation_count(), 5);

    let python = generate_client_with_language_and_options(
        MIXED_OPENAPI_FIXTURE,
        Language::Python,
        skip_unsupported(),
    )
    .unwrap();
    assert_eq!(
        python,
        generate_openapi_31_with_language_and_options(
            MIXED_OPENAPI_FIXTURE,
            Language::Python,
            skip_unsupported(),
        )
        .unwrap()
    );

    let manifest =
        generate_manifest_v6_with_options(MIXED_MANIFEST_FIXTURE, skip_unsupported()).unwrap();
    assert_eq!(
        manifest,
        generate_manifest_v6_with_language_and_options(
            MIXED_MANIFEST_FIXTURE,
            Language::Rust,
            skip_unsupported(),
        )
        .unwrap()
    );
    assert_eq!(manifest.operation_count(), 2);
    assert_eq!(manifest.skipped_operation_count(), 4);
}

#[test]
fn cli_skip_unsupported_reports_to_stderr_and_keeps_stdout_clean() {
    let temp = TempDir::new("cli-mixed");
    let input = temp.join("mixed-openapi.json");
    fs::write(&input, MIXED_OPENAPI_FIXTURE).unwrap();
    let expected = generate_client_with_options(MIXED_OPENAPI_FIXTURE, skip_unsupported()).unwrap();

    let stdout_run = Command::new(binary())
        .args([
            "--input",
            input.to_str().unwrap(),
            "--output-path",
            "-",
            "--skip-unsupported",
        ])
        .output()
        .unwrap();
    assert!(
        stdout_run.status.success(),
        "{}{}",
        String::from_utf8_lossy(&stdout_run.stdout),
        String::from_utf8_lossy(&stdout_run.stderr)
    );
    assert_eq!(
        String::from_utf8(stdout_run.stdout).unwrap(),
        expected.source()
    );
    let stderr = String::from_utf8_lossy(&stdout_run.stderr);
    assert!(
        stderr.contains("skipped 5 unsupported operations"),
        "{stderr}"
    );
    assert!(!stderr.contains("wrote"), "{stderr}");

    let strict = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path", "-"])
        .output()
        .unwrap();
    assert_eq!(strict.status.code(), Some(1));
    assert!(strict.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("WebSocket operations are not supported")
    );

    let output_path = temp.join("client.py");
    let python = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&output_path)
        .args(["--language", "python", "--skip-unsupported"])
        .output()
        .unwrap();
    assert!(
        python.status.success(),
        "{}{}",
        String::from_utf8_lossy(&python.stdout),
        String::from_utf8_lossy(&python.stderr)
    );
    let stderr = String::from_utf8_lossy(&python.stderr);
    assert!(
        stderr.contains("skipped 5 unsupported operations"),
        "{stderr}"
    );
    assert!(stderr.contains("wrote"), "{stderr}");
    let expected_python = generate_client_with_language_and_options(
        MIXED_OPENAPI_FIXTURE,
        Language::Python,
        skip_unsupported(),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(&output_path).unwrap(),
        expected_python.source()
    );

    let check = Command::new(binary())
        .args(["--input", input.to_str().unwrap(), "--output-path"])
        .arg(&output_path)
        .args(["--language", "python", "--skip-unsupported", "--check"])
        .output()
        .unwrap();
    assert!(check.status.success());
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
        stderr.contains("skipped 5 unsupported operations"),
        "{stderr}"
    );
    assert!(stderr.contains("up to date"), "{stderr}");

    let help = Command::new(binary()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--skip-unsupported"), "{stdout}");
}
