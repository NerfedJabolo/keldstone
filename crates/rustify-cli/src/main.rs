use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

const HELP: &str = "\
Rustify developer CLI

Usage:
  rustify new <name> [--template api|web|full]
  rustify dev [--bin <name>] [-- <app args...>]
  rustify jobs [-- <jobs args...>]
  rustify doctor [--json]
  rustify routes [manifest.json]
  rustify openapi [input.json] [--out openapi.json]
  rustify client [--manifest-v3|--manifest-v4|--manifest-v5] [manifest.json] [output.ts]

Commands:
  new       Create a starter project (api, web, or full template)
  dev       Run `cargo run` in the current project
  jobs      Run the project `src/bin/jobs.rs` job-admin binary
  doctor    Run project doctor checks or built-in environment checks
  routes    Print routes from a contract manifest or OpenAPI document
  openapi   Export or format an OpenAPI 3.1 document
  client    Generate a TypeScript client with `rustify-client-gen`

When a manifest/OpenAPI input is omitted, the CLI checks for a project
`src/bin/export.rs` exporter (it must support `--manifest`, `--manifest-v3`,
`--manifest-v4`, `--manifest-v5`, and `--openapi`) and then for `contract-manifest.json` /
`openapi.json` in the
current directory. `client --manifest-v3` asks the exporter for the v3 manifest
with multipart file fields; the default remains v2.
";

const API_FILES: &[(&str, &str)] = &[
    ("Cargo.toml", include_str!("../templates/api/Cargo.toml")),
    (".gitignore", include_str!("../templates/api/.gitignore")),
    (
        ".dockerignore",
        include_str!("../templates/api/.dockerignore"),
    ),
    ("README.md", include_str!("../templates/api/README.md")),
    ("Dockerfile", include_str!("../templates/api/Dockerfile")),
    ("src/lib.rs", include_str!("../templates/api/src/lib.rs")),
    ("src/main.rs", include_str!("../templates/api/src/main.rs")),
    (
        "src/bin/export.rs",
        include_str!("../templates/api/src/bin/export.rs"),
    ),
];

const WEB_FILES: &[(&str, &str)] = &[
    ("Cargo.toml", include_str!("../templates/web/Cargo.toml")),
    (".gitignore", include_str!("../templates/web/.gitignore")),
    (
        ".dockerignore",
        include_str!("../templates/web/.dockerignore"),
    ),
    ("README.md", include_str!("../templates/web/README.md")),
    ("Dockerfile", include_str!("../templates/web/Dockerfile")),
    ("src/lib.rs", include_str!("../templates/web/src/lib.rs")),
    ("src/main.rs", include_str!("../templates/web/src/main.rs")),
    (
        "src/bin/export.rs",
        include_str!("../templates/web/src/bin/export.rs"),
    ),
    (
        "public/index.html",
        include_str!("../templates/web/public/index.html"),
    ),
];

