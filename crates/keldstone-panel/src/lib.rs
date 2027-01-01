//! Optional embedded developer panel for Keldstone applications.
//!
//! Mount the panel after registering application routes:
//!
//! ```no_run
//! use keldstone::App;
//! use keldstone_panel::Panel;
//!
//! let mut app = App::new(());
//! Panel::new().mount(&mut app, "/_keldstone").unwrap();
//! ```
//!
//! The panel is a browser-only, same-origin interface. It exposes a route
//! catalog and schema metadata, lets a developer execute requests against the
//! real application routes, and serves embedded HTML/CSS/JavaScript assets. It
//! does not proxy requests, persist request data, or expose application state.
//!
//! # Optional observability views
//!
//! [`Panel::with_request_log`] installs a bounded in-memory middleware and adds
//! a metadata-only **Request log** view plus a **Request timeline** view. The
//! timeline is not a distributed trace store: it displays request summaries
//! (method, path without query, status, latency, timestamp, and request ID when
//! the application emits one), not spans or trace context.
//!
//! With the `metrics` Cargo feature, `Panel::with_metrics` attaches a
//! `keldstone::Metrics` handle and exposes `GET {base}/api/metrics` as
//! Prometheus text. The application must also call
//! `App::with_metrics(metrics.clone())` to collect metrics. Core records
//! low-cardinality route templates; the panel only reads the registry and
//! never adds request paths, query strings, headers, or bodies. The endpoint
//! follows the panel's loopback and [`Panel::authorize`] gates, and it is
//! absent (404) unless a registry is supplied.
//!
//! # Optional workbench views
//!
//! With the opt-in `webhooks`, `audit`, `flags`, and `migrations` Cargo
//! features, `Panel::with_webhooks`, `Panel::with_audit`,
//! `Panel::with_flag_store`, `Panel::with_flag_set`, and
//! `Panel::with_migration_status_provider` add read-only workbench views.
//! Each view is registered only when its provider handle is configured, and
//! every endpoint uses the same loopback and [`Panel::authorize`] gates as the
//! rest of the panel.
//!
//! Panel mutations are off by default. [`Panel::allow_mutations`] enables
//! webhook redelivery and temporary process-local flag overrides. Mutation
//! endpoints additionally require a per-mount CSRF token from
//! `GET {base}/api/meta.json` in the `x-keldstone-panel-csrf` header and a
//! same-origin `Origin` header. The panel never proxies application requests,
//! never exposes webhook signing secrets or delivery payloads, and never
//! applies migrations.

use std::fmt;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::Arc;

use keldstone::http::{HeaderName, HeaderValue, StatusCode, header};
use keldstone::{
    App, Extensions, IntoResponse, ProblemDetails, RawCtx, RawHandler, RawRequest, Redirect,
    RequestAuthority, Response, RouteError,
};

mod assets;
#[cfg(feature = "audit")]
mod audit;
#[cfg(feature = "flags")]
mod flags;
#[cfg(feature = "migrations")]
mod migrations;
#[cfg(any(feature = "webhooks", feature = "audit"))]
mod params;
mod runtime;
#[cfg(feature = "webhooks")]
mod webhooks;

use runtime::{RequestLog, RequestLogMiddleware};

/// Content-Security-Policy compatible with the embedded panel assets.
///
/// Applications that enable `SecurityHeaders` must configure this policy (or
/// an equivalent one) because the default `default-src 'none'` policy blocks the
/// panel's scripts and stylesheets.
pub const RECOMMENDED_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; \
connect-src 'self'; img-src 'self' data:; font-src 'self'; base-uri 'none'; \
frame-ancestors 'none'; form-action 'none'";

const PANEL_API_VERSION: u32 = 1;
const CONTENT_SECURITY_POLICY: &str = "content-security-policy";
const X_CONTENT_TYPE_OPTIONS: &str = "x-content-type-options";

/// Request header carrying the per-mount panel CSRF token for mutations.
pub const PANEL_CSRF_HEADER: &str = "x-keldstone-panel-csrf";

/// Upper bound for mutation payloads handled by the panel.
#[cfg(any(feature = "webhooks", feature = "flags"))]
const MAX_MUTATION_BODY_BYTES: usize = 8 * 1024;

/// A request gate for panel endpoints.
pub type PanelAuthorizer = Arc<dyn Fn(&RawRequest, &Extensions) -> bool + Send + Sync + 'static>;

/// Future returned by a migration status provider.
#[cfg(feature = "migrations")]
pub type MigrationStatusFuture =
    Pin<Box<dyn Future<Output = Result<keldstone_sqlx::MigrationReport, String>> + Send + 'static>>;

/// Async provider that inspects migrations without applying them.
#[cfg(feature = "migrations")]
pub type MigrationStatusProvider = Arc<dyn Fn() -> MigrationStatusFuture + Send + Sync + 'static>;

/// A developer panel configuration.
#[derive(Clone, Default)]
pub struct Panel {
    allow_remote: bool,
    allowed_hosts: Vec<String>,
    allow_mutations: bool,
    authorizer: Option<PanelAuthorizer>,
    request_log: Option<Arc<RequestLog>>,
    #[cfg(feature = "metrics")]
    metrics: Option<keldstone::Metrics>,
    #[cfg(feature = "jobs")]
    job_client: Option<keldstone_jobs::JobClient>,
    #[cfg(feature = "mail")]
    mail_activity: Option<keldstone_mail::MailActivity>,
    #[cfg(feature = "webhooks")]
    webhooks: Option<keldstone_webhooks::WebhookDispatcher>,
    #[cfg(feature = "audit")]
    audit: Option<keldstone_audit::AuditLog>,
    #[cfg(feature = "flags")]
    flag_store: Option<keldstone_flags::FlagStore>,
    #[cfg(feature = "flags")]
    flag_set: Option<keldstone_flags::FlagSet>,
    #[cfg(feature = "migrations")]
    migration_provider: Option<MigrationStatusProvider>,
}

