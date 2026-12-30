//! Recurring contract-safety verification for Keldstone.
//!
//! This test target:
//!
//! - scans workspace sources for public `*Router` structs and requires every
//!   discovered type to be covered by the audit registry or explicitly
//!   allowlisted;
//! - builds a representative, offline application for each registered router
//!   and checks route catalogs, explicit raw/contract-less/error allowlists,
//!   manifest v2-v6 export, OpenAPI 3.1 export, AsyncAPI export, and client
//!   generation;
//! - mounts every representative router whose contracts can be exported in a
//!   combined application and verifies its catalog, manifests, OpenAPI,
//!   AsyncAPI, and client behavior against the union of the individual
//!   fixtures;
//! - keeps checked-in manifest snapshots in sync for the TypeScript client
//!   test in `packages/client/tests/contract_safety.test.mjs` (the Rust sweep
//!   never requires Node);
//! - keeps a checked-in, order-independent route inventory so new typed routes
//!   require an explicit, reviewed update;
//! - exercises the CLI's actual AsyncAPI exporter by compiling its module
//!   directly (no cargo or network calls inside tests).

mod fixtures;
mod registry;
mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use keldstone::{App, Ctx, Json, JsonSchema, RouteKind};
use keldstone_client_gen::Language;
use registry::{
    AuditEntry, COMBINED_APP_EXCLUDED, COMBINED_APP_ID, COMBINED_APP_INCLUDED, ClientSupport,
    MANIFEST_VERSION_GAPS, ManifestVersionGapKind, REGISTRY, ROUTER_ALLOWLIST,
};
use serde::Serialize;
use serde_json::Value;

use crate::support::{
    RouteLine, asyncapi_document, discover_public_routers, openapi_operation_count,
    public_router_names, route_keys, schema_route_lines, workspace_root,
};

/// The CLI's AsyncAPI exporter is a private binary module. Compile the same
/// source into this test target so the real exporter, not a copy, is verified.
#[allow(dead_code)]
#[path = "../../../keldstone-cli/src/asyncapi.rs"]
mod cli_asyncapi;

/// The CLI's fallback loader, without the cargo-invoking project exporter path.
///
/// Contract-safety tests always pass an explicit catalog path, but the included
/// module still needs this symbol to compile.
fn load_default(flag: &str) -> Result<Vec<u8>, String> {
    let fallbacks: &[&str] = match flag {
        "--openapi" => &["openapi.json"],
        "--catalog" => &[
            "route-catalog.json",
            "contract-manifest.json",
            "openapi.json",
        ],
        _ => &["contract-manifest.json", "openapi.json"],
    };
    for fallback in fallbacks {
        if let Ok(bytes) = fs::read(fallback) {
            return Ok(bytes);
        }
    }
    Err(format!(
        "no fallback contract file could be read from {}",
        fallbacks.join(", ")
    ))
}

const INVENTORY_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/contract_safety/route-inventory.txt"
);

const TYPESCRIPT_FIXTURES_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/contract_safety/typescript-fixtures.json"
);

fn build_fixture(entry: &AuditEntry) -> App<()> {
    (entry.build)()
        .unwrap_or_else(|error| panic!("fixture `{}` failed to build: {error}", entry.id))
}

fn route_key(line: &RouteLine) -> String {
    format!(
        "{} {} {}",
        line.method,
        line.path,
        line.operation_id.as_deref().unwrap_or("-")
    )
}

fn manifest_route_key(route: &Value) -> String {
    format!(
        "{} {} {}",
        route["method"]
            .as_str()
            .unwrap_or_else(|| panic!("manifest route has no method: {route}")),
        route["path"]
            .as_str()
            .unwrap_or_else(|| panic!("manifest route has no path: {route}")),
        route["operationId"]
            .as_str()
            .unwrap_or_else(|| panic!("manifest route has no operation id: {route}")),
    )
}

fn manifest_routes_by_key(manifest: &Value) -> BTreeMap<String, Value> {
    let routes = manifest["routes"]
        .as_array()
        .unwrap_or_else(|| panic!("manifest has no routes array: {manifest}"));
    let mut by_key = BTreeMap::new();
    for route in routes {
        let key = manifest_route_key(route);
        assert!(
            by_key.insert(key.clone(), route.clone()).is_none(),
            "manifest contains duplicate route key `{key}`"
        );
    }
    by_key
}

/// Whether a successfully lowered catalog route belongs in a manifest version.
///
/// This encodes the intentional version gaps:
/// - v2/v3 export only buffered JSON HTTP routes and omit request streaming;
/// - v4 adds SSE/NDJSON/raw-byte response framing but still omits WebSocket
///   routes and request streaming;
/// - v5 adds WebSocket and request-streaming metadata;
/// - v6 adds error/deprecation metadata to the same route set as v5.
fn manifest_version_includes(version: u32, line: &RouteLine) -> bool {
    if line.contract != "ok" || line.method == "HEAD" || line.method == "OPTIONS" {
        return false;
    }
    match version {
        2 | 3 => {
            line.kind == "typed" && line.response_kind == Some("json") && !line.request_streaming
        }
        4 => line.kind == "typed" && !line.request_streaming,
        5 | 6 => line.kind == "typed" || line.kind == "websocket",
        other => panic!("unsupported manifest version {other}"),
    }
}

fn expected_manifest_route_keys(version: u32, lines: &[RouteLine]) -> BTreeSet<String> {
    lines
        .iter()
        .filter(|line| manifest_version_includes(version, line))
        .map(route_key)
        .collect()
}

