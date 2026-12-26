fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = __CRATE__::app();
    if std::env::args().any(|arg| arg == "--openapi") {
        print!("{}", app.openapi_json()?);
    } else {
        print!("{}", app.contract_manifest_v2_json()?);
    }
    Ok(())
}
