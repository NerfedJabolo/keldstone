//! Keeps the CLI's embedded companion-migration inventory in sync with the
//! fixed schema SQL exposed by the SQLx-backed companion crates.

use std::fs;

use serde::Serialize;

const INVENTORY_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../keldstone-cli/src/companion-migrations.json"
);

const REGENERATE_COMMAND: &str = "cargo test -p keldstone-docs-examples --test companion_migrations -- --ignored regenerate_companion_migration_inventory";

#[derive(Serialize)]
struct Inventory {
    format: u32,
    generator: &'static str,
    dialects: [&'static str; 3],
    companions: Vec<Companion>,
}

#[derive(Serialize)]
struct Companion {
    name: &'static str,
    #[serde(rename = "crate")]
    crate_name: &'static str,
    sql: Sql,
}

#[derive(Serialize)]
struct Sql {
    sqlite: Vec<&'static str>,
    postgres: Vec<&'static str>,
    mysql: Vec<&'static str>,
}

fn companion(
    name: &'static str,
    crate_name: &'static str,
    sqlite: &[&'static str],
    postgres: &[&'static str],
    mysql: &[&'static str],
) -> Companion {
    Companion {
        name,
        crate_name,
        sql: Sql {
            sqlite: sqlite.to_vec(),
            postgres: postgres.to_vec(),
            mysql: mysql.to_vec(),
        },
    }
}

fn same(name: &'static str, crate_name: &'static str, sql: &[&'static str]) -> Companion {
    companion(name, crate_name, sql, sql, sql)
}

fn postgres_only(name: &'static str, crate_name: &'static str, sql: &[&'static str]) -> Companion {
    companion(name, crate_name, &[], sql, &[])
}

fn render_inventory() -> String {
    let mut webhook_standard = keldstone_webhooks::WEBHOOK_SCHEMA_SQL.to_vec();
    webhook_standard.push(keldstone_webhooks::WEBHOOK_RETENTION_INDEX_SQL);
    let mut webhook_mysql = keldstone_webhooks::WEBHOOK_SCHEMA_MYSQL_SQL.to_vec();
    webhook_mysql.push(keldstone_webhooks::WEBHOOK_RETENTION_INDEX_MYSQL_SQL);

    let companions = vec![
        same(
            "api-keys",
            "keldstone-auth-sqlx",
            keldstone_auth_sqlx::API_KEYS_SCHEMA_SQL,
        ),
        companion(
            "audit",
            "keldstone-audit",
            keldstone_audit::AUDIT_SCHEMA_SQL,
            keldstone_audit::AUDIT_SCHEMA_SQL,
            keldstone_audit::AUDIT_SCHEMA_MYSQL_SQL,
        ),
        same(
            "auth",
            "keldstone-auth-sqlx",
            keldstone_auth_sqlx::AUTH_SCHEMA_SQL,
        ),
        companion(
            "idempotency",
            "keldstone-sqlx",
            keldstone_sqlx::IDEMPOTENCY_SCHEMA_SQL,
            keldstone_sqlx::IDEMPOTENCY_SCHEMA_SQL,
            keldstone_sqlx::IDEMPOTENCY_SCHEMA_MYSQL_SQL,
        ),
        companion(
            "jobs",
            "keldstone-jobs",
            keldstone_jobs::schema::SQLITE_JOBS_SCHEMA_SQL,
            keldstone_jobs::schema::POSTGRES_JOBS_SCHEMA_SQL,
            keldstone_jobs::schema::MYSQL_JOBS_SCHEMA_SQL,
        ),
        postgres_only(
            "lease",
            "keldstone-lease",
            keldstone_lease::schema::POSTGRES_LEASE_SCHEMA_SQL,
        ),
        same(
            "lockout",
            "keldstone-auth-sqlx",
            keldstone_auth_sqlx::AUTH_LOCKOUT_SCHEMA_SQL,
        ),
        same("orgs", "keldstone-orgs", keldstone_orgs::ORG_SCHEMA_SQL),
        postgres_only(
            "presence",
            "keldstone-pubsub",
            keldstone_pubsub::schema::POSTGRES_PRESENCE_SCHEMA_SQL,
        ),
        companion(
            "saml",
            "keldstone-auth-saml",
            keldstone_auth_saml::SAML_SCHEMA_SQL,
            keldstone_auth_saml::SAML_SCHEMA_SQL,
            keldstone_auth_saml::SAML_SCHEMA_MYSQL_SQL,
        ),
        same("scim", "keldstone-scim", keldstone_scim::SCIM_SCHEMA_SQL),
        same(
            "sessions",
            "keldstone-sqlx",
            keldstone_sqlx::SESSIONS_SCHEMA_SQL,
        ),
        same(
            "sso",
            "keldstone-auth-sso",
            keldstone_auth_sso::SSO_SCHEMA_SQL,
        ),
        same(
            "totp",
            "keldstone-auth-totp",
            keldstone_auth_totp::TOTP_SCHEMA_SQL,
        ),
        companion(
            "webhooks",
            "keldstone-webhooks",
            &webhook_standard,
            &webhook_standard,
            &webhook_mysql,
        ),
    ];

    let inventory = Inventory {
        format: 1,
        generator: "keldstone-docs-examples/companion-migrations",
        dialects: ["sqlite", "postgres", "mysql"],
        companions,
    };
    let mut rendered =
        serde_json::to_string_pretty(&inventory).expect("companion migration inventory serializes");
    rendered.push('\n');
    rendered
}

#[test]
fn companion_migration_inventory_is_current() {
    let actual = render_inventory();
    let expected = fs::read_to_string(INVENTORY_PATH).unwrap_or_else(|error| {
        panic!("missing {INVENTORY_PATH}: {error}. Regenerate it with `{REGENERATE_COMMAND}`")
    });
    assert!(
        actual == expected,
        "the checked-in companion migration inventory is stale; review the companion schema \
         changes and regenerate it with `{REGENERATE_COMMAND}`"
    );
}

#[test]
#[ignore = "regenerates crates/keldstone-cli/src/companion-migrations.json"]
fn regenerate_companion_migration_inventory() {
    let rendered = render_inventory();
    fs::write(INVENTORY_PATH, rendered).expect("write companion migration inventory");
}

#[test]
fn companion_migration_inventory_covers_every_fixed_schema() {
    let rendered = render_inventory();
    let inventory: serde_json::Value =
        serde_json::from_str(&rendered).expect("companion migration inventory is valid JSON");
    assert_eq!(inventory["format"], 1);
    assert_eq!(
        inventory["dialects"],
        serde_json::json!(["sqlite", "postgres", "mysql"])
    );

    let companions = inventory["companions"]
        .as_array()
        .expect("companion list is an array");
    let names = companions
        .iter()
        .map(|entry| entry["name"].as_str().expect("companion name"))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        vec![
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
        ]
    );

    for entry in companions {
        let name = entry["name"].as_str().expect("companion name");
        let crate_name = entry["crate"].as_str().expect("companion crate");
        assert!(!crate_name.is_empty(), "{name} has no source crate");
        for dialect in ["sqlite", "postgres", "mysql"] {
            let statements = entry["sql"][dialect]
                .as_array()
                .unwrap_or_else(|| panic!("{name} has no {dialect} statements"));
            for statement in statements {
                let statement = statement.as_str().expect("statement is a string");
                let normalized = statement.trim_start().to_ascii_uppercase();
                assert!(
                    normalized.starts_with("CREATE TABLE IF NOT EXISTS ")
                        || normalized.starts_with("CREATE INDEX IF NOT EXISTS ")
                        || normalized.starts_with("CREATE UNIQUE INDEX IF NOT EXISTS ")
                        || normalized.starts_with("CREATE SEQUENCE IF NOT EXISTS ")
                        || normalized.starts_with("CREATE INDEX ")
                        || normalized.starts_with("CREATE UNIQUE INDEX "),
                    "{name} {dialect} contains an unexpected statement: {statement}"
                );
            }
        }
        assert!(
            ["sqlite", "postgres", "mysql"].iter().any(|dialect| {
                entry["sql"][*dialect]
                    .as_array()
                    .is_some_and(|statements| !statements.is_empty())
            }),
            "{name} has no fixed schema for any dialect"
        );
    }
}
