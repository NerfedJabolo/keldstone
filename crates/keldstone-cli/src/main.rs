use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

mod add;
mod asyncapi;
mod battery;
mod check;
mod contract;
mod db;
mod dev;
mod dotenv;
mod explain;
mod generate;
mod manifest;
mod upgrade;
mod wizard;

use battery::Battery;

const HELP: &str = "\
Keldstone developer CLI

Usage:
  keldstone new <name> [--template api|web|full|stack|fullstack] [--with <battery>]
  keldstone new --wizard|--interactive
  keldstone add <battery>... [--dry-run]
  keldstone dev [--bin <name>] [--no-watch] [--frontend|--no-frontend] [--env-file <path>] [-- <app args...>]
  keldstone jobs [-- <jobs args...>]
  keldstone db [migrate|status|verify|rollback|seed|reset] [-- <args>]
  keldstone doctor [--json]
  keldstone explain <METHOD> <PATH> [--json] [--catalog <file>]
  keldstone routes [--catalog] [manifest.json]
  keldstone openapi [input.json] [--out openapi.json]
  keldstone asyncapi [manifest.json] [--out asyncapi.json]
  keldstone client [--manifest-v3|--manifest-v4|--manifest-v5|--manifest-v6] [--check] [manifest.json] [output.ts]
  keldstone contract diff --base <old.json> --head <new.json> [--json] [--fail-on-breaking]
  keldstone check [--client <path>] [--manifest-v6] [--base <contract.json>] [--db] [--production]
  keldstone generate <route|resource|job|mailer|test|migration|deployment> <name> [--crud] [--admin]
  keldstone generate migration <name> --companions <a,b> --dialect <sqlite|postgres|mysql> [--name <name>] [--out <path>]
  keldstone generate deployment dev-compose [--out <dir>]
  keldstone upgrade [--check|--apply] [--json]

Commands:
  new       Create a starter project (api, web, full, stack, or fullstack; optional debug panel);
            `--wizard` prompts interactively for name, template, and compatible batteries
  add       Enable a battery in a generated project and refresh marked generated wiring
  dev       Run the project, rebuilding and restarting on source changes; loads `.env` (or --env-file)
  jobs      Run the project `src/bin/jobs.rs` job-admin binary
  db        Run the project `src/bin/db.rs` database-admin binary
  doctor    Run project doctor checks or built-in environment checks (--production, --fix)
  explain   Show one route's contract, errors, and pipeline metadata
  routes    Print routes from a contract manifest, route catalog, or OpenAPI document
  openapi   Export or format an OpenAPI 3.1 document
  asyncapi  Export WebSocket and streaming routes as AsyncAPI 3 JSON
  client    Generate or check a TypeScript client with `keldstone-client-gen`
  contract  Compare two OpenAPI documents or manifests for breaking changes
  check     Run formatting, lint, tests, client, contract, DB, and production checks
  generate  Create app-owned route/resource/CRUD, job, mailer, test, migration, or deployment files
  upgrade   Check or apply safe framework/starter migrations

When a manifest/OpenAPI input is omitted, the CLI checks for a project
`src/bin/export.rs` exporter (it must support `--manifest`, `--manifest-v3`,
`--manifest-v4`, `--manifest-v5`, `--manifest-v6`, `--catalog`, and `--openapi`) and then for `contract-manifest.json` /
`openapi.json` in the
current directory. `routes` and `asyncapi` default to the route catalog;
`client --manifest-v3` asks the exporter for the v3 manifest with multipart
file fields; the default remains v2.

Battery names: panel, auth-ui, jobs, mail, storage, flags, tenancy, webhook,
telemetry, sqlx, lifecycle, orgs, auth-session, auth-sqlx, auth-saml, auth-sso,
scim, audit, webhooks. Each template accepts a documented subset; missing
prerequisites are enabled automatically. Existing `--with-panel` and
`--with-auth-ui` flags remain aliases. `keldstone add` edits only projects
generated with `[package.metadata.keldstone]` and marker regions, and is
idempotent.

`keldstone dev` loads `.env` for the spawned application by default; process
environment variables take precedence over file values. `--env-file <path>`
selects another file. `.env` loading is dev-only and is not part of application
startup or `keldstone-config`.
";

const API_FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        include_str!("../templates/api/Cargo.toml.tmpl"),
    ),
    (".gitignore", include_str!("../templates/api/.gitignore")),
    (
        ".dockerignore",
        include_str!("../templates/api/.dockerignore"),
    ),
    ("README.md", include_str!("../templates/api/README.md")),
    ("Dockerfile", include_str!("../templates/api/Dockerfile")),
    ("src/lib.rs", include_str!("../templates/api/src/lib.rs")),
    (
        "src/routes/mod.rs",
        include_str!("../templates/shared/routes_mod.rs"),
    ),
    ("src/main.rs", include_str!("../templates/api/src/main.rs")),
    (
        "src/bin/export.rs",
        include_str!("../templates/api/src/bin/export.rs"),
    ),
];

const WEB_FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        include_str!("../templates/web/Cargo.toml.tmpl"),
    ),
    (".gitignore", include_str!("../templates/web/.gitignore")),
    (
        ".dockerignore",
        include_str!("../templates/web/.dockerignore"),
    ),
    ("README.md", include_str!("../templates/web/README.md")),
    ("Dockerfile", include_str!("../templates/web/Dockerfile")),
    ("src/lib.rs", include_str!("../templates/web/src/lib.rs")),
    (
        "src/routes/mod.rs",
        include_str!("../templates/shared/routes_mod.rs"),
    ),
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
    (
        "Cargo.toml",
        include_str!("../templates/full/Cargo.toml.tmpl"),
    ),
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
    (
        "src/routes/mod.rs",
        include_str!("../templates/shared/routes_mod.rs"),
    ),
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
        "src/bin/db.rs",
        include_str!("../templates/full/src/bin/db.rs"),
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

const STACK_FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        include_str!("../templates/stack/Cargo.toml.tmpl"),
    ),
    (".gitignore", include_str!("../templates/stack/.gitignore")),
    ("Dockerfile", include_str!("../templates/stack/Dockerfile")),
    ("README.md", include_str!("../templates/stack/README.md")),
    (
        "config/flags.json",
        include_str!("../templates/shared/flags.json"),
    ),
    ("src/lib.rs", include_str!("../templates/stack/src/lib.rs")),
    (
        "src/routes/mod.rs",
        include_str!("../templates/stack/src/routes/mod.rs"),
    ),
    (
        "src/main.rs",
        include_str!("../templates/stack/src/main.rs"),
    ),
    (
        "src/bin/export.rs",
        include_str!("../templates/stack/src/bin/export.rs"),
    ),
    ("src/bin/db.rs", include_str!("../templates/shared/db.rs")),
    (
        "migrations/0001_init.sql",
        include_str!("../templates/shared/0001_init.sql"),
    ),
];

