//! HTTP login and admin routes for OIDC SSO.

use std::sync::Arc;

use keldstone::sessions::Session;
use keldstone::{App, Ctx, Input, IntoResponse, Json, NoContent, Redirect, Response, RouteError};
use keldstone_auth_session::{AuthStore, CurrentUser};
use keldstone_orgs::{OrgStore, Role};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::error::{SsoError, SsoResult};
use crate::model::{
    ClientSecret, NewSsoConnection, SsoConnection, SsoLoginResponse, UpdateSsoConnection,
};
use crate::service::SsoService;
use crate::store::SsoStore;

#[derive(Input)]
struct StartInput {
    #[input(path)]
    connection_id: String,
}

#[derive(Input)]
struct CallbackInput {
    #[input(path)]
    connection_id: String,
    #[input(query)]
    code: Option<String>,
    #[input(query)]
    state: Option<String>,
    #[input(query)]
    error: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CreateConnectionBody {
    display_name: String,
    issuer_url: String,
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    redirect_uri: String,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    allowed_email_domains: Option<Vec<String>>,
    #[serde(default)]
    auto_join: bool,
    #[serde(default)]
    default_role: Option<Role>,
    #[serde(default = "default_enabled")]
    enabled: bool,
}

fn default_enabled() -> bool {
    true
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct UpdateConnectionBody {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    issuer_url: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    client_secret: Option<String>,
    #[serde(default)]
    clear_client_secret: bool,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    allowed_email_domains: Option<Vec<String>>,
    #[serde(default)]
    auto_join: Option<bool>,
    #[serde(default)]
    default_role: Option<Role>,
}

impl CreateConnectionBody {
    fn into_new(self, organization_id: String) -> NewSsoConnection {
        NewSsoConnection {
            organization_id,
            display_name: self.display_name,
            issuer_url: self.issuer_url,
            client_id: self.client_id,
            client_secret: self.client_secret.map(ClientSecret::new),
            redirect_uri: self.redirect_uri,
            scopes: self.scopes.unwrap_or_default(),
            allowed_email_domains: self.allowed_email_domains.unwrap_or_default(),
            auto_join: self.auto_join,
            default_role: self.default_role.unwrap_or(Role::Member),
            enabled: self.enabled,
        }
    }
}

impl UpdateConnectionBody {
    fn into_update(self) -> UpdateSsoConnection {
        UpdateSsoConnection {
            display_name: self.display_name,
            issuer_url: self.issuer_url,
            client_id: self.client_id,
            client_secret: self.client_secret.map(ClientSecret::new),
            clear_client_secret: self.clear_client_secret,
            redirect_uri: self.redirect_uri,
            scopes: self.scopes,
            allowed_email_domains: self.allowed_email_domains,
            auto_join: self.auto_join,
            default_role: self.default_role,
        }
    }
}

#[derive(Input)]
struct OrganizationInput {
    #[input(path)]
    organization_id: String,
}

#[derive(Input)]
struct ConnectionInput {
    #[input(path)]
    organization_id: String,
    #[input(path)]
    connection_id: String,
}

#[derive(Input)]
struct CreateConnectionInput {
    #[input(path)]
    organization_id: String,
    #[input(body)]
    body: CreateConnectionBody,
}

#[derive(Input)]
struct UpdateConnectionInput {
    #[input(path)]
    organization_id: String,
    #[input(path)]
    connection_id: String,
    #[input(body)]
    body: UpdateConnectionBody,
}

/// Mountable OIDC SSO login router.
///
/// Routes:
///
/// - `GET {prefix}/{connection_id}/start` redirects to the provider.
/// - `GET {prefix}/{connection_id}/callback` consumes the one-time state,
///   completes login, signs the user into the session, and returns either a
///   redirect or [`SsoLoginResponse`].
///
/// The default prefix is `/auth/sso`. Callback signing-in requires the
/// application's session middleware, and admin routes require the auth-session
/// layer for [`CurrentUser`].
pub struct SsoRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    service: Arc<SsoService<B, O, S>>,
    prefix: String,
    success_redirect: Option<String>,
}

impl<B, O, S> Clone for SsoRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
            success_redirect: self.success_redirect.clone(),
        }
    }
}

