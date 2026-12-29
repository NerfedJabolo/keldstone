//! Organization request context, membership-resolution middleware, and role
//! guards.
//!
//! These helpers are optional composition pieces. They run after the auth
//! session middleware has inserted `keldstone_auth_session::CurrentUser` and
//! verify membership through [`OrgService`] before inserting an
//! [`OrganizationContext`].

use std::sync::Arc;

use keldstone::http::StatusCode;
use keldstone::{
    Ctx, Guard, GuardFuture, IntoResponse, Middleware, NextHttp, ProblemDetails, RequestContext,
    ResponseFuture,
};
use keldstone_auth_session::CurrentUser;

use crate::error::{OrgError, OrgResult};
use crate::model::Role;
use crate::service::OrgService;
use crate::store::OrgStore;

/// Verified organization membership inserted into typed request extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrganizationContext {
    /// Authenticated user id backed by [`CurrentUser`].
    pub user_id: String,
    /// Organization id whose membership was verified.
    pub organization_id: String,
    /// The user's verified role in that organization.
    pub role: Role,
}

impl OrganizationContext {
    /// Whether the verified role is at least `minimum`.
    pub fn at_least(&self, minimum: Role) -> bool {
        self.role.at_least(minimum)
    }

    /// Require at least `minimum`, returning a safe forbidden error otherwise.
    pub fn require_role(&self, minimum: Role) -> OrgResult<()> {
        if self.at_least(minimum) {
            Ok(())
        } else {
            Err(OrgError::forbidden("organization role is insufficient"))
        }
    }

    /// Convert the organization id into a `keldstone-tenancy` tenant id.
    #[cfg(feature = "tenancy")]
    pub fn tenant_id(&self) -> Result<keldstone_tenancy::TenantId, ProblemDetails> {
        keldstone_tenancy::TenantId::new(self.organization_id.clone())
    }

    /// Convert the organization context into a `keldstone-tenancy` tenant
    /// extension.
    #[cfg(feature = "tenancy")]
    pub fn tenancy_tenant(&self) -> Result<keldstone_tenancy::Tenant, ProblemDetails> {
        self.tenant_id().map(keldstone_tenancy::Tenant::new)
    }
}

/// Where [`OrganizationContextLayer`] obtains the candidate organization id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrganizationSource {
    /// Use the user's server-side active organization selection.
    Active,
    /// Read a request header such as `x-organization-id`.
    Header(String),
}

/// Middleware that verifies membership and inserts [`OrganizationContext`].
///
/// Mount it after the auth-session layer. A header-supplied organization id is
/// only a candidate: it is never trusted until the service verifies the
/// current user's membership. The layer does not insert a tenancy tenant or
/// apply row-level-security claims.
pub struct OrganizationContextLayer<B: OrgStore> {
    service: Arc<OrgService<B>>,
    source: OrganizationSource,
}

impl<B: OrgStore> Clone for OrganizationContextLayer<B> {
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            source: self.source.clone(),
        }
    }
}

impl<B: OrgStore> OrganizationContextLayer<B> {
    /// Resolve the user's explicitly selected active organization.
    pub fn active(service: Arc<OrgService<B>>) -> Self {
        Self {
            service,
            source: OrganizationSource::Active,
        }
    }

    /// Resolve a candidate organization id from one request header.
    pub fn header(service: Arc<OrgService<B>>, header: impl Into<String>) -> Self {
        Self {
            service,
            source: OrganizationSource::Header(header.into().to_ascii_lowercase()),
        }
    }

    /// The configured organization source.
    pub fn source(&self) -> &OrganizationSource {
        &self.source
    }
}

impl<S, B> Middleware<S> for OrganizationContextLayer<B>
where
    S: Send + Sync + 'static,
    B: OrgStore,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        let current = ctx.extensions().get::<CurrentUser>().cloned();
        let header = match &self.source {
            OrganizationSource::Header(name) => ctx
                .headers()
                .get(name.as_str())
                .map(|value| String::from_utf8_lossy(value).trim().to_owned()),
            OrganizationSource::Active => None,
        };
        let source = self.source.clone();
        let service = Arc::clone(&self.service);
        Box::pin(async move {
            let Some(current) = current else {
                return OrgError::unauthenticated().into_response();
            };
            let organization_id = match source {
                OrganizationSource::Active => {
                    match service.active_organization(&current.0.id).await {
                        Ok(Some(organization)) => organization.id,
                        Ok(None) => {
                            return ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request")
                                .with_detail("no active organization is selected")
                                .into_response();
                        }
                        Err(error) => return error.into_response(),
                    }
                }
                OrganizationSource::Header(_) => match header {
                    Some(header) if !header.is_empty() => header,
                    _ => {
                        return ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request")
                            .with_detail("organization id header is required")
                            .into_response();
                    }
                },
            };
            let role = match service.membership(&current.0.id, &organization_id).await {
                Ok(membership) => membership.role,
                Err(error) if error.status() == StatusCode::NOT_FOUND => {
                    return OrgError::forbidden("not a member of this organization")
                        .into_response();
                }
                Err(error) => return error.into_response(),
            };
            ctx.extensions_mut().insert(OrganizationContext {
                user_id: current.0.id,
                organization_id,
                role,
            });
            next.run(ctx).await
        })
    }
}