const FULLSTACK_FILES: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        include_str!("../templates/fullstack/Cargo.toml.tmpl"),
    ),
    (
        ".gitignore",
        include_str!("../templates/fullstack/.gitignore"),
    ),
    ("Dockerfile", include_str!("../templates/web/Dockerfile")),
    (
        "README.md",
        include_str!("../templates/fullstack/README.md"),
    ),
    (
        "config/flags.json",
        include_str!("../templates/shared/flags.json"),
    ),
    (
        "src/lib.rs",
        include_str!("../templates/fullstack/src/lib.rs"),
    ),
    (
        "src/routes/mod.rs",
        include_str!("../templates/fullstack/src/routes/mod.rs"),
    ),
    ("src/main.rs", include_str!("../templates/web/src/main.rs")),
    (
        "src/bin/export.rs",
        include_str!("../templates/web/src/bin/export.rs"),
    ),
    (
        "public/.gitkeep",
        include_str!("../templates/fullstack/public/.gitkeep"),
    ),
    (
        "frontend/package.json",
        include_str!("../templates/fullstack/frontend/package.json"),
    ),
    (
        "frontend/vite.config.ts",
        include_str!("../templates/fullstack/frontend/vite.config.ts"),
    ),
    (
        "frontend/index.html",
        include_str!("../templates/fullstack/frontend/index.html"),
    ),
    (
        "frontend/src/main.ts",
        include_str!("../templates/fullstack/frontend/src/main.ts"),
    ),
    (
        "frontend/src/style.css",
        include_str!("../templates/fullstack/frontend/src/style.css"),
    ),
    (
        "frontend/tsconfig.json",
        include_str!("../templates/fullstack/frontend/tsconfig.json"),
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Template {
    Api,
    Web,
    Full,
    Stack,
    Fullstack,
}

impl Template {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "api" => Ok(Self::Api),
            "web" => Ok(Self::Web),
            "full" => Ok(Self::Full),
            "stack" => Ok(Self::Stack),
            "fullstack" => Ok(Self::Fullstack),
            other => Err(format!(
                "unknown template `{other}`; expected `api`, `web`, `full`, `stack`, or `fullstack`"
            )),
        }
    }

    fn files(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Api => API_FILES,
            Self::Web => WEB_FILES,
            Self::Full => FULL_FILES,
            Self::Stack => STACK_FILES,
            Self::Fullstack => FULLSTACK_FILES,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Web => "web",
            Self::Full => "full",
            Self::Stack => "stack",
            Self::Fullstack => "fullstack",
        }
    }

    fn supports(self, battery: Battery) -> bool {
        battery::supports(self.name(), battery)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RouteRow {
    method: String,
    path: String,
    operation: String,
    summary: String,
    kind: Option<String>,
    stream: bool,
    contract_error: Option<String>,
}

fn main() -> ExitCode {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.is_empty() || args[0] == "-h" || args[0] == "--help" {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if args[0] == "-V" || args[0] == "--version" {
        println!("keldstone {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if args.len() > 1
        && let Some(usage) = command_usage(&args[0])
        && args[1..]
            .iter()
            .take_while(|argument| argument.as_str() != "--")
            .any(|argument| argument == "-h" || argument == "--help")
    {
        println!("{usage}");
        return ExitCode::SUCCESS;
    }

    let result = match args[0].as_str() {
        "new" => cmd_new(&args[1..]),
        "add" => add::run(&args[1..]),
        "dev" => cmd_dev(&args[1..]),
        "jobs" => cmd_jobs(&args[1..]),
        "db" => db::run(&args[1..]),
        "doctor" => cmd_doctor(&args[1..]),
        "explain" => explain::run(&args[1..]),
        "routes" => cmd_routes(&args[1..]),
        "openapi" => cmd_openapi(&args[1..]),
        "asyncapi" => asyncapi::run(&args[1..]),
        "client" => cmd_client(&args[1..]),
        "contract" => contract::run(&args[1..]),
        "check" => check::run(&args[1..]),
        "generate" => generate::run(&args[1..]),
        "upgrade" => upgrade::run(&args[1..]),
        other => Err(format!("unknown command `{other}`; run `keldstone --help`")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("keldstone: {error}");
            ExitCode::FAILURE
        }
    }
}

fn command_usage(command: &str) -> Option<&'static str> {
    Some(match command {
        "new" => NEW_USAGE,
        "add" => add::USAGE,
        "dev" => dev::USAGE,
        "jobs" => JOBS_USAGE,
        "db" => db::USAGE,
        "doctor" => DOCTOR_USAGE,
        "explain" => explain::USAGE,
        "routes" => ROUTES_USAGE,
        "openapi" => OPENAPI_USAGE,
        "asyncapi" => asyncapi::USAGE,
        "client" => CLIENT_USAGE,
        "contract" => contract::USAGE,
        "check" => check::USAGE,
        "generate" => generate::USAGE,
        "upgrade" => upgrade::USAGE,
        _ => return None,
    })
}

const NEW_USAGE: &str = "usage: keldstone new <name> [--template api|web|full|stack|fullstack] [--with <battery>] [--wizard|--interactive]";
const JOBS_USAGE: &str = "usage: keldstone jobs [-- <list|get|retry|cancel|purge> ...]";
const DOCTOR_USAGE: &str = "usage: keldstone doctor [--json] [--production] [--fix]";

struct NewArgs {
    name: String,
    template: Template,
    batteries: Vec<Battery>,
    wizard: bool,
}

fn parse_new_args(args: &[String]) -> Result<NewArgs, String> {
    let mut name = None;
    let mut template = Template::Api;
    let mut batteries = Vec::new();
    let mut wizard = false;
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
        } else if argument == "--wizard" || argument == "--interactive" {
            wizard = true;
        } else if argument == "--with-panel" {
            batteries.push(Battery::Panel);
        } else if argument == "--with-auth-ui" {
            batteries.push(Battery::AuthUi);
        } else if argument == "--with" {
            index += 1;
            let value = args
                .get(index)
                .ok_or_else(|| "`--with` needs a battery name".to_owned())?;
            for name in value.split(',') {
                batteries.push(Battery::parse(name.trim())?);
            }
        } else if argument.starts_with('-') {
            return Err(format!("unexpected option `{argument}`"));
        } else if name.is_some() {
            return Err("`keldstone new` accepts one project name".to_owned());
        } else {
            name = Some(argument.clone());
        }
        index += 1;
    }
    let name = if wizard {
        name.unwrap_or_default()
    } else {
        name.ok_or_else(|| NEW_USAGE.to_owned())?
    };
    batteries.sort_unstable();
    batteries.dedup();
    if !wizard {
        let expanded = battery::expand(&batteries);
        for battery in &expanded {
            if !template.supports(*battery) {
                return Err(format!(
                    "battery `{}` is not supported by the `{}` template; run `keldstone new --help` (supported: {})",
                    battery.as_str(),
                    template.name(),
                    battery::battery_list(&battery::supported_for(template.name()))
                ));
            }
        }
        batteries = expanded;
    }
    Ok(NewArgs {
        name,
        template,
        batteries,
        wizard,
    })
}

fn cmd_new(args: &[String]) -> Result<(), String> {
    let NewArgs {
        name,
        template,
        batteries,
        wizard,
    } = parse_new_args(args)?;
    let (name, template, batteries) = if wizard {
        let answers = wizard::run(&name, template, &batteries)?;
        (answers.name, answers.template, answers.batteries)
    } else {
        (name, template, batteries)
    };
    validate_package_name(&name)?;
    let target = PathBuf::from(&name);
    create_project(&target, &name, template, &batteries)?;
    println!(
        "Created {name} ({} template)",
        match template {
            Template::Api => "api",
            Template::Web => "web",
            Template::Full => "full",
            Template::Stack => "stack",
            Template::Fullstack => "fullstack",
        }
    );
    if !batteries.is_empty() {
        println!("Batteries: {}", battery::battery_list(&batteries));
    }
    println!("Next:");
    println!("  cd {name}");
    println!("  keldstone dev");
    if batteries.contains(&Battery::Panel) || template == Template::Stack {
        println!("Developer panel: http://127.0.0.1:3000/_keldstone/ (debug builds)");
    }
    if batteries.contains(&Battery::AuthUi) {
        println!("Auth UI: http://127.0.0.1:3000/auth/");
    }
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
    let crate_name = name.replace('-', "_");
    if generate::is_rust_keyword(&crate_name) {
        return Err(format!(
            "project name `{name}` is a Rust keyword (crate name `{crate_name}`) and cannot be used as a crate identifier; choose a different name"
        ));
    }
    Ok(())
}

fn create_project(
    target: &Path,
    package: &str,
    template: Template,
    batteries: &[Battery],
) -> Result<(), String> {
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
        let mut rendered =
            render_template_file(relative, source, package, &crate_name, template, batteries);
        if *relative == "Cargo.toml" {
            rendered = manifest::update_manifest(
                &rendered,
                template.name(),
                batteries,
                Some(env!("CARGO_PKG_VERSION")),
            )?;
        }
        fs::write(&path, rendered)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }
    if template == Template::Fullstack && battery::fullstack_uses_database(batteries) {
        for (relative, source) in [
            ("src/bin/db.rs", include_str!("../templates/shared/db.rs")),
            (
                "migrations/0001_init.sql",
                include_str!("../templates/shared/0001_init.sql"),
            ),
        ] {
            let path = target.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
            }
            fs::write(
                &path,
                render_template_file(relative, source, package, &crate_name, template, batteries),
            )
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        }
    }
    Ok(())
}