fn assert_manifest_version_shape(version: u32, manifest: &Value, label: &str) {
    let routes = manifest["routes"]
        .as_array()
        .unwrap_or_else(|| panic!("manifest v{version} for `{label}` has no routes array"));
    for route in routes {
        let route_label = format!(
            "{} {}",
            route["method"].as_str().unwrap_or("-"),
            route["path"].as_str().unwrap_or("-")
        );
        let input = route["input"]
            .as_object()
            .unwrap_or_else(|| panic!("manifest v{version} `{label}` {route_label}: no input"));
        if version == 2 {
            assert!(
                !input.contains_key("files"),
                "manifest v2 `{label}` {route_label}: input must not contain multipart files"
            );
        } else {
            assert!(
                input.get("files").is_some_and(Value::is_array),
                "manifest v{version} `{label}` {route_label}: input must contain a files array"
            );
        }
        for field in ["path", "query", "headers", "cookies"] {
            let fields = input
                .get(field)
                .and_then(Value::as_array)
                .unwrap_or_else(|| {
                    panic!(
                        "manifest v{version} `{label}` {route_label}: input.{field} is not an array"
                    )
                });
            for field in fields {
                assert!(
                    field.get("constraints").is_some(),
                    "manifest v{version} `{label}` {route_label}: input field has no constraints metadata"
                );
            }
        }
        if version == 2 || version == 3 {
            assert!(
                route.get("responseKind").is_none() && route.get("mediaType").is_none(),
                "manifest v{version} `{label}` {route_label}: must not contain v4 response framing metadata"
            );
        }
        if version == 4 {
            assert!(
                route.get("kind").is_none(),
                "manifest v4 `{label}` {route_label}: must not contain v5 transport kind"
            );
            assert!(
                route["responseKind"].is_string() && route["mediaType"].is_string(),
                "manifest v4 `{label}` {route_label}: missing response framing metadata"
            );
        }
        if version >= 5 {
            let kind = route["kind"].as_str().unwrap_or_else(|| {
                panic!("manifest v{version} `{label}` {route_label}: missing transport kind")
            });
            match kind {
                "http" => {
                    assert!(
                        route["response"].is_object(),
                        "manifest v{version} `{label}` {route_label}: HTTP route has no response"
                    );
                    assert!(
                        route["responseKind"].is_string() && route["mediaType"].is_string(),
                        "manifest v{version} `{label}` {route_label}: HTTP route has no response framing metadata"
                    );
                }
                "websocket" => {
                    assert!(
                        route["websocket"].is_object(),
                        "manifest v{version} `{label}` {route_label}: WebSocket route has no message contract"
                    );
                    assert!(
                        route.get("response").is_none()
                            && route.get("responseKind").is_none()
                            && route.get("mediaType").is_none(),
                        "manifest v{version} `{label}` {route_label}: WebSocket route must not carry HTTP response metadata"
                    );
                }
                other => panic!(
                    "manifest v{version} `{label}` {route_label}: unexpected transport kind `{other}`"
                ),
            }
        }
        if version <= 5 {
            assert!(
                route.get("errors").is_none()
                    && route.get("deprecated").is_none()
                    && route.get("sunset").is_none(),
                "manifest v{version} `{label}` {route_label}: must not contain v6-only error/deprecation metadata"
            );
        }
    }
}

fn strip_keys(mut value: Value, keys: &[&str]) -> Value {
    if let Value::Object(map) = &mut value {
        for key in keys {
            map.remove(*key);
        }
    }
    value
}

fn strip_null_fields(mut value: Value) -> Value {
    if let Value::Object(map) = &mut value {
        map.retain(|_, field| !field.is_null());
    }
    value
}

fn manifest_gap(fixture: &str, version: u32) -> Option<&'static registry::ManifestVersionGap> {
    MANIFEST_VERSION_GAPS
        .iter()
        .find(|gap| gap.fixture == fixture && gap.version == version)
}

fn export_manifest_json(app: &App<()>, version: u32) -> Result<String, String> {
    let result = match version {
        2 => app.contract_manifest_v2_json(),
        3 => app.contract_manifest_v3_json(),
        4 => app.contract_manifest_v4_json(),
        5 => app.contract_manifest_v5_json(),
        6 => app.contract_manifest_v6_json(),
        other => panic!("unsupported manifest version {other}"),
    };
    result.map_err(|error| error.to_string())
}

/// Export and verify manifest v2-v6 for one application.
///
/// Returns the versions that exported successfully. Fixtures with recorded
/// contract errors legitimately fail every version whose route filter includes
/// those routes; the failure must name a recorded route error. Any other
/// older-version failure requires a reviewed [`MANIFEST_VERSION_GAPS`] entry.
fn verify_manifest_versions(
    app: &App<()>,
    lines: &[RouteLine],
    label: &str,
) -> BTreeMap<u32, Value> {
    let recorded_errors: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.contract.strip_prefix("error: "))
        .collect();
    let has_contract_errors = !recorded_errors.is_empty();
    let mut successful = BTreeMap::new();

    for version in 2_u32..=6 {
        let gap = manifest_gap(label, version);
        match export_manifest_json(app, version) {
            Ok(json) => {
                let manifest: Value = serde_json::from_str(&json).unwrap_or_else(|error| {
                    panic!("manifest v{version} for `{label}` is not JSON: {error}")
                });
                assert_eq!(
                    manifest["version"].as_u64(),
                    Some(u64::from(version)),
                    "fixture `{label}` manifest v{version} version field"
                );
                let expected = expected_manifest_route_keys(version, lines);
                let actual = manifest_routes_by_key(&manifest)
                    .into_keys()
                    .collect::<BTreeSet<_>>();
                assert_eq!(
                    actual, expected,
                    "fixture `{label}` manifest v{version} route set drifted; older versions intentionally omit newer route kinds, but every included route must still match the catalog"
                );
                assert_manifest_version_shape(version, &manifest, label);
                if let Some(gap) = gap {
                    match gap.kind {
                        ManifestVersionGapKind::ExportFails(fragment) => panic!(
                            "fixture `{label}` manifest v{version} gap expects failure containing `{fragment}`, but the export succeeded; remove the stale MANIFEST_VERSION_GAPS entry"
                        ),
                        ManifestVersionGapKind::OmitsContractErrors => assert!(
                            has_contract_errors,
                            "fixture `{label}` manifest v{version} gap says contract-error routes are omitted, but the fixture has none; remove the stale MANIFEST_VERSION_GAPS entry"
                        ),
                    }
                } else if has_contract_errors {
                    panic!(
                        "fixture `{label}` manifest v{version} exported successfully while contract-error routes are recorded. If this version's route filter legitimately omits them, add a reviewed MANIFEST_VERSION_GAPS entry with kind OmitsContractErrors."
                    );
                }
                successful.insert(version, manifest);
            }
            Err(message) => {
                if let Some(gap) = gap {
                    match gap.kind {
                        ManifestVersionGapKind::ExportFails(fragment) => assert!(
                            message.contains(fragment),
                            "fixture `{label}` manifest v{version} failed with an error that does not match its reviewed gap fragment `{fragment}`: {message}"
                        ),
                        ManifestVersionGapKind::OmitsContractErrors => panic!(
                            "fixture `{label}` manifest v{version} gap says contract-error routes are omitted, but export failed: {message}"
                        ),
                    }
                } else {
                    assert!(
                        has_contract_errors,
                        "unexpected manifest v{version} failure for fixture `{label}`: {message}\nIf an older version legitimately rejects an unsupported construct, add a reviewed MANIFEST_VERSION_GAPS entry; otherwise fix the contract."
                    );
                    assert!(
                        recorded_errors
                            .iter()
                            .any(|recorded| message.contains(recorded)),
                        "fixture `{label}` manifest v{version} error did not match a recorded route contract error: {message}"
                    );
                }
            }
        }
    }

    verify_manifest_version_relationships(&successful, label);
    successful
}

