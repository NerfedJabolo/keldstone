use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) const USAGE: &str = "usage: keldstone check [--client <path>] [--manifest-v6] [--base <contract.json>] [--db] [--production] [--no-fmt] [--no-clippy] [--no-tests] [--json]";

#[derive(Debug, Default)]
struct CheckArgs {
    client: Option<String>,
    manifest_v6: bool,
    base: Option<String>,
    db: bool,
    production: bool,
    fmt: bool,
    clippy: bool,
    tests: bool,
    json: bool,
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let parsed = parse(args)?;
    let mut checks = Vec::new();
    let mut failed = false;

    if parsed.fmt {
        checks.push(record(
            "fmt",
            run_command("cargo", &["fmt", "--all", "--check"]),
        ));
    }
    if parsed.clippy {
        checks.push(record(
            "clippy",
            run_command(
                "cargo",
                &["clippy", "--all-targets", "--", "-D", "warnings"],
            ),
        ));
    }
    if parsed.tests {
        checks.push(record("tests", run_command("cargo", &["test"])));
    }

    if let Some(client) = detect_client(parsed.client.as_deref())? {
        let mut client_args = Vec::new();
        if parsed.manifest_v6 {
            client_args.push("--manifest-v6".to_owned());
        }
        client_args.push("--check".to_owned());
        client_args.push(client.display().to_string());
        let result = crate::cmd_client(&client_args);
        checks.push(record("client", result));
    } else if parsed.client.is_some() {
        checks.push(record(
            "client",
            Err("client output path not found".to_owned()),
        ));
    }

    if let Some(base) = &parsed.base {
        let flag = if parsed.manifest_v6 {
            "--manifest-v6"
        } else {
            "--manifest-v5"
        };
        let export = crate::run_export(flag)
            .map_err(|error| format!("cannot export current contract for diff: {error}"));
        match export {
            Ok(bytes) => {
                let temporary = crate::TemporaryFile::write(&bytes);
                match temporary {
                    Ok(temporary) => {
                        let result = crate::contract::run(&[
                            "diff".to_owned(),
                            "--base".to_owned(),
                            base.clone(),
                            "--head".to_owned(),
                            temporary.path.display().to_string(),
                            "--fail-on-breaking".to_owned(),
                        ]);
                        checks.push(record("contract", result));
                    }
                    Err(error) => checks.push(record("contract", Err(error))),
                }
            }
            Err(error) => checks.push(record("contract", Err(error))),
        }
    }

    if parsed.db {
        if Path::new("src/bin/db.rs").exists() || Path::new("src/bin/db/main.rs").exists() {
            checks.push(record(
                "db",
                run_command("cargo", &["run", "--quiet", "--bin", "db", "--", "status"]),
            ));
        } else {
            checks.push(record(
                "db",
                Err("no project `src/bin/db.rs` found; add a DB admin binary".to_owned()),
            ));
        }
    }

    if parsed.production {
        let mut doctor_args = vec!["--production".to_owned()];
        if parsed.json {
            doctor_args.push("--json".to_owned());
        }
        checks.push(record("production", crate::cmd_doctor(&doctor_args)));
    }

    for (name, result) in &checks {
        if result.is_ok() {
            if !parsed.json {
                println!("ok   {name}");
            }
        } else {
            failed = true;
            if !parsed.json {
                eprintln!("fail {name}");
            }
        }
    }
    if parsed.json {
        let output = serde_json::json!({
            "ok": !failed,
            "checks": checks.iter().map(|(name, result)| serde_json::json!({
                "name": name,
                "ok": result.is_ok(),
                "message": result.as_ref().err().cloned().unwrap_or_default(),
            })).collect::<Vec<_>>()
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&output)
                .map_err(|error| format!("cannot format check output: {error}"))?
        );
    }
    if failed {
        return Err("one or more checks failed".to_owned());
    }
    Ok(())
}

fn parse(args: &[String]) -> Result<CheckArgs, String> {
    let mut parsed = CheckArgs {
        fmt: true,
        clippy: true,
        tests: true,
        ..CheckArgs::default()
    };
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--client" => {
                index += 1;
                parsed.client = Some(
                    args.get(index)
                        .ok_or_else(|| "`--client` needs a value".to_owned())?
                        .clone(),
                );
            }
            "--manifest-v6" => parsed.manifest_v6 = true,
            "--base" => {
                index += 1;
                parsed.base = Some(
                    args.get(index)
                        .ok_or_else(|| "`--base` needs a value".to_owned())?
                        .clone(),
                );
            }
            "--db" => parsed.db = true,
            "--production" => parsed.production = true,
            "--no-fmt" => parsed.fmt = false,
            "--no-clippy" => parsed.clippy = false,
            "--no-tests" => parsed.tests = false,
            "--json" => parsed.json = true,
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unexpected check argument `{other}`")),
        }
        index += 1;
    }
    Ok(parsed)
}

fn detect_client(explicit: Option<&str>) -> Result<Option<PathBuf>, String> {
    if let Some(path) = explicit {
        let path = PathBuf::from(path);
        return Ok(path.exists().then_some(path));
    }
    for candidate in ["client.ts", "src/client.ts"] {
        if fs::metadata(candidate).is_ok() {
            return Ok(Some(PathBuf::from(candidate)));
        }
    }
    Ok(None)
}

fn run_command(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|error| format!("failed to run {program}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} {} failed with {status}", args.join(" ")))
    }
}

fn record(name: &str, result: Result<(), String>) -> (String, Result<(), String>) {
    (name.to_owned(), result)
}
