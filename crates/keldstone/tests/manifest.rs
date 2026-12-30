#![allow(dead_code)]

use std::collections::BTreeMap;

use keldstone::ResponseKind;
use keldstone::{
    App, Created, Ctx, Handler, Input, Json, JsonSchema, NoContent, RawCtx, Response, RouteError,
    SafeI53, SafeU53, Schema,
};
use serde::{Deserialize, Serialize};

#[derive(Input)]
struct GetUser {
    #[input(path)]
    id: u32,
    #[input(query)]
    verbose: Option<bool>,
    #[input(query)]
    tags: Vec<String>,
}

#[derive(Input)]
struct DeleteUser {
    #[input(path)]
    id: u32,
}

#[derive(Deserialize, JsonSchema)]
struct NewUser {
    name: String,
    email: Option<String>,
}

#[derive(Input)]
struct CreateUser {
    #[input(body)]
    draft: NewUser,
}

#[derive(Input)]
struct Search {
    #[input(query)]
    q: String,
    #[input(query)]
    page: Option<u32>,
    #[input(query)]
    labels: Vec<String>,
}

#[derive(Serialize, JsonSchema)]
enum Role {
    Admin,
    Member,
}

#[derive(Serialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Status {
    Active { since: u32 },
    Suspended { reason: Option<String> },
}

#[derive(Serialize, JsonSchema)]
struct User {
    id: u32,
    name: String,
    email: Option<String>,
    roles: Vec<Role>,
    status: Status,
    metadata: BTreeMap<String, String>,
}

async fn get_user(_ctx: Ctx<GetUser, ()>) -> Json<User> {
    unreachable!("manifest tests do not serve requests")
}

async fn delete_user(_ctx: Ctx<DeleteUser, ()>) -> NoContent {
    unreachable!("manifest tests do not serve requests")
}

async fn create_user(_ctx: Ctx<CreateUser, ()>) -> Created<User> {
    unreachable!("manifest tests do not serve requests")
}

async fn search_users(_ctx: Ctx<Search, ()>) -> Json<Vec<User>> {
    unreachable!("manifest tests do not serve requests")
}

async fn no_content(_ctx: Ctx<(), ()>) -> NoContent {
    unreachable!("manifest tests do not serve requests")
}

async fn raw_response(_ctx: Ctx<(), ()>) -> Response {
    unreachable!("manifest tests do not serve requests")
}

async fn raw_route(_ctx: RawCtx<()>) -> Response {
    unreachable!("manifest tests do not serve requests")
}

fn register_main_route(app: &mut App<()>, route: usize) {
    match route {
        0 => {
            app.get("/search")
                .input::<Search>()
                .operation_id("searchUsers")
                .handle(search_users)
                .unwrap();
        }
        1 => {
            app.post("/users")
                .input::<CreateUser>()
                .operation_id("createUser")
                .handle(create_user)
                .unwrap();
        }
        2 => {
            app.get("/users/{id}")
                .input::<GetUser>()
                .handle(get_user)
                .unwrap();
        }
        3 => {
            app.delete("/users/{id}")
                .input::<DeleteUser>()
                .handle(delete_user)
                .unwrap();
        }
        _ => unreachable!("unknown route id"),
    }
}

fn build_app(order: &[usize]) -> App<()> {
    let mut app = App::new(());
    for route in order {
        register_main_route(&mut app, *route);
    }
    app
}

fn with_exclusions(mut app: App<()>) -> App<()> {
    // Typed input with a raw response: schema-bearing input, schema-less output.
    app.get("/raw-typed")
        .input::<()>()
        .handle(raw_response)
        .unwrap();
    // Raw route.
    app.get("/raw-route/{id}").handle_raw(raw_route).unwrap();
    // Explicit HEAD and OPTIONS are not generated as client operations.
    app.head("/head").input::<()>().handle(no_content).unwrap();
    app.options("/options")
        .input::<()>()
        .handle(no_content)
        .unwrap();
    app
}

