use keldstone::{ApiError, App, Ctx, IntoResponse, NoContent};

#[derive(Debug, keldstone::ApiError)]
#[allow(dead_code)]
enum UserError {
    #[api_error(
        status = 404,
        title = "User not found",
        type_uri = "https://example.test/problems/user-not-found",
        description = "The requested user does not exist.",
        detail = "No user has that id."
    )]
    NotFound,
    #[api_error(status = 409, title = "Email already taken")]
    EmailTaken,
}

async fn remove(_ctx: Ctx<(), ()>) -> Result<NoContent, UserError> {
    Err(UserError::NotFound)
}

#[test]
fn error_contract_metadata_and_response_are_generated() {
    assert_eq!(UserError::RESPONSES.len(), 2);
    assert_eq!(UserError::RESPONSES[0].status, 404);
    assert_eq!(
        UserError::RESPONSES[0].type_uri,
        "https://example.test/problems/user-not-found"
    );
    assert_eq!(UserError::RESPONSES[1].type_uri, "about:blank");

    let response = UserError::NotFound.into_response();
    assert_eq!(response.status(), 404);
    let body = response.into_body();
    let keldstone::ResponseBody::Full(body) = body else {
        panic!("expected a buffered error response");
    };
    let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(problem["status"], 404);
    assert_eq!(problem["title"], "User not found");
    assert_eq!(
        problem["type"],
        "https://example.test/problems/user-not-found"
    );
    assert_eq!(problem["detail"], "No user has that id.");
}

#[test]
fn error_contracts_are_attached_to_the_route_catalog() {
    let mut app = App::new(());
    app.delete("/users")
        .input::<()>()
        .errors::<UserError>()
        .handle(remove)
        .unwrap();
    let catalog = app.route_catalog();
    let route = catalog.routes().first().unwrap();
    assert_eq!(route.errors.len(), 2);
    assert_eq!(route.errors[0].status, 404);
    assert_eq!(route.errors[1].title, "Email already taken");
}

#[test]
fn manifest_v6_contains_declared_error_responses() {
    let mut app = App::new(());
    app.delete("/users")
        .input::<()>()
        .errors::<UserError>()
        .handle(remove)
        .unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&app.contract_manifest_v6_json().unwrap()).unwrap();
    assert_eq!(manifest["version"], 6);
    let errors = &manifest["routes"][0]["errors"];
    assert_eq!(errors[0]["status"], 404);
    assert_eq!(
        errors[0]["type"],
        "https://example.test/problems/user-not-found"
    );
    assert_eq!(errors[0]["title"], "User not found");
    assert_eq!(errors[1]["title"], "Email already taken");
}
