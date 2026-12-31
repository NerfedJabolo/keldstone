#![cfg(feature = "form")]

use keldstone::{App, Ctx, Input, Json, JsonSchema, MultipartForm, MultipartLimits, Upload};
use serde::{Deserialize, Serialize};

use support::{TestServer, send};

mod support;

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
struct Metadata {
    name: String,
}

#[derive(Input)]
struct UploadInput {
    #[input(body, format = "multipart")]
    metadata: Metadata,
    #[input(file)]
    avatar: Upload,
    #[input(file = "attachments")]
    attachments: Vec<Upload>,
}

#[derive(Input)]
struct FileOnlyInput {
    #[input(file)]
    file: Upload,
}

#[derive(Input)]
struct OptionalFilesInput {
    #[input(file)]
    optional: Option<Upload>,
    #[input(file = "many")]
    many: Vec<Upload>,
}

#[derive(Serialize, JsonSchema)]
struct OptionalFilesResult {
    present: bool,
    many: u32,
}

#[derive(Serialize, JsonSchema)]
struct UploadResult {
    name: String,
    avatar_file: Option<String>,
    avatar_content_type: Option<String>,
    avatar_len: u32,
    avatar_text: String,
    attachments: Vec<String>,
}

async fn upload(ctx: Ctx<UploadInput, ()>) -> Json<UploadResult> {
    let avatar = ctx.avatar.clone();
    let mut attachments = Vec::new();
    for attachment in &ctx.attachments {
        attachments.push(format!(
            "{}:{}",
            attachment.file_name().unwrap_or(""),
            String::from_utf8(attachment.read_all().await.unwrap()).unwrap()
        ));
    }
    Json(UploadResult {
        name: ctx.metadata.name.clone(),
        avatar_file: avatar.file_name().map(str::to_owned),
        avatar_content_type: avatar.content_type().map(str::to_owned),
        avatar_len: avatar.len() as u32,
        avatar_text: String::from_utf8(avatar.read_all().await.unwrap()).unwrap(),
        attachments,
    })
}

async fn file_only(ctx: Ctx<FileOnlyInput, ()>) -> Json<String> {
    Json(String::from_utf8(ctx.file.read_all().await.unwrap()).expect("file body is UTF-8"))
}

async fn optional_files(ctx: Ctx<OptionalFilesInput, ()>) -> Json<OptionalFilesResult> {
    Json(OptionalFilesResult {
        present: ctx.optional.is_some(),
        many: ctx.many.len() as u32,
    })
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.post("/upload")
        .input::<UploadInput>()
        .handle(upload)
        .unwrap();
    app.post("/file")
        .input::<FileOnlyInput>()
        .handle(file_only)
        .unwrap();
    app.post("/optional")
        .input::<OptionalFilesInput>()
        .handle(optional_files)
        .unwrap();
    app
}

fn multipart_body(parts: impl IntoIterator<Item = String>) -> String {
    let boundary = "keldstone-file-boundary";
    let mut body = String::new();
    for part in parts {
        body.push_str("--");
        body.push_str(boundary);
        body.push_str("\r\n");
        body.push_str(&part);
        body.push_str("\r\n");
    }
    body.push_str("--");
    body.push_str(boundary);
    body.push_str("--\r\n");
    body
}