impl fmt::Debug for Panel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(feature = "metrics")]
        let metrics = self.metrics.is_some();
        #[cfg(not(feature = "metrics"))]
        let metrics = false;
        formatter
            .debug_struct("Panel")
            .field("allow_remote", &self.allow_remote)
            .field("allowed_hosts", &self.allowed_hosts.len())
            .field("allow_mutations", &self.allow_mutations)
            .field("authorizer", &self.authorizer.is_some())
            .field("request_log", &self.request_log.is_some())
            .field("metrics", &metrics)
            .finish()
    }
}

impl Panel {
    /// Create a loopback-only developer panel.
    pub fn new() -> Self {
        Self::default()
    }

    /// Allow requests from non-loopback peers.
    ///
    /// This is an explicit opt-in. Applications exposed beyond local
    /// development should also configure [`Panel::authorize`] or protect the
    /// panel path with application middleware.
    pub fn allow_remote(mut self) -> Self {
        self.allow_remote = true;
        self
    }

    /// Restrict the effective request authority accepted by the panel.
    ///
    /// Loopback panels accept only loopback host names (`localhost` or a
    /// loopback IP literal) and reject other Host headers to mitigate DNS
    /// rebinding. When remote access is enabled, this list can pin the
    /// expected public host names; it is empty by default for compatibility
    /// with explicitly remote deployments, which should still provide an
    /// authorizer.
    ///
    /// The gate uses the effective request authority: the HTTP/2 or HTTP/3
    /// `:authority` value, an HTTP/1 absolute-form target authority, or the
    /// validated `Host` header for origin-form requests.
    pub fn allowed_hosts<I, S>(mut self, hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_hosts = hosts.into_iter().map(Into::into).collect();
        self
    }

    /// Require a request to pass an application-supplied authorization check.
    ///
    /// The check runs for every panel endpoint after the loopback policy and
    /// receives the raw request and middleware extensions. It can inspect
    /// headers/cookies/extensions and may capture cloned application state.
    pub fn authorize<F>(mut self, authorizer: F) -> Self
    where
        F: Fn(&RawRequest, &Extensions) -> bool + Send + Sync + 'static,
    {
        self.authorizer = Some(Arc::new(authorizer));
        self
    }

    /// Enable a bounded metadata-only request log.
    pub fn with_request_log(mut self, capacity: usize) -> Self {
        self.request_log = Some(Arc::new(RequestLog::new(capacity)));
        self
    }

    /// Add a read-only Prometheus metrics view backed by a core metrics
    /// registry.
    ///
    /// This method requires the `metrics` Cargo feature, which also enables
    /// `keldstone/metrics`. The same registry handle must be installed on the
    /// application with `App::with_metrics(metrics.clone())`; the panel only
    /// reads it and does not collect metrics by itself.
    ///
    /// Mounting with a registry registers `GET {base}/api/metrics`, returning
    /// the core Prometheus text exposition with `text/plain; version=0.0.4`.
    /// The endpoint uses the panel's loopback policy and [`Panel::authorize`]
    /// gate. Core records low-cardinality route templates and method/status
    /// labels; the panel does not add concrete paths, query strings, headers,
    /// request IDs, or bodies. Treat the registry as trusted input because
    /// route templates and application-defined labels remain visible.
    ///
    /// Without this method the panel still mounts and the UI shows a clear
    /// empty state for the metrics view.
    ///
    /// ```no_run
    /// # #[cfg(feature = "metrics")]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use keldstone::App;
    /// use keldstone_panel::Panel;
    ///
    /// let metrics = keldstone::Metrics::new();
    /// let mut app = App::new(()).with_metrics(metrics.clone());
    /// Panel::new()
    ///     .with_request_log(256)
    ///     .with_metrics(metrics)
    ///     .mount(&mut app, "/_keldstone")?;
    /// # Ok(())
    /// # }
    /// # #[cfg(not(feature = "metrics"))]
    /// # fn main() {}
    /// ```
    #[cfg(feature = "metrics")]
    pub fn with_metrics(mut self, metrics: keldstone::Metrics) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Add a read-only jobs view.
    #[cfg(feature = "jobs")]
    pub fn with_job_client(mut self, client: keldstone_jobs::JobClient) -> Self {
        self.job_client = Some(client);
        self
    }

    /// Add a read-only mail activity view.
    #[cfg(feature = "mail")]
    pub fn with_mail_activity(mut self, activity: keldstone_mail::MailActivity) -> Self {
        self.mail_activity = Some(activity);
        self
    }

    /// Enable opt-in panel mutations.
    ///
    /// Mutations are off by default. When enabled, the panel registers
    /// redelivery and temporary flag override endpoints only for configured
    /// providers, and exposes a per-mount CSRF token in
    /// `GET {base}/api/meta.json`. Mutation requests must carry that token in
    /// the [`PANEL_CSRF_HEADER`] header and a same-origin `Origin` header.
    /// Loopback policy and [`Panel::authorize`] still apply to every request.
    pub fn allow_mutations(mut self) -> Self {
        self.allow_mutations = true;
        self
    }

    /// Add a read-only webhook endpoints/deliveries view.
    ///
    /// With [`Panel::allow_mutations`], the panel also exposes
    /// `POST {base}/api/webhooks/deliveries/{id}/redeliver.json`. Redelivery
    /// delegates to the dispatcher, so it keeps the normal requirement that
    /// only dead-lettered deliveries are eligible and uses the endpoint's
    /// current URL and signing keys under the configured URL policy. The panel
    /// never returns delivery payloads, endpoint URLs, or signing secrets.
    #[cfg(feature = "webhooks")]
    pub fn with_webhooks(mut self, dispatcher: keldstone_webhooks::WebhookDispatcher) -> Self {
        self.webhooks = Some(dispatcher);
        self
    }

