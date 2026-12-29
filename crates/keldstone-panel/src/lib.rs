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

use std::fmt;
#[cfg(feature = "jobs")]
use std::future::Future;
use std::future::{Ready, ready};
use std::marker::PhantomData;
#[cfg(feature = "jobs")]
use std::pin::Pin;
use std::sync::Arc;

use keldstone::http::{HeaderName, HeaderValue, StatusCode, header};
use keldstone::{
    App, Extensions, IntoResponse, ProblemDetails, RawCtx, RawHandler, RawRequest, Redirect,
    Response, RouteError,
};

mod assets;
mod runtime;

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

/// A request gate for panel endpoints.
pub type PanelAuthorizer = Arc<dyn Fn(&RawRequest, &Extensions) -> bool + Send + Sync + 'static>;

/// A developer panel configuration.
#[derive(Clone, Default)]
pub struct Panel {
    allow_remote: bool,
    authorizer: Option<PanelAuthorizer>,
    request_log: Option<Arc<RequestLog>>,
    #[cfg(feature = "metrics")]
    metrics: Option<keldstone::Metrics>,
    #[cfg(feature = "jobs")]
    job_client: Option<keldstone_jobs::JobClient>,
    #[cfg(feature = "mail")]
    mail_activity: Option<keldstone_mail::MailActivity>,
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
        let state = Arc::new(PanelState {
            base_path: base_path.clone(),
            catalog_json,
            manifest_v5,
            openapi,
            allow_remote: self.allow_remote,
            authorizer: self.authorizer,
            request_log: request_log.clone(),
            #[cfg(feature = "metrics")]
            metrics,
            #[cfg(feature = "jobs")]
            job_client,
            #[cfg(feature = "mail")]
            mail_activity,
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
                .handle_raw(JobsRoute::<S>::new(Arc::clone(&state)))?;
        }
        #[cfg(feature = "mail")]
        if state.mail_activity.is_some() {
            app.get(&format!("{base_path}/api/mail.json"))
                .handle_raw(PanelRoute::<S>::new(Arc::clone(&state), Endpoint::Mail))?;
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
    #[cfg(feature = "mail")]
    Mail,
}

struct PanelState {
    base_path: String,
    catalog_json: String,
    manifest_v5: Result<String, String>,
    openapi: Option<Result<String, String>>,
    allow_remote: bool,
    authorizer: Option<PanelAuthorizer>,
    request_log: Option<Arc<RequestLog>>,
    #[cfg(feature = "metrics")]
    metrics: Option<keldstone::Metrics>,
    #[cfg(feature = "jobs")]
    job_client: Option<keldstone_jobs::JobClient>,
    #[cfg(feature = "mail")]
    mail_activity: Option<keldstone_mail::MailActivity>,
}

impl PanelState {
    fn allows(&self, request: &RawRequest, extensions: &Extensions) -> bool {
        let loopback = request
            .peer_addr
            .is_some_and(|address| address.ip().is_loopback());
        if !self.allow_remote && !loopback {
            return false;
        }
        self.authorizer
            .as_ref()
            .is_none_or(|authorizer| authorizer(request, extensions))
    }

    fn respond(
        &self,
        endpoint: Endpoint,
        request: &RawRequest,
        extensions: &Extensions,
    ) -> Response {
        let mut response = if self.allows(request, extensions) {
            self.dispatch(endpoint, request)
        } else {
            problem_response(StatusCode::FORBIDDEN, "panel access denied")
        };
        apply_common_headers(&mut response);
        response
    }

    fn dispatch(&self, endpoint: Endpoint, request: &RawRequest) -> Response {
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
            #[cfg(feature = "mail")]
            Endpoint::Mail => self.mail_response(),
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
                "metrics": metrics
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
    type Future = Ready<Response>;

    fn call(&self, ctx: RawCtx<S>) -> Self::Future {
        ready(
            self.state
                .respond(self.endpoint, &ctx.request, ctx.extensions()),
        )
    }
}

#[cfg(feature = "jobs")]
struct JobsRoute<S> {
    state: Arc<PanelState>,
    _marker: PhantomData<fn() -> S>,
}

#[cfg(feature = "jobs")]
impl<S> JobsRoute<S> {
    fn new(state: Arc<PanelState>) -> Self {
        Self {
            state,
            _marker: PhantomData,
        }
    }
}

#[cfg(feature = "jobs")]
impl<S> RawHandler<S> for JobsRoute<S>
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send>>;

    fn call(&self, ctx: RawCtx<S>) -> Self::Future {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let mut response = if state.allows(&ctx.request, ctx.extensions()) {
                state.jobs_response().await
            } else {
                problem_response(StatusCode::FORBIDDEN, "panel access denied")
            };
            apply_common_headers(&mut response);
            response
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
            authorizer: None,
            request_log: None,
            #[cfg(feature = "metrics")]
            metrics: None,
            #[cfg(feature = "jobs")]
            job_client: None,
            #[cfg(feature = "mail")]
            mail_activity: None,
        };
        let request = |peer_addr| RawRequest {
            method: keldstone::http::Method::GET,
            version: keldstone::Version::Http11,
            scheme: keldstone::Scheme::Http,
            target: "/_keldstone".to_owned(),
            path: "/_keldstone".to_owned(),
            query: None,
            headers: keldstone::http::HeaderMap::new(),
            trailers: keldstone::http::HeaderMap::new(),
            protocol: None,
            body: Vec::new(),
            body_stream: None,
            peer_addr,
            path_params: Vec::new(),
        };
        let extensions = Extensions::new();
        assert!(state.allows(
            &request(Some("127.0.0.1:1234".parse().unwrap())),
            &extensions
        ));
        assert!(state.allows(&request(Some("[::1]:1234".parse().unwrap())), &extensions));
        assert!(!state.allows(
            &request(Some("203.0.113.2:1234".parse().unwrap())),
            &extensions
        ));
        assert!(!state.allows(&request(None), &extensions));
    }

    #[test]
    fn authorizer_adds_a_second_gate() {
        let state = PanelState {
            base_path: "/_keldstone".to_owned(),
            catalog_json: "{}".to_owned(),
            manifest_v5: Ok("{}".to_owned()),
            openapi: None,
            allow_remote: true,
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
        };
        let mut request = RawRequest {
            method: keldstone::http::Method::GET,
            version: keldstone::Version::Http11,
            scheme: keldstone::Scheme::Http,
            target: "/_keldstone".to_owned(),
            path: "/_keldstone".to_owned(),
            query: None,
            headers: keldstone::http::HeaderMap::new(),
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
