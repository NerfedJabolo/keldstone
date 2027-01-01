use keldstone_config::ConfigLoader;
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
    let production = std::env::args().any(|argument| argument == "--production");
    let settings: Settings = ConfigLoader::new()
        .add_optional_file("config/default.toml")
        .env_prefix("KELDSTONE")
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
    let lock_ok = !production || std::path::Path::new("Cargo.lock").exists();
    let gitignore = std::fs::read_to_string(".gitignore").unwrap_or_default();
    let env_ignored = !production
        || gitignore
            .lines()
            .any(|line| line.trim() == ".env" || line.trim() == ".env*");
    let main = std::fs::read_to_string("src/main.rs").unwrap_or_default();
    let panel_guard =
        !production || !main.contains("Panel::new(") || main.contains("cfg(debug_assertions)");
    let ok = ok && lock_ok && env_ignored && panel_guard;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": ok,
                "checks": [
                    {"name": "server.addr", "ok": addr_ok},
                    {"name": "database", "ok": database_ok},
                    {"name": "Cargo.lock", "ok": lock_ok},
                    {"name": ".env ignored", "ok": env_ignored},
                    {"name": "panel debug guard", "ok": panel_guard}
                ]
            }))?
        );
    } else {
        println!("{} server.addr", if addr_ok { "ok  " } else { "fail" });
        println!("{} database", if database_ok { "ok  " } else { "fail" });
        if production {
            println!("{} Cargo.lock", if lock_ok { "ok  " } else { "fail" });
            println!("{} .env ignored", if env_ignored { "ok  " } else { "fail" });
            println!(
                "{} panel debug guard",
                if panel_guard { "ok  " } else { "fail" }
            );
        }
    }
    if !ok {
        return Err("doctor checks failed".into());
    }
    Ok(())
}