    /// Add a read-only audit event view.
    ///
    /// The endpoint applies the panel's bounded page limit and forwards the
    /// safe [`keldstone_audit::AuditQuery`] filters. Audit metadata is
    /// application-supplied; treat the view as trusted-administrator data.
    #[cfg(feature = "audit")]
    pub fn with_audit(mut self, log: keldstone_audit::AuditLog) -> Self {
        self.audit = Some(log);
        self
    }

    /// Add a read-only runtime flag view and opt-in process-local overrides.
    ///
    /// The view lists flag names with default/rollout metadata and allow/deny
    /// counts, but never exposes subject lists. With
    /// [`Panel::allow_mutations`], the panel can apply temporary overrides with
    /// `FlagStore::replace` semantics by changing only a rule's default value.
    /// A later reload or restart may restore the configured source, and the
    /// panel never writes to the source file.
    #[cfg(feature = "flags")]
    pub fn with_flag_store(mut self, store: keldstone_flags::FlagStore) -> Self {
        self.flag_store = Some(store);
        self
    }

    /// Add a read-only static flag set view.
    ///
    /// This is convenience support for applications that only load a
    /// [`keldstone_flags::FlagSet`]. It is always read-only; use
    /// [`Panel::with_flag_store`] for runtime overrides. When both a flag store
    /// and a flag set are configured, the flag store is shown.
    #[cfg(feature = "flags")]
    pub fn with_flag_set(mut self, flags: keldstone_flags::FlagSet) -> Self {
        self.flag_set = Some(flags);
        self
    }

    /// Add a read-only migration status view backed by an application provider.
    ///
    /// The provider returns a `keldstone_sqlx::MigrationReport`; the panel only
    /// renders it. It never chooses a database, resolves a migration directory,
    /// creates a migration table, or applies migrations. Provider errors are
    /// replaced with a generic safe error and are not echoed to the browser.
    #[cfg(feature = "migrations")]
    pub fn with_migration_status_provider<F, Fut>(mut self, provider: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<keldstone_sqlx::MigrationReport, String>> + Send + 'static,
    {
        self.migration_provider = Some(Arc::new(move || Box::pin(provider())));
        self
    }

    /// Capture the current application catalog/exports and mount panel routes.
    ///
    /// Mount the panel after registering the application routes that should
    /// appear in the catalog. The panel intentionally uses a point-in-time
    /// snapshot and excludes its own endpoints from that snapshot.
    pub fn mount<S>(self, app: &mut App<S>, path: &str) -> Result<(), PanelMountError>
    where
        S: Send + Sync + 'static,
    {
        let base_path = normalize_mount_path(path)?;
        let catalog_json = app
            .route_catalog_json()
            .map_err(|error| PanelMountError::Snapshot(error.to_string()))?;
        let manifest_v5 = app
            .contract_manifest_v5_json()
            .map_err(|error| error.to_string());
        let openapi = openapi_snapshot(app);
        let request_log = self.request_log.clone();
        #[cfg(feature = "metrics")]
        let metrics = self.metrics.clone();
        #[cfg(feature = "jobs")]
        let job_client = self.job_client.clone();
        #[cfg(feature = "mail")]
        let mail_activity = self.mail_activity.clone();
        #[cfg(feature = "webhooks")]
        let webhooks = self.webhooks.clone();
        #[cfg(feature = "audit")]
        let audit = self.audit.clone();
        #[cfg(feature = "flags")]
        let flag_store = self.flag_store.clone();
        #[cfg(feature = "flags")]
        let flag_set = self.flag_set.clone();
        #[cfg(feature = "migrations")]
        let migration_provider = self.migration_provider.clone();
        let csrf_token = self
            .allow_mutations
            .then(|| uuid::Uuid::new_v4().simple().to_string());
        let state = Arc::new(PanelState {
            base_path: base_path.clone(),
            catalog_json,
            manifest_v5,
            openapi,
            allow_remote: self.allow_remote,
            allowed_hosts: self.allowed_hosts,
            allow_mutations: self.allow_mutations,
            csrf_token,
            authorizer: self.authorizer,
            request_log: request_log.clone(),
            #[cfg(feature = "metrics")]
            metrics,
            #[cfg(feature = "jobs")]
            job_client,
            #[cfg(feature = "mail")]
            mail_activity,
            #[cfg(feature = "webhooks")]
            webhooks,
            #[cfg(feature = "audit")]
            audit,
            #[cfg(feature = "flags")]
            flag_store,
            #[cfg(feature = "flags")]
            flag_set,
            #[cfg(feature = "flags")]
            flag_overrides: flags::FlagOverrides::default(),
            #[cfg(feature = "migrations")]
            migration_provider,
        });
        if let Some(log) = request_log {
            app.push_middleware(RequestLogMiddleware::new(log, base_path.clone()));
        }

        app.get(&base_path)
            .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Redirect))?;
        app.get(&format!("{base_path}/"))
            .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Index))?;
        app.get(&format!("{base_path}/assets/{{*path}}"))
            .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Asset))?;
        app.get(&format!("{base_path}/api/meta.json"))
            .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Meta))?;
        app.get(&format!("{base_path}/api/catalog.json"))
            .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Catalog))?;
        app.get(&format!("{base_path}/api/manifest-v5.json"))
            .handle_raw(PanelRoute::<S>::new(
                Arc::clone(&state),
                Endpoint::ManifestV5,
            ))?;
        app.get(&format!("{base_path}/api/openapi.json"))
            .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::OpenApi))?;
        app.get(&format!("{base_path}/api/requests.json"))
            .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Requests))?;
        #[cfg(feature = "metrics")]
        if state.metrics.is_some() {
            app.get(&format!("{base_path}/api/metrics"))
                .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Metrics))?;
        }
        #[cfg(feature = "jobs")]
        if state.job_client.is_some() {
            app.get(&format!("{base_path}/api/jobs.json"))
                .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Jobs))?;
        }
        #[cfg(feature = "mail")]
        if state.mail_activity.is_some() {
            app.get(&format!("{base_path}/api/mail.json"))
                .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Mail))?;
        }
        #[cfg(feature = "webhooks")]
        if state.webhooks.is_some() {
            app.get(&format!("{base_path}/api/webhooks/endpoints.json"))
                .handle_raw(PanelRoute::<S>::new(
                    Arc::clone(&state),
                    Endpoint::WebhookEndpoints,
                ))?;
            app.get(&format!("{base_path}/api/webhooks/deliveries.json"))
                .handle_raw(PanelRoute::<S>::new(
                    Arc::clone(&state),
                    Endpoint::WebhookDeliveries,
                ))?;
            if state.allow_mutations {
                app.post(&format!(
                    "{base_path}/api/webhooks/deliveries/{{id}}/redeliver.json"
                ))
                .handle_raw(PanelRoute::<S>::new(
                    Arc::clone(&state),
                    Endpoint::WebhookRedeliver,
                ))?;
            }
        }
        #[cfg(feature = "audit")]
        if state.audit.is_some() {
            app.get(&format!("{base_path}/api/audit.json"))
                .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Audit))?;
        }
        #[cfg(feature = "flags")]
        if state.flag_store.is_some() || state.flag_set.is_some() {
            app.get(&format!("{base_path}/api/flags.json"))
                .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Flags))?;
            if state.allow_mutations && state.flag_store.is_some() {
                app.post(&format!("{base_path}/api/flags/override.json"))
                    .handle_raw(PanelRoute::<S>::new(
                        Arc::clone(&state),
                        Endpoint::FlagOverride,
                    ))?;
            }
        }
        #[cfg(feature = "migrations")]
        if state.migration_provider.is_some() {
            app.get(&format!("{base_path}/api/migrations.json"))
                .handle_raw(PanelRoute::<S>::new(
                    Arc::clone(&state),
                    Endpoint::Migrations,
                ))?;
        }
        Ok(())
    }
}

