#![cfg(feature = "negotiation")]

use keldstone::{
    Accept, Accepted, App, Ctx, IntoResponse, MediaType, Response, Text, not_acceptable,
};
use support::{TestServer, send};

mod support;

fn media(value: &str) -> MediaType {
    MediaType::parse(value).unwrap()
}

#[test]
fn accept_quality_wildcards_and_specificity_are_resolved() {
    let json = media("application/json");
    let html = media("text/html");
    let text = media("text/plain");

    let accept = Accept::parse("text/*;q=0.5, application/json;q=0.9, */*;q=0.1");
    assert_eq!(accept.best_of(&[text.clone(), json.clone()]), Some(&json));
    assert!(accept.accepts(&json));
    assert!(accept.accepts(&text));

    let accept = Accept::parse("text/*;q=0.5, text/html;q=0.1");
    assert_eq!(
        accept.best_of(&[html.clone(), text.clone()]),
        Some(&text),
        "more specific text/html has a lower quality than text/*"
    );

    let accept = Accept::parse("text/html;q=0, */*;q=0.5");
    assert_eq!(accept.best_of(&[html.clone(), json.clone()]), Some(&json));
    assert!(!accept.accepts(&html));

    assert_eq!(
        Accept::default().best_of(std::slice::from_ref(&html)),
        Some(&html)
    );
    assert!(Accept::parse("").best_of(&[html]).is_none());
    assert!(MediaType::parse("not a media type").is_err());
}

#[test]
fn accept_quality_values_must_be_valid_rfc_9110_qvalues() {
    let json = media("application/json");
    let xml = media("application/xml");

    for accept in [
        "application/json;q=1.5",
        "application/json;q=2",
        "application/json;q=NaN",
        "application/json;q=Infinity",
        "application/json;q=-0.1",
        "application/json;q=.5",
        "application/json;q=0.1234",
        "application/json;q=1.001",
        "application/json;q=abc",
    ] {
        assert_eq!(
            Accept::parse(accept).best_of(std::slice::from_ref(&json)),
            None,
            "{accept} must not accept a media range with an invalid qvalue"
        );
    }

    let accept = Accept::parse("application/json;q=1.5, application/xml;q=0.5");
    assert_eq!(
        accept.best_of(&[json.clone(), xml.clone()]),
        Some(&xml),
        "an invalid-q range must not outrank a valid range"
    );

    for (accept, expected) in [
        ("application/json;q=0", false),
        ("application/json;q=0.0", false),
        ("application/json;q=0.500", true),
        ("application/json;q=1", true),
        ("application/json;q=1.000", true),
    ] {
        assert_eq!(
            Accept::parse(accept).accepts(&json),
            expected,
            "valid qvalue handling regressed for {accept}"
        );
    }
}

async fn negotiate(ctx: Ctx<(), ()>) -> Response {
    let accepted = ctx.extensions().get::<Accepted>().unwrap();
    let available = [media("application/json"), media("text/html")];
    let Some(best) = accepted.best_of(&available) else {
        return not_acceptable();
    };
    let mut response = Text(best.as_str().to_owned()).into_response();
    accepted.vary_accept(&mut response);
    response
}

async fn inspect(ctx: Ctx<(), ()>) -> Text<String> {
    let accepted = ctx.extensions().get::<Accepted>().unwrap();
    Text(format!(
        "{}|{}",
        accepted.accept().raw().unwrap_or("none"),
        accepted
            .content_type()
            .map(MediaType::as_str)
            .unwrap_or("none")
    ))
}

fn app() -> App<()> {
    let mut app = App::new(()).with_content_negotiation();
    app.get("/negotiate")
        .input::<()>()
        .handle(negotiate)
        .unwrap();
    app.post("/inspect").input::<()>().handle(inspect).unwrap();
    app
}

#[tokio::test]
async fn content_negotiation_extension_selects_and_varies() {
    let server = TestServer::start(app()).await;

    let response = send(
        server.addr,
        "GET",
        "/negotiate",
        &[("Accept", "text/plain;q=0.5, application/json;q=0.9")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.text().unwrap(), "application/json");
    assert!(
        response
            .header_values("vary")
            .iter()
            .any(|value| value.contains("Accept"))
    );

    let response = send(
        server.addr,
        "GET",
        "/negotiate",
        &[("Accept", "text/plain")],
        b"",
    )
    .await;
    assert_eq!(response.status, 406);
    assert!(
        response
            .header_values("vary")
            .iter()
            .any(|value| value.contains("Accept"))
    );
    assert_eq!(
        response.header_values("content-type").first().copied(),
        Some("application/problem+json")
    );

    let response = send(server.addr, "GET", "/negotiate", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(response.text().unwrap(), "application/json");

    let response = send(
        server.addr,
        "POST",
        "/inspect",
        &[("Content-Type", "application/json; charset=utf-8")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.text().unwrap(),
        "none|application/json; charset=utf-8"
    );
    server.stop().await;
}

async fn constrained(ctx: Ctx<(), ()>) -> Text<String> {
    let accepted = ctx.extensions().get::<Accepted>().unwrap();
    Text(accepted.accept().raw().unwrap_or("none").to_owned())
}

#[test]
fn invalid_route_media_type_is_rejected_at_registration() {
    let mut app = App::new(());
    let error = app
        .get("/bad")
        .produces("not a media type")
        .input::<()>()
        .handle(constrained)
        .unwrap_err();
    assert!(matches!(
        error,
        keldstone::RouteError::InvalidMediaType(value) if value == "not a media type"
    ));
}

#[tokio::test]
async fn route_constraints_negotiate_accept_and_content_type_and_insert_the_extension() {
    let mut app = App::new(());
    app.post("/constrained")
        .produces("application/json")
        .produces("text/plain")
        .consumes("application/json")
        .input::<()>()
        .handle(constrained)
        .unwrap();
    let server = TestServer::start(app).await;

    let response = send(
        server.addr,
        "POST",
        "/constrained",
        &[
            ("Accept", "text/plain"),
            ("Content-Type", "application/json"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.text().unwrap(), "text/plain");
    assert!(
        response
            .header_values("vary")
            .iter()
            .any(|value| value.contains("Accept"))
    );

    let response = send(
        server.addr,
        "POST",
        "/constrained",
        &[
            ("Accept", "image/png"),
            ("Content-Type", "application/json"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(response.status, 406);

    let response = send(
        server.addr,
        "POST",
        "/constrained",
        &[
            ("Accept", "application/json"),
            ("Content-Type", "text/plain"),
        ],
        b"{}",
    )
    .await;
    assert_eq!(response.status, 415);
    server.stop().await;
}

#[test]
fn vary_helper_does_not_duplicate_an_existing_accept_entry() {
    let mut response = Response::empty(http::StatusCode::OK);
    response.headers_mut().append(
        http::header::VARY,
        http::HeaderValue::from_static("Accept-Encoding, Accept"),
    );
    keldstone::negotiation::append_vary_accept(response.headers_mut());
    assert_eq!(
        response
            .headers()
            .iter()
            .filter(|(name, _)| *name == http::header::VARY)
            .count(),
        1
    );
}
