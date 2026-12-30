use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

mod dev_compose;
mod migrations;

pub(crate) const USAGE: &str = "\
usage: keldstone generate <route|resource|job|mailer|test|migration|deployment> <name> [--path <path>] [--template-dir <dir>] [--crud] [--admin] [--down]
       keldstone generate migration <name> --companions <a,b> --dialect <sqlite|postgres|mysql> [--name <name>] [--out <path>]
       keldstone generate deployment dev-compose [--out <dir>]";

struct GenerateArgs {
    kind: String,
    name: String,
    route_path: Option<String>,
    template_dir: Option<PathBuf>,
    crud: bool,
    admin: bool,
    down: bool,
    companions: Vec<String>,
    dialect: Option<String>,
    output: Option<PathBuf>,
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let parsed = parse(args)?;
    validate_kind_flags(&parsed)?;
    let template = load_override(&parsed)?;
    match parsed.kind.as_str() {
        "route" => generate_route(&parsed, template.as_deref()),
        "resource" => generate_resource(&parsed, template.as_deref()),
        "job" => generate_job(&parsed),
        "mailer" => generate_mailer(&parsed),
        "test" => generate_test(&parsed),
        "migration" => generate_migration(&parsed),
        "deployment" => generate_deployment(&parsed),
        other => Err(format!(
            "unknown generator `{other}`; expected route, resource, job, mailer, test, migration, or deployment"
        )),
    }
}

fn validate_kind_flags(args: &GenerateArgs) -> Result<(), String> {
    if (!args.companions.is_empty() || args.dialect.is_some()) && args.kind != "migration" {
        return Err(
            "`--companions` and `--dialect` are only valid with `generate migration`".to_owned(),
        );
    }
    if args.output.is_some() && !matches!(args.kind.as_str(), "migration" | "deployment") {
        return Err("`--output` is only valid with `generate migration` and `generate deployment dev-compose`".to_owned());
    }
    if args.kind == "migration" && args.companions.is_empty() && args.dialect.is_some() {
        return Err("`--dialect` requires at least one `--companions` value".to_owned());
    }
    if args.kind == "migration"
        && args.companions.is_empty()
        && (args.output.is_some() || args.route_path.is_some())
    {
        return Err("output paths require the companion migration generator (`--companions` and `--dialect`)".to_owned());
    }
    Ok(())
}

fn parse(args: &[String]) -> Result<GenerateArgs, String> {
    let mut positional = Vec::new();
    let mut route_path = None;
    let mut template_dir = None;
    let mut crud = false;
    let mut admin = false;
    let mut down = false;
    let mut name_option = None;
    let mut companions = Vec::new();
    let mut dialect = None;
    let mut output = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--path" => {
                index += 1;
                route_path = Some(
                    args.get(index)
                        .ok_or_else(|| "`--path` needs a value".to_owned())?
                        .clone(),
                );
            }
            "--name" => {
                index += 1;
                name_option = Some(
                    args.get(index)
                        .ok_or_else(|| "`--name` needs a value".to_owned())?
                        .clone(),
                );
            }
            "--output" | "--out" | "--out-dir" => {
                index += 1;
                output =
                    Some(PathBuf::from(args.get(index).ok_or_else(|| {
                        format!("`{}` needs a value", args[index - 1])
                    })?));
            }
            "--companions" | "--companion" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "`--companions` needs a value".to_owned())?;
                for companion in value.split(',') {
                    let companion = companion.trim();
                    if companion.is_empty() {
                        return Err("`--companions` contains an empty name".to_owned());
                    }
                    companions.push(companion.to_owned());
                }
            }
            "--dialect" => {
                index += 1;
                if dialect.is_some() {
                    return Err("`--dialect` may only be given once".to_owned());
                }
                dialect = Some(
                    args.get(index)
                        .ok_or_else(|| "`--dialect` needs a value".to_owned())?
                        .to_ascii_lowercase(),
                );
            }
            "--template-dir" => {
                index += 1;
                template_dir =
                    Some(PathBuf::from(args.get(index).ok_or_else(|| {
                        "`--template-dir` needs a value".to_owned()
                    })?));
            }
            "-h" | "--help" => return Err(USAGE.to_owned()),
            "--crud" => crud = true,
            "--admin" => {
                admin = true;
                crud = true;
            }
            "--down" => down = true,
            value if value.starts_with('-') => return Err(format!("unexpected option `{value}`")),
            value => positional.push(value.to_owned()),
        }
        index += 1;
    }
    if positional.is_empty() {
        return Err(USAGE.to_owned());
    }
    let kind = positional[0].to_ascii_lowercase();
    let positional_name = positional.get(1).cloned();
    let name = match (positional_name, name_option) {
        (Some(positional), Some(option)) if positional != option => {
            return Err(format!(
                "`--name {option}` conflicts with positional name `{positional}`"
            ));
        }
        (Some(positional), _) => positional,
        (None, Some(option)) => option,
        (None, None) => return Err(USAGE.to_owned()),
    };
    Ok(GenerateArgs {
        kind,
        name,
        route_path,
        template_dir,
        crud,
        admin,
        down,
        companions,
        dialect,
        output,
    })
}