#[test]
fn manifest_exports_inputs_responses_and_operation_ids() {
    let app = build_app(&[0, 1, 2, 3]);
    let manifest = app.contract_manifest().unwrap();

    assert_eq!(manifest.version, 1);
    let routes: Vec<(&str, &str)> = manifest
        .routes
        .iter()
        .map(|route| (route.path.as_str(), route.method.as_str()))
        .collect();
    assert_eq!(
        routes,
        [
            ("/search", "GET"),
            ("/users", "POST"),
            ("/users/{id}", "DELETE"),
            ("/users/{id}", "GET"),
        ]
    );

    let get = manifest
        .routes
        .iter()
        .find(|route| route.path == "/users/{id}" && route.method == "GET")
        .unwrap();
    assert_eq!(get.operation_id, "getUsersById");
    assert_eq!(get.input.path.len(), 1);
    assert_eq!(get.input.path[0].name, "id");
    assert!(!get.input.path[0].optional);
    assert!(!get.input.path[0].repeated);
    assert!(matches!(
        get.input.path[0].schema,
        Schema::Integer { ref format } if format == "uint32"
    ));

    let query_names: Vec<&str> = get
        .input
        .query
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(query_names, ["tags", "verbose"]);
    let tags = &get.input.query[0];
    assert!(tags.optional);
    assert!(tags.repeated);
    assert_eq!(tags.schema, Schema::String);
    let verbose = &get.input.query[1];
    assert!(verbose.optional);
    assert!(!verbose.repeated);
    assert_eq!(verbose.schema, Schema::Boolean);
    assert!(get.input.body.is_none());

    assert_eq!(get.response.status, 200);
    let Some(Schema::Object { fields }) = get.response.body.as_ref() else {
        panic!("GET /users/{{id}} must return an object schema");
    };
    let field_names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
    assert_eq!(
        field_names,
        ["email", "id", "metadata", "name", "roles", "status"]
    );

    let email = fields.iter().find(|field| field.name == "email").unwrap();
    assert!(email.optional);
    assert!(matches!(
        email.schema,
        Schema::Nullable { ref schema } if **schema == Schema::String
    ));

    let id = fields.iter().find(|field| field.name == "id").unwrap();
    assert!(!id.optional);
    assert!(matches!(
        id.schema,
        Schema::Integer { ref format } if format == "uint32"
    ));

    let metadata = fields
        .iter()
        .find(|field| field.name == "metadata")
        .unwrap();
    assert!(matches!(
        metadata.schema,
        Schema::Map { ref values } if **values == Schema::String
    ));

    let roles = fields.iter().find(|field| field.name == "roles").unwrap();
    let Schema::Array { items } = &roles.schema else {
        panic!("roles must be an array");
    };
    assert_eq!(
        **items,
        Schema::Enum {
            values: vec!["Admin".to_owned(), "Member".to_owned()],
        }
    );

    let status = fields.iter().find(|field| field.name == "status").unwrap();
    let Schema::Union { variants } = &status.schema else {
        panic!("status must be a tagged union");
    };
    assert_eq!(variants.len(), 2);
    assert!(
        variants
            .iter()
            .all(|variant| matches!(variant, Schema::Object { .. }))
    );

    let create = manifest
        .routes
        .iter()
        .find(|route| route.path == "/users" && route.method == "POST")
        .unwrap();
    assert_eq!(create.operation_id, "createUser");
    assert!(create.input.path.is_empty());
    assert!(create.input.query.is_empty());
    let body = create.input.body.as_ref().unwrap();
    assert_eq!(body.name, "draft");
    let Schema::Object { fields } = &body.schema else {
        panic!("the create body must be an object");
    };
    assert_eq!(
        fields
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>(),
        ["email", "name"]
    );
    assert!(fields[0].optional);
    assert!(!fields[1].optional);
    assert_eq!(create.response.status, 201);

    let search = manifest
        .routes
        .iter()
        .find(|route| route.path == "/search")
        .unwrap();
    assert_eq!(search.operation_id, "searchUsers");
    let query_names: Vec<&str> = search
        .input
        .query
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(query_names, ["labels", "page", "q"]);
    assert!(search.input.query[0].optional);
    assert!(search.input.query[0].repeated);
    assert!(search.input.query[1].optional);
    assert!(!search.input.query[1].repeated);
    assert!(!search.input.query[2].optional);
    assert!(!search.input.query[2].repeated);
    assert!(matches!(
        search.response.body.as_ref().unwrap(),
        Schema::Array { .. }
    ));

    let delete = manifest
        .routes
        .iter()
        .find(|route| route.path == "/users/{id}" && route.method == "DELETE")
        .unwrap();
    assert_eq!(delete.operation_id, "deleteUsersById");
    assert_eq!(delete.response.status, 204);
    assert!(delete.response.body.is_none());
}

