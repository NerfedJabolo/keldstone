#![cfg(feature = "form")]

use keldstone::{App, Ctx, Input, Json, JsonSchema};
use serde::{Deserialize, Serialize};

use support::{TestServer, send};

mod support;

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
struct FormBody {
    name: String,
    age: Option<u32>,
    tags: Vec<String>,
}

#[derive(Input)]
struct UrlEncodedInput {
    #[input(body, format = "urlencoded")]
    form: FormBody,
}

#[derive(Input)]
struct MultipartInput {
    #[input(body, format = "multipart")]
    form: FormBody,
}

async fn urlencoded(ctx: Ctx<UrlEncodedInput, ()>) -> Json<FormBody> {
    Json(ctx.form.clone())
}

async fn multipart(ctx: Ctx<MultipartInput, ()>) -> Json<FormBody> {
    Json(ctx.form.clone())
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.post("/urlencoded")
        .input::<UrlEncodedInput>()
        .handle(urlencoded)
        .unwrap();
    app.post("/multipart")
        .input::<MultipartInput>()
        .handle(multipart)
        .unwrap();
    app
}

#[tokio::test]
async fn urlencoded_body_decodes_repeated_and_optional_fields() {
    let server = TestServer::start(app()).await;
    let response = send(
        server.addr,
        "POST",
        "/urlencoded",
        &[(
            "Content-Type",
            "application/x-www-form-urlencoded; charset=utf-8",
        )],
        b"name=Ada&age=42&tags=one&tags=two",
    )
    .await;
    assert_eq!(response.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["name"], "Ada");
    assert_eq!(body["age"], 42);
    assert_eq!(body["tags"], serde_json::json!(["one", "two"]));

    let response = send(
        server.addr,
        "POST",
        "/urlencoded",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        b"name=Grace&tags=",
    )
    .await;
    assert_eq!(response.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["name"], "Grace");
    assert!(body["age"].is_null());
    assert_eq!(body["tags"], serde_json::json!([""]));
    server.stop().await;
}

#[tokio::test]
async fn multipart_text_fields_decode_and_file_parts_are_rejected() {
    let server = TestServer::start(app()).await;
    let boundary = "keldstone-boundary";
    let body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nAda\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"tags\"\r\n\r\none\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"tags\"\r\n\r\ntwo\r\n\
         --{boundary}--\r\n"
    );
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let response = send(
        server.addr,
        "POST",
        "/multipart",
        &[("Content-Type", &content_type)],
        body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["name"], "Ada");
    assert_eq!(body["tags"], serde_json::json!(["one", "two"]));

    let file_body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nAda\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"avatar\"; filename=\"a.txt\"\r\n\
         Content-Type: text/plain\r\n\r\nfile\r\n--{boundary}--\r\n"
    );
    let response = send(
        server.addr,
        "POST",
        "/multipart",
        &[("Content-Type", &content_type)],
        file_body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 400);
    assert!(response.text().unwrap().contains("file part"));
    server.stop().await;
}

#[tokio::test]
async fn form_routes_enforce_their_declared_media_type() {
    let server = TestServer::start(app()).await;
    let response = send(
        server.addr,
        "POST",
        "/urlencoded",
        &[("Content-Type", "application/json")],
        b"{\"name\":\"Ada\"}",
    )
    .await;
    assert_eq!(response.status, 415);

    let response = send(
        server.addr,
        "POST",
        "/multipart",
        &[("Content-Type", "application/x-www-form-urlencoded")],
        b"name=Ada",
    )
    .await;
    assert_eq!(response.status, 415);
    server.stop().await;
}

#[tokio::test]
async fn manifest_v2_records_form_body_format() {
    let app = app();
    let manifest = app.contract_manifest_v2().unwrap();
    let urlencoded = manifest
        .routes
        .iter()
        .find(|route| route.operation_id == "postUrlencoded")
        .expect("urlencoded route");
    assert_eq!(urlencoded.input.body.as_ref().unwrap().format, "urlencoded");
    let multipart = manifest
        .routes
        .iter()
        .find(|route| route.operation_id == "postMultipart")
        .expect("multipart route");
    assert_eq!(multipart.input.body.as_ref().unwrap().format, "multipart");
}

#[cfg(feature = "openapi")]
#[tokio::test]
async fn openapi_uses_form_request_media_types() {
    let app = app();
    let document = app.openapi().unwrap();
    let document = document.document();
    assert_eq!(
        document["paths"]["/urlencoded"]["post"]["requestBody"]["content"]["application/x-www-form-urlencoded"]
            ["schema"]["type"],
        "object"
    );
    assert_eq!(
        document["paths"]["/multipart"]["post"]["requestBody"]["content"]["multipart/form-data"]["schema"]
            ["type"],
        "object"
    );
}