fn load_override(args: &GenerateArgs) -> Result<Option<String>, String> {
    let Some(directory) = &args.template_dir else {
        return Ok(None);
    };
    let candidates = [
        directory.join(&args.kind),
        directory.join(format!("{}.rs", args.kind)),
        directory.join(format!("{}.md", args.kind)),
    ];
    for candidate in candidates {
        if candidate.is_file() {
            return fs::read_to_string(&candidate)
                .map(Some)
                .map_err(|error| format!("cannot read {}: {error}", candidate.display()));
        }
    }
    Ok(None)
}

fn render(template: &str, args: &GenerateArgs) -> String {
    let snake = to_snake(&args.name);
    let pascal = to_pascal(&args.name);
    template
        .replace("{{name}}", &args.name)
        .replace("{{snake}}", &snake)
        .replace("{{pascal}}", &pascal)
        .replace("{{path}}", &format!("/{}", snake))
}

fn write_file(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    }
    fs::write(path, content)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    println!("wrote {}", path.display());
    Ok(())
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || !name.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
        || name.starts_with(|character: char| character.is_ascii_digit())
    {
        return Err(format!("invalid generator name `{name}`"));
    }
    Ok(())
}

fn generate_route(args: &GenerateArgs, template: Option<&str>) -> Result<(), String> {
    validate_name(&args.name)?;
    let snake = to_snake(&args.name);
    let route_path = args
        .route_path
        .clone()
        .unwrap_or_else(|| format!("/{snake}"));
    if !route_path.starts_with('/') {
        return Err("route `--path` must begin with `/`".to_owned());
    }
    let source = template.map(str::to_owned).unwrap_or_else(|| {
        format!(
            "use keldstone::{{Ctx, Json, JsonSchema}};\nuse serde::Serialize;\n\n#[derive(Debug, Serialize, JsonSchema)]\npub struct {pascal}Response {{\n    pub message: String,\n}}\n\npub async fn {snake}_handler<S: Send + Sync + 'static>(\n    _ctx: Ctx<(), S>,\n) -> Json<{pascal}Response> {{\n    Json({pascal}Response {{\n        message: \"TODO: implement {snake}\".to_owned(),\n    }})\n}}\n\n// Register in your app:\n// app.get(\"{route_path}\")\n//     .input::<()>()\n//     .operation_id(\"{snake}\")\n//     .handle({snake}_handler)?;\n",
            pascal = to_pascal(&args.name),
            snake = snake,
            route_path = route_path,
        )
    });
    write_file(
        &Path::new("src").join("routes").join(format!("{snake}.rs")),
        &render(&source, args),
    )?;
    if register_generated(&snake, &format!("{snake}_handler"), &route_path)? {
        println!("registered {snake} in src/routes/mod.rs");
    } else {
        println!(
            "register it with:\n  app.get(\"{route_path}\").input::<()>().handle({snake}_handler)?;"
        );
    }
    Ok(())
}

