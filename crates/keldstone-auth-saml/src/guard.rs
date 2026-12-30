//! Organization deletion protection for SAML connection state.

use std::sync::Arc;

use keldstone_orgs::{OrgError, OrgStoreFuture, OrganizationDeletionGuard};

use crate::store::SamlConnectionStore;

/// A [`keldstone_orgs::OrganizationDeletionGuard`] that vetoes organization
/// deletion while SAML connections still exist for that organization.
///
/// `keldstone-orgs` owns only its own tables and cannot depend on this crate.
/// Register this guard with [`keldstone_orgs::OrgService::with_deletion_guard`]
/// so deleting an organization does not silently orphan its SAML connections:
///
/// ```ignore
/// let orgs = orgs.with_deletion_guard(SamlOrganizationDeletionGuard::new(Arc::clone(&saml_store)));
/// ```
///
/// The guard is read-only. Delete the organization's SAML connections first,
/// then delete the organization. Pending logins expire within an hour and are
/// not organization-owned persistent configuration; replay entries expire with
/// their assertion deadlines.
pub struct SamlOrganizationDeletionGuard<S: SamlConnectionStore> {
    store: Arc<S>,
}

impl<S: SamlConnectionStore> Clone for SamlOrganizationDeletionGuard<S> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
        }
    }
}

impl<S: SamlConnectionStore> SamlOrganizationDeletionGuard<S> {
    /// Create a guard backed by the application's SAML connection store.
    pub fn new(store: Arc<S>) -> Self {
        Self { store }
    }

    /// Borrow the guarded connection store.
    pub fn store(&self) -> &Arc<S> {
        &self.store
    }
}

impl<S: SamlConnectionStore> OrganizationDeletionGuard for SamlOrganizationDeletionGuard<S> {
    fn check_delete<'a>(&'a self, organization_id: &'a str) -> OrgStoreFuture<'a, ()> {
        Box::pin(async move {
            let connections = self
                .store
                .list_connections(organization_id)
                .await
                .map_err(|_| OrgError::internal("SAML connection store unavailable"))?;
            if connections.is_empty() {
                Ok(())
            } else {
                Err(OrgError::conflict(
                    "delete SAML connections before deleting the organization",
                ))
            }
        })
    }
}
