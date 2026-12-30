use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::Value;

pub(crate) const USAGE: &str = "usage: keldstone dev [--bin <name>] [--no-watch] [--frontend|--no-frontend] [--env-file <path>] [-- <app args...>]";
const POLL_INTERVAL: Duration = Duration::from_millis(350);
const WATCH_ENTRIES: &[&str] = &[
    "src",
    "Cargo.toml",
    "build.rs",
    "config",
    "templates",
    "migrations",
    ".cargo",
    ".env",
];
const IGNORED_DIRS: &[&str] = &["target", ".git", "node_modules"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct DevArgs {
    bin: Option<String>,
    app_args: Vec<String>,
    watch: bool,
    frontend: Option<bool>,
    env_file: Option<PathBuf>,
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let args = parse_dev_args(args)?;
    let mut environment = load_dev_environment(args.env_file.as_deref())?;
    if args.watch {
        watch(&args, &mut environment)
    } else {
        run_once(&args, &environment)
    }
}

fn load_dev_environment(explicit: Option<&Path>) -> Result<BTreeMap<String, String>, String> {
    let (path, is_explicit) = match explicit {
        Some(path) => (path, true),
        None => (Path::new(".env"), false),
    };
    let file = crate::dotenv::read_file(path, is_explicit)?;
    Ok(crate::dotenv::apply_process_precedence(&file, |key| {
        env::var_os(key).is_some()
    }))
}

fn apply_environment(command: &mut Command, environment: &BTreeMap<String, String>) {
    for (key, value) in environment {
        command.env(key, value);
    }
}

fn parse_dev_args(args: &[String]) -> Result<DevArgs, String> {
    let mut bin = None;
    let mut app_args = Vec::new();
    let mut watch = true;
    let mut frontend = None;
    let mut frontend_set = false;
    let mut env_file = None;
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
            "--env-file" => {
                index += 1;
                env_file = Some(PathBuf::from(
                    args.get(index)
                        .ok_or_else(|| "`--env-file` needs a path".to_owned())?,
                ));
            }
            "--no-watch" => watch = false,
            "--frontend" => {
                if frontend_set && frontend != Some(true) {
                    return Err(
                        "`--frontend` and `--no-frontend` are mutually exclusive".to_owned()
                    );
                }
                frontend = Some(true);
                frontend_set = true;
            }
            "--no-frontend" => {
                if frontend_set && frontend != Some(false) {
                    return Err(
                        "`--frontend` and `--no-frontend` are mutually exclusive".to_owned()
                    );
                }
                frontend = Some(false);
                frontend_set = true;
            }
            "-h" | "--help" => return Err(USAGE.to_owned()),
            "--" => {
                app_args = args[index + 1..].to_vec();
                break;
            }
            other if other.starts_with("--env-file=") => {
                env_file = Some(PathBuf::from(&other["--env-file=".len()..]));
            }
            other => return Err(format!("unexpected `dev` argument `{other}`")),
        }
        index += 1;
    }
    Ok(DevArgs {
        bin,
        app_args,
        watch,
        frontend,
        env_file,
    })
}

fn cargo_run_command(args: &DevArgs, environment: &BTreeMap<String, String>) -> Command {
    let mut command = Command::new("cargo");
    command.arg("run");
    if let Some(bin) = &args.bin {
        command.arg("--bin").arg(bin);
    }
    if !args.app_args.is_empty() {
        command.arg("--").args(&args.app_args);
    }
    apply_environment(&mut command, environment);
    command
}

fn run_once(args: &DevArgs, environment: &BTreeMap<String, String>) -> Result<(), String> {
    let root =
        env::current_dir().map_err(|error| format!("cannot resolve project directory: {error}"))?;
    let _frontend = start_frontend(&root, args.frontend);
    let status = cargo_run_command(args, environment)
        .status()
        .map_err(|error| format!("failed to run cargo: {error}"))?;
    if !status.success() {
        return Err(format!("cargo run failed with {status}"));
    }
    Ok(())
}

