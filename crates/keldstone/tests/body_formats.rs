#![cfg(any(feature = "xml", feature = "yaml", feature = "messagepack"))]

use keldstone::{App, Ctx, Input, JsonSchema};
use serde::{Deserialize, Serialize};
use support::{TestServer, send};

mod support;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
struct Payload {
    name: String,
    count: u32,
}

#[cfg(feature = "messagepack")]
fn payload() -> Payload {
    Payload {
        name: "Ada".to_owned(),
        count: 2,
    }
}

#[cfg(feature = "xml")]
mod xml_tests {
    use super::*;
    use keldstone::Xml;

    #[derive(Input)]
    struct XmlInput {
        #[input(body, format = "xml")]
        payload: Payload,
    }

    async fn echo(ctx: Ctx<XmlInput, ()>) -> Xml<Payload> {
        Xml(ctx.payload.clone())
    }

    fn app() -> App<()> {
        let mut app = App::new(());
        app.post("/xml").input::<XmlInput>().handle(echo).unwrap();
        app
    }

    #[tokio::test]
    async fn xml_request_and_response_round_trip() {
        let server = TestServer::start(app()).await;
        let response = send(
            server.addr,
            "POST",
            "/xml",
            &[("Content-Type", "application/xml; charset=utf-8")],
            b"<Payload><name>Ada</name><count>2</count></Payload>",
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("application/xml"));
        let body = response.text().unwrap();
        assert!(body.contains("<Payload>"));
        assert!(body.contains("<name>Ada</name>"));
        assert!(body.contains("<count>2</count>"));

        let response = send(
            server.addr,
            "POST",
            "/xml",
            &[("Content-Type", "application/json")],
            b"{}",
        )
        .await;
        assert_eq!(response.status, 415);

        let response = send(
            server.addr,
            "POST",
            "/xml",
            &[("Content-Type", "application/xml")],
            b"<!DOCTYPE Payload [<!ENTITY x \"boom\">]><Payload><name>&x;</name><count>2</count></Payload>",
        )
        .await;
        assert_eq!(response.status, 400);
        let problem: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(problem["errors"][0]["pointer"], "#/body");
        assert!(
            problem["errors"][0]["message"]
                .as_str()
                .unwrap()
                .contains("DTD")
        );
        server.stop().await;
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn xml_is_exported_in_openapi_but_not_generated_clients() {
        let app = app();
        let openapi = app.openapi().unwrap();
        let operation = &openapi.document()["paths"]["/xml"]["post"];
        assert!(operation["requestBody"]["content"]["application/xml"].is_object());
        assert!(operation["responses"]["200"]["content"]["application/xml"].is_object());
        assert!(app.contract_manifest_v2().is_err());
        assert!(app.contract_manifest_v3().is_err());
    }
}

#[cfg(feature = "yaml")]
mod yaml_tests {
    use super::*;
    use keldstone::Yaml;

    #[derive(Input)]
    struct YamlInput {
        #[input(body, format = "yaml")]
        payload: Payload,
    }

    async fn echo(ctx: Ctx<YamlInput, ()>) -> Yaml<Payload> {
        Yaml(ctx.payload.clone())
    }

    fn app() -> App<()> {
        let mut app = App::new(());
        app.post("/yaml").input::<YamlInput>().handle(echo).unwrap();
        app
    }

    #[tokio::test]
    async fn yaml_request_and_response_round_trip() {
        let server = TestServer::start(app()).await;
        let response = send(
            server.addr,
            "POST",
            "/yaml",
            &[("Content-Type", "application/yaml")],
            b"name: Ada\ncount: 2\n",
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("application/yaml"));
        let body = response.text().unwrap();
        assert!(body.contains("name: Ada"));
        assert!(body.contains("count: 2"));

        let response = send(
            server.addr,
            "POST",
            "/yaml",
            &[("Content-Type", "text/yaml")],
            b"name: [",
        )
        .await;
        assert_eq!(response.status, 400);
        let problem: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(problem["errors"][0]["pointer"], "#/body");
        server.stop().await;
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn yaml_is_exported_in_openapi_but_not_generated_clients() {
        let app = app();
        let openapi = app.openapi().unwrap();
        let operation = &openapi.document()["paths"]["/yaml"]["post"];
        assert!(operation["requestBody"]["content"]["application/yaml"].is_object());
        assert!(operation["responses"]["200"]["content"]["application/yaml"].is_object());
        assert!(app.contract_manifest_v2().is_err());
        assert!(app.contract_manifest_v3().is_err());
    }
}

#[cfg(feature = "messagepack")]
mod messagepack_tests {
    use super::*;
    use keldstone::MessagePack;

    #[derive(Input)]
    struct MessagePackInput {
        #[input(body, format = "messagepack")]
        payload: Payload,
    }

    async fn echo(ctx: Ctx<MessagePackInput, ()>) -> MessagePack<Payload> {
        MessagePack(ctx.payload.clone())
    }

    fn app() -> App<()> {
        let mut app = App::new(());
        app.post("/msgpack")
            .input::<MessagePackInput>()
            .handle(echo)
            .unwrap();
        app
    }

    #[tokio::test]
    async fn messagepack_request_and_response_round_trip() {
        let server = TestServer::start(app()).await;
        let body = rmp_serde::to_vec_named(&payload()).unwrap();
        let response = send(
            server.addr,
            "POST",
            "/msgpack",
            &[("Content-Type", "application/msgpack")],
            &body,
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("application/msgpack"));
        let decoded: Payload = rmp_serde::from_slice(&response.body).unwrap();
        assert_eq!(decoded, payload());

        let mut trailing = body.clone();
        trailing.push(0);
        let response = send(
            server.addr,
            "POST",
            "/msgpack",
            &[("Content-Type", "application/x-msgpack")],
            &trailing,
        )
        .await;
        assert_eq!(response.status, 400);
        let problem: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert!(
            problem["errors"][0]["message"]
                .as_str()
                .unwrap()
                .contains("trailing")
        );
        server.stop().await;
    }

    #[cfg(feature = "openapi")]
    #[test]
    fn messagepack_is_exported_in_openapi_but_not_generated_clients() {
        let app = app();
        let openapi = app.openapi().unwrap();
        let operation = &openapi.document()["paths"]["/msgpack"]["post"];
        assert!(operation["requestBody"]["content"]["application/msgpack"].is_object());
        assert!(operation["responses"]["200"]["content"]["application/msgpack"].is_object());
        assert!(app.contract_manifest_v2().is_err());
        assert!(app.contract_manifest_v3().is_err());
    }
}
