//! Battery catalog, compatibility rules, and generated wiring fragments.
//!
//! A battery is a named, opt-in capability that `keldstone new` can scaffold
//! and `keldstone add` can enable in an existing generated project. This module
//! stays dependency-free: it renders plain source snippets and dependency
//! requirements that the scaffold and add paths apply to generated files.

use std::collections::BTreeSet;

/// Version used for generated companion-crate dependencies. Generated starters
/// use caret requirements, so this stays compatible with newer 1.x releases.
pub(crate) const BATTERY_VERSION: &str = "1.5.1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Battery {
    Panel,
    AuthUi,
    Jobs,
    Mail,
    Storage,
    Flags,
    Tenancy,
    Webhook,
    Telemetry,
    Sqlx,
    Lifecycle,
    Orgs,
    AuthSession,
    AuthSqlx,
    AuthSaml,
    AuthSso,
    Scim,
    Audit,
    Webhooks,
}

impl Battery {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::AuthUi => "auth-ui",
            Self::Jobs => "jobs",
            Self::Mail => "mail",
            Self::Storage => "storage",
            Self::Flags => "flags",
            Self::Tenancy => "tenancy",
            Self::Webhook => "webhook",
            Self::Telemetry => "telemetry",
            Self::Sqlx => "sqlx",
            Self::Lifecycle => "lifecycle",
            Self::Orgs => "orgs",
            Self::AuthSession => "auth-session",
            Self::AuthSqlx => "auth-sqlx",
            Self::AuthSaml => "auth-saml",
            Self::AuthSso => "auth-sso",
            Self::Scim => "scim",
            Self::Audit => "audit",
            Self::Webhooks => "webhooks",
        }
    }

    pub(crate) fn parse(value: &str) -> Result<Self, String> {
        match value {
            "panel" => Ok(Self::Panel),
            "auth-ui" => Ok(Self::AuthUi),
            "jobs" => Ok(Self::Jobs),
            "mail" => Ok(Self::Mail),
            "storage" => Ok(Self::Storage),
            "flags" => Ok(Self::Flags),
            "tenancy" => Ok(Self::Tenancy),
            "webhook" => Ok(Self::Webhook),
            "telemetry" => Ok(Self::Telemetry),
            "sqlx" => Ok(Self::Sqlx),
            "lifecycle" => Ok(Self::Lifecycle),
            "orgs" => Ok(Self::Orgs),
            "auth-session" => Ok(Self::AuthSession),
            "auth-sqlx" => Ok(Self::AuthSqlx),
            "auth-saml" => Ok(Self::AuthSaml),
            "auth-sso" => Ok(Self::AuthSso),
            "scim" => Ok(Self::Scim),
            "audit" => Ok(Self::Audit),
            "webhooks" => Ok(Self::Webhooks),
            other => Err(format!("unknown battery `{other}`")),
        }
    }

    /// Batteries that must be enabled alongside this one.
    pub(crate) fn requires(self) -> &'static [Self] {
        match self {
            Self::AuthUi | Self::AuthSqlx => &[Self::AuthSession],
            Self::Orgs => &[Self::AuthSession, Self::AuthSqlx],
            Self::AuthSaml | Self::AuthSso | Self::Scim => &[Self::AuthSession, Self::Orgs],
            Self::Webhooks => &[Self::Jobs],
            Self::Panel
            | Self::Jobs
            | Self::Mail
            | Self::Storage
            | Self::Flags
            | Self::Tenancy
            | Self::Webhook
            | Self::Telemetry
            | Self::Sqlx
            | Self::Lifecycle
            | Self::AuthSession
            | Self::Audit => &[],
        }
    }
}

pub(crate) fn all() -> [Battery; 19] {
    [
        Battery::Panel,
        Battery::AuthUi,
        Battery::Jobs,
        Battery::Mail,
        Battery::Storage,
        Battery::Flags,
        Battery::Tenancy,
        Battery::Webhook,
        Battery::Telemetry,
        Battery::Sqlx,
        Battery::Lifecycle,
        Battery::Orgs,
        Battery::AuthSession,
        Battery::AuthSqlx,
        Battery::AuthSaml,
        Battery::AuthSso,
        Battery::Scim,
        Battery::Audit,
        Battery::Webhooks,
    ]
}