fn generate_resource(args: &GenerateArgs, template: Option<&str>) -> Result<(), String> {
    validate_name(&args.name)?;
    let snake = to_snake(&args.name);
    let pascal = to_pascal(&args.name);
    if args.crud || args.admin {
        if template.is_some() {
            return Err("`--crud`/`--admin` cannot be combined with `--template-dir`".to_owned());
        }
        return generate_resource_crud(args, &snake, &pascal);
    }
    if let Some(template) = template {
        return write_file(
            &Path::new("src").join("routes").join(format!("{snake}.rs")),
            &render(template, args),
        );
    }
    let migration = format!(
        "-- Add the {snake} table here.\n-- Example:\n-- CREATE TABLE IF NOT EXISTS {snake} (\n--     id INTEGER PRIMARY KEY AUTOINCREMENT,\n--     name TEXT NOT NULL\n-- );\n"
    );
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    write_file(
        &Path::new("migrations").join(format!("{timestamp}_create_{snake}.sql")),
        &migration,
    )?;
    let route = format!(
        "use keldstone::{{Ctx, Json, JsonSchema}};\nuse serde::Serialize;\n\n#[derive(Debug, Serialize, JsonSchema)]\npub struct {pascal} {{\n    pub id: u32,\n    pub name: String,\n}}\n\npub async fn list_{snake}<S: Send + Sync + 'static>(\n    _ctx: Ctx<(), S>,\n) -> Json<Vec<{pascal}>> {{\n    Json(Vec::new())\n}}\n\n// Next: wire a SQLx query and register the route.\n// app.get(\"/{snake}\").input::<()>().handle(list_{snake})?;\n"
    );
    write_file(
        &Path::new("src").join("routes").join(format!("{snake}.rs")),
        &render(&route, args),
    )?;
    if register_generated(&snake, &format!("list_{snake}"), &format!("/{snake}"))? {
        println!("registered {snake} in src/routes/mod.rs");
    }
    Ok(())
}

const CRUD_TEMPLATE: &str = r#"use keldstone::{App, Ctx, Input, Json, JsonSchema, NoContent, ProblemDetails, RouteError};
__ADMIN_IMPORTS__use keldstone_sqlx::Database;
use serde::{Deserialize, Serialize};
use sqlx::Sqlite;

#[derive(Serialize, JsonSchema)]
pub struct __PASCAL__ {
    pub id: u32,
    pub name: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Deserialize, JsonSchema)]
pub struct __PASCAL__Body {
    pub name: String,
}

#[derive(Input)]
struct IdInput {
    #[input(path)]
    id: u32,
}

#[derive(Input)]
struct CreateInput {
    #[input(body)]
    body: __PASCAL__Body,
}

#[derive(Input)]
struct UpdateInput {
    #[input(path)]
    id: u32,
    #[input(body)]
    body: __PASCAL__Body,
}

fn row_to_item(row: (i64, String, String, String)) -> Result<__PASCAL__, ProblemDetails> {
    Ok(__PASCAL__ {
        id: u32::try_from(row.0).map_err(|_| db_error())?,
        name: row.1,
        created_at: row.2,
        updated_at: row.3,
    })
}

fn db_error() -> ProblemDetails {
    ProblemDetails::new(
        keldstone::http::StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
    )
    .with_detail("database operation failed")
}

fn not_found() -> ProblemDetails {
    ProblemDetails::new(keldstone::http::StatusCode::NOT_FOUND, "Not Found")
        .with_detail("resource not found")
}

async fn list<S: Send + Sync + 'static>(
    _ctx: Ctx<(), S>,
    db: Database<Sqlite>,
) -> Result<Json<Vec<__PASCAL__>>, ProblemDetails> {
    let rows: Vec<(i64, String, String, String)> = sqlx::query_as(
        "SELECT id, name, created_at, updated_at FROM __SNAKE__ ORDER BY id",
    )
    .fetch_all(db.pool())
    .await
    .map_err(|_| db_error())?;
    let items = rows
        .into_iter()
        .map(row_to_item)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(items))
}

async fn get<S: Send + Sync + 'static>(
    ctx: Ctx<IdInput, S>,
    db: Database<Sqlite>,
) -> Result<Json<Option<__PASCAL__>>, ProblemDetails> {
    let row: Option<(i64, String, String, String)> = sqlx::query_as(
        "SELECT id, name, created_at, updated_at FROM __SNAKE__ WHERE id = ?",
    )
    .bind(i64::from(ctx.id))
    .fetch_optional(db.pool())
    .await
    .map_err(|_| db_error())?;
    Ok(Json(row.map(row_to_item).transpose()?))
}

