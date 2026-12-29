use keldstone::{App, Ctx, Input, Json, JsonSchema, NoContent, RawCtx, RouteKind, RouteUrlError};
use serde::Serialize;

#[derive(Input)]
struct ThingInput {
    #[input(path)]
    id: u32,
}

#[derive(Serialize, JsonSchema)]
struct Thing {
    id: u32,
}

async fn get_thing(ctx: Ctx<ThingInput, ()>) -> Json<Thing> {
    Json(Thing { id: ctx.id })
}

async fn raw_ok(_ctx: RawCtx<()>) -> NoContent {
    NoContent
}

#[test]
fn catalog_lists_typed_and_raw_routes_without_failing_on_schema_errors() {
    #[derive(Serialize, JsonSchema)]
    struct Bad {
        value: u64,
    }

    async fn bad(_ctx: Ctx<(), ()>) -> Json<Bad> {
        unreachable!()
    }

    let mut app = App::new(());
    app.get("/things/{id}")
        .name("thing")
        .summary("Get a thing")
        .tag("things")
        .deprecated()
        .sunset("Wed, 31 Dec 2026 23:59:59 GMT")
        .input::<ThingInput>()
        .handle(get_thing)
        .unwrap();
    app.post("/raw")
        .name("raw")
        .stream_request_body()
        .handle_raw(raw_ok)
        .unwrap();
    app.get("/bad")
        .name("bad")
        .input::<()>()
        .handle(bad)
        .unwrap();

    let metadata = app.route_metadata();
    let raw = metadata
        .iter()
        .find(|route| route.name() == Some("raw"))
        .expect("raw metadata");
    assert_eq!(raw.kind(), RouteKind::Raw);
    assert!(raw.request_streaming());
    assert!(raw.operation_id().is_none());
    let typed = metadata
        .iter()
        .find(|route| route.name() == Some("thing"))
        .expect("typed metadata");
    assert_eq!(typed.kind(), RouteKind::Typed);
    assert!(typed.operation_id().is_some());
    assert!(!typed.request_streaming());
    assert!(typed.deprecated());
    assert_eq!(typed.sunset(), Some("Wed, 31 Dec 2026 23:59:59 GMT"));
    assert!(typed.source().is_some());

    let catalog = app.route_catalog();
    assert_eq!(catalog.routes().len(), 3);
    let paths = catalog
        .routes()
        .iter()
        .map(|route| route.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(paths, ["/bad", "/raw", "/things/{id}"]);

    let bad = catalog
        .routes()
        .iter()
        .find(|route| route.path == "/bad")
        .expect("bad route");
    assert!(bad.contract.is_none());
    assert!(bad.contract_error.is_some());

    let raw = catalog
        .routes()
        .iter()
        .find(|route| route.path == "/raw")
        .expect("raw route");
    assert_eq!(raw.kind, RouteKind::Raw);
    assert!(raw.request_streaming);
    assert!(raw.contract.is_none());
    assert!(raw.contract_error.is_none());

    let typed = catalog
        .routes()
        .iter()
        .find(|route| route.path == "/things/{id}")
        .expect("typed route");
    assert_eq!(typed.kind, RouteKind::Typed);
    assert!(typed.deprecated);
    assert_eq!(
        typed.sunset.as_deref(),
        Some("Wed, 31 Dec 2026 23:59:59 GMT")
    );
    assert!(typed.source.is_some());
    let contract = typed.contract.as_ref().expect("typed contract");
    assert_eq!(contract.response_kind, Some(keldstone::ResponseKind::Json));
    assert_eq!(contract.input.path.len(), 1);
    assert_eq!(contract.input.path[0].name, "id");

    let json = app.route_catalog_json().expect("catalog json");
    let value: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    assert_eq!(value["routes"].as_array().expect("routes").len(), 3);
    assert!(value["routes"][0]["contractError"].is_string());
    assert!(value["routes"][1].get("contract").is_none());
    assert_eq!(
        app.route_catalog_json().expect("catalog json"),
        json,
        "catalog serialization must be deterministic"
    );
}

#[test]
fn url_for_renders_named_routes_with_encoding_and_errors() {
    let mut app = App::new(());
    app.get("/users/{id}")
        .name("user")
        .handle_raw(raw_ok)
        .unwrap();
    app.post("/users/{id}")
        .name("user")
        .handle_raw(raw_ok)
        .unwrap();
    app.get("/files/{*path}")
        .name("file")
        .handle_raw(raw_ok)
        .unwrap();
    app.get("/plain").name("same").handle_raw(raw_ok).unwrap();
    app.get("/other").name("same").handle_raw(raw_ok).unwrap();

    assert_eq!(
        app.url_for("user", [("id", "42")]).expect("user url"),
        "/users/42"
    );
    assert_eq!(
        app.url_for("user", [("id", "a b/c")]).expect("encoded url"),
        "/users/a%20b%2Fc"
    );
    assert_eq!(
        app.url_for("file", [("path", "a b/c")]).expect("catch-all"),
        "/files/a%20b/c"
    );
    assert_eq!(
        app.url_for("file", [("path", "")])
            .expect("empty catch-all"),
        "/files/"
    );
    assert_eq!(
        app.url_for("same", []).unwrap_err(),
        RouteUrlError::AmbiguousRoute {
            name: "same".to_owned(),
            templates: vec!["/other".to_owned(), "/plain".to_owned()],
        }
    );
    assert_eq!(
        app.url_for("missing", []).unwrap_err(),
        RouteUrlError::UnknownRoute("missing".to_owned())
    );
    assert!(matches!(
        app.url_for("user", []).unwrap_err(),
        RouteUrlError::MissingParameter { .. }
    ));
    assert!(matches!(
        app.url_for("user", [("id", "1"), ("extra", "x")])
            .unwrap_err(),
        RouteUrlError::UnexpectedParameter { .. }
    ));
    assert!(matches!(
        app.url_for("user", [("id", "")]).unwrap_err(),
        RouteUrlError::InvalidValue { .. }
    ));
    assert!(matches!(
        app.url_for("file", [("path", "a//b")]).unwrap_err(),
        RouteUrlError::InvalidValue { .. }
    ));
}

#[test]
fn group_prefixes_are_visible_in_url_for_and_catalog() {
    let mut app = App::new(());
    app.group("/api", |group| {
        group.get("/items/{id}").name("item").handle_raw(raw_ok)?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        app.url_for("item", [("id", "7")]).expect("grouped url"),
        "/api/items/7"
    );
    let catalog = app.route_catalog();
    assert!(
        catalog
            .routes()
            .iter()
            .any(|route| route.path == "/api/items/{id}")
    );
}

#[test]
fn route_metadata_keeps_operation_id_for_typed_routes_without_a_contract() {
    async fn bodyless_raw_like(_ctx: Ctx<(), ()>) -> NoContent {
        NoContent
    }
    let mut app = App::new(());
    app.get("/typed")
        .input::<()>()
        .operation_id("typedRoute")
        .handle(bodyless_raw_like)
        .unwrap();
    let catalog = app.route_catalog();
    let route = catalog
        .routes()
        .iter()
        .find(|route| route.path == "/typed")
        .expect("typed route");
    assert_eq!(route.operation_id.as_deref(), Some("typedRoute"));
    assert!(route.contract.is_some());
}