fn openapi_snapshot<S: Send + Sync + 'static>(app: &App<S>) -> Option<Result<String, String>> {
    #[cfg(feature = "openapi")]
    {
        Some(app.openapi_json().map_err(|error| error.to_string()))
    }
    #[cfg(not(feature = "openapi"))]
    {
        let _ = app;
        None
    }
}

/// A panel mount failure.
#[derive(Debug)]
pub enum PanelMountError {
    /// The mount path is empty, the root, or contains unsupported segments.
    InvalidPath(String),
    /// The catalog snapshot could not be serialized.
    Snapshot(String),
    /// A panel endpoint conflicted with an existing route.
    Route(RouteError),
}

impl fmt::Display for PanelMountError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(reason) => write!(formatter, "invalid panel mount path: {reason}"),
            Self::Snapshot(message) => write!(formatter, "panel snapshot failed: {message}"),
            Self::Route(error) => write!(formatter, "panel route registration failed: {error}"),
        }
    }
}

impl std::error::Error for PanelMountError {}

impl From<RouteError> for PanelMountError {
    fn from(error: RouteError) -> Self {
        Self::Route(error)
    }
}

fn normalize_mount_path(path: &str) -> Result<String, PanelMountError> {
    let trimmed = path.trim_end_matches('/');
    if !trimmed.starts_with('/') {
        return Err(PanelMountError::InvalidPath(
            "mount path must start with `/`".to_owned(),
        ));
    }
    if trimmed == "/" || trimmed.is_empty() {
        return Err(PanelMountError::InvalidPath(
            "mount path must name a dedicated non-root path".to_owned(),
        ));
    }
    for segment in trimmed[1..].split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || !segment.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | '~')
            })
        {
            return Err(PanelMountError::InvalidPath(format!(
                "unsupported path segment `{segment}`"
            )));
        }
    }
    Ok(trimmed.to_owned())
}

#[derive(Debug, Clone, Copy)]
enum Endpoint {
    Redirect,
    Index,
    Asset,
    Meta,
    Catalog,
    ManifestV5,
    OpenApi,
    Requests,
    #[cfg(feature = "metrics")]
    Metrics,
    #[cfg(feature = "jobs")]
    Jobs,
    #[cfg(feature = "mail")]
    Mail,
    #[cfg(feature = "webhooks")]
    WebhookEndpoints,
    #[cfg(feature = "webhooks")]
    WebhookDeliveries,
    #[cfg(feature = "webhooks")]
    WebhookRedeliver,
    #[cfg(feature = "audit")]
    Audit,
    #[cfg(feature = "flags")]
    Flags,
    #[cfg(feature = "flags")]
    FlagOverride,
    #[cfg(feature = "migrations")]
    Migrations,
}

struct PanelState {
    base_path: String,
    catalog_json: String,
    manifest_v5: Result<String, String>,
    openapi: Option<Result<String, String>>,
    allow_remote: bool,
    allowed_hosts: Vec<String>,
    allow_mutations: bool,
    csrf_token: Option<String>,
    authorizer: Option<PanelAuthorizer>,
    request_log: Option<Arc<RequestLog>>,
    #[cfg(feature = "metrics")]
    metrics: Option<keldstone::Metrics>,
    #[cfg(feature = "jobs")]
    job_client: Option<keldstone_jobs::JobClient>,
    #[cfg(feature = "mail")]
    mail_activity: Option<keldstone_mail::MailActivity>,
    #[cfg(feature = "webhooks")]
    webhooks: Option<keldstone_webhooks::WebhookDispatcher>,
    #[cfg(feature = "audit")]
    audit: Option<keldstone_audit::AuditLog>,
    #[cfg(feature = "flags")]
    flag_store: Option<keldstone_flags::FlagStore>,
    #[cfg(feature = "flags")]
    flag_set: Option<keldstone_flags::FlagSet>,
    #[cfg(feature = "flags")]
    flag_overrides: flags::FlagOverrides,
    #[cfg(feature = "migrations")]
    migration_provider: Option<MigrationStatusProvider>,
}