async fn create<S: Send + Sync + 'static>(
    ctx: Ctx<CreateInput, S>,
    db: Database<Sqlite>,
) -> Result<Json<__PASCAL__>, ProblemDetails> {
    let name = ctx.body.name.trim();
    if name.is_empty() {
        return Err(ProblemDetails::new(
            keldstone::http::StatusCode::BAD_REQUEST,
            "Bad Request",
        )
        .with_detail("name is required"));
    }
    let result = sqlx::query("INSERT INTO __SNAKE__ (name) VALUES (?)")
        .bind(name)
        .execute(db.pool())
        .await
        .map_err(|_| db_error())?;
    let row: (i64, String, String, String) = sqlx::query_as(
        "SELECT id, name, created_at, updated_at FROM __SNAKE__ WHERE id = ?",
    )
    .bind(result.last_insert_rowid())
    .fetch_one(db.pool())
    .await
    .map_err(|_| db_error())?;
    Ok(Json(row_to_item(row)?))
}

async fn update<S: Send + Sync + 'static>(
    ctx: Ctx<UpdateInput, S>,
    db: Database<Sqlite>,
) -> Result<Json<__PASCAL__>, ProblemDetails> {
    let name = ctx.body.name.trim();
    if name.is_empty() {
        return Err(ProblemDetails::new(
            keldstone::http::StatusCode::BAD_REQUEST,
            "Bad Request",
        )
        .with_detail("name is required"));
    }
    let result = sqlx::query(
        "UPDATE __SNAKE__ SET name = ?, updated_at = CURRENT_TIMESTAMP WHERE id = ?",
    )
    .bind(name)
    .bind(i64::from(ctx.id))
    .execute(db.pool())
    .await
    .map_err(|_| db_error())?;
    if result.rows_affected() == 0 {
        return Err(not_found());
    }
    let row: (i64, String, String, String) = sqlx::query_as(
        "SELECT id, name, created_at, updated_at FROM __SNAKE__ WHERE id = ?",
    )
    .bind(i64::from(ctx.id))
    .fetch_one(db.pool())
    .await
    .map_err(|_| db_error())?;
    Ok(Json(row_to_item(row)?))
}

async fn delete<S: Send + Sync + 'static>(
    ctx: Ctx<IdInput, S>,
    db: Database<Sqlite>,
) -> Result<NoContent, ProblemDetails> {
    let result = sqlx::query("DELETE FROM __SNAKE__ WHERE id = ?")
        .bind(i64::from(ctx.id))
        .execute(db.pool())
        .await
        .map_err(|_| db_error())?;
    if result.rows_affected() == 0 {
        return Err(not_found());
    }
    Ok(NoContent)
}
__ADMIN_BODY__
pub fn register<S: Send + Sync + 'static>(
    app: &mut App<S>,
    database: Database<Sqlite>,
) -> Result<(), RouteError> {
    app.get("/__SNAKE__")
        .input::<()>()
        .operation_id("list__PASCAL__")
        .handle({
            let db = database.clone();
            move |ctx: Ctx<(), S>| {
                let db = db.clone();
                async move { list(ctx, db).await }
            }
        })?;
    app.get("/__SNAKE__/{id}")
        .input::<IdInput>()
        .operation_id("get__PASCAL__")
        .handle({
            let db = database.clone();
            move |ctx: Ctx<IdInput, S>| {
                let db = db.clone();
                async move { get(ctx, db).await }
            }
        })?;
    app.post("/__SNAKE__")
        .input::<CreateInput>()
        .operation_id("create__PASCAL__")
        .handle({
            let db = database.clone();
            move |ctx: Ctx<CreateInput, S>| {
                let db = db.clone();
                async move { create(ctx, db).await }
            }
        })?;
    app.put("/__SNAKE__/{id}")
        .input::<UpdateInput>()
        .operation_id("update__PASCAL__")
        .handle({
            let db = database.clone();
            move |ctx: Ctx<UpdateInput, S>| {
                let db = db.clone();
                async move { update(ctx, db).await }
            }
        })?;
    app.delete("/__SNAKE__/{id}")
        .input::<IdInput>()
        .operation_id("delete__PASCAL__")
        .handle({
            let db = database;
            move |ctx: Ctx<IdInput, S>| {
                let db = db.clone();
                async move { delete(ctx, db).await }
            }
        })?;
__ADMIN_ROUTE__
    Ok(())
}
"#;

const ADMIN_IMPORTS: &str = "use keldstone::{RawCtx, Response};\n";

