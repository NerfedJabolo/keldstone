use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use toml_edit::{DocumentMut, InlineTable, Item, Table, Value};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "keldstone-onboarding-{}-{suffix}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_keldstone"))
}

fn run_ok(command: &mut Command) -> String {
    let output = command.output().expect("run keldstone");
    assert!(
        output.status.success(),
        "command failed: {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn run_fail(command: &mut Command) -> String {
    let output = command.output().expect("run keldstone");
    assert!(!output.status.success(), "command unexpectedly succeeded");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn snapshot(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, directory: &Path, files: &mut BTreeMap<String, String>) {
        for entry in fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, files);
            } else {
                let relative = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                files.insert(relative, fs::read_to_string(&path).unwrap());
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn patch_keldstone_dependencies(manifest: &Path) {
    let root = workspace_root();
    let text = fs::read_to_string(manifest).unwrap();
    let document = text.parse::<DocumentMut>().unwrap();
    let dependency_names = document
        .get("dependencies")
        .and_then(Item::as_table)
        .into_iter()
        .flat_map(|dependencies| dependencies.iter())
        .filter(|(name, _)| name.starts_with("keldstone"))
        .map(|(name, _)| name.to_owned())
        .collect::<Vec<_>>();
    let mut document = text.parse::<DocumentMut>().unwrap();
    let mut patch = Table::new();
    let mut crates_io = Table::new();
    for name in dependency_names {
        let mut inline = InlineTable::new();
        inline.insert(
            "path",
            Value::from(root.join("crates").join(&name).display().to_string()),
        );
        crates_io.insert(&name, Item::Value(Value::InlineTable(inline)));
    }
    patch.insert("crates-io", Item::Table(crates_io));
    document.insert("patch", Item::Table(patch));
    fs::write(manifest, document.to_string()).unwrap();
}

#[test]
fn add_is_idempotent_and_dry_run_does_not_write() {
    let root = temp_dir("add-idempotent");
    run_ok(
        cli()
            .args(["new", "demo", "--template", "stack"])
            .current_dir(&root),
    );
    let project = root.join("demo");
    let before = snapshot(&project);

    let output = run_ok(
        cli()
            .args(["add", "audit", "--dry-run"])
            .current_dir(&project),
    );
    assert!(output.contains("Dry run"), "{output}");
    assert_eq!(snapshot(&project), before, "dry-run changed files");

    let output = run_ok(cli().args(["add", "audit"]).current_dir(&project));
    assert!(output.contains("Added audit"), "{output}");
    let cargo = fs::read_to_string(project.join("Cargo.toml")).unwrap();
    assert!(cargo.contains("batteries = [\"audit\"]"), "{cargo}");
    assert!(cargo.contains("keldstone-audit"), "{cargo}");
    assert!(
        fs::read_to_string(project.join("src/lib.rs"))
            .unwrap()
            .contains("keldstone_audit::AuditLog")
    );
    assert!(
        fs::read_to_string(project.join("src/main.rs"))
            .unwrap()
            .contains("keldstone_audit::setup_audit_sqlite")
    );

    let after = snapshot(&project);
    let output = run_ok(cli().args(["add", "audit"]).current_dir(&project));
    assert!(output.contains("already enabled"), "{output}");
    assert_eq!(snapshot(&project), after, "second add changed files");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn add_places_new_dependencies_inside_manifest_markers() {
    let root = temp_dir("add-marker-placement");
    run_ok(
        cli()
            .args(["new", "demo", "--template", "stack"])
            .current_dir(&root),
    );
    let project = root.join("demo");
    run_ok(cli().args(["add", "audit"]).current_dir(&project));
    run_ok(cli().args(["add", "auth-session"]).current_dir(&project));

    let cargo = fs::read_to_string(project.join("Cargo.toml")).unwrap();
    let lines: Vec<&str> = cargo.lines().collect();
    let start = lines
        .iter()
        .position(|line| *line == "# keldstone:battery-dependencies:start")
        .unwrap();
    let end = lines
        .iter()
        .position(|line| *line == "# keldstone:battery-dependencies:end")
        .unwrap();
    for dependency in ["keldstone-audit", "keldstone-auth-session"] {
        let prefix = format!("{dependency} =");
        let positions: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with(&prefix))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(
            positions.len(),
            1,
            "{dependency} should appear once:\n{cargo}"
        );
        assert!(
            start < positions[0] && positions[0] < end,
            "{dependency} was added outside the battery marker region:\n{cargo}"
        );
    }
    let outside = lines
        .iter()
        .position(|line| line.starts_with("keldstone-sqlx ="))
        .unwrap();
    assert!(
        end < outside,
        "existing dependency outside the markers moved:\n{cargo}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn add_rejects_incompatible_batteries_and_missing_markers() {
    let root = temp_dir("add-reject");
    run_ok(cli().args(["new", "demo"]).current_dir(&root));
    let project = root.join("demo");
    let before = snapshot(&project);

    let stderr = run_fail(cli().args(["add", "orgs"]).current_dir(&project));
    assert!(stderr.contains("not supported"), "{stderr}");
    assert_eq!(snapshot(&project), before, "incompatible add changed files");

    let lib_path = project.join("src/lib.rs");
    let lib = fs::read_to_string(&lib_path).unwrap();
    fs::write(
        &lib_path,
        lib.replace("// keldstone:battery-preamble:start\n", "")
            .replace("// keldstone:battery-preamble:end\n", ""),
    )
    .unwrap();
    let before = snapshot(&project);
    let stderr = run_fail(cli().args(["add", "auth-session"]).current_dir(&project));
    assert!(
        stderr.contains("missing the generated marker region"),
        "{stderr}"
    );
    assert_eq!(
        snapshot(&project),
        before,
        "missing-marker add changed files"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn add_requires_manifest_markers() {
    let root = temp_dir("add-manifest-marker");
    run_ok(cli().args(["new", "demo"]).current_dir(&root));
    let project = root.join("demo");
    let manifest_path = project.join("Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path).unwrap();
    fs::write(
        &manifest_path,
        manifest.replace("# keldstone:managed", "# replaced"),
    )
    .unwrap();
    let before = snapshot(&project);
    let stderr = run_fail(cli().args(["add", "auth-session"]).current_dir(&project));
    assert!(stderr.contains("marker"), "{stderr}");
    assert_eq!(
        snapshot(&project),
        before,
        "missing manifest marker changed files"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn add_updates_fullstack_database_wiring_and_export() {
    let root = temp_dir("add-fullstack");
    run_ok(
        cli()
            .args(["new", "demo", "--template", "fullstack"])
            .current_dir(&root),
    );
    let project = root.join("demo");
    run_ok(cli().args(["add", "orgs"]).current_dir(&project));
    let cargo = fs::read_to_string(project.join("Cargo.toml")).unwrap();
    for battery in ["orgs", "auth-session", "auth-sqlx"] {
        assert!(
            cargo.contains(&format!("\"{battery}\"")),
            "missing {battery}: {cargo}"
        );
    }
    let lib = fs::read_to_string(project.join("src/lib.rs")).unwrap();
    assert!(
        lib.contains("pub fn app(database: keldstone_sqlx::Database<sqlx::Sqlite>)"),
        "{lib}"
    );
    assert!(lib.contains(".with_database(database)"), "{lib}");
    let main = fs::read_to_string(project.join("src/main.rs")).unwrap();
    assert!(
        main.contains("let database = keldstone_sqlx::Database::new(pool);"),
        "{main}"
    );
    assert!(main.contains("::app(database)"), "{main}");
    let export = fs::read_to_string(project.join("src/bin/export.rs")).unwrap();
    assert!(export.contains("connect_lazy"), "{export}");
    assert!(
        export.contains("::app(keldstone_sqlx::Database::new(pool))"),
        "{export}"
    );
    assert!(project.join("src/bin/db.rs").exists());
    assert!(project.join("migrations/0001_init.sql").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn add_then_cargo_check_on_generated_starter() {
    let root = temp_dir("add-cargo-check");
    run_ok(cli().args(["new", "demo"]).current_dir(&root));
    let project = root.join("demo");
    run_ok(cli().args(["add", "auth-session"]).current_dir(&project));
    patch_keldstone_dependencies(&project.join("Cargo.toml"));
    let output = Command::new("cargo")
        .args(["check", "--quiet"])
        .current_dir(&project)
        .env("CARGO_TARGET_DIR", workspace_root().join("target"))
        .output()
        .expect("run cargo check");
    assert!(
        output.status.success(),
        "generated project failed to compile:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generated_stack_crud_compiles() {
    let root = temp_dir("stack-crud-compile");
    run_ok(
        cli()
            .args(["new", "demo", "--template", "stack"])
            .current_dir(&root),
    );
    let project = root.join("demo");
    run_ok(
        cli()
            .args(["generate", "resource", "items", "--crud", "--admin"])
            .current_dir(&project),
    );
    run_ok(
        cli()
            .args(["generate", "route", "widgets"])
            .current_dir(&project),
    );
    patch_keldstone_dependencies(&project.join("Cargo.toml"));
    let output = Command::new("cargo")
        .args(["check", "--quiet"])
        .current_dir(&project)
        .env("CARGO_TARGET_DIR", workspace_root().join("target"))
        .output()
        .expect("run cargo check");
    assert!(
        output.status.success(),
        "generated CRUD project failed to compile:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generated_job_mailer_and_test_scaffolds_compile() {
    let root = temp_dir("generators-compile");
    run_ok(
        cli()
            .args(["new", "demo", "--template", "stack"])
            .current_dir(&root),
    );
    let project = root.join("demo");
    run_ok(
        cli()
            .args(["generate", "job", "cleanup"])
            .current_dir(&project),
    );
    run_ok(
        cli()
            .args(["generate", "mailer", "welcome"])
            .current_dir(&project),
    );
    run_ok(
        cli()
            .args(["generate", "test", "widgets"])
            .current_dir(&project),
    );

    let manifest_path = project.join("Cargo.toml");
    let crate_root = workspace_root();
    let manifest = fs::read_to_string(&manifest_path).unwrap();
    let dependencies = format!(
        "# keldstone:battery-dependencies:start\nkeldstone-jobs = {{ path = \"{}\" }}\nkeldstone-mail = {{ path = \"{}\" }}\n",
        crate_root.join("crates/keldstone-jobs").display(),
        crate_root.join("crates/keldstone-mail").display(),
    );
    fs::write(
        &manifest_path,
        manifest.replace("# keldstone:battery-dependencies:start\n", &dependencies),
    )
    .unwrap();
    let lib_path = project.join("src/lib.rs");
    let mut lib = fs::read_to_string(&lib_path).unwrap();
    lib.push_str(
        "\n#[path = \"jobs/cleanup.rs\"]\nmod cleanup;\n#[path = \"mail/welcome.rs\"]\nmod welcome;\n",
    );
    fs::write(&lib_path, lib).unwrap();
    patch_keldstone_dependencies(&manifest_path);

    let output = Command::new("cargo")
        .args(["check", "--quiet", "--all-targets"])
        .current_dir(&project)
        .env("CARGO_TARGET_DIR", crate_root.join("target"))
        .output()
        .expect("run cargo check");
    assert!(
        output.status.success(),
        "generated job/mailer/test project failed to compile:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn wizard_requires_an_interactive_terminal() {
    let root = temp_dir("wizard");
    let output = cli()
        .args(["new", "demo", "--wizard"])
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()
        .expect("run keldstone new --wizard");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("requires an interactive terminal"),
        "{stderr}"
    );
    assert!(!root.join("demo").exists());

    let output = cli()
        .args(["new", "demo", "--interactive"])
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()
        .expect("run keldstone new --interactive");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("requires an interactive terminal"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn non_dev_commands_do_not_load_dotenv() {
    let root = temp_dir("non-dev-dotenv");
    fs::write(root.join(".env"), "BROKEN=\"unterminated\n").unwrap();
    run_ok(cli().args(["--version"]).current_dir(&root));
    run_ok(cli().args(["new", "demo"]).current_dir(&root));
    assert!(root.join("demo/Cargo.toml").exists());
    fs::remove_dir_all(root).unwrap();
}