const FULL_FILES: &[(&str, &str)] = &[
    ("Cargo.toml", include_str!("../templates/full/Cargo.toml")),
    ("AGENTS.md", include_str!("../templates/full/AGENTS.md")),
    (".gitignore", include_str!("../templates/full/.gitignore")),
    (
        ".dockerignore",
        include_str!("../templates/full/.dockerignore"),
    ),
    ("README.md", include_str!("../templates/full/README.md")),
    (
        "config/default.toml",
        include_str!("../templates/full/config/default.toml"),
    ),
    ("Dockerfile", include_str!("../templates/full/Dockerfile")),
    ("src/lib.rs", include_str!("../templates/full/src/lib.rs")),
    ("src/main.rs", include_str!("../templates/full/src/main.rs")),
    (
        "src/bin/export.rs",
        include_str!("../templates/full/src/bin/export.rs"),
    ),
    (
        "src/bin/worker.rs",
        include_str!("../templates/full/src/bin/worker.rs"),
    ),
    (
        "src/bin/jobs.rs",
        include_str!("../templates/full/src/bin/jobs.rs"),
    ),
    (
        "src/bin/doctor.rs",
        include_str!("../templates/full/src/bin/doctor.rs"),
    ),
    (
        "migrations/0001_init.sql",
        include_str!("../templates/full/migrations/0001_init.sql"),
    ),
    (
        "templates/index.html",
        include_str!("../templates/full/templates/index.html"),
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Template {
    Api,
    Web,
    Full,
}

impl Template {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "api" => Ok(Self::Api),
            "web" => Ok(Self::Web),
            "full" => Ok(Self::Full),
            other => Err(format!(
                "unknown template `{other}`; expected `api`, `web`, or `full`"
            )),
        }
    }

    fn files(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Api => API_FILES,
            Self::Web => WEB_FILES,
            Self::Full => FULL_FILES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RouteRow {
    method: String,
    path: String,
    operation: String,
    summary: String,
}

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if args[0] == "-V" || args[0] == "--version" {
        println!("rustify {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let result = match args[0].as_str() {
        "new" => cmd_new(&args[1..]),
        "dev" => cmd_dev(&args[1..]),
        "jobs" => cmd_jobs(&args[1..]),
        "doctor" => cmd_doctor(&args[1..]),
        "routes" => cmd_routes(&args[1..]),
        "openapi" => cmd_openapi(&args[1..]),
        "client" => cmd_client(&args[1..]),
        other => Err(format!("unknown command `{other}`; run `rustify --help`")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rustify: {error}");
            ExitCode::FAILURE
        }
    }
}

fn cmd_new(args: &[String]) -> Result<(), String> {
    let mut name = None;
    let mut template = Template::Api;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--template" {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| "`--template` needs a value".to_owned())?;
            template = Template::parse(value)?;
        } else if let Some(value) = argument.strip_prefix("--template=") {
            template = Template::parse(value)?;
        } else if argument.starts_with('-') {
            return Err(format!("unexpected option `{argument}`"));
        } else if name.is_some() {
            return Err("`rustify new` accepts one project name".to_owned());
        } else {
            name = Some(argument.clone());
        }
        index += 1;
    }
    let name =
        name.ok_or_else(|| "usage: rustify new <name> [--template api|web|full]".to_owned())?;
    validate_package_name(&name)?;
    let target = PathBuf::from(&name);
    create_project(&target, &name, template)?;
    println!(
        "Created {name} ({} template)",
        match template {
            Template::Api => "api",
            Template::Web => "web",
            Template::Full => "full",
        }
    );
    println!("Next:");
    println!("  cd {name}");
    println!("  rustify dev");
    Ok(())
}

fn validate_package_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err("project name must not be empty".to_owned());
    };
    if !first.is_ascii_alphabetic() {
        return Err("project name must start with an ASCII letter".to_owned());
    }
    if !chars
        .all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_')
    {
        return Err("project name may contain only ASCII letters, digits, `-`, and `_`".to_owned());
    }
    Ok(())
}

fn create_project(target: &Path, package: &str, template: Template) -> Result<(), String> {
    if target.exists() {
        return Err(format!(
            "target directory `{}` already exists",
            target.display()
        ));
    }
    let crate_name = package.replace('-', "_");
    for (relative, source) in template.files() {
        let path = target.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        let rendered = source
            .replace("__PACKAGE__", package)
            .replace("__CRATE__", &crate_name);
        fs::write(&path, rendered)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    Ok(())
}

fn cmd_dev(args: &[String]) -> Result<(), String> {
    let mut bin = None;
    let mut app_args = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--bin" => {
                index += 1;
                bin = Some(
                    args.get(index)
                        .ok_or_else(|| "`--bin` needs a value".to_owned())?
                        .clone(),
                );
            }
            "--" => {
                app_args = args[index + 1..].to_vec();
                break;
            }
            other => return Err(format!("unexpected `dev` argument `{other}`")),
        }
        index += 1;
    }

    let mut command = Command::new("cargo");
    command.arg("run");
    if let Some(bin) = bin {
        command.arg("--bin").arg(bin);
    }
    if !app_args.is_empty() {
        command.arg("--").args(app_args);
    }
    let status = command
        .status()
        .map_err(|error| format!("failed to run cargo: {error}"))?;
    if !status.success() {
        return Err(format!("cargo run failed with {status}"));
    }
    Ok(())
}

