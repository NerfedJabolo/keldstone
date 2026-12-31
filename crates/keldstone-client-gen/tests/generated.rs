mod common;

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Output};

use common::{
    MANIFEST_FIXTURE, MIXED_MANIFEST_FIXTURE, MIXED_OPENAPI_FIXTURE, OPENAPI_FIXTURE, RUNTIME_TEST,
    TempDir, shared_cargo_target, workspace_crate,
};
use keldstone_client_gen::{GenerationOptions, generate_client, generate_client_with_options};
use serde_json::{Value, json};

fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn write_project_manifest(temp: &TempDir, package: &str, test_dependencies: bool) {
    let http_client = workspace_crate("keldstone-http-client");
    let http_client = http_client.to_string_lossy().replace('\\', "/");
    let dev_dependencies = if test_dependencies {
        "\n[dev-dependencies]\ntokio = { version = \"1\", features = [\"macros\", \"rt\", \"net\", \"io-util\"] }\n"
    } else {
        ""
    };
    let manifest = format!(
        "[package]\n\
         name = \"{package}\"\n\
         version = \"0.0.0\"\n\
         edition = \"2024\"\n\
         \n\
         [workspace]\n\
         \n\
         [dependencies]\n\
         keldstone-http-client = {{ path = \"{http_client}\", default-features = false }}\n\
         serde = {{ version = \"1\", features = [\"derive\"] }}\n\
         serde_json = \"1\"\n\
         {dev_dependencies}"
    );
    temp.write("Cargo.toml", &manifest);
}

fn run_cargo(project: &Path, target: &Path, args: &[&str]) -> Output {
    Command::new(cargo())
        .args(args)
        .current_dir(project)
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_TERM_COLOR", "never")
        .output()
        .unwrap_or_else(|error| panic!("cannot run cargo: {error}"))
}

fn assert_cargo_succeeds(project: &Path, target: &Path, command: &str) {
    let offline = run_cargo(project, target, &[command, "--offline", "--quiet"]);
    if offline.status.success() {
        return;
    }
    let online = run_cargo(project, target, &[command, "--quiet"]);
    assert!(
        online.status.success(),
        "{command} failed in generated project {}.\n\
         offline attempt:\n{}{}\n\
         online attempt:\n{}{}",
        project.display(),
        String::from_utf8_lossy(&offline.stdout),
        String::from_utf8_lossy(&offline.stderr),
        String::from_utf8_lossy(&online.stdout),
        String::from_utf8_lossy(&online.stderr),
    );
}

#[test]
fn generated_clients_compile_in_a_temporary_cargo_project() {
    let temp = TempDir::new("compile");
    write_project_manifest(&temp, "generated-client-compile", false);
    temp.write(
        "src/lib.rs",
        "#![deny(missing_docs, warnings)]\n//! Generated-client compile fixture.\n\n/// Manifest-generated client module.\npub mod manifest_client;\n/// OpenAPI-generated client module.\npub mod openapi_client;\n/// Mixed manifest-generated client module.\npub mod mixed_manifest_client;\n/// Mixed OpenAPI-generated client module.\npub mod mixed_openapi_client;\n/// Manifest-generated client with normalized operation metadata.\npub mod tagged_client;\n",
    );
    temp.write(
        "src/manifest_client.rs",
        generate_client(MANIFEST_FIXTURE).unwrap().source(),
    );
    temp.write(
        "src/openapi_client.rs",
        generate_client(OPENAPI_FIXTURE).unwrap().source(),
    );
    let mixed_options = GenerationOptions {
        skip_unsupported: true,
    };
    temp.write(
        "src/mixed_manifest_client.rs",
        generate_client_with_options(MIXED_MANIFEST_FIXTURE, mixed_options)
            .unwrap()
            .source(),
    );
    temp.write(
        "src/mixed_openapi_client.rs",
        generate_client_with_options(MIXED_OPENAPI_FIXTURE, mixed_options)
            .unwrap()
            .source(),
    );
    let mut tagged: Value = serde_json::from_str(MANIFEST_FIXTURE).unwrap();
    tagged["routes"][0]["tags"] =
        json!(["admin\n/// pub async fn injected() {}", "ops\u{7}\t/team"]);
    temp.write(
        "src/tagged_client.rs",
        generate_client(&serde_json::to_string(&tagged).unwrap())
            .unwrap()
            .source(),
    );
    assert_cargo_succeeds(temp.path(), &shared_cargo_target(), "check");
}

#[test]
fn generated_client_runtime_tests_pass_against_a_local_server() {
    let temp = TempDir::new("runtime");
    write_project_manifest(&temp, "generated-client-runtime", true);
    temp.write("src/lib.rs", "pub mod manifest_client;\n");
    temp.write(
        "src/manifest_client.rs",
        generate_client(MANIFEST_FIXTURE).unwrap().source(),
    );
    temp.write("tests/runtime.rs", RUNTIME_TEST);
    assert_cargo_succeeds(temp.path(), &shared_cargo_target(), "test");
}