fn verify_manifest_version_relationships(manifests: &BTreeMap<u32, Value>, label: &str) {
    let by_version: BTreeMap<u32, BTreeMap<String, Value>> = manifests
        .iter()
        .map(|(version, manifest)| (*version, manifest_routes_by_key(manifest)))
        .collect();

    if let (Some(v2), Some(v3)) = (by_version.get(&2), by_version.get(&3)) {
        assert_eq!(
            v2.keys().collect::<Vec<_>>(),
            v3.keys().collect::<Vec<_>>(),
            "fixture `{label}` manifest v3 must contain the same routes as v2 when both export"
        );
        for (key, v2_route) in v2 {
            let mut v3_route = v3[key].clone();
            if let Some(input) = v3_route.get_mut("input").and_then(Value::as_object_mut) {
                input.remove("files");
            }
            assert_eq!(
                &v3_route, v2_route,
                "fixture `{label}` manifest v3 route `{key}` drifted from v2 once v3 multipart files are removed"
            );
        }
    }
    if let (Some(v3), Some(v4)) = (by_version.get(&3), by_version.get(&4)) {
        for (key, v3_route) in v3 {
            let v4_route = v4.get(key).unwrap_or_else(|| {
                panic!("fixture `{label}` manifest v4 omitted v3 route `{key}`")
            });
            assert_eq!(
                strip_keys(v4_route.clone(), &["responseKind", "mediaType"]),
                *v3_route,
                "fixture `{label}` manifest v4 route `{key}` drifted from v3 beyond response framing metadata"
            );
        }
    }
    if let (Some(v4), Some(v5)) = (by_version.get(&4), by_version.get(&5)) {
        for (key, v4_route) in v4 {
            let v5_route = v5.get(key).unwrap_or_else(|| {
                panic!("fixture `{label}` manifest v5 omitted v4 route `{key}`")
            });
            assert_eq!(
                strip_keys(strip_null_fields(v5_route.clone()), &["kind"]),
                strip_null_fields(v4_route.clone()),
                "fixture `{label}` manifest v5 route `{key}` drifted from v4 beyond transport kind"
            );
        }
    }
    if let (Some(v5), Some(v6)) = (by_version.get(&5), by_version.get(&6)) {
        assert_eq!(
            v5.keys().collect::<Vec<_>>(),
            v6.keys().collect::<Vec<_>>(),
            "fixture `{label}` manifest v6 must contain the same routes as v5"
        );
        for (key, v5_route) in v5 {
            let v6_route = v6[key].clone();
            assert_eq!(
                strip_keys(v6_route, &["errors", "deprecated", "sunset"]),
                *v5_route,
                "fixture `{label}` manifest v6 route `{key}` drifted from v5 beyond error/deprecation metadata"
            );
        }
    }
}

fn verify_openapi(app: &App<()>, lines: &[RouteLine], label: &str) {
    let registered_contract_routes = lines
        .iter()
        .filter(|line| line.contract == "ok" || line.contract.starts_with("error: "))
        .count();
    let openapi_json = app
        .openapi_json()
        .unwrap_or_else(|error| panic!("OpenAPI export failed for fixture `{label}`: {error}"));
    let openapi: Value = serde_json::from_str(&openapi_json).expect("OpenAPI document is JSON");
    assert_eq!(
        openapi["openapi"]
            .as_str()
            .map(|version| version.starts_with("3.1")),
        Some(true),
        "fixture `{label}` did not export OpenAPI 3.1"
    );
    assert_eq!(
        openapi_operation_count(&openapi),
        registered_contract_routes,
        "OpenAPI omitted or added operations for fixture `{label}`"
    );
}

