#![cfg(feature = "sessions")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use keldstone::sessions::{
    Key, MemorySessionStore, Session, SessionRecord, SessionStore, Sessions, StoreFuture,
};
use keldstone::{App, Ctx, NoContent, Text};
use keldstone_clock::ManualClock;

use support::{TestServer, send};

mod support;

async fn login(ctx: Ctx<(), ()>) -> NoContent {
    ctx.extensions()
        .get::<Session>()
        .unwrap()
        .set("user", "alice")
        .unwrap();
    NoContent
}

async fn profile(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<Session>()
            .unwrap()
            .get::<String>("user")
            .unwrap_or_else(|| "none".to_owned()),
    )
}

async fn rotate(ctx: Ctx<(), ()>) -> Text<String> {
    let session = ctx.extensions().get::<Session>().unwrap();
    session.regenerate();
    Text(session.id())
}

#[derive(Clone)]
struct RecordingStore {
    inner: MemorySessionStore,
    saves: Arc<Mutex<Vec<SessionRecord>>>,
}

impl SessionStore for RecordingStore {
    fn load<'a>(&'a self, id: &'a str) -> StoreFuture<'a, Option<SessionRecord>> {
        self.inner.load(id)
    }

    fn save<'a>(&'a self, id: &'a str, record: SessionRecord) -> StoreFuture<'a, ()> {
        if let Ok(mut saves) = self.saves.lock() {
            saves.push(record.clone());
        }
        self.inner.save(id, record)
    }

    fn delete<'a>(&'a self, id: &'a str) -> StoreFuture<'a, ()> {
        self.inner.delete(id)
    }
}

#[tokio::test]
async fn sliding_sessions_extend_store_expiry_without_handler_writes() {
    let store = RecordingStore {
        inner: MemorySessionStore::new(),
        saves: Arc::new(Mutex::new(Vec::new())),
    };
    let saves = Arc::clone(&store.saves);
    let sessions = Sessions::new(store, Key::from(&[7_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(600))
        .sliding(true);
    let mut app = App::new(()).layer(sessions);
    app.post("/login").input::<()>().handle(login).unwrap();
    app.get("/profile").input::<()>().handle(profile).unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "POST", "/login", &[], b"").await;
    let cookie = response.cookie_header();
    assert!(!cookie.is_empty());
    let first_saves = saves.lock().unwrap().len();
    assert_eq!(first_saves, 1);
    assert_eq!(response.status, 204);

    tokio::time::sleep(Duration::from_millis(5)).await;
    let response = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"alice");
    assert!(!response.cookie_header().is_empty());

    {
        let saves_guard = saves.lock().unwrap();
        assert_eq!(saves_guard.len(), 2);
        assert!(saves_guard[1].expires_at > saves_guard[0].expires_at);
    }
    server.stop().await;
}

#[tokio::test]
async fn previous_signing_keys_verify_and_reissue_cookies() {
    let store = MemorySessionStore::new();
    let key1 = Key::from(&[1_u8; 64]);
    let key2 = Key::from(&[2_u8; 64]);

    let mut app = App::new(()).layer(
        Sessions::new(store.clone(), key1.clone())
            .secure(false)
            .ttl(Duration::from_secs(600)),
    );
    app.post("/login").input::<()>().handle(login).unwrap();
    app.get("/profile").input::<()>().handle(profile).unwrap();
    let server1 = TestServer::start(app).await;
    let response = send(server1.addr, "POST", "/login", &[], b"").await;
    let old_cookie = response.cookie_header();
    server1.stop().await;

    let mut app = App::new(()).layer(
        Sessions::new(store.clone(), key2.clone())
            .previous_key(key1.clone())
            .secure(false)
            .ttl(Duration::from_secs(600)),
    );
    app.get("/profile").input::<()>().handle(profile).unwrap();
    let server2 = TestServer::start(app).await;
    let response = send(
        server2.addr,
        "GET",
        "/profile",
        &[("Cookie", &old_cookie)],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"alice");
    let reissued_cookie = response.cookie_header();
    assert!(!reissued_cookie.is_empty());
    server2.stop().await;

    let mut app = App::new(()).layer(
        Sessions::new(store, key2)
            .secure(false)
            .ttl(Duration::from_secs(600)),
    );
    app.get("/profile").input::<()>().handle(profile).unwrap();
    let server3 = TestServer::start(app).await;
    let old_response = send(
        server3.addr,
        "GET",
        "/profile",
        &[("Cookie", &old_cookie)],
        b"",
    )
    .await;
    assert_eq!(old_response.body, b"none");
    let new_response = send(
        server3.addr,
        "GET",
        "/profile",
        &[("Cookie", &reissued_cookie)],
        b"",
    )
    .await;
    assert_eq!(new_response.body, b"alice");
    server3.stop().await;
}

