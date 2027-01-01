#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::sqlite::SqlitePoolOptions::new().connect_lazy("sqlite::memory:")?;
    let app = bookmarks::app(keldstone_sqlx::Database::new(pool));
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
