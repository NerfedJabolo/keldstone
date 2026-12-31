//! HTTP login, metadata, and admin routes for SAML Web SSO.

use std::sync::Arc;

use keldstone::http::{HeaderValue, StatusCode, header};
use keldstone::sessions::Session;
use keldstone::{
    App, Ctx, Input, IntoResponse, Json, NoContent, Redirect, Response, ResponseContract,
    RouteError,
};
use keldstone_auth_session::{AuthStore, CurrentUser};
use keldstone_orgs::{OrgStore, Role};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::error::{SamlError, SamlResult};
use crate::headers::apply_sensitive_headers;
use crate::model::{NewSamlConnection, SamlConnection, SamlLoginResponse, UpdateSamlConnection};
use crate::service::SamlService;
use crate::store::SamlStore;

const SAML_METADATA_CONTENT_TYPE: &str = "application/samlmetadata+xml; charset=utf-8";

/// A sensitive SAML response with no-store and nosniff headers.
///
/// The wrapper delegates the response contract so generated clients and
/// OpenAPI output keep the same schemas as the wrapped response.
struct Sensitive<T>(T);

impl<T: IntoResponse> IntoResponse for Sensitive<T> {
    fn into_response(self) -> Response {
        let mut response = self.0.into_response();
        apply_sensitive_headers(&mut response);
        response
    }

    fn contract() -> Option<ResponseContract> {
        T::contract()
    }
}

fn sensitive_json<T>(value: T) -> Sensitive<Json<T>> {
    Sensitive(Json(value))
}

#[derive(Input)]
struct StartInput {
    #[input(path)]
    connection_id: String,
}

#[derive(Input)]
struct MetadataInput {
    #[input(path)]
    connection_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct AcsBody {
    #[serde(rename = "SAMLResponse")]
    saml_response: String,
    #[serde(rename = "RelayState", default)]
    relay_state: Option<String>,
}

#[derive(Input)]
struct AcsInput {
    #[input(path)]
    connection_id: String,
    #[input(body, format = "urlencoded")]
    body: AcsBody,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CreateConnectionBody {
    #[serde(default)]
    id: Option<String>,
    display_name: String,
    idp_metadata_xml: String,
    sp_entity_id: String,
    acs_url: String,
    #[serde(default)]
    allowed_email_domains: Vec<String>,
    #[serde(default)]
    auto_join: bool,
    #[serde(default)]
    default_role: Option<Role>,
    #[serde(default = "default_email_attribute")]
    email_attribute: String,
    #[serde(default)]
    name_id_format: Option<String>,
    #[serde(default = "default_enabled")]
    enabled: bool,
}

fn default_enabled() -> bool {
    true
}

fn default_email_attribute() -> String {
    "email".to_owned()
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct UpdateConnectionBody {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    idp_metadata_xml: Option<String>,
    #[serde(default)]
    sp_entity_id: Option<String>,
    #[serde(default)]
    acs_url: Option<String>,
    #[serde(default)]
    allowed_email_domains: Option<Vec<String>>,
    #[serde(default)]
    auto_join: Option<bool>,
    #[serde(default)]
    default_role: Option<Role>,
    #[serde(default)]
    email_attribute: Option<String>,
    #[serde(default)]
    name_id_format: Option<String>,
    #[serde(default)]
    clear_name_id_format: bool,
}

impl CreateConnectionBody {
    fn into_new(self, organization_id: String) -> NewSamlConnection {
        NewSamlConnection {
            organization_id,
            display_name: self.display_name,
            idp_metadata_xml: self.idp_metadata_xml,
            sp_entity_id: self.sp_entity_id,
            acs_url: self.acs_url,
            allowed_email_domains: self.allowed_email_domains,
            auto_join: self.auto_join,
            default_role: self.default_role.unwrap_or(Role::Member),
            email_attribute: self.email_attribute,
            name_id_format: self.name_id_format,
            enabled: self.enabled,
        }
    }
}

impl UpdateConnectionBody {
    fn into_update(self) -> UpdateSamlConnection {
        UpdateSamlConnection {
            display_name: self.display_name,
            idp_metadata_xml: self.idp_metadata_xml,
            sp_entity_id: self.sp_entity_id,
            acs_url: self.acs_url,
            allowed_email_domains: self.allowed_email_domains,
            auto_join: self.auto_join,
            default_role: self.default_role,
            email_attribute: self.email_attribute,
            name_id_format: self.name_id_format,
            clear_name_id_format: self.clear_name_id_format,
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

/// Mountable SAML Web SSO login and SP metadata router.
///
/// Routes under the default `/auth/saml` prefix:
///
/// - `GET {prefix}/{connection_id}/start` redirects to the IdP with an
///   HTTP-Redirect `AuthnRequest`.
/// - `POST {prefix}/{connection_id}/acs` accepts a form-urlencoded
///   `SAMLResponse` and optional `RelayState`, verifies the response, consumes
///   the one-time pending state, signs the user into the session, and returns
///   either a fixed redirect or [`SamlLoginResponse`].
/// - `GET {prefix}/{connection_id}/metadata` serves unsigned SP metadata XML
///   with the `application/samlmetadata+xml` content type. It requires no
///   authentication.
///
/// The ACS route requires the application's session middleware and
/// `keldstone-auth-session` layer; the start and metadata routes require
/// neither. The application must not wrap these public routes in an
/// authentication middleware. `RelayState` is only the opaque pending token;
/// the success redirect is fixed at router construction and cannot be supplied
/// by a request.
pub struct SamlRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    service: Arc<SamlService<B, O, S>>,
    prefix: String,
    success_redirect: Option<String>,
}

impl<B, O, S> Clone for SamlRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
            success_redirect: self.success_redirect.clone(),
        }
    }
}

impl<B, O, S> SamlRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    /// Create a login router using the default `/auth/saml` prefix.
    pub fn new(service: Arc<SamlService<B, O, S>>) -> Self {
        Self {
            service,
            prefix: "/auth/saml".to_owned(),
            success_redirect: None,
        }
    }

