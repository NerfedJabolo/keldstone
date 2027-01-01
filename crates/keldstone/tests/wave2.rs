mod support;

#[allow(unused_imports)]
use support::{TestServer, send};

#[cfg(feature = "static-files")]
mod static_files_tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use keldstone::{App, Ctx, NoContent, StaticFiles};
    use uuid::Uuid;

    struct TempTree {
        base: PathBuf,
    }

    impl TempTree {
        fn new() -> Self {
            let base = std::env::temp_dir().join(format!("keldstone-static-{}", Uuid::new_v4()));
            fs::create_dir_all(base.join("public").join("dir")).unwrap();
            fs::write(base.join("public/index.html"), b"root-index").unwrap();
            fs::write(base.join("public/dir/index.html"), b"dir-index").unwrap();
            fs::write(base.join("public/hello.txt"), b"hello world").unwrap();
            fs::write(base.join("public/app.txt"), b"plain").unwrap();
            fs::write(base.join("public/app.txt.gz"), b"gzip").unwrap();
            fs::write(base.join("public/app.txt.br"), b"brotli").unwrap();
            fs::write(base.join("public/large.bin"), vec![b'x'; 200_000]).unwrap();
            fs::write(base.join("secret.txt"), b"outside-secret").unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(base.join("secret.txt"), base.join("public/link.txt"))
                .unwrap();
            Self { base }
        }

        fn public(&self) -> PathBuf {
            self.base.join("public")
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    async fn hello(_ctx: Ctx<(), ()>) -> NoContent {
        NoContent
    }

    #[tokio::test]
    async fn static_files_serve_conditionals_ranges_indexes_and_precompressed_variants() {
        let tree = TempTree::new();
        let mut app = App::new(());
        app.serve_static(
            "/assets",
            StaticFiles::new(tree.public())
                .unwrap()
                .spa_fallback(true)
                .cache_control("public, max-age=60"),
        )
        .unwrap();
        app.serve_static("/plain", StaticFiles::new(tree.public()).unwrap())
            .unwrap();
        let server = TestServer::start(app).await;

        let response = send(server.addr, "GET", "/assets/hello.txt", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("text/plain"));
        assert_eq!(response.header("content-length"), Some("11"));
        assert_eq!(response.header("accept-ranges"), Some("bytes"));
        assert_eq!(response.header("cache-control"), Some("public, max-age=60"));
        assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(response.body, b"hello world");
        let etag = response.header("etag").unwrap().to_owned();
        let last_modified = response.header("last-modified").unwrap().to_owned();

        let response = send(server.addr, "HEAD", "/assets/hello.txt", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-length"), Some("11"));
        assert!(response.body.is_empty());

        let response = send(
            server.addr,
            "GET",
            "/assets/hello.txt",
            &[("If-None-Match", &etag)],
            b"",
        )
        .await;
        assert_eq!(response.status, 304);
        assert!(response.body.is_empty());
        assert_eq!(response.header("etag"), Some(etag.as_str()));

        let response = send(
            server.addr,
            "GET",
            "/assets/hello.txt",
            &[("If-Modified-Since", &last_modified)],
            b"",
        )
        .await;
        assert_eq!(response.status, 304);

        let response = send(
            server.addr,
            "GET",
            "/assets/hello.txt",
            &[("Range", "bytes=0-4")],
            b"",
        )
        .await;
        assert_eq!(response.status, 206);
        assert_eq!(response.header("content-range"), Some("bytes 0-4/11"));
        assert_eq!(response.header("content-length"), Some("5"));
        assert_eq!(response.body, b"hello");

        let response = send(
            server.addr,
            "GET",
            "/assets/hello.txt",
            &[("Range", "bytes=-5")],
            b"",
        )
        .await;
        assert_eq!(response.status, 206);
        assert_eq!(response.header("content-range"), Some("bytes 6-10/11"));
        assert_eq!(response.body, b"world");

        let response = send(
            server.addr,
            "GET",
            "/assets/hello.txt",
            &[("Range", "bytes=99-100")],
            b"",
        )
        .await;
        assert_eq!(response.status, 416);
        assert_eq!(response.header("content-range"), Some("bytes */11"));

        let response = send(server.addr, "GET", "/assets", &[], b"").await;
        assert_eq!(response.status, 200);
        assert!(
            response
                .header("content-type")
                .unwrap()
                .starts_with("text/html")
        );
        assert_eq!(response.body, b"root-index");

        let response = send(server.addr, "GET", "/assets/", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"root-index");

        let response = send(server.addr, "GET", "/assets/dir/", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"dir-index");

        let response = send(server.addr, "GET", "/assets/missing/path", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"root-index");

        let response = send(server.addr, "GET", "/plain/missing", &[], b"").await;
        assert_eq!(response.status, 404);

        let response = send(
            server.addr,
            "GET",
            "/assets/app.txt",
            &[("Accept-Encoding", "gzip")],
            b"",
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-encoding"), Some("gzip"));
        assert_eq!(response.header("vary"), Some("Accept-Encoding"));
        assert_eq!(response.body, b"gzip");

        let response = send(
            server.addr,
            "GET",
            "/assets/app.txt",
            &[("Accept-Encoding", "br")],
            b"",
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-encoding"), Some("br"));
        assert_eq!(response.body, b"brotli");

        let response = send(server.addr, "GET", "/assets/app.txt", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-encoding"), None);
        assert_eq!(response.body, b"plain");

        let response = send(server.addr, "GET", "/assets/%2e%2e/secret.txt", &[], b"").await;
        assert_eq!(response.status, 400);
        assert!(!response.body.windows(6).any(|window| window == b"secret"));

        #[cfg(unix)]
        {
            let response = send(server.addr, "GET", "/plain/link.txt", &[], b"").await;
            assert_eq!(response.status, 404);
        }

        let response = send(server.addr, "GET", "/assets/large.bin", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-length"), Some("200000"));
        assert_eq!(response.body.len(), 200_000);

        let response = send(server.addr, "POST", "/assets/hello.txt", &[], b"").await;
        assert_eq!(response.status, 405);

        server.stop().await;
    }

    #[tokio::test]
    async fn root_static_mount_does_not_override_more_specific_routes() {
        let tree = TempTree::new();
        let mut app = App::new(());
        app.get("/api/ping").input::<()>().handle(hello).unwrap();
        app.serve_static("/", StaticFiles::new(tree.public()).unwrap())
            .unwrap();
        let server = TestServer::start(app).await;

        let response = send(server.addr, "GET", "/api/ping", &[], b"").await;
        assert_eq!(response.status, 204);

        let response = send(server.addr, "GET", "/hello.txt", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello world");

        let response = send(server.addr, "GET", "/", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"root-index");

        server.stop().await;
    }

    #[tokio::test]
    async fn group_static_mount_uses_the_group_prefix() {
        let tree = TempTree::new();
        let mut app = App::new(());
        app.group("/site", |site| {
            site.serve_static("/assets", StaticFiles::new(tree.public()).unwrap())?;
            Ok(())
        })
        .unwrap();
        let server = TestServer::start(app).await;

        let response = send(server.addr, "GET", "/site/assets/hello.txt", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello world");

        server.stop().await;
    }
}

#[cfg(feature = "cookies")]
mod cookie_tests {
    use super::*;
    use keldstone::cookies::{Cookie, CookieJar, CookieManager, Key};
    use keldstone::{App, Ctx, NoContent, Text};

    async fn set_cookies(ctx: Ctx<(), ()>) -> NoContent {
        let jar = ctx.extensions().get::<CookieJar>().unwrap();
        jar.add(Cookie::new("plain", "one"));
        jar.add_signed(Cookie::new("signed", "secret")).unwrap();
        NoContent
    }

    async fn read_cookies(ctx: Ctx<(), ()>) -> Text<String> {
        let jar = ctx.extensions().get::<CookieJar>().unwrap();
        let plain = jar.get("plain").map(|cookie| cookie.value().to_owned());
        let signed = jar
            .get_signed("signed")
            .map(|cookie| cookie.value().to_owned());
        Text(format!(
            "{}|{}",
            plain.as_deref().unwrap_or("none"),
            signed.as_deref().unwrap_or("none")
        ))
    }

    async fn remove_cookie(ctx: Ctx<(), ()>) -> NoContent {
        let jar = ctx.extensions().get::<CookieJar>().unwrap();
        jar.remove(Cookie::build("plain").path("/").build());
        NoContent
    }

    #[tokio::test]
    async fn cookie_manager_reads_adds_signs_and_removes_cookies() {
        let key = Key::from(&[7u8; 64]);
        let mut app = App::new(()).layer(CookieManager::new().with_signing_key(key));
        app.get("/set").input::<()>().handle(set_cookies).unwrap();
        app.get("/read").input::<()>().handle(read_cookies).unwrap();
        app.get("/remove")
            .input::<()>()
            .handle(remove_cookie)
            .unwrap();
        let server = TestServer::start(app).await;

        let response = send(server.addr, "GET", "/set", &[], b"").await;
        assert_eq!(response.status, 204);
        assert_eq!(response.header_values("set-cookie").len(), 2);
        let cookies = response.cookie_header();

        let response = send(server.addr, "GET", "/read", &[("Cookie", &cookies)], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"one|secret");

        let tampered = cookies
            .split("; ")
            .map(|pair| {
                if pair.starts_with("signed=") {
                    format!("{pair}x")
                } else {
                    pair.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        let response = send(server.addr, "GET", "/read", &[("Cookie", &tampered)], b"").await;
        assert_eq!(response.body, b"one|none");

        let response = send(server.addr, "GET", "/remove", &[("Cookie", &cookies)], b"").await;
        assert_eq!(response.status, 204);
        assert!(
            response
                .header_values("set-cookie")
                .iter()
                .any(|value| value.contains("plain=") && value.contains("Max-Age=0"))
        );

        server.stop().await;
    }
}

#[cfg(feature = "csrf")]
mod session_csrf_tests {
    use super::*;
    use std::time::Duration;

    use keldstone::sessions::{Key, MemorySessionStore, Session, Sessions};
    use keldstone::{App, Csrf, CsrfToken, Ctx, NoContent, Text};

    async fn token(ctx: Ctx<(), ()>) -> Text<String> {
        let token = ctx.extensions().get::<CsrfToken>().unwrap();
        Text(token.as_str().to_owned())
    }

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

    async fn logout(ctx: Ctx<(), ()>) -> NoContent {
        ctx.extensions().get::<Session>().unwrap().destroy();
        NoContent
    }

    #[tokio::test]
    async fn sessions_and_csrf_issue_tokens_and_protect_unsafe_methods() {
        let key = Key::from(&[9u8; 64]);
        let sessions = Sessions::new(MemorySessionStore::new(), key)
            .cookie_name("sid")
            .secure(false)
            .ttl(Duration::from_secs(600));
        let mut app = App::new(()).layer(sessions).layer(Csrf::new());
        app.get("/csrf").input::<()>().handle(token).unwrap();
        app.post("/login").input::<()>().handle(login).unwrap();
        app.get("/profile").input::<()>().handle(profile).unwrap();
        app.post("/logout").input::<()>().handle(logout).unwrap();
        let server = TestServer::start(app).await;

        let response = send(server.addr, "GET", "/csrf", &[], b"").await;
        assert_eq!(response.status, 200);
        let csrf = response.text().unwrap();
        assert!(!csrf.is_empty());
        let cookie = response.cookie_header();
        assert!(cookie.starts_with("sid="));

        let response = send(server.addr, "POST", "/login", &[("Cookie", &cookie)], b"").await;
        assert_eq!(response.status, 403);

        let response = send(
            server.addr,
            "POST",
            "/login",
            &[("Cookie", &cookie), ("X-CSRF-Token", csrf)],
            b"",
        )
        .await;
        assert_eq!(response.status, 204);
        let cookie = response.cookie_header();

        let response = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"alice");

        let response = send(
            server.addr,
            "POST",
            "/logout",
            &[("Cookie", &cookie), ("X-CSRF-Token", csrf)],
            b"",
        )
        .await;
        assert_eq!(response.status, 204);
        assert!(
            response
                .header_values("set-cookie")
                .iter()
                .any(|value| value.contains("Max-Age=0"))
        );

        let response = send(server.addr, "GET", "/profile", &[("Cookie", &cookie)], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"none");

        server.stop().await;
    }
}

#[cfg(feature = "auth")]
mod auth_tests {
    use super::*;
    use keldstone::auth::{ApiKey, BasicCredentials, BearerToken};
    use keldstone::{App, Ctx, Input, Text};

    #[derive(Input)]
    struct BearerInput {
        #[input(header = "authorization")]
        token: BearerToken,
    }

    async fn bearer(ctx: Ctx<BearerInput, ()>) -> Text<String> {
        Text(ctx.token.token().to_owned())
    }

    #[derive(Input)]
    struct BasicInput {
        #[input(header = "authorization")]
        credentials: BasicCredentials,
    }

    async fn basic(ctx: Ctx<BasicInput, ()>) -> Text<String> {
        Text(format!(
            "{}:{}",
            ctx.credentials.username(),
            ctx.credentials.password()
        ))
    }

    #[derive(Input)]
    struct ApiKeyInput {
        #[input(header = "x-api-key")]
        key: ApiKey,
    }

    async fn api_key(ctx: Ctx<ApiKeyInput, ()>) -> Text<String> {
        Text(ctx.key.value().to_owned())
    }

    #[tokio::test]
    async fn bearer_basic_and_api_key_inputs_parse_headers() {
        let mut app = App::new(());
        app.get("/bearer")
            .input::<BearerInput>()
            .handle(bearer)
            .unwrap();
        app.get("/basic")
            .input::<BasicInput>()
            .handle(basic)
            .unwrap();
        app.get("/key")
            .input::<ApiKeyInput>()
            .handle(api_key)
            .unwrap();
        let server = TestServer::start(app).await;

        let response = send(
            server.addr,
            "GET",
            "/bearer",
            &[("Authorization", "Bearer abc")],
            b"",
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"abc");

        let response = send(
            server.addr,
            "GET",
            "/bearer",
            &[("Authorization", "Basic abc")],
            b"",
        )
        .await;
        assert_eq!(response.status, 400);
        assert_eq!(
            response.problem()["errors"][0]["pointer"],
            "#/headers/authorization"
        );
        assert_eq!(response.problem()["errors"][0]["code"], "invalid");

        let response = send(
            server.addr,
            "GET",
            "/basic",
            &[("Authorization", "Basic dXNlcjpwYXNz")],
            b"",
        )
        .await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"user:pass");

        let response = send(
            server.addr,
            "GET",
            "/basic",
            &[("Authorization", "Basic !!!")],
            b"",
        )
        .await;
        assert_eq!(response.status, 400);
        assert_eq!(response.problem()["errors"][0]["code"], "invalid");

        let response = send(server.addr, "GET", "/key", &[("X-API-Key", "secret")], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"secret");

        let response = send(server.addr, "GET", "/key", &[("X-API-Key", "")], b"").await;
        assert_eq!(response.status, 400);
        assert_eq!(response.problem()["errors"][0]["code"], "invalid");

        server.stop().await;
    }
}

#[cfg(all(feature = "security", feature = "rate-limit"))]
mod security_rate_limit_tests {
    use super::*;
    use std::time::Duration;

    use keldstone::{
        App, ClientIp, Ctx, NoContent, RateLimit, RateLimitDecision, RateLimitStore,
        RateLimitStoreError, RateLimitStoreFuture, SecurityHeaders, Text, TrustedProxies,
    };

    struct RejectingStore;

    impl RateLimitStore for RejectingStore {
        fn decide<'a>(
            &'a self,
            _key: &'a str,
            _limit: u32,
            _window: Duration,
        ) -> RateLimitStoreFuture<'a> {
            Box::pin(async {
                Ok(RateLimitDecision {
                    allowed: false,
                    remaining: 0,
                    reset_seconds: 1,
                })
            })
        }
    }

    struct FailingStore;

    impl RateLimitStore for FailingStore {
        fn decide<'a>(
            &'a self,
            _key: &'a str,
            _limit: u32,
            _window: Duration,
        ) -> RateLimitStoreFuture<'a> {
            Box::pin(async { Err(RateLimitStoreError::new("store unavailable")) })
        }
    }

    async fn ok(_ctx: Ctx<(), ()>) -> NoContent {
        NoContent
    }

    async fn client_ip(ctx: Ctx<(), ()>) -> Text<String> {
        Text(
            ctx.extensions()
                .get::<ClientIp>()
                .map(|client| client.ip().to_string())
                .unwrap_or_else(|| "none".to_owned()),
        )
    }

    #[tokio::test]
    async fn trusted_proxy_selects_client_ip_and_security_headers_use_forwarded_scheme() {
        let mut app = App::new(())
            .layer(TrustedProxies::loopback())
            .layer(SecurityHeaders::new());
        app.get("/").input::<()>().handle(ok).unwrap();
        app.get("/ip").input::<()>().handle(client_ip).unwrap();
        let server = TestServer::start(app).await;

        let response = send(server.addr, "GET", "/", &[], b"").await;
        assert_eq!(response.status, 204);
        assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(response.header("x-frame-options"), Some("DENY"));
        assert_eq!(response.header("referrer-policy"), Some("no-referrer"));
        assert!(response.header("content-security-policy").is_some());
        assert_eq!(response.header("strict-transport-security"), None);

        let response = send(
            server.addr,
            "GET",
            "/",
            &[("X-Forwarded-Proto", "https")],
            b"",
        )
        .await;
        assert_eq!(response.status, 204);
        assert_eq!(
            response.header("strict-transport-security"),
            Some("max-age=31536000; includeSubDomains")
        );

        let response = send(
            server.addr,
            "GET",
            "/ip",
            &[("X-Forwarded-For", "203.0.113.7, 127.0.0.1")],
            b"",
        )
        .await;
        assert_eq!(response.body, b"203.0.113.7");

        let response = send(
            server.addr,
            "GET",
            "/ip",
            &[("X-Forwarded-For", "not-an-ip")],
            b"",
        )
        .await;
        assert_eq!(response.body, b"none");

        server.stop().await;
    }

    #[tokio::test]
    async fn rate_limit_uses_trusted_client_ip_and_reports_limits() {
        let mut app = App::new(())
            .layer(TrustedProxies::loopback())
            .layer(RateLimit::new(2, Duration::from_secs(60)));
        app.get("/").input::<()>().handle(ok).unwrap();
        let server = TestServer::start(app).await;

        let response = send(
            server.addr,
            "GET",
            "/",
            &[("X-Forwarded-For", "203.0.113.1")],
            b"",
        )
        .await;
        assert_eq!(response.status, 204);
        assert_eq!(response.header("ratelimit-limit"), Some("2"));
        assert_eq!(response.header("ratelimit-remaining"), Some("1"));

        let response = send(
            server.addr,
            "GET",
            "/",
            &[("X-Forwarded-For", "203.0.113.1")],
            b"",
        )
        .await;
        assert_eq!(response.status, 204);
        assert_eq!(response.header("ratelimit-remaining"), Some("0"));

        let response = send(
            server.addr,
            "GET",
            "/",
            &[("X-Forwarded-For", "203.0.113.1")],
            b"",
        )
        .await;
        assert_eq!(response.status, 429);
        assert_eq!(response.header("ratelimit-remaining"), Some("0"));
        assert!(response.header("retry-after").is_some());

        let response = send(
            server.addr,
            "GET",
            "/",
            &[("X-Forwarded-For", "203.0.113.2")],
            b"",
        )
        .await;
        assert_eq!(response.status, 204);

        server.stop().await;
    }

    #[tokio::test]
    async fn untrusted_forwarded_for_cannot_bypass_the_rate_limit() {
        let mut app = App::new(())
            .layer(TrustedProxies::new([std::net::IpAddr::from([10, 0, 0, 1])]))
            .layer(RateLimit::new(1, Duration::from_secs(60)));
        app.get("/").input::<()>().handle(ok).unwrap();
        let server = TestServer::start(app).await;

        let response = send(
            server.addr,
            "GET",
            "/",
            &[("X-Forwarded-For", "203.0.113.1")],
            b"",
        )
        .await;
        assert_eq!(response.status, 204);

        let response = send(
            server.addr,
            "GET",
            "/",
            &[("X-Forwarded-For", "203.0.113.2")],
            b"",
        )
        .await;
        assert_eq!(response.status, 429);

        server.stop().await;
    }

    #[tokio::test]
    async fn rate_limit_accepts_a_pluggable_store() {
        let mut app = App::new(())
            .layer(RateLimit::new(2, Duration::from_secs(60)).with_store(RejectingStore));
        app.get("/").input::<()>().handle(ok).unwrap();
        let server = TestServer::start(app).await;
        let response = send(server.addr, "GET", "/", &[], b"").await;
        assert_eq!(response.status, 429);
        assert_eq!(response.header("ratelimit-remaining"), Some("0"));
        server.stop().await;
    }

    #[tokio::test]
    async fn rate_limit_store_errors_fail_open() {
        let mut app =
            App::new(()).layer(RateLimit::new(2, Duration::from_secs(60)).with_store(FailingStore));
        app.get("/").input::<()>().handle(ok).unwrap();
        let server = TestServer::start(app).await;
        let response = send(server.addr, "GET", "/", &[], b"").await;
        assert_eq!(response.status, 204);
        assert!(response.header("ratelimit-limit").is_none());
        server.stop().await;
    }
}

#[cfg(feature = "sse")]
mod sse_tests {
    use super::*;
    use std::io;
    use std::time::Duration;

    use futures_util::stream;
    use keldstone::{App, Ctx, Sse, SseEvent};

    async fn events(_ctx: Ctx<(), ()>) -> Sse {
        Sse::new(stream::iter([
            Ok::<_, io::Error>(
                SseEvent::data("line1\nline2")
                    .event("update")
                    .id("1")
                    .retry(Duration::from_millis(1000)),
            ),
            Ok(SseEvent::data("done")),
        ]))
    }

    async fn slow_events(_ctx: Ctx<(), ()>) -> Sse {
        let events = stream::unfold((), |_| async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            None::<(io::Result<SseEvent>, ())>
        });
        Sse::new(events).keep_alive(Duration::from_millis(5))
    }

    #[tokio::test]
    async fn sse_formats_events_and_sets_stream_headers() {
        let mut app = App::new(());
        app.get("/events").input::<()>().handle(events).unwrap();
        app.get("/slow").input::<()>().handle(slow_events).unwrap();
        let server = TestServer::start(app).await;

        let response = send(server.addr, "GET", "/events", &[], b"").await;
        assert_eq!(response.status, 200);
        assert_eq!(response.header("content-type"), Some("text/event-stream"));
        assert_eq!(response.header("cache-control"), Some("no-cache"));
        assert_eq!(response.header("x-accel-buffering"), Some("no"));
        assert_eq!(
            String::from_utf8(response.body).unwrap(),
            "event: update\nid: 1\nretry: 1000\ndata: line1\ndata: line2\n\ndata: done\n\n"
        );

        let response = send(server.addr, "GET", "/slow", &[], b"").await;
        assert_eq!(response.status, 200);
        assert!(String::from_utf8(response.body).unwrap().contains(":\n\n"));

        server.stop().await;
    }
}