fn verify_asyncapi(app: &App<()>, lines: &[RouteLine], label: &str) {
    let catalog = app.route_catalog();
    let asyncapi = asyncapi_document(app)
        .unwrap_or_else(|error| panic!("AsyncAPI export failed for fixture `{label}`: {error}"));
    assert_eq!(
        asyncapi["asyncapi"].as_str(),
        Some("3.0.0"),
        "fixture `{label}` did not export AsyncAPI 3"
    );
    let async_lines: Vec<_> = lines.iter().filter(|line| line.is_async()).collect();
    let operations = asyncapi["operations"]
        .as_object()
        .unwrap_or_else(|| panic!("fixture `{label}` AsyncAPI has no operations object"));
    let channels = asyncapi["channels"]
        .as_object()
        .unwrap_or_else(|| panic!("fixture `{label}` AsyncAPI has no channels object"));
    assert_eq!(
        operations.len(),
        async_lines.len(),
        "fixture `{label}` AsyncAPI operation count"
    );
    assert_eq!(
        channels.len(),
        async_lines.len(),
        "fixture `{label}` AsyncAPI channel count"
    );

    for line in &async_lines {
        let operation_id = line
            .operation_id
            .as_deref()
            .expect("async routes have operation ids");
        let operation = operations.get(operation_id).unwrap_or_else(|| {
            panic!("fixture `{label}` AsyncAPI omitted operation `{operation_id}`")
        });
        let reference = operation["channel"]["$ref"]
            .as_str()
            .unwrap_or_else(|| panic!("operation `{operation_id}` has no channel ref"));
        let channel_key = reference
            .strip_prefix("#/channels/")
            .unwrap_or_else(|| panic!("unexpected channel ref `{reference}`"));
        let channel = channels.get(channel_key).unwrap_or_else(|| {
            panic!("operation `{operation_id}` references missing channel `{channel_key}`")
        });
        assert_eq!(
            channel["x-keldstone-path"].as_str(),
            Some(line.path.as_str()),
            "fixture `{label}` AsyncAPI channel path"
        );
        assert_eq!(
            channel["x-keldstone-method"].as_str(),
            Some(line.method.as_str()),
            "fixture `{label}` AsyncAPI channel method"
        );

        if line.kind == "websocket" {
            assert_eq!(
                channel["x-keldstone-kind"].as_str(),
                Some("websocket"),
                "fixture `{label}` WebSocket channel kind"
            );
            let route = catalog
                .routes()
                .iter()
                .find(|route| route.operation_id.as_deref() == Some(operation_id))
                .expect("catalog route for WebSocket operation");
            if let Some(codec) = route
                .contract
                .as_ref()
                .and_then(|contract| contract.websocket.as_ref())
                .and_then(|websocket| websocket.codec.as_ref())
            {
                assert_eq!(
                    channel["x-keldstone-codec"]["name"].as_str(),
                    Some(codec.name.as_str()),
                    "fixture `{label}` WebSocket codec name"
                );
                assert_eq!(
                    channel["x-keldstone-codec"]["contentType"].as_str(),
                    Some(codec.content_type.as_str()),
                    "fixture `{label}` WebSocket codec content type"
                );
                for suffix in ["ClientMessage", "ServerMessage"] {
                    let message = channel["messages"]
                        .get(format!("{operation_id}{suffix}"))
                        .unwrap_or_else(|| {
                            panic!(
                                "fixture `{label}` AsyncAPI omitted message `{operation_id}{suffix}`"
                            )
                        });
                    assert_eq!(
                        message["contentType"].as_str(),
                        Some(codec.content_type.as_str()),
                        "fixture `{label}` AsyncAPI WebSocket message content type"
                    );
                }
            }
        } else if line.response_kind == Some("sse") {
            assert_eq!(
                channel["x-keldstone-kind"].as_str(),
                Some("streaming-http"),
                "fixture `{label}` SSE channel kind"
            );
            let message = channel["messages"]
                .get(format!("{operation_id}Response"))
                .unwrap_or_else(|| {
                    panic!("fixture `{label}` AsyncAPI omitted SSE response message")
                });
            assert_eq!(
                message["contentType"].as_str(),
                Some("text/event-stream"),
                "fixture `{label}` AsyncAPI SSE content type"
            );
        }
    }
}

fn render_inventory() -> Result<String, String> {
    let mut entries: Vec<&AuditEntry> = REGISTRY.iter().collect();
    entries.sort_by_key(|entry| entry.id);

    let mut output = String::new();
    output.push_str(
        "# Keldstone contract-safety route inventory.\n\
         # Generated by `tests/contract_safety`; do not edit by hand.\n\
         # Regenerate with:\n\
         #   cargo test -p keldstone-docs-examples --test contract_safety -- --ignored regenerate_route_inventory\n\
         # Schema-bearing (typed/WebSocket) routes only. Raw routes and routes with\n\
         # no lowered contract or with contract errors have explicit allowlists in\n\
         # registry.rs and are still checked by the route sweep.\n\
         schema=1\n",
    );

    for entry in entries {
        let app = (entry.build)().map_err(|error| {
            format!(
                "fixture `{}` failed to build while rendering inventory: {error}",
                entry.id
            )
        })?;
        let lines = schema_route_lines(&app);
        output.push_str(&format!(
            "\nfixture={} crate={} router={}\n",
            entry.id,
            entry.crate_name,
            entry.router.unwrap_or("-")
        ));
        if lines.is_empty() {
            output.push_str("# no schema-bearing routes\n");
        }
        for line in lines {
            output.push_str(&line.render());
            output.push('\n');
        }
    }
    Ok(output)
}

fn manifest_operation_ids(manifest: &Value) -> Vec<String> {
    manifest["routes"]
        .as_array()
        .unwrap_or_else(|| panic!("manifest has no routes array: {manifest}"))
        .iter()
        .map(|route| {
            route["operationId"]
                .as_str()
                .unwrap_or_else(|| panic!("manifest route has no operation id: {route}"))
                .to_owned()
        })
        .collect()
}

fn typescript_fixture_entry(
    id: String,
    fixture: &str,
    version: u32,
    exported: Result<String, String>,
    gap_reason: Option<&str>,
) -> Value {
    match exported {
        Ok(json) => {
            assert!(
                gap_reason.is_none(),
                "TypeScript fixture `{id}` declares a generation gap but its manifest exported"
            );
            let manifest: Value = serde_json::from_str(&json).unwrap_or_else(|error| {
                panic!("manifest v{version} for `{fixture}` is not JSON: {error}")
            });
            assert_eq!(
                manifest["version"].as_u64(),
                Some(u64::from(version)),
                "TypeScript fixture `{id}` manifest version"
            );
            let operations = manifest_operation_ids(&manifest);
            let manifest_json =
                serde_json::to_string(&manifest).expect("manifest re-serializes as JSON");
            serde_json::json!({
                "id": id,
                "fixture": fixture,
                "manifestVersion": version,
                "manifestJson": manifest_json,
                "gapReason": Value::Null,
                "expectedOperations": operations,
            })
        }
        Err(error) => {
            let reason = gap_reason.unwrap_or_else(|| {
                panic!(
                    "TypeScript fixture `{id}` has no manifest but is not marked with a reviewed gap reason: {error}"
                )
            });
            serde_json::json!({
                "id": id,
                "fixture": fixture,
                "manifestVersion": version,
                "manifestJson": Value::Null,
                "gapReason": reason,
                "manifestError": error,
                "expectedOperations": [],
            })
        }
    }
}