    /// Change the route prefix (no trailing slash).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Redirect here after a successful ACS instead of returning JSON.
    ///
    /// The location is fixed by the application at router construction time
    /// and is never taken from RelayState or any other request value.
    pub fn success_redirect(mut self, location: impl Into<String>) -> Self {
        self.success_redirect = Some(location.into());
        self
    }

    /// Borrow the SAML service.
    pub fn service(&self) -> &Arc<SamlService<B, O, S>> {
        &self.service
    }

    /// Register the start, ACS, and metadata routes.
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
        app.post(&format!("{}/{{connection_id}}/acs", self.prefix))
            .input::<AcsInput>()
            .handle(move |ctx: Ctx<AcsInput, AppState>| {
                let service = Arc::clone(&service);
                let success_redirect = success_redirect.clone();
                async move { acs(service, success_redirect, ctx).await }
            })?;
        let service = Arc::clone(&self.service);
        app.get(&format!("{}/{{connection_id}}/metadata", self.prefix))
            .input::<MetadataInput>()
            .handle(move |ctx: Ctx<MetadataInput, AppState>| {
                let service = Arc::clone(&service);
                async move { metadata(service, ctx).await }
            })?;
        Ok(())
    }
}

async fn start<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<StartInput, AppState>,
) -> SamlResult<Response>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let start = service.start(&ctx.input.connection_id).await?;
    let mut response = Redirect::found(start.authorization_url).into_response();
    apply_sensitive_headers(&mut response);
    Ok(response)
}

async fn acs<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    success_redirect: Option<String>,
    ctx: Ctx<AcsInput, AppState>,
) -> SamlResult<Response>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let relay_state = ctx
        .input
        .body
        .relay_state
        .as_deref()
        .ok_or_else(|| SamlError::invalid_input("RelayState is required"))?;
    let login = service
        .complete(
            &ctx.input.connection_id,
            &ctx.input.body.saml_response,
            relay_state,
        )
        .await?;
    let session = ctx
        .extensions()
        .get::<Session>()
        .cloned()
        .ok_or_else(|| SamlError::internal("session middleware is required"))?;
    service
        .auth()
        .sign_in_session(&session, &login.user)
        .await
        .map_err(|_| SamlError::internal("could not create session"))?;
    let mut response = if let Some(location) = success_redirect {
        Redirect::found(location).into_response()
    } else {
        Json(SamlLoginResponse::from(&login)).into_response()
    };
    apply_sensitive_headers(&mut response);
    Ok(response)
}

async fn metadata<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<MetadataInput, AppState>,
) -> SamlResult<Response>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let xml = service.metadata_xml(&ctx.input.connection_id).await?;
    let mut response = Response::new(StatusCode::OK, xml.into_bytes());
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(SAML_METADATA_CONTENT_TYPE),
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