impl<B, O, S> SsoRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    /// Create a login router using the default `/auth/sso` prefix.
    pub fn new(service: Arc<SsoService<B, O, S>>) -> Self {
        Self {
            service,
            prefix: "/auth/sso".to_owned(),
            success_redirect: None,
        }
    }

    /// Change the route prefix (no trailing slash).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Redirect here after a successful callback instead of returning JSON.
    pub fn success_redirect(mut self, location: impl Into<String>) -> Self {
        self.success_redirect = Some(location.into());
        self
    }

    /// Borrow the SSO service.
    pub fn service(&self) -> &Arc<SsoService<B, O, S>> {
        &self.service
    }

    /// Register the login start and callback routes.
    pub fn mount<AppState>(&self, app: &mut App<AppState>) -> Result<(), RouteError>
    where
        AppState: Send + Sync + 'static,
    {
        let service = Arc::clone(&self.service);
        app.get(&format!("{}/{{connection_id}}/start", self.prefix))
            .input::<StartInput>()
            .handle(move |ctx: Ctx<StartInput, AppState>| {
                let service = Arc::clone(&service);
                async move { start(service, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        let success_redirect = self.success_redirect.clone();
        app.get(&format!("{}/{{connection_id}}/callback", self.prefix))
            .input::<CallbackInput>()
            .handle(move |ctx: Ctx<CallbackInput, AppState>| {
                let service = Arc::clone(&service);
                let success_redirect = success_redirect.clone();
                async move { callback(service, success_redirect, ctx).await }
            })?;
        Ok(())
    }
}

async fn start<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    ctx: Ctx<StartInput, AppState>,
) -> SsoResult<Response>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    let start = service.start(&ctx.input.connection_id).await?;
    Ok(Redirect::found(start.authorization_url).into_response())
}

async fn callback<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    success_redirect: Option<String>,
    ctx: Ctx<CallbackInput, AppState>,
) -> SsoResult<Response>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    if ctx.input.error.is_some() {
        return Err(SsoError::unauthorized("SSO provider rejected the login"));
    }
    let code = ctx
        .input
        .code
        .as_deref()
        .ok_or_else(|| SsoError::invalid_input("missing authorization code"))?;
    let state = ctx
        .input
        .state
        .as_deref()
        .ok_or_else(|| SsoError::invalid_input("missing state"))?;
    let login = service
        .complete(&ctx.input.connection_id, code, state)
        .await?;
    let session = ctx
        .extensions()
        .get::<Session>()
        .cloned()
        .ok_or_else(|| SsoError::internal("session middleware is required"))?;
    service
        .auth()
        .sign_in_session(&session, &login.user)
        .await
        .map_err(|_| SsoError::internal("could not create session"))?;
    if let Some(location) = success_redirect {
        Ok(Redirect::found(location).into_response())
    } else {
        Ok(Json(SsoLoginResponse::from(&login)).into_response())
    }
}

fn current_user<C, AppState>(ctx: &Ctx<C, AppState>) -> SsoResult<CurrentUser> {
    ctx.extensions()
        .get::<CurrentUser>()
        .cloned()
        .ok_or_else(SsoError::unauthenticated)
}

/// Mountable administration router for per-organization SSO connections.
///
/// Every route requires `CurrentUser` from `keldstone-auth-session` and verifies
/// an owner/admin membership through [`SsoService`] before reading or changing
/// a connection. Organization and connection ids are only candidates and are
/// re-checked against the verified organization membership.
///
/// Routes under the default `/auth/sso/admin` prefix:
///
/// - `POST /organizations/{organization_id}/connections`
/// - `GET /organizations/{organization_id}/connections`
/// - `GET /organizations/{organization_id}/connections/{connection_id}`
/// - `PATCH /organizations/{organization_id}/connections/{connection_id}`
/// - `POST /organizations/{organization_id}/connections/{connection_id}/enable`
/// - `POST /organizations/{organization_id}/connections/{connection_id}/disable`
/// - `DELETE /organizations/{organization_id}/connections/{connection_id}`
///
/// Responses never include a client secret. Client secrets are write-only
/// input fields.
pub struct SsoAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    service: Arc<SsoService<B, O, S>>,
    prefix: String,
}

impl<B, O, S> Clone for SsoAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
        }
    }
}

