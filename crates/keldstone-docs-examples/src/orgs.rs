//! Organizations, memberships, invitations, and role-guarded routes.
//!
//! Backs `docs/recipes.md#multi-tenant-saas` and the `keldstone-orgs` README.

use std::error::Error;
use std::sync::Arc;

use keldstone::testing::TestClient;
use keldstone::{App, Ctx, Json, JsonSchema};
use keldstone_auth_session::{CurrentUser, UserResponse};
use keldstone_orgs::{
    MemoryOrgStore, NewInvitation, OrgError, OrgRoleGuard, OrgRouter, OrgService, Organization,
    OrganizationContextLayer,
};
use serde::Serialize;
use serde_json::json;

use crate::auth::{AuthParts, auth_app, auth_parts};

/// Captured state for the organization gallery.
pub struct OrgFixture {
    /// Application with auth and organization routes plus guarded routes.
    pub app: App<()>,
    /// Shared authentication pieces (service, mail capture, clock, catalog).
    pub auth: AuthParts,
    /// The organization service.
    pub orgs: Arc<OrgService<MemoryOrgStore>>,
}

/// Response body for the guarded organization routes.
#[derive(Serialize, JsonSchema)]
pub struct ReportResponse {
    /// Acting user id.
    pub user_id: String,
    /// Acted-on organization id.
    pub organization_id: String,
}

async fn reports(ctx: Ctx<(), ()>) -> Result<Json<ReportResponse>, OrgError> {
    let user = ctx
        .extensions()
        .get::<CurrentUser>()
        .ok_or_else(OrgError::unauthenticated)?;
    let organization = ctx
        .extensions()
        .get::<keldstone_orgs::OrganizationContext>()
        .ok_or_else(|| OrgError::forbidden("organization context is missing"))?;
    Ok(Json(ReportResponse {
        user_id: user.0.id.clone(),
        organization_id: organization.organization_id.clone(),
    }))
}

/// Build an app with auth, organization routes, and role-guarded routes.
pub fn org_fixture() -> Result<OrgFixture, Box<dyn Error>> {
    let parts = auth_parts();
    let mut app = auth_app(&parts)?;
    let orgs = Arc::new(OrgService::new(MemoryOrgStore::new()));
    OrgRouter::new(Arc::clone(&orgs)).mount(&mut app)?;

    let header_service = Arc::clone(&orgs);
    app.group("/reports", move |group| {
        group.layer(OrganizationContextLayer::header(
            Arc::clone(&header_service),
            "x-org-id",
        ));
        group
            .get("/admin")
            .input::<()>()
            .guard(OrgRoleGuard::admin())
            .handle(reports)?;
        group
            .get("/owner")
            .input::<()>()
            .guard(OrgRoleGuard::owner())
            .handle(reports)?;
        Ok(())
    })?;

    let active_service = Arc::clone(&orgs);
    app.group("/active-reports", move |group| {
        group.layer(OrganizationContextLayer::active(Arc::clone(
            &active_service,
        )));
        group
            .get("/admin")
            .input::<()>()
            .guard(OrgRoleGuard::admin())
            .handle(reports)?;
        Ok(())
    })?;

    Ok(OrgFixture {
        app,
        auth: parts,
        orgs,
    })
}

fn cookie_pair(response: &keldstone::testing::TestResponse) -> Option<String> {
    response
        .header("set-cookie")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::to_owned)
}

async fn register_and_login(
    client: &TestClient<()>,
    email: &str,
) -> Result<(String, String), Box<dyn Error>> {
    let response = client
        .post("/auth/register")
        .json(&json!({"email": email, "password": "password123"}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "register failed for {email}: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }
    let user: UserResponse = response.json()?;
    let response = client
        .post("/auth/login")
        .json(&json!({"email": email, "password": "password123"}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "login failed for {email}: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }
    let cookie = cookie_pair(&response).ok_or("login did not set a session cookie")?;
    Ok((cookie, user.id))
}

/// Run the organization role-guard demo and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    let fixture = org_fixture()?;
    let client = TestClient::new(fixture.app);

    let (alice_cookie, _) = register_and_login(&client, "alice@example.com").await?;
    let (bob_cookie, bob_id) = register_and_login(&client, "bob@example.com").await?;

    let response = client
        .post("/orgs")
        .header("cookie", &alice_cookie)
        .json(&json!({"name": "Acme"}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "organization creation failed: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }
    let organization: Organization = response.json()?;

    let response = client
        .post(&format!("/orgs/{}/invitations", organization.id))
        .header("cookie", &alice_cookie)
        .json(&json!({"email": "bob@example.com", "role": "member"}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "invitation failed: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }
    let invitation: NewInvitation = response.json()?;

    let response = client
        .post("/orgs/invitations/accept")
        .header("cookie", &bob_cookie)
        .json(&json!({"token": invitation.token}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "invitation acceptance failed: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }

    let response = client
        .get("/reports/admin")
        .header("cookie", &bob_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await?;
    if response.status().as_u16() != 403 {
        return Err(format!("member reached admin route: {}", response.status()).into());
    }
    let response = client
        .get("/reports/admin")
        .header("cookie", &alice_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!("owner could not reach admin route: {}", response.status()).into());
    }

    let response = client
        .patch(&format!("/orgs/{}/members/{}", organization.id, bob_id))
        .header("cookie", &alice_cookie)
        .json(&json!({"role": "admin"}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "role change failed: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }
    let response = client
        .get("/reports/admin")
        .header("cookie", &bob_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!("admin role was not honored: {}", response.status()).into());
    }
    let response = client
        .get("/reports/owner")
        .header("cookie", &bob_cookie)
        .header("x-org-id", &organization.id)
        .send()
        .await?;
    if response.status().as_u16() != 403 {
        return Err(format!("admin reached owner route: {}", response.status()).into());
    }

    let response = client
        .put("/orgs/active")
        .header("cookie", &bob_cookie)
        .json(&json!({"organizationId": organization.id}))?
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!(
            "active organization switch failed: {}",
            String::from_utf8_lossy(response.body())
        )
        .into());
    }
    let response = client
        .get("/active-reports/admin")
        .header("cookie", &bob_cookie)
        .send()
        .await?;
    if response.status().as_u16() != 200 {
        return Err(format!("active organization guard failed: {}", response.status()).into());
    }

    let _ = fixture.orgs;
    Ok(
        "organization router, invitations, header role guard, and active organization verified"
            .to_owned(),
    )
}
