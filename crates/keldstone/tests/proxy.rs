#![cfg(feature = "security")]

use keldstone::{App, Ctx, ForwardedScheme, Scheme, Text, TrustedProxies};

use support::{TestServer, send};

mod support;

async fn effective(ctx: Ctx<(), ()>) -> Text<String> {
    let client = ctx
        .extensions()
        .get::<keldstone::ClientIp>()
        .map(|client| client.ip().to_string())
        .unwrap_or_else(|| "none".to_owned());
    let scheme = ctx
        .extensions()
        .get::<ForwardedScheme>()
        .map(|forwarded| match forwarded.scheme() {
            Scheme::Https => "https",
            Scheme::Http => "http",
        })
        .unwrap_or("none");
    Text(format!("{client}|{scheme}"))
}

fn app(proxies: TrustedProxies) -> App<()> {
    let mut app = App::new(()).layer(proxies);
    app.get("/").input::<()>().handle(effective).unwrap();
    app
}

#[tokio::test]
async fn cidr_trust_and_rfc_forwarded_are_used_before_x_forwarded_headers() {
    let proxies = TrustedProxies::new([]).parse_cidr("127.0.0.0/8").unwrap();
    let server = TestServer::start(app(proxies)).await;

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("Forwarded", "for=203.0.113.7;proto=https, for=127.0.0.1"),
            ("X-Forwarded-For", "198.51.100.9"),
            ("X-Forwarded-Proto", "http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"203.0.113.7|https");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[("Forwarded", "for=\"[2001:db8::1]:4711\";proto=https")],
        b"",
    )
    .await;
    assert_eq!(response.body, b"2001:db8::1|https");
    server.stop().await;
}

#[tokio::test]
async fn malformed_forwarded_fails_closed_and_x_forwarded_remains_a_fallback() {
    let proxies = TrustedProxies::new([]).parse_cidr("127.0.0.0/8").unwrap();
    let server = TestServer::start(app(proxies)).await;

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("Forwarded", "for=not-an-ip;proto=https"),
            ("X-Forwarded-For", "198.51.100.9"),
            ("X-Forwarded-Proto", "https"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"none|none");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-For", "198.51.100.9, 127.0.0.1"),
            ("X-Forwarded-Proto", "https"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"198.51.100.9|https");
    server.stop().await;
}

#[tokio::test]
async fn forwarded_proto_uses_the_selected_rightmost_hop() {
    let server = TestServer::start(app(TrustedProxies::loopback())).await;

    let response = send(
        server.addr,
        "GET",
        "/",
        &[(
            "Forwarded",
            "for=198.51.100.1;proto=https, for=203.0.113.9;proto=http",
        )],
        b"",
    )
    .await;
    assert_eq!(response.body, b"203.0.113.9|http");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("Forwarded", "for=198.51.100.1;proto=https"),
            ("Forwarded", "for=203.0.113.9;proto=http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"203.0.113.9|http");

    // The selected hop's proto is used, not an arbitrary last proto.
    let response = send(
        server.addr,
        "GET",
        "/",
        &[(
            "Forwarded",
            "for=198.51.100.1;proto=https, for=127.0.0.1;proto=http",
        )],
        b"",
    )
    .await;
    assert_eq!(response.body, b"198.51.100.1|https");

    server.stop().await;
}

#[tokio::test]
async fn ipv4_mapped_forwarded_clients_and_proxies_are_canonicalized() {
    let server = TestServer::start(app(TrustedProxies::loopback())).await;

    let response = send(
        server.addr,
        "GET",
        "/",
        &[("Forwarded", "for=\"::ffff:198.51.100.9\";proto=https")],
        b"",
    )
    .await;
    assert_eq!(response.body, b"198.51.100.9|https");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[(
            "Forwarded",
            "for=198.51.100.9;proto=https, for=::ffff:127.0.0.1;proto=http",
        )],
        b"",
    )
    .await;
    assert_eq!(response.body, b"198.51.100.9|https");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-For", "::ffff:198.51.100.9, ::ffff:127.0.0.1"),
            ("X-Forwarded-Proto", "https, http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"198.51.100.9|https");

    server.stop().await;
}

#[tokio::test]
async fn x_forwarded_proto_uses_the_selected_rightmost_hop() {
    let server = TestServer::start(app(TrustedProxies::loopback())).await;

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-For", "198.51.100.1, 203.0.113.9"),
            ("X-Forwarded-Proto", "https, http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"203.0.113.9|http");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-For", "198.51.100.1"),
            ("X-Forwarded-For", "203.0.113.9"),
            ("X-Forwarded-Proto", "https"),
            ("X-Forwarded-Proto", "http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"203.0.113.9|http");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-For", "198.51.100.1, 127.0.0.1"),
            ("X-Forwarded-Proto", "https, http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"198.51.100.1|https");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-Proto", "https"),
            ("X-Forwarded-Proto", "http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"none|http");

    // When XFF and XFP lengths differ, use the closest hop's final protocol.
    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-For", "198.51.100.1, 203.0.113.9"),
            ("X-Forwarded-Proto", "https"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"203.0.113.9|https");

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-For", "198.51.100.1"),
            ("X-Forwarded-Proto", "https, http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"198.51.100.1|http");

    server.stop().await;
}

#[tokio::test]
async fn spoofed_leftmost_forwarded_proto_does_not_emit_hsts() {
    let mut app = App::new(())
        .layer(TrustedProxies::loopback())
        .layer(keldstone::SecurityHeaders::new());
    app.get("/").input::<()>().handle(effective).unwrap();
    let server = TestServer::start(app).await;

    let response = send(
        server.addr,
        "GET",
        "/",
        &[(
            "Forwarded",
            "for=198.51.100.1;proto=https, for=203.0.113.9;proto=http",
        )],
        b"",
    )
    .await;
    assert_eq!(response.body, b"203.0.113.9|http");
    assert_eq!(response.header("strict-transport-security"), None);

    let response = send(
        server.addr,
        "GET",
        "/",
        &[
            ("X-Forwarded-For", "198.51.100.1, 203.0.113.9"),
            ("X-Forwarded-Proto", "https"),
            ("X-Forwarded-Proto", "http"),
        ],
        b"",
    )
    .await;
    assert_eq!(response.body, b"203.0.113.9|http");
    assert_eq!(response.header("strict-transport-security"), None);

    let response = send(
        server.addr,
        "GET",
        "/",
        &[("X-Forwarded-Proto", "https")],
        b"",
    )
    .await;
    assert_eq!(response.body, b"none|https");
    assert!(response.header("strict-transport-security").is_some());

    server.stop().await;
}