const ADMIN_BODY: &str = r###"
const ADMIN_HTML: &str = r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>__SNAKE__ admin</title></head>
<body>
<h1>__SNAKE__</h1>
<p>This is an app-owned scaffold. Protect this page with your application auth before exposing it.</p>
<form id="create"><input id="name" placeholder="name" required><button>Create</button></form>
<ul id="items"></ul>
<script>
const base = "/__SNAKE__";
async function load() {
  const response = await fetch(base);
  const items = await response.json();
  const list = document.getElementById("items");
  list.replaceChildren();
  for (const item of items) {
    const row = document.createElement("li");
    row.textContent = `${item.id} ${item.name} `;
    const remove = document.createElement("button");
    remove.textContent = "Delete";
    remove.onclick = async () => {
      await fetch(`${base}/${item.id}`, { method: "DELETE" });
      await load();
    };
    row.append(remove);
    list.append(row);
  }
}
document.getElementById("create").addEventListener("submit", async (event) => {
  event.preventDefault();
  const name = document.getElementById("name").value;
  await fetch(base, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ name }),
  });
  document.getElementById("name").value = "";
  await load();
});
load();
</script></body></html>"##;

async fn admin_page<S: Send + Sync + 'static>(_ctx: RawCtx<S>) -> Response {
    let mut response = Response::new(
        keldstone::http::StatusCode::OK,
        ADMIN_HTML.as_bytes().to_vec(),
    );
    response.headers_mut().insert(
        keldstone::http::header::CONTENT_TYPE,
        keldstone::http::header::HeaderValue::from_static("text/html; charset=utf-8"),
    );
    response
}
"###;

fn generate_resource_crud(args: &GenerateArgs, snake: &str, pascal: &str) -> Result<(), String> {
    let cargo = fs::read_to_string("Cargo.toml").unwrap_or_default();
    let routes =
        fs::read_to_string(Path::new("src").join("routes").join("mod.rs")).unwrap_or_default();
    if !cargo.contains("keldstone-stack")
        || !cargo.contains("keldstone-sqlx")
        || !routes.contains("_context")
    {
        return Err(
            "`--crud` requires a stack/fullstack project with `keldstone-stack`, `keldstone-sqlx`, and the generated route markers"
                .to_owned(),
        );
    }
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let migration = format!(
        "-- Generated by keldstone generate resource --crud.\nCREATE TABLE IF NOT EXISTS {snake} (\n    id INTEGER PRIMARY KEY AUTOINCREMENT,\n    name TEXT NOT NULL,\n    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,\n    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP\n);\n"
    );
    write_file(
        &Path::new("migrations").join(format!("{timestamp}_create_{snake}.sql")),
        &migration,
    )?;
    let admin_body = if args.admin {
        ADMIN_BODY.replace("__SNAKE__", snake)
    } else {
        String::new()
    };
    let admin_route = if args.admin {
        format!("    app.get(\"/admin/{snake}\").handle_raw(admin_page::<S>)?;\n")
    } else {
        String::new()
    };
    let source = CRUD_TEMPLATE
        .replace("__SNAKE__", snake)
        .replace("__PASCAL__", pascal)
        .replace(
            "__ADMIN_IMPORTS__",
            if args.admin { ADMIN_IMPORTS } else { "" },
        )
        .replace("__ADMIN_BODY__", &admin_body)
        .replace("__ADMIN_ROUTE__", &admin_route);
    write_file(
        &Path::new("src").join("routes").join(format!("{snake}.rs")),
        &source,
    )?;
    if register_generated_crud(snake)? {
        println!("registered CRUD routes for {snake} in src/routes/mod.rs");
    } else {
        println!(
            "add `pub mod {snake};` and call `{snake}::register(_app, database)?` in src/routes/mod.rs"
        );
    }
    if args.admin {
        println!("admin page: /admin/{snake} (protect it before exposing it)");
    }
    Ok(())
}