pub(crate) fn contains(batteries: &[Battery], battery: Battery) -> bool {
    batteries.contains(&battery)
}

/// Expand a battery selection with every required dependency, deterministically.
pub(crate) fn expand(batteries: &[Battery]) -> Vec<Battery> {
    let mut selected = BTreeSet::new();
    let mut pending = batteries.to_vec();
    while let Some(battery) = pending.pop() {
        if selected.insert(battery) {
            pending.extend_from_slice(battery.requires());
        }
    }
    selected.into_iter().collect()
}

pub(crate) fn supports(template: &str, battery: Battery) -> bool {
    match battery {
        Battery::Panel => true,
        Battery::AuthUi => template == "full",
        Battery::Jobs | Battery::Mail => matches!(template, "full" | "stack" | "fullstack"),
        Battery::Storage => matches!(template, "stack" | "fullstack"),
        Battery::Flags | Battery::Tenancy | Battery::Webhook | Battery::Telemetry => {
            matches!(template, "stack" | "fullstack")
        }
        Battery::Sqlx => matches!(template, "full" | "stack" | "fullstack"),
        Battery::Lifecycle => matches!(template, "stack" | "fullstack"),
        Battery::AuthSession => {
            matches!(template, "api" | "web" | "full" | "stack" | "fullstack")
        }
        Battery::AuthSqlx
        | Battery::Orgs
        | Battery::AuthSaml
        | Battery::AuthSso
        | Battery::Scim
        | Battery::Audit
        | Battery::Webhooks => matches!(template, "full" | "stack" | "fullstack"),
    }
}

pub(crate) fn supported_for(template: &str) -> Vec<Battery> {
    all()
        .into_iter()
        .filter(|battery| supports(template, *battery))
        .collect()
}

pub(crate) fn battery_names(batteries: &[Battery]) -> Vec<&'static str> {
    batteries.iter().map(|battery| battery.as_str()).collect()
}

pub(crate) fn battery_list(batteries: &[Battery]) -> String {
    battery_names(batteries).join(", ")
}

/// Whether a battery's generated wiring needs the starter SQLite database.
pub(crate) fn battery_pool_needed(batteries: &[Battery]) -> bool {
    contains(batteries, Battery::AuthSqlx)
        || contains(batteries, Battery::Orgs)
        || contains(batteries, Battery::AuthSaml)
        || contains(batteries, Battery::AuthSso)
        || contains(batteries, Battery::Scim)
        || contains(batteries, Battery::Audit)
        || contains(batteries, Battery::Webhooks)
}

/// Fullstack's `app` only takes a database when a database-backed battery is
/// enabled. Existing starters keep their zero-argument `app()`.
pub(crate) fn fullstack_uses_database(batteries: &[Battery]) -> bool {
    battery_pool_needed(batteries) || contains(batteries, Battery::Sqlx)
}

/// SQLx schema setup helpers that the generated startup runs.
pub(crate) fn schema_setup_helpers(template: &str, batteries: &[Battery]) -> Vec<&'static str> {
    let mut helpers = Vec::new();
    if contains(batteries, Battery::AuthSqlx) && template != "full" {
        helpers.push("keldstone_auth_sqlx::setup_sqlite");
    }
    if contains(batteries, Battery::Orgs) {
        helpers.push("keldstone_orgs::setup_sqlite");
    }
    if contains(batteries, Battery::AuthSso) {
        helpers.push("keldstone_auth_sso::setup_sqlite");
    }
    if contains(batteries, Battery::AuthSaml) {
        helpers.push("keldstone_auth_saml::setup_sqlite");
    }
    if contains(batteries, Battery::Scim) {
        helpers.push("keldstone_scim::setup_sqlite");
    }
    if contains(batteries, Battery::Audit) {
        helpers.push("keldstone_audit::setup_audit_sqlite");
    }
    if contains(batteries, Battery::Webhooks) {
        helpers.push("keldstone_webhooks::setup_sqlite");
    }
    helpers
}