#[tokio::test]
async fn typed_multipart_files_round_trip_with_text_fields() {
    let server = TestServer::start(app()).await;
    let body = multipart_body([
        "Content-Disposition: form-data; name=\"name\"\r\n\r\nAda".to_owned(),
        "Content-Disposition: form-data; name=\"avatar\"; filename=\"avatar.txt\"\r\nContent-Type: text/plain\r\n\r\navatar".to_owned(),
        "Content-Disposition: form-data; name=\"attachments\"; filename=\"one.txt\"\r\nContent-Type: text/plain\r\n\r\none".to_owned(),
        "Content-Disposition: form-data; name=\"attachments\"; filename=\"two.txt\"\r\nContent-Type: text/plain\r\n\r\ntwo".to_owned(),
    ]);
    let response = send(
        server.addr,
        "POST",
        "/upload",
        &[(
            "Content-Type",
            "multipart/form-data; boundary=keldstone-file-boundary",
        )],
        body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 200);
    let result: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(result["name"], "Ada");
    assert_eq!(result["avatar_file"], "avatar.txt");
    assert_eq!(result["avatar_content_type"], "text/plain");
    assert_eq!(result["avatar_len"], 6);
    assert_eq!(result["avatar_text"], "avatar");
    assert_eq!(
        result["attachments"],
        serde_json::json!(["one.txt:one", "two.txt:two"])
    );
    server.stop().await;
}

#[tokio::test]
async fn typed_multipart_file_only_and_missing_fields_fail_cleanly() {
    let server = TestServer::start(app()).await;
    let body = multipart_body([
        "Content-Disposition: form-data; name=\"file\"; filename=\"only.txt\"\r\nContent-Type: text/plain\r\n\r\nonly".to_owned(),
    ]);
    let response = send(
        server.addr,
        "POST",
        "/file",
        &[(
            "Content-Type",
            "multipart/form-data; boundary=keldstone-file-boundary",
        )],
        body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.text().unwrap(), "\"only\"");

    let body =
        multipart_body(["Content-Disposition: form-data; name=\"name\"\r\n\r\nAda".to_owned()]);
    let response = send(
        server.addr,
        "POST",
        "/upload",
        &[(
            "Content-Type",
            "multipart/form-data; boundary=keldstone-file-boundary",
        )],
        body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 400);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["errors"][0]["pointer"], "#/body/avatar");
    server.stop().await;
}

#[test]
fn manifest_v3_exports_file_fields_and_v2_rejects_them() {
    let app = app();
    let manifest = app.contract_manifest_v3().unwrap();
    assert_eq!(manifest.version, keldstone::MANIFEST_VERSION_V3);
    let route = manifest
        .routes
        .iter()
        .find(|route| route.path == "/upload")
        .expect("upload route");
    assert_eq!(route.input.body.as_ref().unwrap().format, "multipart");
    assert_eq!(
        route
            .input
            .files
            .iter()
            .map(|file| (file.name.as_str(), file.optional, file.repeated))
            .collect::<Vec<_>>(),
        vec![("attachments", true, true), ("avatar", false, false)]
    );
    let file_only = manifest
        .routes
        .iter()
        .find(|route| route.path == "/file")
        .expect("file-only route");
    assert!(file_only.input.body.is_none());
    assert_eq!(file_only.input.files[0].name, "file",);
    assert!(app.contract_manifest_v2().is_err());
    assert!(app.contract_manifest().is_err());
}

#[cfg(feature = "openapi")]
#[test]
fn openapi_merges_multipart_file_fields_into_the_request_body() {
    let app = app();
    let openapi = app.openapi().unwrap().to_json_pretty().to_owned();
    let value: serde_json::Value = serde_json::from_str(&openapi).unwrap();
    let schema = &value["paths"]["/upload"]["post"]["requestBody"]["content"]["multipart/form-data"]
        ["schema"];
    let schemas = schema["allOf"].as_array().expect("text and file schemas");
    assert_eq!(schemas.len(), 2);
    let file_schema = &schemas[1];
    assert_eq!(
        file_schema["properties"]["avatar"],
        serde_json::json!({"type": "string", "format": "binary"})
    );
    assert_eq!(file_schema["properties"]["attachments"]["type"], "array");
    assert_eq!(file_schema["required"], serde_json::json!(["avatar"]));
}

