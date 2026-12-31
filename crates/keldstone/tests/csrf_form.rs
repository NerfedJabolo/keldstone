#![cfg(feature = "csrf")]

use std::net::SocketAddr;
use std::time::Duration;

use keldstone::sessions::{Key, MemorySessionStore, Sessions};
use keldstone::{App, Csrf, CsrfToken, Ctx, RawCtx, Text};
use support::{TestServer, send};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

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

async fn raw_status(addr: SocketAddr, request: &[u8]) -> u16 {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let _ = stream.shutdown().await;
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut raw))
        .await
        .expect("response timed out")
        .unwrap();
    String::from_utf8_lossy(&raw)
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse().ok())
        .expect("status line")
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

#[tokio::test]
async fn csrf_form_token_rejects_duplicate_fields() {
    let server = TestServer::start(app()).await;
    let response = send(server.addr, "GET", "/csrf", &[], b"").await;
    assert_eq!(response.status, 200);
    let token = response.text().expect("token").to_owned();
    let cookie = response.cookie_header();

    for body in [
        format!("_csrf=bad&_csrf={token}"),
        format!("_csrf={token}&_csrf=bad"),
        format!("_csrf={token}&_csrf={token}"),
    ] {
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
        assert_eq!(
            response.status, 403,
            "duplicate CSRF form field must fail closed: {body}"
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn csrf_rejects_duplicate_headers() {
    let server = TestServer::start(app()).await;
    let response = send(server.addr, "GET", "/csrf", &[], b"").await;
    assert_eq!(response.status, 200);
    let token = response.text().expect("token").to_owned();
    let cookie = response.cookie_header();

    let body = format!("_csrf={token}");
    let response = send(
        server.addr,
        "POST",
        "/echo",
        &[
            ("Cookie", cookie.as_str()),
            ("X-CSRF-Token", token.as_str()),
            ("X-CSRF-Token", token.as_str()),
            ("Content-Type", "application/x-www-form-urlencoded"),
        ],
        body.as_bytes(),
    )
    .await;
    assert_eq!(
        response.status, 403,
        "duplicate CSRF headers must fail closed even when both tokens are valid"
    );
    server.stop().await;
}

#[tokio::test]
async fn csrf_rejects_invalid_utf8_header_without_form_fallback() {
    let server = TestServer::start(app()).await;
    let response = send(server.addr, "GET", "/csrf", &[], b"").await;
    assert_eq!(response.status, 200);
    let token = response.text().expect("token").to_owned();
    let cookie = response.cookie_header();

    let body = format!("_csrf={token}");
    let mut request =
        format!("POST /echo HTTP/1.1\r\nHost: test\r\nCookie: {cookie}\r\nX-CSRF-Token: ")
            .into_bytes();
    request.push(0xff);
    request.extend_from_slice(
        format!(
            "\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );

    let status = raw_status(server.addr, &request).await;
    assert_eq!(
        status, 403,
        "invalid UTF-8 header must be rejected without falling through to the form"
    );
    server.stop().await;
}