fn cmd_jobs(args: &[String]) -> Result<(), String> {
    if args
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        return Err("usage: rustify jobs [-- <list|get|retry|cancel|purge> ...]".to_owned());
    }
    if !Path::new("src/bin/jobs.rs").exists() && !Path::new("src/bin/jobs/main.rs").exists() {
        return Err(
            "no project `src/bin/jobs.rs` found; add a jobs admin binary (see the full starter)"
                .to_owned(),
        );
    }
    let mut command = Command::new("cargo");
    command.arg("run").arg("--quiet").arg("--bin").arg("jobs");
    if !args.is_empty() {
        command.arg("--").args(args);
    }
    let status = command
        .status()
        .map_err(|error| format!("failed to run cargo: {error}"))?;
    if !status.success() {
        return Err(format!("cargo run --bin jobs failed with {status}"));
    }
    Ok(())
}

fn cmd_doctor(args: &[String]) -> Result<(), String> {
    let json = args.iter().any(|argument| argument == "--json");
    if args
        .iter()
        .any(|argument| argument != "--json" && argument != "-h" && argument != "--help")
    {
        return Err("usage: rustify doctor [--json]".to_owned());
    }
    if args
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        return Err("usage: rustify doctor [--json]".to_owned());
    }
    if Path::new("src/bin/doctor.rs").exists() || Path::new("src/bin/doctor/main.rs").exists() {
        let mut command = Command::new("cargo");
        command.arg("run").arg("--quiet").arg("--bin").arg("doctor");
        if json {
            command.arg("--").arg("--json");
        }
        let status = command
            .status()
            .map_err(|error| format!("failed to run cargo: {error}"))?;
        if !status.success() {
            return Err(format!("project doctor failed with {status}"));
        }
        return Ok(());
    }

    let mut checks = Vec::new();
    let mut failed = false;
    let cargo_manifest = Path::new("Cargo.toml").exists();
    checks.push(("project Cargo.toml", cargo_manifest, "Cargo.toml not found"));
    failed |= !cargo_manifest;
    let addr = env::var("RUSTIFY_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    let addr_ok = addr.parse::<std::net::SocketAddr>().is_ok();
    checks.push((
        "RUSTIFY_ADDR",
        addr_ok,
        "RUSTIFY_ADDR is not a socket address",
    ));
    failed |= !addr_ok;
    let config = Path::new("config/default.toml").exists();
    checks.push((
        "config/default.toml",
        config,
        "optional config file is absent",
    ));
    let cargo_ok = Command::new("cargo")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    checks.push(("cargo toolchain", cargo_ok, "cargo is not available"));
    failed |= !cargo_ok;
    if json {
        let results = checks
            .iter()
            .map(|(name, ok, message)| {
                serde_json::json!({
                    "name": name,
                    "ok": ok,
                    "message": if *ok { "" } else { *message }
                })
            })
            .collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": !failed,
                "checks": results
            }))
            .map_err(|error| format!("cannot format doctor output: {error}"))?
        );
    } else {
        for (name, ok, message) in checks {
            if ok {
                println!("ok   {name}");
            } else {
                println!("fail {name}: {message}");
            }
        }
    }
    if failed {
        return Err("doctor checks failed".to_owned());
    }
    Ok(())
}

fn cmd_routes(args: &[String]) -> Result<(), String> {
    if args
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        return Err("usage: rustify routes [manifest.json]".to_owned());
    }
    if args.len() > 1 {
        return Err("usage: rustify routes [manifest.json]".to_owned());
    }
    let bytes = match args.first() {
        Some(path) => fs::read(path).map_err(|error| format!("cannot read {path}: {error}"))?,
        None => load_default("--manifest")?,
    };
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("invalid JSON: {error}"))?;
    let rows = parse_routes(&value)?;
    print!("{}", render_routes(&rows));
    Ok(())
}

fn cmd_openapi(args: &[String]) -> Result<(), String> {
    let mut input = None;
    let mut output = PathBuf::from("openapi.json");
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--out" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "`--out` needs a value".to_owned())?;
                output = PathBuf::from(value);
            }
            "-h" | "--help" => {
                return Err("usage: rustify openapi [input.json] [--out openapi.json]".to_owned());
            }
            argument if argument.starts_with('-') => {
                return Err(format!("unexpected option `{argument}`"));
            }
            argument => {
                if input.is_some() {
                    return Err(
                        "usage: rustify openapi [input.json] [--out openapi.json]".to_owned()
                    );
                }
                input = Some(argument.to_owned());
            }
        }
        index += 1;
    }

    let bytes = match input {
        Some(path) => fs::read(&path).map_err(|error| format!("cannot read {path}: {error}"))?,
        None => load_default("--openapi")?,
    };
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("invalid JSON: {error}"))?;
    let path_count = validate_openapi(&value)?;
    let mut pretty = serde_json::to_string_pretty(&value)
        .map_err(|error| format!("cannot format OpenAPI: {error}"))?;
    pretty.push('\n');

    if output == Path::new("-") {
        print!("{pretty}");
    } else {
        if let Some(parent) = output.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        fs::write(&output, pretty)
            .map_err(|error| format!("cannot write {}: {error}", output.display()))?;
        eprintln!("wrote {} ({path_count} paths)", output.display());
    }
    Ok(())
}

