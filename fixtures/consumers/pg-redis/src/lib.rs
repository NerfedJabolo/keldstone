//! A Keldstone consumer application wired for PostgreSQL and Redis.
//!
//! The library and tests always compile. Tests that need live services read
//! `KELDSTONE_TEST_POSTGRES_URL` and `KELDSTONE_REDIS_URL` and skip cleanly when
//! the corresponding variable is not set.

use std::sync::Arc;
use std::time::Duration;

use keldstone::cookies::{CookieManager, Key};
use keldstone::sessions::Sessions;
use keldstone::{App, Health, RateLimit, RequestIdConfig, SecurityHeaders};
use keldstone_audit::{AuditLog, SqlxAuditSink};
use keldstone_auth_session::{AuthConfig, AuthLayer, AuthRouter, AuthService, LoginThrottleConfig};
use keldstone_auth_sqlx::SqlxAuthStore;
use keldstone_jobs::JobClient;
use keldstone_orgs::{OrgRouter, OrgService, SqlxOrgStore};
use keldstone_redis::{RedisLoginLockoutStore, RedisRateLimitStore, RedisSessionStore};
use keldstone_sqlx::{Database, PoolReadinessPolicy, SqlxSessionStore, check_pool_readiness};
use keldstone_webhooks::{SqlxWebhookStore, WebhookConfig, WebhookDispatcher};
use sqlx::PgPool;

const SESSION_KEY: [u8; 64] = [9; 64];
const REDIS_PREFIX: &str = "pg-redis-consumer";

/// Create all fixed-schema companion tables used by the fixture on PostgreSQL.
pub async fn setup_postgres(pool: &PgPool) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    sqlx::query(keldstone_sqlx::CREATE_SESSIONS_TABLE_SQL)
        .execute(pool)
        .await?;
    keldstone_sqlx::setup_idempotency_postgres(pool).await?;
    keldstone_auth_sqlx::setup_postgres(pool).await?;
    keldstone_orgs::setup_postgres(pool).await?;
    keldstone_audit::setup_audit_postgres(pool).await?;
    keldstone_audit::setup_audit_indexes_postgres(pool).await?;
    keldstone_jobs::setup_postgres(pool).await?;
    keldstone_webhooks::setup_postgres(pool).await?;
    keldstone_webhooks::setup_retention_indexes_postgres(pool).await?;
    Ok(())
}

/// Build a small application whose sessions, rate limits, and login lockout
/// use Redis while accounts, organizations, and jobs use PostgreSQL.
pub async fn build_app(
    pool: PgPool,
    redis_url: &str,
) -> Result<App<()>, Box<dyn std::error::Error + Send + Sync>> {
    setup_postgres(&pool).await?;

    let key = Key::from(&SESSION_KEY);
    let sessions = RedisSessionStore::connect(redis_url)
        .await?
        .prefix(REDIS_PREFIX);
    let rate_limits = RedisRateLimitStore::connect(redis_url)
        .await?
        .prefix(REDIS_PREFIX);
    let login_lockout = RedisLoginLockoutStore::connect(redis_url)
        .await?
        .prefix(REDIS_PREFIX);

    let auth = Arc::new(
        AuthService::new(SqlxAuthStore::new(pool.clone()))
            .with_config(AuthConfig {
                public_url: "http://pg-redis.test".to_owned(),
                secure_cookies: false,
                ..AuthConfig::default()
            })
            .with_login_throttle(
                login_lockout,
                LoginThrottleConfig::new(5, Duration::from_secs(900), Duration::from_secs(900)),
            ),
    );
    let orgs = Arc::new(OrgService::new(SqlxOrgStore::new(pool.clone())));

    let mut app = App::new(())
        .with_request_id(RequestIdConfig::default())
        .layer(SecurityHeaders::new())
        .layer(RateLimit::new(1000, Duration::from_secs(60)).with_store(rate_limits))
        .layer(CookieManager::new().with_signing_key(key.clone()))
        .layer(
            Sessions::new(sessions, key)
                .cookie_name("pg_redis_session")
                .secure(false)
                .http_only(true),
        )
        .layer(AuthLayer::new(Arc::clone(&auth)));

    app.serve_liveness("/healthz")?;
    let ready_pool = pool.clone();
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

    AuthRouter::new(Arc::clone(&auth)).mount(&mut app)?;
    OrgRouter::new(Arc::clone(&orgs)).mount(&mut app)?;

    Ok(app)
}

/// Build the PostgreSQL session, job, webhook, and audit services used by the
/// driver-level fixture tests.
pub async fn services(
    pool: PgPool,
) -> Result<
    (
        SqlxSessionStore<sqlx::Postgres>,
        JobClient,
        WebhookDispatcher,
        AuditLog,
    ),
    Box<dyn std::error::Error + Send + Sync>,
> {
    let sessions = SqlxSessionStore::new(Database::new(pool.clone()));
    let jobs = JobClient::postgres(pool.clone());
    let webhooks = WebhookDispatcher::new(
        SqlxWebhookStore::new(pool.clone()),
        jobs.clone(),
        WebhookConfig::default(),
    )?
    .with_clock(Arc::new(keldstone_clock::SystemClock::new()));
    let audit = AuditLog::new(SqlxAuditSink::new(pool));
    Ok((sessions, jobs, webhooks, audit))
}
