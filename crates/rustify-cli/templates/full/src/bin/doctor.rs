use rustify_config::ConfigLoader;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Settings {
    server: Server,
}

#[derive(Debug, Deserialize)]
struct Server {
    addr: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let json = std::env::args().any(|argument| argument == "--json");
    let settings: Settings = ConfigLoader::new()
        .add_optional_file("config/default.toml")
        .env_prefix("RUSTIFY")
        .load()?;
    let addr_ok = settings.server.addr.parse::<std::net::SocketAddr>().is_ok();
    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned());
    let database_ok = match sqlx::SqlitePool::connect(&database_url).await {
        Ok(pool) => sqlx::query_scalar::<_, i64>("SELECT 1")
            .fetch_one(&pool)
            .await
            .is_ok(),
        Err(_) => false,
    };
    let ok = addr_ok && database_ok;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": ok,
                "checks": [
                    {"name": "server.addr", "ok": addr_ok},
                    {"name": "database", "ok": database_ok}
                ]
            }))?
        );
    } else {
        println!("{} server.addr", if addr_ok { "ok  " } else { "fail" });
        println!("{} database", if database_ok { "ok  " } else { "fail" });
    }
    if !ok {
        return Err("doctor checks failed".into());
    }
    Ok(())
}
