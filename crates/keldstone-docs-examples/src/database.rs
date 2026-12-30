//! SQLx migrations, safe database errors, and keyset cursor pagination.
//!
//! Backs `docs/integrations.md#database-migrations-and-seaorm`,
//! `docs/cookbook.md#sqlx`, and the `docs/batteries.md` SQLx entry.

use std::error::Error;

use keldstone::http::StatusCode;
use keldstone::testing::TestClient;
use keldstone::{App, Ctx, Input, IntoResponse, Json, JsonSchema, Response};
use keldstone_sqlx::{
    Cursor, CursorError, CursorPage, CursorParams, Database, DbError, MigrationState,
    migration_status, rollback_migrations, run_migrations, verify_migrations,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Sqlite;
use sqlx::sqlite::{SqlitePool, SqlitePoolOptions};

/// Migration directory checked into this crate.
pub const MIGRATIONS_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/migrations");

/// Application state for the paginated items API.
pub struct DbState {
    /// SQLx pool wrapper used by the route.
    pub db: Database<Sqlite>,
}

/// Query input for the paginated items route.
#[derive(Input)]
pub struct ListItemsInput {
    /// Opaque cursor from the previous page.
    #[input(query)]
    pub cursor: Option<String>,
    /// Requested page size (clamped by `CursorParams`).
    #[input(query)]
    pub limit: Option<u32>,
}

/// Public item row.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    /// Stable row id.
    #[schemars(with = "u32")]
    pub id: i64,
    /// Display name.
    pub name: String,
}

/// Keyset payload encoded into the opaque cursor.
#[derive(Debug, Serialize, Deserialize)]
struct ItemCursor {
    id: i64,
}

/// Route error mapping for cursor decode and SQLx failures.
#[derive(Debug)]
pub enum ListItemsError {
    /// A malformed cursor token.
    Cursor(CursorError),
    /// A database failure with a safe client response.
    Database(DbError),
}

impl From<CursorError> for ListItemsError {
    fn from(error: CursorError) -> Self {
        Self::Cursor(error)
    }
}

impl From<sqlx::Error> for ListItemsError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(DbError::from(error))
    }
}

impl IntoResponse for ListItemsError {
    fn into_response(self) -> Response {
        match self {
            Self::Cursor(error) => error.into_response(),
            Self::Database(error) => error.into_response(),
        }
    }
}

async fn list_items(
    ctx: Ctx<ListItemsInput, DbState>,
) -> Result<Json<CursorPage<Item>>, ListItemsError> {
    let params = CursorParams {
        cursor: ctx.cursor.clone(),
        limit: ctx.limit,
    };
    let after = params.decode::<ItemCursor>()?;
    let limit = params.limit();
    let fetch = i64::from(limit) + 1;
    let rows: Vec<(i64, String)> = if let Some(after) = after {
        sqlx::query_as("SELECT id, name FROM items WHERE id > ? ORDER BY id ASC LIMIT ?")
            .bind(after.id)
            .bind(fetch)
            .fetch_all(ctx.state().db.pool())
            .await?
    } else {
        sqlx::query_as("SELECT id, name FROM items ORDER BY id ASC LIMIT ?")
            .bind(fetch)
            .fetch_all(ctx.state().db.pool())
            .await?
    };
    let items = rows
        .into_iter()
        .map(|(id, name)| Item { id, name })
        .collect::<Vec<_>>();
    let page = CursorPage::from_rows(items, limit, |item| {
        Cursor::encode(&ItemCursor { id: item.id })
    })?;
    Ok(Json(page))
}

/// Build the paginated items application.
pub fn list_app(db: Database<Sqlite>) -> Result<App<DbState>, Box<dyn Error>> {
    let mut app = App::new(DbState { db });
    app.get("/items")
        .input::<ListItemsInput>()
        .operation_id("listItems")
        .handle(list_items)?;
    Ok(app)
}

/// Create an in-memory SQLite pool and apply the checked-in migrations.
pub async fn migrated_pool() -> Result<SqlitePool, Box<dyn Error>> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?;
    run_migrations(&pool, MIGRATIONS_DIR).await?;
    Ok(pool)
}

/// Insert `count` sequential items when the table is empty.
pub async fn seed_items(pool: &SqlitePool, count: i64) -> Result<(), sqlx::Error> {
    for id in 1..=count {
        sqlx::query("INSERT INTO items (id, name) VALUES (?, ?)")
            .bind(id)
            .bind(format!("item-{id}"))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// Run the migration and cursor-pagination demo and return a summary.
pub async fn run() -> Result<String, Box<dyn Error>> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?;

    let initial = migration_status(&pool, MIGRATIONS_DIR).await?;
    if initial.pending != [1] {
        return Err(format!("unexpected pending migrations: {:?}", initial.pending).into());
    }
    run_migrations(&pool, MIGRATIONS_DIR).await?;
    let applied = verify_migrations(&pool, MIGRATIONS_DIR).await?;
    if !applied.up_to_date()
        || applied.migrations[0].state != MigrationState::Applied
        || !applied.migrations[0].down_available
    {
        return Err("migrations were not reported as applied with a down file".into());
    }

    seed_items(&pool, 5).await?;
    let client = TestClient::new(list_app(Database::new(pool.clone()))?);

    let first: Value = client.get("/items?limit=2").send().await?.json()?;
    if first["items"][0]["id"] != 1 || first["items"][1]["id"] != 2 {
        return Err(format!("unexpected first page: {first}").into());
    }
    let cursor = first["nextCursor"]
        .as_str()
        .ok_or("first page did not return a next cursor")?
        .to_owned();

    let second: Value = client
        .get(&format!("/items?limit=2&cursor={cursor}"))
        .send()
        .await?
        .json()?;
    if second["items"][0]["id"] != 3 || second["items"][1]["id"] != 4 {
        return Err(format!("unexpected second page: {second}").into());
    }
    let cursor = second["nextCursor"]
        .as_str()
        .ok_or("second page did not return a next cursor")?
        .to_owned();

    let third: Value = client
        .get(&format!("/items?limit=2&cursor={cursor}"))
        .send()
        .await?
        .json()?;
    if third["items"].as_array().map(Vec::len) != Some(1)
        || third["items"][0]["id"] != 5
        || !third["nextCursor"].is_null()
    {
        return Err(format!("unexpected final page: {third}").into());
    }

    let invalid = client.get("/items?cursor=not-a-cursor").send().await?;
    if invalid.status() != StatusCode::BAD_REQUEST {
        return Err(format!("invalid cursor returned {}", invalid.status()).into());
    }

    let rolled_back = rollback_migrations(&pool, MIGRATIONS_DIR, 0).await?;
    if rolled_back.pending != [1] {
        return Err("rollback did not return the migration to pending".into());
    }

    Ok("migrations, verification, rollback, and cursor pagination verified".to_owned())
}