type ParsedClientArgs = (bool, bool, bool, Option<String>, Option<String>);

fn parse_client_args(args: &[String]) -> Result<ParsedClientArgs, String> {
    let manifest_v3 = args.iter().any(|argument| argument == "--manifest-v3");
    let manifest_v4 = args.iter().any(|argument| argument == "--manifest-v4");
    let manifest_v5 = args.iter().any(|argument| argument == "--manifest-v5");
    let selected = usize::from(manifest_v3) + usize::from(manifest_v4) + usize::from(manifest_v5);
    if selected > 1 {
        return Err(
            "`--manifest-v3`, `--manifest-v4`, and `--manifest-v5` are mutually exclusive"
                .to_owned(),
        );
    }
    let positional = args
        .iter()
        .filter(|argument| {
            !matches!(
                argument.as_str(),
                "--manifest-v3" | "--manifest-v4" | "--manifest-v5"
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    if positional
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        return Err(
            "usage: rustify client [--manifest-v3|--manifest-v4|--manifest-v5] [manifest.json] [output.ts]"
                .to_owned(),
        );
    }
    let (manifest, output) = match positional.as_slice() {
        [] => (None, None),
        [one] if one.ends_with(".ts") => (None, Some(one.clone())),
        [one] => (Some(one.clone()), None),
        [manifest, output] => (Some(manifest.clone()), Some(output.clone())),
        _ => {
            return Err(
                "usage: rustify client [--manifest-v3|--manifest-v4|--manifest-v5] [manifest.json] [output.ts]"
                    .to_owned(),
            );
        }
    };
    Ok((manifest_v3, manifest_v4, manifest_v5, manifest, output))
}

fn cmd_client(args: &[String]) -> Result<(), String> {
    let (manifest_v3, manifest_v4, manifest_v5, manifest, output) = parse_client_args(args)?;

    let mut temporary = None;
    let manifest = match manifest {
        Some(path) => PathBuf::from(path),
        None if has_export_bin() => {
            let flag = if manifest_v5 {
                "--manifest-v5"
            } else if manifest_v4 {
                "--manifest-v4"
            } else if manifest_v3 {
                "--manifest-v3"
            } else {
                "--manifest"
            };
            let bytes = run_export(flag)?;
            let temp = TemporaryFile::write(&bytes)?;
            let path = temp.path.clone();
            temporary = Some(temp);
            path
        }
        None if Path::new("contract-manifest.json").exists() => {
            PathBuf::from("contract-manifest.json")
        }
        None => {
            return Err(
                "no manifest given and no project `src/bin/export.rs` or `contract-manifest.json` found"
                    .to_owned(),
            );
        }
    };

    let mut command = client_generator_command()?;
    command.arg(&manifest);
    if let Some(output) = output {
        command.arg(output);
    }
    let status = command
        .status()
        .map_err(|error| format!("failed to run rustify-client-gen: {error}"))?;
    drop(temporary);
    if !status.success() {
        return Err(format!("client generator failed with {status}"));
    }
    Ok(())
}

fn client_generator_command() -> Result<Command, String> {
    if let Some(value) = env::var_os("RUSTIFY_CLIENT_GEN") {
        return Ok(Command::new(value));
    }
    let local = PathBuf::from("node_modules/.bin/rustify-client-gen");
    if local.exists() {
        return Ok(Command::new(local));
    }
    let dist = PathBuf::from("packages/client/dist/cli.js");
    if dist.exists() {
        let mut command = Command::new("node");
        command.arg(dist);
        return Ok(command);
    }
    Ok(Command::new("rustify-client-gen"))
}

fn has_export_bin() -> bool {
    Path::new("src/bin/export.rs").exists() || Path::new("src/bin/export/main.rs").exists()
}

fn run_export(flag: &str) -> Result<Vec<u8>, String> {
    let output = Command::new("cargo")
        .args(["run", "--quiet", "--bin", "export", "--", flag])
        .output()
        .map_err(|error| format!("failed to run project export command: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "project export command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

fn load_default(flag: &'static str) -> Result<Vec<u8>, String> {
    if has_export_bin() {
        return run_export(flag);
    }
    let fallbacks: &[&str] = if flag == "--openapi" {
        &["openapi.json"]
    } else {
        &["contract-manifest.json", "openapi.json"]
    };
    for fallback in fallbacks {
        if let Ok(bytes) = fs::read(fallback) {
            return Ok(bytes);
        }
    }
    Err(format!(
        "no project `src/bin/export.rs` found and none of {} could be read",
        fallbacks.join(", ")
    ))
}

fn parse_routes(value: &Value) -> Result<Vec<RouteRow>, String> {
    if let Some(routes) = value.get("routes").and_then(Value::as_array) {
        return routes
            .iter()
            .map(|route| {
                Ok(RouteRow {
                    method: required_string(route, "method")?,
                    path: required_string(route, "path")?,
                    operation: route
                        .get("operationId")
                        .and_then(Value::as_str)
                        .unwrap_or("-")
                        .to_owned(),
                    summary: route
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                })
            })
            .collect();
    }
    if let Some(paths) = value.get("paths").and_then(Value::as_object) {
        let mut rows = Vec::new();
        for (path, item) in paths {
            let Some(item) = item.as_object() else {
                continue;
            };
            for method in [
                "get", "post", "put", "patch", "delete", "head", "options", "trace",
            ] {
                let Some(operation) = item.get(method) else {
                    continue;
                };
                rows.push(RouteRow {
                    method: method.to_ascii_uppercase(),
                    path: path.clone(),
                    operation: operation
                        .get("operationId")
                        .and_then(Value::as_str)
                        .unwrap_or("-")
                        .to_owned(),
                    summary: operation
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                });
            }
        }
        rows.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.method.cmp(&right.method))
        });
        return Ok(rows);
    }
    Err("JSON is neither a contract manifest nor an OpenAPI document with paths".to_owned())
}

fn required_string(value: &Value, field: &str) -> Result<String, String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("route is missing string field `{field}`"))
}

