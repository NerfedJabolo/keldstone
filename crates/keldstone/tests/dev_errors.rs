#![cfg(all(feature = "dev-errors", feature = "testing"))]

use keldstone::http::{StatusCode, header};
use keldstone::{App, DevErrorPage};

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
