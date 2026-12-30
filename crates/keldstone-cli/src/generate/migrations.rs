//! Companion migration generation from the checked-in schema inventory.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{GenerateArgs, to_snake, validate_name, write_file};

const INVENTORY: &str = include_str!("../companion-migrations.json");
const INVENTORY_FORMAT: u64 = 1;
const GENERATOR_VERSION: &str = "1";

const COMPANION_NAMES: &[&str] = &[
    "api-keys",
    "audit",
    "auth",
    "idempotency",
    "jobs",
    "lease",
    "lockout",
    "orgs",
    "presence",
    "saml",
    "scim",
    "sessions",
    "sso",
    "totp",
    "webhooks",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Sqlite,
    Postgres,
    Mysql,
}

impl Dialect {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sqlite" | "sqlite3" => Ok(Self::Sqlite),
            "postgres" | "postgresql" | "pg" => Ok(Self::Postgres),
            "mysql" => Ok(Self::Mysql),
            other => Err(format!(
                "unsupported dialect `{other}`; expected sqlite, postgres, or mysql"
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
            Self::Mysql => "mysql",
        }
    }
}

#[derive(Debug)]
struct Inventory {
    format: u64,
    generator: String,
    companions: Vec<InventoryCompanion>,
}

#[derive(Debug)]
struct InventoryCompanion {
    name: String,
    crate_name: String,
    sql: BTreeMap<String, Vec<String>>,
}

impl InventoryCompanion {
    fn statements(&self, dialect: Dialect) -> Result<&[String], String> {
        self.sql
            .get(dialect.as_str())
            .map(Vec::as_slice)
            .ok_or_else(|| {
                format!(
                    "embedded companion migration inventory has no {} statements for `{}`",
                    dialect.as_str(),
                    self.name
                )
            })
    }
}

fn load_inventory() -> Result<Inventory, String> {
    parse_inventory(INVENTORY)
}

fn parse_inventory(source: &str) -> Result<Inventory, String> {
    let root: Value = serde_json::from_str(source).map_err(|error| {
        format!("embedded companion migration inventory is invalid JSON: {error}")
    })?;
    let format = root
        .get("format")
        .and_then(Value::as_u64)
        .ok_or_else(|| "embedded companion migration inventory has no format".to_owned())?;
    if format != INVENTORY_FORMAT {
        return Err(format!(
            "unsupported companion migration inventory format `{format}`; expected {INVENTORY_FORMAT}"
        ));
    }
    let generator = root
        .get("generator")
        .and_then(Value::as_str)
        .ok_or_else(|| "embedded companion migration inventory has no generator".to_owned())?
        .to_owned();
    let dialects = root
        .get("dialects")
        .and_then(Value::as_array)
        .ok_or_else(|| "embedded companion migration inventory has no dialects".to_owned())?;
    for expected in ["sqlite", "postgres", "mysql"] {
        if !dialects
            .iter()
            .any(|dialect| dialect.as_str() == Some(expected))
        {
            return Err(format!(
                "embedded companion migration inventory does not declare the `{expected}` dialect"
            ));
        }
    }
    let entries = root
        .get("companions")
        .and_then(Value::as_array)
        .ok_or_else(|| "embedded companion migration inventory has no companions".to_owned())?;
    let mut companions = Vec::with_capacity(entries.len());
    let mut names = BTreeSet::new();
    for entry in entries {
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "companion migration inventory entry has no name".to_owned())?
            .to_owned();
        if !names.insert(name.clone()) {
            return Err(format!(
                "embedded companion migration inventory lists `{name}` more than once"
            ));
        }
        let crate_name = entry
            .get("crate")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("companion migration inventory entry `{name}` has no crate"))?
            .to_owned();
        let sql_object = entry
            .get("sql")
            .and_then(Value::as_object)
            .ok_or_else(|| format!("companion migration inventory entry `{name}` has no sql"))?;
        let mut sql = BTreeMap::new();
        for dialect in ["sqlite", "postgres", "mysql"] {
            let statements = sql_object
                .get(dialect)
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    format!(
                        "companion migration inventory entry `{name}` has no {dialect} statements"
                    )
                })?;
            let mut parsed = Vec::with_capacity(statements.len());
            for statement in statements {
                let statement = statement.as_str().ok_or_else(|| {
                    format!(
                        "companion migration inventory entry `{name}` has a non-string {dialect} statement"
                    )
                })?;
                if statement.trim().is_empty() {
                    return Err(format!(
                        "companion migration inventory entry `{name}` has an empty {dialect} statement"
                    ));
                }
                parsed.push(statement.to_owned());
            }
            sql.insert(dialect.to_owned(), parsed);
        }
        if sql.values().all(Vec::is_empty) {
            return Err(format!(
                "companion migration inventory entry `{name}` has no statements for any dialect"
            ));
        }
        companions.push(InventoryCompanion {
            name,
            crate_name,
            sql,
        });
    }
    if companions.is_empty() {
        return Err("embedded companion migration inventory has no companions".to_owned());
    }
    Ok(Inventory {
        format,
        generator,
        companions,
    })
}