pub(crate) fn stack_features(template: &str, batteries: &[Battery]) -> Vec<&'static str> {
    let mut features = Vec::new();
    match template {
        "stack" => {
            features.extend(["jobs", "mail", "storage", "sqlx", "panel"]);
            if contains(batteries, Battery::Lifecycle) {
                features.push("lifecycle");
            }
        }
        "fullstack" => {
            if contains(batteries, Battery::Jobs) {
                features.push("jobs");
            }
            if contains(batteries, Battery::Mail) {
                features.push("mail");
            }
            if contains(batteries, Battery::Storage) {
                features.push("storage");
            }
            if fullstack_uses_database(batteries) {
                features.push("sqlx");
            }
            if contains(batteries, Battery::Lifecycle) {
                features.push("lifecycle");
            }
        }
        _ => {}
    }
    features
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DependencySpec {
    pub name: &'static str,
    pub version: &'static str,
    pub features: Vec<&'static str>,
}

fn push_dependency(
    specs: &mut Vec<DependencySpec>,
    name: &'static str,
    version: &'static str,
    features: &[&'static str],
) {
    if let Some(existing) = specs.iter_mut().find(|spec| spec.name == name) {
        for feature in features {
            if !existing.features.contains(feature) {
                existing.features.push(feature);
            }
        }
        return;
    }
    specs.push(DependencySpec {
        name,
        version,
        features: features.to_vec(),
    });
}

/// Direct dependencies required by the selected batteries for a template.
pub(crate) fn dependency_specs(template: &str, batteries: &[Battery]) -> Vec<DependencySpec> {
    let mut specs = Vec::new();
    let audit = contains(batteries, Battery::Audit);
    let mut audit_features = Vec::new();
    if audit {
        audit_features.push("audit");
    }

    // The stack starter enables the panel through `keldstone-stack`'s `panel`
    // feature and mounts it through `AppContext::mount_panel`; a direct
    // dependency would be unused in release builds.
    if contains(batteries, Battery::Panel) && template != "stack" {
        push_dependency(&mut specs, "keldstone-panel", BATTERY_VERSION, &[]);
    }
    if contains(batteries, Battery::AuthUi) {
        push_dependency(&mut specs, "keldstone-auth-ui", BATTERY_VERSION, &[]);
    }
    if contains(batteries, Battery::Flags) {
        push_dependency(&mut specs, "keldstone-flags", BATTERY_VERSION, &[]);
    }
    if contains(batteries, Battery::Tenancy) {
        push_dependency(&mut specs, "keldstone-tenancy", BATTERY_VERSION, &[]);
    }
    if contains(batteries, Battery::Webhook) {
        push_dependency(&mut specs, "keldstone-webhook", BATTERY_VERSION, &[]);
    }
    if contains(batteries, Battery::Telemetry) {
        push_dependency(&mut specs, "keldstone-telemetry", BATTERY_VERSION, &[]);
    }
    if contains(batteries, Battery::AuthSession) {
        push_dependency(
            &mut specs,
            "keldstone-auth-session",
            BATTERY_VERSION,
            &audit_features,
        );
    }
    if contains(batteries, Battery::AuthSqlx) {
        push_dependency(
            &mut specs,
            "keldstone-auth-sqlx",
            BATTERY_VERSION,
            &["sqlite"],
        );
    }
    if contains(batteries, Battery::Orgs) {
        let mut features = vec!["sqlite"];
        features.extend_from_slice(&audit_features);
        push_dependency(&mut specs, "keldstone-orgs", BATTERY_VERSION, &features);
    }
    if contains(batteries, Battery::AuthSso) {
        let mut features = vec!["sqlite"];
        features.extend_from_slice(&audit_features);
        push_dependency(&mut specs, "keldstone-auth-sso", BATTERY_VERSION, &features);
    }
    if contains(batteries, Battery::AuthSaml) {
        let mut features = vec!["sqlite"];
        features.extend_from_slice(&audit_features);
        push_dependency(
            &mut specs,
            "keldstone-auth-saml",
            BATTERY_VERSION,
            &features,
        );
    }
    if contains(batteries, Battery::Scim) {
        let mut features = vec!["sqlite"];
        features.extend_from_slice(&audit_features);
        push_dependency(&mut specs, "keldstone-scim", BATTERY_VERSION, &features);
    }
    if contains(batteries, Battery::Audit) {
        push_dependency(&mut specs, "keldstone-audit", BATTERY_VERSION, &["sqlite"]);
    }
    if contains(batteries, Battery::Webhooks) {
        let mut features = vec!["sqlite"];
        features.extend_from_slice(&audit_features);
        push_dependency(&mut specs, "keldstone-webhooks", BATTERY_VERSION, &features);
    }
    // The full starter has auth-session built in, so an audit-only addition
    // must still enable its audit feature.
    if template == "full" && audit && !contains(batteries, Battery::AuthSession) {
        push_dependency(
            &mut specs,
            "keldstone-auth-session",
            BATTERY_VERSION,
            &["audit"],
        );
    }
    let stack = stack_features(template, batteries);
    if template == "stack" || template == "fullstack" {
        push_dependency(&mut specs, "keldstone-stack", BATTERY_VERSION, &stack);
    }
    if template == "fullstack" && fullstack_uses_database(batteries) {
        push_dependency(
            &mut specs,
            "keldstone-sqlx",
            BATTERY_VERSION,
            &["sqlite", "migrate"],
        );
        push_dependency(&mut specs, "sqlx", "0.9", &["runtime-tokio", "sqlite"]);
        push_dependency(&mut specs, "serde_json", "1", &[]);
    }
    specs
}

// ---------------------------------------------------------------------------
// Generated source fragments
// ---------------------------------------------------------------------------

fn auth_service_code(store: &str, audit: bool) -> String {
    let audit_call = if audit {
        "\n            .with_audit(audit_sink.clone())"
    } else {
        ""
    };
    format!(
        r#"    let session_store: std::sync::Arc<dyn keldstone::sessions::SessionStore> =
        std::sync::Arc::new(keldstone::sessions::MemorySessionStore::new());
    let auth = std::sync::Arc::new(
        keldstone_auth_session::AuthService::new({store})
            .with_session_store(session_store.clone())
            .with_config(keldstone_auth_session::AuthConfig {{
                public_url: std::env::var("KELDSTONE_PUBLIC_URL")
                    .unwrap_or_else(|_| "http://127.0.0.1:3000".to_owned()),
                secure_cookies: !cfg!(debug_assertions),
                ..keldstone_auth_session::AuthConfig::default()
            }}){audit_call},
    );
    let auth_router = keldstone_auth_session::AuthRouter::new(auth.clone());
"#
    )
}

fn context_auth_code(batteries: &[Battery]) -> String {
    let audit = contains(batteries, Battery::Audit);
    let store = if contains(batteries, Battery::AuthSqlx) {
        "keldstone_auth_sqlx::SqlxAuthStore::new(battery_pool.clone())"
    } else {
        "keldstone_auth_session::MemoryAuthStore::new()"
    };
    auth_service_code(store, audit)
}

fn organizations_code(pool: &str, audit: bool, saml: bool) -> String {
    let mut methods = String::new();
    if audit {
        methods.push_str("        .with_audit(audit_sink.clone())\n");
    }
    if saml {
        methods.push_str(
            "        .with_deletion_guard(\n            keldstone_auth_saml::SamlOrganizationDeletionGuard::new(\n                std::sync::Arc::new(saml_store.clone()),\n            ),\n        )\n",
        );
    }
    format!(
        r#"    let organizations = std::sync::Arc::new(
        keldstone_orgs::OrgService::new(keldstone_orgs::SqlxOrgStore::new(
            {pool},
        ))
{methods}    );
"#
    )
}

