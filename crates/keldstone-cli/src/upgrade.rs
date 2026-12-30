use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

pub(crate) const USAGE: &str = "usage: keldstone upgrade [--check|--apply] [--json]";

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let mut apply = false;
    let mut check = false;
    let mut json = false;
    for argument in args {
        match argument.as_str() {
            "--apply" => apply = true,
            "--check" => check = true,
            "--json" => json = true,
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unexpected upgrade argument `{other}`")),
        }
    }
    if apply && check {
        return Err("`--check` and `--apply` are mutually exclusive".to_owned());
    }
    let cwd = std::env::current_dir()
        .map_err(|error| format!("cannot resolve current directory: {error}"))?;
    let manifest = cwd.join("Cargo.toml");
    let output = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(&cwd)
        .output()
        .map_err(|error| format!("failed to run cargo metadata: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("invalid cargo metadata: {error}"))?;
    let packages = metadata
        .get("packages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let manifest_canonical = fs::canonicalize(&manifest).unwrap_or(manifest);
    let package = packages.iter().find(|package| {
        package
            .get("manifest_path")
            .and_then(Value::as_str)
            .is_some_and(|path| fs::canonicalize(path).is_ok_and(|path| path == manifest_canonical))
    });
    let keldstone_version = package.and_then(|package| {
        package
            .get("dependencies")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|dependency| dependency.get("name").and_then(Value::as_str) == Some("keldstone"))
            .and_then(|dependency| dependency.get("req").and_then(Value::as_str))
            .map(str::to_owned)
    });
    let cli_version = env!("CARGO_PKG_VERSION");
    let mut changes = Vec::new();
    let mut backups: Vec<PathBuf> = Vec::new();
    let export = PathBuf::from("src/bin/export.rs");
    if let Ok(source) = fs::read_to_string(&export)
        && !source.contains("--manifest-v6")
        && source.contains("--manifest-v5")
    {
        let old = "    } else if args.iter().any(|arg| arg == \"--manifest-v5\") {\n        print!(\"{}\", app.contract_manifest_v5_json()?);\n    } else {";
        let new = "    } else if args.iter().any(|arg| arg == \"--manifest-v5\") {\n        print!(\"{}\", app.contract_manifest_v5_json()?);\n    } else if args.iter().any(|arg| arg == \"--manifest-v6\") {\n        print!(\"{}\", app.contract_manifest_v6_json()?);\n    } else {";
        if source.contains(old) {
            changes.push((
                export.clone(),
                source.replace(old, new),
                "add manifest v6 to the starter exporter".to_owned(),
            ));
        }
    }
    let main = PathBuf::from("src/main.rs");
    if let Ok(source) = fs::read_to_string(&main)
        && source.contains("keldstone_panel::Panel::new()")
        && !source.contains("with_request_log")
    {
        let updated = source
            .replace(
                "keldstone_panel::Panel::new()\n        .mount(",
                "keldstone_panel::Panel::new()\n        .with_request_log(256)\n        .mount(",
            )
            .replace(
                "keldstone_panel::Panel::new().mount(",
                "keldstone_panel::Panel::new().with_request_log(256).mount(",
            );
        if updated != source {
            changes.push((main, updated, "enable the panel request log".to_owned()));
        }
    }
    let report = serde_json::json!({
        "keldstoneDependency": keldstone_version,
        "cliVersion": cli_version,
        "upToDate": keldstone_version.as_deref().is_some_and(|version| version.contains(cli_version)),
        "availableChanges": changes.iter().map(|(path, _, description)| serde_json::json!({
            "file": path.display().to_string(),
            "description": description,
        })).collect::<Vec<_>>(),
        "applied": apply,
    });
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|error| format!("cannot format upgrade output: {error}"))?
        );
    } else {
        println!("keldstone CLI: {cli_version}");
        match &keldstone_version {
            Some(version) => println!("project keldstone dependency: {version}"),
            None => println!("project keldstone dependency: not found in package metadata"),
        }
        for (path, _, description) in &changes {
            println!("{}: {description}", path.display());
        }
        if changes.is_empty() {
            println!("no safe automatic migrations are available");
        }
    }
    if apply {
        for (path, content, _) in &changes {
            let backup = backup_path(path);
            fs::copy(path, &backup)
                .map_err(|error| format!("cannot back up {}: {error}", path.display()))?;
            backups.push(backup);
            fs::write(path, content)
                .map_err(|error| format!("cannot update {}: {error}", path.display()))?;
            println!("updated {}", path.display());
            if let Some(backup) = backups.last() {
                println!("backup: {}", backup.display());
            }
        }
    } else if check && !changes.is_empty() {
        return Err("upgrade migrations are available; run `keldstone upgrade --apply`".to_owned());
    }
    Ok(())
}

fn backup_path(path: &std::path::Path) -> PathBuf {
    let mut candidate = path.as_os_str().to_os_string();
    candidate.push(".bak");
    let mut candidate = PathBuf::from(candidate);
    let mut index = 1;
    while candidate.exists() {
        let mut next = path.as_os_str().to_os_string();
        next.push(format!(".bak.{index}"));
        candidate = PathBuf::from(next);
        index += 1;
    }
    candidate
}
