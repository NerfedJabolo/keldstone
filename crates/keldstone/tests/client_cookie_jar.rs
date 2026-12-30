#![cfg(all(feature = "testing", feature = "in-process"))]

use std::sync::Arc;
use std::time::Duration;

use http::{HeaderValue, StatusCode, header};
use keldstone::testing::TestClient;
use keldstone::{App, Ctx, Response, Scheme, Text};
use keldstone_clock::ManualClock;

fn set_cookie(value: &'static str) -> Response {
    Response::full(StatusCode::NO_CONTENT, Vec::new())
        .with_header(header::SET_COOKIE, HeaderValue::from_static(value))
}

async fn set_plain(_ctx: Ctx<(), ()>) -> Response {
    set_cookie("sid=one; Path=/; HttpOnly; SameSite=Lax")
}

async fn set_scoped(_ctx: Ctx<(), ()>) -> Response {
    set_cookie("app=two; Path=/app")
}

async fn set_domain(_ctx: Ctx<(), ()>) -> Response {
    set_cookie("domain=yes; Domain=example.test; Path=/")
}

async fn set_secure(_ctx: Ctx<(), ()>) -> Response {
    set_cookie("secure=yes; Secure; Path=/")
}

async fn set_short(_ctx: Ctx<(), ()>) -> Response {
    set_cookie("short=yes; Max-Age=5; Path=/")
}

async fn delete_plain(_ctx: Ctx<(), ()>) -> Response {
    set_cookie("sid=; Max-Age=0; Path=/")
}

async fn read_cookie(ctx: Ctx<(), ()>) -> Text<String> {
    let raw = ctx.raw_request().expect("raw request enabled");
    let cookie = raw
        .headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("none");
    Text(cookie.to_owned())
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.get("/set").input::<()>().handle(set_plain).unwrap();
    app.get("/app/set")
        .input::<()>()
        .handle(set_scoped)
        .unwrap();
    app.get("/domain/set")
        .input::<()>()
        .handle(set_domain)
        .unwrap();
    app.get("/secure/set")
        .input::<()>()
        .handle(set_secure)
        .unwrap();
    app.get("/short/set")
        .input::<()>()
        .handle(set_short)
        .unwrap();
    app.get("/delete")
        .input::<()>()
        .handle(delete_plain)
        .unwrap();
    for path in [
        "/read",
        "/app/read",
        "/domain/read",
        "/secure/read",
        "/short/read",
    ] {
        app.get(path)
            .input::<()>()
            .with_raw_request()
            .handle(read_cookie)
            .unwrap();
    }
    app
}

#[tokio::test]
async fn cookie_jar_stores_sends_replaces_and_deletes_cookies() {
    let client = TestClient::new(app()).with_cookie_jar();
    let response = client.get("/set").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let response = client.get("/read").send().await.unwrap();
    assert_eq!(response.text().unwrap(), "sid=one");

    let response = client.get("/delete").send().await.unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = client.get("/read").send().await.unwrap();
    assert_eq!(response.text().unwrap(), "none");
}

#[tokio::test]
async fn cookie_jar_matches_path_domain_and_secure_attributes() {
    let client = TestClient::new(app()).with_cookie_jar();
    client
        .get("/app/set")
        .header("host", "example.test")
        .send()
        .await
        .unwrap();
    client
        .get("/domain/set")
        .header("host", "example.test")
        .send()
        .await
        .unwrap();
    client
        .get("/secure/set")
        .header("host", "example.test")
        .scheme(Scheme::Https)
        .send()
        .await
        .unwrap();

    let response = client
        .get("/app/read")
        .header("host", "example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "app=two; domain=yes");

    let response = client
        .get("/read")
        .header("host", "example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "domain=yes");

    let response = client
        .get("/secure/read")
        .header("host", "example.test")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "domain=yes");

    let response = client
        .get("/secure/read")
        .header("host", "example.test")
        .scheme(Scheme::Https)
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "domain=yes; secure=yes");

    let response = client
        .get("/app/read")
        .header("host", "other.test")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "none");
}

#[tokio::test]
async fn cookie_jar_uses_the_injected_clock_and_explicit_cookies_override_the_jar() {
    let manual = Arc::new(ManualClock::unix_epoch());
    let client = TestClient::new(app())
        .with_cookie_jar()
        .with_clock(manual.clone());
    client.get("/short/set").send().await.unwrap();
    let response = client.get("/short/read").send().await.unwrap();
    assert_eq!(response.text().unwrap(), "short=yes");
    manual.advance(Duration::from_secs(6));
    let response = client.get("/short/read").send().await.unwrap();
    assert_eq!(response.text().unwrap(), "none");

    client.get("/set").send().await.unwrap();
    let response = client
        .get("/read")
        .cookie("sid", "explicit")
        .send()
        .await
        .unwrap();
    assert_eq!(response.text().unwrap(), "sid=explicit");
}