fn canonical_companion(raw: &str) -> Option<&'static str> {
    let normalized = raw.trim().to_ascii_lowercase().replace('_', "-");
    let normalized = normalized.strip_prefix("keldstone-").unwrap_or(&normalized);
    Some(match normalized {
        "api-keys" | "api-key" | "apikeys" | "auth-api-key" | "auth-api-keys" => "api-keys",
        "audit" | "audit-events" | "audit-log" => "audit",
        "auth" | "auth-sqlx" => "auth",
        "idempotency" | "idempotent" => "idempotency",
        "jobs" | "job" => "jobs",
        "lease" | "leases" | "postgres-lease" => "lease",
        "lockout" | "login-lockout" | "auth-lockout" => "lockout",
        "orgs" | "org" | "organizations" | "organisations" => "orgs",
        "presence" | "pubsub" | "presence-postgres" | "pubsub-presence" => "presence",
        "saml" | "auth-saml" => "saml",
        "scim" => "scim",
        "sessions" | "session" => "sessions",
        "sso" | "auth-sso" => "sso",
        "totp" | "auth-totp" => "totp",
        "webhooks" | "webhook" => "webhooks",
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatementClass {
    Idempotent,
    NonIdempotentIndex,
    Unsupported,
}

fn classify_statement(statement: &str) -> StatementClass {
    let upper = statement.trim_start().to_ascii_uppercase();
    if upper.starts_with("CREATE TABLE IF NOT EXISTS ")
        || upper.starts_with("CREATE INDEX IF NOT EXISTS ")
        || upper.starts_with("CREATE UNIQUE INDEX IF NOT EXISTS ")
        || upper.starts_with("CREATE SEQUENCE IF NOT EXISTS ")
    {
        StatementClass::Idempotent
    } else if upper.starts_with("CREATE INDEX ") || upper.starts_with("CREATE UNIQUE INDEX ") {
        StatementClass::NonIdempotentIndex
    } else {
        StatementClass::Unsupported
    }
}

fn render_migration(
    inventory: &Inventory,
    selected: &BTreeSet<&'static str>,
    dialect: Dialect,
) -> Result<String, String> {
    let mut selected_names = Vec::new();
    let mut seen_statements = BTreeSet::new();
    let mut sections = Vec::new();
    let mut executable_count = 0usize;
    let mut skipped_count = 0usize;

    for companion in &inventory.companions {
        if !selected.contains(companion.name.as_str()) {
            continue;
        }
        selected_names.push(companion.name.clone());
        let statements = companion.statements(dialect)?;
        if statements.is_empty() {
            let supported = companion
                .sql
                .iter()
                .filter(|(_, statements)| !statements.is_empty())
                .map(|(dialect, _)| dialect.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "companion `{}` has no fixed {} schema; supported dialect(s): {supported}",
                companion.name,
                dialect.as_str()
            ));
        }
        let mut executable = Vec::new();
        let mut skipped = Vec::new();
        for statement in statements {
            let statement = statement.trim();
            if statement.is_empty() {
                continue;
            }
            if !seen_statements.insert(statement.to_owned()) {
                continue;
            }
            match classify_statement(statement) {
                StatementClass::Idempotent => {
                    executable_count += 1;
                    executable.push(statement);
                }
                StatementClass::NonIdempotentIndex => {
                    skipped_count += 1;
                    skipped.push(statement);
                }
                StatementClass::Unsupported => {
                    let first_line = statement.lines().next().unwrap_or(statement);
                    return Err(format!(
                        "embedded companion migration inventory contains an unsupported {} statement for `{}`: `{first_line}`; refusing to generate SQL",
                        dialect.as_str(),
                        companion.name
                    ));
                }
            }
        }
        if !executable.is_empty() || !skipped.is_empty() {
            sections.push((companion, executable, skipped));
        }
    }

    for companion in &inventory.companions {
        if selected.contains(companion.name.as_str()) {
            continue;
        }
        if !COMPANION_NAMES.contains(&companion.name.as_str()) {
            return Err(format!(
                "embedded companion migration inventory contains unknown companion `{}`",
                companion.name
            ));
        }
    }
    for selected_name in selected {
        if !inventory
            .companions
            .iter()
            .any(|companion| companion.name.as_str() == *selected_name)
        {
            return Err(format!(
                "embedded companion migration inventory does not cover `{selected_name}`"
            ));
        }
    }

    let mut body = String::new();
    for (companion, executable, skipped) in sections {
        body.push_str(&format!(
            "-- companion: {} ({})\n",
            companion.name, companion.crate_name
        ));
        for statement in executable {
            body.push_str(statement);
            if !statement.ends_with(';') {
                body.push(';');
            }
            body.push_str("\n\n");
        }
        if !skipped.is_empty() {
            body.push_str(
                "-- skipped non-idempotent index statements; create these with the companion setup helper or by hand:\n",
            );
            for statement in skipped {
                let one_line = statement.split_whitespace().collect::<Vec<_>>().join(" ");
                body.push_str("--   ");
                body.push_str(&one_line);
                if !one_line.ends_with(';') {
                    body.push(';');
                }
                body.push('\n');
            }
            body.push('\n');
        }
    }

    let mut output = String::new();
    output.push_str(&format!(
        "-- Generated by keldstone-cli {} (companion migration generator v{GENERATOR_VERSION}).\n",
        env!("CARGO_PKG_VERSION")
    ));
    output.push_str(&format!("-- Dialect: {}\n", dialect.as_str()));
    output.push_str(&format!("-- Companions: {}\n", selected_names.join(", ")));
    output.push_str(&format!(
        "-- Statements: {executable_count} executable, {skipped_count} skipped.\n"
    ));
    output.push_str(&format!(
        "-- Inventory: {} (format {}).\n",
        inventory.generator, inventory.format
    ));
    output.push_str(
        "--\n-- Review this file before applying it with your SQLx migration runner. keldstone\n\
         -- does not apply migrations automatically. Executable statements only use\n\
         -- idempotent CREATE TABLE/INDEX/SEQUENCE forms and do not modify existing data.\n",
    );
    output.push_str(
        "-- This is fresh-schema DDL. Additive ALTER statements performed by companion\n\
         -- setup helpers for upgrading existing databases are not included; run the\n\
         -- relevant setup/migration helpers or add reviewed ALTER migrations separately.\n",
    );
    if skipped_count > 0 {
        output.push_str(
            "-- Some standalone index statements cannot be made idempotent on this dialect;\n\
             -- they are listed as comments under their companion instead of being executed.\n",
        );
    }
    output.push('\n');
    output.push_str(&body);
    Ok(output)
}

fn next_migration_version(directory: &Path) -> Result<u64, String> {
    let mut highest = 0u64;
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(1),
        Err(error) => {
            return Err(format!(
                "cannot read migration directory {}: {error}",
                directory.display()
            ));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "cannot read migration directory {}: {error}",
                directory.display()
            )
        })?;
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        if !file_name.to_ascii_lowercase().ends_with(".sql") {
            continue;
        }
        let digits = file_name
            .chars()
            .take_while(|character| character.is_ascii_digit())
            .collect::<String>();
        if digits.is_empty() {
            continue;
        }
        if let Ok(version) = digits.parse::<u64>() {
            highest = highest.max(version);
        }
    }
    highest
        .checked_add(1)
        .ok_or_else(|| "migration version number overflow".to_owned())
}

