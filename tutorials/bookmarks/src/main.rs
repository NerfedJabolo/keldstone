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
    keldstone_jobs::setup_sqlite(&pool).await?;
    // keldstone:battery-db-setup:start
    // keldstone:battery-db-setup:end
    sqlx::query("INSERT INTO users (name) SELECT 'Ada' WHERE NOT EXISTS (SELECT 1 FROM users)")
        .execute(&pool)
        .await?;
    let db = Database::new(pool);

    // keldstone:battery-app:start
    // Keep the debug-only panel dependency referenced in release builds so Cargo
    // does not report it as an unused dependency. The panel is never mounted there.
    #[cfg(not(debug_assertions))]
    use keldstone_panel as _;
    let app = bookmarks::app(db);
    #[cfg(debug_assertions)]
    let app = {
        let mut app = app;
        keldstone_panel::Panel::new()
            .with_request_log(256)
            .mount(&mut app, "/_keldstone")
            .expect("register developer panel");
        app
    };
    // keldstone:battery-app:end
    // keldstone:battery-auth-ui:start
    // keldstone:battery-auth-ui:end
    // keldstone:battery-worker:start
    // keldstone:battery-worker:end
    let (server, handle) = app.bind(addr, ServerConfig::default()).await?;
    println!("listening on http://{}", handle.local_addr());
    // keldstone:battery-panel-url:start
    #[cfg(debug_assertions)]
    println!(
        "developer panel: http://{}/_keldstone/",
        handle.local_addr()
    );
    // keldstone:battery-panel-url:end
    tokio::spawn(async move {
        shutdown_signal().await;
        handle.shutdown();
    });
    server.serve().await?;
    Ok(())
}
