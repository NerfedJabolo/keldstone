//! Optional owner-scoped webhook administration without an HTTP or
//! authentication dependency.
//!
//! This module deliberately does not depend on Keldstone's authentication,
//! organization, or tenancy crates. Applications mount their own admin routes,
//! authenticate the request, derive an opaque actor id and the authoritative
//! owner/tenant id from server-side state, and then call
//! [`WebhookAdminService`]. Every call consults an application-supplied
//! [`WebhookAdminAuthorizer`] before reading or mutating webhook data.

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::dispatcher::WebhookDispatcher;
use crate::error::{WebhookError, WebhookResult};
use crate::model::{DeliveryId, EndpointId, WebhookDelivery, WebhookEndpoint};
use crate::retention::{DeliveryRetentionPolicy, DeliveryRetentionReport};
use crate::store::{DeliveryFilter, EndpointFilter};

#[cfg(feature = "audit")]
use keldstone_audit::{AuditActor, AuditEvent, AuditLog, AuditOutcome, AuditSink};

const MAX_ADMIN_LIST: usize = 10_000;

/// Administrative action checked by [`WebhookAdminAuthorizer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WebhookAdminAction {
    /// List endpoints owned by one owner.
    ListEndpoints,
    /// Fetch one endpoint owned by one owner.
    GetEndpoint,
    /// List deliveries for endpoints owned by one owner.
    ListDeliveries,
    /// Fetch one delivery for an endpoint owned by one owner.
    GetDelivery,
    /// Redeliver a dead-lettered delivery owned by one owner.
    RedeliverDelivery,
    /// Apply delivery retention, either globally or for one owned endpoint.
    PurgeDeliveries,
}

impl WebhookAdminAction {
    /// Stable snake-case action name for application permissions and audits.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ListEndpoints => "list_endpoints",
            Self::GetEndpoint => "get_endpoint",
            Self::ListDeliveries => "list_deliveries",
            Self::GetDelivery => "get_delivery",
            Self::RedeliverDelivery => "redeliver_delivery",
            Self::PurgeDeliveries => "purge_deliveries",
        }
    }
}

impl fmt::Display for WebhookAdminAction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Application-supplied authorization hook for [`WebhookAdminService`].
///
/// The service never authenticates an operator. The application must derive
/// `actor` from an authenticated session, API key, or service identity and
/// `owner_id` from server-side tenant/ownership state (not from an untrusted
/// path or query parameter). It must return `Ok(())` only when that actor is
/// allowed to perform `action` for that owner/tenant.
///
/// `owner_id` is `None` only for deployment-wide retention
/// ([`WebhookAdminService::purge_deliveries`] and
/// [`WebhookAdminService::purge_deliveries_with_defaults`]), which can remove
/// terminal deliveries for every tenant. Deny that scope unless the actor has
/// a deployment-level administrator role.
///
/// Return a safe error such as
/// `WebhookError::Invalid("webhook admin action is not authorized")` to deny.
/// The error is returned unchanged to the caller; the service records a
/// denied audit event when the optional `audit` feature is enabled. The hook
/// must not log payloads or secrets. A blanket implementation accepts any
/// closure with this signature.
pub trait WebhookAdminAuthorizer: Send + Sync + 'static {
    /// Authorize `action` for `actor` at the given owner/tenant scope.
    fn authorize(
        &self,
        actor: &str,
        action: WebhookAdminAction,
        owner_id: Option<&str>,
    ) -> WebhookResult<()>;
}

impl<F> WebhookAdminAuthorizer for F
where
    F: Fn(&str, WebhookAdminAction, Option<&str>) -> WebhookResult<()> + Send + Sync + 'static,
{
    fn authorize(
        &self,
        actor: &str,
        action: WebhookAdminAction,
        owner_id: Option<&str>,
    ) -> WebhookResult<()> {
        self(actor, action, owner_id)
    }
}

