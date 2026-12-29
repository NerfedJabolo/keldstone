#![cfg(feature = "flash")]

use keldstone::sessions::{Key, MemorySessionStore, Sessions};
use keldstone::{App, Ctx, Flash, FlashMessages, NoContent, Text};
use support::{TestServer, send};

mod support;

fn session_key() -> Key {
    Key::from(&[9u8; 64])
}

async fn set_flash(ctx: Ctx<(), ()>) -> NoContent {
    ctx.extensions()
        .get::<FlashMessages>()
        .unwrap()
        .push("saved")
        .unwrap();
    NoContent
}

async fn read_flash(ctx: Ctx<(), ()>) -> Text<String> {
    let flash = ctx.extensions().get::<FlashMessages>().unwrap();
    Text(flash.messages().join("|"))
}

async fn bounded_push(ctx: Ctx<(), ()>) -> Text<String> {
    let flash = ctx.extensions().get::<FlashMessages>().unwrap();
    let first = flash.push("one");
    let second = flash.push("two");
    let large = flash.push("toolong");
    Text(format!(
        "{}|{}|{}",
        if first.is_ok() { "ok" } else { "err" },
        if second.is_err() { "too_many" } else { "ok" },
        if large.is_err() { "too_large" } else { "ok" }
    ))
}

fn sessions_app(flash: Flash) -> App<()> {
    let mut app = App::new(())
        .layer(Sessions::new(MemorySessionStore::new(), session_key()).secure(false))
        .layer(flash);
    app.get("/set").input::<()>().handle(set_flash).unwrap();
    app.get("/read").input::<()>().handle(read_flash).unwrap();
    app.get("/bounded")
        .input::<()>()
        .handle(bounded_push)
        .unwrap();
    app
}

#[tokio::test]
async fn flash_messages_are_one_shot_and_session_backed() {
    let server = TestServer::start(sessions_app(Flash::new())).await;

    let response = send(server.addr, "GET", "/set", &[], b"").await;
    assert_eq!(response.status, 204);
    let cookie = response.cookie_header();
    assert!(
        cookie.contains("session="),
        "missing session cookie: {cookie}"
    );

    let response = send(server.addr, "GET", "/read", &[("Cookie", &cookie)], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.text().unwrap(), "saved");
    let next_cookie = response.cookie_header();
    let cookie = if next_cookie.is_empty() {
        cookie
    } else {
        next_cookie
    };

    let response = send(server.addr, "GET", "/read", &[("Cookie", &cookie)], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.text().unwrap(), "");

    let response = send(server.addr, "GET", "/set", &[("Cookie", &cookie)], b"").await;
    let cookie = response.cookie_header();
    let response = send(server.addr, "GET", "/read", &[("Cookie", &cookie)], b"").await;
    assert_eq!(response.text().unwrap(), "saved");
    server.stop().await;
}

#[tokio::test]
async fn flash_push_bounds_are_enforced() {
    let server = TestServer::start(sessions_app(
        Flash::new().max_messages(1).max_message_bytes(5),
    ))
    .await;
    let response = send(server.addr, "GET", "/bounded", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.text().unwrap(), "ok|too_many|too_large");
    server.stop().await;
}

#[tokio::test]
async fn flash_requires_sessions_outside_it() {
    let mut app = App::new(()).layer(Flash::new());
    app.get("/read").input::<()>().handle(read_flash).unwrap();
    let server = TestServer::start(app).await;
    let response = send(server.addr, "GET", "/read", &[], b"").await;
    assert_eq!(response.status, 500);
    assert!(
        response
            .text()
            .unwrap()
            .contains("flash middleware requires sessions")
    );
    server.stop().await;
}
