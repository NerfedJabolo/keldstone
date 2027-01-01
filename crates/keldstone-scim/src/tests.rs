use std::sync::Arc;
use std::time::Duration;

use keldstone::App;
use keldstone::http::StatusCode;
use keldstone::testing::{TestClient, TestResponse};
use keldstone_auth_session::{
    AuthConfig, AuthRouter, AuthService, AuthStore, MemoryAuthStore, UserResponse,
};
use keldstone_clock::{Clock, ManualClock};
use keldstone_orgs::{MemoryOrgStore, OrgService, OrgStore, Role};
use serde_json::{Value, json};

use crate::{
    MemoryScimStore, NewScimToken, SCIM_ERROR_SCHEMA, SCIM_GROUP_SCHEMA, SCIM_LIST_RESPONSE_SCHEMA,
    SCIM_TOKEN_PREFIX, SCIM_USER_SCHEMA, ScimAdminRouter, ScimConfig, ScimGroupInput, ScimName,
    ScimProvisioningRole, ScimRoleMapping, ScimRouter, ScimService, ScimStore, ScimToken,
    ScimTokenRecord, ScimUser, ScimUserInput,
};

#[test]
fn equality_filter_parser_rejects_malformed_inputs_and_allows_escaped_quotes() {
    use crate::service::parse_equality_filter;

    for filter in [
        "",
        "userName",
        r#"userName eq "unclosed"#,
        r#"userName eq "x" extra"#,
        r#"userName ne "x""#,
        r#"(userName eq "x")"#,
        r#"userName eq x"#,
    ] {
        assert!(
            parse_equality_filter(filter).is_err(),
            "filter should be rejected: {filter:?}"
        );
    }
    assert_eq!(
        parse_equality_filter(r#"userName eq "a\"b""#).unwrap(),
        ("userName".to_owned(), r#"a"b"#.to_owned())
    );
}

struct Fixture {
    clock: Arc<ManualClock>,
    auth: Arc<AuthService<MemoryAuthStore>>,
    orgs: Arc<OrgService<MemoryOrgStore>>,
    scim: Arc<ScimService<MemoryAuthStore, MemoryOrgStore, MemoryScimStore>>,
    session_store: Arc<dyn keldstone::sessions::SessionStore>,
}

fn fixture(config: ScimConfig) -> Fixture {
    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_handle: Arc<dyn Clock> = clock.clone();
    let session_store: Arc<dyn keldstone::sessions::SessionStore> =
        Arc::new(keldstone::sessions::MemorySessionStore::new());
    let auth = Arc::new(
        AuthService::new(MemoryAuthStore::new())
            .with_session_store(session_store.clone())
            .with_config(AuthConfig {
                public_url: "http://example.test".to_owned(),
                secure_cookies: false,
                ..AuthConfig::default()
            })
            .with_clock(clock_handle.clone()),
    );
    let orgs = Arc::new(OrgService::new(MemoryOrgStore::new()).with_clock(clock_handle.clone()));
    let scim = Arc::new(
        ScimService::new(MemoryScimStore::new(), auth.clone(), orgs.clone())
            .with_clock(clock_handle)
            .with_config(config),
    );
    Fixture {
        clock,
        auth,
        orgs,
        scim,
        session_store,
    }
}

impl Fixture {
    async fn owner(&self, email: &str, organization_name: &str) -> (String, String) {
        let user = self
            .auth
            .register(email, "password123")
            .await
            .expect("register owner");
        let organization = self
            .orgs
            .create_organization(&user.id, organization_name)
            .await
            .expect("create organization");
        (user.id, organization.id)
    }

    async fn token(&self, owner_id: &str, organization_id: &str) -> String {
        self.scim
            .issue_token(owner_id, organization_id, "IdP")
            .await
            .expect("issue token")
            .raw_token
    }

    async fn scim_user(&self, organization_id: &str, user_id: &str) -> ScimUser {
        self.scim
            .store()
            .find_user(organization_id, user_id)
            .await
            .expect("find scim user")
            .expect("scim user")
    }

    async fn membership(&self, organization_id: &str, user_id: &str) -> Option<Role> {
        self.orgs
            .store()
            .find_membership(organization_id, user_id)
            .await
            .expect("membership lookup")
            .map(|membership| membership.role)
    }

    async fn auth_user(&self, email: &str) -> keldstone_auth_session::AuthUser {
        self.auth
            .store()
            .find_by_email(email)
            .await
            .expect("auth lookup")
            .expect("auth user")
    }
}

fn scim_app(fixture: &Fixture) -> TestClient<()> {
    let mut app = App::new(());
    ScimRouter::new(fixture.scim.clone())
        .mount(&mut app)
        .expect("mount scim");
    TestClient::new(app)
}

fn full_app(fixture: &Fixture) -> TestClient<()> {
    let auth_router = AuthRouter::new(fixture.auth.clone());
    let sessions = keldstone::sessions::Sessions::new(
        fixture.session_store.clone(),
        keldstone::sessions::Key::from(&[21_u8; 64]),
    )
    .secure(false)
    .ttl(Duration::from_secs(3600));
    let mut app = App::new(())
        .layer(keldstone::cookies::CookieManager::new())
        .layer(sessions)
        .layer(auth_router.layer());
    auth_router.mount(&mut app).expect("mount auth");
    ScimRouter::new(fixture.scim.clone())
        .mount(&mut app)
        .expect("mount scim");
    ScimAdminRouter::new(fixture.scim.clone())
        .mount(&mut app)
        .expect("mount scim admin");
    TestClient::new(app)
}

fn cookie_pair(response: &TestResponse) -> String {
    response
        .header("set-cookie")
        .expect("set-cookie header")
        .to_str()
        .expect("ascii cookie")
        .split(';')
        .next()
        .expect("cookie pair")
        .to_owned()
}

async fn register_and_login(client: &TestClient<()>, email: &str) -> (String, String) {
    let response = client
        .post("/auth/register")
        .json(&json!({"email": email, "password": "password123"}))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "register failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let user: UserResponse = response.json().expect("user response");
    let response = client
        .post("/auth/login")
        .json(&json!({"email": email, "password": "password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "login failed: {}",
        String::from_utf8_lossy(response.body())
    );
    (cookie_pair(&response), user.id)
}

fn content_type(response: &TestResponse) -> &str {
    response
        .header("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

fn assert_scim_headers(response: &TestResponse) {
    assert_eq!(response.header_str("cache-control"), Some("no-store"));
    assert_eq!(response.header_str("pragma"), Some("no-cache"));
    assert_eq!(
        response.header_str("x-content-type-options"),
        Some("nosniff")
    );
}

fn assert_scim_error(
    response: &TestResponse,
    status: StatusCode,
    scim_type: Option<&str>,
) -> Value {
    assert_eq!(response.status(), status);
    assert_eq!(content_type(response), crate::SCIM_CONTENT_TYPE);
    assert_scim_headers(response);
    let body: Value = response.json().expect("scim error body");
    assert_eq!(body["schemas"][0], SCIM_ERROR_SCHEMA);
    assert_eq!(body["status"], status.as_u16().to_string());
    assert_eq!(body["scimType"].as_str(), scim_type);
    body
}

fn user_input(user_name: &str, email: Option<&str>) -> ScimUserInput {
    ScimUserInput {
        user_name: user_name.to_owned(),
        email: email.map(str::to_owned),
        external_id: None,
        display_name: None,
        name: ScimName::default(),
        active: true,
    }
}

#[tokio::test]
async fn token_authentication_scoping_rotation_and_revocation() {
    let fixture = fixture(ScimConfig::new());
    let (owner_a, org_a) = fixture.owner("owner-a@example.com", "Org A").await;
    let (owner_b, org_b) = fixture.owner("owner-b@example.com", "Org B").await;

    let issued_a = fixture
        .scim
        .issue_token(&owner_a, &org_a, "IdP A")
        .await
        .expect("issue a");
    let issued_b = fixture
        .scim
        .issue_token(&owner_b, &org_b, "IdP B")
        .await
        .expect("issue b");
    assert!(issued_a.raw_token.starts_with(SCIM_TOKEN_PREFIX));
    assert!(!format!("{issued_a:?}").contains(&issued_a.raw_token));
    assert!(!format!("{issued_b:?}").contains(&issued_b.raw_token));

    let principal_a = fixture
        .scim
        .authenticate(&issued_a.raw_token)
        .await
        .expect("authenticate a");
    assert_eq!(principal_a.organization_id, org_a);
    assert_eq!(principal_a.token_id, issued_a.token.id);

    let wrong = issued_a.raw_token.replacen('.', ".0", 1);
    let error = fixture
        .scim
        .authenticate(&wrong)
        .await
        .expect_err("wrong secret");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    let error = fixture
        .scim
        .authenticate(&issued_a.raw_token[..issued_a.raw_token.len() - 4])
        .await
        .expect_err("truncated token");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);

    fixture
        .orgs
        .provision_membership(&org_a, "member-1", Role::Member)
        .await
        .expect("provision member");
    let error = fixture
        .scim
        .issue_token("member-1", &org_a, "No")
        .await
        .expect_err("member cannot issue");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = fixture
        .scim
        .issue_token("outsider", &org_a, "No")
        .await
        .expect_err("outsider cannot issue");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    fixture
        .orgs
        .provision_membership(&org_a, "admin-1", Role::Admin)
        .await
        .expect("provision admin");
    fixture
        .scim
        .issue_token("admin-1", &org_a, "Admin token")
        .await
        .expect("admin can issue");

    let alice = fixture
        .scim
        .create_user(
            &principal_a,
            user_input("alice@example.com", Some("alice@example.com")),
        )
        .await
        .expect("create alice");
    let principal_b = fixture
        .scim
        .authenticate(&issued_b.raw_token)
        .await
        .expect("authenticate b");
    assert!(
        fixture
            .scim
            .list_users(&principal_b, None, 1, None)
            .await
            .expect("list b")
            .resources
            .is_empty()
    );
    let error = fixture
        .scim
        .get_user(&principal_b, &alice.id)
        .await
        .expect_err("cross-org user is hidden");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);

    let rotated = fixture
        .scim
        .rotate_token(&owner_a, &org_a, &issued_a.token.id)
        .await
        .expect("rotate");
    assert_eq!(rotated.token.id, issued_a.token.id);
    assert_ne!(rotated.raw_token, issued_a.raw_token);
    assert!(rotated.token.rotated_at.is_some());
    let error = fixture
        .scim
        .authenticate(&issued_a.raw_token)
        .await
        .expect_err("old secret");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    fixture
        .scim
        .authenticate(&rotated.raw_token)
        .await
        .expect("new secret");

    let tokens = fixture
        .scim
        .list_tokens(&owner_b, &org_b)
        .await
        .expect("list b tokens");
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].id, issued_b.token.id);
    let serialized = serde_json::to_string(&tokens).expect("serialize tokens");
    assert!(!serialized.contains(&issued_b.raw_token));
    assert!(!serialized.contains("secret"));

    fixture
        .scim
        .revoke_token(&owner_a, &org_a, &issued_a.token.id)
        .await
        .expect("revoke");
    fixture
        .scim
        .revoke_token(&owner_a, &org_a, &issued_a.token.id)
        .await
        .expect("revoke is idempotent");
    let error = fixture
        .scim
        .authenticate(&rotated.raw_token)
        .await
        .expect_err("revoked token");
    assert_eq!(error.status(), StatusCode::UNAUTHORIZED);
    let error = fixture
        .scim
        .rotate_token(&owner_a, &org_a, &issued_a.token.id)
        .await
        .expect_err("revoked token cannot rotate");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    let error = fixture
        .scim
        .revoke_token(&owner_b, &org_b, &issued_a.token.id)
        .await
        .expect_err("other org cannot revoke");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    let error = fixture
        .scim
        .revoke_token(&owner_a, &org_a, "missing-token")
        .await
        .expect_err("missing token");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn discovery_users_crud_filtering_pagination_and_errors() {
    let fixture = fixture(ScimConfig::new());
    let (owner, organization) = fixture.owner("owner@example.com", "Acme").await;
    let raw_token = fixture.token(&owner, &organization).await;
    let client = scim_app(&fixture);

    let response = client
        .get("/scim/v2/Users")
        .send()
        .await
        .expect("unauthenticated users");
    assert_scim_error(&response, StatusCode::UNAUTHORIZED, None);
    assert_eq!(
        response
            .header("www-authenticate")
            .and_then(|value| value.to_str().ok()),
        Some("Bearer")
    );
    let response = client
        .get("/scim/v2/Users")
        .bearer("not-a-token")
        .send()
        .await
        .expect("invalid bearer");
    assert_scim_error(&response, StatusCode::UNAUTHORIZED, None);

    let response = client
        .get("/scim/v2/ServiceProviderConfig")
        .bearer(&raw_token)
        .send()
        .await
        .expect("provider config");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(content_type(&response), crate::SCIM_CONTENT_TYPE);
    assert_scim_headers(&response);
    let config: Value = response.json().expect("config json");
    assert_eq!(config["patch"]["supported"], true);
    assert_eq!(config["filter"]["maxResults"], 100);
    assert_eq!(config["changePassword"]["supported"], false);

    let response = client
        .get("/scim/v2/ResourceTypes")
        .bearer(&raw_token)
        .send()
        .await
        .expect("resource types");
    assert_eq!(response.status(), StatusCode::OK);
    let resource_types: Value = response.json().expect("resource types json");
    assert_eq!(resource_types["schemas"][0], SCIM_LIST_RESPONSE_SCHEMA);
    assert_eq!(resource_types["totalResults"], 2);
    assert_eq!(resource_types["Resources"][0]["id"], "User");
    assert_eq!(resource_types["Resources"][1]["id"], "Group");

    let response = client
        .get("/scim/v2/Schemas")
        .bearer(&raw_token)
        .send()
        .await
        .expect("schemas");
    let schemas: Value = response.json().expect("schemas json");
    assert_eq!(schemas["totalResults"], 2);
    assert_eq!(schemas["Resources"][0]["id"], SCIM_USER_SCHEMA);
    assert_eq!(schemas["Resources"][1]["id"], SCIM_GROUP_SCHEMA);

    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({
            "schemas": [SCIM_USER_SCHEMA],
            "userName": "Alice@Example.com",
            "externalId": "ext-alice",
            "displayName": "Alice Example",
            "name": {"formatted": "Alice Example", "givenName": "Alice", "familyName": "Example"},
            "emails": [{"value": "alice@example.com", "primary": true, "type": "work"}],
            "active": true
        }))
        .expect("alice json")
        .send()
        .await
        .expect("create alice");
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(content_type(&response), crate::SCIM_CONTENT_TYPE);
    assert!(
        response
            .header("location")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("/scim/v2/Users/"))
    );
    let alice: Value = response.json().expect("alice json");
    assert_eq!(alice["userName"], "Alice@Example.com");
    assert_eq!(alice["displayName"], "Alice Example");
    assert_eq!(alice["name"]["givenName"], "Alice");
    assert_eq!(alice["emails"][0]["value"], "alice@example.com");
    assert_eq!(alice["active"], true);
    assert_eq!(alice["meta"]["resourceType"], "User");
    assert_eq!(alice["meta"]["created"], "1970-01-01T00:00:00Z");
    let alice_id = alice["id"].as_str().expect("alice id").to_owned();

    let auth_user = fixture.auth_user("alice@example.com").await;
    assert!(auth_user.password_hash.is_none());
    assert!(auth_user.email_verified);
    assert_eq!(
        fixture.membership(&organization, &auth_user.id).await,
        Some(Role::Member)
    );
    assert!(
        fixture
            .auth
            .login("alice@example.com", "password123")
            .await
            .is_err()
    );
    let stored = fixture.scim_user(&organization, &alice_id).await;
    assert_eq!(stored.managed_role, Some(ScimProvisioningRole::Member));

    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({"userName": "alice@example.com"}))
        .expect("duplicate username json")
        .send()
        .await
        .expect("duplicate username");
    assert_scim_error(&response, StatusCode::CONFLICT, Some("uniqueness"));
    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({"userName": "other@example.com", "externalId": "ext-alice"}))
        .expect("duplicate external id json")
        .send()
        .await
        .expect("duplicate external id");
    assert_scim_error(&response, StatusCode::CONFLICT, Some("uniqueness"));
    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({"displayName": "missing username"}))
        .expect("missing username json")
        .send()
        .await
        .expect("missing username");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));
    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .body("{not-json")
        .header("content-type", "application/scim+json")
        .send()
        .await
        .expect("invalid json");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidSyntax"));

    fixture.clock.advance(Duration::from_secs(1));
    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({
            "userName": "bob@example.com",
            "emails": [{"value": "bob@example.com", "primary": true}]
        }))
        .expect("bob json")
        .send()
        .await
        .expect("create bob");
    assert_eq!(response.status(), StatusCode::CREATED);
    let bob: Value = response.json().expect("bob json");
    let bob_id = bob["id"].as_str().expect("bob id").to_owned();

    let response = client
        .get("/scim/v2/Users?startIndex=2&count=1")
        .bearer(&raw_token)
        .send()
        .await
        .expect("users page");
    let page: Value = response.json().expect("users page json");
    assert_eq!(page["totalResults"], 2);
    assert_eq!(page["startIndex"], 2);
    assert_eq!(page["itemsPerPage"], 1);
    assert_eq!(page["Resources"].as_array().expect("resources").len(), 1);
    assert_eq!(page["Resources"][0]["id"], bob_id);
    let response = client
        .get("/scim/v2/Users?filter=userName%20eq%20%22ALICE%40example.com%22")
        .bearer(&raw_token)
        .send()
        .await
        .expect("filter username");
    let filtered: Value = response.json().expect("filter json");
    assert_eq!(filtered["totalResults"], 1);
    assert_eq!(filtered["Resources"][0]["id"], alice_id);
    let response = client
        .get("/scim/v2/Users?filter=externalId%20eq%20%22ext-alice%22")
        .bearer(&raw_token)
        .send()
        .await
        .expect("filter external id");
    let filtered: Value = response.json().expect("filter external json");
    assert_eq!(filtered["totalResults"], 1);
    let response = client
        .get("/scim/v2/Users?filter=title%20eq%20%22x%22")
        .bearer(&raw_token)
        .send()
        .await
        .expect("invalid filter");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidFilter"));
    let response = client
        .get("/scim/v2/Users?filter=userName%20co%20%22x%22")
        .bearer(&raw_token)
        .send()
        .await
        .expect("unsupported operator");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidFilter"));
    let response = client
        .get("/scim/v2/Users?startIndex=0")
        .bearer(&raw_token)
        .send()
        .await
        .expect("invalid start index");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));

    let response = client
        .get(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .send()
        .await
        .expect("get alice");
    assert_eq!(response.status(), StatusCode::OK);

    let response = client
        .put(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "userName": "Alice@Example.com",
            "externalId": "ext-alice-2",
            "displayName": "Alice Updated",
            "name": {"givenName": "Alicia"},
            "emails": [{"value": "alice@example.com", "primary": true}],
            "active": true
        }))
        .expect("replace alice json")
        .send()
        .await
        .expect("replace alice");
    assert_eq!(response.status(), StatusCode::OK);
    let replaced: Value = response.json().expect("replaced alice");
    assert_eq!(replaced["displayName"], "Alice Updated");
    assert_eq!(replaced["externalId"], "ext-alice-2");
    assert_eq!(replaced["name"]["givenName"], "Alicia");
    assert!(replaced["name"].get("familyName").is_none());

    let response = client
        .put(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "userName": "alice@example.com",
            "emails": [{"value": "different@example.com", "primary": true}]
        }))
        .expect("email change json")
        .send()
        .await
        .expect("email change");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));
    let response = client
        .put(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .json(&json!({"userName": "alice@example.com", "password": "secret-password"}))
        .expect("password json")
        .send()
        .await
        .expect("password rejected");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));

    let response = client
        .patch(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
            "Operations": [{"op": "replace", "path": "active", "value": false}]
        }))
        .expect("deactivate json")
        .send()
        .await
        .expect("deactivate alice");
    assert_eq!(response.status(), StatusCode::OK);
    let deactivated: Value = response.json().expect("deactivated alice");
    assert_eq!(deactivated["active"], false);
    let auth_user = fixture.auth_user("alice@example.com").await;
    assert_eq!(fixture.membership(&organization, &auth_user.id).await, None);

    let response = client
        .patch(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [
                {"op": "replace", "value": {"active": true, "displayName": "Alice Reactivated"}},
                {"op": "replace", "path": "name.familyName", "value": "Again"}
            ]
        }))
        .expect("reactivate json")
        .send()
        .await
        .expect("reactivate alice");
    assert_eq!(response.status(), StatusCode::OK);
    let reactivated: Value = response.json().expect("reactivated alice");
    assert_eq!(reactivated["active"], true);
    assert_eq!(reactivated["displayName"], "Alice Reactivated");
    assert_eq!(reactivated["name"]["familyName"], "Again");
    assert_eq!(
        fixture.membership(&organization, &auth_user.id).await,
        Some(Role::Member)
    );

    let response = client
        .patch(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{"op": "replace", "path": "title", "value": "Manager"}]
        }))
        .expect("unsupported path json")
        .send()
        .await
        .expect("unsupported path");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidPath"));
    let response = client
        .patch(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{"op": "replace", "path": "password", "value": "x"}]
        }))
        .expect("password path json")
        .send()
        .await
        .expect("password path");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));

    let response = client
        .delete(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .send()
        .await
        .expect("delete alice");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = client
        .get(&format!("/scim/v2/Users/{alice_id}"))
        .bearer(&raw_token)
        .send()
        .await
        .expect("get deleted alice");
    assert_scim_error(&response, StatusCode::NOT_FOUND, Some("notFound"));
    let auth_user = fixture.auth_user("alice@example.com").await;
    assert!(auth_user.password_hash.is_none());
    assert_eq!(fixture.membership(&organization, &auth_user.id).await, None);
    let response = client
        .get("/scim/v2/Users?filter=userName%20eq%20%22alice%40example.com%22")
        .bearer(&raw_token)
        .send()
        .await
        .expect("filter deleted alice");
    let filtered: Value = response.json().expect("filter json");
    assert_eq!(filtered["totalResults"], 0);
}

