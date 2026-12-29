#![cfg(feature = "private-cookies")]

use keldstone::cookies::{Cookie, CookieJar, CookieManager, Key};
use keldstone::{App, Ctx, NoContent, Text};

use support::{TestServer, send};

mod support;

async fn set_private(ctx: Ctx<(), ()>) -> NoContent {
    let jar = ctx.extensions().get::<CookieJar>().unwrap();
    jar.add_private(Cookie::build(("private", "secret")).path("/").build())
        .unwrap();
    NoContent
}

async fn read_private(ctx: Ctx<(), ()>) -> Text<String> {
    let jar = ctx.extensions().get::<CookieJar>().unwrap();
    Text(
        jar.get_private("private")
            .map(|cookie| cookie.value().to_owned())
            .unwrap_or_else(|| "none".to_owned()),
    )
}

async fn add_without_private_key(ctx: Ctx<(), ()>) -> Text<String> {
    let jar = ctx.extensions().get::<CookieJar>().unwrap();
    Text(match jar.add_private(Cookie::new("private", "secret")) {
        Ok(()) => "ok".to_owned(),
        Err(error) => error.to_string(),
    })
}

fn app(manager: CookieManager) -> App<()> {
    let mut app = App::new(()).layer(manager);
    app.get("/set").input::<()>().handle(set_private).unwrap();
    app.get("/read").input::<()>().handle(read_private).unwrap();
    app.get("/missing-key")
        .input::<()>()
        .handle(add_without_private_key)
        .unwrap();
    app
}

#[tokio::test]
async fn private_cookies_encrypt_and_reject_tampering_and_missing_keys() {
    let key = Key::from(&[7u8; 64]);
    let server = TestServer::start(app(CookieManager::new().with_private_key(key))).await;

    let response = send(server.addr, "GET", "/set", &[], b"").await;
    assert_eq!(response.status, 204);
    let cookie = response.cookie_header();
    assert!(cookie.starts_with("private="));
    assert!(!cookie.contains("secret"), "cookie value leaked plaintext");

    let response = send(server.addr, "GET", "/read", &[("Cookie", &cookie)], b"").await;
    assert_eq!(response.body, b"secret");

    let tampered = format!("{cookie}x");
    let response = send(server.addr, "GET", "/read", &[("Cookie", &tampered)], b"").await;
    assert_eq!(response.body, b"none");
    server.stop().await;

    let server = TestServer::start(app(
        CookieManager::new().with_signing_key(Key::from(&[3u8; 64]))
    ))
    .await;
    let response = send(server.addr, "GET", "/missing-key", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.text().unwrap(),
        "private cookies require an encryption key"
    );
    server.stop().await;
}

#[tokio::test]
async fn previous_private_key_verifies_and_reissues_with_the_current_key() {
    let old_key = Key::from(&[1u8; 64]);
    let new_key = Key::from(&[2u8; 64]);

    let old_server =
        TestServer::start(app(CookieManager::new().with_private_key(old_key.clone()))).await;
    let response = send(old_server.addr, "GET", "/set", &[], b"").await;
    let old_cookie = response.cookie_header();
    old_server.stop().await;

    let rotating_server = TestServer::start(app(CookieManager::new()
        .with_private_key(new_key.clone())
        .with_previous_private_key(old_key)))
    .await;
    let response = send(
        rotating_server.addr,
        "GET",
        "/read",
        &[("Cookie", &old_cookie)],
        b"",
    )
    .await;
    assert_eq!(response.body, b"secret");
    let reissued = response.cookie_header();
    assert!(!reissued.is_empty());
    assert_ne!(reissued, old_cookie);
    rotating_server.stop().await;

    let new_server = TestServer::start(app(CookieManager::new().with_private_key(new_key))).await;
    let response = send(
        new_server.addr,
        "GET",
        "/read",
        &[("Cookie", &reissued)],
        b"",
    )
    .await;
    assert_eq!(response.body, b"secret");
    new_server.stop().await;
}