fn sso_service_code(pool: &str, audit: bool) -> String {
    let audit_call = if audit {
        "\n            .with_audit(audit_sink.clone())"
    } else {
        ""
    };
    format!(
        r#"    let sso_key = std::env::var("KELDSTONE_SSO_SECRET_KEY").unwrap_or_else(|_| {{
        if cfg!(debug_assertions) {{
            "keldstone-development-sso-key-01".to_owned()
        }} else {{
            panic!("KELDSTONE_SSO_SECRET_KEY must be set in release builds")
        }}
    }});
    let sso_key = sso_key.into_bytes();
    let sso_key: [u8; 32] = sso_key
        .try_into()
        .expect("KELDSTONE_SSO_SECRET_KEY must be exactly 32 ASCII bytes");
    let sso_service = std::sync::Arc::new(
        keldstone_auth_sso::SsoService::new(
            keldstone_auth_sso::SqlxSsoStore::new({pool}),
            auth.clone(),
            organizations.clone(),
            keldstone_auth_sso::ClientSecretCipher::new(sso_key),
        ){audit_call},
    );
"#
    )
}

fn saml_service_code(audit: bool) -> String {
    let audit_call = if audit {
        "\n            .with_audit(audit_sink.clone())"
    } else {
        ""
    };
    format!(
        r#"    let saml_service = std::sync::Arc::new(
        keldstone_auth_saml::SamlService::new(
            saml_store,
            auth.clone(),
            organizations.clone(),
        ){audit_call},
    );
"#
    )
}