/// Render the checked-in manifest snapshots consumed by the TypeScript client
/// test in `packages/client/tests/contract_safety.test.mjs`.
///
/// Every registry fixture contributes its manifest v6 (or the recorded export
/// error when no manifest exists). The combined app contributes v2-v6 so the
/// Node test exercises every manifest version's real route shapes.
fn render_typescript_fixtures() -> Result<String, String> {
    let mut entries = Vec::new();
    for entry in REGISTRY {
        let app = (entry.build)()?;
        let exported = export_manifest_json(&app, 6);
        let gap_reason = match entry.client {
            ClientSupport::NotApplicable(reason) => Some(reason),
            _ => None,
        };
        entries.push(typescript_fixture_entry(
            format!("{}@v6", entry.id),
            entry.id,
            6,
            exported,
            gap_reason,
        ));
    }

    let combined = fixtures::combined_app()?;
    for version in 2_u32..=6 {
        let exported = export_manifest_json(&combined, version);
        entries.push(typescript_fixture_entry(
            format!("{COMBINED_APP_ID}@v{version}"),
            COMBINED_APP_ID,
            version,
            exported,
            None,
        ));
    }

    let document = serde_json::json!({
        "schemaVersion": 1,
        "description": "Generated by the contract-safety sweep. Per-fixture v6 manifests cover every registered router; combined-app v2-v6 manifests cover the older manifest shapes consumed by the TypeScript generator. Manifests are compact JSON strings to keep the snapshot reviewable. Consumed by packages/client/tests/contract_safety.test.mjs.",
        "generatedBy": "cargo test -p keldstone-docs-examples --test contract_safety -- --ignored regenerate_typescript_fixtures",
        "entries": entries,
    });
    let mut rendered = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("cannot serialize TypeScript manifest fixtures: {error}"))?;
    rendered.push('\n');
    Ok(rendered)
}

fn first_difference(actual: &str, expected: &str) -> String {
    for (index, (actual_line, expected_line)) in actual.lines().zip(expected.lines()).enumerate() {
        if actual_line != expected_line {
            return format!(
                "first difference at line {}:\n  expected: {expected_line}\n  actual:   {actual_line}",
                index + 1
            );
        }
    }
    let actual_lines = actual.lines().count();
    let expected_lines = expected.lines().count();
    format!("expected {expected_lines} lines, actual {actual_lines} lines")
}

fn set_of(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|key| (*key).to_owned()).collect()
}

#[test]
fn route_inventory_is_current() {
    let actual = render_inventory().expect("route inventory renders");
    let expected = fs::read_to_string(INVENTORY_PATH).unwrap_or_else(|error| {
        panic!(
            "missing {}: {error}. Regenerate it with `cargo test -p keldstone-docs-examples --test contract_safety -- --ignored regenerate_route_inventory`",
            INVENTORY_PATH
        )
    });
    assert!(
        actual == expected,
        "the checked-in route inventory is stale; review the route changes and regenerate it.\n{}",
        first_difference(&actual, &expected)
    );
}

#[test]
#[ignore = "regenerates tests/contract_safety/route-inventory.txt"]
fn regenerate_route_inventory() {
    let rendered = render_inventory().expect("route inventory renders");
    fs::write(INVENTORY_PATH, rendered).expect("write route inventory");
}

#[test]
fn typescript_manifest_fixtures_are_current() {
    let actual = render_typescript_fixtures().expect("TypeScript manifest fixtures render");
    let expected = fs::read_to_string(TYPESCRIPT_FIXTURES_PATH).unwrap_or_else(|error| {
        panic!(
            "missing {TYPESCRIPT_FIXTURES_PATH}: {error}. Regenerate it with `cargo test -p keldstone-docs-examples --test contract_safety -- --ignored regenerate_typescript_fixtures`"
        )
    });
    assert!(
        actual == expected,
        "the checked-in TypeScript manifest fixtures are stale; review the manifest changes and regenerate them.\n{}",
        first_difference(&actual, &expected)
    );
}

#[test]
#[ignore = "regenerates tests/contract_safety/typescript-fixtures.json"]
fn regenerate_typescript_fixtures() {
    let rendered = render_typescript_fixtures().expect("TypeScript manifest fixtures render");
    fs::write(TYPESCRIPT_FIXTURES_PATH, rendered).expect("write TypeScript manifest fixtures");
}

#[test]
fn combined_app_and_manifest_gap_allowlists_are_valid() {
    let registry_ids: BTreeSet<&str> = REGISTRY.iter().map(|entry| entry.id).collect();
    let included: BTreeSet<&str> = COMBINED_APP_INCLUDED.iter().copied().collect();
    let excluded: BTreeSet<&str> = COMBINED_APP_EXCLUDED
        .iter()
        .map(|exclusion| exclusion.fixture)
        .collect();
    assert_eq!(
        included.len(),
        COMBINED_APP_INCLUDED.len(),
        "COMBINED_APP_INCLUDED contains duplicates"
    );
    assert_eq!(
        excluded.len(),
        COMBINED_APP_EXCLUDED.len(),
        "COMBINED_APP_EXCLUDED contains duplicates"
    );
    assert!(
        included.is_disjoint(&excluded),
        "a fixture is both included in and excluded from the combined app: {:?}",
        included.intersection(&excluded).collect::<Vec<_>>()
    );
    let covered: BTreeSet<&str> = included.union(&excluded).copied().collect();
    assert_eq!(
        covered, registry_ids,
        "every registry fixture must be either mounted by the combined app or explicitly excluded with a reason"
    );
    for exclusion in COMBINED_APP_EXCLUDED {
        assert!(
            !exclusion.reason.trim().is_empty(),
            "combined-app exclusion for `{}` has no reason",
            exclusion.fixture
        );
    }

    let mut seen_gaps = BTreeSet::new();
    for gap in MANIFEST_VERSION_GAPS {
        assert!(
            registry_ids.contains(gap.fixture) || gap.fixture == COMBINED_APP_ID,
            "manifest version gap names unknown fixture `{}`",
            gap.fixture
        );
        assert!(
            (2..=5).contains(&gap.version),
            "manifest version gap for `{}` names v{}; v6 must always export or match a recorded contract error",
            gap.fixture,
            gap.version
        );
        assert!(
            !gap.reason.trim().is_empty(),
            "manifest version gap for `{}` v{} has no reason",
            gap.fixture,
            gap.version
        );
        if let ManifestVersionGapKind::ExportFails(fragment) = gap.kind {
            assert!(
                !fragment.trim().is_empty(),
                "manifest version gap for `{}` v{} has no expected error fragment",
                gap.fixture,
                gap.version
            );
        }
        assert!(
            seen_gaps.insert((gap.fixture, gap.version)),
            "duplicate manifest version gap for `{}` v{}",
            gap.fixture,
            gap.version
        );
    }
}

