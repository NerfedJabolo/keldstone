use std::sync::Arc;

use keldstone::cookies::CookieManager;
use keldstone::sessions::{Key, MemorySessionStore, Sessions};
use keldstone::{App, Ctx, Json, JsonSchema};
use keldstone_auth_session::{AuthConfig, AuthRouter, AuthService};
use keldstone_auth_sqlx::SqlxAuthStore;
use keldstone_jobs::JobClient;
use keldstone_sqlx::{Database, DbError};
use keldstone_templates::Askama;
use serde::Serialize;
use sqlx::Sqlite;

pub mod bookmarks;
pub mod digest;
mod routes;

pub use digest::register_bookmark_jobs;

fn session_key() -> Key {
    let value = std::env::var("KELDSTONE_SESSION_KEY").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "keldstone-development-session-key-change-before-production-0123456789".to_owned()
        } else {
            panic!("KELDSTONE_SESSION_KEY must be set in release builds")
        }
    });
    Key::try_from(value.as_bytes()).expect("KELDSTONE_SESSION_KEY must be at least 64 bytes")
}

#[derive(Clone)]
pub struct AppState {
    pub db: Database<Sqlite>,
    /// SQLite-backed job client used by the bookmark API and worker.
    pub jobs: JobClient,
    // keldstone:battery-state-fields:start
    // keldstone:battery-state-fields:end
}

#[derive(Clone, Serialize, JsonSchema)]
pub struct User {
    pub id: u32,
    pub name: String,
}

#[derive(askama::Template)]
#[template(path = "index.html")]
struct IndexTemplate {
    users: Vec<User>,
}

async fn load_users(db: &Database<Sqlite>) -> Result<Vec<User>, DbError> {
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, name FROM users ORDER BY id")
        .fetch_all(db.pool())
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, name)| u32::try_from(id).ok().map(|id| User { id, name }))
        .collect())
}

async fn index(ctx: Ctx<(), AppState>) -> Result<Askama<IndexTemplate>, DbError> {
    let users = load_users(&ctx.state().db).await?;
    Ok(Askama(IndexTemplate { users }))
}

async fn api_users(ctx: Ctx<(), AppState>) -> Result<Json<Vec<User>>, DbError> {
    Ok(Json(load_users(&ctx.state().db).await?))
}

/// Build the starter application.
pub fn app(db: Database<Sqlite>) -> App<AppState> {
    // keldstone:battery-pre-auth:start
    // keldstone:battery-pre-auth:end
    let auth = Arc::new(
        AuthService::new(SqlxAuthStore::new(db.pool().clone())).with_config(AuthConfig {
            public_url: std::env::var("KELDSTONE_PUBLIC_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:3000".to_owned()),
            secure_cookies: !cfg!(debug_assertions),
            ..AuthConfig::default()
        }), // keldstone:battery-auth-audit:start
            // keldstone:battery-auth-audit:end
    );
    let auth_router = AuthRouter::new(auth.clone());
    // keldstone:battery-preamble:start
    // keldstone:battery-preamble:end
    let jobs = JobClient::sqlite(db.pool().clone());
    let state = AppState {
        db,
        jobs,
        // keldstone:battery-state-init:start
        // keldstone:battery-state-init:end
    };
    let mut app = App::new(state)
        .layer(CookieManager::new())
        .layer(
            Sessions::new(MemorySessionStore::new(), session_key()).secure(!cfg!(debug_assertions)),
        )
        .layer(auth_router.layer());
    auth_router.mount(&mut app).expect("register auth routes");
    // keldstone:battery-routes:start
    // keldstone:battery-routes:end
    app.get("/")
        .input::<()>()
        .handle(index)
        .expect("register index route");
    app.get("/api/users")
        .input::<()>()
        .operation_id("listUsers")
        .summary("List users")
        .tag("users")
        .handle(api_users)
        .expect("register users route");
    routes::register(&mut app).expect("register generated routes");
    bookmarks::register(&mut app).expect("register bookmark routes");
    app
}
