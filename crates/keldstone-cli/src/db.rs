use std::path::Path;
use std::process::Command;

pub(crate) const USAGE: &str = "usage: keldstone db [migrate|status|seed|reset] [-- <args>]";

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    if args
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        return Err(USAGE.to_owned());
    }
    if !Path::new("src/bin/db.rs").exists() && !Path::new("src/bin/db/main.rs").exists() {
        return Err(
            "no project `src/bin/db.rs` found; add a DB admin binary (see the full starter)"
                .to_owned(),
        );
    }
    let mut command = Command::new("cargo");
    command.args(["run", "--quiet", "--bin", "db"]);
    if !args.is_empty() {
        command.arg("--").args(args);
    }
    let status = command
        .status()
        .map_err(|error| format!("failed to run cargo: {error}"))?;
    if !status.success() {
        return Err(format!("cargo run --bin db failed with {status}"));
    }
    Ok(())
}
