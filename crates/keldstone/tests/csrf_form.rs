#![cfg(feature = "csrf")]

use std::time::Duration;

use keldstone::sessions::{Key, MemorySessionStore, Sessions};
use keldstone::{App, Csrf, CsrfToken, Ctx, RawCtx, Text};
use support::{TestServer, send};

mod support;

async fn token(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<CsrfToken>()
            .expect("csrf token")
            .as_str()
            .to_owned(),
    )
}

async fn echo(ctx: RawCtx<()>) -> Text<String> {
    Text(String::from_utf8_lossy(&ctx.request.body).into_owned())
}

fn app() -> App<()> {
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[7u8; 64]))
        .cookie_name("sid")
        .secure(false)
        .ttl(Duration::from_secs(600));
    let mut app = App::new(())
        .layer(sessions)
        .layer(Csrf::new().form_field("_csrf"));
    app.get("/csrf").input::<()>().handle(token).unwrap();
    app.post("/echo").handle_raw(echo).unwrap();
    app
}

#[tokio::test]
async fn csrf_accepts_urlencoded_form_tokens_and_preserves_the_body() {
    let server = TestServer::start(app()).await;
    let response = send(server.addr, "GET", "/csrf", &[], b"").await;
    assert_eq!(response.status, 200);
    let token = response.text().expect("token").to_owned();
    let cookie = response.cookie_header();

    let body = format!("_csrf={token}&value=hello");
    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[
            ("Cookie", cookie.as_str()),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        body.as_bytes(),
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, body.as_bytes());
    server.stop().await;
}

#[tokio::test]
async fn csrf_form_token_rejects_invalid_tokens_and_keeps_header_precedence() {
    let server = TestServer::start(app()).await;
    let response = send(server.addr, "GET", "/csrf", &[], b"").await;
    let token = response.text().expect("token").to_owned();
    let cookie = response.cookie_header();

    let wrong = send(
        server.addr,
        "POST",
        "/echo",
        &[
            ("Cookie", cookie.as_str()),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        b"_csrf=wrong&value=hello",
    )
    .await;
    assert_eq!(wrong.status, 403);

    let multipart = send(
        server.addr,
        "POST",
        "/echo",
        &[
            ("Cookie", cookie.as_str()),
            ("Content-Type", "multipart/form-data; boundary=x"),
        ],
        format!(
            "--x\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\n{token}\r\n--x--\r\n"
        )
        .as_bytes(),
    )
    .await;
    assert_eq!(multipart.status, 403);

    let form_body = format!("_csrf={token}");
    let header_wins = send(
        server.addr,
        "POST",
        "/echo",
        &[
            ("Cookie", cookie.as_str()),
            ("X-CSRF-Token", "wrong"),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        form_body.as_bytes(),
    )
    .await;
    assert_eq!(header_wins.status, 403);

    let header_ok = send(
        server.addr,
        "POST",
        "/echo",
        &[
            ("Cookie", cookie.as_str()),
            ("X-CSRF-Token", token.as_str()),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        form_body.as_bytes(),
    )
    .await;
    assert_eq!(header_ok.status, 200);
    server.stop().await;
}
