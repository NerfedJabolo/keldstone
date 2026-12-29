//! SQLx-backed SQLite counter.
//!
//! ```sh
//! cargo run -p keldstone-sqlx --example sqlite --features sqlite
//! curl http://127.0.0.1:8080/count
//! ```

use std::error::Error;

use keldstone::{App, Ctx, Json, JsonSchema, ServerConfig};
use keldstone_sqlx::{Database, DbError};
use serde::Serialize;
use sqlx::Sqlite;

#[derive(Clone)]
struct State {
    db: Database<Sqlite>,
}

#[derive(Serialize, JsonSchema)]
struct Count {
    users: i64,
}

async fn count(ctx: Ctx<(), State>) -> Result<Json<Count>, DbError> {
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(ctx.state().db.pool())
        .await?;
    Ok(Json(Count { users }))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await?;
    let db = Database::new(pool);
    sqlx::query("CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT)")
        .execute(db.pool())
        .await?;
    sqlx::query("INSERT INTO users DEFAULT VALUES")
        .execute(db.pool())
        .await?;

    let addr = std::env::var("KELDSTONE_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let mut app = App::new(State { db });
    app.get("/count")
        .input::<()>()
        .operation_id("count")
        .handle(count)?;
    let (server, handle) = app.bind(addr, ServerConfig::default()).await?;
    println!("listening on http://{}", handle.local_addr());
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