#[tokio::test]
async fn password_attribute_is_rejected_case_insensitively() {
    let fixture = fixture(ScimConfig::new());
    let (owner, organization) = fixture.owner("owner@example.com", "Acme").await;
    let raw_token = fixture.token(&owner, &organization).await;
    let client = scim_app(&fixture);
    let passwords = ["password", "Password", "PASSWORD", "pAsSwOrD"];

    for (index, password_key) in passwords.into_iter().enumerate() {
        let email = format!("create-{index}@example.com");
        let mut body = json!({
            "userName": email.clone(),
            "emails": [{"value": email, "primary": true}],
        });
        body.as_object_mut()
            .expect("create body object")
            .insert(password_key.to_owned(), json!("not-supported"));
        let response = client
            .post("/scim/v2/Users")
            .bearer(&raw_token)
            .json(&body)
            .expect("create password json")
            .send()
            .await
            .expect("create password");
        assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));
    }
    let response = client
        .get("/scim/v2/Users")
        .bearer(&raw_token)
        .send()
        .await
        .expect("list after rejected creates");
    let users: Value = response.json().expect("users after rejected creates");
    assert_eq!(users["totalResults"], 0);

    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({
            "userName": "alice@example.com",
            "emails": [{"value": "alice@example.com", "primary": true}]
        }))
        .expect("create alice json")
        .send()
        .await
        .expect("create alice");
    assert_eq!(response.status(), StatusCode::CREATED);
    let created: Value = response.json().expect("created alice");
    let user_id = created["id"].as_str().expect("alice id").to_owned();

    for password_key in passwords {
        let mut body = json!({
            "userName": "alice@example.com",
            "emails": [{"value": "alice@example.com", "primary": true}],
        });
        body.as_object_mut()
            .expect("replace body object")
            .insert(password_key.to_owned(), json!("not-supported"));
        let response = client
            .put(&format!("/scim/v2/Users/{user_id}"))
            .bearer(&raw_token)
            .json(&body)
            .expect("replace password json")
            .send()
            .await
            .expect("replace password");
        assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));
    }

    for password_key in passwords {
        let response = client
            .patch(&format!("/scim/v2/Users/{user_id}"))
            .bearer(&raw_token)
            .json(&json!({
                "Operations": [{"op": "replace", "path": password_key, "value": "x"}]
            }))
            .expect("patch password path json")
            .send()
            .await
            .expect("patch password path");
        assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));
    }

    for password_key in passwords {
        let mut value = json!({"active": true});
        value
            .as_object_mut()
            .expect("patch value object")
            .insert(password_key.to_owned(), json!("not-supported"));
        let response = client
            .patch(&format!("/scim/v2/Users/{user_id}"))
            .bearer(&raw_token)
            .json(&json!({
                "Operations": [{"op": "replace", "value": value}]
            }))
            .expect("pathless password json")
            .send()
            .await
            .expect("pathless password");
        assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));
    }

    let response = client
        .get("/scim/v2/Users")
        .bearer(&raw_token)
        .send()
        .await
        .expect("list after rejected updates");
    let users: Value = response.json().expect("users after rejected updates");
    assert_eq!(users["totalResults"], 1);
    assert_eq!(users["Resources"][0]["id"], user_id);
}

