//! Apache Casbin authorization adapter for Keldstone.
//!
//! The application owns the Casbin model, adapter, and policy lifecycle. The
//! adapter maps an authenticated principal to `(subject, route, method)` and
//! fails closed when Casbin returns an error.

use std::sync::Arc;

use casbin::{CoreApi, Enforcer};
use keldstone::authorization::{AuthorizationError, AuthorizationRequest, Authorizer};
use tokio::sync::RwLock;

/// A Casbin-backed Keldstone authorizer.
pub struct CasbinAuthorizer {
    enforcer: Arc<RwLock<Enforcer>>,
}

impl CasbinAuthorizer {
    /// Create an authorizer owning a Casbin enforcer.
    pub fn new(enforcer: Enforcer) -> Self {
        Self {
            enforcer: Arc::new(RwLock::new(enforcer)),
        }
    }

    /// Create an authorizer sharing an enforcer with policy-management code.
    ///
    /// Policy updates should hold the write lock briefly and must not be made
    /// from inside another authorization check.
    pub fn shared(enforcer: Arc<RwLock<Enforcer>>) -> Self {
        Self { enforcer }
    }

    /// The shared enforcer handle.
    pub fn enforcer(&self) -> Arc<RwLock<Enforcer>> {
        Arc::clone(&self.enforcer)
    }
}

impl Authorizer for CasbinAuthorizer {
    fn authorize<'a>(
        &'a self,
        request: AuthorizationRequest<'a>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<(), AuthorizationError>> + Send + 'a>,
    > {
        Box::pin(async move {
            let Some(principal) = request.principal else {
                return Err(AuthorizationError::unauthenticated());
            };
            let object = match request.route_template {
                Some(template) => template,
                None => std::str::from_utf8(request.path)
                    .map_err(|_| AuthorizationError::forbidden())?,
            };
            let enforcer = self.enforcer.read().await;
            match enforcer.enforce((principal.subject.as_str(), object, request.method.as_str())) {
                Ok(true) => Ok(()),
                Ok(false) | Err(_) => Err(AuthorizationError::forbidden()),
            }
        })
    }
}
