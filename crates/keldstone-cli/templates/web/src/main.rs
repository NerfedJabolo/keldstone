use keldstone::ServerConfig;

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
    let addr = std::env::var("KELDSTONE_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    // keldstone:battery-main:start
    __BATTERY_MAIN__
    // keldstone:battery-main:end
    // keldstone:battery-lifecycle-setup:start
    __LIFECYCLE_SETUP__
    // keldstone:battery-lifecycle-setup:end
    // keldstone:battery-db-setup:start
    __BATTERY_DB_SETUP__
    // keldstone:battery-db-setup:end
    // keldstone:battery-app:start
    __APP_SETUP__
    // keldstone:battery-app:end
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
    // keldstone:battery-lifecycle-stop:start
    __LIFECYCLE_STOP__
    // keldstone:battery-lifecycle-stop:end
    Ok(())
}
