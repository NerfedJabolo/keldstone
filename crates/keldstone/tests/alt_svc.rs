use std::time::Duration;

use http::StatusCode;
use keldstone::{AltSvc, App, Ctx, NoContent, Response};

use support::{TestServer, send};

mod support;

async fn ok(_ctx: Ctx<(), ()>) -> NoContent {
    NoContent
}

async fn failure(_ctx: Ctx<(), ()>) -> Response {
    Response::empty(StatusCode::INTERNAL_SERVER_ERROR)
}

#[tokio::test]
async fn emits_configured_alt_svc_header() {
    let mut app = App::new(()).layer(AltSvc::h3(443, Duration::from_secs(86400)).unwrap());
    app.get("/").input::<()>().handle(ok).unwrap();
    app.get("/fail").input::<()>().handle(failure).unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "GET", "/", &[], b"").await;
    assert_eq!(response.status, 204);
    assert_eq!(response.header("alt-svc"), Some("h3=\":443\"; ma=86400"));

    let response = send(server.addr, "GET", "/fail", &[], b"").await;
    assert_eq!(response.status, 500);
    assert_eq!(response.header("alt-svc"), Some("h3=\":443\"; ma=86400"));
    server.stop().await;
}
