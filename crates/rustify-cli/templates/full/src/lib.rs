use rustify::{App, Ctx, Json, JsonSchema};
use rustify_sqlx::{Database, DbError};
use rustify_templates::Askama;
use serde::Serialize;
use sqlx::Sqlite;

#[derive(Clone)]
pub struct AppState {
    pub db: Database<Sqlite>,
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
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, name FROM users ORDER BY id")
            .fetch_all(db.pool())
            .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, name)| {
            u32::try_from(id)
                .ok()
                .map(|id| User { id, name })
        })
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
    let mut app = App::new(AppState { db });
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
    app
}