fn render_routes(rows: &[RouteRow]) -> String {
    if rows.is_empty() {
        return "no routes found\n".to_owned();
    }
    let method_width = rows
        .iter()
        .map(|row| row.method.len())
        .max()
        .unwrap_or(6)
        .max(6);
    let path_width = rows
        .iter()
        .map(|row| row.path.len())
        .max()
        .unwrap_or(4)
        .max(4);
    let operation_width = rows
        .iter()
        .map(|row| row.operation.len())
        .max()
        .unwrap_or(9)
        .max(9);
    let mut output = format!(
        "{:<method_width$}  {:<path_width$}  {:<operation_width$}  SUMMARY\n",
        "METHOD", "PATH", "OPERATION"
    );
    for row in rows {
        output.push_str(&format!(
            "{:<method_width$}  {:<path_width$}  {:<operation_width$}  {}\n",
            row.method, row.path, row.operation, row.summary
        ));
    }
    output
}

fn validate_openapi(value: &Value) -> Result<usize, String> {
    let version = value
        .get("openapi")
        .and_then(Value::as_str)
        .ok_or_else(|| "not an OpenAPI document: missing `openapi` field".to_owned())?;
    if !version.starts_with("3.1") {
        return Err(format!(
            "unsupported OpenAPI version `{version}`; expected 3.1.x"
        ));
    }
    Ok(value
        .get("paths")
        .and_then(Value::as_object)
        .map_or(0, serde_json::Map::len))
}

struct TemporaryFile {
    path: PathBuf,
}

