use casbin::prelude::*;
use http::Method;
use keldstone::Extensions;
use keldstone::authorization::{AuthorizationError, AuthorizationRequest, Authorizer, Principal};
use keldstone_authz_casbin::CasbinAuthorizer;

const MODEL: &str = r#"
[request_definition]
r = sub, obj, act

[policy_definition]
p = sub, obj, act

[policy_effect]
e = some(where (p.eft == allow))

[matchers]
m = r.sub == p.sub && r.obj == p.obj && r.act == p.act
"#;

async fn authorizer() -> CasbinAuthorizer {
    let model = DefaultModel::from_str(MODEL).await.unwrap();
    let mut enforcer = Enforcer::new(model, MemoryAdapter::default())
        .await
        .unwrap();
    enforcer
        .add_policy(vec![
            "alice".to_owned(),
            "/admin".to_owned(),
            "GET".to_owned(),
        ])
        .await
        .unwrap();
    CasbinAuthorizer::new(enforcer)
}

#[tokio::test]
async fn enforces_subject_route_and_method_policies() {
    let authorizer = authorizer().await;
    let extensions = Extensions::new();
    let alice = Principal::new("alice");

    let allowed = authorizer
        .authorize(AuthorizationRequest {
            method: &Method::GET,
            path: b"/admin",
            route_template: Some("/admin"),
            principal: Some(&alice),
            extensions: &extensions,
        })
        .await;
    assert!(allowed.is_ok());

    let wrong_method = authorizer
        .authorize(AuthorizationRequest {
            method: &Method::POST,
            path: b"/admin",
            route_template: Some("/admin"),
            principal: Some(&alice),
            extensions: &extensions,
        })
        .await;
    assert!(matches!(
        wrong_method,
        Err(AuthorizationError::Forbidden { .. })
    ));

    let bob = Principal::new("bob");
    let denied = authorizer
        .authorize(AuthorizationRequest {
            method: &Method::GET,
            path: b"/admin",
            route_template: Some("/admin"),
            principal: Some(&bob),
            extensions: &extensions,
        })
        .await;
    assert!(matches!(denied, Err(AuthorizationError::Forbidden { .. })));

    let unauthenticated = authorizer
        .authorize(AuthorizationRequest {
            method: &Method::GET,
            path: b"/admin",
            route_template: Some("/admin"),
            principal: None,
            extensions: &extensions,
        })
        .await;
    assert!(matches!(
        unauthenticated,
        Err(AuthorizationError::Unauthenticated { .. })
    ));
}