fn watch(args: &DevArgs, environment: &mut BTreeMap<String, String>) -> Result<(), String> {
    let root =
        env::current_dir().map_err(|error| format!("cannot resolve project directory: {error}"))?;
    let _frontend = start_frontend(&root, args.frontend);
    let env_file = args.env_file.as_deref().unwrap_or(Path::new(".env"));
    let mut snapshot = collect_watch_snapshot_with_env(&root, Some(env_file));
    eprintln!("keldstone dev: watching project changes; press Ctrl+C to stop");

    loop {
        *environment = load_dev_environment(args.env_file.as_deref())?;
        let bin = match resolve_bin(&root, args.bin.as_deref()) {
            Ok(bin) => bin,
            Err(error) => {
                eprintln!("keldstone dev: {error}");
                snapshot = wait_for_change(&root, &snapshot, env_file);
                continue;
            }
        };

        eprintln!("keldstone dev: building `{bin}`");
        let build = build_binary(&root, &bin, environment);
        let after_build = collect_watch_snapshot_with_env(&root, Some(env_file));
        let executable = match build {
            Ok(executable) => executable,
            Err(error) => {
                if after_build != snapshot {
                    snapshot = wait_for_stable(&root, after_build, env_file);
                    continue;
                }
                eprintln!("keldstone dev: {error}; waiting for changes");
                snapshot = wait_for_change(&root, &snapshot, env_file);
                continue;
            }
        };
        if after_build != snapshot {
            snapshot = wait_for_stable(&root, after_build, env_file);
            continue;
        }
        snapshot = after_build;

        eprintln!("keldstone dev: running {}", executable.display());
        let mut app = RunningChild::new(spawn_app(&executable, &args.app_args, environment)?);
        loop {
            thread::sleep(POLL_INTERVAL);
            let next = collect_watch_snapshot_with_env(&root, Some(env_file));
            if next != snapshot {
                eprintln!("keldstone dev: change detected; restarting");
                drop(app);
                snapshot = wait_for_stable(&root, next, env_file);
                break;
            }
            if let Some(status) = app.try_wait()? {
                if status.success() {
                    eprintln!("keldstone dev: application exited");
                    return Ok(());
                }
                eprintln!("keldstone dev: application exited with {status}; waiting for changes");
                drop(app);
                snapshot = wait_for_change(&root, &snapshot, env_file);
                break;
            }
        }
    }
}

fn wait_for_change(root: &Path, baseline: &WatchSnapshot, env_file: &Path) -> WatchSnapshot {
    loop {
        thread::sleep(POLL_INTERVAL);
        let next = collect_watch_snapshot_with_env(root, Some(env_file));
        if next != *baseline {
            return wait_for_stable(root, next, env_file);
        }
    }
}

fn wait_for_stable(root: &Path, mut candidate: WatchSnapshot, env_file: &Path) -> WatchSnapshot {
    loop {
        thread::sleep(POLL_INTERVAL);
        let next = collect_watch_snapshot_with_env(root, Some(env_file));
        if next == candidate {
            return candidate;
        }
        candidate = next;
    }
}