fn current_user<C, AppState>(ctx: &Ctx<C, AppState>) -> SamlResult<CurrentUser> {
    ctx.extensions()
        .get::<CurrentUser>()
        .cloned()
        .ok_or_else(SamlError::unauthenticated)
}

/// Mountable administration router for per-organization SAML connections.
///
/// Every route requires `CurrentUser` from `keldstone-auth-session` and verifies
/// an owner/admin membership through [`SamlService`] before reading or changing
/// a connection. Organization and connection ids are only candidates and are
/// re-checked against the verified organization membership.
///
/// Routes under the default `/auth/saml/admin` prefix:
///
/// - `POST /organizations/{organization_id}/connections`
/// - `GET /organizations/{organization_id}/connections`
/// - `GET /organizations/{organization_id}/connections/{connection_id}`
/// - `PATCH /organizations/{organization_id}/connections/{connection_id}`
/// - `POST /organizations/{organization_id}/connections/{connection_id}/enable`
/// - `POST /organizations/{organization_id}/connections/{connection_id}/disable`
/// - `DELETE /organizations/{organization_id}/connections/{connection_id}`
///
/// Responses never include stored IdP metadata XML. IdP metadata is supplied
/// on create or update and is write-only through this API.
pub struct SamlAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    service: Arc<SamlService<B, O, S>>,
    prefix: String,
}

impl<B, O, S> Clone for SamlAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
        }
    }
}

impl<B, O, S> SamlAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    /// Create an admin router using the default `/auth/saml/admin` prefix.
    pub fn new(service: Arc<SamlService<B, O, S>>) -> Self {
        Self {
            service,
            prefix: "/auth/saml/admin".to_owned(),
        }
    }

    /// Change the route prefix (no trailing slash).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Borrow the SAML service.
    pub fn service(&self) -> &Arc<SamlService<B, O, S>> {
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
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<CreateConnectionInput, AppState>,
) -> SamlResult<Sensitive<Json<SamlConnection>>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let current = current_user(&ctx)?;
    let CreateConnectionInput {
        organization_id,
        body,
    } = ctx.input;
    let id = body.id.clone();
    let input = body.into_new(organization_id);
    let connection = match id {
        Some(id) => {
            service
                .create_connection_with_id(&current.0.id, &id, input)
                .await?
        }
        None => service.create_connection(&current.0.id, input).await?,
    };
    Ok(sensitive_json(connection))
}

async fn list_connections<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<OrganizationInput, AppState>,
) -> SamlResult<Sensitive<Json<Vec<SamlConnection>>>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let current = current_user(&ctx)?;
    service
        .list_connections(&current.0.id, &ctx.input.organization_id)
        .await
        .map(sensitive_json)
}

async fn get_connection<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<ConnectionInput, AppState>,
) -> SamlResult<Sensitive<Json<SamlConnection>>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let current = current_user(&ctx)?;
    service
        .get_connection(
            &current.0.id,
            &ctx.input.organization_id,
            &ctx.input.connection_id,
        )
        .await
        .map(sensitive_json)
}

async fn update_connection<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<UpdateConnectionInput, AppState>,
) -> SamlResult<Sensitive<Json<SamlConnection>>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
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
        .map(sensitive_json)
}

async fn enable_connection<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<ConnectionInput, AppState>,
) -> SamlResult<Sensitive<Json<SamlConnection>>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let current = current_user(&ctx)?;
    service
        .enable_connection(
            &current.0.id,
            &ctx.input.organization_id,
            &ctx.input.connection_id,
        )
        .await
        .map(sensitive_json)
}

async fn disable_connection<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<ConnectionInput, AppState>,
) -> SamlResult<Sensitive<Json<SamlConnection>>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let current = current_user(&ctx)?;
    service
        .disable_connection(
            &current.0.id,
            &ctx.input.organization_id,
            &ctx.input.connection_id,
        )
        .await
        .map(sensitive_json)
}

async fn delete_connection<AppState, B, O, S>(
    service: Arc<SamlService<B, O, S>>,
    ctx: Ctx<ConnectionInput, AppState>,
) -> SamlResult<Sensitive<NoContent>>
where
    AppState: Send + Sync + 'static,
    B: AuthStore,
    O: OrgStore,
    S: SamlStore,
{
    let current = current_user(&ctx)?;
    service
        .delete_connection(
            &current.0.id,
            &ctx.input.organization_id,
            &ctx.input.connection_id,
        )
        .await?;
    Ok(Sensitive(NoContent))
}