impl PanelState {
    fn allows(&self, request: &RawRequest, extensions: &Extensions) -> bool {
        let loopback = request
            .peer_addr
            .is_some_and(|address| address.ip().to_canonical().is_loopback());
        if !self.allow_remote && !loopback {
            return false;
        }
        if !self.allow_remote {
            let Some(host) = request_host(request, extensions) else {
                return false;
            };
            if !is_loopback_host(&host) {
                return false;
            }
        } else if !self.allowed_hosts.is_empty() {
            let Some(host) = request_host(request, extensions) else {
                return false;
            };
            if !self
                .allowed_hosts
                .iter()
                .any(|allowed| normalized_host(allowed) == host)
            {
                return false;
            }
        }
        self.authorizer
            .as_ref()
            .is_none_or(|authorizer| authorizer(request, extensions))
    }

    /// Gate every state-changing panel endpoint.
    ///
    /// The panel-level loopback and authorizer checks already ran. Mutations
    /// additionally require an explicit opt-in, a same-origin browser request,
    /// and the per-mount CSRF token.
    #[cfg(any(feature = "webhooks", feature = "flags"))]
    #[allow(clippy::result_large_err)]
    fn mutation_gate(&self, request: &RawRequest, extensions: &Extensions) -> Result<(), Response> {
        if !self.allow_mutations {
            return Err(error_response(
                StatusCode::FORBIDDEN,
                "mutations_disabled",
                "panel mutations are disabled",
            ));
        }
        if !same_origin(request, extensions) {
            return Err(error_response(
                StatusCode::FORBIDDEN,
                "origin_rejected",
                "mutation requests must be same-origin",
            ));
        }
        let Some(expected) = self.csrf_token.as_deref() else {
            return Err(error_response(
                StatusCode::FORBIDDEN,
                "csrf_rejected",
                "missing or invalid CSRF token",
            ));
        };
        let provided = request
            .headers
            .get(PANEL_CSRF_HEADER)
            .and_then(|value| value.to_str().ok());
        if !provided.is_some_and(|token| constant_time_eq(token, expected)) {
            return Err(error_response(
                StatusCode::FORBIDDEN,
                "csrf_rejected",
                "missing or invalid CSRF token",
            ));
        }
        Ok(())
    }

    async fn respond(
        &self,
        endpoint: Endpoint,
        request: &RawRequest,
        extensions: &Extensions,
    ) -> Response {
        let mut response = if self.allows(request, extensions) {
            self.dispatch(endpoint, request, extensions).await
        } else {
            problem_response(StatusCode::FORBIDDEN, "panel access denied")
        };
        apply_common_headers(&mut response);
        response
    }

    async fn dispatch(
        &self,
        endpoint: Endpoint,
        request: &RawRequest,
        extensions: &Extensions,
    ) -> Response {
        let _ = extensions;
        match endpoint {
            Endpoint::Redirect => {
                Redirect::permanent(format!("{}/", self.base_path)).into_response()
            }
            Endpoint::Index => match assets::lookup("index.html") {
                Some(asset) => asset_response(asset),
                None => problem_response(StatusCode::NOT_FOUND, "panel asset not found"),
            },
            Endpoint::Asset => {
                let Some(path) = request.path_param("path") else {
                    return problem_response(StatusCode::NOT_FOUND, "panel asset not found");
                };
                match assets::lookup(path) {
                    Some(asset) => asset_response(asset),
                    None => problem_response(StatusCode::NOT_FOUND, "panel asset not found"),
                }
            }
            Endpoint::Meta => json_response(StatusCode::OK, self.meta_json(), None),
            Endpoint::Catalog => json_response(StatusCode::OK, self.catalog_json.clone(), None),
            Endpoint::ManifestV5 => export_response(
                &self.manifest_v5,
                "manifest-v5.json",
                "manifest export failed",
            ),
            Endpoint::OpenApi => match &self.openapi {
                Some(result) => export_response(result, "openapi.json", "OpenAPI export failed"),
                None => problem_response(
                    StatusCode::NOT_FOUND,
                    "OpenAPI export is not enabled for this panel",
                ),
            },
            Endpoint::Requests => runtime::requests_response(self.request_log.as_deref()),
            #[cfg(feature = "metrics")]
            Endpoint::Metrics => self.metrics_response(),
            #[cfg(feature = "jobs")]
            Endpoint::Jobs => self.jobs_response().await,
            #[cfg(feature = "mail")]
            Endpoint::Mail => self.mail_response(),
            #[cfg(feature = "webhooks")]
            Endpoint::WebhookEndpoints => self.webhooks_endpoints_response(request).await,
            #[cfg(feature = "webhooks")]
            Endpoint::WebhookDeliveries => self.webhooks_deliveries_response(request).await,
            #[cfg(feature = "webhooks")]
            Endpoint::WebhookRedeliver => {
                self.webhooks_redeliver_response(request, extensions).await
            }
            #[cfg(feature = "audit")]
            Endpoint::Audit => self.audit_response(request).await,
            #[cfg(feature = "flags")]
            Endpoint::Flags => self.flags_response(),
            #[cfg(feature = "flags")]
            Endpoint::FlagOverride => self.flag_override_response(request, extensions),
            #[cfg(feature = "migrations")]
            Endpoint::Migrations => self.migrations_response(request).await,
        }
    }