#[tokio::test]
async fn scim_resource_attribute_names_are_case_insensitive() {
    let fixture = fixture(ScimConfig::new());
    let (owner, organization) = fixture.owner("owner@example.com", "Acme").await;
    let raw_token = fixture.token(&owner, &organization).await;
    let client = scim_app(&fixture);

    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({
            "schemas": [SCIM_USER_SCHEMA],
            "USERNAME": "Case@Example.com",
            "EXTERNALID": "ext-case",
            "DISPLAYNAME": "Case User",
            "NAME": {
                "FORMATTED": "Case User",
                "GIVENNAME": "Case",
                "FAMILYNAME": "Example"
            },
            "EMAILS": [
                {"VALUE": "secondary@example.com", "PRIMARY": false},
                {"VALUE": "case@example.com", "PRIMARY": true}
            ],
            "ACTIVE": true
        }))
        .expect("case-insensitive create json")
        .send()
        .await
        .expect("case-insensitive create");
    assert_eq!(response.status(), StatusCode::CREATED);
    let user: Value = response.json().expect("created case user");
    assert_eq!(user["userName"], "Case@Example.com");
    assert_eq!(user["externalId"], "ext-case");
    assert_eq!(user["displayName"], "Case User");
    assert_eq!(user["name"]["formatted"], "Case User");
    assert_eq!(user["name"]["givenName"], "Case");
    assert_eq!(user["name"]["familyName"], "Example");
    assert_eq!(user["emails"][0]["value"], "case@example.com");
    let user_id = user["id"].as_str().expect("case user id").to_owned();

    let response = client
        .put(&format!("/scim/v2/Users/{user_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "UserName": "Case@Example.com",
            "ExternalId": "ext-case-2",
            "DisplayName": "Case Updated",
            "Name": {"GivenName": "Cased"},
            "Emails": [{"Value": "case@example.com", "Primary": true}],
            "Active": true
        }))
        .expect("case-insensitive replace json")
        .send()
        .await
        .expect("case-insensitive replace");
    assert_eq!(response.status(), StatusCode::OK);
    let replaced: Value = response.json().expect("replaced case user");
    assert_eq!(replaced["externalId"], "ext-case-2");
    assert_eq!(replaced["displayName"], "Case Updated");
    assert_eq!(replaced["name"]["givenName"], "Cased");
    assert!(replaced["name"].get("familyName").is_none());

    let response = client
        .patch(&format!("/scim/v2/Users/{user_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "OPERATIONS": [
                {"OP": "replace", "VALUE": {"DisplayName": "Case Patched", "Active": true}},
                {"OP": "replace", "PATH": "NAME.FAMILYNAME", "VALUE": "Patched"}
            ]
        }))
        .expect("case-insensitive patch json")
        .send()
        .await
        .expect("case-insensitive patch");
    assert_eq!(response.status(), StatusCode::OK);
    let patched: Value = response.json().expect("patched case user");
    assert_eq!(patched["displayName"], "Case Patched");
    assert_eq!(patched["name"]["familyName"], "Patched");

    let response = client
        .get("/scim/v2/Users?filter=USERNAME%20eq%20%22case%40example.com%22")
        .bearer(&raw_token)
        .send()
        .await
        .expect("case-insensitive filter");
    let filtered: Value = response.json().expect("filtered case user");
    assert_eq!(filtered["totalResults"], 1);
    assert_eq!(filtered["Resources"][0]["id"], user_id);

    let response = client
        .post("/scim/v2/Groups")
        .bearer(&raw_token)
        .json(&json!({
            "DISPLAYNAME": "Case Admins",
            "EXTERNALID": "group-case",
            "MEMBERS": [{"VALUE": user_id}]
        }))
        .expect("case-insensitive group create json")
        .send()
        .await
        .expect("case-insensitive group create");
    assert_eq!(response.status(), StatusCode::CREATED);
    let group: Value = response.json().expect("created case group");
    assert_eq!(group["displayName"], "Case Admins");
    assert_eq!(group["externalId"], "group-case");
    assert_eq!(group["members"][0]["value"], user_id);
    let group_id = group["id"].as_str().expect("case group id").to_owned();

    let response = client
        .patch(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "OPERATIONS": [
                {"OP": "replace", "PATH": "DISPLAYNAME", "VALUE": "Case Patched"}
            ]
        }))
        .expect("case-insensitive group patch json")
        .send()
        .await
        .expect("case-insensitive group patch");
    assert_eq!(response.status(), StatusCode::OK);
    let patched: Value = response.json().expect("patched case group");
    assert_eq!(patched["displayName"], "Case Patched");
}

