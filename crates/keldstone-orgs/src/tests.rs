use std::sync::Arc;
use std::time::Duration;

use keldstone::http::StatusCode;
use keldstone::{App, Ctx, Json};
use keldstone_clock::ManualClock;

use crate::service::hash_invitation_token;
use crate::{
    ActiveOrganization, Invitation, Membership, MemoryOrgStore, NewInvitation, OrgError,
    OrgRoleGuard, OrgRouter, OrgService, OrgStore, OrgStoreFuture, Organization,
    OrganizationContextLayer, OrganizationDeletionGuard, Role,
};

fn service() -> (OrgService<MemoryOrgStore>, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_handle: Arc<dyn keldstone_clock::Clock> = clock.clone();
    let service = OrgService::new(MemoryOrgStore::new())
        .with_clock(clock_handle)
        .with_invitation_ttl(Duration::from_secs(60));
    (service, clock)
}

async fn organization_contract(_ctx: Ctx<(), ()>) -> Json<Organization> {
    unreachable!("contract tests do not serve requests")
}

async fn membership_contract(_ctx: Ctx<(), ()>) -> Json<Membership> {
    unreachable!("contract tests do not serve requests")
}

async fn invitation_contract(_ctx: Ctx<(), ()>) -> Json<Invitation> {
    unreachable!("contract tests do not serve requests")
}

async fn active_organization_contract(_ctx: Ctx<(), ()>) -> Json<ActiveOrganization> {
    unreachable!("contract tests do not serve requests")
}

#[test]
fn organization_models_lower_to_manifest_safe_schemas() {
    let mut app = App::new(());
    app.get("/organization")
        .input::<()>()
        .operation_id("contractOrganization")
        .handle(organization_contract)
        .unwrap();
    app.get("/membership")
        .input::<()>()
        .operation_id("contractMembership")
        .handle(membership_contract)
        .unwrap();
    app.get("/invitation")
        .input::<()>()
        .operation_id("contractInvitation")
        .handle(invitation_contract)
        .unwrap();
    app.get("/active-organization")
        .input::<()>()
        .operation_id("contractActiveOrganization")
        .handle(active_organization_contract)
        .unwrap();

    app.contract_manifest_v5()
        .expect("organization HTTP timestamp schemas must stay JavaScript-safe");
}

#[tokio::test]
async fn memory_lifecycle_covers_creation_invitations_roles_active_and_removal() {
    let (service, clock) = service();

    let organization = service
        .create_organization("owner-1", "  Acme  ")
        .await
        .expect("create organization");
    assert_eq!(organization.name, "Acme");
    assert_eq!(organization.created_at, 0);
    assert_eq!(
        service
            .membership("owner-1", &organization.id)
            .await
            .expect("owner membership")
            .role,
        Role::Owner
    );
    assert_eq!(
        service
            .list_organizations("owner-1")
            .await
            .expect("organizations"),
        vec![organization.clone()]
    );
    assert_eq!(
        service
            .organization("owner-1", &organization.id)
            .await
            .expect("organization")
            .id,
        organization.id
    );

    let invited = service
        .invite(
            "owner-1",
            &organization.id,
            " Bob@Example.COM ",
            Role::Member,
        )
        .await
        .expect("invite");
    assert_eq!(invited.invitation.email, "bob@example.com");
    assert_eq!(invited.invitation.role, Role::Member);
    assert_eq!(invited.invitation.expires_at, 60);
    assert!(invited.invitation.accepted_at.is_none());
    assert_eq!(
        service
            .list_invitations("owner-1", &organization.id)
            .await
            .expect("invitations")
            .len(),
        1
    );

    let accepted = service
        .accept_invitation("bob-1", "bob@example.com", &invited.token)
        .await
        .expect("accept invitation");
    assert_eq!(accepted.accepted_at, Some(0));
    assert_eq!(accepted.accepted_by.as_deref(), Some("bob-1"));
    assert_eq!(
        service
            .list_members("owner-1", &organization.id)
            .await
            .expect("members")
            .len(),
        2
    );
    assert_eq!(
        service
            .list_organizations("bob-1")
            .await
            .expect("bob organizations"),
        vec![organization.clone()]
    );

    assert!(
        service
            .active_organization("bob-1")
            .await
            .expect("active")
            .is_none()
    );
    let active = service
        .switch_active_organization("bob-1", &organization.id)
        .await
        .expect("switch active");
    assert_eq!(active.organization_id, organization.id);
    assert_eq!(active.selected_at, 0);
    assert_eq!(
        service
            .active_organization("bob-1")
            .await
            .expect("active")
            .expect("selected organization")
            .id,
        organization.id
    );

    let error = service
        .change_role("bob-1", &organization.id, "owner-1", Role::Member)
        .await
        .expect_err("members cannot change roles");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    clock.advance(Duration::from_secs(10));
    let updated = service
        .change_role("owner-1", &organization.id, "bob-1", Role::Admin)
        .await
        .expect("promote bob");
    assert_eq!(updated.role, Role::Admin);
    assert_eq!(updated.created_at, 0);
    assert_eq!(updated.updated_at, 10);

    let carol_invitation = service
        .invite("bob-1", &organization.id, "carol@example.com", Role::Member)
        .await
        .expect("admin invites member");
    service
        .accept_invitation("carol-1", "carol@example.com", &carol_invitation.token)
        .await
        .expect("carol accepts");

    service
        .remove_member("owner-1", &organization.id, "bob-1")
        .await
        .expect("remove bob");
    assert!(
        service
            .active_organization("bob-1")
            .await
            .expect("active")
            .is_none()
    );
    assert!(
        service
            .list_organizations("bob-1")
            .await
            .expect("bob organizations")
            .is_empty()
    );
    assert_eq!(
        service
            .list_members("owner-1", &organization.id)
            .await
            .expect("members")
            .len(),
        2
    );
}