fn scim_service_code(pool: &str, audit: bool) -> String {
    let audit_call = if audit {
        "\n            .with_audit(audit_sink.clone())"
    } else {
        ""
    };
    format!(
        r#"    let scim_service = std::sync::Arc::new(
        keldstone_scim::ScimService::new(
            keldstone_scim::SqlxScimStore::new({pool}),
            auth.clone(),
            organizations.clone(),
        ){audit_call},
    );
"#
    )
}

fn webhooks_code(pool: &str, jobs: &str) -> String {
    format!(
        r#"    let webhooks = keldstone_webhooks::WebhookDispatcher::new(
        keldstone_webhooks::SqlxWebhookStore::new({pool}),
        {jobs},
        keldstone_webhooks::WebhookConfig::default(),
    )
    .expect("initialize the webhook dispatcher");
"#
    )
}

fn register_context_services(batteries: &[Battery]) -> String {
    let mut services = Vec::new();
    if contains(batteries, Battery::Audit) {
        services.push("audit_log.clone()");
    }
    if contains(batteries, Battery::AuthSession) {
        services.push("auth.clone()");
    }
    if contains(batteries, Battery::Orgs) {
        services.push("organizations.clone()");
    }
    if contains(batteries, Battery::AuthSso) {
        services.push("sso_service.clone()");
    }
    if contains(batteries, Battery::AuthSaml) {
        services.push("saml_service.clone()");
    }
    if contains(batteries, Battery::Scim) {
        services.push("scim_service.clone()");
    }
    if contains(batteries, Battery::Webhooks) {
        services.push("webhooks.clone()");
    }
    if services.is_empty() {
        return String::new();
    }
    let mut code = String::from("    let context = context\n");
    for (index, service) in services.iter().enumerate() {
        code.push_str("        .with_service(");
        code.push_str(service);
        code.push(')');
        if index + 1 == services.len() {
            code.push_str(";\n");
        } else {
            code.push('\n');
        }
    }
    code
}

fn context_preamble(batteries: &[Battery]) -> String {
    let mut code = String::new();
    let audit = contains(batteries, Battery::Audit);
    if battery_pool_needed(batteries) {
        code.push_str(
            r#"    let battery_pool = context
        .database::<sqlx::Sqlite>()
        .expect("the battery database is available in the starter context")
        .pool()
        .clone();
"#,
        );
    }
    if audit {
        code.push_str(
            r#"    let audit_sink = keldstone_audit::SqlxAuditSink::new(battery_pool.clone());
    let audit_log = keldstone_audit::AuditLog::new(audit_sink.clone());
"#,
        );
    }
    if contains(batteries, Battery::AuthSession) {
        code.push_str(&context_auth_code(batteries));
    }
    if contains(batteries, Battery::AuthSaml) {
        code.push_str(
            "    let saml_store = keldstone_auth_saml::SqlxSamlStore::new(battery_pool.clone());\n",
        );
    }
    if contains(batteries, Battery::Orgs) {
        code.push_str(&organizations_code(
            "battery_pool.clone()",
            audit,
            contains(batteries, Battery::AuthSaml),
        ));
    }
    if contains(batteries, Battery::AuthSso) {
        code.push_str(&sso_service_code("battery_pool.clone()", audit));
    }
    if contains(batteries, Battery::AuthSaml) {
        code.push_str(&saml_service_code(audit));
    }
    if contains(batteries, Battery::Scim) {
        code.push_str(&scim_service_code("battery_pool.clone()", audit));
    }
    if contains(batteries, Battery::Webhooks) {
        code.push_str(&webhooks_code(
            "battery_pool.clone()",
            "context\n            .jobs()\n            .expect(\"the webhooks battery requires the jobs battery\")\n            .clone()",
        ));
    }
    code.push_str(&register_context_services(batteries));
    code
}