#[test]
fn registry_ids_and_router_entries_are_unique() {
    let mut ids = BTreeSet::new();
    for entry in REGISTRY {
        assert!(
            ids.insert(entry.id),
            "duplicate audit fixture id `{}`",
            entry.id
        );
        if !entry.schema_bearing {
            assert!(
                !entry.not_schema_reason.trim().is_empty(),
                "fixture `{}` is marked not schema-bearing without a reason",
                entry.id
            );
        }
        assert!(
            !entry.notes.trim().is_empty(),
            "fixture `{}` has no audit note",
            entry.id
        );
    }

    let mut routers = BTreeSet::new();
    for entry in REGISTRY {
        if let Some(router) = entry.router {
            assert!(
                routers.insert((entry.crate_name, router)),
                "router `{}::{}` is registered more than once",
                entry.crate_name,
                router
            );
        }
    }
}

#[test]
fn every_public_router_is_registered_or_allowlisted() {
    let root = workspace_root().expect("workspace root");
    let discovered = discover_public_routers(&root).expect("source scan");
    let discovered_keys: BTreeSet<(String, String)> = discovered
        .iter()
        .map(|found| (found.crate_name.clone(), found.router.clone()))
        .collect();

    let registered_keys: BTreeSet<(String, String)> = REGISTRY
        .iter()
        .filter_map(|entry| {
            entry
                .router
                .map(|router| (entry.crate_name.to_owned(), router.to_owned()))
        })
        .collect();
    let allowlisted_keys: BTreeSet<(String, String)> = ROUTER_ALLOWLIST
        .iter()
        .map(|allowed| (allowed.crate_name.to_owned(), allowed.router.to_owned()))
        .collect();
    for allowed in ROUTER_ALLOWLIST {
        assert!(
            !allowed.reason.trim().is_empty(),
            "router allowlist entry `{}::{}` has no reason",
            allowed.crate_name,
            allowed.router
        );
    }

    let mut uncovered = Vec::new();
    for found in &discovered {
        let key = (found.crate_name.clone(), found.router.clone());
        if !registered_keys.contains(&key) && !allowlisted_keys.contains(&key) {
            uncovered.push(format!(
                "{}::{} ({})",
                found.crate_name, found.router, found.file
            ));
        }
    }
    assert!(
        uncovered.is_empty(),
        "new public router types must be added to the contract audit registry (or explicitly allowlisted with a reason):\n{}",
        uncovered.join("\n")
    );

    let stale_registered: Vec<_> = registered_keys
        .difference(&discovered_keys)
        .map(|(crate_name, router)| format!("{crate_name}::{router}"))
        .collect();
    assert!(
        stale_registered.is_empty(),
        "the audit registry names routers that no longer exist:\n{}",
        stale_registered.join("\n")
    );

    let stale_allowlist: Vec<_> = allowlisted_keys
        .difference(&discovered_keys)
        .map(|(crate_name, router)| format!("{crate_name}::{router}"))
        .collect();
    assert!(
        stale_allowlist.is_empty(),
        "the router allowlist names routers that no longer exist:\n{}",
        stale_allowlist.join("\n")
    );
}

#[test]
fn source_scanner_ignores_comments_strings_and_private_structs() {
    let source = r##"
// pub struct CommentRouter {}
/* pub struct BlockCommentRouter {} */
const TEXT: &str = "pub struct StringRouter {}";
const RAW: &str = r#"pub struct RawStringRouter {}"#;
pub(crate) struct CrateRouter {}
pub(super) struct SuperRouter {}
struct PrivateRouter {}
pub struct GoodRouter<T> {}
pub
struct MultilineRouter;
pub struct Router;
pub struct Helper;
"##;
    let mut names = public_router_names(source);
    names.sort();
    assert_eq!(
        names,
        vec![
            "GoodRouter".to_owned(),
            "MultilineRouter".to_owned(),
            "Router".to_owned()
        ]
    );
}

#[test]
fn raw_routes_are_explicitly_allowlisted() {
    for entry in REGISTRY {
        let app = build_fixture(entry);
        let actual = route_keys(&app, |route| route.kind == RouteKind::Raw);
        let expected = set_of(entry.raw_routes);
        assert_eq!(
            actual, expected,
            "raw-route allowlist drift for fixture `{}`; add reviewed routes and a reason",
            entry.id
        );
        if !expected.is_empty() {
            assert!(
                !entry.raw_reason.trim().is_empty(),
                "fixture `{}` allowlists raw routes without a reason",
                entry.id
            );
        }

        let catalog = app.route_catalog();
        for route in catalog
            .routes()
            .iter()
            .filter(|route| route.kind == RouteKind::Raw)
        {
            assert!(
                route.contract.is_none() && route.contract_error.is_none(),
                "raw route {} {} must not participate in the typed contract for fixture `{}`",
                route.method,
                route.path,
                entry.id
            );
            assert!(
                route.operation_id.is_none(),
                "raw route {} {} unexpectedly has an operation id for fixture `{}`",
                route.method,
                route.path,
                entry.id
            );
        }

        if !entry.schema_bearing {
            assert!(
                schema_route_lines(&app).is_empty(),
                "fixture `{}` is marked not schema-bearing but has schema-bearing routes",
                entry.id
            );
        }
    }
}