/// Owner-scoped webhook inspection and operations with an explicit
/// authorization contract.
///
/// # Access-control contract
///
/// This type does not authenticate callers and does not depend on Keldstone's
/// auth, organization, or tenancy crates. Applications must:
///
/// 1. Authenticate the request and authorize the admin route before calling
///    this service (for example with a server-side admin role guard or a
///    permission check).
/// 2. Pass an opaque `actor` id and the authoritative `owner_id` from
///    server-side session/tenant state. Never accept `owner_id` from an
///    untrusted request parameter.
/// 3. Provide a [`WebhookAdminAuthorizer`] that verifies `actor` may perform
///    the action for that owner. The service calls it before loading or
///    changing data.
/// 4. Use POST/PUT-style, CSRF-protected routes for redelivery and retention,
///    rate-limit them, and never log delivery payloads (listing returns them)
///    or signing secrets (this service never returns secrets).
///
/// Owner-scoped reads treat cross-tenant resources as absent: an endpoint or
/// delivery owned by someone else is returned as `None` or an empty list, and
/// redelivery returns `NotFound`. The exception is an explicitly denied
/// action, where the authorizer's error is returned.
///
/// Deployment-wide retention requires the authorizer to allow
/// [`WebhookAdminAction::PurgeDeliveries`] with `owner_id = None`; it can
/// remove terminal history for every tenant. Endpoint-scoped retention
/// verifies the endpoint belongs to the supplied owner. Because endpoint
/// deletion keeps delivery history, deliveries whose endpoint has been
/// deleted cannot be attributed to an owner and are not visible through the
/// owner-scoped listing methods. Deployment-wide retention (or the underlying
/// dispatcher/store API for trusted operators) is the cleanup path for those
/// orphaned rows. Owner-scoped retention for a deleted endpoint is rejected
/// because ownership cannot be verified.
///
/// With the optional `audit` feature, redelivery and retention mutations are
/// recorded as `webhook.delivery.redeliver` and
/// `webhook.delivery.retention.apply` events, and denied calls as
/// `webhook.admin.denied`. Events contain actor, action, target ids, owner id,
/// policy values, and counts only; never payloads or signing secrets. The
/// audit actor is recorded as `AuditActor::User` with the supplied actor id.
/// Audit append failures do not fail the operation.
#[derive(Clone)]
pub struct WebhookAdminService {
    dispatcher: WebhookDispatcher,
    authorizer: Arc<dyn WebhookAdminAuthorizer>,
    #[cfg(feature = "audit")]
    audit: Option<AuditLog>,
}

impl WebhookAdminService {
    /// Create an admin service around a dispatcher and authorization hook.
    pub fn new(dispatcher: WebhookDispatcher, authorizer: impl WebhookAdminAuthorizer) -> Self {
        Self {
            dispatcher,
            authorizer: Arc::new(authorizer),
            #[cfg(feature = "audit")]
            audit: None,
        }
    }

    /// Borrow the underlying dispatcher.
    pub fn dispatcher(&self) -> &WebhookDispatcher {
        &self.dispatcher
    }

    /// Record safe webhook administration audit events.
    ///
    /// Events include actor, action, target ids, owner id, retention policy
    /// values, and counts. They never include delivery payloads or signing
    /// secrets. Audit failures are ignored, matching the existing Keldstone
    /// audit-hook behavior.
    #[cfg(feature = "audit")]
    pub fn with_audit(mut self, sink: impl AuditSink + 'static) -> Self {
        self.audit = Some(AuditLog::new(sink));
        self
    }

    async fn authorize(
        &self,
        actor: &str,
        action: WebhookAdminAction,
        owner_id: Option<&str>,
        target: Option<&str>,
    ) -> WebhookResult<()> {
        match self.authorizer.authorize(actor, action, owner_id) {
            Ok(()) => Ok(()),
            Err(error) => {
                #[cfg(feature = "audit")]
                {
                    let mut metadata = vec![("action", action.as_str().to_owned())];
                    if let Some(owner_id) = owner_id {
                        metadata.push(("owner_id", owner_id.to_owned()));
                    }
                    self.record_audit(
                        actor,
                        "webhook.admin.denied",
                        AuditOutcome::Denied,
                        target,
                        &metadata,
                    )
                    .await;
                }
                #[cfg(not(feature = "audit"))]
                let _ = (action, owner_id, target);
                Err(error)
            }
        }
    }