/// Guard requiring a minimum role in the verified [`OrganizationContext`].
///
/// The guard also verifies that the context's user matches [`CurrentUser`] so
/// a stale or mismatched context cannot authorize a request. Missing
/// authentication returns `401`; missing membership or an insufficient role
/// returns `403`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrgRoleGuard {
    minimum: Role,
}

impl OrgRoleGuard {
    /// Create a guard requiring at least `minimum`.
    pub fn new(minimum: Role) -> Self {
        Self { minimum }
    }

    /// Require at least the member role.
    pub fn member() -> Self {
        Self::new(Role::Member)
    }

    /// Require at least the admin role.
    pub fn admin() -> Self {
        Self::new(Role::Admin)
    }

    /// Require the owner role.
    pub fn owner() -> Self {
        Self::new(Role::Owner)
    }

    /// The minimum accepted role.
    pub fn minimum(&self) -> Role {
        self.minimum
    }
}

impl<C, S> Guard<C, S> for OrgRoleGuard
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn check(&self, ctx: Ctx<C, S>) -> GuardFuture<C, S> {
        let outcome = match (
            ctx.extensions().get::<CurrentUser>(),
            ctx.extensions().get::<OrganizationContext>(),
        ) {
            (None, _) => Err(OrgError::unauthenticated()),
            (Some(_), None) => Err(OrgError::forbidden("organization membership is required")),
            (Some(current), Some(context)) if current.0.id != context.user_id => {
                Err(OrgError::forbidden("organization membership is required"))
            }
            (Some(_), Some(context)) => context.require_role(self.minimum),
        };
        Box::pin(async move {
            match outcome {
                Ok(()) => Ok(ctx),
                Err(error) => Err(error.problem_details()),
            }
        })
    }
}

/// Tenant resolver for explicitly inserting a `keldstone_tenancy::Tenant` from a
/// verified [`OrganizationContext`].
///
/// Applications opt into this policy by mounting
/// `keldstone_tenancy::TenantLayer::new(OrganizationTenantResolver)` after
/// [`OrganizationContextLayer`]. It only maps the organization id to a
/// validated `TenantId`; it does not apply database RLS claims or automatic
/// SQLx tenant transactions.
#[cfg(feature = "tenancy")]
#[derive(Debug, Clone, Copy, Default)]
pub struct OrganizationTenantResolver;

#[cfg(feature = "tenancy")]
impl<S> keldstone_tenancy::TenantResolver<S> for OrganizationTenantResolver
where
    S: Send + Sync + 'static,
{
    fn resolve(
        &self,
        ctx: &RequestContext<'_, S>,
    ) -> Result<keldstone_tenancy::TenantId, ProblemDetails> {
        let Some(context) = ctx.extensions().get::<OrganizationContext>() else {
            return Err(ProblemDetails::new(StatusCode::FORBIDDEN, "Forbidden")
                .with_detail("organization context is required for tenant resolution"));
        };
        context.tenant_id()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_requires_the_minimum_role() {
        let context = OrganizationContext {
            user_id: "user-1".to_owned(),
            organization_id: "org-1".to_owned(),
            role: Role::Admin,
        };
        assert!(context.require_role(Role::Member).is_ok());
        assert!(context.require_role(Role::Admin).is_ok());
        let error = context.require_role(Role::Owner).unwrap_err();
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
    }

    #[cfg(feature = "tenancy")]
    #[test]
    fn organization_maps_to_a_validated_tenant_id() {
        let context = OrganizationContext {
            user_id: "user-1".to_owned(),
            organization_id: "org-1".to_owned(),
            role: Role::Owner,
        };
        assert_eq!(context.tenant_id().unwrap().as_str(), "org-1");
        assert_eq!(context.tenancy_tenant().unwrap().id().as_str(), "org-1");
    }
}