#[test]
fn manifest_json_is_valid_and_deterministic() {
    let forward = build_app(&[0, 1, 2, 3]);
    let mut reverse = build_app(&[3, 2, 1, 0]);
    reverse = with_exclusions(reverse);
    let with_exclusions = with_exclusions(build_app(&[2, 0, 3, 1]));

    let forward_json = forward.contract_manifest_json().unwrap();
    assert_eq!(forward_json, reverse.contract_manifest_json().unwrap());
    assert_eq!(
        forward_json,
        with_exclusions.contract_manifest_json().unwrap()
    );
    assert_eq!(forward_json, forward.contract_manifest_json().unwrap());
    assert!(forward_json.ends_with('\n'));

    let value: serde_json::Value = serde_json::from_str(&forward_json).unwrap();
    assert_eq!(value["version"], 1);
    assert_eq!(value["routes"][0]["operationId"], "searchUsers");
    assert_eq!(value["routes"][0]["method"], "GET");
    assert_eq!(value["routes"][0]["path"], "/search");
    assert_eq!(value["routes"][1]["path"], "/users");
}

fn manifest_error_for_get<C, H>(path: &str, handler: H) -> String
where
    C: keldstone::Input + 'static,
    H: Handler<C, ()>,
{
    let mut app = App::new(());
    app.get(path).input::<C>().handle(handler).unwrap();
    app.contract_manifest().unwrap_err().to_string()
}

#[derive(Serialize, JsonSchema)]
struct BadInt {
    value: u64,
}

async fn bad_int(_ctx: Ctx<(), ()>) -> Json<BadInt> {
    unreachable!()
}

#[derive(Serialize, JsonSchema)]
#[serde(untagged)]
enum BadUnion {
    Number(u32),
    Text(String),
}

async fn bad_union(_ctx: Ctx<(), ()>) -> Json<BadUnion> {
    unreachable!()
}

#[derive(Serialize, JsonSchema)]
struct BadMap {
    values: BTreeMap<u32, String>,
}

async fn bad_map(_ctx: Ctx<(), ()>) -> Json<BadMap> {
    unreachable!()
}

#[derive(Serialize, JsonSchema)]
struct BadRecursive {
    children: Vec<BadRecursive>,
}

async fn bad_recursive(_ctx: Ctx<(), ()>) -> Json<BadRecursive> {
    unreachable!()
}

#[derive(Serialize, JsonSchema)]
struct BadAny {
    value: serde_json::Value,
}

async fn bad_any(_ctx: Ctx<(), ()>) -> Json<BadAny> {
    unreachable!()
}

#[derive(Deserialize, JsonSchema)]
struct Filter {
    term: String,
}

#[derive(Input)]
struct BadGet {
    #[input(body)]
    filter: Filter,
}

async fn bad_get(_ctx: Ctx<BadGet, ()>) -> NoContent {
    unreachable!()
}