fn register_generated_crud(module: &str) -> Result<bool, String> {
    let module_file = Path::new("src").join("routes").join("mod.rs");
    let Ok(source) = fs::read_to_string(&module_file) else {
        return Ok(false);
    };
    let declarations = "// keldstone:module-declarations";
    let registrations = "// keldstone:registrations";
    if !source.contains(declarations) || !source.contains(registrations) {
        return Ok(false);
    }
    let declaration = format!("pub mod {module};");
    let registration = format!(
        "    let database = _context\n        .require::<keldstone_sqlx::Database<sqlx::Sqlite>>()\n        .expect(\"database service\")\n        .clone();\n    {module}::register(_app, database)?;"
    );
    let mut rendered = source;
    if !rendered.contains(&declaration) {
        rendered = rendered.replace(declarations, &format!("{declarations}\n{declaration}"));
    }
    if !rendered.contains(&registration) {
        rendered = rendered.replace(registrations, &format!("{registrations}\n{registration}"));
    }
    fs::write(&module_file, rendered)
        .map_err(|error| format!("cannot update {}: {error}", module_file.display()))?;
    Ok(true)
}

fn register_generated(module: &str, handler: &str, path: &str) -> Result<bool, String> {
    let module_file = Path::new("src").join("routes").join("mod.rs");
    let Ok(source) = fs::read_to_string(&module_file) else {
        return Ok(false);
    };
    let declarations = "// keldstone:module-declarations";
    let registrations = "// keldstone:registrations";
    if !source.contains(declarations) || !source.contains(registrations) {
        return Ok(false);
    }
    let declaration = format!("pub mod {module};");
    let registration = format!(
        "    _app.get(\"{path}\")\n        .input::<()>()\n        .operation_id(\"{module}\")\n        .handle({module}::{handler})?;"
    );
    let mut rendered = source;
    if !rendered.contains(&declaration) {
        rendered = rendered.replace(declarations, &format!("{declarations}\n{declaration}"));
    }
    if !rendered.contains(&registration) {
        rendered = rendered.replace(registrations, &format!("{registrations}\n{registration}"));
    }
    fs::write(&module_file, rendered)
        .map_err(|error| format!("cannot update {}: {error}", module_file.display()))?;
    Ok(true)
}

fn generate_job(args: &GenerateArgs) -> Result<(), String> {
    validate_name(&args.name)?;
    let snake = to_snake(&args.name);
    let pascal = to_pascal(&args.name);
    let source = format!(
        "use keldstone_jobs::Job;\nuse serde::{{Deserialize, Serialize}};\n\n#[derive(Debug, Clone, Serialize, Deserialize)]\npub struct {pascal}Job {{\n    pub id: String,\n}}\n\nimpl Job for {pascal}Job {{\n    const NAME: &'static str = \"{snake}\";\n}}\n\n// Register a typed handler in your worker:\n// worker.register::<{pascal}Job, _, _>(|_context, job| async move {{\n//     println!(\"running {snake}: {{}}\", job.id);\n//     Ok(())\n// }});\n"
    );
    write_file(
        &Path::new("src").join("jobs").join(format!("{snake}.rs")),
        &render(&source, args),
    )
}

fn generate_mailer(args: &GenerateArgs) -> Result<(), String> {
    validate_name(&args.name)?;
    let snake = to_snake(&args.name);
    let pascal = to_pascal(&args.name);
    let source = format!(
        "use keldstone_mail::Message;\n\n/// Build the {snake} message.\npub fn {snake}_message(to: &str) -> Message {{\n    Message::new()\n        .to(to)\n        .subject(\"{pascal}\")\n        .text(\"TODO: write the {snake} email body\")\n}}\n\n// Deliver with a configured keldstone_mail::Mailer:\n// let mailer = keldstone_mail::Mailer::memory();\n// mailer.send_now(&{snake}_message(\"user@example.com\")).await?;\n"
    );
    write_file(
        &Path::new("src").join("mail").join(format!("{snake}.rs")),
        &render(&source, args),
    )
}

fn generate_test(args: &GenerateArgs) -> Result<(), String> {
    validate_name(&args.name)?;
    let snake = to_snake(&args.name);
    let source = format!(
        "// Integration test scaffold for {snake}.\n// Use the `testing` feature and your application factory:\n//\n// #[tokio::test]\n// async fn {snake}_works() {{\n//     let client = your_app().test_client();\n//     let response = client.get(\"/{snake}\").send().await.unwrap();\n//     response.assert_status(keldstone::http::StatusCode::OK);\n// }}\n"
    );
    write_file(
        &Path::new("tests").join(format!("{snake}.rs")),
        &render(&source, args),
    )
}