#[tokio::test]
async fn regenerated_sessions_delete_the_old_id_and_issue_a_new_cookie() {
    let store = MemorySessionStore::new();
    let mut app = App::new(()).layer(
        Sessions::new(store, Key::from(&[7_u8; 64]))
            .secure(false)
            .ttl(Duration::from_secs(600)),
    );
    app.post("/login").input::<()>().handle(login).unwrap();
    app.get("/profile").input::<()>().handle(profile).unwrap();
    app.get("/rotate").input::<()>().handle(rotate).unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "POST", "/login", &[], b"").await;
    let old_cookie = response.cookie_header();
    assert!(!old_cookie.is_empty());

    let response = send(
        server.addr,
        "GET",
        "/rotate",
        &[("Cookie", &old_cookie)],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    let new_cookie = response.cookie_header();
    assert!(!new_cookie.is_empty());
    assert_ne!(new_cookie, old_cookie);

    let old_profile = send(
        server.addr,
        "GET",
        "/profile",
        &[("Cookie", &old_cookie)],
        b"",
    )
    .await;
    assert_eq!(old_profile.body, b"none");
    let new_profile = send(
        server.addr,
        "GET",
        "/profile",
        &[("Cookie", &new_cookie)],
        b"",
    )
    .await;
    assert_eq!(new_profile.body, b"alice");
    server.stop().await;
}

#[tokio::test]
async fn injected_clock_controls_session_expiry_boundaries() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let store = MemorySessionStore::new().with_clock(clock.clone());
    let mut app = App::new(()).layer(
        Sessions::new(store, Key::from(&[7_u8; 64]))
            .secure(false)
            .ttl(Duration::from_secs(60))
            .with_clock(clock.clone()),
    );
    app.post("/login").input::<()>().handle(login).unwrap();
    app.get("/profile").input::<()>().handle(profile).unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "POST", "/login", &[], b"").await;
    let cookie = response.cookie_header();
    assert_eq!(response.status, 204);

    clock.advance(Duration::from_secs(59));
    let live = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
    assert_eq!(live.status, 200);
    assert_eq!(live.body, b"alice");

    clock.advance(Duration::from_secs(1));
    let expired = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
    assert_eq!(expired.status, 200);
    assert_eq!(expired.body, b"none");
    server.stop().await;
}

#[tokio::test]
async fn injected_clock_controls_sliding_session_expiry() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let store = MemorySessionStore::new().with_clock(clock.clone());
    let mut app = App::new(()).layer(
        Sessions::new(store, Key::from(&[7_u8; 64]))
            .secure(false)
            .ttl(Duration::from_secs(60))
            .sliding(true)
            .with_clock(clock.clone()),
    );
    app.post("/login").input::<()>().handle(login).unwrap();
    app.get("/profile").input::<()>().handle(profile).unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "POST", "/login", &[], b"").await;
    let cookie = response.cookie_header();
    assert_eq!(response.status, 204);

    clock.advance(Duration::from_secs(30));
    let first = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
    assert_eq!(first.body, b"alice");
    assert!(!first.cookie_header().is_empty());

    clock.advance(Duration::from_secs(31));
    let extension = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
    assert_eq!(extension.body, b"alice");
    assert!(!extension.cookie_header().is_empty());

    clock.advance(Duration::from_secs(60));
    let expired = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
    assert_eq!(expired.body, b"none");
    server.stop().await;
}

#[tokio::test]
async fn session_clock_rollback_and_far_future_jumps_do_not_panic() {
    let clock = Arc::new(ManualClock::unix_epoch());
    let store = MemorySessionStore::new().with_clock(clock.clone());
    let mut app = App::new(()).layer(
        Sessions::new(store, Key::from(&[7_u8; 64]))
            .secure(false)
            .ttl(Duration::from_secs(60))
            .with_clock(clock.clone()),
    );
    app.post("/login").input::<()>().handle(login).unwrap();
    app.get("/profile").input::<()>().handle(profile).unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "POST", "/login", &[], b"").await;
    let cookie = response.cookie_header();
    assert_eq!(response.status, 204);

    clock.advance(Duration::from_secs(30));
    clock.set_elapsed(Duration::ZERO);
    let rolled_back = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
    assert_eq!(rolled_back.status, 200);
    assert_eq!(rolled_back.body, b"alice");

    clock.set_elapsed(Duration::from_secs(i64::MAX as u64));
    let future_read = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
    assert_eq!(future_read.status, 200);
    let future_write = send(server.addr, "POST", "/login", &[], b"").await;
    assert_eq!(future_write.status, 204);
    server.stop().await;
}