fn spawn_app(
    executable: &Path,
    args: &[String],
    environment: &BTreeMap<String, String>,
) -> Result<Child, String> {
    let mut command = Command::new(executable);
    command.args(args);
    apply_environment(&mut command, environment);
    command
        .spawn()
        .map_err(|error| format!("failed to run {}: {error}", executable.display()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PackageManager {
    Pnpm,
    Yarn,
    Bun,
    Npm,
}

fn package_manager_command(manager: PackageManager) -> (&'static str, &'static [&'static str]) {
    match manager {
        PackageManager::Pnpm => ("pnpm", &["run", "dev"]),
        PackageManager::Yarn => ("yarn", &["run", "dev"]),
        PackageManager::Bun => ("bun", &["run", "dev"]),
        PackageManager::Npm => ("npm", &["run", "dev"]),
    }
}

fn detect_package_manager(frontend_dir: &Path, project_root: &Path) -> PackageManager {
    let has = |name: &str| frontend_dir.join(name).exists() || project_root.join(name).exists();
    if has("pnpm-lock.yaml") {
        PackageManager::Pnpm
    } else if has("yarn.lock") {
        PackageManager::Yarn
    } else if has("bun.lockb") || has("bun.lock") {
        PackageManager::Bun
    } else {
        PackageManager::Npm
    }
}

struct FrontendChild {
    child: Child,
}

impl Drop for FrontendChild {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn resolve_frontend(root: &Path, choice: Option<bool>) -> Result<Option<PathBuf>, String> {
    let directory = root.join("frontend");
    let has_package = directory.join("package.json").is_file();
    match choice {
        Some(false) => Ok(None),
        Some(true) if !has_package => {
            Err("`--frontend` was requested but `frontend/package.json` was not found".to_owned())
        }
        Some(true) => Ok(Some(directory)),
        None if has_package => Ok(Some(directory)),
        None => Ok(None),
    }
}

fn start_frontend(root: &Path, choice: Option<bool>) -> Option<FrontendChild> {
    let directory = match resolve_frontend(root, choice) {
        Ok(Some(directory)) => directory,
        Ok(None) => return None,
        Err(error) => {
            eprintln!("keldstone dev: {error}");
            return None;
        }
    };
    let manager = detect_package_manager(&directory, root);
    let (program, command_args) = package_manager_command(manager);
    let mut command = Command::new(program);
    command
        .args(command_args)
        .current_dir(&directory)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    match command.spawn() {
        Ok(child) => {
            eprintln!(
                "keldstone dev: starting frontend with `{program} {}` in {}",
                command_args.join(" "),
                directory.display()
            );
            Some(FrontendChild { child })
        }
        Err(error) => {
            eprintln!(
                "keldstone dev: cannot start frontend `{program}`: {error}; continuing without Vite"
            );
            None
        }
    }
}

struct RunningChild {
    child: Child,
}

impl RunningChild {
    fn new(child: Child) -> Self {
        Self { child }
    }

    fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>, String> {
        self.child
            .try_wait()
            .map_err(|error| format!("failed to check application process: {error}"))
    }
}

impl Drop for RunningChild {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

fn resolve_bin(root: &Path, requested: Option<&str>) -> Result<String, String> {
    let manifest = root.join("Cargo.toml");
    let output = Command::new("cargo")
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .current_dir(root)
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
    resolve_bin_from_metadata(&metadata, requested, &manifest)
}

fn resolve_bin_from_metadata(
    metadata: &Value,
    requested: Option<&str>,
    manifest: &Path,
) -> Result<String, String> {
    let packages = metadata
        .get("packages")
        .and_then(Value::as_array)
        .ok_or_else(|| "cargo metadata did not return packages".to_owned())?;
    let package = packages
        .iter()
        .find(|package| {
            package
                .get("manifest_path")
                .and_then(Value::as_str)
                .is_some_and(|path| same_path(Path::new(path), manifest))
        })
        .ok_or_else(|| "could not find the current package in cargo metadata".to_owned())?;
    let bins = package
        .get("targets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|target| {
            target
                .get("kind")
                .and_then(Value::as_array)
                .is_some_and(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("bin")))
        })
        .filter_map(|target| target.get("name").and_then(Value::as_str))
        .collect::<Vec<_>>();
    if bins.is_empty() {
        return Err("cargo metadata found no binary target".to_owned());
    }
    if let Some(requested) = requested {
        if bins.contains(&requested) {
            return Ok(requested.to_owned());
        }
        return Err(format!(
            "binary `{requested}` not found; available binaries: {}",
            bins.join(", ")
        ));
    }
    if let Some(default_run) = package.get("default_run").and_then(Value::as_str)
        && bins.contains(&default_run)
    {
        return Ok(default_run.to_owned());
    }
    if bins.len() == 1 {
        return Ok(bins[0].to_owned());
    }
    Err(format!(
        "multiple binaries found ({}); choose one with `--bin <name>`",
        bins.join(", ")
    ))
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn build_binary(
    root: &Path,
    bin: &str,
    environment: &BTreeMap<String, String>,
) -> Result<PathBuf, String> {
    let manifest = root.join("Cargo.toml");
    let mut command = Command::new("cargo");
    command
        .arg("build")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--bin")
        .arg(bin)
        .arg("--message-format=json-render-diagnostics")
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    apply_environment(&mut command, environment);
    let child = command
        .spawn()
        .map_err(|error| format!("failed to run cargo build: {error}"))?;
    let output = child
        .wait_with_output()
        .map_err(|error| format!("failed to wait for cargo build: {error}"))?;
    if !output.status.success() {
        return Err(format!("cargo build failed with {}", output.status));
    }
    find_executable(&output.stdout, bin)
        .ok_or_else(|| format!("cargo build did not report an executable for `{bin}`"))
}

fn find_executable(stdout: &[u8], bin: &str) -> Option<PathBuf> {
    let mut executable = None;
    for line in String::from_utf8_lossy(stdout).lines() {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if message.get("reason").and_then(Value::as_str) != Some("compiler-artifact") {
            continue;
        }
        let Some(target) = message.get("target") else {
            continue;
        };
        let is_bin = target
            .get("kind")
            .and_then(Value::as_array)
            .is_some_and(|kinds| kinds.iter().any(|kind| kind.as_str() == Some("bin")));
        if !is_bin || target.get("name").and_then(Value::as_str) != Some(bin) {
            continue;
        }
        if let Some(path) = message.get("executable").and_then(Value::as_str) {
            executable = Some(PathBuf::from(path));
        }
    }
    executable
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WatchSnapshot {
    files: BTreeMap<PathBuf, FileFingerprint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    modified: Option<SystemTime>,
}

fn collect_watch_snapshot(root: &Path) -> WatchSnapshot {
    let mut files = BTreeMap::new();
    for entry in WATCH_ENTRIES {
        let path = root.join(entry);
        if path.is_file() {
            record_file(&path, root, &mut files);
        } else if path.is_dir() {
            walk_watch_dir(&path, root, &mut files);
        }
    }
    WatchSnapshot { files }
}

fn collect_watch_snapshot_with_env(root: &Path, env_file: Option<&Path>) -> WatchSnapshot {
    let mut snapshot = collect_watch_snapshot(root);
    if let Some(env_file) = env_file {
        let path = if env_file.is_absolute() {
            env_file.to_path_buf()
        } else {
            root.join(env_file)
        };
        record_file(&path, root, &mut snapshot.files);
    }
    snapshot
}

pub(crate) fn project_snapshot(root: &Path) -> WatchSnapshot {
    collect_watch_snapshot(root)
}

fn walk_watch_dir(dir: &Path, root: &Path, files: &mut BTreeMap<PathBuf, FileFingerprint>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            let name = entry.file_name();
            if IGNORED_DIRS
                .iter()
                .any(|ignored| name.to_string_lossy() == *ignored)
            {
                continue;
            }
            walk_watch_dir(&path, root, files);
        } else if file_type.is_file() {
            record_file(&path, root, files);
        }
    }
}

fn record_file(path: &Path, root: &Path, files: &mut BTreeMap<PathBuf, FileFingerprint>) {
    let Ok(metadata) = fs::metadata(path) else {
        return;
    };
    if !metadata.is_file() {
        return;
    }
    let relative = path.strip_prefix(root).unwrap_or(path).to_path_buf();
    files.insert(
        relative,
        FileFingerprint {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(name: &str) -> PathBuf {
        let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
        env::temp_dir().join(format!(
            "keldstone-dev-test-{}-{suffix}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn dev_arguments_default_to_watch_and_forward_app_args() {
        let parsed = parse_dev_args(&[]).unwrap();
        assert!(parsed.watch);
        assert_eq!(parsed.bin, None);

        let parsed = parse_dev_args(&[
            "--bin".to_owned(),
            "worker".to_owned(),
            "--no-watch".to_owned(),
            "--".to_owned(),
            "--help".to_owned(),
        ])
        .unwrap();
        assert!(!parsed.watch);
        assert_eq!(parsed.bin.as_deref(), Some("worker"));
        assert_eq!(parsed.app_args, ["--help"]);
        assert!(parse_dev_args(&["--help".to_owned()]).is_err());
        assert!(parse_dev_args(&["--unknown".to_owned()]).is_err());
    }

    #[test]
    fn frontend_flags_and_package_manager_detection() {
        let parsed = parse_dev_args(&["--frontend".to_owned()]).unwrap();
        assert_eq!(parsed.frontend, Some(true));
        let parsed = parse_dev_args(&["--no-frontend".to_owned()]).unwrap();
        assert_eq!(parsed.frontend, Some(false));
        assert!(parse_dev_args(&["--frontend".to_owned(), "--no-frontend".to_owned()]).is_err());
        let root = temp_dir("frontend-detect");
        let frontend = root.join("frontend");
        fs::create_dir_all(&frontend).unwrap();
        fs::write(frontend.join("pnpm-lock.yaml"), "").unwrap();
        assert_eq!(
            detect_package_manager(&frontend, &root),
            PackageManager::Pnpm
        );
        fs::remove_file(frontend.join("pnpm-lock.yaml")).unwrap();
        fs::write(root.join("yarn.lock"), "").unwrap();
        assert_eq!(
            detect_package_manager(&frontend, &root),
            PackageManager::Yarn
        );
        fs::remove_file(root.join("yarn.lock")).unwrap();
        assert_eq!(
            detect_package_manager(&frontend, &root),
            PackageManager::Npm
        );
        fs::write(frontend.join("package.json"), "{}").unwrap();
        assert_eq!(
            resolve_frontend(&root, None).unwrap(),
            Some(frontend.clone())
        );
        assert_eq!(resolve_frontend(&root, Some(false)).unwrap(), None);
        fs::remove_file(frontend.join("package.json")).unwrap();
        assert!(resolve_frontend(&root, Some(true)).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn watch_snapshot_detects_input_changes_and_ignores_build_output() {
        let root = temp_dir("snapshot");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("src/lib.rs"), "one").unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        fs::write(root.join("target/ignored.txt"), "ignored").unwrap();
        let baseline = collect_watch_snapshot(&root);

        fs::write(root.join("target/ignored.txt"), "ignored but larger").unwrap();
        assert_eq!(collect_watch_snapshot(&root), baseline);

        fs::write(root.join("src/lib.rs"), "one but longer").unwrap();
        let changed = collect_watch_snapshot(&root);
        assert_ne!(changed, baseline);
        assert!(changed.files.contains_key(Path::new("src/lib.rs")));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn metadata_resolution_prefers_requested_or_default_bin() {
        let manifest = temp_dir("metadata/Cargo.toml");
        fs::create_dir_all(manifest.parent().unwrap()).unwrap();
        fs::write(&manifest, "[package]\nname = \"demo\"\n").unwrap();
        let metadata = serde_json::json!({
            "packages": [{
                "manifest_path": manifest,
                "default_run": "demo",
                "targets": [
                    {"name": "demo", "kind": ["bin"]},
                    {"name": "worker", "kind": ["bin"]},
                    {"name": "demo-lib", "kind": ["lib"]}
                ]
            }]
        });
        assert_eq!(
            resolve_bin_from_metadata(&metadata, None, &manifest).unwrap(),
            "demo"
        );
        assert_eq!(
            resolve_bin_from_metadata(&metadata, Some("worker"), &manifest).unwrap(),
            "worker"
        );
        assert!(resolve_bin_from_metadata(&metadata, Some("missing"), &manifest).is_err());
        fs::remove_dir_all(manifest.parent().unwrap()).unwrap();
    }

    #[test]
    fn env_file_argument_is_parsed_and_missing_explicit_files_fail() {
        let parsed = parse_dev_args(&["--env-file".to_owned(), ".env.local".to_owned()]).unwrap();
        assert_eq!(parsed.env_file, Some(PathBuf::from(".env.local")));
        let parsed = parse_dev_args(&["--env-file=.env.dev".to_owned()]).unwrap();
        assert_eq!(parsed.env_file, Some(PathBuf::from(".env.dev")));
        assert!(parse_dev_args(&["--env-file".to_owned()]).is_err());
        let missing = temp_dir("missing-env").join(".env.missing");
        assert!(load_dev_environment(Some(&missing)).is_err());
    }

    #[test]
    fn environment_is_applied_to_spawned_commands() {
        let environment = BTreeMap::from([("KELDSTONE_TEST_ENV".to_owned(), "value".to_owned())]);
        let mut command = Command::new("cargo");
        apply_environment(&mut command, &environment);
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "KELDSTONE_TEST_ENV"
                    && value == Some(std::ffi::OsStr::new("value")))
        );
    }

    #[test]
    fn build_messages_locate_the_binary_executable() {
        let artifact = serde_json::json!({
            "reason": "compiler-artifact",
            "target": {"name": "demo", "kind": ["bin"]},
            "executable": "target/debug/demo"
        });
        let lib = serde_json::json!({
            "reason": "compiler-artifact",
            "target": {"name": "demo-lib", "kind": ["lib"]},
            "executable": null
        });
        let stdout = format!("{}\n{}\n", artifact, lib);
        assert_eq!(
            find_executable(stdout.as_bytes(), "demo"),
            Some(PathBuf::from("target/debug/demo"))
        );
        assert_eq!(find_executable(stdout.as_bytes(), "missing"), None);
    }
}
