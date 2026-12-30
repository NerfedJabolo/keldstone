use keldstone::ServerConfig;
use keldstone_sqlx::Database;
use sqlx::sqlite::SqlitePoolOptions;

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
    __BATTERY_MAIN__
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
    __LIFECYCLE_SETUP__
    let app = __CRATE__::app(Database::new(pool));
    #[cfg(debug_assertions)]
    let app = {
        let mut app = app;
        let context = app.state().clone();
        context
            .mount_panel(&mut app, "/_keldstone")
            .expect("mount developer panel");
        app
    };
    let (server, handle) = app.bind(addr, ServerConfig::default()).await?;
    println!("listening on http://{}", handle.local_addr());
    #[cfg(debug_assertions)]
    println!("developer panel: http://{}/_keldstone/", handle.local_addr());
    tokio::spawn(async move {
        shutdown_signal().await;
        handle.shutdown();
    });
    server.serve().await?;
    __LIFECYCLE_STOP__
    Ok(())
}