impl<B, O, S> SsoAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    /// Create an admin router using the default `/auth/sso/admin` prefix.
    pub fn new(service: Arc<SsoService<B, O, S>>) -> Self {
        Self {
            service,
            prefix: "/auth/sso/admin".to_owned(),
        }
    }

    /// Change the route prefix (no trailing slash).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Borrow the SSO service.
    pub fn service(&self) -> &Arc<SsoService<B, O, S>> {
        &self.service
    }

    /// Register the connection management routes.
    pub fn mount<AppState>(&self, app: &mut App<AppState>) -> Result<(), RouteError>
    where
        AppState: Send + Sync + 'static,
    {
        let prefix = self.prefix.clone();

        let service = Arc::clone(&self.service);
        let path = format!("{prefix}/organizations/{{organization_id}}/connections");
        app.post(&path).input::<CreateConnectionInput>().handle(
            move |ctx: Ctx<CreateConnectionInput, AppState>| {
                let service = Arc::clone(&service);
                async move { create_connection(service, ctx).await }
            },
        )?;

        let service = Arc::clone(&self.service);
        let path = format!("{prefix}/organizations/{{organization_id}}/connections");
        app.get(&path).input::<OrganizationInput>().handle(
            move |ctx: Ctx<OrganizationInput, AppState>| {
                let service = Arc::clone(&service);
                async move { list_connections(service, ctx).await }
            },
        )?;

        let service = Arc::clone(&self.service);
        let path =
            format!("{prefix}/organizations/{{organization_id}}/connections/{{connection_id}}");
        app.get(&path).input::<ConnectionInput>().handle(
            move |ctx: Ctx<ConnectionInput, AppState>| {
                let service = Arc::clone(&service);
                async move { get_connection(service, ctx).await }
            },
        )?;

        let service = Arc::clone(&self.service);
        let path =
            format!("{prefix}/organizations/{{organization_id}}/connections/{{connection_id}}");
        app.patch(&path).input::<UpdateConnectionInput>().handle(
            move |ctx: Ctx<UpdateConnectionInput, AppState>| {
                let service = Arc::clone(&service);
                async move { update_connection(service, ctx).await }
            },
        )?;

        let service = Arc::clone(&self.service);
        let path = format!(
            "{prefix}/organizations/{{organization_id}}/connections/{{connection_id}}/enable"
        );
        app.post(&path).input::<ConnectionInput>().handle(
            move |ctx: Ctx<ConnectionInput, AppState>| {
                let service = Arc::clone(&service);
                async move { enable_connection(service, ctx).await }
            },
        )?;

        let service = Arc::clone(&self.service);
        let path = format!(
            "{prefix}/organizations/{{organization_id}}/connections/{{connection_id}}/disable"
        );
        app.post(&path).input::<ConnectionInput>().handle(
            move |ctx: Ctx<ConnectionInput, AppState>| {
                let service = Arc::clone(&service);
                async move { disable_connection(service, ctx).await }
            },
        )?;

        let service = Arc::clone(&self.service);
        let path =
            format!("{prefix}/organizations/{{organization_id}}/connections/{{connection_id}}");
        app.delete(&path).input::<ConnectionInput>().handle(
            move |ctx: Ctx<ConnectionInput, AppState>| {
                let service = Arc::clone(&service);
                async move { delete_connection(service, ctx).await }
            },
        )?;
        Ok(())
    }
}

async fn create_connection<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    ctx: Ctx<CreateConnectionInput, AppState>,
) -> SsoResult<Json<SsoConnection>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    let current = current_user(&ctx)?;
    let CreateConnectionInput {
        organization_id,
        body,
    } = ctx.input;
    service
        .create_connection(&current.0.id, body.into_new(organization_id))
        .await
        .map(Json)
}

async fn list_connections<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    ctx: Ctx<OrganizationInput, AppState>,
) -> SsoResult<Json<Vec<SsoConnection>>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    let current = current_user(&ctx)?;
    service
        .list_connections(&current.0.id, &ctx.input.organization_id)
        .await
        .map(Json)
}

async fn get_connection<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    ctx: Ctx<ConnectionInput, AppState>,
) -> SsoResult<Json<SsoConnection>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    let current = current_user(&ctx)?;
    service
        .get_connection(
            &current.0.id,
            &ctx.input.organization_id,
            &ctx.input.connection_id,
        )
        .await
        .map(Json)
}

async fn update_connection<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    ctx: Ctx<UpdateConnectionInput, AppState>,
) -> SsoResult<Json<SsoConnection>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    let current = current_user(&ctx)?;
    let UpdateConnectionInput {
        organization_id,
        connection_id,
        body,
    } = ctx.input;
    service
        .update_connection(
            &current.0.id,
            &organization_id,
            &connection_id,
            body.into_update(),
        )
        .await
        .map(Json)
}

async fn enable_connection<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    ctx: Ctx<ConnectionInput, AppState>,
) -> SsoResult<Json<SsoConnection>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    let current = current_user(&ctx)?;
    service
        .enable_connection(
            &current.0.id,
            &ctx.input.organization_id,
            &ctx.input.connection_id,
        )
        .await
        .map(Json)
}

async fn disable_connection<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    ctx: Ctx<ConnectionInput, AppState>,
) -> SsoResult<Json<SsoConnection>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    let current = current_user(&ctx)?;
    service
        .disable_connection(
            &current.0.id,
            &ctx.input.organization_id,
            &ctx.input.connection_id,
        )
        .await
        .map(Json)
}

async fn delete_connection<AppState, B, O, S>(
    service: Arc<SsoService<B, O, S>>,
    ctx: Ctx<ConnectionInput, AppState>,
) -> SsoResult<NoContent>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SsoStore,
{
    let current = current_user(&ctx)?;
    service
        .delete_connection(
            &current.0.id,
            &ctx.input.organization_id,
            &ctx.input.connection_id,
        )
        .await?;
    Ok(NoContent)
}