#[test]
fn route_sweep_exports_contracts_asyncapi_and_clients() {
    for entry in REGISTRY {
        let app = build_fixture(entry);
        let lines = schema_route_lines(&app);

        // Explicitly allowlisted contract-less typed routes and lowering errors.
        let actual_contractless: BTreeSet<String> = lines
            .iter()
            .filter(|line| line.contract == "missing")
            .map(|line| format!("{} {}", line.method, line.path))
            .collect();
        let expected_contractless = set_of(entry.contractless_routes);
        assert_eq!(
            actual_contractless, expected_contractless,
            "typed routes without a lowered contract changed for fixture `{}`; review and allowlist them with a reason",
            entry.id
        );
        if !expected_contractless.is_empty() {
            assert!(
                !entry.contractless_reason.trim().is_empty(),
                "fixture `{}` allowlists contract-less typed routes without a reason",
                entry.id
            );
        }

        let actual_contract_errors: BTreeSet<String> = lines
            .iter()
            .filter(|line| line.contract.starts_with("error: "))
            .map(|line| format!("{} {}", line.method, line.path))
            .collect();
        let expected_contract_errors = set_of(entry.contract_error_routes);
        assert_eq!(
            actual_contract_errors, expected_contract_errors,
            "contract-error routes changed for fixture `{}`; review the known debt list and its reason",
            entry.id
        );
        if !expected_contract_errors.is_empty() {
            assert!(
                !entry.contract_error_reason.trim().is_empty(),
                "fixture `{}` allowlists contract errors without a reason",
                entry.id
            );
        }

        let contract_routes = lines.iter().filter(|line| line.contract == "ok").count();
        let recorded_errors: Vec<&str> = lines
            .iter()
            .filter_map(|line| line.contract.strip_prefix("error: "))
            .collect();

        // Full contract manifest v6 export.
        match app.contract_manifest_v6() {
            Ok(manifest) => {
                assert!(
                    expected_contract_errors.is_empty(),
                    "fixture `{}` has recorded contract errors but manifest v6 exported successfully",
                    entry.id
                );
                assert_eq!(
                    manifest.version, 6,
                    "fixture `{}` manifest version",
                    entry.id
                );
                assert_eq!(
                    manifest.routes.len(),
                    contract_routes,
                    "manifest v6 omitted or added routes for fixture `{}` (raw and contract-less routes must stay excluded)",
                    entry.id
                );
            }
            Err(error) => {
                assert!(
                    !expected_contract_errors.is_empty(),
                    "unexpected manifest v6 failure for fixture `{}`: {error}",
                    entry.id
                );
                let message = error.to_string();
                assert!(
                    recorded_errors
                        .iter()
                        .any(|recorded| message.contains(recorded)),
                    "fixture `{}` manifest error did not match a recorded route error: {message}",
                    entry.id
                );
            }
        }

        // OpenAPI 3.1 export must succeed and include exactly the contract-bearing routes.
        verify_openapi(&app, &lines, entry.id);

        // AsyncAPI export through the CLI's actual implementation.
        verify_asyncapi(&app, &lines, entry.id);
        let async_lines: Vec<_> = lines.iter().filter(|line| line.is_async()).collect();
        assert_eq!(
            entry.has_async_routes,
            !async_lines.is_empty(),
            "async-route classification drifted for fixture `{}`; update the audit registry and rerun the sweep",
            entry.id
        );

        // Rust and Python client generation for the manifest (where applicable).
        match entry.client {
            ClientSupport::Supported => {
                let manifest = app.contract_manifest_v6_json().unwrap_or_else(|error| {
                    panic!("fixture `{}` has no manifest: {error}", entry.id)
                });
                for language in [Language::Rust, Language::Python] {
                    let generated = keldstone_client_gen::generate_manifest_v6_with_language(
                        &manifest, language,
                    )
                    .unwrap_or_else(|error| {
                        panic!(
                            "fixture `{}` {} client generation failed: {error}",
                            entry.id, language
                        )
                    });
                    assert_eq!(
                        generated.operation_count(),
                        contract_routes,
                        "fixture `{}` {} client operation count",
                        entry.id,
                        language
                    );
                }
            }
            ClientSupport::Unsupported(fragment) => {
                let manifest = app.contract_manifest_v6_json().unwrap_or_else(|error| {
                    panic!("fixture `{}` has no manifest: {error}", entry.id)
                });
                assert!(
                    !fragment.is_empty(),
                    "fixture `{}` must name the expected client-generation error",
                    entry.id
                );
                for language in [Language::Rust, Language::Python] {
                    let error = keldstone_client_gen::generate_manifest_v6_with_language(
                        &manifest, language,
                    )
                    .expect_err("client generation must reject unsupported routes");
                    assert!(
                        error.to_string().contains(fragment),
                        "fixture `{}` {} client error did not contain `{fragment}`: {error}",
                        entry.id,
                        language
                    );
                }
            }
            ClientSupport::NotApplicable(reason) => {
                assert!(
                    !reason.trim().is_empty(),
                    "fixture `{}` marked client generation not applicable without a reason",
                    entry.id
                );
                assert!(
                    !expected_contract_errors.is_empty(),
                    "fixture `{}` is marked not applicable but has no recorded contract errors: {reason}",
                    entry.id
                );
            }
        }
    }
}

#[test]
fn route_sweep_exports_manifest_versions_v2_to_v6() {
    for entry in REGISTRY {
        let app = build_fixture(entry);
        let lines = schema_route_lines(&app);
        verify_manifest_versions(&app, &lines, entry.id);
    }
}

