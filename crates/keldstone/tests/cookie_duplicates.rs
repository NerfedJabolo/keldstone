#![cfg(feature = "cookies")]

use keldstone::cookies::{Cookie, CookieJar, CookieManager, Key};
use keldstone::{App, Ctx, NoContent, Text};

use support::{TestServer, send};

mod support;

async fn set_cookies(ctx: Ctx<(), ()>) -> NoContent {
    let jar = ctx.extensions().get::<CookieJar>().unwrap();
    jar.add_signed(Cookie::new("session", "legit")).unwrap();
    jar.add(Cookie::new("theme", "dark"));
    NoContent
}

async fn read_cookies(ctx: Ctx<(), ()>) -> Text<String> {
    let jar = ctx.extensions().get::<CookieJar>().unwrap();
    let plain = jar.get("session").map(|cookie| cookie.value().to_owned());
    let signed = jar
        .get_signed("session")
        .map(|cookie| cookie.value().to_owned());
    let theme = jar.get("theme").map(|cookie| cookie.value().to_owned());
    Text(format!(
        "{}|{}|{}",
        plain.as_deref().unwrap_or("none"),
        signed.as_deref().unwrap_or("none"),
        theme.as_deref().unwrap_or("none")
    ))
}

fn app() -> App<()> {
    let key = Key::from(&[11u8; 64]);
    let mut app = App::new(()).layer(CookieManager::new().with_signing_key(key));
    app.get("/set").input::<()>().handle(set_cookies).unwrap();
    app.get("/read").input::<()>().handle(read_cookies).unwrap();
    app
}

#[tokio::test]
async fn duplicate_request_cookies_keep_the_first_value() {
    let server = TestServer::start(app()).await;

    let response = send(server.addr, "GET", "/set", &[], b"").await;
    assert_eq!(response.status, 204);
    let cookies = response.cookie_header();
    assert!(cookies.contains("session="));
    assert!(cookies.contains("theme=dark"));

    let response = send(
        server.addr,
        "GET",
        "/read",
        &[("Cookie", "session=legit; session=attacker")],
        b"",
    )
    .await;
    assert_eq!(response.body, b"legit|none|none");

    let response = send(
        server.addr,
        "GET",
        "/read",
        &[("Cookie", "theme=dark; lang=en")],
        b"",
    )
    .await;
    assert_eq!(response.body, b"none|none|dark");

    let response = send(
        server.addr,
        "GET",
        "/read",
        &[("Cookie", "theme=dark; theme=light")],
        b"",
    )
    .await;
    assert_eq!(response.body, b"none|none|dark");

    let duplicated = format!("{cookies}; session=attacker");
    let response = send(server.addr, "GET", "/read", &[("Cookie", &duplicated)], b"").await;
    let body = response.text().unwrap().to_owned();
    let mut parts = body.split('|');
    let plain = parts.next().unwrap();
    let signed = parts.next().unwrap();
    let theme = parts.next().unwrap();
    assert_ne!(plain, "attacker");
    assert_eq!(signed, "legit");
    assert_eq!(theme, "dark");

    server.stop().await;
}
