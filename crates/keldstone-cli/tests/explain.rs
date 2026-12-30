use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn explain_prints_route_scoped_middleware() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let catalog = std::env::temp_dir().join(format!(
        "keldstone-explain-{}-{nonce}.json",
        std::process::id()
    ));
    std::fs::write(
        &catalog,
        r#"{
  "routes": [
    {
      "method": "POST",
      "path": "/api/v1/incidents",
      "kind": "typed",
      "tags": [],
      "requestStreaming": false,
      "guards": ["OrgRoleGuard"],
      "middleware": ["Idempotency"]
    }
  ]
}"#,
    )
    .expect("write route catalog");

    let output = Command::new(env!("CARGO_BIN_EXE_keldstone"))
        .args(["explain", "POST", "/api/v1/incidents", "--catalog"])
        .arg(&catalog)
        .output()
        .expect("run keldstone explain");
    let _ = std::fs::remove_file(&catalog);

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("guards: OrgRoleGuard"),
        "stdout: {stdout:?}"
    );
    assert!(
        stdout.contains("middleware: Idempotency"),
        "stdout: {stdout:?}"
    );
}

#[test]
fn explain_keeps_route_scoped_middleware_in_json_and_omits_empty_fields() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let catalog = std::env::temp_dir().join(format!(
        "keldstone-explain-json-{}-{nonce}.json",
        std::process::id()
    ));
    std::fs::write(
        &catalog,
        r#"{
  "routes": [
    {
      "method": "POST",
      "path": "/api/v1/incidents",
      "kind": "typed",
      "tags": [],
      "requestStreaming": false,
      "guards": ["OrgRoleGuard"],
      "layers": ["AuditLayer"],
      "middleware": ["Idempotency", "RateLimit"]
    },
    {
      "method": "GET",
      "path": "/health",
      "kind": "typed",
      "tags": [],
      "requestStreaming": false
    }
  ]
}"#,
    )
    .expect("write route catalog");

    let output = Command::new(env!("CARGO_BIN_EXE_keldstone"))
        .args([
            "explain",
            "POST",
            "/api/v1/incidents",
            "--json",
            "--catalog",
        ])
        .arg(&catalog)
        .output()
        .expect("run keldstone explain --json");
    assert!(output.status.success());
    let route: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("valid explain JSON");
    assert_eq!(
        route["middleware"],
        serde_json::json!(["Idempotency", "RateLimit"])
    );
    assert_eq!(route["layers"], serde_json::json!(["AuditLayer"]));
    assert_eq!(route["guards"], serde_json::json!(["OrgRoleGuard"]));

    let output = Command::new(env!("CARGO_BIN_EXE_keldstone"))
        .args(["explain", "GET", "/health", "--catalog"])
        .arg(&catalog)
        .output()
        .expect("run keldstone explain");
    let _ = std::fs::remove_file(&catalog);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("GET /health"), "stdout: {stdout:?}");
    assert!(!stdout.contains("middleware:"), "stdout: {stdout:?}");
    assert!(!stdout.contains("layers:"), "stdout: {stdout:?}");
    assert!(!stdout.contains("guards:"), "stdout: {stdout:?}");
}