#[test]
fn combined_app_verifies_catalog_manifests_openapi_asyncapi_and_clients() {
    let app = fixtures::combined_app().expect("combined app fixture builds");
    let combined_lines = schema_route_lines(&app);
    let combined_raw_routes = route_keys(&app, |route| route.kind == RouteKind::Raw);

    let included: Vec<&AuditEntry> = REGISTRY
        .iter()
        .filter(|entry| COMBINED_APP_INCLUDED.contains(&entry.id))
        .collect();
    let mut union_lines: BTreeMap<String, RouteLine> = BTreeMap::new();
    let mut union_raw_routes = BTreeSet::new();
    let mut union_manifests: BTreeMap<u32, BTreeMap<String, Value>> = (2_u32..=6)
        .map(|version| (version, BTreeMap::new()))
        .collect();

    for entry in &included {
        let fixture_app = build_fixture(entry);
        let lines = schema_route_lines(&fixture_app);
        let manifests = verify_manifest_versions(&fixture_app, &lines, entry.id);
        for line in &lines {
            let key = route_key(line);
            assert!(
                union_lines.insert(key.clone(), line.clone()).is_none(),
                "combined app route catalog collides on `{key}` while merging fixture `{}`",
                entry.id
            );
        }
        union_raw_routes.extend(route_keys(&fixture_app, |route| {
            route.kind == RouteKind::Raw
        }));
        for version in 2_u32..=6 {
            let manifest = manifests.get(&version).unwrap_or_else(|| {
                panic!(
                    "included fixture `{}` did not export manifest v{version}",
                    entry.id
                )
            });
            let union = union_manifests
                .get_mut(&version)
                .expect("every tested version has a union map");
            for (key, route) in manifest_routes_by_key(manifest) {
                assert!(
                    union.insert(key.clone(), route).is_none(),
                    "combined app manifest v{version} collides on route `{key}` while merging fixture `{}`",
                    entry.id
                );
            }
        }
    }

    let combined_lines_by_key: BTreeMap<String, RouteLine> = combined_lines
        .iter()
        .map(|line| (route_key(line), line.clone()))
        .collect();
    assert_eq!(
        combined_lines_by_key.len(),
        combined_lines.len(),
        "combined app route catalog contains duplicate route keys"
    );
    assert_eq!(
        combined_lines_by_key, union_lines,
        "combined app route catalog is not the union of the included fixture catalogs"
    );
    assert_eq!(
        combined_raw_routes, union_raw_routes,
        "combined app raw routes are not the union of the included fixture raw routes"
    );

    let combined_manifests = verify_manifest_versions(&app, &combined_lines, COMBINED_APP_ID);
    for version in 2_u32..=6 {
        let combined_routes = manifest_routes_by_key(
            combined_manifests
                .get(&version)
                .unwrap_or_else(|| panic!("combined app did not export manifest v{version}")),
        );
        assert_eq!(
            combined_routes, union_manifests[&version],
            "combined app manifest v{version} is not the union of the included fixture manifests"
        );
    }

    verify_openapi(&app, &combined_lines, COMBINED_APP_ID);
    verify_asyncapi(&app, &combined_lines, COMBINED_APP_ID);

    let manifest = app
        .contract_manifest_v6_json()
        .expect("combined app exports manifest v6");
    let unsupported: Vec<&str> = included
        .iter()
        .filter_map(|entry| match entry.client {
            ClientSupport::Unsupported(fragment) => Some(fragment),
            _ => None,
        })
        .collect();
    assert!(
        !unsupported.is_empty(),
        "combined app should include at least one route that Rust/Python client generation rejects"
    );
    for language in [Language::Rust, Language::Python] {
        let error = keldstone_client_gen::generate_manifest_v6_with_language(&manifest, language)
            .expect_err("combined app client generation must reject streaming/WebSocket routes");
        let message = error.to_string();
        assert!(
            unsupported
                .iter()
                .any(|fragment| message.contains(fragment)),
            "combined app {language} client error did not identify an expected unsupported route: {message}"
        );
    }
}

#[derive(Serialize, JsonSchema)]
struct UnsafeCounter {
    total: u64,
}

async fn unsafe_counter(_ctx: Ctx<(), ()>) -> Json<UnsafeCounter> {
    Json(UnsafeCounter { total: u64::MAX })
}

#[test]
fn unsafe_integer_formats_fail_with_a_clear_contract_error() {
    let mut app = App::new(());
    app.get("/unsafe-count")
        .input::<()>()
        .operation_id("unsafeCount")
        .handle(unsafe_counter)
        .expect("register unsafe integer route");

    let catalog = app.route_catalog();
    let route = catalog
        .routes()
        .iter()
        .find(|route| route.path == "/unsafe-count")
        .expect("unsafe route in catalog");
    assert!(
        route.contract.is_none(),
        "unsafe integer route must not lower to a contract"
    );
    let catalog_error = route
        .contract_error
        .as_deref()
        .expect("unsafe integer route has a contract error");
    assert!(
        catalog_error.contains("uint64"),
        "contract error must name the unsafe format: {catalog_error}"
    );
    assert!(
        catalog_error.contains("JavaScript safe integer range"),
        "contract error must explain the safe range: {catalog_error}"
    );

    let manifest_error = app
        .contract_manifest_v6()
        .expect_err("manifest v6 must reject an unsafe integer");
    let manifest_message = manifest_error.to_string();
    assert!(
        manifest_message.contains("uint64")
            && manifest_message.contains("JavaScript safe integer range"),
        "manifest v6 error must be explicit: {manifest_message}"
    );

    // OpenAPI 3.1 can represent `uint64`, so export succeeds; it must retain
    // the unsafe format rather than silently coercing it. The strict
    // JavaScript-safe gate is the manifest v6/client-generation path above.
    let openapi = app
        .openapi_json()
        .expect("OpenAPI 3.1 export retains the unsafe integer format");
    let document: serde_json::Value =
        serde_json::from_str(&openapi).expect("OpenAPI document is JSON");
    assert_eq!(
        document["paths"]["/unsafe-count"]["get"]["responses"]["200"]["content"]["application/json"]
            ["schema"]["properties"]["total"]["format"]
            .as_str(),
        Some("uint64"),
        "OpenAPI must preserve the unsafe integer format for downstream consumers"
    );
}
