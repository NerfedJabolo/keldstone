#![cfg(feature = "metrics")]

use keldstone::{App, Metrics, NoContent, RawCtx};
use support::{TestServer, send};

mod support;

async fn ok(_ctx: RawCtx<()>) -> NoContent {
    NoContent
}

#[tokio::test]
async fn serve_metrics_mounts_a_prometheus_endpoint() {
    let metrics = Metrics::new();
    let mut app = App::new(()).with_metrics(metrics.clone());
    app.get("/ping").handle_raw(ok).unwrap();
    app.serve_metrics("/metrics", metrics).unwrap();
    let server = TestServer::start(app).await;
    let ping = send(server.addr, "GET", "/ping", &[], b"").await;
    assert_eq!(ping.status, 204);
    let response = send(server.addr, "GET", "/metrics", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    let text = response.text().expect("metrics text");
    assert!(text.contains("keldstone_http_requests_total"), "{text}");
    assert!(text.contains("route=\"/ping\""), "{text}");
    server.stop().await;
}