impl TemporaryFile {
    fn write(bytes: &[u8]) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "rustify-manifest-{}-{stamp}.json",
            std::process::id()
        ));
        fs::write(&path, bytes)
            .map_err(|error| format!("cannot write temporary manifest: {error}"))?;
        Ok(Self { path })
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn temp_target(name: &str) -> PathBuf {
        let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
        env::temp_dir().join(format!(
            "rustify-cli-test-{}-{suffix}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn new_api_project_writes_expected_files() {
        let target = temp_target("api");
        create_project(&target, "demo-api", Template::Api).unwrap();
        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap();
        assert!(cargo.contains("name = \"demo-api\""));
        assert!(cargo.contains("features = [\"batteries\"]"));
        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap();
        assert!(lib.contains("pub fn app() -> App<()>"));
        let main = fs::read_to_string(target.join("src/main.rs")).unwrap();
        assert!(main.contains("demo_api::app()"));
        let export = fs::read_to_string(target.join("src/bin/export.rs")).unwrap();
        assert!(target.join("src/bin/export.rs").exists());
        assert!(export.contains("--manifest-v3"));
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn new_web_project_includes_static_assets() {
        let target = temp_target("web");
        create_project(&target, "demo-web", Template::Web).unwrap();
        assert!(target.join("public/index.html").exists());
        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap();
        assert!(lib.contains("serve_static"));
        assert!(lib.contains("/health/live"));
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn new_full_project_includes_sqlx_and_template_files() {
        let target = temp_target("full");
        create_project(&target, "demo-full", Template::Full).unwrap();
        assert!(target.join("migrations/0001_init.sql").exists());
        assert!(target.join("templates/index.html").exists());
        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap();
        assert!(cargo.contains("rustify-sqlx"));
        assert!(cargo.contains("rustify-templates"));
        assert!(cargo.contains("rustify-jobs"));
        assert!(target.join("src/bin/worker.rs").exists());
        assert!(target.join("src/bin/jobs.rs").exists());
        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap();
        assert!(lib.contains("Askama"));
        assert!(lib.contains("load_users"));
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn invalid_package_names_are_rejected() {
        assert!(validate_package_name("1bad").is_err());
        assert!(validate_package_name("bad name").is_err());
        assert!(validate_package_name("good-name").is_ok());
    }

    #[test]
    fn client_flag_parses_manifest_v3_and_positional_arguments() {
        let (v3, v4, v5, manifest, output) =
            parse_client_args(&["--manifest-v3".to_owned(), "out.ts".to_owned()]).unwrap();
        assert!(v3);
        assert!(!v4);
        assert!(!v5);
        assert_eq!(manifest, None);
        assert_eq!(output.as_deref(), Some("out.ts"));

        let (v3, v4, v5, manifest, output) =
            parse_client_args(&["manifest.json".to_owned(), "client.ts".to_owned()]).unwrap();
        assert!(!v3);
        assert!(!v4);
        assert!(!v5);
        assert_eq!(manifest.as_deref(), Some("manifest.json"));
        assert_eq!(output.as_deref(), Some("client.ts"));
        assert!(parse_client_args(&["--help".to_owned()]).is_err());

        let (v3, v4, v5, _, _) =
            parse_client_args(&["--manifest-v5".to_owned(), "out.ts".to_owned()]).unwrap();
        assert!(!v3 && !v4 && v5);
        assert!(
            parse_client_args(&["--manifest-v4".to_owned(), "--manifest-v5".to_owned()]).is_err()
        );
    }

    #[test]
    fn routes_parse_manifest_v2_and_openapi() {
        let manifest = serde_json::json!({
            "version": 2,
            "routes": [
                {"method":"GET","path":"/users/{id}","operationId":"getUser","summary":"Get a user"}
            ]
        });
        let rows = parse_routes(&manifest).unwrap();
        assert_eq!(
            rows,
            vec![RouteRow {
                method: "GET".to_owned(),
                path: "/users/{id}".to_owned(),
                operation: "getUser".to_owned(),
                summary: "Get a user".to_owned(),
            }]
        );

        let openapi = serde_json::json!({
            "openapi": "3.1.0",
            "paths": {
                "/users/{id}": {"get": {"operationId": "getUser"}}
            }
        });
        let rows = parse_routes(&openapi).unwrap();
        assert_eq!(rows[0].method, "GET");
        assert_eq!(rows[0].operation, "getUser");
        let table = render_routes(&rows);
        assert!(table.contains("GET"));
        assert!(table.contains("/users/{id}"));
    }

    #[test]
    fn openapi_validation_checks_version() {
        assert_eq!(
            validate_openapi(&serde_json::json!({"openapi":"3.1.0","paths":{"/a":{}}})).unwrap(),
            1
        );
        assert!(validate_openapi(&serde_json::json!({"openapi":"3.0.0"})).is_err());
    }
}
