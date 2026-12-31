use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn temp_dir(name: &str) -> PathBuf {
    let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "keldstone-scaffolding-{}-{suffix}-{name}",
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

fn migration_prefix(file_name: &str) -> u64 {
    file_name
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or_else(|_| panic!("migration file `{file_name}` has no numeric prefix"))
}

fn migration_files(root: &Path) -> Vec<String> {
    let mut names = fs::read_dir(root.join("migrations"))
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".sql"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn new_rejects_rust_keywords_and_accepts_ordinary_names() {
    for keyword in ["match", "type", "async", "gen", "self", "crate"] {
        let root = temp_dir(&format!("new-keyword-{keyword}"));
        let stderr = run_fail(
            cli()
                .args(["new", keyword, "--template", "api"])
                .current_dir(&root),
        );
        assert!(
            stderr.contains("Rust keyword"),
            "`{keyword}` should be rejected clearly: {stderr}"
        );
        assert!(
            root.read_dir().unwrap().next().is_none(),
            "`{keyword}` left partial project files behind"
        );
        fs::remove_dir_all(root).unwrap();
    }

    let root = temp_dir("new-ordinary");
    run_ok(
        cli()
            .args(["new", "matchbox", "--template", "api"])
            .current_dir(&root),
    );
    let cargo = fs::read_to_string(root.join("matchbox/Cargo.toml")).unwrap();
    assert!(cargo.contains("name = \"matchbox\""), "{cargo}");
    let main = fs::read_to_string(root.join("matchbox/src/main.rs")).unwrap();
    assert!(main.contains("matchbox::app()"), "{main}");
    assert!(root.join("matchbox/src/bin/export.rs").is_file());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generate_route_and_resource_reject_invalid_names_without_writing() {
    let cases: &[(&[&str], &str)] = &[
        (&["route", "type"], "Rust keyword"),
        (&["route", "match"], "Rust keyword"),
        (&["resource", "type"], "Rust keyword"),
        (&["resource", "self"], "Rust keyword"),
        (&["resource", "self_"], "Rust keyword"),
        (&["resource", "_"], "not a valid Rust identifier"),
        (&["resource", "_5"], "not a valid Rust identifier"),
        (&["resource", "json"], "collides with a type"),
        (&["resource", "result"], "collides with a type"),
        (&["resource", "id_input"], "collides with a type"),
        (&["resource", "type", "--crud"], "Rust keyword"),
    ];
    for (args, expected) in cases {
        let root = temp_dir("generate-keyword");
        let stderr = run_fail(cli().args(["generate"]).args(*args).current_dir(&root));
        assert!(
            stderr.contains(expected),
            "`{args:?}` should be rejected with `{expected}`: {stderr}"
        );
        assert!(
            snapshot(&root).is_empty(),
            "`{args:?}` wrote partial files: {:?}",
            snapshot(&root)
        );
        fs::remove_dir_all(root).unwrap();
    }

    let root = temp_dir("generate-ordinary");
    run_ok(
        cli()
            .args(["generate", "route", "widgets"])
            .current_dir(&root),
    );
    let route = fs::read_to_string(root.join("src/routes/widgets.rs")).unwrap();
    assert!(route.contains("pub async fn widgets_handler"), "{route}");
    run_ok(
        cli()
            .args(["generate", "resource", "gadgets"])
            .current_dir(&root),
    );
    let resource = fs::read_to_string(root.join("src/routes/gadgets.rs")).unwrap();
    assert!(resource.contains("pub async fn list_gadgets"), "{resource}");
    assert_eq!(migration_files(&root).len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generate_route_rejects_paths_that_could_escape_generated_rust() {
    let cases = [
        "/widgets\"); pub async fn injected() {}; //",
        "/widgets\\",
        "/widgets\npub async fn injected() {}",
        "/widgets\r",
        "/widgets\u{1b}[31m",
        "/widgets\u{7}",
        "/foo{id",
        "/foo?bar=1",
        "/foo#frag",
        "/foo bar",
        "/caf\u{e9}",
        "/users/{}",
        "/users/{id}/{id}",
        "/files/{*path}/x",
        "/files/{bad-name}",
    ];
    for path in cases {
        let root = temp_dir("generate-route-path");
        let stderr = run_fail(
            cli()
                .args(["generate", "route", "widgets", "--path", path])
                .current_dir(&root),
        );
        assert!(
            stderr.contains("route `--path`"),
            "`{path:?}` should be rejected as a route path: {stderr}"
        );
        assert!(
            snapshot(&root).is_empty(),
            "`{path:?}` wrote partial files: {:?}",
            snapshot(&root)
        );
        fs::remove_dir_all(root).unwrap();
    }

    let root = temp_dir("generate-route-path-valid");
    fs::create_dir_all(root.join("src/routes")).unwrap();
    fs::write(
        root.join("src/routes/mod.rs"),
        "// keldstone:module-declarations\n\n// keldstone:registrations\n",
    )
    .unwrap();
    run_ok(
        cli()
            .args(["generate", "route", "widgets", "--path", "/widgets/list"])
            .current_dir(&root),
    );
    let route = fs::read_to_string(root.join("src/routes/widgets.rs")).unwrap();
    assert!(route.contains("// app.get(\"/widgets/list\")"), "{route}");
    let routes = fs::read_to_string(root.join("src/routes/mod.rs")).unwrap();
    assert!(routes.contains("_app.get(\"/widgets/list\")"), "{routes}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generate_job_mailer_test_reject_invalid_derived_names() {
    let cases: &[(&str, &str, &str)] = &[
        ("job", "self_", "Rust keyword"),
        ("job", "_", "not a valid Rust identifier"),
        ("job", "_5", "not a valid Rust identifier"),
        ("mailer", "type", "Rust keyword"),
        ("mailer", "self_", "Rust keyword"),
        ("mailer", "_5", "not a valid Rust identifier"),
        ("test", "match", "Rust keyword"),
        ("test", "self_", "Rust keyword"),
        ("test", "_", "not a valid Rust identifier"),
        ("test", "_5", "not a valid Rust identifier"),
    ];
    for (kind, name, expected) in cases {
        let root = temp_dir("generate-kind-invalid");
        let stderr = run_fail(cli().args(["generate", kind, name]).current_dir(&root));
        assert!(
            stderr.contains(expected),
            "`generate {kind} {name}` should be rejected with `{expected}`: {stderr}"
        );
        assert!(
            snapshot(&root).is_empty(),
            "`generate {kind} {name}` wrote partial files: {:?}",
            snapshot(&root)
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn generated_migration_prefixes_continue_after_existing_files() {
    let root = temp_dir("migration-prefix");
    fs::create_dir_all(root.join("migrations")).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    fs::write(
        root.join(format!("migrations/{now}_create_items.sql")),
        "-- pre-existing same-second migration\n",
    )
    .unwrap();

    run_ok(
        cli()
            .args(["generate", "resource", "items"])
            .current_dir(&root),
    );
    let first: Vec<u64> = migration_files(&root)
        .iter()
        .filter(|name| *name != &format!("{now}_create_items.sql"))
        .map(|name| migration_prefix(name))
        .collect();
    assert_eq!(first.len(), 1, "{:?}", migration_files(&root));
    assert!(
        first[0] > now,
        "generated prefix {} did not advance past existing {now}",
        first[0]
    );

    run_ok(
        cli()
            .args(["generate", "resource", "orders"])
            .current_dir(&root),
    );
    let all: Vec<u64> = migration_files(&root)
        .iter()
        .map(|name| migration_prefix(name))
        .collect();
    let max = *all.iter().max().unwrap();
    assert!(max > first[0], "prefixes did not increase: {all:?}");
    assert_eq!(
        all.iter().filter(|prefix| **prefix == max).count(),
        1,
        "generated prefixes collided: {all:?}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn migration_down_is_allowed_next_to_simple_migrations() {
    let root = temp_dir("migration-down-mixed");
    fs::create_dir_all(root.join("migrations")).unwrap();
    fs::write(root.join("migrations/0001_init.sql"), "-- init\n").unwrap();
    run_ok(
        cli()
            .args(["generate", "migration", "add_users", "--down"])
            .current_dir(&root),
    );
    let files = migration_files(&root);
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(files.iter().any(|name| name.ends_with(".up.sql")));
    assert!(files.iter().any(|name| name.ends_with(".down.sql")));

    run_ok(
        cli()
            .args(["generate", "migration", "add_orders"])
            .current_dir(&root),
    );
    run_ok(
        cli()
            .args(["generate", "resource", "products"])
            .current_dir(&root),
    );
    assert_eq!(
        migration_files(&root).len(),
        5,
        "{:?}",
        migration_files(&root)
    );
    assert!(root.join("src/routes/products.rs").is_file());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn migration_down_works_in_full_shape_starter() {
    let root = temp_dir("full-migration-down");
    run_ok(
        cli()
            .args(["new", "demo-full", "--template", "full"])
            .current_dir(&root),
    );
    let project = root.join("demo-full");
    assert!(project.join("migrations/0001_init.sql").is_file());
    run_ok(
        cli()
            .args(["generate", "migration", "add_users", "--down"])
            .current_dir(&project),
    );
    let files = migration_files(&project);
    assert_eq!(files.len(), 3, "{files:?}");
    assert!(files.iter().any(|name| name.ends_with(".up.sql")));
    assert!(files.iter().any(|name| name.ends_with(".down.sql")));
    assert!(
        files
            .iter()
            .filter(|name| name.contains("add_users"))
            .map(|name| migration_prefix(name))
            .all(|prefix| prefix > 1),
        "{files:?}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generated_mailer_subject_is_readable() {
    let root = temp_dir("mailer-subject");
    run_ok(
        cli()
            .args(["generate", "mailer", "welcome_email"])
            .current_dir(&root),
    );
    let source = fs::read_to_string(root.join("src/mail/welcome_email.rs")).unwrap();
    assert!(source.contains("pub fn welcome_email_message"), "{source}");
    assert!(source.contains(".subject(\"Welcome email\")"), "{source}");
    assert!(!source.contains("WelcomeEmail"), "{source}");
    run_ok(
        cli()
            .args(["generate", "mailer", "APIKey"])
            .current_dir(&root),
    );
    let source = fs::read_to_string(root.join("src/mail/a_p_i_key.rs")).unwrap();
    assert!(source.contains(".subject(\"API key\")"), "{source}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generated_mailer_uses_the_current_mailer_api() {
    let root = temp_dir("mailer-api");
    run_ok(
        cli()
            .args(["generate", "mailer", "welcome_email"])
            .current_dir(&root),
    );
    let source = fs::read_to_string(root.join("src/mail/welcome_email.rs")).unwrap();
    assert!(
        source.contains(
            "// let mailer = keldstone_mail::Mailer::new(keldstone_mail::MemoryTransport::new())"
        ),
        "{source}"
    );
    assert!(
        source.contains("//     .with_default_from(\"no-reply@example.com\");"),
        "{source}"
    );
    assert!(
        source.contains("// mailer.send_now(&welcome_email_message(\"user@example.com\")).await?;"),
        "{source}"
    );
    assert!(!source.contains("Mailer::memory"), "{source}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generated_job_registration_keeps_the_registered_worker() {
    let root = temp_dir("job-register");
    run_ok(
        cli()
            .args(["generate", "job", "welcome_email"])
            .current_dir(&root),
    );
    let source = fs::read_to_string(root.join("src/jobs/welcome_email.rs")).unwrap();
    assert!(
        source.contains("// let worker = worker.register::<WelcomeEmailJob, _, _>("),
        "{source}"
    );
    assert!(!source.contains("// worker.register::<"), "{source}");
    fs::remove_dir_all(root).unwrap();
}

fn stack_fixture(root: &Path) {
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nkeldstone-stack = \"1.5.1\"\nkeldstone-sqlx = \"1.5.1\"\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("src/routes")).unwrap();
    fs::write(
        root.join("src/routes/mod.rs"),
        "use keldstone::{App, RouteError};\nuse keldstone_stack::AppContext;\n\n// keldstone:module-declarations\n\npub fn register<S: Send + Sync + 'static>(\n    _app: &mut App<S>,\n    _context: &AppContext<()>,\n) -> Result<(), RouteError> {\n    // keldstone:registrations\n    Ok(())\n}\n",
    )
    .unwrap();
}

#[test]
fn generated_crud_registers_routes_and_emits_safe_http_semantics() {
    let root = temp_dir("crud-generated");
    stack_fixture(&root);
    run_ok(
        cli()
            .args(["generate", "resource", "items", "--crud", "--admin"])
            .current_dir(&root),
    );
    let source = fs::read_to_string(root.join("src/routes/items.rs")).unwrap();
    assert!(source.contains("Created<Items>"), "{source}");
    assert!(
        source.contains("-> Result<Json<Items>, ProblemDetails>"),
        "{source}"
    );
    assert!(source.contains("row.ok_or_else(not_found)?"), "{source}");
    assert!(!source.contains("Json<Option<Items>>"), "{source}");
    assert!(
        source.matches("if (!response.ok)").count() >= 3,
        "admin JS should surface create/delete/load failures:\n{source}"
    );
    assert!(source.contains("showStatus(`Create failed"), "{source}");
    assert!(source.contains("showStatus(`Delete failed"), "{source}");
    assert!(source.contains("showStatus(`Load failed"), "{source}");
    assert!(source.contains("network error"), "{source}");
    assert!(source.contains("invalid response"), "{source}");
    assert!(source.contains("catch (error)"), "{source}");
    assert!(source.contains("load().catch"), "{source}");
    assert!(source.contains("clearStatus();"), "{source}");
    assert!(
        source.contains("x-content-type-options")
            && source.contains("\"nosniff\"")
            && source.contains("CACHE_CONTROL")
            && source.contains("\"no-store\"")
            && source.contains("x-frame-options")
            && source.contains("\"DENY\"")
            && source.contains("content-security-policy")
            && source.contains("frame-ancestors 'none'"),
        "{source}"
    );

    let routes = fs::read_to_string(root.join("src/routes/mod.rs")).unwrap();
    assert!(routes.contains("pub mod items;"), "{routes}");
    assert!(
        routes.contains("items::register(_app, database)?;"),
        "{routes}"
    );
    let migrations = migration_files(&root);
    assert_eq!(migrations.len(), 1, "{migrations:?}");
    assert!(
        migrations[0].ends_with("_create_items.sql"),
        "{migrations:?}"
    );

    run_ok(
        cli()
            .args(["generate", "resource", "orders", "--crud", "--admin"])
            .current_dir(&root),
    );
    let migrations = migration_files(&root);
    assert_eq!(migrations.len(), 2, "{migrations:?}");
    let prefixes: std::collections::BTreeSet<u64> = migrations
        .iter()
        .map(|name| migration_prefix(name))
        .collect();
    assert_eq!(
        prefixes.len(),
        2,
        "back-to-back CRUD migrations collided: {migrations:?}"
    );
    let routes = fs::read_to_string(root.join("src/routes/mod.rs")).unwrap();
    assert!(routes.contains("pub mod orders;"), "{routes}");
    assert!(root.join("src/routes/orders.rs").is_file());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn generated_dockerfile_uses_the_project_binary_name() {
    let root = temp_dir("deployment-docker");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"widgets\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    run_ok(
        cli()
            .args(["generate", "deployment", "docker"])
            .current_dir(&root),
    );
    let dockerfile = fs::read_to_string(root.join("Dockerfile")).unwrap();
    assert!(
        dockerfile.contains("COPY --from=builder /app/target/release/widgets /usr/local/bin/app"),
        "{dockerfile}"
    );
    assert!(dockerfile.contains("ENTRYPOINT [\"app\"]"), "{dockerfile}");
    assert!(!dockerfile.contains("/release/app"), "{dockerfile}");

    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"widgets\"\nversion = \"0.1.0\"\nedition = \"2024\"\ndefault-run = \"widgets-server\"\n",
    )
    .unwrap();
    run_ok(
        cli()
            .args(["generate", "deployment", "docker"])
            .current_dir(&root),
    );
    let dockerfile = fs::read_to_string(root.join("Dockerfile")).unwrap();
    assert!(
        dockerfile
            .contains("COPY --from=builder /app/target/release/widgets-server /usr/local/bin/app"),
        "{dockerfile}"
    );
    assert!(dockerfile.contains("ENTRYPOINT [\"app\"]"), "{dockerfile}");

    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"widgets\"\nversion = \"0.1.0\"\nedition = \"2024\"\ndefault-run = \"widgets\\nRUN injected\"\n",
    )
    .unwrap();
    let stderr = run_fail(
        cli()
            .args(["generate", "deployment", "docker"])
            .current_dir(&root),
    );
    assert!(stderr.contains("Cargo binary"), "{stderr}");
    assert!(
        !fs::read_to_string(root.join("Dockerfile"))
            .unwrap()
            .contains("RUN injected"),
        "an invalid binary name must not reach the Dockerfile"
    );

    let missing = temp_dir("deployment-docker-missing");
    let stderr = run_fail(
        cli()
            .args(["generate", "deployment", "docker"])
            .current_dir(&missing),
    );
    assert!(stderr.contains("needs a project Cargo.toml"), "{stderr}");
    assert!(!missing.join("Dockerfile").exists());
    fs::remove_dir_all(&missing).unwrap();
    fs::remove_dir_all(root).unwrap();
}