#[tokio::test]
async fn invitation_tokens_are_hashed_email_bound_single_use_and_expiring() {
    let (service, clock) = service();
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");

    let invited = service
        .invite("owner-1", &organization.id, "bob@example.com", Role::Member)
        .await
        .expect("invite bob");
    assert_eq!(invited.token.len(), 64);
    assert_eq!(
        service
            .store()
            .find_invitation_by_token_hash(&invited.token)
            .await
            .expect("lookup by raw token"),
        None
    );
    let digest = hash_invitation_token(&invited.token);
    let record = service
        .store()
        .find_invitation_by_token_hash(&digest)
        .await
        .expect("lookup by digest")
        .expect("stored record");
    assert_eq!(record.token_hash, digest);
    assert!(!format!("{record:?}").contains(&invited.token));
    assert!(!format!("{invited:?}").contains(&invited.token));

    let error = service
        .accept_invitation("bob-1", "mallory@example.com", &invited.token)
        .await
        .expect_err("wrong email");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert!(
        service
            .store()
            .find_invitation_by_token_hash(&digest)
            .await
            .expect("lookup")
            .expect("stored record")
            .invitation
            .is_pending(0)
    );

    let accepted = service
        .accept_invitation("bob-1", "bob@example.com", &invited.token)
        .await
        .expect("accept");
    assert_eq!(accepted.accepted_at, Some(0));
    let error = service
        .accept_invitation("bob-1", "bob@example.com", &invited.token)
        .await
        .expect_err("reused token");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let error = service
        .accept_invitation("bob-1", "bob@example.com", "unknown-token")
        .await
        .expect_err("unknown token");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let expired = service
        .invite(
            "owner-1",
            &organization.id,
            "dave@example.com",
            Role::Member,
        )
        .await
        .expect("invite dave");
    clock.advance(Duration::from_secs(61));
    let error = service
        .accept_invitation("dave-1", "dave@example.com", &expired.token)
        .await
        .expect_err("expired invitation");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let stored = service
        .store()
        .find_invitation_by_token_hash(&hash_invitation_token(&expired.token))
        .await
        .expect("lookup")
        .expect("stored invitation");
    assert!(stored.invitation.accepted_at.is_none());

    let revoked = service
        .invite(
            "owner-1",
            &organization.id,
            "erin@example.com",
            Role::Member,
        )
        .await
        .expect("invite erin");
    service
        .revoke_invitation("owner-1", &organization.id, &revoked.invitation.id)
        .await
        .expect("revoke");
    let error = service
        .accept_invitation("erin-1", "erin@example.com", &revoked.token)
        .await
        .expect_err("revoked invitation");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let duplicate = service
        .invite("owner-1", &organization.id, "bob@example.com", Role::Member)
        .await
        .expect("reinvite existing member");
    let error = service
        .accept_invitation("bob-1", "bob@example.com", &duplicate.token)
        .await
        .expect_err("already a member");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    let stored = service
        .store()
        .find_invitation_by_token_hash(&hash_invitation_token(&duplicate.token))
        .await
        .expect("lookup")
        .expect("stored invitation");
    assert!(stored.invitation.revoked_at.is_some());
}

