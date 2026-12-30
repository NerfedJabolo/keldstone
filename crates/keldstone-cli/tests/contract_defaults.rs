use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn keldstone() -> Command {
    Command::new(env!("CARGO_BIN_EXE_keldstone"))
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "keldstone-cli-contracts-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn route_catalog() -> serde_json::Value {
    serde_json::json!({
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
                        "clientMessage": {"kind": "string"},
                        "serverMessage": {"kind": "string"},
                        "subprotocols": []
                    }
                }
            }
        ]
    })
}

#[test]
fn routes_and_asyncapi_default_to_the_route_catalog() {
    let dir = temp_dir("defaults");
    fs::write(
        dir.join("route-catalog.json"),
        serde_json::to_vec_pretty(&route_catalog()).expect("serialize catalog"),
    )
    .expect("write catalog");

    let routes = keldstone()
        .arg("routes")
        .current_dir(&dir)
        .output()
        .expect("run keldstone routes");
    assert!(
        routes.status.success(),
        "routes failed: {}",
        String::from_utf8_lossy(&routes.stderr)
    );
    let stdout = String::from_utf8_lossy(&routes.stdout);
    assert!(stdout.contains("/orgs"), "routes output: {stdout}");
    assert!(
        stdout.contains("Contract issues:"),
        "routes output: {stdout}"
    );

    let asyncapi = keldstone()
        .arg("asyncapi")
        .current_dir(&dir)
        .output()
        .expect("run keldstone asyncapi");
    assert!(
        asyncapi.status.success(),
        "asyncapi failed: {}",
        String::from_utf8_lossy(&asyncapi.stderr)
    );
    let stdout = String::from_utf8_lossy(&asyncapi.stdout);
    assert!(stdout.contains("/events"), "asyncapi output: {stdout}");
    assert!(
        !stdout.contains("\"listOrgs\""),
        "asyncapi must not export REST-only routes: {stdout}"
    );

    let _ = fs::remove_dir_all(&dir);
}