fn auth_only_preamble(batteries: &[Battery]) -> String {
    if !contains(batteries, Battery::AuthSession) {
        return String::new();
    }
    auth_service_code("keldstone_auth_session::MemoryAuthStore::new()", false)
}

fn full_preamble(batteries: &[Battery]) -> String {
    let mut code = String::new();
    let audit = contains(batteries, Battery::Audit);
    if contains(batteries, Battery::AuthSaml) {
        code.push_str(
            "    let saml_store = keldstone_auth_saml::SqlxSamlStore::new(db.pool().clone());\n",
        );
    }
    if contains(batteries, Battery::Orgs) {
        code.push_str(&organizations_code(
            "db.pool().clone()",
            audit,
            contains(batteries, Battery::AuthSaml),
        ));
    }
    if contains(batteries, Battery::AuthSso) {
        code.push_str(&sso_service_code("db.pool().clone()", audit));
    }
    if contains(batteries, Battery::AuthSaml) {
        code.push_str(&saml_service_code(audit));
    }
    if contains(batteries, Battery::Scim) {
        code.push_str(&scim_service_code("db.pool().clone()", audit));
    }
    if contains(batteries, Battery::Webhooks) {
        code.push_str(&webhooks_code(
            "db.pool().clone()",
            "keldstone_jobs::JobClient::sqlite(db.pool().clone())",
        ));
    }
    code
}

pub(crate) fn lib_functions(batteries: &[Battery]) -> String {
    let mut functions = String::new();
    if contains(batteries, Battery::AuthSession) {
        functions.push_str(session_key_function());
    }
    if contains(batteries, Battery::Webhook) {
        functions.push_str(
            "#[derive(serde::Serialize, JsonSchema)]\nstruct WebhookAccepted {\n    ok: bool,\n}\n\nasync fn webhook_accepted(_ctx: Ctx<(), AppContext<()>>) -> Json<WebhookAccepted> {\n    Json(WebhookAccepted { ok: true })\n}\n",
        );
    }
    functions
}

fn session_key_function() -> &'static str {
    r#"fn session_key() -> keldstone::sessions::Key {
    let value = std::env::var("KELDSTONE_SESSION_KEY").unwrap_or_else(|_| {
        if cfg!(debug_assertions) {
            "keldstone-development-session-key-change-before-production-0123456789".to_owned()
        } else {
            panic!("KELDSTONE_SESSION_KEY must be set in release builds")
        }
    });
    keldstone::sessions::Key::try_from(value.as_bytes())
        .expect("KELDSTONE_SESSION_KEY must be at least 64 bytes")
}

"#
}

pub(crate) fn lib_pre_auth(batteries: &[Battery]) -> String {
    if contains(batteries, Battery::Audit) {
        "    let audit_sink = keldstone_audit::SqlxAuditSink::new(db.pool().clone());\n".to_owned()
    } else {
        String::new()
    }
}

pub(crate) fn lib_auth_audit(batteries: &[Battery]) -> String {
    if contains(batteries, Battery::Audit) {
        "        .with_audit(audit_sink.clone())\n".to_owned()
    } else {
        String::new()
    }
}

pub(crate) fn lib_preamble(template: &str, batteries: &[Battery]) -> String {
    match template {
        "full" => full_preamble(batteries),
        "api" | "web" => auth_only_preamble(batteries),
        _ => context_preamble(batteries),
    }
}

pub(crate) fn lib_services(template: &str, batteries: &[Battery]) -> String {
    let mut services = String::new();
    if template == "fullstack" {
        for (battery, method) in [
            (Battery::Jobs, ".with_memory_jobs()"),
            (Battery::Mail, ".with_memory_mail()"),
            (Battery::Storage, ".with_memory_storage()"),
        ] {
            if contains(batteries, battery) {
                services.push_str("        ");
                services.push_str(method);
                services.push('\n');
            }
        }
    }
    if contains(batteries, Battery::Flags) {
        services.push_str(
            "        .with_service(keldstone_flags::FlagSet::from_file(\"config/flags.json\").unwrap_or_default())\n",
        );
    }
    services
}

