#![cfg(feature = "testing")]

use keldstone::http::StatusCode;
use keldstone::{App, RawCtx, RequestAuthority, Response};

use support::{TestServer, send};

mod support;

#[tokio::test]
async fn effective_request_authority_prefers_target_authority_over_host() {
    let mut app = App::new(());
    app.get("/authority")
        .handle_raw(|ctx: RawCtx<()>| async move {
            let authority = ctx
                .extensions()
                .get::<RequestAuthority>()
                .map(|authority| authority.0.clone())
                .unwrap_or_default();
            Response::full(StatusCode::OK, authority)
        })
        .unwrap();
    let server = TestServer::start(app).await;

    let origin = send(
        server.addr,
        "GET",
        "/authority",
        &[("Host", "origin.example")],
        b"",
    )
    .await;
    assert_eq!(origin.text().unwrap(), "origin.example");

    let absolute = send(
        server.addr,
        "GET",
        "http://target.example/authority",
        &[("Host", "host.example")],
        b"",
    )
    .await;
    assert_eq!(absolute.text().unwrap(), "target.example");

    server.stop().await;
}