fn render_template_file(
    relative: &str,
    source: &str,
    package: &str,
    crate_name: &str,
    template: Template,
    batteries: &[Battery],
) -> String {
    let with_panel = template == Template::Stack || batteries.contains(&Battery::Panel);
    let with_auth_ui = batteries.contains(&Battery::AuthUi);
    let mut rendered = source
        .replace("__PACKAGE__", package)
        .replace("__CRATE__", crate_name)
        .replace("__KELDSTONE_VERSION__", env!("CARGO_PKG_VERSION"));
    match relative {
        "src/main.rs" => {
            let app_call = match template {
                Template::Full => format!("{crate_name}::app(db)"),
                Template::Fullstack if battery::fullstack_uses_database(batteries) => {
                    format!("{crate_name}::app(database)")
                }
                _ => format!("{crate_name}::app()"),
            };
            const PANEL_RELEASE_REFERENCE: &str = "    // Keep the debug-only panel dependency referenced in release builds so Cargo\n    // does not report it as an unused dependency. The panel is never mounted there.\n    #[cfg(not(debug_assertions))]\n    use keldstone_panel as _;\n";
            let app_setup = match (with_panel, with_auth_ui) {
                (false, false) => format!("    let app = {app_call};\n"),
                (true, false) => format!(
                    "{PANEL_RELEASE_REFERENCE}    let app = {app_call};\n    #[cfg(debug_assertions)]\n    let app = {{\n        let mut app = app;\n        keldstone_panel::Panel::new()\n            .with_request_log(256)\n            .mount(&mut app, \"/_keldstone\")\n            .expect(\"register developer panel\");\n        app\n    }};\n"
                ),
                (false, true) => format!("    let mut app = {app_call};\n"),
                (true, true) => format!(
                    "{PANEL_RELEASE_REFERENCE}    let mut app = {app_call};\n    #[cfg(debug_assertions)]\n    keldstone_panel::Panel::new()\n        .with_request_log(256)\n        .mount(&mut app, \"/_keldstone\")\n        .expect(\"register developer panel\");\n"
                ),
            };
            rendered = rendered.replace("    __APP_SETUP__\n", &app_setup);
            rendered = rendered.replace(
                "    __PANEL_URL__\n",
                if with_panel {
                    "    #[cfg(debug_assertions)]\n    println!(\"developer panel: http://{}/_keldstone/\", handle.local_addr());\n"
                } else {
                    ""
                },
            );
            rendered = rendered.replace(
                "    __AUTH_UI__\n",
                if with_auth_ui {
                    "    keldstone_auth_ui::AuthUi::new()\n        .mount(&mut app)\n        .expect(\"register auth UI\");\n"
                } else {
                    ""
                },
            );
            rendered = rendered.replace(
                "    __BATTERY_MAIN__\n",
                &battery::main_battery(batteries, package),
            );
            rendered = rendered.replace(
                "    __BATTERY_DB_SETUP__\n",
                &battery::main_db_setup(template.name(), batteries),
            );
            rendered = rendered.replace(
                "    __BATTERY_WORKER__\n",
                &battery::main_worker(template.name(), batteries),
            );
            let lifecycle_setup = if batteries.contains(&Battery::Lifecycle) {
                if template == Template::Stack {
                    "    let lifecycle = keldstone_stack::Lifecycle::new().with_callbacks(\n        \"database\",\n        || Box::pin(async { Ok(()) }),\n        {\n            let pool = pool.clone();\n            move || {\n                let pool = pool.clone();\n                Box::pin(async move {\n                    pool.close().await;\n                    Ok(())\n                })\n            }\n        },\n    );\n    lifecycle.start().await?;\n"
                } else {
                    "    let lifecycle = keldstone_stack::Lifecycle::new();\n    lifecycle.start().await?;\n"
                }
            } else {
                ""
            };
            rendered = rendered.replace("    __LIFECYCLE_SETUP__\n", lifecycle_setup);
            rendered = rendered.replace(
                "    __LIFECYCLE_STOP__\n",
                if batteries.contains(&Battery::Lifecycle) {
                    "    lifecycle.stop().await?;\n"
                } else {
                    ""
                },
            );
        }
        "src/bin/export.rs" => {
            let app_setup = if template == Template::Fullstack
                && battery::fullstack_uses_database(batteries)
            {
                format!(
                    "    let pool = sqlx::sqlite::SqlitePool::connect_lazy(\"sqlite::memory:\")?;\n    let app = {crate_name}::app(keldstone_sqlx::Database::new(pool));\n"
                )
            } else {
                format!("    let app = {crate_name}::app();\n")
            };
            rendered = rendered.replace("    __APP_SETUP__\n", &app_setup);
        }
        "src/bin/db.rs" => {
            rendered = rendered.replace(
                "    __BATTERY_DB_SETUP__\n",
                &battery::db_seed_setup(template.name(), batteries),
            );
        }
        "src/lib.rs" => {
            if template == Template::Full {
                rendered = rendered.replace(
                    "    __BATTERY_PRE_AUTH__\n",
                    &battery::lib_pre_auth(batteries),
                );
                rendered = rendered.replace(
                    "        __BATTERY_AUTH_AUDIT__\n",
                    &battery::lib_auth_audit(batteries),
                );
                rendered = rendered.replace(
                    "    __BATTERY_PREAMBLE__\n",
                    &battery::lib_preamble(template.name(), batteries),
                );
                rendered = rendered.replace(
                    "    __BATTERY_STATE_FIELDS__\n",
                    &battery::lib_state_fields(batteries),
                );
                rendered = rendered.replace(
                    "        __BATTERY_STATE_INIT__\n",
                    &battery::lib_state_init(batteries),
                );
                rendered = rendered.replace(
                    "__BATTERY_ROUTES__\n",
                    &battery::lib_routes(template.name(), batteries),
                );
            } else {
                rendered = rendered.replace(
                    "__BATTERY_FUNCTIONS__\n",
                    &battery::lib_functions(batteries),
                );
                rendered = rendered.replace(
                    "    __BATTERY_PREAMBLE__\n",
                    &battery::lib_preamble(template.name(), batteries),
                );
                rendered = rendered.replace(
                    "__BATTERY_SERVICES__\n",
                    &battery::lib_services(template.name(), batteries),
                );
                let mut layers = battery::lib_layers(template.name(), batteries);
                if batteries.contains(&Battery::Tenancy) {
                    layers.push_str(
                        "    app = app.layer(keldstone_tenancy::TenantLayer::new(\n        |ctx: &keldstone::RequestContext<'_, AppContext<()>>| {\n            let value = ctx\n                .headers()\n                .get(\"x-tenant-id\")\n                .and_then(|value| std::str::from_utf8(value).ok())\n                .unwrap_or(\"default\");\n            keldstone_tenancy::TenantId::new(value)\n        },\n    ));\n",
                    );
                }
                rendered = rendered.replace("__BATTERY_LAYERS__\n", &layers);
                let mut routes = battery::lib_routes(template.name(), batteries);
                if batteries.contains(&Battery::Webhook) {
                    routes.push_str(
                        "    let webhook_secret =\n        std::env::var(\"WEBHOOK_SECRET\").unwrap_or_else(|_| \"change-me\".to_owned());\n    app.group(\"/webhooks\", |group| {\n        group.layer(keldstone_webhook::WebhookVerifier::new(webhook_secret));\n        group\n            .post(\"/example\")\n            .input::<()>()\n            .operation_id(\"webhookExample\")\n            .handle(webhook_accepted)?;\n        Ok(())\n    })\n    .expect(\"register webhook routes\");\n",
                    );
                }
                rendered = rendered.replace("__BATTERY_ROUTES__\n", &routes);
                if template == Template::Fullstack {
                    rendered = rendered.replace(
                        "__BATTERY_APP_SIGNATURE__",
                        &battery::lib_app_signature(template.name(), batteries),
                    );
                    rendered = rendered.replace(
                        "        __BATTERY_DATABASE_ATTACH__\n",
                        &battery::lib_database_attach(template.name(), batteries),
                    );
                }
            }
        }
        "src/bin/worker.rs" => {
            rendered = rendered.replace(
                "    __BATTERY_WORKER__\n",
                &battery::worker_extension(batteries),
            );
        }
        "README.md" => {
            rendered = rendered.replace(
                "__PANEL_NOTE__\n",
                if with_panel {
                    "The debug build mounts the developer panel at `/_keldstone/`.\n"
                } else {
                    ""
                },
            );
            rendered = rendered.replace(
                "__BATTERY_NOTE__\n",
                &battery::battery_note(template.name(), batteries),
            );
        }
        _ => {}
    }
    rendered
}

