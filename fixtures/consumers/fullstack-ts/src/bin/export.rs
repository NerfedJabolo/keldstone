fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = fullstack_ts_consumer::app();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "--manifest-v6") {
        print!("{}", app.contract_manifest_v6_json()?);
    } else if args.iter().any(|arg| arg == "--manifest-v5") {
        print!("{}", app.contract_manifest_v5_json()?);
    } else if args.iter().any(|arg| arg == "--manifest-v4") {
        print!("{}", app.contract_manifest_v4_json()?);
    } else if args.iter().any(|arg| arg == "--manifest-v3") {
        print!("{}", app.contract_manifest_v3_json()?);
    } else {
        print!("{}", app.contract_manifest_v2_json()?);
    }
    Ok(())
}