    fn meta_json(&self) -> String {
        let manifest = availability(&self.manifest_v5);
        let openapi = match &self.openapi {
            Some(result) => availability(result),
            None => serde_json::json!({
                "available": false,
                "error": "the keldstone-panel openapi feature is disabled"
            }),
        };
        let jobs = {
            #[cfg(feature = "jobs")]
            {
                self.job_client.is_some()
            }
            #[cfg(not(feature = "jobs"))]
            {
                false
            }
        };
        let mail = {
            #[cfg(feature = "mail")]
            {
                self.mail_activity.is_some()
            }
            #[cfg(not(feature = "mail"))]
            {
                false
            }
        };
        let metrics = {
            #[cfg(feature = "metrics")]
            {
                serde_json::json!({
                    "supported": true,
                    "configured": self.metrics.is_some(),
                })
            }
            #[cfg(not(feature = "metrics"))]
            {
                serde_json::json!({
                    "supported": false,
                    "configured": false,
                })
            }
        };
        let webhooks = {
            #[cfg(feature = "webhooks")]
            {
                let configured = self.webhooks.is_some();
                serde_json::json!({
                    "supported": true,
                    "configured": configured,
                    "mutable": self.allow_mutations && configured,
                })
            }
            #[cfg(not(feature = "webhooks"))]
            {
                feature_status(false, false)
            }
        };
        let audit = {
            #[cfg(feature = "audit")]
            {
                feature_status(true, self.audit.is_some())
            }
            #[cfg(not(feature = "audit"))]
            {
                feature_status(false, false)
            }
        };
        let flags = {
            #[cfg(feature = "flags")]
            {
                let configured = self.flag_store.is_some() || self.flag_set.is_some();
                let mutable = self.allow_mutations && self.flag_store.is_some();
                serde_json::json!({
                    "supported": true,
                    "configured": configured,
                    "mutable": mutable,
                    "processLocal": true,
                    "temporaryOverrides": true,
                })
            }
            #[cfg(not(feature = "flags"))]
            {
                feature_status(false, false)
            }
        };
        let migrations = {
            #[cfg(feature = "migrations")]
            {
                feature_status(true, self.migration_provider.is_some())
            }
            #[cfg(not(feature = "migrations"))]
            {
                feature_status(false, false)
            }
        };
        let mutations = {
            let mut object = serde_json::Map::new();
            object.insert(
                "enabled".to_owned(),
                serde_json::Value::Bool(self.allow_mutations),
            );
            object.insert(
                "csrfHeader".to_owned(),
                serde_json::Value::String(PANEL_CSRF_HEADER.to_owned()),
            );
            if let Some(token) = &self.csrf_token {
                object.insert(
                    "csrfToken".to_owned(),
                    serde_json::Value::String(token.clone()),
                );
            }
            serde_json::Value::Object(object)
        };
        serde_json::json!({
            "apiVersion": PANEL_API_VERSION,
            "panelVersion": env!("CARGO_PKG_VERSION"),
            "basePath": self.base_path,
            "exports": {
                "manifestV5": manifest,
                "openapi": openapi
            },
            "features": {
                "requestLog": self.request_log.is_some(),
                "jobs": jobs,
                "mail": mail,
                "metrics": metrics,
                "webhooks": webhooks,
                "audit": audit,
                "flags": flags,
                "migrations": migrations,
                "mutations": mutations
            }
        })
        .to_string()
    }

    #[cfg(feature = "metrics")]
    fn metrics_response(&self) -> Response {
        let Some(metrics) = &self.metrics else {
            return problem_response(StatusCode::NOT_FOUND, "metrics view is not configured");
        };
        let mut response = Response::new(StatusCode::OK, metrics.render_prometheus().into_bytes());
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
        );
        response
    }

    #[cfg(feature = "mail")]
    fn mail_response(&self) -> Response {
        let Some(activity) = &self.mail_activity else {
            return problem_response(StatusCode::NOT_FOUND, "mail view is not configured");
        };
        json_response(
            StatusCode::OK,
            serde_json::json!({
                "enabled": true,
                "capacity": activity.capacity(),
                "messages": activity.entries().into_iter().map(|mail| serde_json::json!({
                    "subject": mail.subject,
                    "toCount": mail.to_count,
                    "ccCount": mail.cc_count,
                    "bccCount": mail.bcc_count,
                    "attachmentCount": mail.attachment_count,
                    "hasHtml": mail.has_html,
                    "delivered": mail.delivered,
                    "timestamp": mail.timestamp,
                })).collect::<Vec<_>>(),
            })
            .to_string(),
            None,
        )
    }

    #[cfg(feature = "jobs")]
    async fn jobs_response(&self) -> Response {
        let Some(client) = &self.job_client else {
            return problem_response(StatusCode::NOT_FOUND, "jobs view is not configured");
        };
        let filter = keldstone_jobs::JobFilter {
            limit: Some(100),
            ..Default::default()
        };
        match client.list(filter).await {
            Ok(jobs) => json_response(
                StatusCode::OK,
                serde_json::json!({
                    "enabled": true,
                    "jobs": jobs.iter().map(|job| {
                        let timestamp = |time: std::time::SystemTime| {
                            time.duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs()
                        };
                        serde_json::json!({
                            "id": job.id.to_string(),
                            "name": job.name,
                            "queue": job.queue,
                            "status": job.status.as_str(),
                            "priority": job.priority,
                            "attempts": job.attempts,
                            "maxAttempts": job.max_attempts,
                            "createdAt": timestamp(job.created_at),
                            "runAt": timestamp(job.run_at),
                            "finishedAt": job.finished_at.map(timestamp),
                        })
                    }).collect::<Vec<_>>(),
                })
                .to_string(),
                None,
            ),
            Err(_) => problem_response(StatusCode::INTERNAL_SERVER_ERROR, "could not list jobs"),
        }
    }
}