pub(crate) fn lib_layers(template: &str, batteries: &[Battery]) -> String {
    if template == "full" || !contains(batteries, Battery::AuthSession) {
        return String::new();
    }
    "    app = app\n        .layer(keldstone::cookies::CookieManager::new())\n        .layer(\n            keldstone::sessions::Sessions::new(\n                session_store.clone(),\n                session_key(),\n            )\n            .secure(!cfg!(debug_assertions)),\n        )\n        .layer(auth_router.layer());\n".to_owned()
}

pub(crate) fn lib_routes(template: &str, batteries: &[Battery]) -> String {
    let mut routes = String::new();
    if template != "full" && contains(batteries, Battery::AuthSession) {
        routes.push_str(
            "    auth_router\n        .mount(&mut app)\n        .expect(\"register auth routes\");\n",
        );
    }
    if contains(batteries, Battery::Orgs) {
        routes.push_str(
            "    keldstone_orgs::OrgRouter::new(organizations.clone())\n        .mount(&mut app)\n        .expect(\"register organization routes\");\n",
        );
    }
    if contains(batteries, Battery::AuthSso) {
        routes.push_str(
            "    keldstone_auth_sso::SsoRouter::new(sso_service.clone())\n        .mount(&mut app)\n        .expect(\"register SSO login routes\");\n    keldstone_auth_sso::SsoAdminRouter::new(sso_service.clone())\n        .mount(&mut app)\n        .expect(\"register SSO admin routes\");\n",
        );
    }
    if contains(batteries, Battery::AuthSaml) {
        routes.push_str(
            "    keldstone_auth_saml::SamlRouter::new(saml_service.clone())\n        .mount(&mut app)\n        .expect(\"register SAML login routes\");\n    keldstone_auth_saml::SamlAdminRouter::new(saml_service.clone())\n        .mount(&mut app)\n        .expect(\"register SAML admin routes\");\n",
        );
    }
    if contains(batteries, Battery::Scim) {
        routes.push_str(
            "    keldstone_scim::ScimRouter::new(scim_service.clone())\n        .mount(&mut app)\n        .expect(\"register SCIM routes\");\n    keldstone_scim::ScimAdminRouter::new(scim_service.clone())\n        .mount(&mut app)\n        .expect(\"register SCIM admin routes\");\n",
        );
    }
    routes
}

pub(crate) fn lib_app_signature(template: &str, batteries: &[Battery]) -> String {
    if template == "fullstack" && fullstack_uses_database(batteries) {
        "pub fn app(database: keldstone_sqlx::Database<sqlx::Sqlite>) -> App<AppContext<()>> {"
            .to_owned()
    } else {
        "pub fn app() -> App<AppContext<()>> {".to_owned()
    }
}

pub(crate) fn lib_database_attach(template: &str, batteries: &[Battery]) -> String {
    if template == "fullstack" && fullstack_uses_database(batteries) {
        "        .with_database(database)\n".to_owned()
    } else {
        String::new()
    }
}

pub(crate) fn lib_state_fields(batteries: &[Battery]) -> String {
    if contains(batteries, Battery::Webhooks) {
        "    pub webhooks: keldstone_webhooks::WebhookDispatcher,\n".to_owned()
    } else {
        String::new()
    }
}

pub(crate) fn lib_state_init(batteries: &[Battery]) -> String {
    if contains(batteries, Battery::Webhooks) {
        "        webhooks,\n".to_owned()
    } else {
        String::new()
    }
}

pub(crate) fn main_battery(batteries: &[Battery], package: &str) -> String {
    if contains(batteries, Battery::Telemetry) {
        format!(
            "    let _telemetry = keldstone_telemetry::Telemetry::builder(\"{package}\")\n        .init()\n        .ok();\n"
        )
    } else {
        String::new()
    }
}

fn setup_calls(template: &str, batteries: &[Battery]) -> String {
    let mut code = String::new();
    for helper in schema_setup_helpers(template, batteries) {
        code.push_str("    ");
        code.push_str(helper);
        code.push_str("(&pool).await?;\n");
    }
    code
}

pub(crate) fn db_seed_setup(template: &str, batteries: &[Battery]) -> String {
    setup_calls(template, batteries)
}