    /// List endpoints owned by `owner_id` after authorization.
    ///
    /// The filter's `owner_id` is forced to the authorized owner. Supplying a
    /// different owner in the filter is rejected as invalid.
    pub async fn endpoints(
        &self,
        actor: &str,
        owner_id: &str,
        filter: EndpointFilter,
    ) -> WebhookResult<Vec<WebhookEndpoint>> {
        validate_owner(owner_id)?;
        self.authorize(
            actor,
            WebhookAdminAction::ListEndpoints,
            Some(owner_id),
            None,
        )
        .await?;
        if let Some(filter_owner) = &filter.owner_id
            && filter_owner != owner_id
        {
            return Err(WebhookError::Invalid(
                "webhook admin endpoint listing owner does not match the authorized owner",
            ));
        }
        let mut filter = filter;
        filter.owner_id = Some(owner_id.to_owned());
        self.dispatcher.endpoints(filter).await
    }

    /// Fetch an endpoint owned by `owner_id`. Cross-tenant ids appear absent.
    pub async fn endpoint(
        &self,
        actor: &str,
        owner_id: &str,
        id: &EndpointId,
    ) -> WebhookResult<Option<WebhookEndpoint>> {
        validate_owner(owner_id)?;
        self.authorize(
            actor,
            WebhookAdminAction::GetEndpoint,
            Some(owner_id),
            Some(id.as_str()),
        )
        .await?;
        Ok(self
            .dispatcher
            .endpoint(id)
            .await?
            .filter(|endpoint| endpoint.owner_id == owner_id))
    }

    /// List deliveries whose endpoint is owned by `owner_id`.
    ///
    /// Supplying `filter.endpoint_id` is the efficient path: the endpoint
    /// ownership is verified and its deliveries are queried directly. Without
    /// an endpoint filter, the service queries each endpoint owned by
    /// `owner_id` (up to the store list cap) and returns the newest matching
    /// deliveries up to the requested limit (default and maximum 10,000).
    /// Deliveries of deleted endpoints are not attributable to an owner and
    /// are therefore not returned.
    pub async fn deliveries(
        &self,
        actor: &str,
        owner_id: &str,
        filter: DeliveryFilter,
    ) -> WebhookResult<Vec<WebhookDelivery>> {
        validate_owner(owner_id)?;
        let target = filter.endpoint_id.as_ref().map(|id| id.as_str());
        self.authorize(
            actor,
            WebhookAdminAction::ListDeliveries,
            Some(owner_id),
            target,
        )
        .await?;
        if let Some(endpoint_id) = filter.endpoint_id.clone() {
            let Some(endpoint) = self.dispatcher.endpoint(&endpoint_id).await? else {
                return Ok(Vec::new());
            };
            if endpoint.owner_id != owner_id {
                return Ok(Vec::new());
            }
            return Ok(self
                .dispatcher
                .deliveries(filter)
                .await?
                .into_iter()
                .filter(|delivery| delivery.endpoint_id == endpoint_id)
                .collect());
        }

        let status = filter.status;
        let limit = filter
            .limit
            .unwrap_or(MAX_ADMIN_LIST)
            .clamp(1, MAX_ADMIN_LIST);
        let endpoints = self
            .dispatcher
            .endpoints(EndpointFilter::owner(owner_id))
            .await?;
        let mut deliveries = Vec::new();
        for endpoint in endpoints {
            let endpoint_id = endpoint.id.clone();
            let per_endpoint = self
                .dispatcher
                .deliveries(DeliveryFilter {
                    endpoint_id: Some(endpoint_id.clone()),
                    status,
                    limit: Some(limit),
                })
                .await?;
            deliveries.extend(
                per_endpoint
                    .into_iter()
                    .filter(|delivery| delivery.endpoint_id == endpoint_id),
            );
        }
        deliveries.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        deliveries.truncate(limit);
        Ok(deliveries)
    }

