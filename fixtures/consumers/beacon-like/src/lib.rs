//! A small, self-contained multi-crate Keldstone consumer application.
//!
//! It exercises the core facade together with the stack, auth, organizations,
//! SQLx, jobs, webhooks, audit, flags, and developer-panel crates. The fixture
//! is built and tested by `scripts/test-consumers.sh` against unpacked
//! `cargo package` artifacts.

use std::sync::Arc;
use std::time::Duration;

use keldstone::cookies::{CookieManager, Key};
use keldstone::sessions::Sessions;
use keldstone::{
    App, Created, Ctx, Health, Idempotency, IdempotencyConfig, Input, Json, JsonSchema,
    OpenApiDocs, ProblemDetails, RateLimit, RequestIdConfig, SecurityHeaders,
};
use keldstone_audit::{AuditActor, AuditEvent, AuditLog, AuditOutcome, SqlxAuditSink};
use keldstone_auth_session::{AuthConfig, AuthLayer, AuthRouter, AuthService, LoginThrottleConfig};
use keldstone_auth_sqlx::{SqlxAuthStore, SqlxLoginLockoutStore};
use keldstone_clock::{Clock, SystemClock};
use keldstone_flags::{FlagHandle, FlagStore};
use keldstone_http_client::UrlPolicy;
use keldstone_jobs::{Job, JobClient};
use keldstone_orgs::{
    OrgRoleGuard, OrgRouter, OrgService, OrganizationContext, OrganizationContextLayer,
    SqlxOrgStore,
};
use keldstone_sqlx::{
    Database, PoolReadinessPolicy, SqlxIdempotencyStore, SqlxSessionStore, check_pool_readiness,
};
use keldstone_stack::AppContext;
use keldstone_webhook::WebhookVerifier;
use keldstone_webhooks::{
    NewWebhookEndpoint, SqlxWebhookStore, WebhookConfig, WebhookDispatcher, WebhookEvent,
};
use serde::{Deserialize, Serialize};
use sqlx::{Sqlite, SqlitePool};

const SESSION_KEY: [u8; 64] = [7; 64];
const INBOUND_SECRET: &str = "beacon-like-inbound-webhook-secret";

/// Stack context used by the fixture application.
pub type ConsumerContext = AppContext<()>;

/// Application-owned services shared by the fixture tests and application.
#[derive(Clone)]
pub struct AppServices {
    pub db: Database<Sqlite>,
    pub clock: Arc<dyn Clock>,
    pub audit: AuditLog,
    pub auth: Arc<AuthService<SqlxAuthStore<Sqlite>>>,
    pub orgs: Arc<OrgService<SqlxOrgStore<Sqlite>>>,
    pub jobs: JobClient,
    pub webhooks: WebhookDispatcher,
    pub metrics: keldstone::Metrics,
    pub flags: FlagHandle,
    pub flag_store: FlagStore,
    pub session_key: [u8; 64],
    pub inbound_secret: String,
}

/// A job enqueued when a tenant item is created.
#[derive(Debug, Serialize, Deserialize)]
pub struct ItemCreatedJob {
    pub item_id: String,
    pub org_id: String,
}

