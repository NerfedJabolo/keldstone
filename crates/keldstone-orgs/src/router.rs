//! JSON organization routes mounted on a Keldstone application.

use std::sync::Arc;

use keldstone::{App, Ctx, Input, Json, NoContent, RouteError};
use keldstone_auth_session::CurrentUser;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::error::{OrgError, OrgResult};
use crate::model::{
    ActiveOrganization, Invitation, Membership, NewInvitation, Organization, OwnershipTransfer,
    Role,
};
use crate::service::OrgService;
use crate::store::OrgStore;

#[derive(Debug, Deserialize, JsonSchema)]
struct CreateOrganizationBody {
    name: String,
}

#[derive(Input)]
struct CreateOrganizationInput {
    #[input(body)]
    body: CreateOrganizationBody,
}

#[derive(Input)]
struct OrganizationInput {
    #[input(path)]
    org_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RenameOrganizationBody {
    name: String,
}

#[derive(Input)]
struct RenameOrganizationInput {
    #[input(path)]
    org_id: String,
    #[input(body)]
    body: RenameOrganizationBody,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct InviteBody {
    email: String,
    role: Role,
}

#[derive(Input)]
struct InviteInput {
    #[input(path)]
    org_id: String,
    #[input(body)]
    body: InviteBody,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AcceptInvitationBody {
    token: String,
}

#[derive(Input)]
struct AcceptInvitationInput {
    #[input(body)]
    body: AcceptInvitationBody,
}

#[derive(Input)]
struct InvitationsInput {
    #[input(path)]
    org_id: String,
}

#[derive(Input)]
struct InvitationInput {
    #[input(path)]
    org_id: String,
    #[input(path)]
    invitation_id: String,
}

#[derive(Input)]
struct MemberInput {
    #[input(path)]
    org_id: String,
    #[input(path)]
    user_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ChangeRoleBody {
    role: Role,
}

#[derive(Input)]
struct ChangeRoleInput {
    #[input(path)]
    org_id: String,
    #[input(path)]
    user_id: String,
    #[input(body)]
    body: ChangeRoleBody,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TransferOwnershipBody {
    new_owner_id: String,
}

#[derive(Input)]
struct TransferOwnershipInput {
    #[input(path)]
    org_id: String,
    #[input(body)]
    body: TransferOwnershipBody,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SwitchActiveBody {
    organization_id: String,
}

#[derive(Input)]
struct SwitchActiveInput {
    #[input(body)]
    body: SwitchActiveBody,
}

/// Mountable organization router.
///
/// Routes require `CurrentUser` from `keldstone-auth-session`'s `AuthLayer`. Every
/// route derives the acting user from that extension and re-checks membership;
/// organization ids in paths or bodies are never trusted on their own.
pub struct OrgRouter<B: OrgStore> {
    service: Arc<OrgService<B>>,
    prefix: String,
}

impl<B: OrgStore> Clone for OrgRouter<B> {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
        }
    }
}

impl<B: OrgStore> OrgRouter<B> {
    /// Create a router using the default `/orgs` prefix.
    pub fn new(service: Arc<OrgService<B>>) -> Self {
        Self {
            service,
            prefix: "/orgs".to_owned(),
        }
    }

    /// Change the route prefix (no trailing slash).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Borrow the organization service.
    pub fn service(&self) -> &Arc<OrgService<B>> {
        &self.service
    }

