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
    __BATTERY_MAIN__
    __LIFECYCLE_SETUP__
    __APP_SETUP__
    let (server, handle) = app
        .bind(addr, ServerConfig::default())
        .await?;
    println!("listening on http://{}", handle.local_addr());
    __PANEL_URL__
    tokio::spawn(async move {
        shutdown_signal().await;
        handle.shutdown();
    });
    server.serve().await?;
    __LIFECYCLE_STOP__
    Ok(())
}
