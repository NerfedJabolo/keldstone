use keldstone_sqlx::Database;
use sqlx::sqlite::SqlitePoolOptions;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned());
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
    let app = __CRATE__::app(Database::new(pool));
    let args = std::env::args().collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "--openapi") {
        print!("{}", app.openapi_json()?);
    } else if args.iter().any(|arg| arg == "--catalog") {
        print!("{}", app.route_catalog_json()?);
    } else if args.iter().any(|arg| arg == "--manifest-v3") {
        print!("{}", app.contract_manifest_v3_json()?);
    } else if args.iter().any(|arg| arg == "--manifest-v4") {
        print!("{}", app.contract_manifest_v4_json()?);
    } else if args.iter().any(|arg| arg == "--manifest-v5") {
        print!("{}", app.contract_manifest_v5_json()?);
    } else if args.iter().any(|arg| arg == "--manifest-v6") {
        print!("{}", app.contract_manifest_v6_json()?);
    } else {
        print!("{}", app.contract_manifest_v2_json()?);
    }
    Ok(())
}
