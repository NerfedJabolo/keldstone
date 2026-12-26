#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::sqlite::SqlitePoolOptions::new().connect_lazy("sqlite::memory:")?;
    let app = __CRATE__::app(rustify_sqlx::Database::new(pool));
    if std::env::args().any(|arg| arg == "--openapi") {
        print!("{}", app.openapi_json()?);
    } else {
        print!("{}", app.contract_manifest_v2_json()?);
    }
    Ok(())
}