#[tokio::test]
async fn role_permissions_prevent_escalation_and_protect_the_last_owner() {
    let (service, _clock) = service();
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");

    let admin_invitation = service
        .invite(
            "owner-1",
            &organization.id,
            "admin@example.com",
            Role::Admin,
        )
        .await
        .expect("owner invites admin");
    service
        .accept_invitation("admin-1", "admin@example.com", &admin_invitation.token)
        .await
        .expect("admin accepts");
    let member_invitation = service
        .invite(
            "owner-1",
            &organization.id,
            "member@example.com",
            Role::Member,
        )
        .await
        .expect("owner invites member");
    service
        .accept_invitation("member-1", "member@example.com", &member_invitation.token)
        .await
        .expect("member accepts");

    let error = service
        .invite(
            "owner-1",
            &organization.id,
            "owner2@example.com",
            Role::Owner,
        )
        .await
        .expect_err("ownership cannot be invited");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = service
        .invite(
            "admin-1",
            &organization.id,
            "admin2@example.com",
            Role::Admin,
        )
        .await
        .expect_err("admin cannot invite admin");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    service
        .invite(
            "admin-1",
            &organization.id,
            "member2@example.com",
            Role::Member,
        )
        .await
        .expect("admin invites member");
    let error = service
        .invite(
            "member-1",
            &organization.id,
            "member3@example.com",
            Role::Member,
        )
        .await
        .expect_err("member cannot invite");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    for (actor, target) in [("admin-1", "member-1"), ("member-1", "admin-1")] {
        let error = service
            .change_role(actor, &organization.id, target, Role::Admin)
            .await
            .expect_err("only owners change roles");
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
    }
    let error = service
        .remove_member("member-1", &organization.id, "admin-1")
        .await
        .expect_err("member cannot remove another member");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = service
        .remove_member("admin-1", &organization.id, "owner-1")
        .await
        .expect_err("admin cannot remove an owner");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    let error = service
        .change_role("owner-1", &organization.id, "owner-1", Role::Admin)
        .await
        .expect_err("last owner cannot be demoted");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    let error = service
        .remove_member("owner-1", &organization.id, "owner-1")
        .await
        .expect_err("last owner cannot leave");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    service
        .change_role("owner-1", &organization.id, "member-1", Role::Admin)
        .await
        .expect("owner promotes member");
    let error = service
        .remove_member("admin-1", &organization.id, "member-1")
        .await
        .expect_err("admin cannot remove another admin");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    service
        .change_role("owner-1", &organization.id, "member-1", Role::Owner)
        .await
        .expect("owner grants ownership");
    assert_eq!(
        service
            .membership("member-1", &organization.id)
            .await
            .expect("membership")
            .role,
        Role::Owner
    );

    service
        .remove_member("owner-1", &organization.id, "owner-1")
        .await
        .expect("owner may leave when another owner exists");
    let error = service
        .remove_member("member-1", &organization.id, "member-1")
        .await
        .expect_err("remaining owner cannot leave");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    service
        .remove_member("member-1", &organization.id, "admin-1")
        .await
        .expect("owner removes admin");
    service
        .remove_member("admin-1", &organization.id, "admin-1")
        .await
        .expect_err("removed member cannot leave");
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn audit_events_cover_lifecycle_and_never_include_tokens_or_emails() {
    use keldstone_audit::{AuditActor, AuditOutcome, MemoryAuditSink};

    let clock: Arc<dyn keldstone_clock::Clock> = Arc::new(ManualClock::unix_epoch());
    let sink = MemoryAuditSink::new(64);
    let service = OrgService::new(MemoryOrgStore::new())
        .with_clock(clock)
        .with_invitation_ttl(Duration::from_secs(60))
        .with_audit(sink.clone());
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    let invited = service
        .invite("owner-1", &organization.id, "bob@example.com", Role::Member)
        .await
        .expect("invite");
    service
        .accept_invitation("bob-1", "bob@example.com", &invited.token)
        .await
        .expect("accept");
    service
        .change_role("owner-1", &organization.id, "bob-1", Role::Admin)
        .await
        .expect("role change");
    service
        .switch_active_organization("bob-1", &organization.id)
        .await
        .expect("switch active");
    let _ = service
        .invite("bob-1", &organization.id, "third@example.com", Role::Admin)
        .await
        .expect_err("denied escalation");
    let revoked = service
        .invite(
            "owner-1",
            &organization.id,
            "carol@example.com",
            Role::Member,
        )
        .await
        .expect("invite carol");
    service
        .revoke_invitation("owner-1", &organization.id, &revoked.invitation.id)
        .await
        .expect("revoke");
    service
        .remove_member("owner-1", &organization.id, "bob-1")
        .await
        .expect("remove");

    let events = sink.snapshot();
    let actions = events
        .iter()
        .map(|event| event.action.as_str())
        .collect::<Vec<_>>();
    for expected in [
        "orgs.organization.create",
        "orgs.invitation.create",
        "orgs.invitation.accept",
        "orgs.invitation.revoke",
        "orgs.membership.role_change",
        "orgs.membership.remove",
        "orgs.active_organization.switch",
    ] {
        assert!(
            actions.contains(&expected),
            "missing audit action {expected}"
        );
    }
    assert!(events.iter().any(|event| {
        event.action == "orgs.invitation.create" && event.outcome == AuditOutcome::Denied
    }));
    assert!(events.iter().any(|event| {
        event.action == "orgs.membership.role_change"
            && event.actor == AuditActor::User("owner-1".to_owned())
            && event.target.as_deref() == Some("bob-1")
    }));
    let encoded = serde_json::to_string(&events).expect("encode audit events");
    assert!(!encoded.contains(&invited.token));
    assert!(!encoded.contains("bob@example.com"));
    assert!(!encoded.contains("carol@example.com"));
    assert!(!encoded.contains("third@example.com"));
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlx_sqlite_store_round_trips_hashed_invitations_and_lifecycle() {
    use keldstone::http::StatusCode;
    use sqlx::Row;
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite");
    crate::setup_sqlite(&pool).await.expect("setup");
    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_handle: Arc<dyn keldstone_clock::Clock> = clock.clone();
    let service = OrgService::new(crate::SqlxOrgStore::new(pool.clone()))
        .with_clock(clock_handle)
        .with_invitation_ttl(Duration::from_secs(60));

    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    let invited = service
        .invite("owner-1", &organization.id, "bob@example.com", Role::Member)
        .await
        .expect("invite");
    let stored: String =
        sqlx::query("SELECT token_hash FROM keldstone_org_invitations WHERE id = ?")
            .bind(&invited.invitation.id)
            .fetch_one(&pool)
            .await
            .expect("stored invitation")
            .try_get(0)
            .expect("token hash");
    assert_eq!(stored, hash_invitation_token(&invited.token));
    assert_ne!(stored, invited.token);
    let raw_matches: i64 =
        sqlx::query("SELECT COUNT(*) FROM keldstone_org_invitations WHERE token_hash = ?")
            .bind(&invited.token)
            .fetch_one(&pool)
            .await
            .expect("raw token count")
            .try_get(0)
            .expect("count");
    assert_eq!(raw_matches, 0);

    let accepted = service
        .accept_invitation("bob-1", "bob@example.com", &invited.token)
        .await
        .expect("accept");
    assert_eq!(accepted.accepted_by.as_deref(), Some("bob-1"));
    let error = service
        .accept_invitation("bob-1", "bob@example.com", &invited.token)
        .await
        .expect_err("single use");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let expired = service
        .invite(
            "owner-1",
            &organization.id,
            "dave@example.com",
            Role::Member,
        )
        .await
        .expect("invite expired");
    clock.advance(Duration::from_secs(61));
    let error = service
        .accept_invitation("dave-1", "dave@example.com", &expired.token)
        .await
        .expect_err("expired");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    let updated = service
        .change_role("owner-1", &organization.id, "bob-1", Role::Admin)
        .await
        .expect("promote");
    assert_eq!(updated.role, Role::Admin);
    service
        .switch_active_organization("bob-1", &organization.id)
        .await
        .expect("switch active");
    assert_eq!(
        service
            .active_organization("bob-1")
            .await
            .expect("active")
            .expect("selected")
            .id,
        organization.id
    );
    assert_eq!(
        service
            .list_members("owner-1", &organization.id)
            .await
            .expect("members")
            .len(),
        2
    );
    let (provisioned, created) = service
        .provision_membership(&organization.id, "sso-user-1", Role::Member)
        .await
        .expect("provision membership");
    assert!(created);
    assert_eq!(provisioned.role, Role::Member);
    let (again, created) = service
        .provision_membership(&organization.id, "sso-user-1", Role::Admin)
        .await
        .expect("provision membership again");
    assert!(!created);
    assert_eq!(again.role, Role::Member);
    service
        .remove_member("owner-1", &organization.id, "bob-1")
        .await
        .expect("remove");
    assert!(
        service
            .active_organization("bob-1")
            .await
            .expect("active")
            .is_none()
    );
    assert_eq!(
        service
            .list_organizations("bob-1")
            .await
            .expect("organizations")
            .len(),
        0
    );
    let error = service
        .remove_member("owner-1", &organization.id, "owner-1")
        .await
        .expect_err("last owner cannot leave");
    assert_eq!(error.status(), StatusCode::CONFLICT);
}

fn cookie_pair(response: &keldstone::testing::TestResponse) -> String {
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

async fn register_and_login(
    client: &keldstone::testing::TestClient<()>,
    email: &str,
) -> (String, String) {
    let response = client
        .post("/auth/register")
        .json(&serde_json::json!({"email": email, "password": "password123"}))
        .expect("register json")
        .send()
        .await
        .expect("register");
    assert_eq!(
        response.status().as_u16(),
        200,
        "register failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let user: keldstone_auth_session::UserResponse = response.json().expect("user response");
    let response = client
        .post("/auth/login")
        .json(&serde_json::json!({"email": email, "password": "password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login");
    assert_eq!(
        response.status().as_u16(),
        200,
        "login failed: {}",
        String::from_utf8_lossy(response.body())
    );
    (cookie_pair(&response), user.id)
}

async fn guarded_ok(
    _ctx: keldstone::Ctx<(), ()>,
) -> Result<keldstone::Json<GuardedResponse>, OrgError> {
    Ok(keldstone::Json(GuardedResponse { ok: true }))
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct GuardedResponse {
    ok: bool,
}

#[cfg(feature = "tenancy")]
async fn tenant_route(
    ctx: keldstone::Ctx<(), ()>,
) -> Result<keldstone::Json<TenantResponse>, OrgError> {
    let tenant = ctx
        .extensions()
        .get::<keldstone_tenancy::Tenant>()
        .map(|tenant| tenant.id().as_str().to_owned())
        .unwrap_or_default();
    Ok(keldstone::Json(TenantResponse { tenant }))
}

#[cfg(feature = "tenancy")]
#[derive(serde::Serialize, schemars::JsonSchema)]
struct TenantResponse {
    tenant: String,
}

#[tokio::test]
async fn router_guards_and_active_organization_integrate_with_auth_session() {
    use keldstone::App;
    use keldstone::cookies::CookieManager;
    use keldstone::sessions::{Key, MemorySessionStore, Sessions};
    use keldstone::testing::TestClient;
    use keldstone_auth_session::{AuthConfig, AuthRouter, AuthService, MemoryAuthStore};
    use serde_json::json;

    let auth = Arc::new(
        AuthService::new(MemoryAuthStore::new()).with_config(AuthConfig {
            public_url: "http://example.test".to_owned(),
            secure_cookies: false,
            ..AuthConfig::default()
        }),
    );
    let auth_router = AuthRouter::new(Arc::clone(&auth));
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[21_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let orgs = Arc::new(OrgService::new(MemoryOrgStore::new()));
    let org_router = OrgRouter::new(Arc::clone(&orgs));

    let mut app = App::new(())
        .layer(CookieManager::new())
        .layer(sessions)
        .layer(auth_router.layer());
    auth_router.mount(&mut app).expect("mount auth routes");
    org_router.mount(&mut app).expect("mount org routes");

    let header_service = Arc::clone(&orgs);
    app.group("/secure", move |group| {
        group.layer(OrganizationContextLayer::header(
            Arc::clone(&header_service),
            "x-org-id",
        ));
        group
            .get("/admin")
            .input::<()>()
            .guard(OrgRoleGuard::admin())
            .handle(guarded_ok)?;
        group
            .get("/owner")
            .input::<()>()
            .guard(OrgRoleGuard::owner())
            .handle(guarded_ok)?;
        Ok(())
    })
    .expect("mount header guard routes");

    let active_service = Arc::clone(&orgs);
    app.group("/active-secure", move |group| {
        group.layer(OrganizationContextLayer::active(Arc::clone(
            &active_service,
        )));
        group
            .get("/admin")
            .input::<()>()
            .guard(OrgRoleGuard::admin())
            .handle(guarded_ok)?;
        Ok(())
    })
    .expect("mount active guard routes");

    #[cfg(feature = "tenancy")]
    {
        let tenant_service = Arc::clone(&orgs);
        app.group("/tenant", move |group| {
            group.layer(OrganizationContextLayer::active(Arc::clone(
                &tenant_service,
            )));
            group.layer(keldstone_tenancy::TenantLayer::new(
                crate::OrganizationTenantResolver,
            ));
            group.get("/current").input::<()>().handle(tenant_route)?;
            Ok(())
        })
        .expect("mount tenant routes");
    }

    let client = TestClient::new(app);
    let (alice_cookie, _alice_id) = register_and_login(&client, "alice@example.com").await;
    let (bob_cookie, bob_id) = register_and_login(&client, "bob@example.com").await;

    let response = client
        .get("/orgs")
        .header("cookie", &alice_cookie)
        .send()
        .await
        .expect("list organizations");
    assert_eq!(response.status().as_u16(), 200);
    let organizations: Vec<Organization> = response.json().expect("organizations");
    assert!(organizations.is_empty());

    let response = client
        .post("/orgs")
        .header("cookie", &alice_cookie)
        .json(&json!({"name": "Acme"}))
        .expect("create json")
        .send()
        .await
        .expect("create organization");
    assert_eq!(response.status().as_u16(), 200);
    let organization: Organization = response.json().expect("organization");
    assert_eq!(organization.name, "Acme");

    let response = client
        .get("/orgs/active")
        .header("cookie", &alice_cookie)
        .send()
        .await
        .expect("active without selection");
    assert_eq!(response.status().as_u16(), 404);

    let response = client
        .get("/active-secure/admin")
        .header("cookie", &alice_cookie)
        .send()
        .await
        .expect("active layer without selection");
    assert_eq!(response.status().as_u16(), 400);

    let response = client
        .post(&format!("/orgs/{}/invitations", organization.id))
        .header("cookie", &alice_cookie)
        .json(&json!({"email": "bob@example.com", "role": "member"}))
        .expect("invite json")
        .send()
        .await
        .expect("invite");
    assert_eq!(response.status().as_u16(), 200);
    let invited: NewInvitation = response.json().expect("invitation");

    let response = client
        .post("/orgs/invitations/accept")
        .header("cookie", &bob_cookie)
        .json(&json!({"token": invited.token}))
        .expect("accept json")
        .send()
        .await
        .expect("accept");
    assert_eq!(response.status().as_u16(), 200);
    let accepted: Invitation = response.json().expect("accepted invitation");
    assert_eq!(accepted.accepted_by.as_deref(), Some(bob_id.as_str()));

    let response = client
        .get(&format!("/orgs/{}/members", organization.id))
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("members");
    assert_eq!(response.status().as_u16(), 200);
    let members: Vec<Membership> = response.json().expect("members");
    assert_eq!(members.len(), 2);

    let response = client
        .get(&format!("/orgs/{}/invitations", organization.id))
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("invitations as member");
    assert_eq!(response.status().as_u16(), 403);

    let response = client
        .patch(&format!("/orgs/{}/members/{}", organization.id, bob_id))
        .header("cookie", &bob_cookie)
        .json(&json!({"role": "admin"}))
        .expect("role json")
        .send()
        .await
        .expect("self escalation");
    assert_eq!(response.status().as_u16(), 403);

    let response = client
        .put("/orgs/active")
        .header("cookie", &bob_cookie)
        .json(&json!({"organizationId": organization.id}))
        .expect("switch json")
        .send()
        .await
        .expect("switch active");
    assert_eq!(response.status().as_u16(), 200);
    let active: ActiveOrganization = response.json().expect("active selection");
    assert_eq!(active.organization_id, organization.id);

    let response = client
        .get("/orgs/active")
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("active organization");
    assert_eq!(response.status().as_u16(), 200);
    let active_org: Organization = response.json().expect("active organization");
    assert_eq!(active_org.id, organization.id);

    let response = client
        .get("/secure/admin")
        .header("cookie", &bob_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await
        .expect("member admin guard");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .get("/secure/owner")
        .header("cookie", &bob_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await
        .expect("member owner guard");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .get("/active-secure/admin")
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("member active guard");
    assert_eq!(response.status().as_u16(), 403);

    let response = client
        .get("/secure/admin")
        .header("cookie", &alice_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await
        .expect("owner admin guard");
    assert_eq!(response.status().as_u16(), 200);
    let body: serde_json::Value = response.json().expect("guarded response");
    assert_eq!(body["ok"], true);

    let response = client
        .get("/secure/admin")
        .send()
        .await
        .expect("anonymous guard");
    assert_eq!(response.status().as_u16(), 401);
    let response = client
        .get("/secure/admin")
        .header("cookie", &bob_cookie)
        .header("x-org-id", "not-an-organization")
        .send()
        .await
        .expect("foreign organization");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .get("/secure/admin")
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("missing organization header");
    assert_eq!(response.status().as_u16(), 400);

    #[cfg(feature = "tenancy")]
    {
        let response = client
            .get("/tenant/current")
            .header("cookie", &bob_cookie)
            .send()
            .await
            .expect("tenant route");
        assert_eq!(response.status().as_u16(), 200);
        let body: serde_json::Value = response.json().expect("tenant body");
        assert_eq!(body["tenant"], organization.id);
    }

    let response = client
        .patch(&format!("/orgs/{}/members/{}", organization.id, bob_id))
        .header("cookie", &alice_cookie)
        .json(&json!({"role": "admin"}))
        .expect("role json")
        .send()
        .await
        .expect("promote bob");
    assert_eq!(response.status().as_u16(), 200);
    let membership: Membership = response.json().expect("membership");
    assert_eq!(membership.role, Role::Admin);

    let response = client
        .get("/secure/admin")
        .header("cookie", &bob_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await
        .expect("admin guard after promotion");
    assert_eq!(response.status().as_u16(), 200);
    let response = client
        .get("/secure/owner")
        .header("cookie", &bob_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await
        .expect("owner guard after promotion");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .get("/active-secure/admin")
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("admin active guard after promotion");
    assert_eq!(response.status().as_u16(), 200);

    let response = client
        .delete(&format!("/orgs/{}/members/{}", organization.id, bob_id))
        .header("cookie", &alice_cookie)
        .send()
        .await
        .expect("remove bob");
    assert_eq!(response.status().as_u16(), 204);
    let response = client
        .get("/orgs/active")
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("active after removal");
    assert_eq!(response.status().as_u16(), 404);
    let response = client
        .get("/orgs")
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("organizations after removal");
    assert_eq!(response.status().as_u16(), 200);
    let organizations: Vec<Organization> = response.json().expect("organizations after removal");
    assert!(organizations.is_empty());
}

#[tokio::test]
async fn provision_membership_is_idempotent_and_never_grants_owner() {
    let (service, _clock) = service();
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");

    let error = service
        .provision_membership(&organization.id, "user-1", Role::Owner)
        .await
        .expect_err("owner cannot be provisioned");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    let (membership, created) = service
        .provision_membership(&organization.id, "user-1", Role::Member)
        .await
        .expect("provision member");
    assert!(created);
    assert_eq!(membership.role, Role::Member);

    let (again, created) = service
        .provision_membership(&organization.id, "user-1", Role::Admin)
        .await
        .expect("provisioning is idempotent");
    assert!(!created);
    assert_eq!(again.role, Role::Member);

    let error = service
        .provision_membership("missing-organization", "user-2", Role::Member)
        .await
        .expect_err("missing organization");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rename_and_delete_enforce_roles_and_clean_org_owned_rows() {
    let (service, clock) = service();
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    let other = service
        .create_organization("owner-1", "Other")
        .await
        .expect("create other organization");
    let admin_invitation = service
        .invite("owner-1", &organization.id, "bob@example.com", Role::Admin)
        .await
        .expect("invite admin");
    service
        .accept_invitation("bob-1", "bob@example.com", &admin_invitation.token)
        .await
        .expect("admin accepts");
    let member_invitation = service
        .invite(
            "owner-1",
            &organization.id,
            "carol@example.com",
            Role::Member,
        )
        .await
        .expect("invite member");
    service
        .accept_invitation("carol-1", "carol@example.com", &member_invitation.token)
        .await
        .expect("member accepts");
    let pending = service
        .invite(
            "owner-1",
            &organization.id,
            "dave@example.com",
            Role::Member,
        )
        .await
        .expect("invite pending");
    service
        .switch_active_organization("bob-1", &organization.id)
        .await
        .expect("select active organization");

    let error = service
        .rename_organization("carol-1", &organization.id, "Acme Labs")
        .await
        .expect_err("members cannot rename");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = service
        .rename_organization("outsider", &organization.id, "Acme Labs")
        .await
        .expect_err("non-members cannot rename");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    let error = service
        .rename_organization("bob-1", &organization.id, "   ")
        .await
        .expect_err("blank names are invalid");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);

    clock.advance(Duration::from_secs(10));
    let renamed = service
        .rename_organization("bob-1", &organization.id, "  Acme Labs  ")
        .await
        .expect("admins may rename");
    assert_eq!(renamed.name, "Acme Labs");
    assert_eq!(renamed.created_at, 0);
    assert_eq!(renamed.updated_at, 10);
    assert_eq!(
        service
            .organization("carol-1", &organization.id)
            .await
            .expect("renamed organization")
            .name,
        "Acme Labs"
    );

    let error = service
        .delete_organization("bob-1", &organization.id)
        .await
        .expect_err("admins cannot delete");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = service
        .delete_organization("carol-1", &organization.id)
        .await
        .expect_err("members cannot delete");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);

    service
        .delete_organization("owner-1", &organization.id)
        .await
        .expect("the last owner may delete the organization");
    assert_eq!(
        service
            .membership("owner-1", &organization.id)
            .await
            .expect_err("owner membership removed")
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        service
            .store()
            .list_memberships(&organization.id)
            .await
            .expect("memberships cleaned")
            .is_empty()
    );
    assert!(
        service
            .store()
            .list_invitations(&organization.id)
            .await
            .expect("invitations cleaned")
            .is_empty()
    );
    assert!(
        service
            .store()
            .find_active_organization("bob-1")
            .await
            .expect("active lookup")
            .is_none()
    );
    assert!(
        service
            .active_organization("bob-1")
            .await
            .expect("active organization")
            .is_none()
    );
    let remaining = service
        .list_organizations("owner-1")
        .await
        .expect("organizations");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, other.id);
    let error = service
        .accept_invitation("dave-1", "dave@example.com", &pending.token)
        .await
        .expect_err("pending invitation was deleted");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let error = service
        .delete_organization("owner-1", &organization.id)
        .await
        .expect_err("deletion is not idempotent");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn ownership_transfer_is_atomic_and_preserves_at_least_one_owner() {
    let (service, clock) = service();
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    service
        .provision_membership(&organization.id, "bob-1", Role::Member)
        .await
        .expect("provision bob");
    service
        .provision_membership(&organization.id, "carol-1", Role::Member)
        .await
        .expect("provision carol");

    let error = service
        .transfer_ownership(&organization.id, "owner-1", "owner-1")
        .await
        .expect_err("cannot transfer to the same user");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let error = service
        .transfer_ownership(&organization.id, "bob-1", "carol-1")
        .await
        .expect_err("only an owner can transfer");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = service
        .transfer_ownership(&organization.id, "owner-1", "outsider")
        .await
        .expect_err("new owner must already be a member");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);

    clock.advance(Duration::from_secs(5));
    let transfer = service
        .transfer_ownership(&organization.id, "owner-1", "bob-1")
        .await
        .expect("transfer ownership");
    assert_eq!(transfer.organization_id, organization.id);
    assert_eq!(transfer.previous_owner.user_id, "owner-1");
    assert_eq!(transfer.previous_owner.role, Role::Admin);
    assert_eq!(transfer.previous_owner.updated_at, 5);
    assert_eq!(transfer.new_owner.user_id, "bob-1");
    assert_eq!(transfer.new_owner.role, Role::Owner);
    assert_eq!(transfer.new_owner.updated_at, 5);
    assert_eq!(
        service
            .membership("owner-1", &organization.id)
            .await
            .expect("former owner")
            .role,
        Role::Admin
    );
    assert_eq!(
        service
            .membership("bob-1", &organization.id)
            .await
            .expect("new owner")
            .role,
        Role::Owner
    );
    let owners = service
        .list_members("bob-1", &organization.id)
        .await
        .expect("members")
        .into_iter()
        .filter(|membership| membership.role == Role::Owner)
        .count();
    assert_eq!(owners, 1);

    let error = service
        .transfer_ownership(&organization.id, "owner-1", "carol-1")
        .await
        .expect_err("transfers are not idempotent");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    let error = service
        .remove_member("bob-1", &organization.id, "bob-1")
        .await
        .expect_err("the only owner cannot leave");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    service
        .transfer_ownership(&organization.id, "bob-1", "owner-1")
        .await
        .expect("transfer back to an admin");
    service
        .change_role("owner-1", &organization.id, "carol-1", Role::Owner)
        .await
        .expect("promote carol");
    let error = service
        .transfer_ownership(&organization.id, "owner-1", "carol-1")
        .await
        .expect_err("target is already an owner");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    let transfer = service
        .transfer_ownership(&organization.id, "owner-1", "bob-1")
        .await
        .expect("transfer while another owner remains");
    assert_eq!(transfer.previous_owner.role, Role::Admin);
    assert_eq!(transfer.new_owner.role, Role::Owner);
    assert_eq!(
        service
            .membership("carol-1", &organization.id)
            .await
            .expect("other owner")
            .role,
        Role::Owner
    );
    let owners = service
        .list_members("carol-1", &organization.id)
        .await
        .expect("members")
        .into_iter()
        .filter(|membership| membership.role == Role::Owner)
        .count();
    assert_eq!(owners, 2);
}

#[tokio::test]
async fn deletion_guard_vetoes_until_external_state_is_removed() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct RejectGuard {
        calls: Arc<AtomicUsize>,
    }

    impl OrganizationDeletionGuard for RejectGuard {
        fn check_delete<'a>(&'a self, organization_id: &'a str) -> OrgStoreFuture<'a, ()> {
            let _ = organization_id;
            self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Err(OrgError::conflict(
                    "external organization state must be removed first",
                ))
            })
        }
    }

    let store = MemoryOrgStore::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let guarded = OrgService::new(store.clone()).with_deletion_guard(RejectGuard {
        calls: Arc::clone(&calls),
    });
    let organization = guarded
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    guarded
        .provision_membership(&organization.id, "bob-1", Role::Admin)
        .await
        .expect("provision admin");

    let error = guarded
        .delete_organization("bob-1", &organization.id)
        .await
        .expect_err("admins cannot delete");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "guards run only after owner authorization"
    );

    let error = guarded
        .delete_organization("owner-1", &organization.id)
        .await
        .expect_err("guard vetoes deletion");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        guarded
            .organization("owner-1", &organization.id)
            .await
            .is_ok()
    );

    let unguarded = OrgService::new(store);
    unguarded
        .delete_organization("owner-1", &organization.id)
        .await
        .expect("delete after external state is removed");
    assert_eq!(
        unguarded
            .membership("bob-1", &organization.id)
            .await
            .expect_err("membership removed")
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[cfg(feature = "audit")]
#[tokio::test]
async fn organization_lifecycle_audit_events_are_safe() {
    use keldstone_audit::{AuditOutcome, MemoryAuditSink};

    let clock: Arc<dyn keldstone_clock::Clock> = Arc::new(ManualClock::unix_epoch());
    let sink = MemoryAuditSink::new(64);
    let service = OrgService::new(MemoryOrgStore::new())
        .with_clock(clock)
        .with_audit(sink.clone());
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    let invitation = service
        .invite("owner-1", &organization.id, "bob@example.com", Role::Member)
        .await
        .expect("invite");
    service
        .accept_invitation("bob-1", "bob@example.com", &invitation.token)
        .await
        .expect("accept");
    let _ = service
        .rename_organization("bob-1", &organization.id, "Denied Name")
        .await
        .expect_err("member cannot rename");
    service
        .rename_organization("owner-1", &organization.id, "Acme Labs")
        .await
        .expect("rename");
    let _ = service
        .transfer_ownership(&organization.id, "bob-1", "owner-1")
        .await
        .expect_err("member cannot transfer ownership");
    service
        .transfer_ownership(&organization.id, "owner-1", "bob-1")
        .await
        .expect("transfer ownership");
    let _ = service
        .delete_organization("owner-1", &organization.id)
        .await
        .expect_err("former owner is now an admin");
    service
        .delete_organization("bob-1", &organization.id)
        .await
        .expect("owner deletes");

    let events = sink.snapshot();
    for expected in [
        "orgs.organization.rename",
        "orgs.organization.transfer_ownership",
        "orgs.organization.delete",
    ] {
        assert!(
            events.iter().any(|event| event.action == expected),
            "missing audit action {expected}"
        );
        assert!(
            events
                .iter()
                .any(|event| event.action == expected && event.outcome == AuditOutcome::Success),
            "missing audit success {expected}"
        );
        assert!(
            events
                .iter()
                .any(|event| event.action == expected && event.outcome == AuditOutcome::Denied),
            "missing audit denial {expected}"
        );
    }
    let transfer = events
        .iter()
        .find(|event| {
            event.action == "orgs.organization.transfer_ownership"
                && event.outcome == AuditOutcome::Success
        })
        .expect("transfer audit event");
    assert_eq!(transfer.target.as_deref(), Some(organization.id.as_str()));
    assert_eq!(
        transfer
            .metadata
            .get("previous_owner_id")
            .map(String::as_str),
        Some("owner-1")
    );
    assert_eq!(
        transfer.metadata.get("new_owner_id").map(String::as_str),
        Some("bob-1")
    );
    let encoded = serde_json::to_string(&events).expect("encode audit events");
    assert!(!encoded.contains(&invitation.token));
    assert!(!encoded.contains("bob@example.com"));
    assert!(!encoded.contains("Acme Labs"));
    assert!(!encoded.contains("Denied Name"));
    assert!(!encoded.contains("Acme"));
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlx_sqlite_store_round_trips_lifecycle_and_cleans_up() {
    use sqlx::Row;
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite");
    crate::setup_sqlite(&pool).await.expect("setup");
    let clock = Arc::new(ManualClock::unix_epoch());
    let clock_handle: Arc<dyn keldstone_clock::Clock> = clock.clone();
    let store = crate::SqlxOrgStore::new(pool.clone());
    let service = OrgService::new(store.clone()).with_clock(clock_handle);

    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    service
        .provision_membership(&organization.id, "bob-1", Role::Member)
        .await
        .expect("provision bob");
    service
        .provision_membership(&organization.id, "carol-1", Role::Member)
        .await
        .expect("provision carol");
    let renamed = service
        .rename_organization("owner-1", &organization.id, "  Acme Labs  ")
        .await
        .expect("rename");
    assert_eq!(renamed.name, "Acme Labs");

    service
        .change_role("owner-1", &organization.id, "bob-1", Role::Admin)
        .await
        .expect("promote bob");
    let error = store
        .delete_organization(&organization.id, "bob-1")
        .await
        .expect_err("store rechecks owner authority");
    assert_eq!(error.status(), StatusCode::FORBIDDEN);
    assert!(
        service
            .organization("owner-1", &organization.id)
            .await
            .is_ok()
    );

    let error = store
        .transfer_ownership(&organization.id, "owner-1", "missing-user", 0)
        .await
        .expect_err("missing target rolls back");
    assert_eq!(error.status(), StatusCode::CONFLICT);
    assert_eq!(
        service
            .membership("owner-1", &organization.id)
            .await
            .expect("owner remains")
            .role,
        Role::Owner
    );
    assert_eq!(
        service
            .membership("bob-1", &organization.id)
            .await
            .expect("target unchanged")
            .role,
        Role::Admin
    );

    let transfer = service
        .transfer_ownership(&organization.id, "owner-1", "bob-1")
        .await
        .expect("transfer");
    assert_eq!(transfer.previous_owner.role, Role::Admin);
    assert_eq!(transfer.new_owner.role, Role::Owner);
    assert_eq!(
        service
            .membership("owner-1", &organization.id)
            .await
            .expect("previous owner")
            .role,
        Role::Admin
    );
    let pending = service
        .invite("bob-1", &organization.id, "dave@example.com", Role::Member)
        .await
        .expect("pending invitation");
    service
        .switch_active_organization("bob-1", &organization.id)
        .await
        .expect("active selection");
    service
        .transfer_ownership(&organization.id, "bob-1", "carol-1")
        .await
        .expect("second transfer");
    service
        .delete_organization("carol-1", &organization.id)
        .await
        .expect("delete");

    for sql in [
        "SELECT COUNT(*) FROM keldstone_organizations WHERE id = ?",
        "SELECT COUNT(*) FROM keldstone_org_memberships WHERE organization_id = ?",
        "SELECT COUNT(*) FROM keldstone_org_invitations WHERE organization_id = ?",
        "SELECT COUNT(*) FROM keldstone_org_active WHERE organization_id = ?",
    ] {
        let count: i64 = sqlx::query(sql)
            .bind(&organization.id)
            .fetch_one(&pool)
            .await
            .expect("count row")
            .try_get(0)
            .expect("count");
        assert_eq!(count, 0, "row was not cleaned for {sql}");
    }
    assert!(
        service
            .store()
            .find_organization(&organization.id)
            .await
            .expect("find organization")
            .is_none()
    );
    let error = service
        .accept_invitation("dave-1", "dave@example.com", &pending.token)
        .await
        .expect_err("invitation was cleaned");
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    let error = service
        .delete_organization("carol-1", &organization.id)
        .await
        .expect_err("deletion is not idempotent");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlx_sqlite_concurrent_transfers_commit_at_most_one_result() {
    use sqlx::sqlite::SqlitePoolOptions;

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .expect("sqlite");
    crate::setup_sqlite(&pool).await.expect("setup");
    let store = crate::SqlxOrgStore::new(pool);
    let service = OrgService::new(store.clone());
    let organization = service
        .create_organization("owner-1", "Acme")
        .await
        .expect("create organization");
    service
        .provision_membership(&organization.id, "bob-1", Role::Member)
        .await
        .expect("provision bob");
    service
        .provision_membership(&organization.id, "carol-1", Role::Member)
        .await
        .expect("provision carol");

    let (first, second) = tokio::join!(
        store.transfer_ownership(&organization.id, "owner-1", "bob-1", 1),
        store.transfer_ownership(&organization.id, "owner-1", "carol-1", 1),
    );
    assert_eq!(
        usize::from(first.is_ok()) + usize::from(second.is_ok()),
        1,
        "exactly one concurrent transfer must commit: {first:?} / {second:?}"
    );
    let error = first
        .as_ref()
        .err()
        .or(second.as_ref().err())
        .expect("one transfer failed");
    assert_eq!(error.status(), StatusCode::CONFLICT);

    assert_eq!(
        service
            .membership("owner-1", &organization.id)
            .await
            .expect("previous owner")
            .role,
        Role::Admin
    );
    let bob = service
        .membership("bob-1", &organization.id)
        .await
        .expect("bob membership")
        .role;
    let carol = service
        .membership("carol-1", &organization.id)
        .await
        .expect("carol membership")
        .role;
    assert_eq!(
        usize::from(bob == Role::Owner) + usize::from(carol == Role::Owner),
        1,
        "exactly one target must become the owner"
    );
    let owners = service
        .list_members("owner-1", &organization.id)
        .await
        .expect("members")
        .into_iter()
        .filter(|membership| membership.role == Role::Owner)
        .count();
    assert_eq!(owners, 1);
}

#[tokio::test]
async fn router_exposes_rename_transfer_and_delete_lifecycle_routes() {
    use keldstone::App;
    use keldstone::cookies::CookieManager;
    use keldstone::sessions::{Key, MemorySessionStore, Sessions};
    use keldstone::testing::TestClient;
    use keldstone_auth_session::{AuthConfig, AuthRouter, AuthService, MemoryAuthStore};
    use serde_json::json;

    let auth = Arc::new(
        AuthService::new(MemoryAuthStore::new()).with_config(AuthConfig {
            public_url: "http://example.test".to_owned(),
            secure_cookies: false,
            ..AuthConfig::default()
        }),
    );
    let auth_router = AuthRouter::new(Arc::clone(&auth));
    let sessions = Sessions::new(MemorySessionStore::new(), Key::from(&[22_u8; 64]))
        .secure(false)
        .ttl(Duration::from_secs(3600));
    let orgs = Arc::new(OrgService::new(MemoryOrgStore::new()));
    let org_router = OrgRouter::new(Arc::clone(&orgs));

    let mut app = App::new(())
        .layer(CookieManager::new())
        .layer(sessions)
        .layer(auth_router.layer());
    auth_router.mount(&mut app).expect("mount auth routes");
    org_router.mount(&mut app).expect("mount org routes");

    let client = TestClient::new(app);
    let (alice_cookie, alice_id) = register_and_login(&client, "alice@example.com").await;
    let (bob_cookie, bob_id) = register_and_login(&client, "bob@example.com").await;

    let response = client
        .post("/orgs")
        .header("cookie", &alice_cookie)
        .json(&json!({"name": "Acme"}))
        .expect("create json")
        .send()
        .await
        .expect("create organization");
    assert_eq!(response.status().as_u16(), 200);
    let organization: Organization = response.json().expect("organization");

    let response = client
        .post(&format!("/orgs/{}/invitations", organization.id))
        .header("cookie", &alice_cookie)
        .json(&json!({"email": "bob@example.com", "role": "member"}))
        .expect("invite json")
        .send()
        .await
        .expect("invite");
    assert_eq!(response.status().as_u16(), 200);
    let invited: NewInvitation = response.json().expect("invitation");
    let response = client
        .post("/orgs/invitations/accept")
        .header("cookie", &bob_cookie)
        .json(&json!({"token": invited.token}))
        .expect("accept json")
        .send()
        .await
        .expect("accept invitation");
    assert_eq!(response.status().as_u16(), 200);

    let response = client
        .patch(&format!("/orgs/{}", organization.id))
        .header("cookie", &bob_cookie)
        .json(&json!({"name": "Member Rename"}))
        .expect("rename json")
        .send()
        .await
        .expect("member rename");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .patch(&format!("/orgs/{}", organization.id))
        .header("cookie", &alice_cookie)
        .json(&json!({"name": "  Acme Labs  "}))
        .expect("rename json")
        .send()
        .await
        .expect("owner rename");
    assert_eq!(response.status().as_u16(), 200);
    let renamed: Organization = response.json().expect("renamed organization");
    assert_eq!(renamed.name, "Acme Labs");

    let response = client
        .post(&format!("/orgs/{}/transfer-ownership", organization.id))
        .header("cookie", &bob_cookie)
        .json(&json!({"newOwnerId": alice_id}))
        .expect("transfer json")
        .send()
        .await
        .expect("member transfer");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .post(&format!("/orgs/{}/transfer-ownership", organization.id))
        .header("cookie", &alice_cookie)
        .json(&json!({"newOwnerId": bob_id}))
        .expect("transfer json")
        .send()
        .await
        .expect("owner transfer");
    assert_eq!(response.status().as_u16(), 200);
    let transfer: crate::OwnershipTransfer = response.json().expect("transfer");
    assert_eq!(transfer.previous_owner.role, Role::Admin);
    assert_eq!(transfer.new_owner.user_id, bob_id);
    assert_eq!(transfer.new_owner.role, Role::Owner);

    let response = client
        .delete(&format!("/orgs/{}", organization.id))
        .header("cookie", &alice_cookie)
        .send()
        .await
        .expect("former owner delete");
    assert_eq!(response.status().as_u16(), 403);
    let response = client
        .delete(&format!("/orgs/{}", organization.id))
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("owner delete");
    assert_eq!(response.status().as_u16(), 204);
    let response = client
        .get(&format!("/orgs/{}", organization.id))
        .header("cookie", &bob_cookie)
        .send()
        .await
        .expect("deleted organization");
    assert_eq!(response.status().as_u16(), 404);
}