    /// Fetch a delivery whose endpoint is owned by `owner_id`.
    ///
    /// Cross-tenant and deleted-endpoint deliveries appear absent.
    pub async fn delivery(
        &self,
        actor: &str,
        owner_id: &str,
        id: &DeliveryId,
    ) -> WebhookResult<Option<WebhookDelivery>> {
        validate_owner(owner_id)?;
        self.authorize(
            actor,
            WebhookAdminAction::GetDelivery,
            Some(owner_id),
            Some(id.as_str()),
        )
        .await?;
        let Some(delivery) = self.dispatcher.delivery(id).await? else {
            return Ok(None);
        };
        let Some(endpoint) = self.dispatcher.endpoint(&delivery.endpoint_id).await? else {
            return Ok(None);
        };
        if endpoint.owner_id != owner_id {
            return Ok(None);
        }
        Ok(Some(delivery))
    }

    /// Redeliver a dead-lettered delivery owned by `owner_id`.
    ///
    /// Ownership is verified before the dispatcher creates the new delivery
    /// record and one job. See [`WebhookDispatcher::redeliver_delivery`] for
    /// the redelivery semantics and `dead_lettered`-only precondition.
    pub async fn redeliver_delivery(
        &self,
        actor: &str,
        owner_id: &str,
        id: &DeliveryId,
    ) -> WebhookResult<WebhookDelivery> {
        validate_owner(owner_id)?;
        self.authorize(
            actor,
            WebhookAdminAction::RedeliverDelivery,
            Some(owner_id),
            Some(id.as_str()),
        )
        .await?;
        let Some(delivery) = self.dispatcher.delivery(id).await? else {
            return Err(WebhookError::NotFound);
        };
        let Some(endpoint) = self.dispatcher.endpoint(&delivery.endpoint_id).await? else {
            return Err(WebhookError::NotFound);
        };
        if endpoint.owner_id != owner_id {
            return Err(WebhookError::NotFound);
        }
        let result = self.dispatcher.redeliver_delivery(id).await;
        #[cfg(feature = "audit")]
        {
            let outcome = if result.is_ok() {
                AuditOutcome::Success
            } else {
                AuditOutcome::Failure
            };
            let mut metadata = vec![
                ("owner_id", owner_id.to_owned()),
                ("endpoint_id", endpoint.id.as_str().to_owned()),
                ("original_delivery_id", id.as_str().to_owned()),
            ];
            if let Ok(new_delivery) = &result {
                metadata.push(("redelivery_id", new_delivery.id.as_str().to_owned()));
            }
            self.record_audit(
                actor,
                "webhook.delivery.redeliver",
                outcome,
                Some(id.as_str()),
                &metadata,
            )
            .await;
        }
        result
    }

    /// Apply deployment-wide delivery retention after authorization.
    ///
    /// This can purge terminal history for every tenant and therefore requires
    /// the authorizer to allow [`WebhookAdminAction::PurgeDeliveries`] with
    /// `owner_id = None`. Use [`WebhookAdminService::purge_endpoint_deliveries`]
    /// for owner-scoped retention.
    pub async fn purge_deliveries(
        &self,
        actor: &str,
        policy: DeliveryRetentionPolicy,
    ) -> WebhookResult<DeliveryRetentionReport> {
        self.authorize(
            actor,
            WebhookAdminAction::PurgeDeliveries,
            None,
            policy.endpoint_id().map(EndpointId::as_str),
        )
        .await?;
        let result = self.dispatcher.purge_deliveries(policy.clone()).await;
        #[cfg(feature = "audit")]
        self.audit_retention(actor, None, &policy, &result).await;
        result
    }

    /// Apply the recommended retention defaults deployment-wide, evaluated at
    /// the dispatcher clock, after authorization.
    ///
    /// This requires deployment-level [`WebhookAdminAction::PurgeDeliveries`]
    /// permission (`owner_id = None`). It is equivalent to calling
    /// [`WebhookDispatcher::purge_deliveries_with_defaults`].
    pub async fn purge_deliveries_with_defaults(
        &self,
        actor: &str,
    ) -> WebhookResult<DeliveryRetentionReport> {
        self.authorize(actor, WebhookAdminAction::PurgeDeliveries, None, None)
            .await?;
        let policy = DeliveryRetentionPolicy::recommended(self.dispatcher.clock.now());
        let result = self.dispatcher.purge_deliveries(policy.clone()).await;
        #[cfg(feature = "audit")]
        self.audit_retention(actor, None, &policy, &result).await;
        result
    }

