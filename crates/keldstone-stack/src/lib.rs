//! Optional typed application context and service wiring.
//!
//! `AppContext<C>` pairs application configuration with a type-keyed service
//! registry. It is deliberately small and explicit: no reflection, runtime
//! graphs, or hidden dependency resolution. Companion wiring helpers are
//! feature-gated.

use std::any::{Any, TypeId};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

#[cfg(feature = "scope")]
mod scope;
#[cfg(feature = "scope")]
pub use scope::{RequestScope, ScopeLayer};
#[cfg(feature = "lifecycle")]
mod lifecycle;
#[cfg(feature = "lifecycle")]
pub use lifecycle::{
    Lifecycle, LifecycleError, LifecycleFailure, LifecycleFuture, LifecycleHook, LifecycleState,
    StackModule,
};
#[cfg(feature = "housekeeping-core")]
mod housekeeping;
#[cfg(feature = "runtime")]
mod runtime;
#[cfg(feature = "housekeeping-audit")]
pub use housekeeping::AuditRetention;
#[cfg(feature = "housekeeping-core")]
pub use housekeeping::{
    DEFAULT_AUDIT_SCHEDULE, DEFAULT_IDEMPOTENCY_SCHEDULE, DEFAULT_JOB_RETENTION,
    DEFAULT_JOBS_SCHEDULE, DEFAULT_SAML_REPLAY_SCHEDULE, DEFAULT_SESSIONS_SCHEDULE,
    DEFAULT_WEBHOOKS_SCHEDULE, Housekeeping, HousekeepingConfig,
};
#[cfg(feature = "runtime")]
pub use runtime::{AppRuntime, RuntimeError};

/// A missing required service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingService {
    type_name: &'static str,
}

impl fmt::Display for MissingService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "application service `{}` is not configured",
            self.type_name
        )
    }
}

impl std::error::Error for MissingService {}

/// Type-keyed service storage.
#[derive(Clone, Default)]
pub struct ServiceMap {
    services: Arc<BTreeMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl ServiceMap {
    /// Create an empty service map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Return a copy with one service inserted or replaced.
    pub fn with<T: Send + Sync + 'static>(&self, service: T) -> Self {
        let mut services = (*self.services).clone();
        services.insert(TypeId::of::<T>(), Arc::new(service));
        Self {
            services: Arc::new(services),
        }
    }

    /// Borrow a service if it was configured.
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.services
            .get(&TypeId::of::<T>())
            .and_then(|service| service.downcast_ref::<T>())
    }

    /// Require a service, returning a clear startup/runtime error if absent.
    pub fn require<T: Send + Sync + 'static>(&self) -> Result<&T, MissingService> {
        self.get::<T>().ok_or_else(|| MissingService {
            type_name: std::any::type_name::<T>(),
        })
    }

    /// Number of configured services.
    pub fn len(&self) -> usize {
        self.services.len()
    }

    /// Whether no services are configured.
    pub fn is_empty(&self) -> bool {
        self.services.is_empty()
    }
}

/// Typed application configuration plus optional services.
pub struct AppContext<C = ()> {
    config: Arc<C>,
    services: ServiceMap,
}

impl<C> Clone for AppContext<C> {
    fn clone(&self) -> Self {
        Self {
            config: Arc::clone(&self.config),
            services: self.services.clone(),
        }
    }
}

impl<C> AppContext<C> {
    /// Create a context from configuration and no services.
    pub fn new(config: C) -> Self {
        Self {
            config: Arc::new(config),
            services: ServiceMap::new(),
        }
    }

    /// Start a context builder.
    pub fn builder(config: C) -> AppContextBuilder<C> {
        AppContextBuilder {
            config,
            services: ServiceMap::new(),
        }
    }

    /// Borrow application configuration.
    pub fn config(&self) -> &C {
        &self.config
    }

    /// Borrow the service registry.
    pub fn services(&self) -> &ServiceMap {
        &self.services
    }

    /// Borrow a service if configured.
    pub fn service<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.services.get::<T>()
    }

    /// Require a configured service.
    pub fn require<T: Send + Sync + 'static>(&self) -> Result<&T, MissingService> {
        self.services.require::<T>()
    }

    /// Return a copy of this context with one service added or replaced.
    pub fn with_service<T: Send + Sync + 'static>(self, service: T) -> Self {
        Self {
            config: self.config,
            services: self.services.with(service),
        }
    }
}

/// Builder for [`AppContext`].
pub struct AppContextBuilder<C> {
    config: C,
    services: ServiceMap,
}

impl<C> AppContextBuilder<C> {
    /// Add or replace one service.
    pub fn with_service<T: Send + Sync + 'static>(self, service: T) -> Self {
        Self {
            config: self.config,
            services: self.services.with(service),
        }
    }

    /// Finish building the context.
    pub fn build(self) -> AppContext<C> {
        AppContext {
            config: Arc::new(self.config),
            services: self.services,
        }
    }
}

#[cfg(feature = "jobs")]
impl<C> AppContext<C> {
    /// Add a background job client.
    pub fn with_jobs(self, client: keldstone_jobs::JobClient) -> Self {
        Self {
            config: self.config,
            services: self.services.with(client),
        }
    }