impl Job for ItemCreatedJob {
    const NAME: &'static str = "beacon-like.item_created";
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewItem {
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AlertBody {
    pub message: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Ack {
    pub ok: bool,
    pub detail: String,
}

#[derive(Input)]
pub struct CreateItemInput {
    #[input(body)]
    pub item: NewItem,
}

#[derive(Input)]
pub struct GetItemInput {
    #[input(path, min_len = 1, max_len = 64)]
    pub id: String,
}

#[derive(Input)]
pub struct IngestAlertInput {
    #[input(body)]
    pub alert: AlertBody,
}

/// Create the consumer schema, including the companion fixed-schema tables.
pub async fn init_schema(
    pool: &SqlitePool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    sqlx::query(keldstone_sqlx::CREATE_SESSIONS_TABLE_SQL)
        .execute(pool)
        .await?;
    keldstone_sqlx::setup_idempotency_sqlite(pool).await?;
    keldstone_auth_sqlx::setup_sqlite(pool).await?;
    keldstone_orgs::setup_sqlite(pool).await?;
    keldstone_audit::setup_audit_sqlite(pool).await?;
    keldstone_audit::setup_audit_indexes_sqlite(pool).await?;
    keldstone_jobs::setup_sqlite(pool).await?;
    keldstone_webhooks::setup_sqlite(pool).await?;
    keldstone_webhooks::setup_retention_indexes_sqlite(pool).await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS consumer_items (\
         id TEXT PRIMARY KEY NOT NULL, \
         org_id TEXT NOT NULL, \
         name TEXT NOT NULL, \
         tags TEXT NOT NULL)",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Build the application context and services against an application-owned
/// SQLite pool.
pub async fn build_context(
    pool: SqlitePool,
) -> Result<(ConsumerContext, AppServices), Box<dyn std::error::Error + Send + Sync>> {
    init_schema(&pool).await?;

    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let db = Database::new(pool.clone());
    let audit_sink = SqlxAuditSink::new(pool.clone());
    let audit = AuditLog::new(audit_sink.clone());

    let auth = Arc::new(
        AuthService::new(SqlxAuthStore::new(pool.clone()))
            .with_config(AuthConfig {
                public_url: "http://beacon-like.test".to_owned(),
                secure_cookies: false,
                ..AuthConfig::default()
            })
            .with_clock(Arc::clone(&clock))
            .with_audit(audit_sink.clone())
            .with_login_throttle(
                SqlxLoginLockoutStore::new(pool.clone()),
                LoginThrottleConfig::new(5, Duration::from_secs(900), Duration::from_secs(900)),
            ),
    );

    let orgs = Arc::new(
        OrgService::new(SqlxOrgStore::new(pool.clone()))
            .with_clock(Arc::clone(&clock))
            .with_audit(audit_sink),
    );

    let jobs = JobClient::sqlite_with_clock(pool.clone(), Arc::clone(&clock));

    let webhook_config = WebhookConfig::default()
        .url_policy(
            UrlPolicy::public_only()
                .allow_host("127.0.0.1")
                .allow_host("localhost"),
        )
        .max_attempts(3)
        .retry_backoff(Duration::from_millis(10))
        .request_timeout(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(5));
    let webhooks = WebhookDispatcher::new(
        SqlxWebhookStore::new(pool.clone()),
        jobs.clone(),
        webhook_config,
    )?
    .with_clock(Arc::clone(&clock));

    let flag_store = FlagStore::from_json(r#"{"item_tags":true,"inbound_alerts":true}"#)?;
    let flags = flag_store.handle();
    let metrics = keldstone::Metrics::new();

    let services = AppServices {
        db: db.clone(),
        clock,
        audit,
        auth,
        orgs,
        jobs: jobs.clone(),
        webhooks,
        metrics,
        flags,
        flag_store,
        session_key: SESSION_KEY,
        inbound_secret: INBOUND_SECRET.to_owned(),
    };

    let context = AppContext::builder(())
        .with_service(services.clone())
        .with_memory_storage()
        .build()
        .with_jobs(jobs)
        .with_database(db);

    Ok((context, services))
}

/// Build the fixture application with middleware, companion routers, domain
/// routes, and the developer panel.
pub fn build_app(
    context: ConsumerContext,
    services: &AppServices,
) -> Result<App<ConsumerContext>, Box<dyn std::error::Error + Send + Sync>> {
    let key = Key::from(&services.session_key);
    let session_store =
        SqlxSessionStore::new(services.db.clone()).with_clock(Arc::clone(&services.clock));
    let idempotency_store = Arc::new(
        SqlxIdempotencyStore::new(services.db.clone()).with_clock(Arc::clone(&services.clock)),
    );

    let security_headers =
        SecurityHeaders::new().content_security_policy(keldstone_panel::RECOMMENDED_CSP)?;
    let rate_limit =
        RateLimit::new(1000, Duration::from_secs(60)).with_clock(Arc::clone(&services.clock));

    let mut app = App::new(context)
        .with_request_id(RequestIdConfig::default())
        .with_metrics(services.metrics.clone())
        .layer(security_headers)
        .layer(rate_limit)
        .layer(CookieManager::new().with_signing_key(key.clone()))
        .layer(
            Sessions::new(session_store, key)
                .with_clock(Arc::clone(&services.clock))
                .cookie_name("consumer_session")
                .secure(false)
                .http_only(true),
        )
        .layer(AuthLayer::new(Arc::clone(&services.auth)));

    app.serve_liveness("/healthz")?;
    let ready_pool = services.db.pool().clone();
    let health = Health::new()
        .with_async_timeout(Duration::from_secs(2))
        .check_async("database", move || {
            let pool = ready_pool.clone();
            async move {
                check_pool_readiness(&pool, PoolReadinessPolicy::default())
                    .await
                    .is_ready()
            }
        });
    app.serve_readiness("/readyz", health)?;
    app.serve_metrics("/metrics", services.metrics.clone())?;

    AuthRouter::new(Arc::clone(&services.auth)).mount(&mut app)?;
    OrgRouter::new(Arc::clone(&services.orgs)).mount(&mut app)?;

    let idempotency = Idempotency::new(
        IdempotencyConfig::new()
            .optional(true)
            .ttl(Duration::from_secs(3600))
            .namespace("beacon_like_items"),
    )
    .with_store(idempotency_store)
    .with_clock(Arc::clone(&services.clock));
    let orgs = Arc::clone(&services.orgs);
    app.group("/api/v1", move |api| {
        api.layer(OrganizationContextLayer::header(orgs, "x-organization-id"));
        api.post("/items")
            .input::<CreateItemInput>()
            .operation_id("createItem")
            .summary("Create an organization item")
            .tag("items")
            .guard(OrgRoleGuard::member())
            .middleware(idempotency)
            .handle(create_item)?;
        api.get("/items/{id}")
            .input::<GetItemInput>()
            .operation_id("getItem")
            .summary("Get an organization item")
            .tag("items")
            .guard(OrgRoleGuard::member())
            .handle(get_item)?;
        api.get("/admin/ping")
            .input::<()>()
            .operation_id("adminPing")
            .summary("Admin-only organization ping")
            .tag("admin")
            .guard(OrgRoleGuard::admin())
            .handle(admin_ping)?;
        Ok(())
    })?;

    let verifier = WebhookVerifier::new(services.inbound_secret.as_bytes().to_vec())
        .with_clock(Arc::clone(&services.clock))
        .header("x-consumer-signature")
        .timestamp_header("x-consumer-timestamp")
        .tolerance(Duration::from_secs(300));
    app.group("/api/v1/ingest", move |ingest| {
        ingest.layer(verifier);
        ingest
            .post("/alerts")
            .input::<IngestAlertInput>()
            .operation_id("ingestAlert")
            .summary("Ingest a signed alert webhook")
            .tag("ingest")
            .handle(ingest_alert)?;
        Ok(())
    })?;

    let openapi = app.openapi()?;
    app.get("/openapi.json")
        .name("openapi_json")
        .summary("OpenAPI 3.1 specification")
        .handle_raw(openapi)?;
    app.get("/docs")
        .name("api_docs")
        .summary("API documentation viewer")
        .handle_raw(OpenApiDocs::new("/openapi.json"))?;

    keldstone_panel::Panel::new()
        .with_request_log(64)
        .with_metrics(services.metrics.clone())
        .with_job_client(services.jobs.clone())
        .with_webhooks(services.webhooks.clone())
        .with_audit(services.audit.clone())
        .with_flag_store(services.flag_store.clone())
        .mount(&mut app, "/_keldstone")?;

    Ok(app)
}

fn missing_services() -> ProblemDetails {
    ProblemDetails::internal("application services are not configured")
}

async fn create_item(
    ctx: Ctx<CreateItemInput, ConsumerContext>,
) -> Result<Created<Item>, ProblemDetails> {
    let services = ctx
        .state()
        .service::<AppServices>()
        .ok_or_else(missing_services)?;
    let org = ctx
        .extensions()
        .get::<OrganizationContext>()
        .cloned()
        .ok_or_else(|| ProblemDetails::bad_request("missing organization context"))?;
    if ctx.input.item.name.trim().is_empty() {
        return Err(ProblemDetails::bad_request("name must not be empty"));
    }

    let id = uuid::Uuid::new_v4().to_string();
    let item = Item {
        id: id.clone(),
        org_id: org.organization_id.clone(),
        name: ctx.input.item.name.trim().to_owned(),
        tags: ctx.input.item.tags.clone(),
    };
    let tags = serde_json::to_string(&item.tags)
        .map_err(|_| ProblemDetails::internal("failed to encode item tags"))?;
    sqlx::query("INSERT INTO consumer_items (id, org_id, name, tags) VALUES (?, ?, ?, ?)")
        .bind(&item.id)
        .bind(&item.org_id)
        .bind(&item.name)
        .bind(tags)
        .execute(services.db.pool())
        .await
        .map_err(|_| ProblemDetails::internal("failed to create item"))?;

    services
        .jobs
        .enqueue(ItemCreatedJob {
            item_id: item.id.clone(),
            org_id: org.organization_id.clone(),
        })
        .await
        .map_err(|_| ProblemDetails::internal("failed to enqueue item job"))?;

    services
        .webhooks
        .dispatch(WebhookEvent::new(
            &org.organization_id,
            "item.created",
            serde_json::to_value(&item)
                .map_err(|_| ProblemDetails::internal("failed to encode webhook event"))?,
        ))
        .await
        .map_err(|_| ProblemDetails::internal("failed to dispatch item webhook"))?;

    services
        .audit
        .record(
            AuditEvent::new(
                AuditActor::User(org.user_id.clone()),
                "item.created",
                AuditOutcome::Success,
            )
            .with_target(item.id.clone())
            .with_metadata("org_id", org.organization_id.clone()),
        )
        .await;

    Ok(Created(item))
}

async fn get_item(ctx: Ctx<GetItemInput, ConsumerContext>) -> Result<Json<Item>, ProblemDetails> {
    let services = ctx
        .state()
        .service::<AppServices>()
        .ok_or_else(missing_services)?;
    let org = ctx
        .extensions()
        .get::<OrganizationContext>()
        .cloned()
        .ok_or_else(|| ProblemDetails::bad_request("missing organization context"))?;

    let row = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT id, org_id, name, tags FROM consumer_items WHERE id = ? AND org_id = ?",
    )
    .bind(&ctx.input.id)
    .bind(&org.organization_id)
    .fetch_optional(services.db.pool())
    .await
    .map_err(|_| ProblemDetails::internal("failed to load item"))?
    .ok_or_else(|| ProblemDetails::not_found("item not found"))?;

    let tags = serde_json::from_str::<Vec<String>>(&row.3).unwrap_or_default();
    Ok(Json(Item {
        id: row.0,
        org_id: row.1,
        name: row.2,
        tags,
    }))
}

async fn admin_ping(_ctx: Ctx<(), ConsumerContext>) -> Result<Json<Ack>, ProblemDetails> {
    Ok(Json(Ack {
        ok: true,
        detail: "admin".to_owned(),
    }))
}

async fn ingest_alert(ctx: Ctx<IngestAlertInput, ConsumerContext>) -> Json<Ack> {
    Json(Ack {
        ok: true,
        detail: format!("received {} bytes", ctx.input.alert.message.len()),
    })
}

/// Build the webhook worker used by fixture tests.
pub fn webhook_worker(services: &AppServices) -> keldstone_jobs::Worker<()> {
    services.webhooks.worker(())
}

/// Create an endpoint subscribed to `item.created`. Tests use this to exercise
/// outbound delivery without exposing an admin API in the fixture.
pub async fn subscribe_item_created(
    services: &AppServices,
    org_id: &str,
    url: &str,
) -> Result<keldstone_webhooks::CreatedWebhookEndpoint, keldstone_webhooks::WebhookError> {
    services
        .webhooks
        .create_endpoint(NewWebhookEndpoint::new(org_id, url, ["item.created"]))
        .await
}