fn availability(result: &Result<String, String>) -> serde_json::Value {
    match result {
        Ok(_) => serde_json::json!({ "available": true }),
        Err(error) => serde_json::json!({ "available": false, "error": error }),
    }
}

fn feature_status(supported: bool, configured: bool) -> serde_json::Value {
    serde_json::json!({
        "supported": supported,
        "configured": configured,
    })
}

fn request_host(request: &RawRequest, extensions: &Extensions) -> Option<String> {
    let raw = match extensions.get::<RequestAuthority>() {
        Some(authority) => authority.0.trim(),
        None => request.headers.get("host")?.to_str().ok()?.trim(),
    };
    if raw.is_empty() || raw.contains(['/', '?', '#', '@']) {
        return None;
    }
    let authority = raw.parse::<keldstone::http::uri::Authority>().ok()?;
    Some(normalized_host(authority.host()))
}

fn normalized_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.to_canonical().is_loopback())
}

#[cfg(any(feature = "webhooks", feature = "flags"))]
fn header_str<'a>(request: &'a RawRequest, name: &'static str) -> Option<&'a str> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
}

#[cfg(any(feature = "webhooks", feature = "flags"))]
fn same_origin(request: &RawRequest, extensions: &Extensions) -> bool {
    if let Some(site) = header_str(request, "sec-fetch-site")
        && !site.eq_ignore_ascii_case("same-origin")
    {
        return false;
    }
    let Some(origin) = header_str(request, "origin") else {
        return false;
    };
    let Some(host) = extensions
        .get::<RequestAuthority>()
        .map(|authority| authority.0.trim())
        .or_else(|| header_str(request, "host"))
    else {
        return false;
    };
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    let request_scheme = request.scheme.as_str();
    if !scheme.eq_ignore_ascii_case(request_scheme) {
        return false;
    }
    if authority.is_empty()
        || host.is_empty()
        || authority.contains(['/', '?', '#', '@'])
        || host.contains(['/', '?', '#', '@'])
    {
        return false;
    }
    strip_default_port(authority, request_scheme) == strip_default_port(host, request_scheme)
}

#[cfg(any(feature = "webhooks", feature = "flags"))]
fn strip_default_port(authority: &str, scheme: &str) -> String {
    let authority = authority.to_ascii_lowercase();
    let default_port = if scheme.eq_ignore_ascii_case("https") {
        ":443"
    } else {
        ":80"
    };
    authority
        .strip_suffix(default_port)
        .unwrap_or(&authority)
        .to_owned()
}

#[cfg(any(feature = "webhooks", feature = "flags"))]
fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0_u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

fn export_response(
    result: &Result<String, String>,
    filename: &'static str,
    failure_detail: &str,
) -> Response {
    match result {
        Ok(body) => json_response(
            StatusCode::OK,
            body.clone(),
            Some(match filename {
                "manifest-v5.json" => "attachment; filename=\"manifest-v5.json\"",
                _ => "attachment; filename=\"openapi.json\"",
            }),
        ),
        Err(error) => problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("{failure_detail}: {error}"),
        ),
    }
}

fn asset_response(asset: &assets::Asset) -> Response {
    let mut response = Response::new(StatusCode::OK, asset.body.as_bytes().to_vec());
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(asset.content_type),
    );
    response
}

fn json_response(
    status: StatusCode,
    body: String,
    content_disposition: Option<&'static str>,
) -> Response {
    let mut response = Response::new(status, body.into_bytes());
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if let Some(value) = content_disposition {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, HeaderValue::from_static(value));
    }
    response
}

fn problem_response(status: StatusCode, detail: &str) -> Response {
    ProblemDetails::new(status, status.canonical_reason().unwrap_or("Error"))
        .with_detail(detail.to_owned())
        .into_response()
}

#[cfg(any(
    feature = "webhooks",
    feature = "audit",
    feature = "flags",
    feature = "migrations"
))]
pub(crate) fn error_response(
    status: StatusCode,
    code: &'static str,
    message: &'static str,
) -> Response {
    json_response(
        status,
        serde_json::json!({
            "error": {
                "code": code,
                "message": message,
            }
        })
        .to_string(),
        None,
    )
}

