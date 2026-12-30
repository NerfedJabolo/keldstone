use keldstone::ServerConfig;
use keldstone_sqlx::Database;

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned());
    let addr = std::env::var("KELDSTONE_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    keldstone_auth_sqlx::setup_sqlite(&pool).await?;
    // keldstone:battery-db-setup:start
    __BATTERY_DB_SETUP__
    // keldstone:battery-db-setup:end
    sqlx::query("INSERT INTO users (name) SELECT 'Ada' WHERE NOT EXISTS (SELECT 1 FROM users)")
        .execute(&pool)
        .await?;
    let db = Database::new(pool);

    // keldstone:battery-app:start
    __APP_SETUP__
    // keldstone:battery-app:end
    // keldstone:battery-auth-ui:start
    __AUTH_UI__
    // keldstone:battery-auth-ui:end
    // keldstone:battery-worker:start
    __BATTERY_WORKER__
    // keldstone:battery-worker:end
    let (server, handle) = app
        .bind(addr, ServerConfig::default())
        .await?;
    println!("listening on http://{}", handle.local_addr());
    // keldstone:battery-panel-url:start
    __PANEL_URL__
    // keldstone:battery-panel-url:end
    tokio::spawn(async move {
        shutdown_signal().await;
        handle.shutdown();
    });
    server.serve().await?;
    Ok(())
}