#[test]
fn manifest_rejects_unsupported_schemas() {
    let error = manifest_error_for_get::<(), _>("/bad-int", bad_int);
    assert!(error.contains("uint64"), "{error}");
    assert!(error.contains("JavaScript safe integer range"), "{error}");

    let error = manifest_error_for_get::<(), _>("/bad-union", bad_union);
    assert!(error.contains("untagged unions"), "{error}");

    let error = manifest_error_for_get::<(), _>("/bad-map", bad_map);
    assert!(
        error.contains("map keys other than JSON strings"),
        "{error}"
    );

    let error = manifest_error_for_get::<(), _>("/bad-recursive", bad_recursive);
    assert!(error.contains("recursive schema reference"), "{error}");

    let error = manifest_error_for_get::<(), _>("/bad-any", bad_any);
    assert!(error.contains("schemas of any value"), "{error}");

    let error = manifest_error_for_get::<BadGet, _>("/bad-get", bad_get);
    assert!(error.contains("GET routes with a JSON body"), "{error}");
}

#[derive(Serialize, JsonSchema)]
struct SafeCounts {
    count: SafeU53,
    delta: SafeI53,
}

async fn safe_counts(_ctx: Ctx<(), ()>) -> Json<SafeCounts> {
    unreachable!("manifest tests do not serve requests")
}

#[test]
fn manifest_lowers_53_bit_safe_integer_formats() {
    let mut app = App::new(());
    app.get("/safe-counts")
        .input::<()>()
        .handle(safe_counts)
        .unwrap();
    let manifest = app.contract_manifest().unwrap();
    let route = manifest
        .routes
        .iter()
        .find(|route| route.path == "/safe-counts")
        .unwrap();
    let Some(Schema::Object { fields }) = route.response.body.as_ref() else {
        panic!("expected object response schema");
    };
    let count = fields.iter().find(|field| field.name == "count").unwrap();
    assert!(matches!(
        count.schema,
        Schema::Integer { ref format } if format == "uint53"
    ));
    let delta = fields.iter().find(|field| field.name == "delta").unwrap();
    assert!(matches!(
        delta.schema,
        Schema::Integer { ref format } if format == "int53"
    ));
}

#[test]
fn manifest_rejects_duplicate_operation_ids() {
    let mut app = App::new(());
    app.get("/one")
        .input::<()>()
        .operation_id("sameOp")
        .handle(no_content)
        .unwrap();
    app.get("/two")
        .input::<()>()
        .operation_id("sameOp")
        .handle(no_content)
        .unwrap();

    let error = app.contract_manifest().unwrap_err().to_string();
    assert!(error.contains("duplicate operation id"), "{error}");
}

#[test]
fn operation_ids_are_validated_at_registration() {
    let mut app = App::new(());
    let error = app
        .get("/bad")
        .input::<()>()
        .operation_id("not-valid")
        .handle(no_content)
        .unwrap_err();
    assert!(matches!(error, RouteError::InvalidOperationId(_)));
}

#[test]
fn manifest_v4_exports_streaming_response_metadata() {
    #[derive(Serialize, JsonSchema)]
    struct Event {
        sequence: u32,
    }

    let mut app = App::new(());
    app.get("/events")
        .input::<()>()
        .operation_id("events")
        .response_sse::<Event>()
        .handle(no_content)
        .unwrap();
    let v4 = app.contract_manifest_v4().unwrap();
    assert_eq!(v4.version, 4);
    assert_eq!(v4.routes.len(), 1);
    assert_eq!(v4.routes[0].response_kind, ResponseKind::Sse);
    assert_eq!(v4.routes[0].media_type, "text/event-stream");
    assert!(v4.routes[0].response.body.is_some());
    assert!(app.contract_manifest_v3().unwrap().routes.is_empty());
}

#[test]
fn manifest_v4_exports_raw_byte_stream_metadata() {
    let mut app = App::new(());
    app.get("/raw")
        .input::<()>()
        .operation_id("raw")
        .response_bytes()
        .handle(no_content)
        .unwrap();
    let v4 = app.contract_manifest_v4().unwrap();
    assert_eq!(v4.routes.len(), 1);
    assert_eq!(v4.routes[0].response_kind, ResponseKind::Bytes);
    assert_eq!(v4.routes[0].media_type, "application/octet-stream");
    assert!(v4.routes[0].response.body.is_none());
    assert!(app.contract_manifest_v3().unwrap().routes.is_empty());
}