enum Destination {
    Directory(PathBuf),
    File(PathBuf),
}

fn resolve_destination(args: &GenerateArgs) -> Result<Destination, String> {
    let raw = match (&args.output, &args.route_path) {
        (Some(_), Some(_)) => {
            return Err(
                "`--output` and `--path` cannot be combined for companion migrations".to_owned(),
            );
        }
        (Some(output), None) => output.clone(),
        (None, Some(path)) => PathBuf::from(path),
        (None, None) => PathBuf::from("migrations"),
    };
    if raw.as_os_str().is_empty() {
        return Err("migration output path cannot be empty".to_owned());
    }
    let has_sql_extension = raw
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("sql"));
    if has_sql_extension || raw.is_file() {
        Ok(Destination::File(raw))
    } else {
        Ok(Destination::Directory(raw))
    }
}

pub(super) fn run(args: &GenerateArgs) -> Result<(), String> {
    if args.companions.is_empty() {
        return Err("`--companions` requires at least one companion battery".to_owned());
    }
    if args.down {
        return Err(
            "`--down` is not supported for companion migrations; generated statements are forward-only"
                .to_owned(),
        );
    }
    let dialect_raw = args.dialect.as_deref().ok_or_else(|| {
        "`--companions` requires an explicit `--dialect` (sqlite, postgres, or mysql)".to_owned()
    })?;
    let dialect = Dialect::parse(dialect_raw)?;
    validate_name(&args.name)?;
    let snake = to_snake(&args.name);
    let inventory = load_inventory()?;
    let mut selected = BTreeSet::new();
    for raw in &args.companions {
        let canonical = canonical_companion(raw).ok_or_else(|| {
            format!(
                "unknown companion battery `{raw}`; expected one of: {}",
                COMPANION_NAMES.join(", ")
            )
        })?;
        selected.insert(canonical);
    }
    let rendered = render_migration(&inventory, &selected, dialect)?;
    let destination = resolve_destination(args)?;
    let path = match destination {
        Destination::Directory(directory) => {
            let version = next_migration_version(&directory)?;
            directory.join(format!("{version:04}_{snake}.sql"))
        }
        Destination::File(path) => path,
    };
    if path.exists() {
        return Err(format!(
            "refusing to overwrite existing migration {}; choose a different output path",
            path.display()
        ));
    }
    write_file(&path, &rendered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companion_aliases_are_explicit_and_deterministic() {
        assert_eq!(canonical_companion("auth"), Some("auth"));
        assert_eq!(canonical_companion("auth-sqlx"), Some("auth"));
        assert_eq!(canonical_companion("keldstone-jobs"), Some("jobs"));
        assert_eq!(canonical_companion("api_keys"), Some("api-keys"));
        assert_eq!(canonical_companion("organizations"), Some("orgs"));
        assert_eq!(canonical_companion("webhook"), Some("webhooks"));
        assert_eq!(canonical_companion("pubsub"), Some("presence"));
        assert_eq!(canonical_companion("keldstone-lease"), Some("lease"));
        assert_eq!(canonical_companion("not-a-battery"), None);
    }

    #[test]
    fn dialect_aliases_are_explicit() {
        assert_eq!(Dialect::parse("sqlite").unwrap(), Dialect::Sqlite);
        assert_eq!(Dialect::parse("postgresql").unwrap(), Dialect::Postgres);
        assert_eq!(Dialect::parse("mysql").unwrap(), Dialect::Mysql);
        assert!(Dialect::parse("oracle").is_err());
    }

    #[test]
    fn statement_classification_rejects_unknown_ddl() {
        assert_eq!(
            classify_statement("CREATE TABLE IF NOT EXISTS t (id INT)"),
            StatementClass::Idempotent
        );
        assert_eq!(
            classify_statement("CREATE INDEX IF NOT EXISTS i ON t (id)"),
            StatementClass::Idempotent
        );
        assert_eq!(
            classify_statement("CREATE INDEX i ON t (id)"),
            StatementClass::NonIdempotentIndex
        );
        assert_eq!(
            classify_statement("CREATE SEQUENCE IF NOT EXISTS s"),
            StatementClass::Idempotent
        );
        assert_eq!(
            classify_statement("ALTER TABLE t ADD COLUMN c TEXT"),
            StatementClass::Unsupported
        );
    }

    #[test]
    fn embedded_inventory_contains_every_supported_companion() {
        let inventory = load_inventory().expect("inventory");
        for name in COMPANION_NAMES {
            assert!(
                inventory
                    .companions
                    .iter()
                    .any(|companion| companion.name == *name),
                "inventory is missing `{name}`"
            );
        }
    }
}