fn generate_migration(args: &GenerateArgs) -> Result<(), String> {
    if !args.companions.is_empty() || args.dialect.is_some() {
        return migrations::run(args);
    }
    validate_name(&args.name)?;
    let snake = to_snake(&args.name);
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let source = format!(
        "-- {snake} migration\n-- Write SQL here. `keldstone db migrate` applies all files in migrations/.\n"
    );
    if args.down {
        write_file(
            &Path::new("migrations").join(format!("{timestamp}_{snake}.up.sql")),
            &source,
        )?;
        write_file(
            &Path::new("migrations").join(format!("{timestamp}_{snake}.down.sql")),
            &format!("-- {snake} down migration\n"),
        )
    } else {
        write_file(
            &Path::new("migrations").join(format!("{timestamp}_{snake}.sql")),
            &source,
        )
    }
}

fn generate_deployment(args: &GenerateArgs) -> Result<(), String> {
    if matches!(
        args.name.as_str(),
        "dev-compose" | "devcompose" | "dev_compose"
    ) {
        return dev_compose::run(args);
    }
    if args.output.is_some() || args.route_path.is_some() {
        return Err(
            "output paths are only valid with `generate deployment dev-compose`".to_owned(),
        );
    }
    match args.name.as_str() {
        "docker" => write_file(
            Path::new("Dockerfile"),
            "FROM rust:1.89-bookworm AS builder\nWORKDIR /app\nCOPY . .\nRUN cargo build --release\n\nFROM debian:bookworm-slim\nCOPY --from=builder /app/target/release/app /usr/local/bin/app\nENV RUST_LOG=info\nEXPOSE 3000\nENTRYPOINT [\"app\"]\n",
        ),
        "fly" => write_file(
            Path::new("fly.toml"),
            "app = \"replace-me\"\nprimary_region = \"iad\"\n\n[http_service]\n  internal_port = 3000\n  force_https = true\n  auto_stop_machines = \"stop\"\n  auto_start_machines = true\n  min_machines_running = 0\n",
        ),
        "railway" => write_file(
            Path::new("railway.json"),
            "{\n  \"$schema\": \"https://railway.app/railway.schema.json\",\n  \"build\": { \"builder\": \"DOCKERFILE\" },\n  \"deploy\": { \"numReplicas\": 1, \"restartPolicyType\": \"ON_FAILURE\" }\n}\n",
        ),
        "k8s" | "kubernetes" => write_file(
            Path::new("deploy/kubernetes.yaml"),
            "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: keldstone-app\nspec:\n  replicas: 1\n  selector:\n    matchLabels:\n      app: keldstone-app\n  template:\n    metadata:\n      labels:\n        app: keldstone-app\n    spec:\n      containers:\n        - name: app\n          image: replace-me/keldstone-app:latest\n          ports:\n            - containerPort: 3000\n",
        ),
        "nginx" => write_file(
            Path::new("deploy/nginx.conf"),
            "server {\n    listen 80;\n    server_name _;\n    location / {\n        proxy_pass http://127.0.0.1:3000;\n        proxy_set_header Host $host;\n        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\n        proxy_set_header X-Forwarded-Proto $scheme;\n    }\n}\n",
        ),
        "systemd" => write_file(
            Path::new("deploy/keldstone-app.service"),
            "[Unit]\nDescription=Keldstone application\nAfter=network.target\n\n[Service]\nExecStart=/usr/local/bin/app\nRestart=on-failure\nEnvironment=KELDSTONE_ADDR=127.0.0.1:3000\n\n[Install]\nWantedBy=multi-user.target\n",
        ),
        other => Err(format!(
            "unknown deployment target `{other}`; expected docker, fly, railway, k8s, nginx, systemd, or dev-compose"
        )),
    }
}

fn to_snake(name: &str) -> String {
    let mut output = String::new();
    for (index, character) in name.chars().enumerate() {
        if character == '-' || character == ' ' {
            output.push('_');
        } else if character.is_ascii_uppercase() {
            if index > 0 {
                output.push('_');
            }
            output.push(character.to_ascii_lowercase());
        } else {
            output.push(character.to_ascii_lowercase());
        }
    }
    output
}

fn to_pascal(name: &str) -> String {
    to_snake(name)
        .split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut value = first.to_ascii_uppercase().to_string();
                    value.push_str(&chars.collect::<String>());
                    value
                }
                None => String::new(),
            }
        })
        .collect()
}
