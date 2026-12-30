use std::error::Error;

use keldstone_sqlx::{
    MigrationReport, migration_status, rollback_migrations, run_migrations, verify_migrations,
};
use sqlx::sqlite::SqlitePoolOptions;

fn database_url() -> String {
    std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned())
}

async fn pool() -> Result<sqlx::SqlitePool, Box<dyn Error>> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url())
        .await?;
    Ok(pool)
}

fn state_name(state: keldstone_sqlx::MigrationState) -> &'static str {
    match state {
        keldstone_sqlx::MigrationState::Applied => "applied",
        keldstone_sqlx::MigrationState::Pending => "pending",
        keldstone_sqlx::MigrationState::Dirty => "dirty",
        keldstone_sqlx::MigrationState::Missing => "missing",
        keldstone_sqlx::MigrationState::Mismatch => "mismatch",
    }
}

fn report_json(report: &MigrationReport) -> String {
    serde_json::json!({
        "verified": report.verified,
        "pending": report.pending,
        "dirty": report.dirty,
        "migrations": report.migrations.iter().map(|migration| serde_json::json!({
            "version": migration.version,
            "description": migration.description,
            "state": state_name(migration.state),
            "downAvailable": migration.down_available,
            "checksumOk": migration.checksum_ok,
        })).collect::<Vec<_>>(),
    })
    .to_string()
}

fn print_report(report: &MigrationReport) {
    if report.migrations.is_empty() {
        println!("no migrations found");
        return;
    }
    for migration in &report.migrations {
        println!(
            "{} {} {}",
            migration.version,
            state_name(migration.state),
            migration.description
        );
    }
}

fn usage() -> &'static str {
    "usage: db migrate\n\
     db status [--json]\n\
     db verify\n\
     db rollback <version> --yes\n\
     db seed\n\
     db reset --yes"
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let command = args.first().map(String::as_str).unwrap_or("status");
    match command {
        "migrate" => {
            let pool = pool().await?;
            run_migrations(&pool, "./migrations").await?;
            let report = migration_status(&pool, "./migrations").await?;
            println!("migrations applied");
            print_report(&report);
        }
        "status" => {
            let pool = pool().await?;
            let report = migration_status(&pool, "./migrations").await?;
            if args.iter().any(|argument| argument == "--json") {
                println!("{}", report_json(&report));
            } else {
                print_report(&report);
            }
        }
        "verify" => {
            let pool = pool().await?;
            let report = verify_migrations(&pool, "./migrations").await?;
            println!("migrations verified");
            print_report(&report);
        }
        "rollback" => {
            let version = args
                .get(1)
                .ok_or_else(|| "rollback needs a target version".to_owned())?
                .parse::<i64>()
                .map_err(|_| "rollback target must be an integer version".to_owned())?;
            if !args.iter().any(|argument| argument == "--yes") {
                return Err("rollback requires `--yes`".into());
            }
            let pool = pool().await?;
            let report = rollback_migrations(&pool, "./migrations", version).await?;
            println!("rolled back to version {version}");
            print_report(&report);
        }
        "seed" => {
            let pool = pool().await?;
            run_migrations(&pool, "./migrations").await?;
            sqlx::query(
                "INSERT INTO users (name) SELECT 'Ada' WHERE NOT EXISTS (SELECT 1 FROM users)",
            )
            .execute(&pool)
            .await?;
            keldstone_auth_sqlx::setup_sqlite(&pool).await?;
            // keldstone:battery-db-setup:start
            __BATTERY_DB_SETUP__
            // keldstone:battery-db-setup:end
            println!("seed applied");
        }
        "reset" => {
            if !args.iter().any(|argument| argument == "--yes") {
                return Err("reset requires `--yes`".into());
            }
            let url = database_url();
            if !url.starts_with("sqlite://") || url.contains(":memory:") {
                return Err("reset is only supported for a file-backed sqlite:// database".into());
            }
            let path = url.trim_start_matches("sqlite://");
            let path = path.split('?').next().unwrap_or(path);
            match std::fs::remove_file(path) {
                Ok(()) => println!("removed {path}"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    println!("nothing to remove at {path}");
                }
                Err(error) => return Err(error.into()),
            }
        }
        "-h" | "--help" | "help" => println!("{}", usage()),
        other => return Err(format!("unknown db command `{other}`\n{}", usage()).into()),
    }
    Ok(())
}