#[tokio::test]
async fn groups_filtering_membership_and_role_convergence() {
    let config = ScimConfig::new().with_role_mapping(
        ScimRoleMapping::new()
            .admin_group("Admins")
            .member_group("Members"),
    );
    let fixture = fixture(config);
    let (owner, organization) = fixture.owner("owner@example.com", "Acme").await;
    let raw_token = fixture.token(&owner, &organization).await;
    let principal = fixture
        .scim
        .authenticate(&raw_token)
        .await
        .expect("authenticate");

    let alice = fixture
        .scim
        .create_user(
            &principal,
            user_input("alice@example.com", Some("alice@example.com")),
        )
        .await
        .expect("alice");
    let bob = fixture
        .scim
        .create_user(
            &principal,
            user_input("bob@example.com", Some("bob@example.com")),
        )
        .await
        .expect("bob");
    let alice_auth = fixture.auth_user("alice@example.com").await;
    let bob_auth = fixture.auth_user("bob@example.com").await;
    assert_eq!(
        fixture.membership(&organization, &alice_auth.id).await,
        Some(Role::Member)
    );

    let client = scim_app(&fixture);
    let response = client
        .post("/scim/v2/Groups")
        .bearer(&raw_token)
        .json(&json!({
            "displayName": "Admins",
            "externalId": "group-admins",
            "members": [{"value": alice.id}]
        }))
        .expect("group json")
        .send()
        .await
        .expect("create group");
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(content_type(&response), crate::SCIM_CONTENT_TYPE);
    let group: Value = response.json().expect("group json");
    let group_id = group["id"].as_str().expect("group id").to_owned();
    assert_eq!(group["displayName"], "Admins");
    assert_eq!(group["members"][0]["value"], alice.id);
    assert!(
        group["members"][0]["$ref"]
            .as_str()
            .expect("member ref")
            .ends_with(&format!("/Users/{}", alice.id))
    );
    assert_eq!(
        fixture.membership(&organization, &alice_auth.id).await,
        Some(Role::Admin)
    );
    assert_eq!(
        fixture.membership(&organization, &bob_auth.id).await,
        Some(Role::Member)
    );

    let response = client
        .get("/scim/v2/Groups?filter=displayName%20eq%20%22admins%22")
        .bearer(&raw_token)
        .send()
        .await
        .expect("filter group name");
    let filtered: Value = response.json().expect("group filter json");
    assert_eq!(filtered["totalResults"], 1);
    assert_eq!(filtered["Resources"][0]["id"], group_id);
    let response = client
        .get(&format!(
            "/scim/v2/Groups?filter=members.value%20eq%20%22{}%22",
            alice.id
        ))
        .bearer(&raw_token)
        .send()
        .await
        .expect("filter group member");
    let filtered: Value = response.json().expect("member filter json");
    assert_eq!(filtered["totalResults"], 1);
    let response = client
        .get(&format!(
            "/scim/v2/Groups?filter=MEMBERS%5BVALUE%20eq%20%22{}%22%5D",
            alice.id
        ))
        .bearer(&raw_token)
        .send()
        .await
        .expect("filter group member value path mixed case");
    let filtered: Value = response.json().expect("mixed-case member filter json");
    assert_eq!(filtered["totalResults"], 1);
    assert_eq!(filtered["Resources"][0]["id"], group_id);
    let response = client
        .get("/scim/v2/Groups?filter=owner%20eq%20%22x%22")
        .bearer(&raw_token)
        .send()
        .await
        .expect("invalid group filter");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidFilter"));
    let response = client
        .post("/scim/v2/Groups")
        .bearer(&raw_token)
        .json(&json!({"displayName": "admins"}))
        .expect("duplicate group json")
        .send()
        .await
        .expect("duplicate group");
    assert_scim_error(&response, StatusCode::CONFLICT, Some("uniqueness"));
    let response = client
        .post("/scim/v2/Groups")
        .bearer(&raw_token)
        .json(&json!({"displayName": "Broken", "members": [{"value": "missing"}]}))
        .expect("missing member json")
        .send()
        .await
        .expect("missing member");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));

    let response = client
        .patch(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{
                "op": "replace",
                "path": "members",
                "value": [{"value": bob.id}]
            }]
        }))
        .expect("replace members json")
        .send()
        .await
        .expect("replace members");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fixture.membership(&organization, &alice_auth.id).await,
        Some(Role::Member)
    );
    assert_eq!(
        fixture.membership(&organization, &bob_auth.id).await,
        Some(Role::Admin)
    );

    let response = client
        .patch(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{
                "op": "remove",
                "path": format!("members[value eq \"{}\"]", bob.id)
            }]
        }))
        .expect("remove member path json")
        .send()
        .await
        .expect("remove member path");
    assert_eq!(response.status(), StatusCode::OK);
    let removed: Value = response.json().expect("removed member group");
    assert!(removed["members"].as_array().expect("members").is_empty());
    assert_eq!(
        fixture.membership(&organization, &bob_auth.id).await,
        Some(Role::Member)
    );
    let response = client
        .patch(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{"op": "add", "path": "members", "value": [{"value": bob.id}]}]
        }))
        .expect("add member json")
        .send()
        .await
        .expect("add member");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fixture.membership(&organization, &bob_auth.id).await,
        Some(Role::Admin)
    );
    let response = client
        .patch(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{"op": "replace", "path": "displayName", "value": "Renamed"}]
        }))
        .expect("rename group json")
        .send()
        .await
        .expect("rename group");
    assert_eq!(response.status(), StatusCode::OK);
    // The mapping is now by the old name, so the former admin no longer
    // matches a mapped group and falls back to the default member role.
    assert_eq!(
        fixture.membership(&organization, &bob_auth.id).await,
        Some(Role::Member)
    );
    let response = client
        .patch(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .json(&json!({"Operations": [{"op": "replace", "path": "members", "value": "x"}]}))
        .expect("bad members json")
        .send()
        .await
        .expect("bad members");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidValue"));
    let response = client
        .patch(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .json(&json!({"Operations": [{"op": "replace", "path": "owner", "value": "x"}]}))
        .expect("unsupported group path json")
        .send()
        .await
        .expect("unsupported group path");
    assert_scim_error(&response, StatusCode::BAD_REQUEST, Some("invalidPath"));

    let response = client
        .put(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "displayName": "Admins",
            "members": [{"value": alice.id}, {"value": bob.id}]
        }))
        .expect("replace group json")
        .send()
        .await
        .expect("replace group");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fixture.membership(&organization, &alice_auth.id).await,
        Some(Role::Admin)
    );
    assert_eq!(
        fixture.membership(&organization, &bob_auth.id).await,
        Some(Role::Admin)
    );

    let response = client
        .delete(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .send()
        .await
        .expect("delete group");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture.membership(&organization, &alice_auth.id).await,
        Some(Role::Member)
    );
    assert_eq!(
        fixture.membership(&organization, &bob_auth.id).await,
        Some(Role::Member)
    );
    let response = client
        .get(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .send()
        .await
        .expect("get deleted group");
    assert_scim_error(&response, StatusCode::NOT_FOUND, Some("notFound"));
}