    /// Register routes on an application.
    ///
    /// Static routes are registered before `{org_id}` routes so `/orgs/active`
    /// and `/orgs/invitations/accept` cannot be shadowed by an organization
    /// id.
    pub fn mount<S>(&self, app: &mut App<S>) -> Result<(), RouteError>
    where
        S: Send + Sync + 'static,
        B: Send + Sync,
    {
        let prefix = self.prefix.clone();

        let service = Arc::clone(&self.service);
        app.get(&prefix)
            .input::<()>()
            .handle(move |ctx: Ctx<(), S>| {
                let service = Arc::clone(&service);
                async move { list_organizations(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.post(&prefix)
            .input::<CreateOrganizationInput>()
            .handle(move |ctx: Ctx<CreateOrganizationInput, S>| {
                let service = Arc::clone(&service);
                async move { create_organization(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/invitations/accept"))
            .input::<AcceptInvitationInput>()
            .handle(move |ctx: Ctx<AcceptInvitationInput, S>| {
                let service = Arc::clone(&service);
                async move { accept_invitation(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.get(&format!("{prefix}/active"))
            .input::<()>()
            .handle(move |ctx: Ctx<(), S>| {
                let service = Arc::clone(&service);
                async move { active_organization(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.put(&format!("{prefix}/active"))
            .input::<SwitchActiveInput>()
            .handle(move |ctx: Ctx<SwitchActiveInput, S>| {
                let service = Arc::clone(&service);
                async move { switch_active_organization(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.get(&format!("{prefix}/{{org_id}}"))
            .input::<OrganizationInput>()
            .handle(move |ctx: Ctx<OrganizationInput, S>| {
                let service = Arc::clone(&service);
                async move { get_organization(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.patch(&format!("{prefix}/{{org_id}}"))
            .input::<RenameOrganizationInput>()
            .handle(move |ctx: Ctx<RenameOrganizationInput, S>| {
                let service = Arc::clone(&service);
                async move { rename_organization(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.delete(&format!("{prefix}/{{org_id}}"))
            .input::<OrganizationInput>()
            .handle(move |ctx: Ctx<OrganizationInput, S>| {
                let service = Arc::clone(&service);
                async move { delete_organization(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/{{org_id}}/transfer-ownership"))
            .input::<TransferOwnershipInput>()
            .handle(move |ctx: Ctx<TransferOwnershipInput, S>| {
                let service = Arc::clone(&service);
                async move { transfer_ownership(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.get(&format!("{prefix}/{{org_id}}/members"))
            .input::<OrganizationInput>()
            .handle(move |ctx: Ctx<OrganizationInput, S>| {
                let service = Arc::clone(&service);
                async move { list_members(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.post(&format!("{prefix}/{{org_id}}/invitations"))
            .input::<InviteInput>()
            .handle(move |ctx: Ctx<InviteInput, S>| {
                let service = Arc::clone(&service);
                async move { invite(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.get(&format!("{prefix}/{{org_id}}/invitations"))
            .input::<InvitationsInput>()
            .handle(move |ctx: Ctx<InvitationsInput, S>| {
                let service = Arc::clone(&service);
                async move { list_invitations(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.delete(&format!(
            "{prefix}/{{org_id}}/invitations/{{invitation_id}}"
        ))
        .input::<InvitationInput>()
        .handle(move |ctx: Ctx<InvitationInput, S>| {
            let service = Arc::clone(&service);
            async move { revoke_invitation(service, ctx).await }
        })?;

        let service = Arc::clone(&self.service);
        app.patch(&format!("{prefix}/{{org_id}}/members/{{user_id}}"))
            .input::<ChangeRoleInput>()
            .handle(move |ctx: Ctx<ChangeRoleInput, S>| {
                let service = Arc::clone(&service);
                async move { change_role(service, ctx).await }
            })?;

        let service = Arc::clone(&self.service);
        app.delete(&format!("{prefix}/{{org_id}}/members/{{user_id}}"))
            .input::<MemberInput>()
            .handle(move |ctx: Ctx<MemberInput, S>| {
                let service = Arc::clone(&service);
                async move { remove_member(service, ctx).await }
            })?;

        Ok(())
    }
}

fn current_user<C, S>(ctx: &Ctx<C, S>) -> OrgResult<CurrentUser> {
    ctx.extensions()
        .get::<CurrentUser>()
        .cloned()
        .ok_or_else(OrgError::unauthenticated)
}

async fn list_organizations<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<(), S>,
) -> OrgResult<Json<Vec<Organization>>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service.list_organizations(&current.0.id).await.map(Json)
}

async fn create_organization<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<CreateOrganizationInput, S>,
) -> OrgResult<Json<Organization>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .create_organization(&current.0.id, &ctx.input.body.name)
        .await
        .map(Json)
}

async fn get_organization<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<OrganizationInput, S>,
) -> OrgResult<Json<Organization>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .organization(&current.0.id, &ctx.input.org_id)
        .await
        .map(Json)
}

async fn rename_organization<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<RenameOrganizationInput, S>,
) -> OrgResult<Json<Organization>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .rename_organization(&current.0.id, &ctx.input.org_id, &ctx.input.body.name)
        .await
        .map(Json)
}

async fn delete_organization<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<OrganizationInput, S>,
) -> OrgResult<NoContent>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .delete_organization(&current.0.id, &ctx.input.org_id)
        .await?;
    Ok(NoContent)
}

async fn transfer_ownership<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<TransferOwnershipInput, S>,
) -> OrgResult<Json<OwnershipTransfer>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .transfer_ownership(
            &ctx.input.org_id,
            &current.0.id,
            &ctx.input.body.new_owner_id,
        )
        .await
        .map(Json)
}

async fn list_members<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<OrganizationInput, S>,
) -> OrgResult<Json<Vec<Membership>>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .list_members(&current.0.id, &ctx.input.org_id)
        .await
        .map(Json)
}

async fn invite<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<InviteInput, S>,
) -> OrgResult<Json<NewInvitation>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .invite(
            &current.0.id,
            &ctx.input.org_id,
            &ctx.input.body.email,
            ctx.input.body.role,
        )
        .await
        .map(Json)
}

async fn accept_invitation<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<AcceptInvitationInput, S>,
) -> OrgResult<Json<Invitation>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .accept_invitation(&current.0.id, &current.0.email, &ctx.input.body.token)
        .await
        .map(Json)
}

async fn list_invitations<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<InvitationsInput, S>,
) -> OrgResult<Json<Vec<Invitation>>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .list_invitations(&current.0.id, &ctx.input.org_id)
        .await
        .map(Json)
}

async fn revoke_invitation<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<InvitationInput, S>,
) -> OrgResult<NoContent>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .revoke_invitation(&current.0.id, &ctx.input.org_id, &ctx.input.invitation_id)
        .await?;
    Ok(NoContent)
}

async fn change_role<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<ChangeRoleInput, S>,
) -> OrgResult<Json<Membership>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .change_role(
            &current.0.id,
            &ctx.input.org_id,
            &ctx.input.user_id,
            ctx.input.body.role,
        )
        .await
        .map(Json)
}

async fn remove_member<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<MemberInput, S>,
) -> OrgResult<NoContent>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .remove_member(&current.0.id, &ctx.input.org_id, &ctx.input.user_id)
        .await?;
    Ok(NoContent)
}

async fn switch_active_organization<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<SwitchActiveInput, S>,
) -> OrgResult<Json<ActiveOrganization>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .switch_active_organization(&current.0.id, &ctx.input.body.organization_id)
        .await
        .map(Json)
}

async fn active_organization<S, B>(
    service: Arc<OrgService<B>>,
    ctx: Ctx<(), S>,
) -> OrgResult<Json<Organization>>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    let current = current_user(&ctx)?;
    service
        .active_organization(&current.0.id)
        .await?
        .map(Json)
        .ok_or_else(|| OrgError::not_found("no active organization selected"))
}