#[tokio::test]
async fn optional_file_fields_and_duplicate_file_errors_are_bounded() {
    let server = TestServer::start(app()).await;
    let body = multipart_body([
        "Content-Disposition: form-data; name=\"ignored\"\r\n\r\nvalue".to_owned(),
        "Content-Disposition: form-data; name=\"many\"; filename=\"one.txt\"\r\nContent-Type: text/plain\r\n\r\none".to_owned(),
        "Content-Disposition: form-data; name=\"unknown-file\"; filename=\"ignored.bin\"\r\nContent-Type: application/octet-stream\r\n\r\nignored".to_owned(),
    ]);
    let response = send(
        server.addr,
        "POST",
        "/optional",
        &[(
            "Content-Type",
            "multipart/form-data; boundary=keldstone-file-boundary",
        )],
        body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 200);
    let result: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(result["present"], false);
    assert_eq!(result["many"], 1);

    let body = multipart_body([
        "Content-Disposition: form-data; name=\"name\"\r\n\r\nAda".to_owned(),
        "Content-Disposition: form-data; name=\"avatar\"; filename=\"one.txt\"\r\nContent-Type: text/plain\r\n\r\none".to_owned(),
        "Content-Disposition: form-data; name=\"avatar\"; filename=\"two.txt\"\r\nContent-Type: text/plain\r\n\r\ntwo".to_owned(),
    ]);
    let response = send(
        server.addr,
        "POST",
        "/upload",
        &[(
            "Content-Type",
            "multipart/form-data; boundary=keldstone-file-boundary",
        )],
        body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 400);
    let result: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(result["errors"][0]["code"], "duplicate");
    server.stop().await;
}

#[tokio::test]
async fn typed_multipart_limits_reject_oversized_files() {
    let mut app = App::new(())
        .with_multipart_limits(MultipartLimits::new().max_part_bytes(4).max_total_bytes(8));
    app.post("/upload")
        .input::<UploadInput>()
        .handle(upload)
        .unwrap();
    let server = TestServer::start(app).await;
    let body = multipart_body([
        "Content-Disposition: form-data; name=\"name\"\r\n\r\nAda".to_owned(),
        "Content-Disposition: form-data; name=\"avatar\"; filename=\"avatar.txt\"\r\nContent-Type: text/plain\r\n\r\nthis-is-too-large".to_owned(),
    ]);
    let response = send(
        server.addr,
        "POST",
        "/upload",
        &[(
            "Content-Type",
            "multipart/form-data; boundary=keldstone-file-boundary",
        )],
        body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 413);
    server.stop().await;
}

#[tokio::test]
async fn spooled_upload_storage_survives_clones_and_cleans_up_on_last_drop() {
    let body = "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"large.txt\"\r\nContent-Type: text/plain\r\n\r\nspooled\r\n--b--\r\n";
    let form = MultipartForm::from_content_type_and_body(
        "multipart/form-data; boundary=b",
        body.as_bytes(),
        MultipartLimits::new().memory_threshold(0),
    )
    .await
    .unwrap();
    let upload = form.files.into_iter().next().unwrap();
    let path = upload
        .path()
        .expect("zero memory threshold spools")
        .to_owned();
    assert!(path.is_file());
    let clone = upload.clone();
    drop(upload);
    assert!(path.is_file());
    drop(clone);
    assert!(!path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn spooled_upload_temp_file_is_owner_only_and_cleaned_up() {
    use std::os::unix::fs::PermissionsExt;

    let body = "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"large.txt\"\r\nContent-Type: text/plain\r\n\r\nspooled\r\n--b--\r\n";
    let form = MultipartForm::from_content_type_and_body(
        "multipart/form-data; boundary=b",
        body.as_bytes(),
        MultipartLimits::new().memory_threshold(0),
    )
    .await
    .unwrap();
    let upload = form.files.into_iter().next().unwrap();
    let path = upload
        .path()
        .expect("zero memory threshold spools")
        .to_owned();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(
        mode & 0o077,
        0,
        "spooled upload must not be group- or world-accessible"
    );
    assert_eq!(mode & 0o600, 0o600);
    assert_eq!(upload.read_all().await.unwrap(), b"spooled");

    drop(upload);
    assert!(!path.exists());
}