#[tokio::test]
async fn owner_membership_is_never_granted_or_removed_by_scim() {
    let config = ScimConfig::new().with_role_mapping(ScimRoleMapping::new().admin_group("Admins"));
    let fixture = fixture(config);
    let (owner, organization) = fixture.owner("owner@example.com", "Acme").await;
    let raw_token = fixture.token(&owner, &organization).await;
    let client = scim_app(&fixture);

    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({
            "userName": "owner@example.com",
            "emails": [{"value": "owner@example.com", "primary": true}]
        }))
        .expect("owner mapping json")
        .send()
        .await
        .expect("owner mapping");
    assert_eq!(response.status(), StatusCode::CREATED);
    let mapped_owner: Value = response.json().expect("owner mapping response");
    let owner_scim_id = mapped_owner["id"]
        .as_str()
        .expect("owner scim id")
        .to_owned();
    let owner_mapping = fixture.scim_user(&organization, &owner_scim_id).await;
    assert_eq!(owner_mapping.auth_user_id, owner);
    assert_eq!(owner_mapping.managed_role, None);
    assert_eq!(
        fixture.membership(&organization, &owner).await,
        Some(Role::Owner)
    );

    let response = client
        .post("/scim/v2/Groups")
        .bearer(&raw_token)
        .json(&json!({"displayName": "Admins", "members": [{"value": owner_scim_id}]}))
        .expect("admin group json")
        .send()
        .await
        .expect("admin group");
    assert_eq!(response.status(), StatusCode::CREATED);
    let group: Value = response.json().expect("admin group response");
    let group_id = group["id"].as_str().expect("group id").to_owned();
    assert_eq!(
        fixture.membership(&organization, &owner).await,
        Some(Role::Owner)
    );
    let owner_mapping = fixture.scim_user(&organization, &owner_scim_id).await;
    assert_eq!(owner_mapping.managed_role, None);

    let response = client
        .patch(&format!("/scim/v2/Users/{owner_scim_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{"op": "replace", "path": "active", "value": false}]
        }))
        .expect("deactivate owner json")
        .send()
        .await
        .expect("deactivate owner");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fixture.membership(&organization, &owner).await,
        Some(Role::Owner)
    );
    let owner_mapping = fixture.scim_user(&organization, &owner_scim_id).await;
    assert_eq!(owner_mapping.managed_role, None);

    let response = client
        .patch(&format!("/scim/v2/Users/{owner_scim_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{"op": "replace", "path": "active", "value": true}]
        }))
        .expect("reactivate owner json")
        .send()
        .await
        .expect("reactivate owner");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fixture.membership(&organization, &owner).await,
        Some(Role::Owner)
    );

    let response = client
        .delete(&format!("/scim/v2/Groups/{group_id}"))
        .bearer(&raw_token)
        .send()
        .await
        .expect("delete admin group");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        fixture.membership(&organization, &owner).await,
        Some(Role::Owner)
    );

    let response = client
        .delete(&format!("/scim/v2/Users/{owner_scim_id}"))
        .bearer(&raw_token)
        .send()
        .await
        .expect("delete owner mapping");
    assert_scim_error(&response, StatusCode::CONFLICT, None);
    assert_eq!(
        fixture.membership(&organization, &owner).await,
        Some(Role::Owner)
    );
    let response = client
        .get(&format!("/scim/v2/Users/{owner_scim_id}"))
        .bearer(&raw_token)
        .send()
        .await
        .expect("owner mapping still exists");
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn default_role_none_removes_only_scim_managed_non_owner_memberships() {
    let config = ScimConfig::new()
        .with_default_role(None)
        .with_role_mapping(ScimRoleMapping::new().admin_group("Admins"));
    let fixture = fixture(config);
    let (owner, organization) = fixture.owner("owner@example.com", "Acme").await;
    let raw_token = fixture.token(&owner, &organization).await;
    let principal = fixture
        .scim
        .authenticate(&raw_token)
        .await
        .expect("authenticate");
    let charlie = fixture
        .scim
        .create_user(
            &principal,
            user_input("charlie@example.com", Some("charlie@example.com")),
        )
        .await
        .expect("charlie");
    let charlie_auth = fixture.auth_user("charlie@example.com").await;
    assert_eq!(
        fixture.membership(&organization, &charlie_auth.id).await,
        None
    );
    let group = fixture
        .scim
        .create_group(
            &principal,
            ScimGroupInput {
                display_name: "Admins".to_owned(),
                external_id: None,
                members: vec![charlie.id.clone()],
            },
        )
        .await
        .expect("admin group");
    assert_eq!(
        fixture.membership(&organization, &charlie_auth.id).await,
        Some(Role::Admin)
    );
    assert_eq!(
        fixture
            .scim_user(&organization, &charlie.id)
            .await
            .managed_role,
        Some(ScimProvisioningRole::Admin)
    );
    fixture
        .scim
        .replace_group(
            &principal,
            &group.id,
            ScimGroupInput {
                display_name: "Admins".to_owned(),
                external_id: None,
                members: Vec::new(),
            },
        )
        .await
        .expect("remove from admin group");
    assert_eq!(
        fixture.membership(&organization, &charlie_auth.id).await,
        None
    );
    assert_eq!(
        fixture
            .scim_user(&organization, &charlie.id)
            .await
            .managed_role,
        None
    );
    assert_eq!(
        fixture.membership(&organization, &owner).await,
        Some(Role::Owner)
    );

    let error = fixture
        .scim
        .create_group(
            &principal,
            ScimGroupInput {
                display_name: "Admins".to_owned(),
                external_id: None,
                members: Vec::new(),
            },
        )
        .await
        .expect_err("duplicate group");
    assert_eq!(error.scim_type(), Some("uniqueness"));
    fixture
        .scim
        .delete_group(&principal, &group.id)
        .await
        .expect("delete group");
}