    /// Borrow the configured background job client.
    pub fn jobs(&self) -> Option<&keldstone_jobs::JobClient> {
        self.service()
    }
}

#[cfg(feature = "mail")]
impl<C> AppContext<C> {
    /// Add a mailer.
    pub fn with_mailer(self, mailer: keldstone_mail::Mailer) -> Self {
        Self {
            config: self.config,
            services: self.services.with(mailer),
        }
    }

    /// Borrow the configured mailer.
    pub fn mailer(&self) -> Option<&keldstone_mail::Mailer> {
        self.service()
    }
}

#[cfg(feature = "storage")]
impl<C> AppContext<C> {
    /// Add an object storage backend.
    pub fn with_storage(self, storage: keldstone_storage::Storage) -> Self {
        Self {
            config: self.config,
            services: self.services.with(storage),
        }
    }

    /// Borrow the configured storage backend.
    pub fn storage(&self) -> Option<&keldstone_storage::Storage> {
        self.service()
    }
}

#[cfg(feature = "http-client")]
impl<C> AppContext<C> {
    /// Add an outbound HTTP client.
    pub fn with_http_client(self, client: keldstone_http_client::HttpClient) -> Self {
        Self {
            config: self.config,
            services: self.services.with(client),
        }
    }

    /// Borrow the configured outbound HTTP client.
    pub fn http_client(&self) -> Option<&keldstone_http_client::HttpClient> {
        self.service()
    }
}

#[cfg(feature = "panel")]
impl<C> AppContext<C> {
    /// Mount the developer panel on an app using this context.
    pub fn mount_panel<S>(
        &self,
        app: &mut keldstone::App<S>,
        path: &str,
    ) -> Result<(), keldstone_panel::PanelMountError>
    where
        S: Send + Sync + 'static,
    {
        let _ = self;
        keldstone_panel::Panel::new()
            .with_request_log(256)
            .mount(app, path)
    }
}

#[cfg(feature = "sqlx")]
impl<C> AppContext<C> {
    /// Add an SQLx database wrapper.
    pub fn with_database<DB>(self, database: keldstone_sqlx::Database<DB>) -> Self
    where
        DB: sqlx::Database + 'static,
        keldstone_sqlx::Database<DB>: Send + Sync,
    {
        Self {
            config: self.config,
            services: self.services.with(database),
        }
    }

    /// Borrow the configured SQLx database wrapper.
    pub fn database<DB>(&self) -> Option<&keldstone_sqlx::Database<DB>>
    where
        DB: sqlx::Database + 'static,
        keldstone_sqlx::Database<DB>: Send + Sync,
    {
        self.service()
    }
}

#[cfg(feature = "seaorm")]
impl<C> AppContext<C> {
    /// Add an optional SeaORM database connection.
    pub fn with_seaorm(self, database: keldstone_seaorm::SeaOrmDatabase) -> Self {
        Self {
            config: self.config,
            services: self.services.with(database),
        }
    }

    /// Borrow the configured SeaORM database connection.
    pub fn seaorm(&self) -> Option<&keldstone_seaorm::SeaOrmDatabase> {
        self.service()
    }
}

#[cfg(feature = "jobs")]
impl<C> AppContextBuilder<C> {
    /// Add an in-memory job client.
    pub fn with_memory_jobs(self) -> Self {
        self.with_service(keldstone_jobs::JobClient::memory())
    }
}

#[cfg(feature = "mail")]
impl<C> AppContextBuilder<C> {
    /// Add a memory mailer.
    pub fn with_memory_mail(self) -> Self {
        self.with_service(keldstone_mail::Mailer::new(
            keldstone_mail::MemoryTransport::new(),
        ))
    }
}

#[cfg(feature = "storage")]
impl<C> AppContextBuilder<C> {
    /// Add in-memory object storage.
    pub fn with_memory_storage(self) -> Self {
        self.with_service(keldstone_storage::Storage::memory())
    }
}

#[cfg(feature = "config")]
impl<C> AppContext<C>
where
    C: serde::de::DeserializeOwned,
{
    /// Load configuration through `keldstone-config` and wrap it in a context.
    pub fn from_config_loader(
        loader: keldstone_config::ConfigLoader,
    ) -> Result<Self, keldstone_config::ConfigError> {
        Ok(Self::new(loader.load::<C>()?))
    }
}

/// A small helper to construct the common `AppContext` builder.
pub fn context<C>(config: C) -> AppContextBuilder<C> {
    AppContext::builder(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Config {
        name: String,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Marker(&'static str);

    #[test]
    fn services_are_typed_and_replaceable() {
        let config = Config {
            name: "service".to_owned(),
        };
        let context = AppContext::builder(config)
            .with_service(Marker("first"))
            .with_service(Marker("second"))
            .build();
        assert_eq!(context.config().name, "service");
        assert_eq!(context.service::<Marker>(), Some(&Marker("second")));
        assert!(context.require::<String>().is_err());
        assert_eq!(context.services().len(), 1);
    }
}