fn apply_common_headers(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(
        HeaderName::from_static(CONTENT_SECURITY_POLICY),
        HeaderValue::from_static(RECOMMENDED_CSP),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        HeaderName::from_static(X_CONTENT_TYPE_OPTIONS),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

struct PanelRoute<S> {
    state: Arc<PanelState>,
    endpoint: Endpoint,
    _marker: PhantomData<fn() -> S>,
}

impl<S> PanelRoute<S> {
    fn new(state: Arc<PanelState>, endpoint: Endpoint) -> Self {
        Self {
            state,
            endpoint,
            _marker: PhantomData,
        }
    }
}

impl<S> RawHandler<S> for PanelRoute<S>
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send>>;

    fn call(&self, ctx: RawCtx<S>) -> Self::Future {
        let state = Arc::clone(&self.state);
        let endpoint = self.endpoint;
        Box::pin(async move {
            state
                .respond(endpoint, &ctx.request, ctx.extensions())
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_paths_are_normalized_and_restricted() {
        assert_eq!(normalize_mount_path("/_keldstone/").unwrap(), "/_keldstone");
        assert_eq!(
            normalize_mount_path("/dev/_keldstone").unwrap(),
            "/dev/_keldstone"
        );
        for invalid in [
            "",
            "/",
            "panel",
            "/panel//x",
            "/panel/{id}",
            "/panel/*x",
            "/panel/..",
        ] {
            assert!(normalize_mount_path(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn loopback_policy_denies_unknown_and_remote_peers() {
        let state = PanelState {
            base_path: "/_keldstone".to_owned(),
            catalog_json: "{}".to_owned(),
            manifest_v5: Ok("{}".to_owned()),
            openapi: None,
            allow_remote: false,
            allowed_hosts: Vec::new(),
            allow_mutations: false,
            csrf_token: None,
            authorizer: None,
            request_log: None,
            #[cfg(feature = "metrics")]
            metrics: None,
            #[cfg(feature = "jobs")]
            job_client: None,
            #[cfg(feature = "mail")]
            mail_activity: None,
            #[cfg(feature = "webhooks")]
            webhooks: None,
            #[cfg(feature = "audit")]
            audit: None,
            #[cfg(feature = "flags")]
            flag_store: None,
            #[cfg(feature = "flags")]
            flag_set: None,
            #[cfg(feature = "flags")]
            flag_overrides: flags::FlagOverrides::default(),
            #[cfg(feature = "migrations")]
            migration_provider: None,
        };
        let request = |peer_addr, host: &'static str| {
            let mut headers = keldstone::http::HeaderMap::new();
            headers.insert("host", keldstone::http::HeaderValue::from_static(host));
            RawRequest {
                method: keldstone::http::Method::GET,
                version: keldstone::Version::Http11,
                scheme: keldstone::Scheme::Http,
                target: "/_keldstone".to_owned(),
                path: "/_keldstone".to_owned(),
                query: None,
                headers,
                trailers: keldstone::http::HeaderMap::new(),
                protocol: None,
                body: Vec::new(),
                body_stream: None,
                peer_addr,
                path_params: Vec::new(),
            }
        };
        let extensions = Extensions::new();
        assert!(state.allows(
            &request(Some("127.0.0.1:1234".parse().unwrap()), "127.0.0.1:1234"),
            &extensions
        ));
        assert!(state.allows(
            &request(Some("[::1]:1234".parse().unwrap()), "[::1]:1234"),
            &extensions
        ));
        // Dual-stack listeners report loopback clients as IPv4-mapped IPv6
        // peers, and a Host header may carry the mapped literal as well.
        assert!(state.allows(
            &request(
                Some("[::ffff:127.0.0.1]:1234".parse().unwrap()),
                "[::ffff:127.0.0.1]:1234"
            ),
            &extensions
        ));
        assert!(state.allows(
            &request(
                Some("127.0.0.1:1234".parse().unwrap()),
                "[::ffff:127.0.0.1]:1234"
            ),
            &extensions
        ));
        assert!(!state.allows(
            &request(
                Some("[::ffff:203.0.113.2]:1234".parse().unwrap()),
                "127.0.0.1"
            ),
            &extensions
        ));
        assert!(!state.allows(
            &request(Some("203.0.113.2:1234".parse().unwrap()), "127.0.0.1"),
            &extensions
        ));
        assert!(!state.allows(&request(None, "127.0.0.1"), &extensions));
        // A loopback peer with a rebound Host must not pass the loopback gate.
        assert!(!state.allows(
            &request(Some("127.0.0.1:1234".parse().unwrap()), "evil.test:1234"),
            &extensions
        ));

        // The effective request authority takes precedence over Host. This is
        // the HTTP/1 absolute-form case and the H2/H3 authority fallback.
        let mut authority_extensions = Extensions::new();
        authority_extensions.insert(RequestAuthority("localhost:1234".to_owned()));
        assert!(state.allows(
            &request(Some("127.0.0.1:1234".parse().unwrap()), "evil.test:1234"),
            &authority_extensions
        ));
        let mut remote_authority = Extensions::new();
        remote_authority.insert(RequestAuthority("evil.test".to_owned()));
        assert!(!state.allows(
            &request(Some("127.0.0.1:1234".parse().unwrap()), "localhost:1234"),
            &remote_authority
        ));
    }

    #[test]
    fn authorizer_adds_a_second_gate() {
        let state = PanelState {
            base_path: "/_keldstone".to_owned(),
            catalog_json: "{}".to_owned(),
            manifest_v5: Ok("{}".to_owned()),
            openapi: None,
            allow_remote: true,
            allowed_hosts: Vec::new(),
            allow_mutations: false,
            csrf_token: None,
            authorizer: Some(Arc::new(|request, _extensions| {
                request
                    .headers
                    .get("x-panel-token")
                    .is_some_and(|value| value == "secret")
            })),
            request_log: None,
            #[cfg(feature = "metrics")]
            metrics: None,
            #[cfg(feature = "jobs")]
            job_client: None,
            #[cfg(feature = "mail")]
            mail_activity: None,
            #[cfg(feature = "webhooks")]
            webhooks: None,
            #[cfg(feature = "audit")]
            audit: None,
            #[cfg(feature = "flags")]
            flag_store: None,
            #[cfg(feature = "flags")]
            flag_set: None,
            #[cfg(feature = "flags")]
            flag_overrides: flags::FlagOverrides::default(),
            #[cfg(feature = "migrations")]
            migration_provider: None,
        };
        let mut request = RawRequest {
            method: keldstone::http::Method::GET,
            version: keldstone::Version::Http11,
            scheme: keldstone::Scheme::Http,
            target: "/_keldstone".to_owned(),
            path: "/_keldstone".to_owned(),
            query: None,
            headers: {
                let mut headers = keldstone::http::HeaderMap::new();
                headers.insert(
                    "host",
                    keldstone::http::HeaderValue::from_static("localhost"),
                );
                headers
            },
            trailers: keldstone::http::HeaderMap::new(),
            protocol: None,
            body: Vec::new(),
            body_stream: None,
            peer_addr: None,
            path_params: Vec::new(),
        };
        let extensions = Extensions::new();
        assert!(!state.allows(&request, &extensions));
        request.headers.insert(
            HeaderName::from_static("x-panel-token"),
            HeaderValue::from_static("secret"),
        );
        assert!(state.allows(&request, &extensions));
    }
}
