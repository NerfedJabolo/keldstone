#![cfg(all(feature = "dev-errors", feature = "testing"))]

use keldstone::http::{StatusCode, header};
use keldstone::{App, DevErrorPage};

use support::{TestServer, send};

mod support;

#[tokio::test]
async fn dev_error_page_serves_html_and_keeps_json_problem_details() {
    let response = App::new(())
        .with_dev_error_page(DevErrorPage::new().allow_remote())
        .test_client()
        .get("/missing")
        .header("accept", "text/html")
        .send()
        .await
        .unwrap();
    response.assert_status(keldstone::http::StatusCode::NOT_FOUND);
    assert!(
        response
            .header("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(
        response
            .text()
            .unwrap()
            .contains("Keldstone development diagnostic")
    );

    let response = App::new(())
        .with_dev_error_page(DevErrorPage::new().allow_remote())
        .test_client()
        .get("/missing")
        .accept_json()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), keldstone::http::StatusCode::NOT_FOUND);
    assert!(
        response
            .header("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("application/problem+json")
    );
}

#[tokio::test]
async fn dev_error_page_keeps_custom_html_status_handlers() {
    let mut app = App::new(()).with_dev_error_page(DevErrorPage::new().allow_remote());
    app = app.with_status_handler(StatusCode::NOT_FOUND, |_ctx| async move {
        let mut response = keldstone::Response::full(StatusCode::NOT_FOUND, "<p>custom</p>");
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("text/html"),
        );
        response
    });
    let response = app
        .test_client()
        .get("/missing")
        .header("accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "<p>custom</p>");
}

#[tokio::test]
async fn dev_error_page_negotiates_accept_quality_and_parameters() {
    let cases: &[(Option<&str>, bool)] = &[
        (None, false),
        (Some(""), false),
        (Some("application/json"), false),
        (Some("text/html"), true),
        (Some("TEXT/HTML; Q=0.8; level=1"), true),
        (Some("text/html;q=0"), false),
        (Some("text/html;q=0, application/json"), false),
        (Some("text/html;q=0, */*;q=0.5"), false),
        (Some("text/html;q=0.5, application/json;q=0.9"), false),
        (Some("text/html;q=0.9, application/json;q=0.5"), true),
        (Some("text/html;q=0.9, */*;q=0.8"), true),
        (Some("application/json;q=0.9, */*;q=0.8"), false),
        (Some("text/*"), true),
        (Some("*/*"), false),
        (Some("application/json, */*"), false),
        (Some("text/html, */*"), true),
        (Some("text/html, application/json"), true),
        (Some("text/html;q=1.5"), false),
        (Some("text/html;q=abc"), false),
        (Some("not a media range"), false),
    ];
    for &(accept, expect_html) in cases {
        let app = App::new(()).with_dev_error_page(DevErrorPage::new().allow_remote());
        let client = app.test_client();
        let mut request = client.get("/missing");
        if let Some(accept) = accept {
            request = request.header("accept", accept);
        }
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let content_type = response.header_str("content-type").unwrap_or_default();
        assert_eq!(
            content_type.starts_with("text/html"),
            expect_html,
            "unexpected dev error content negotiation for Accept {accept:?}: {content_type}"
        );
    }
}

#[tokio::test]
async fn dev_error_page_requires_a_loopback_host_for_loopback_peers() {
    let server = TestServer::start(App::new(()).with_dev_error_page(DevErrorPage::new())).await;
    let addr = server.addr;

    let response = send(
        addr,
        "GET",
        "/missing",
        &[("Host", "localhost"), ("Accept", "text/html")],
        b"",
    )
    .await;
    assert_eq!(response.status, 404);
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("text/html"))
    );
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.header("cache-control"), Some("no-store"));

    let response = send(
        addr,
        "GET",
        "/missing",
        &[("Host", "evil.test"), ("Accept", "text/html")],
        b"",
    )
    .await;
    assert_eq!(response.status, 404);
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/problem+json"))
    );
    assert!(
        !response
            .text()
            .unwrap()
            .contains("Keldstone development diagnostic")
    );

    let host = format!("127.0.0.1:{}", addr.port());
    let response = send(
        addr,
        "GET",
        "/missing",
        &[("Host", &host), ("Accept", "text/html")],
        b"",
    )
    .await;
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("text/html"))
    );

    server.stop().await;
}

#[tokio::test]
async fn dev_error_page_preserves_allow_remote_and_pins_allowed_hosts() {
    let server =
        TestServer::start(App::new(()).with_dev_error_page(DevErrorPage::new().allow_remote()))
            .await;
    let response = send(
        server.addr,
        "GET",
        "/missing",
        &[("Host", "evil.test"), ("Accept", "text/html")],
        b"",
    )
    .await;
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("text/html"))
    );
    server.stop().await;

    let page = DevErrorPage::new()
        .allow_remote()
        .allowed_hosts(["dev.example"]);
    let server = TestServer::start(App::new(()).with_dev_error_page(page)).await;
    let response = send(
        server.addr,
        "GET",
        "/missing",
        &[("Host", "dev.example"), ("Accept", "text/html")],
        b"",
    )
    .await;
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("text/html"))
    );
    let response = send(
        server.addr,
        "GET",
        "/missing",
        &[("Host", "evil.test"), ("Accept", "text/html")],
        b"",
    )
    .await;
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/problem+json"))
    );
    server.stop().await;
}

#[tokio::test]
async fn dev_error_page_uses_absolute_form_authority_over_host() {
    let server = TestServer::start(App::new(()).with_dev_error_page(DevErrorPage::new())).await;

    let response = send(
        server.addr,
        "GET",
        "http://evil.test/missing",
        &[("Host", "localhost"), ("Accept", "text/html")],
        b"",
    )
    .await;
    assert_eq!(response.status, 404);
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("application/problem+json"))
    );
    assert!(
        !response
            .text()
            .unwrap()
            .contains("Keldstone development diagnostic")
    );

    let response = send(
        server.addr,
        "GET",
        "http://localhost/missing",
        &[("Host", "evil.test"), ("Accept", "text/html")],
        b"",
    )
    .await;
    assert_eq!(response.status, 404);
    assert!(
        response
            .header("content-type")
            .is_some_and(|value| value.starts_with("text/html"))
    );
    assert!(
        response
            .text()
            .unwrap()
            .contains("Keldstone development diagnostic")
    );

    server.stop().await;
}