#[tokio::test]
async fn admin_routes_require_owner_or_admin_and_never_return_old_tokens() {
    let fixture = fixture(ScimConfig::new());
    let client = full_app(&fixture);
    let (owner_cookie, owner_id) = register_and_login(&client, "owner@example.com").await;
    let (admin_cookie, admin_id) = register_and_login(&client, "admin@example.com").await;
    let (member_cookie, member_id) = register_and_login(&client, "member@example.com").await;
    let (_outsider_cookie, _outsider_id) =
        register_and_login(&client, "outsider@example.com").await;
    let organization = fixture
        .orgs
        .create_organization(&owner_id, "Acme")
        .await
        .expect("organization");
    for (user_id, role) in [(&admin_id, Role::Admin), (&member_id, Role::Member)] {
        fixture
            .orgs
            .provision_membership(&organization.id, user_id, role)
            .await
            .expect("provision membership");
    }
    let tokens_path = format!("/scim/admin/organizations/{}/tokens", organization.id);

    let response = client
        .get(&tokens_path)
        .send()
        .await
        .expect("unauthenticated admin");
    assert_scim_error(&response, StatusCode::UNAUTHORIZED, None);
    let response = client
        .post(&tokens_path)
        .header("cookie", &member_cookie)
        .json(&json!({"name": "Member token"}))
        .expect("member token json")
        .send()
        .await
        .expect("member token issue");
    assert_scim_error(&response, StatusCode::FORBIDDEN, None);
    let response = client
        .post(&tokens_path)
        .header("cookie", &_outsider_cookie)
        .json(&json!({"name": "Outsider token"}))
        .expect("outsider token json")
        .send()
        .await
        .expect("outsider token issue");
    assert_scim_error(&response, StatusCode::FORBIDDEN, None);

    let response = client
        .post(&tokens_path)
        .header("cookie", &admin_cookie)
        .json(&json!({"name": "Admin-issued token"}))
        .expect("admin issue json")
        .send()
        .await
        .expect("admin issue");
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(content_type(&response), crate::SCIM_CONTENT_TYPE);
    assert_scim_headers(&response);
    let issued: NewScimToken = response.json().expect("issued token");
    let admin_raw = issued.raw_token.clone();
    let token_id = issued.token.id.clone();
    assert!(!format!("{issued:?}").contains(&admin_raw));

    let response = client
        .get("/scim/v2/Users")
        .bearer(&admin_raw)
        .send()
        .await
        .expect("use issued token");
    assert_eq!(response.status(), StatusCode::OK);

    let response = client
        .get(&tokens_path)
        .header("cookie", &owner_cookie)
        .send()
        .await
        .expect("owner list tokens");
    assert_eq!(response.status(), StatusCode::OK);
    let text = String::from_utf8(response.body().to_vec()).expect("token list utf8");
    assert!(!text.contains(&admin_raw));
    let list: Value = response.json().expect("token list");
    assert_eq!(list["tokens"].as_array().expect("tokens").len(), 1);
    assert_eq!(list["tokens"][0]["id"], token_id);

    let response = client
        .delete(&format!("{tokens_path}/{token_id}"))
        .header("cookie", &admin_cookie)
        .send()
        .await
        .expect("admin revoke");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let response = client
        .get("/scim/v2/Users")
        .bearer(&admin_raw)
        .send()
        .await
        .expect("revoked token");
    assert_scim_error(&response, StatusCode::UNAUTHORIZED, None);

    let response = client
        .post(&tokens_path)
        .header("cookie", &owner_cookie)
        .json(&json!({"name": "Rotate me"}))
        .expect("rotate token issue json")
        .send()
        .await
        .expect("rotate token issue");
    let issued: NewScimToken = response.json().expect("issued rotate token");
    let rotate_id = issued.token.id.clone();
    let old_raw = issued.raw_token.clone();
    let response = client
        .post(&format!("{tokens_path}/{rotate_id}/rotate"))
        .header("cookie", &admin_cookie)
        .send()
        .await
        .expect("rotate");
    assert_eq!(response.status(), StatusCode::OK);
    let rotated: NewScimToken = response.json().expect("rotated token");
    assert_eq!(rotated.token.id, rotate_id);
    assert_ne!(rotated.raw_token, old_raw);
    let response = client
        .get("/scim/v2/Users")
        .bearer(&old_raw)
        .send()
        .await
        .expect("old rotated token");
    assert_scim_error(&response, StatusCode::UNAUTHORIZED, None);
    let response = client
        .get("/scim/v2/Users")
        .bearer(&rotated.raw_token)
        .send()
        .await
        .expect("new rotated token");
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn active_false_revokes_sessions_and_removes_non_owner_access() {
    let fixture = fixture(ScimConfig::new());
    let client = full_app(&fixture);
    let (_owner_cookie, owner_id) = register_and_login(&client, "owner@example.com").await;
    let (target_cookie, target_id) = register_and_login(&client, "target@example.com").await;
    let organization = fixture
        .orgs
        .create_organization(&owner_id, "Acme")
        .await
        .expect("organization");
    fixture
        .orgs
        .provision_membership(&organization.id, &target_id, Role::Member)
        .await
        .expect("provision target");
    let raw_token = fixture.token(&owner_id, &organization.id).await;

    let response = client
        .get("/auth/me")
        .header("cookie", &target_cookie)
        .send()
        .await
        .expect("target me before");
    assert_eq!(response.status(), StatusCode::OK);

    let response = client
        .post("/scim/v2/Users")
        .bearer(&raw_token)
        .json(&json!({
            "userName": "target@example.com",
            "emails": [{"value": "target@example.com", "primary": true}]
        }))
        .expect("target mapping json")
        .send()
        .await
        .expect("target mapping");
    assert_eq!(response.status(), StatusCode::CREATED);
    let mapping: Value = response.json().expect("target mapping");
    let mapping_id = mapping["id"].as_str().expect("mapping id").to_owned();

    let response = client
        .patch(&format!("/scim/v2/Users/{mapping_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{"op": "replace", "path": "active", "value": false}]
        }))
        .expect("deactivate target json")
        .send()
        .await
        .expect("deactivate target");
    assert_eq!(response.status(), StatusCode::OK);
    let response = client
        .get("/auth/me")
        .header("cookie", &target_cookie)
        .send()
        .await
        .expect("target me after");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(fixture.membership(&organization.id, &target_id).await, None);

    let response = client
        .patch(&format!("/scim/v2/Users/{mapping_id}"))
        .bearer(&raw_token)
        .json(&json!({
            "Operations": [{"op": "replace", "path": "active", "value": true}]
        }))
        .expect("reactivate target json")
        .send()
        .await
        .expect("reactivate target");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        fixture.membership(&organization.id, &target_id).await,
        Some(Role::Member)
    );
}