    /// Apply retention to terminal deliveries of one endpoint owned by
    /// `owner_id`.
    ///
    /// The endpoint must still exist so ownership can be verified; a deleted
    /// endpoint cannot be owner-verified. The policy's endpoint scope is
    /// replaced with `endpoint_id`. Nonterminal deliveries are never removed.
    pub async fn purge_endpoint_deliveries(
        &self,
        actor: &str,
        owner_id: &str,
        endpoint_id: &EndpointId,
        policy: DeliveryRetentionPolicy,
    ) -> WebhookResult<DeliveryRetentionReport> {
        validate_owner(owner_id)?;
        self.authorize(
            actor,
            WebhookAdminAction::PurgeDeliveries,
            Some(owner_id),
            Some(endpoint_id.as_str()),
        )
        .await?;
        let Some(endpoint) = self.dispatcher.endpoint(endpoint_id).await? else {
            return Err(WebhookError::NotFound);
        };
        if endpoint.owner_id != owner_id {
            return Err(WebhookError::NotFound);
        }
        let scoped = policy.endpoint(endpoint_id.clone());
        let result = self.dispatcher.purge_deliveries(scoped.clone()).await;
        #[cfg(feature = "audit")]
        self.audit_retention(actor, Some(owner_id), &scoped, &result)
            .await;
        result
    }

    #[cfg(feature = "audit")]
    async fn record_audit(
        &self,
        actor: &str,
        action: &str,
        outcome: AuditOutcome,
        target: Option<&str>,
        metadata: &[(&str, String)],
    ) {
        let Some(audit) = &self.audit else {
            return;
        };
        let mut event = AuditEvent::new(AuditActor::User(actor.to_owned()), action, outcome);
        if let Some(target) = target {
            event = event.with_target(target);
        }
        for (key, value) in metadata {
            event = event.with_metadata(*key, value.clone());
        }
        audit.record(event).await;
    }

    #[cfg(feature = "audit")]
    async fn audit_retention(
        &self,
        actor: &str,
        owner_id: Option<&str>,
        policy: &DeliveryRetentionPolicy,
        result: &WebhookResult<DeliveryRetentionReport>,
    ) {
        let outcome = if result.is_ok() {
            AuditOutcome::Success
        } else {
            AuditOutcome::Failure
        };
        let mut metadata = vec![
            ("max_removals", policy.max_removals_count().to_string()),
            (
                "has_age_rule",
                policy.older_than_cutoff().is_some().to_string(),
            ),
        ];
        if let Some(owner_id) = owner_id {
            metadata.push(("owner_id", owner_id.to_owned()));
        }
        if let Some(endpoint_id) = policy.endpoint_id() {
            metadata.push(("endpoint_id", endpoint_id.as_str().to_owned()));
        }
        if let Some(keep) = policy.per_endpoint_limit() {
            metadata.push(("keep_newest_per_endpoint", keep.to_string()));
        }
        if let Ok(report) = result {
            metadata.push(("removed", report.removed.to_string()));
            metadata.push(("removed_by_age", report.removed_by_age.to_string()));
            metadata.push(("removed_by_count", report.removed_by_count.to_string()));
            metadata.push(("remaining_terminal", report.remaining_terminal.to_string()));
            metadata.push(("retained_in_flight", report.retained_in_flight.to_string()));
            metadata.push(("limit_reached", report.limit_reached.to_string()));
        }
        self.record_audit(
            actor,
            "webhook.delivery.retention.apply",
            outcome,
            policy.endpoint_id().map(EndpointId::as_str),
            &metadata,
        )
        .await;
    }
}

fn validate_owner(owner_id: &str) -> WebhookResult<()> {
    if owner_id.trim().is_empty() {
        return Err(WebhookError::Invalid(
            "webhook admin owner id must not be empty",
        ));
    }
    Ok(())
}