pub(crate) fn main_db_setup(template: &str, batteries: &[Battery]) -> String {
    match template {
        "full" | "stack" => setup_calls(template, batteries),
        "fullstack" if fullstack_uses_database(batteries) => {
            let mut code = String::from(
                r#"    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned());
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect(&database_url)
        .await?;
"#,
            );
            code.push_str(&setup_calls(template, batteries));
            code.push_str("    let database = keldstone_sqlx::Database::new(pool);\n");
            code
        }
        _ => String::new(),
    }
}

pub(crate) fn main_worker(template: &str, batteries: &[Battery]) -> String {
    if !contains(batteries, Battery::Webhooks) || !matches!(template, "stack" | "fullstack") {
        return String::new();
    }
    r#"    if let Some(webhooks) = app
        .state()
        .service::<keldstone_webhooks::WebhookDispatcher>()
    {
        let worker = webhooks.clone().worker(());
        tokio::spawn(async move {
            if let Err(error) = worker.run().await {
                eprintln!("webhook worker stopped: {error}");
            }
        });
    }
"#
    .to_owned()
}

pub(crate) fn worker_extension(batteries: &[Battery]) -> String {
    if !contains(batteries, Battery::Webhooks) {
        return String::new();
    }
    r#"    keldstone_webhooks::setup_sqlite(&pool).await?;
    let webhook_dispatcher = keldstone_webhooks::WebhookDispatcher::new(
        keldstone_webhooks::SqlxWebhookStore::new(pool.clone()),
        jobs.clone(),
        keldstone_webhooks::WebhookConfig::default(),
    )?;
    let worker = webhook_dispatcher.register_worker(worker);
"#
    .to_owned()
}

pub(crate) fn battery_note(template: &str, batteries: &[Battery]) -> String {
    let mut notes = Vec::new();
    for battery in batteries {
        let note = match (template, battery) {
            ("full", Battery::Jobs) => {
                "- SQLite-backed jobs, worker, and job-admin binaries are already included."
            }
            ("full", Battery::Mail) => {
                "- mail delivery is already wired through the full starter worker."
            }
            ("full", Battery::Sqlx) => "- SQLx SQLite is already included in the full starter.",
            ("full", Battery::AuthSqlx) => {
                "- the SQLx auth store is already included in the full starter."
            }
            (_, Battery::Jobs) => "- in-memory jobs service (`AppContext`).",
            (_, Battery::Mail) => "- in-memory mailer service (`AppContext`).",
            (_, Battery::Storage) => "- in-memory storage service (`AppContext`).",
            (_, Battery::Sqlx) => "- SQLx SQLite service (`AppContext`).",
            (_, Battery::Flags) => "- `config/flags.json` and a typed `FlagSet` service.",
            (_, Battery::Tenancy) => "- `TenantLayer` reading `x-tenant-id` (default `default`).",
            (_, Battery::Webhook) => {
                "- `/webhooks/example` guarded by `WebhookVerifier`; set `WEBHOOK_SECRET`."
            }
            (_, Battery::Telemetry) => "- `keldstone-telemetry` initialized in `main`.",
            (_, Battery::Lifecycle) => "- ordered startup/shutdown `Lifecycle` in `main`.",
            (_, Battery::AuthSession | Battery::AuthSqlx) => {
                "- session-based auth routes (`/auth/register`, `/auth/login`, `/auth/me`, `/auth/logout`); set `KELDSTONE_SESSION_KEY`."
            }
            (_, Battery::Orgs) => "- organization routes under `/orgs` guarded by the auth layer.",
            (_, Battery::AuthSso) => {
                "- OIDC SSO login/admin routes under `/auth/sso`; set `KELDSTONE_SSO_SECRET_KEY`."
            }
            (_, Battery::AuthSaml) => "- SAML login/admin routes under `/auth/saml`.",
            (_, Battery::Scim) => {
                "- SCIM 2.0 routes under `/scim/v2` and token admin routes under `/scim/admin`."
            }
            (_, Battery::Audit) => "- SQLx audit sink and `AuditLog` service.",
            (_, Battery::Webhooks) => {
                "- outbound webhook dispatcher with SQLx storage and a delivery worker."
            }
            (_, Battery::Panel | Battery::AuthUi) => continue,
        };
        notes.push(note.to_owned());
    }
    notes.join("\n")
}