#[tokio::test]
async fn memory_store_is_bounded_and_redacts_secret_hashes() {
    let store = MemoryScimStore::with_capacity(1);
    let secret_hash = "a".repeat(64);
    let record = ScimTokenRecord {
        token: ScimToken {
            id: "token-1".to_owned(),
            organization_id: "org-1".to_owned(),
            name: "first".to_owned(),
            created_by: "owner-1".to_owned(),
            created_at: 1,
            rotated_at: None,
            revoked_at: None,
        },
        secret_hash: secret_hash.clone(),
    };
    store
        .create_token(record.clone())
        .await
        .expect("first token");
    let found = store
        .find_token("token-1")
        .await
        .expect("find")
        .expect("token");
    assert!(!format!("{found:?}").contains(&secret_hash));
    let error = store
        .create_token(ScimTokenRecord {
            token: ScimToken {
                id: "token-2".to_owned(),
                ..record.token
            },
            secret_hash: "b".repeat(64),
        })
        .await
        .expect_err("capacity reached");
    assert_eq!(error.status(), StatusCode::CONFLICT);
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn audit_events_record_scim_actions_without_secrets_or_identifiers() {
    use keldstone_audit::{AuditActor, AuditOutcome, MemoryAuditSink};

    let base = fixture(ScimConfig::new());
    let sink = MemoryAuditSink::new(4_096);
    let config = ScimConfig::new().with_role_mapping(ScimRoleMapping::new().admin_group("Admins"));
    let scim = Arc::new(
        ScimService::new(MemoryScimStore::new(), base.auth.clone(), base.orgs.clone())
            .with_clock(base.clock.clone())
            .with_config(config.clone())
            .with_audit(sink.clone()),
    );
    let owner = base
        .auth
        .register("owner@example.com", "password123")
        .await
        .expect("owner");
    let organization = base
        .orgs
        .create_organization(&owner.id, "Acme")
        .await
        .expect("organization");
    let issued = scim
        .issue_token(&owner.id, &organization.id, "IdP")
        .await
        .expect("issue token");
    let raw_token = issued.raw_token.clone();
    assert!(scim.authenticate("rscim_bad.bad").await.is_err());
    let principal = scim.authenticate(&raw_token).await.expect("authenticate");
    let alice = scim
        .create_user(
            &principal,
            ScimUserInput {
                user_name: "alice@example.com".to_owned(),
                email: Some("alice@example.com".to_owned()),
                external_id: Some("ext-alice".to_owned()),
                display_name: Some("Alice Example".to_owned()),
                name: ScimName::default(),
                active: true,
            },
        )
        .await
        .expect("alice");
    let group = scim
        .create_group(
            &principal,
            ScimGroupInput {
                display_name: "Admins".to_owned(),
                external_id: None,
                members: vec![alice.id.clone()],
            },
        )
        .await
        .expect("group");
    scim.replace_group(
        &principal,
        &group.id,
        ScimGroupInput {
            display_name: "Admins".to_owned(),
            external_id: None,
            members: Vec::new(),
        },
    )
    .await
    .expect("demote");
    scim.replace_user(
        &principal,
        &alice.id,
        ScimUserInput {
            user_name: "alice@example.com".to_owned(),
            email: Some("alice@example.com".to_owned()),
            external_id: Some("ext-alice".to_owned()),
            display_name: Some("Alice Example".to_owned()),
            name: ScimName::default(),
            active: false,
        },
    )
    .await
    .expect("deactivate");
    scim.delete_user(&principal, &alice.id)
        .await
        .expect("delete");

    let events = sink.snapshot();
    let actions = events
        .iter()
        .map(|event| event.action.as_str())
        .collect::<Vec<_>>();
    for expected in [
        "scim.token.issue",
        "scim.auth",
        "scim.user.create",
        "scim.group.create",
        "scim.membership.role_change",
        "scim.membership.remove",
        "scim.user.replace",
        "scim.user.delete",
    ] {
        assert!(
            actions.contains(&expected),
            "missing audit action {expected}: {actions:?}"
        );
    }
    assert!(
        events
            .iter()
            .any(|event| { event.action == "scim.auth" && event.outcome == AuditOutcome::Denied })
    );
    assert!(events.iter().any(|event| {
        event.action == "scim.token.issue" && event.actor == AuditActor::User(owner.id.clone())
    }));
    assert!(events.iter().any(|event| {
        event.action == "scim.user.create"
            && event.actor == AuditActor::ApiKey(issued.token.id.clone())
    }));
    let serialized = serde_json::to_string(&events).expect("audit json");
    for secret in [
        raw_token.as_str(),
        "owner@example.com",
        "alice@example.com",
        "ext-alice",
        "Alice Example",
        "password123",
    ] {
        assert!(
            !serialized.contains(secret),
            "audit output leaked {secret}: {serialized}"
        );
    }
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_store_round_trips_tokens_users_groups_and_role_mapping() {
    use sqlx::Row;
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite");
    crate::setup_sqlite(&pool).await.expect("setup");
    crate::setup_sqlite(&pool).await.expect("idempotent setup");

    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_handle: Arc<dyn Clock> = clock.clone();
    let auth = Arc::new(
        AuthService::new(MemoryAuthStore::new())
            .with_config(AuthConfig {
                public_url: "http://example.test".to_owned(),
                secure_cookies: false,
                ..AuthConfig::default()
            })
            .with_clock(clock_handle.clone()),
    );
    let orgs = Arc::new(OrgService::new(MemoryOrgStore::new()).with_clock(clock_handle.clone()));
    let scim = Arc::new(
        ScimService::new(
            crate::SqlxScimStore::new(pool.clone()),
            auth.clone(),
            orgs.clone(),
        )
        .with_clock(clock_handle)
        .with_config(
            ScimConfig::new().with_role_mapping(ScimRoleMapping::new().admin_group("Admins")),
        ),
    );
    let owner = auth
        .register("owner@example.com", "password123")
        .await
        .expect("owner");
    let organization = orgs
        .create_organization(&owner.id, "Acme")
        .await
        .expect("organization");
    let issued = scim
        .issue_token(&owner.id, &organization.id, "IdP")
        .await
        .expect("issue");
    let listed = scim
        .list_tokens(&owner.id, &organization.id)
        .await
        .expect("list tokens");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, issued.token.id);
    let stored: String = sqlx::query("SELECT secret_hash FROM keldstone_scim_tokens WHERE id = ?")
        .bind(&issued.token.id)
        .fetch_one(&pool)
        .await
        .expect("stored token")
        .try_get(0)
        .expect("secret hash");
    assert_eq!(stored.len(), 64);
    assert_ne!(stored, issued.raw_token);
    let raw_matches: i64 =
        sqlx::query("SELECT COUNT(*) FROM keldstone_scim_tokens WHERE secret_hash = ?")
            .bind(&issued.raw_token)
            .fetch_one(&pool)
            .await
            .expect("raw token count")
            .try_get(0)
            .expect("count");
    assert_eq!(raw_matches, 0);

    let principal = scim
        .authenticate(&issued.raw_token)
        .await
        .expect("authenticate");
    let alice = scim
        .create_user(
            &principal,
            user_input("alice@example.com", Some("alice@example.com")),
        )
        .await
        .expect("alice");
    let group = scim
        .create_group(
            &principal,
            ScimGroupInput {
                display_name: "Admins".to_owned(),
                external_id: Some("group-admins".to_owned()),
                members: vec![alice.id.clone()],
            },
        )
        .await
        .expect("group");
    let alice_auth = auth
        .store()
        .find_by_email("alice@example.com")
        .await
        .expect("auth lookup")
        .expect("alice auth");
    assert_eq!(
        orgs.store()
            .find_membership(&organization.id, &alice_auth.id)
            .await
            .expect("membership")
            .expect("membership row")
            .role,
        Role::Admin
    );
    let updated = scim
        .replace_user(
            &principal,
            &alice.id,
            ScimUserInput {
                user_name: "alice@example.com".to_owned(),
                email: Some("alice@example.com".to_owned()),
                external_id: Some("ext-alice".to_owned()),
                display_name: Some("Alice Updated".to_owned()),
                name: ScimName::default(),
                active: true,
            },
        )
        .await
        .expect("update user");
    assert_eq!(updated.display_name.as_deref(), Some("Alice Updated"));
    let db_display: Option<String> =
        sqlx::query("SELECT display_name FROM keldstone_scim_users WHERE id = ?")
            .bind(&alice.id)
            .fetch_one(&pool)
            .await
            .expect("display row")
            .try_get(0)
            .expect("display name");
    assert_eq!(db_display.as_deref(), Some("Alice Updated"));
    let managed: Option<String> =
        sqlx::query("SELECT managed_role FROM keldstone_scim_users WHERE id = ?")
            .bind(&alice.id)
            .fetch_one(&pool)
            .await
            .expect("managed role row")
            .try_get(0)
            .expect("managed role");
    assert_eq!(managed.as_deref(), Some("admin"));
    let user_count: i64 = sqlx::query("SELECT COUNT(*) FROM keldstone_scim_users")
        .fetch_one(&pool)
        .await
        .expect("user count")
        .try_get(0)
        .expect("count");
    assert_eq!(user_count, 1);
    let member_count: i64 = sqlx::query("SELECT COUNT(*) FROM keldstone_scim_group_members")
        .fetch_one(&pool)
        .await
        .expect("member count")
        .try_get(0)
        .expect("count");
    assert_eq!(member_count, 1);

    let error = scim
        .create_group(
            &principal,
            ScimGroupInput {
                display_name: "Admins".to_owned(),
                external_id: None,
                members: Vec::new(),
            },
        )
        .await
        .expect_err("duplicate group");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    assert_eq!(error.scim_type(), Some("uniqueness"));
    let filtered = scim
        .list_groups(&principal, Some("displayName eq \"admins\""), 1, None)
        .await
        .expect("filtered groups");
    assert_eq!(filtered.total_results, 1);
    assert_eq!(filtered.resources[0].id, group.id);
    let renamed = scim
        .replace_group(
            &principal,
            &group.id,
            ScimGroupInput {
                display_name: "Renamed".to_owned(),
                external_id: Some("group-admins".to_owned()),
                members: vec![alice.id.clone()],
            },
        )
        .await
        .expect("update group");
    assert_eq!(renamed.display_name, "Renamed");
    assert_eq!(renamed.members, vec![alice.id.clone()]);
    let db_name: String =
        sqlx::query("SELECT display_name FROM keldstone_scim_groups WHERE id = ?")
            .bind(&group.id)
            .fetch_one(&pool)
            .await
            .expect("group row")
            .try_get(0)
            .expect("group name");
    assert_eq!(db_name, "Renamed");
    let member_count_after_update: i64 =
        sqlx::query("SELECT COUNT(*) FROM keldstone_scim_group_members")
            .fetch_one(&pool)
            .await
            .expect("member count after update")
            .try_get(0)
            .expect("count");
    assert_eq!(member_count_after_update, 1);
    assert_eq!(
        orgs.store()
            .find_membership(&organization.id, &alice_auth.id)
            .await
            .expect("membership")
            .expect("membership row")
            .role,
        Role::Member
    );

    let rotated = scim
        .rotate_token(&owner.id, &organization.id, &issued.token.id)
        .await
        .expect("rotate");
    assert!(scim.authenticate(&issued.raw_token).await.is_err());
    assert!(scim.authenticate(&rotated.raw_token).await.is_ok());
    let rotated_hash: String =
        sqlx::query("SELECT secret_hash FROM keldstone_scim_tokens WHERE id = ?")
            .bind(&issued.token.id)
            .fetch_one(&pool)
            .await
            .expect("rotated token")
            .try_get(0)
            .expect("hash");
    assert_ne!(rotated_hash, stored);
    scim.revoke_token(&owner.id, &organization.id, &issued.token.id)
        .await
        .expect("revoke");
    scim.revoke_token(&owner.id, &organization.id, &issued.token.id)
        .await
        .expect("revoke idempotent");
    assert!(scim.authenticate(&rotated.raw_token).await.is_err());

    scim.delete_group(&principal, &group.id)
        .await
        .expect("delete group");
    assert_eq!(
        orgs.store()
            .find_membership(&organization.id, &alice_auth.id)
            .await
            .expect("membership")
            .expect("membership row")
            .role,
        Role::Member
    );
    let missing: i64 = sqlx::query("SELECT COUNT(*) FROM keldstone_scim_group_members")
        .fetch_one(&pool)
        .await
        .expect("member count after delete")
        .try_get(0)
        .expect("count");
    assert_eq!(missing, 0);
    let fetched = scim
        .get_user(&principal, &alice.id)
        .await
        .expect("alice round trip");
    assert_eq!(fetched.email, "alice@example.com");
    assert_eq!(fetched.user_name, "alice@example.com");
    scim.delete_user(&principal, &alice.id)
        .await
        .expect("delete user");
    assert!(scim.get_user(&principal, &alice.id).await.is_err());
    let remaining: i64 = sqlx::query("SELECT COUNT(*) FROM keldstone_scim_users")
        .fetch_one(&pool)
        .await
        .expect("user count after delete")
        .try_get(0)
        .expect("count");
    assert_eq!(remaining, 0);
}