fn cmd_dev(args: &[String]) -> Result<(), String> {
    dev::run(args)
}

fn cmd_jobs(args: &[String]) -> Result<(), String> {
    if args
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        return Err(JOBS_USAGE.to_owned());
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum DoctorStatus {
    Ok,
    Failed,
    Skipped,
}

struct DoctorCheck {
    name: &'static str,
    status: DoctorStatus,
    message: &'static str,
}

impl DoctorCheck {
    fn ok(name: &'static str) -> Self {
        Self {
            name,
            status: DoctorStatus::Ok,
            message: "",
        }
    }

    fn fail(name: &'static str, message: &'static str) -> Self {
        Self {
            name,
            status: DoctorStatus::Failed,
            message,
        }
    }

    fn skipped(name: &'static str, message: &'static str) -> Self {
        Self {
            name,
            status: DoctorStatus::Skipped,
            message,
        }
    }

    fn is_ok(&self) -> bool {
        self.status != DoctorStatus::Failed
    }

    fn status_name(&self) -> &'static str {
        match self.status {
            DoctorStatus::Ok => "ok",
            DoctorStatus::Failed => "fail",
            DoctorStatus::Skipped => "skipped",
        }
    }
}

fn cmd_doctor(args: &[String]) -> Result<(), String> {
    let json = args.iter().any(|argument| argument == "--json");
    let production = args.iter().any(|argument| argument == "--production");
    let fix = args.iter().any(|argument| argument == "--fix");
    if let Some(argument) = args.iter().find(|argument| {
        !matches!(
            argument.as_str(),
            "--json" | "--production" | "--fix" | "-h" | "--help"
        )
    }) {
        return Err(format!("unexpected doctor argument `{argument}`"));
    }
    if args
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        return Err(DOCTOR_USAGE.to_owned());
    }
    if Path::new("src/bin/doctor.rs").exists() || Path::new("src/bin/doctor/main.rs").exists() {
        let mut command = Command::new("cargo");
        command.arg("run").arg("--quiet").arg("--bin").arg("doctor");
        if json || production || fix {
            command.arg("--");
            if json {
                command.arg("--json");
            }
            if production {
                command.arg("--production");
            }
            if fix {
                command.arg("--fix");
            }
        }
        let status = command
            .status()
            .map_err(|error| format!("failed to run cargo: {error}"))?;
        if !status.success() {
            return Err(format!("project doctor failed with {status}"));
        }
        return Ok(());
    }

    if fix && !Path::new("config/default.toml").exists() {
        fs::create_dir_all("config")
            .map_err(|error| format!("cannot create config directory: {error}"))?;
        fs::write(
            "config/default.toml",
            "[server]\naddr = \"127.0.0.1:3000\"\n",
        )
        .map_err(|error| format!("cannot create config/default.toml: {error}"))?;
        eprintln!("keldstone doctor: created config/default.toml");
    }

    let mut checks: Vec<DoctorCheck> = Vec::new();
    let mut failed = false;
    let cargo_manifest = Path::new("Cargo.toml").exists();
    checks.push(if cargo_manifest {
        DoctorCheck::ok("project Cargo.toml")
    } else {
        DoctorCheck::fail("project Cargo.toml", "Cargo.toml not found")
    });
    failed |= !cargo_manifest;
    let addr = env::var("KELDSTONE_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    let addr_ok = addr.parse::<std::net::SocketAddr>().is_ok();
    checks.push(if addr_ok {
        DoctorCheck::ok("KELDSTONE_ADDR")
    } else {
        DoctorCheck::fail("KELDSTONE_ADDR", "KELDSTONE_ADDR is not a socket address")
    });
    failed |= !addr_ok;
    let config = Path::new("config/default.toml").exists();
    checks.push(if config {
        DoctorCheck::ok("config/default.toml")
    } else {
        DoctorCheck::skipped(
            "config/default.toml",
            "optional config file is absent; using environment/CLI defaults",
        )
    });
    let cargo_ok = Command::new("cargo")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    checks.push(if cargo_ok {
        DoctorCheck::ok("cargo toolchain")
    } else {
        DoctorCheck::fail("cargo toolchain", "cargo is not available")
    });
    failed |= !cargo_ok;
    if production {
        let lock = Path::new("Cargo.lock").exists();
        checks.push(if lock {
            DoctorCheck::ok("Cargo.lock")
        } else {
            DoctorCheck::fail("Cargo.lock", "production builds should commit a lockfile")
        });
        failed |= !lock;
        let gitignore = fs::read_to_string(".gitignore").unwrap_or_default();
        let env_ignored = gitignore
            .lines()
            .any(|line| line.trim() == ".env" || line.trim() == ".env*");
        checks.push(if env_ignored {
            DoctorCheck::ok(".env ignored")
        } else {
            DoctorCheck::fail(".env ignored", "add .env/.env* to .gitignore")
        });
        failed |= !env_ignored;
        let main = fs::read_to_string("src/main.rs").unwrap_or_default();
        let panel_guard = !main.contains("Panel::new(")
            || main.contains("#[cfg(debug_assertions)]")
            || !main.contains("keldstone_panel");
        checks.push(if panel_guard {
            DoctorCheck::ok("panel debug guard")
        } else {
            DoctorCheck::fail(
                "panel debug guard",
                "mount the developer panel only behind cfg(debug_assertions)",
            )
        });
        failed |= !panel_guard;
    }
    if json {
        let results = checks
            .iter()
            .map(|check| {
                serde_json::json!({
                    "name": check.name,
                    "ok": check.is_ok(),
                    "status": check.status_name(),
                    "message": match check.status {
                        DoctorStatus::Ok => "",
                        DoctorStatus::Failed | DoctorStatus::Skipped => check.message,
                    }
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
        for check in checks {
            match check.status {
                DoctorStatus::Ok => println!("ok   {}", check.name),
                DoctorStatus::Failed => println!("fail {}: {}", check.name, check.message),
                DoctorStatus::Skipped => println!("skip {}: {}", check.name, check.message),
            }
        }
    }
    if failed {
        return Err("doctor checks failed".to_owned());
    }
    Ok(())
}

const ROUTES_USAGE: &str = "usage: keldstone routes [--catalog] [manifest.json]";

struct RoutesArgs {
    catalog: bool,
    path: Option<String>,
}

fn parse_routes_args(args: &[String]) -> Result<RoutesArgs, String> {
    let mut catalog = false;
    let mut path = None;
    for argument in args {
        match argument.as_str() {
            "--catalog" => catalog = true,
            "-h" | "--help" => return Err(ROUTES_USAGE.to_owned()),
            option if option.starts_with('-') => {
                return Err(format!("unexpected option `{option}`"));
            }
            value => {
                if path.is_some() {
                    return Err(ROUTES_USAGE.to_owned());
                }
                path = Some(value.to_owned());
            }
        }
    }
    Ok(RoutesArgs { catalog, path })
}

fn cmd_routes(args: &[String]) -> Result<(), String> {
    let parsed = parse_routes_args(args)?;
    let bytes = match parsed.path {
        Some(path) => fs::read(&path).map_err(|error| format!("cannot read {path}: {error}"))?,
        None => load_default("--catalog")?,
    };
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|error| format!("invalid JSON: {error}"))?;
    let rows = parse_routes(&value)?;
    print!("{}", render_routes(&rows, parsed.catalog));
    Ok(())
}

const OPENAPI_USAGE: &str = "usage: keldstone openapi [input.json] [--out openapi.json]";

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
                return Err(OPENAPI_USAGE.to_owned());
            }
            argument if argument.starts_with('-') => {
                return Err(format!("unexpected option `{argument}`"));
            }
            argument => {
                if input.is_some() {
                    return Err(OPENAPI_USAGE.to_owned());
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

const CLIENT_USAGE: &str = "usage: keldstone client [--manifest-v3|--manifest-v4|--manifest-v5|--manifest-v6] [--check|--watch] [manifest.json] [output.ts]";

struct ClientArgs {
    manifest_v3: bool,
    manifest_v4: bool,
    manifest_v5: bool,
    manifest_v6: bool,
    check: bool,
    watch: bool,
    manifest: Option<String>,
    output: Option<String>,
}

fn parse_client_args(args: &[String]) -> Result<ClientArgs, String> {
    let manifest_v3 = args.iter().any(|argument| argument == "--manifest-v3");
    let manifest_v4 = args.iter().any(|argument| argument == "--manifest-v4");
    let manifest_v5 = args.iter().any(|argument| argument == "--manifest-v5");
    let manifest_v6 = args.iter().any(|argument| argument == "--manifest-v6");
    let check = args.iter().any(|argument| argument == "--check");
    let watch = args.iter().any(|argument| argument == "--watch");
    let selected = usize::from(manifest_v3)
        + usize::from(manifest_v4)
        + usize::from(manifest_v5)
        + usize::from(manifest_v6);
    if selected > 1 {
        return Err(
            "`--manifest-v3`, `--manifest-v4`, `--manifest-v5`, and `--manifest-v6` are mutually exclusive"
                .to_owned(),
        );
    }
    let positional = args
        .iter()
        .filter(|argument| {
            !matches!(
                argument.as_str(),
                "--manifest-v3"
                    | "--manifest-v4"
                    | "--manifest-v5"
                    | "--manifest-v6"
                    | "--check"
                    | "--watch"
            )
        })
        .cloned()
        .collect::<Vec<_>>();
    if positional
        .iter()
        .any(|argument| argument == "-h" || argument == "--help")
    {
        return Err(CLIENT_USAGE.to_owned());
    }
    let (manifest, output) = match positional.as_slice() {
        [] => (None, None),
        [one] if one.ends_with(".ts") => (None, Some(one.clone())),
        [one] => (Some(one.clone()), None),
        [manifest, output] => (Some(manifest.clone()), Some(output.clone())),
        _ => return Err(CLIENT_USAGE.to_owned()),
    };
    if check && output.is_none() {
        return Err("`--check` requires an output path".to_owned());
    }
    if watch && output.is_none() {
        return Err("`--watch` requires an output path".to_owned());
    }
    if watch && check {
        return Err("`--check` and `--watch` cannot be combined".to_owned());
    }
    Ok(ClientArgs {
        manifest_v3,
        manifest_v4,
        manifest_v5,
        manifest_v6,
        check,
        watch,
        manifest,
        output,
    })
}

fn cmd_client(args: &[String]) -> Result<(), String> {
    let args = parse_client_args(args)?;
    if args.watch {
        return watch_client(args);
    }

    let mut temporary = None;
    let manifest = match args.manifest {
        Some(path) => PathBuf::from(path),
        None if has_export_bin() => {
            let flag = if args.manifest_v6 {
                "--manifest-v6"
            } else if args.manifest_v5 {
                "--manifest-v5"
            } else if args.manifest_v4 {
                "--manifest-v4"
            } else if args.manifest_v3 {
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

    if args.check {
        let output = args
            .output
            .ok_or_else(|| "`--check` requires an output path".to_owned())?;
        let result = check_client_output(&manifest, Path::new(&output));
        drop(temporary);
        return result;
    }

    let result = run_client_generator(&manifest, args.output.as_deref());
    drop(temporary);
    result
}

fn run_client_generator(manifest: &Path, output: Option<&str>) -> Result<(), String> {
    let mut command = client_generator_command()?;
    command.arg(manifest);
    if let Some(output) = output {
        command.arg(output);
    }
    let status = command
        .status()
        .map_err(|error| format!("failed to run keldstone-client-gen: {error}"))?;
    if !status.success() {
        return Err(format!("client generator failed with {status}"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    fs::metadata(path).ok().map(|metadata| FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

fn watch_client(args: ClientArgs) -> Result<(), String> {
    let output = args
        .output
        .clone()
        .ok_or_else(|| "`--watch` requires an output path".to_owned())?;
    let flag = if args.manifest_v6 {
        "--manifest-v6"
    } else if args.manifest_v5 {
        "--manifest-v5"
    } else if args.manifest_v4 {
        "--manifest-v4"
    } else if args.manifest_v3 {
        "--manifest-v3"
    } else {
        "--manifest"
    };
    let explicit = args.manifest.clone().map(PathBuf::from);
    let uses_exporter = explicit.is_none() && has_export_bin();
    if explicit.is_none() && !uses_exporter && !Path::new("contract-manifest.json").exists() {
        return Err(
            "no manifest given and no project `src/bin/export.rs` or `contract-manifest.json` found"
                .to_owned(),
        );
    }
    let mut last_snapshot = if uses_exporter {
        Some(dev::project_snapshot(Path::new(".")))
    } else {
        None
    };
    let watched_manifest = if uses_exporter {
        None
    } else {
        Some(
            explicit
                .clone()
                .unwrap_or_else(|| PathBuf::from("contract-manifest.json")),
        )
    };
    let mut last_manifest = None;
    let mut last_exported: Option<Vec<u8>> = None;
    let mut first = true;
    loop {
        if let Some(manifest) = &watched_manifest {
            let stamp = file_stamp(manifest);
            if first || stamp != last_manifest {
                last_manifest = stamp;
                if let Err(error) = run_client_generator(manifest, Some(&output)) {
                    eprintln!("keldstone: {error}");
                }
            }
        } else if let Some(previous) = &last_snapshot {
            let current = dev::project_snapshot(Path::new("."));
            if first || &current != previous {
                last_snapshot = Some(current);
                match run_export(flag) {
                    Ok(bytes) => {
                        if last_exported.as_deref() != Some(bytes.as_slice()) {
                            match TemporaryFile::write(&bytes)
                                .and_then(|temp| run_client_generator(&temp.path, Some(&output)))
                            {
                                Ok(()) => last_exported = Some(bytes),
                                Err(error) => eprintln!("keldstone: {error}"),
                            }
                        }
                    }
                    Err(error) => eprintln!("keldstone: {error}"),
                }
            }
        }
        first = false;
        thread::sleep(Duration::from_millis(500));
    }
}

fn check_client_output(manifest: &Path, output: &Path) -> Result<(), String> {
    let temporary = TemporaryOutput::beside(output)?;
    let mut command = client_generator_command()?;
    command.arg(manifest).arg(&temporary.path);
    let generated = command
        .output()
        .map_err(|error| format!("failed to run keldstone-client-gen: {error}"))?;
    if !generated.status.success() {
        return Err(format!(
            "client generator failed: {}",
            String::from_utf8_lossy(&generated.stderr).trim()
        ));
    }
    let generated = fs::read(&temporary.path)
        .map_err(|error| format!("client generator did not write output: {error}"))?;
    let existing = match fs::read(output) {
        Ok(existing) => existing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "client file {} does not exist; generate it first",
                output.display()
            ));
        }
        Err(error) => {
            return Err(format!("cannot read {}: {error}", output.display()));
        }
    };
    if existing == generated {
        println!("client is up to date: {}", output.display());
        return Ok(());
    }
    let line = first_difference_line(&existing, &generated);
    Err(match line {
        Some(line) => format!(
            "generated client is stale: {} differs from manifest output at line {line}",
            output.display()
        ),
        None => format!(
            "generated client is stale: {} differs from manifest output",
            output.display()
        ),
    })
}

fn first_difference_line(left: &[u8], right: &[u8]) -> Option<usize> {
    let left = String::from_utf8_lossy(left);
    let right = String::from_utf8_lossy(right);
    let mut left_lines = left.lines();
    let mut right_lines = right.lines();
    let mut line = 1;
    loop {
        match (left_lines.next(), right_lines.next()) {
            (Some(left), Some(right)) if left == right => line += 1,
            (Some(_), Some(_)) | (Some(_), None) | (None, Some(_)) => return Some(line),
            (None, None) => return None,
        }
    }
}

fn client_generator_command() -> Result<Command, String> {
    if let Some(value) = env::var_os("KELDSTONE_CLIENT_GEN") {
        return Ok(Command::new(value));
    }
    let local = PathBuf::from("node_modules/.bin/keldstone-client-gen");
    if local.exists() {
        return Ok(Command::new(local));
    }
    let dist = PathBuf::from("packages/client/dist/cli.js");
    if dist.exists() {
        let mut command = Command::new("node");
        command.arg(dist);
        return Ok(command);
    }
    Ok(Command::new("keldstone-client-gen"))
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

fn load_default(flag: &str) -> Result<Vec<u8>, String> {
    if has_export_bin() {
        return run_export(flag);
    }
    let fallbacks: &[&str] = match flag {
        "--openapi" => &["openapi.json"],
        "--catalog" => &[
            "route-catalog.json",
            "contract-manifest.json",
            "openapi.json",
        ],
        _ => &["contract-manifest.json", "openapi.json"],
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
        return routes.iter().map(parse_route_row).collect();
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
                    kind: None,
                    stream: false,
                    contract_error: None,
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

fn parse_route_row(route: &Value) -> Result<RouteRow, String> {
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
        kind: route.get("kind").and_then(Value::as_str).map(str::to_owned),
        stream: route
            .get("requestStreaming")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || route
                .get("requestStream")
                .is_some_and(|stream| !stream.is_null()),
        contract_error: route
            .get("contractError")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn required_string(value: &Value, field: &str) -> Result<String, String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("route is missing string field `{field}`"))
}

fn render_routes(rows: &[RouteRow], catalog_requested: bool) -> String {
    if rows.is_empty() {
        return "no routes found\n".to_owned();
    }
    let expanded = catalog_requested
        || rows
            .iter()
            .any(|row| row.kind.is_some() || row.stream || row.contract_error.is_some());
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
    if expanded {
        let kind_width = rows
            .iter()
            .map(|row| row.kind.as_deref().unwrap_or("-").len())
            .max()
            .unwrap_or(4)
            .max(4);
        let mut output = format!(
            "{:<method_width$}  {:<path_width$}  {:<kind_width$}  STREAM  {:<operation_width$}  SUMMARY\n",
            "METHOD", "PATH", "KIND", "OPERATION"
        );
        for row in rows {
            output.push_str(&format!(
                "{:<method_width$}  {:<path_width$}  {:<kind_width$}  {:<6}  {:<operation_width$}  {}\n",
                row.method,
                row.path,
                row.kind.as_deref().unwrap_or("-"),
                if row.stream { "yes" } else { "-" },
                row.operation,
                row.summary
            ));
        }
        let issues = rows
            .iter()
            .filter_map(|row| row.contract_error.as_ref().map(|error| (row, error)))
            .collect::<Vec<_>>();
        if !issues.is_empty() {
            output.push_str("\nContract issues:\n");
            for (row, error) in issues {
                output.push_str(&format!("  {} {}: {}\n", row.method, row.path, error));
            }
        }
        return output;
    }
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
            "keldstone-manifest-{}-{stamp}.json",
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

struct TemporaryOutput {
    path: PathBuf,
}

impl TemporaryOutput {
    fn beside(output: &Path) -> Result<Self, String> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let parent = output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let name = output
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("client.ts");
        let path = parent.join(format!(
            ".{name}.keldstone-check-{}-{stamp}.tmp",
            std::process::id()
        ));
        Ok(Self { path })
    }
}

impl Drop for TemporaryOutput {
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
            "keldstone-cli-test-{}-{suffix}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn new_api_project_writes_expected_files() {
        let target = temp_target("api");
        create_project(&target, "demo-api", Template::Api, &[]).unwrap();
        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap();
        assert!(cargo.contains("name = \"demo-api\""));
        assert!(cargo.contains("features = [\"batteries\"]"));
        assert!(!cargo.contains("keldstone-panel"));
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
    fn new_projects_emit_keldstone_metadata_and_managed_markers() {
        for template in [
            Template::Api,
            Template::Web,
            Template::Full,
            Template::Stack,
            Template::Fullstack,
        ] {
            let target = temp_target(&format!("metadata-{}", template.name()));
            create_project(&target, "demo-meta", template, &[]).unwrap();
            let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap();
            assert!(cargo.contains("[package.metadata.keldstone]"), "{cargo}");
            assert!(
                cargo.contains(&format!("template = \"{}\"", template.name())),
                "{cargo}"
            );
            assert!(cargo.contains("batteries = []"), "{cargo}");
            assert!(
                cargo.contains(&format!("version = \"{}\"", env!("CARGO_PKG_VERSION"))),
                "{cargo}"
            );
            assert!(cargo.contains("# keldstone:managed"), "{cargo}");
            assert!(
                cargo.contains("# keldstone:battery-dependencies:start"),
                "{cargo}"
            );
            let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap();
            assert!(lib.contains("// keldstone:battery-"), "{lib}");
            let main = fs::read_to_string(target.join("src/main.rs")).unwrap();
            assert!(main.contains("// keldstone:battery-"), "{main}");
            assert!(!lib.contains("__BATTERY_"), "{lib}");
            assert!(!main.contains("__BATTERY_"), "{main}");
            fs::remove_dir_all(target).unwrap();
        }
    }

    #[test]
    fn new_expands_battery_prerequisites_and_writes_new_battery_wiring() {
        let parsed = parse_new_args(&[
            "demo-orgs".to_owned(),
            "--template".to_owned(),
            "fullstack".to_owned(),
            "--with".to_owned(),
            "orgs".to_owned(),
        ])
        .unwrap();
        assert_eq!(
            parsed.batteries,
            vec![Battery::Orgs, Battery::AuthSession, Battery::AuthSqlx]
        );
        let target = temp_target("fullstack-orgs");
        create_project(&target, "demo-orgs", Template::Fullstack, &parsed.batteries).unwrap();
        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap();
        for battery in ["orgs", "auth-session", "auth-sqlx"] {
            assert!(
                cargo.contains(&format!("\"{battery}\"")),
                "missing {battery}: {cargo}"
            );
        }
        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap();
        assert!(
            lib.contains("SqlxAuthStore::new(battery_pool.clone())"),
            "{lib}"
        );
        assert!(lib.contains(".with_database(database)"), "{lib}");
        assert!(
            lib.contains("pub fn app(database: keldstone_sqlx::Database<sqlx::Sqlite>)"),
            "{lib}"
        );
        let main = fs::read_to_string(target.join("src/main.rs")).unwrap();
        assert!(main.contains("keldstone_auth_sqlx::setup_sqlite"), "{main}");
        assert!(main.contains("keldstone_orgs::setup_sqlite"), "{main}");
        assert!(main.contains("::app(database)"), "{main}");
        let export = fs::read_to_string(target.join("src/bin/export.rs")).unwrap();
        assert!(export.contains("connect_lazy"), "{export}");
        assert!(
            export.contains("::app(keldstone_sqlx::Database::new(pool))"),
            "{export}"
        );
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn new_with_panel_adds_dependency_debug_mount_and_readme_note() {
        for (template, name) in [
            (Template::Api, "demo-panel-api"),
            (Template::Web, "demo-panel-web"),
            (Template::Full, "demo-panel-full"),
        ] {
            let target = temp_target(name);
            create_project(&target, name, template, &[Battery::Panel]).unwrap();
            let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap();
            assert!(cargo.contains("keldstone-panel = \"1.5.0\""), "{name}");
            assert!(!cargo.contains("__PANEL_DEPENDENCY__"), "{name}");
            let main = fs::read_to_string(target.join("src/main.rs")).unwrap();
            assert!(main.contains("keldstone_panel::Panel::new()"), "{name}");
            assert!(main.contains("mount(&mut app, \"/_keldstone\")"), "{name}");
            assert!(main.contains("#[cfg(debug_assertions)]"), "{name}");
            let crate_name = name.replace('-', "_");
            let app_call = if template == Template::Full {
                format!("let app = {crate_name}::app(db);")
            } else {
                format!("let app = {crate_name}::app();")
            };
            assert!(main.contains(&app_call), "{name}");
            assert!(
                main.contains("#[cfg(not(debug_assertions))]\n    use keldstone_panel as _;"),
                "{name}"
            );
            assert!(
                !main.contains(&format!("let mut app = {crate_name}::app")),
                "{name} should not leave an unused mut binding in release builds"
            );
            assert!(
                main.contains("developer panel: http://{}/_keldstone/"),
                "{name}"
            );
            assert!(!main.contains("__APP_SETUP__"), "{name}");
            assert!(!main.contains("__PANEL_URL__"), "{name}");
            let readme = fs::read_to_string(target.join("README.md")).unwrap();
            assert!(
                readme.contains("debug build mounts the developer panel"),
                "{name}"
            );
            assert!(!readme.contains("__PANEL_NOTE__"), "{name}");
            assert!(!main.contains("__CRATE__"), "{name}");
            fs::remove_dir_all(target).unwrap();
        }

        let parsed = parse_new_args(&[
            "demo".to_owned(),
            "--template".to_owned(),
            "full".to_owned(),
            "--with-panel".to_owned(),
        ])
        .unwrap();
        assert_eq!(parsed.name, "demo");
        assert_eq!(parsed.template, Template::Full);
        assert_eq!(parsed.batteries, vec![Battery::Panel]);
        assert_eq!(
            parse_new_args(&[
                "demo".to_owned(),
                "--template".to_owned(),
                "fullstack".to_owned(),
                "--with".to_owned(),
                "jobs,mail".to_owned()
            ])
            .unwrap()
            .batteries,
            vec![Battery::Jobs, Battery::Mail]
        );
        assert!(
            parse_new_args(&[
                "demo".to_owned(),
                "--template".to_owned(),
                "api".to_owned(),
                "--with".to_owned(),
                "telemetry".to_owned()
            ])
            .is_err()
        );
        assert!(parse_new_args(&["demo".to_owned(), "--bad".to_owned()]).is_err());
    }

    #[test]
    fn panel_and_auth_ui_generate_valid_app_setup() {
        let target = temp_target("full-panel-auth-ui");
        create_project(
            &target,
            "demo-panel-auth",
            Template::Full,
            &[Battery::Panel, Battery::AuthUi, Battery::AuthSession],
        )
        .unwrap();
        let main = fs::read_to_string(target.join("src/main.rs")).unwrap();
        assert!(
            main.contains("let mut app = demo_panel_auth::app(db);"),
            "{main}"
        );
        assert!(
            main.contains("#[cfg(not(debug_assertions))]\n    use keldstone_panel as _;"),
            "{main}"
        );
        assert!(main.contains("keldstone_panel::Panel::new()"), "{main}");
        assert!(main.contains("keldstone_auth_ui::AuthUi::new()"), "{main}");
        fs::remove_dir_all(target).unwrap();

        let target = temp_target("full-auth-ui");
        create_project(
            &target,
            "demo-auth-ui",
            Template::Full,
            &[Battery::AuthUi, Battery::AuthSession],
        )
        .unwrap();
        let main = fs::read_to_string(target.join("src/main.rs")).unwrap();
        assert!(
            main.contains("let mut app = demo_auth_ui::app(db);"),
            "{main}"
        );
        assert!(
            !main.contains("keldstone_panel as _"),
            "auth-ui-only starters should not reference the panel crate:\n{main}"
        );
        assert!(!main.contains("keldstone_panel::"), "{main}");
        assert!(main.contains("keldstone_auth_ui::AuthUi::new()"), "{main}");
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn new_web_project_includes_static_assets() {
        let target = temp_target("web");
        create_project(&target, "demo-web", Template::Web, &[]).unwrap();
        assert!(target.join("public/index.html").exists());
        let lib = fs::read_to_string(target.join("src/lib.rs")).unwrap();
        assert!(lib.contains("serve_static"));
        assert!(lib.contains("/health/live"));
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn new_full_project_includes_sqlx_and_template_files() {
        let target = temp_target("full");
        create_project(&target, "demo-full", Template::Full, &[]).unwrap();
        assert!(target.join("migrations/0001_init.sql").exists());
        assert!(target.join("templates/index.html").exists());
        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap();
        assert!(cargo.contains("keldstone-sqlx"));
        assert!(cargo.contains("keldstone-templates"));
        assert!(cargo.contains("keldstone-jobs"));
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
        for keyword in [
            "match", "type", "self", "Self", "async", "gen", "try", "crate",
        ] {
            let error = validate_package_name(keyword).unwrap_err();
            assert!(
                error.contains("Rust keyword"),
                "`{keyword}` should be rejected as a keyword: {error}"
            );
        }
        assert!(validate_package_name("good-name").is_ok());
        assert!(validate_package_name("matchbox").is_ok());
        assert!(validate_package_name("typewriter").is_ok());
    }

    #[test]
    fn client_flag_parses_manifest_v3_and_positional_arguments() {
        let args = parse_client_args(&["--manifest-v3".to_owned(), "out.ts".to_owned()]).unwrap();
        assert!(args.manifest_v3);
        assert!(!args.manifest_v4);
        assert!(!args.manifest_v5);
        assert!(!args.check);
        assert_eq!(args.manifest, None);
        assert_eq!(args.output.as_deref(), Some("out.ts"));

        let args =
            parse_client_args(&["manifest.json".to_owned(), "client.ts".to_owned()]).unwrap();
        assert!(!args.manifest_v3);
        assert!(!args.manifest_v4);
        assert!(!args.manifest_v5);
        assert_eq!(args.manifest.as_deref(), Some("manifest.json"));
        assert_eq!(args.output.as_deref(), Some("client.ts"));
        assert!(parse_client_args(&["--help".to_owned()]).is_err());

        let args = parse_client_args(&["--manifest-v5".to_owned(), "out.ts".to_owned()]).unwrap();
        assert!(!args.manifest_v3 && !args.manifest_v4 && args.manifest_v5);
        assert!(
            parse_client_args(&["--manifest-v4".to_owned(), "--manifest-v5".to_owned()]).is_err()
        );

        let args = parse_client_args(&[
            "--check".to_owned(),
            "manifest.json".to_owned(),
            "out.ts".to_owned(),
        ])
        .unwrap();
        assert!(args.check);
        assert!(parse_client_args(&["--check".to_owned(), "manifest.json".to_owned()]).is_err());
        assert_eq!(first_difference_line(b"a\nb\n", b"a\nc\n"), Some(2));
        assert_eq!(first_difference_line(b"a\n", b"a\n"), None);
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
                kind: None,
                stream: false,
                contract_error: None,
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
        let table = render_routes(&rows, false);
        assert!(table.contains("GET"));
        assert!(table.contains("/users/{id}"));
    }

    #[test]
    fn routes_parse_catalog_kinds_streaming_and_contract_errors() {
        let catalog = serde_json::json!({
            "routes": [
                {
                    "method": "GET",
                    "path": "/ws",
                    "kind": "websocket",
                    "operationId": "chat",
                    "requestStreaming": false
                },
                {
                    "method": "POST",
                    "path": "/events",
                    "kind": "typed",
                    "requestStreaming": true,
                    "contractError": "unsupported schema"
                }
            ]
        });
        let rows = parse_routes(&catalog).unwrap();
        assert_eq!(rows[0].kind.as_deref(), Some("websocket"));
        assert!(rows[1].stream);
        assert_eq!(
            rows[1].contract_error.as_deref(),
            Some("unsupported schema")
        );
        let table = render_routes(&rows, true);
        assert!(table.contains("KIND"), "{table}");
        assert!(table.contains("STREAM"), "{table}");
        assert!(table.contains("websocket"), "{table}");
        assert!(table.contains("yes"), "{table}");
        assert!(table.contains("Contract issues:"), "{table}");

        let routes = parse_routes_args(&["--catalog".to_owned()]).unwrap();
        assert!(routes.catalog);
        assert!(routes.path.is_none());
        assert!(parse_routes_args(&["--catalog".to_owned(), "--help".to_owned()]).is_err());
        assert!(parse_routes_args(&["--unknown".to_owned()]).is_err());
    }

    #[test]
    fn openapi_validation_checks_version() {
        assert_eq!(
            validate_openapi(&serde_json::json!({"openapi":"3.1.0","paths":{"/a":{}}})).unwrap(),
            1
        );
        assert!(validate_openapi(&serde_json::json!({"openapi":"3.0.0"})).is_err());
    }

    #[test]
    fn new_stack_and_fullstack_projects_include_expected_starters() {
        let stack = temp_target("stack");
        create_project(&stack, "demo-stack", Template::Stack, &[]).unwrap();
        assert!(
            fs::read_to_string(stack.join("src/lib.rs"))
                .unwrap()
                .contains("AppContext")
        );
        assert!(
            fs::read_to_string(stack.join("Cargo.toml"))
                .unwrap()
                .contains("keldstone-stack")
        );
        let stack_main = fs::read_to_string(stack.join("src/main.rs")).unwrap();
        assert!(stack_main.contains("mount_panel"));
        assert!(stack_main.contains("#[cfg(debug_assertions)]"));
        let fullstack = temp_target("fullstack");
        create_project(&fullstack, "demo-fullstack", Template::Fullstack, &[]).unwrap();
        assert!(fullstack.join("frontend/vite.config.ts").exists());
        assert!(fullstack.join("public/.gitkeep").exists());
    }

    #[test]
    fn new_lifecycle_and_sqlx_variants_include_wiring() {
        let stack = temp_target("stack-lifecycle");
        create_project(
            &stack,
            "demo-stack-lifecycle",
            Template::Stack,
            &[Battery::Lifecycle],
        )
        .unwrap();
        let main = fs::read_to_string(stack.join("src/main.rs")).unwrap();
        assert!(main.contains("Lifecycle::new"));
        assert!(stack.join("src/bin/db.rs").exists());
        let cargo = fs::read_to_string(stack.join("Cargo.toml")).unwrap();
        assert!(cargo.contains("\"lifecycle\""));
        assert!(cargo.contains("serde_json"));

        let fullstack = temp_target("fullstack-sqlx-lifecycle");
        create_project(
            &fullstack,
            "demo-fullstack-sqlx",
            Template::Fullstack,
            &[Battery::Sqlx, Battery::Lifecycle],
        )
        .unwrap();
        assert!(fullstack.join("src/bin/db.rs").exists());
        assert!(fullstack.join("migrations/0001_init.sql").exists());
        let main = fs::read_to_string(fullstack.join("src/main.rs")).unwrap();
        assert!(main.contains("Lifecycle::new"));
        fs::remove_dir_all(stack).unwrap();
        fs::remove_dir_all(fullstack).unwrap();
    }

    #[test]
    fn stack_panel_uses_stack_feature_without_direct_dependency() {
        let target = temp_target("stack-panel");
        create_project(
            &target,
            "demo-stack-panel",
            Template::Stack,
            &[Battery::Panel],
        )
        .unwrap();
        let cargo = fs::read_to_string(target.join("Cargo.toml")).unwrap();
        assert!(
            !cargo.contains("keldstone-panel ="),
            "stack panel should use keldstone-stack's panel feature:\n{cargo}"
        );
        assert!(cargo.contains("keldstone-stack"));
        let main = fs::read_to_string(target.join("src/main.rs")).unwrap();
        assert!(main.contains("mount_panel"), "{main}");
        assert!(main.contains("#[cfg(debug_assertions)]"), "{main}");
        assert!(!main.contains("keldstone_panel::"), "{main}");
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn client_watch_requires_an_output_and_cannot_combine_with_check() {
        assert!(parse_client_args(&["--watch".to_owned()]).is_err());
        assert!(
            parse_client_args(&[
                "--watch".to_owned(),
                "--check".to_owned(),
                "client.ts".to_owned()
            ])
            .is_err()
        );
        let args = parse_client_args(&["--watch".to_owned(), "client.ts".to_owned()]).unwrap();
        assert!(args.watch);
        assert_eq!(args.output.as_deref(), Some("client.ts"));
    }
}
