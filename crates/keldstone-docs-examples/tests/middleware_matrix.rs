//! Scope placement matrix for representative companion middleware.
//!
//! Core built-ins are covered by `crates/keldstone/tests/middleware_matrix.rs`.
//! This target uses only documented offline fixtures (memory stores, a static
//! Ed25519 JWKS, the auth-session memory store, and the session router) to
//! verify that companion layers follow the same app, root group, group-root,
//! and route placement rules.
//!
//! Guard types are intentionally route-only. Their registry entries record
//! that restriction explicitly instead of omitting those scopes. The registry
//! also names each owning test and is checked against public `Middleware` and
//! `Guard` implementations discovered in the companion crates' source trees.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::StatusCode;
use http_body_util::Full;
use keldstone::testing::TestClient;
use keldstone::{
    App, CorsConfig, Ctx, Handler, Middleware, NextHttp, ProblemDetails, RequestContext,
    ResponseFuture, Text,
};
use keldstone_auth_api_key::{
    ApiKeyLayer, ApiKeyPrincipal, ApiKeyService, MemoryApiKeyStore, ScopeGuard,
};
use keldstone_auth_jwt::jsonwebtoken::jwk::{Jwk as JsonJwk, JwkSet};
use keldstone_auth_jwt::jsonwebtoken::{
    Algorithm, EncodingKey, Header, encode, get_current_timestamp,
};
use keldstone_auth_jwt::{JwksSource, JwtAuthentication, JwtConfig, JwtVerifier};
use keldstone_auth_session::{
    AuthConfig, AuthRouter, AuthService, AuthUser, CurrentUser, MemoryAuthStore, StepUpGuard,
    UserResponse,
};
use keldstone_clock::{Clock, ManualClock};
use keldstone_i18n::{Catalog, I18n, I18nMiddleware, Locale, LocaleMiddleware};
use keldstone_orgs::{
    MemoryOrgStore, OrgRoleGuard, OrgService, OrganizationContext, OrganizationContextLayer, Role,
};
use keldstone_stack::{RequestScope, ScopeLayer};
use keldstone_tenancy::{HeaderTenant, Tenant, TenantLayer};
use keldstone_tower::TowerMiddleware;
use keldstone_webhook::{VerifiedWebhook, WebhookVerifier, timestamped_signature};
use serde_json::json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    App,
    GroupApiRoot,
    GroupRootEmpty,
    GroupRootSlash,
    Route,
}

impl Scope {
    const ALL: [Self; 5] = [
        Self::App,
        Self::GroupApiRoot,
        Self::GroupRootEmpty,
        Self::GroupRootSlash,
        Self::Route,
    ];

    fn target(self) -> &'static str {
        match self {
            Self::App | Self::Route => "/target",
            Self::GroupApiRoot => "/api",
            Self::GroupRootEmpty | Self::GroupRootSlash => "/",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::GroupApiRoot => "group /api child \"\"",
            Self::GroupRootEmpty => "group / child \"\"",
            Self::GroupRootSlash => "group / child \"/\"",
            Self::Route => "route",
        }
    }
}

struct Gap {
    scope: Scope,
    reason: &'static str,
}

struct Coverage {
    name: &'static str,
    surface: CompanionSurface,
    scopes: &'static [Scope],
    gaps: &'static [Gap],
    tested_by: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompanionSurface {
    Middleware,
    Guard,
}

const ALL_SCOPES: &[Scope] = &Scope::ALL;

const GUARD_GAPS: &[Gap] = &[
    Gap {
        scope: Scope::App,
        reason: "guards are registered with TypedRouteBuilder::guard and run after input extraction; there is no App::guard API",
    },
    Gap {
        scope: Scope::GroupApiRoot,
        reason: "guards are registered with TypedRouteBuilder::guard and run after input extraction; there is no Group::guard API",
    },
    Gap {
        scope: Scope::GroupRootEmpty,
        reason: "guards are registered with TypedRouteBuilder::guard and run after input extraction; there is no Group::guard API",
    },
    Gap {
        scope: Scope::GroupRootSlash,
        reason: "guards are registered with TypedRouteBuilder::guard and run after input extraction; there is no Group::guard API",
    },
];

const TOWER_GAPS: &[Gap] = &[
    Gap {
        scope: Scope::GroupApiRoot,
        reason: "TowerMiddleware is documented as an application-boundary bridge that short-circuits the route pipeline; group mounting would replace matched handlers instead of wrapping them",
    },
    Gap {
        scope: Scope::GroupRootEmpty,
        reason: "TowerMiddleware is documented as an application-boundary bridge that short-circuits the route pipeline; group mounting would replace matched handlers instead of wrapping them",
    },
    Gap {
        scope: Scope::GroupRootSlash,
        reason: "TowerMiddleware is documented as an application-boundary bridge that short-circuits the route pipeline; group mounting would replace matched handlers instead of wrapping them",
    },
    Gap {
        scope: Scope::Route,
        reason: "TowerMiddleware is documented as an application-boundary bridge that short-circuits the route pipeline; route mounting would replace the handler instead of wrapping it",
    },
];

macro_rules! companion_coverage {
    ($name:literal, $surface:ident, $scopes:expr, $gaps:expr, $tests:expr) => {
        Coverage {
            name: $name,
            surface: CompanionSurface::$surface,
            scopes: $scopes,
            gaps: $gaps,
            tested_by: $tests,
        }
    };
}

const COMPANION_COVERAGE: &[Coverage] = &[
    companion_coverage!(
        "LocaleMiddleware",
        Middleware,
        ALL_SCOPES,
        &[],
        &["locale_middleware_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "I18nMiddleware",
        Middleware,
        ALL_SCOPES,
        &[],
        &["i18n_middleware_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "ScopeLayer",
        Middleware,
        ALL_SCOPES,
        &[],
        &["scope_layer_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "ApiKeyLayer",
        Middleware,
        ALL_SCOPES,
        &[],
        &["api_key_layer_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "JwtAuthentication",
        Middleware,
        ALL_SCOPES,
        &[],
        &["jwt_authentication_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "AuthLayer",
        Middleware,
        ALL_SCOPES,
        &[],
        &["auth_layer_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "OrganizationContextLayer",
        Middleware,
        ALL_SCOPES,
        &[],
        &["organization_context_layer_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "TenantLayer",
        Middleware,
        ALL_SCOPES,
        &[],
        &["tenant_layer_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "WebhookVerifier",
        Middleware,
        ALL_SCOPES,
        &[],
        &["webhook_verifier_is_mountable_at_every_route_agnostic_scope"]
    ),
    companion_coverage!(
        "TowerMiddleware",
        Middleware,
        &[Scope::App],
        TOWER_GAPS,
        &["tower_middleware_short_circuits_the_app_boundary"]
    ),
    companion_coverage!(
        "ScopeGuard",
        Guard,
        &[Scope::Route],
        GUARD_GAPS,
        &["scope_guard_runs_after_api_key_authentication_on_the_route"]
    ),
    companion_coverage!(
        "OrgRoleGuard",
        Guard,
        &[Scope::Route],
        GUARD_GAPS,
        &["org_role_guard_runs_after_organization_context_on_the_route"]
    ),
    companion_coverage!(
        "StepUpGuard",
        Guard,
        &[Scope::Route],
        GUARD_GAPS,
        &["step_up_guard_requires_a_recent_step_up_for_the_route"]
    ),
];

#[test]
fn companion_registry_records_every_scope_gap_with_an_explicit_reason() {
    let mut names = BTreeSet::new();
    for entry in COMPANION_COVERAGE {
        assert!(
            names.insert(entry.name),
            "duplicate companion registry entry `{}`",
            entry.name
        );
        assert!(
            !entry.tested_by.is_empty(),
            "companion registry entry `{}` has no owning test",
            entry.name
        );
        for scope in Scope::ALL {
            let supported = entry.scopes.contains(&scope);
            let gap = entry.gaps.iter().find(|gap| gap.scope == scope);
            assert_eq!(
                supported,
                gap.is_none(),
                "`{}` at {} must either be supported or carry a gap reason",
                entry.name,
                scope.label()
            );
            if let Some(gap) = gap {
                assert!(
                    gap.reason.len() > 24 && !gap.reason.contains("TODO"),
                    "`{}` has an empty or placeholder gap reason at {}",
                    entry.name,
                    scope.label()
                );
            }
        }
    }
}

fn visit_rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", dir.display()));
    for entry in entries {
        let path = entry
            .unwrap_or_else(|error| panic!("could not read an entry in {}: {error}", dir.display()))
            .path();
        if path.is_dir() {
            visit_rust_files(&path, files);
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
            files.push(path);
        }
    }
}

fn declares_public_type(source: &str, name: &str) -> bool {
    source.lines().any(|line| {
        let line = line.trim_start();
        ["pub struct ", "pub enum "].iter().any(|prefix| {
            line.strip_prefix(prefix).is_some_and(|rest| {
                rest.trim_start().strip_prefix(name).is_some_and(|tail| {
                    tail.chars()
                        .next()
                        .is_none_or(|c| matches!(c, ' ' | '<' | '{' | '(' | ';'))
                })
            })
        })
    })
}

fn companion_source_files() -> Vec<PathBuf> {
    let crates_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate lives under crates/");
    let mut files = Vec::new();
    for entry in fs::read_dir(crates_dir).expect("read crates directory") {
        let crate_dir = entry.expect("crates entry").path();
        if crate_dir.file_name().and_then(|name| name.to_str()) == Some("keldstone") {
            continue;
        }
        let src_dir = crate_dir.join("src");
        if src_dir.is_dir() {
            visit_rust_files(&src_dir, &mut files);
        }
    }
    files
}

fn discover_public_impl_types(files: &[PathBuf], trait_fragment: &str) -> BTreeSet<String> {
    let mut discovered = BTreeSet::new();
    for file in files {
        let source = fs::read_to_string(file)
            .unwrap_or_else(|error| panic!("could not read {}: {error}", file.display()));
        for line in source.lines() {
            let line = line.trim_start();
            if line.starts_with("//") || line.starts_with('*') || !line.starts_with("impl") {
                continue;
            }
            let Some((before, after)) = line.split_once(" for ") else {
                continue;
            };
            if !before.contains(trait_fragment) {
                continue;
            }
            let type_name = after
                .trim()
                .split(|c: char| c == '<' || c == '{' || c.is_whitespace())
                .next()
                .unwrap_or("");
            if !type_name.is_empty() && declares_public_type(&source, type_name) {
                discovered.insert(type_name.to_owned());
            }
        }
    }
    discovered
}

fn test_function_exists(source: &str, name: &str) -> bool {
    let needle = format!("fn {name}(");
    let lines: Vec<&str> = source.lines().collect();
    for (index, line) in lines.iter().enumerate() {
        if !line.contains(&needle) {
            continue;
        }
        let start = index.saturating_sub(4);
        for previous in lines[start..index].iter().rev() {
            let previous = previous.trim();
            if previous.is_empty() || previous.starts_with("//") || previous.starts_with("#[cfg(") {
                continue;
            }
            if previous.starts_with("#[test") || previous.starts_with("#[tokio::test") {
                return true;
            }
            break;
        }
    }
    false
}

#[test]
fn companion_sources_and_owning_tests_match_the_tree() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let test_source = fs::read_to_string(manifest_dir.join("tests/middleware_matrix.rs"))
        .expect("read this test target");
    for entry in COMPANION_COVERAGE {
        for test in entry.tested_by {
            assert!(
                test_function_exists(&test_source, test),
                "companion registry entry `{}` names missing owning test `{test}`",
                entry.name
            );
        }
    }

    let files = companion_source_files();
    let middleware = discover_public_impl_types(&files, "Middleware<");
    let guards = discover_public_impl_types(&files, "Guard<");
    for entry in COMPANION_COVERAGE {
        match entry.surface {
            CompanionSurface::Middleware => assert!(
                middleware.contains(entry.name),
                "companion registry entry `{}` has no public Middleware implementation",
                entry.name
            ),
            CompanionSurface::Guard => assert!(
                guards.contains(entry.name),
                "companion registry entry `{}` has no public Guard implementation",
                entry.name
            ),
        }
    }
    for name in &middleware {
        assert!(
            COMPANION_COVERAGE.iter().any(|entry| {
                entry.surface == CompanionSurface::Middleware && entry.name == name
            }),
            "public companion Middleware `{name}` is not registered in COMPANION_COVERAGE"
        );
    }
    for name in &guards {
        assert!(
            COMPANION_COVERAGE
                .iter()
                .any(|entry| { entry.surface == CompanionSurface::Guard && entry.name == name }),
            "public companion Guard `{name}` is not registered in COMPANION_COVERAGE"
        );
    }
}

async fn ok(_ctx: Ctx<(), ()>) -> Text<&'static str> {
    Text("ok")
}

fn scoped_get<O, M, H>(scope: Scope, outer: O, middleware: M, handler: H) -> App<()>
where
    O: FnOnce(App<()>) -> App<()>,
    M: Middleware<()>,
    H: Handler<(), ()>,
{
    let app = outer(App::new(()));
    match scope {
        Scope::App => {
            let mut app = app.layer(middleware);
            app.get("/target").input::<()>().handle(handler).unwrap();
            app
        }
        Scope::Route => {
            let mut app = app;
            app.get("/target")
                .middleware(middleware)
                .input::<()>()
                .handle(handler)
                .unwrap();
            app
        }
        Scope::GroupApiRoot => {
            let mut app = app;
            app.group("/api", move |group| {
                group.layer(middleware);
                group.get("").input::<()>().handle(handler)?;
                Ok(())
            })
            .unwrap();
            app
        }
        Scope::GroupRootEmpty => {
            let mut app = app;
            app.group("/", move |group| {
                group.layer(middleware);
                group.get("").input::<()>().handle(handler)?;
                Ok(())
            })
            .unwrap();
            app
        }
        Scope::GroupRootSlash => {
            let mut app = app;
            app.group("/", move |group| {
                group.layer(middleware);
                group.get("/").input::<()>().handle(handler)?;
                Ok(())
            })
            .unwrap();
            app
        }
    }
}

fn scoped_post<O, M, H>(scope: Scope, outer: O, middleware: M, handler: H) -> App<()>
where
    O: FnOnce(App<()>) -> App<()>,
    M: Middleware<()>,
    H: Handler<(), ()>,
{
    let app = outer(App::new(()));
    match scope {
        Scope::App => {
            let mut app = app.layer(middleware);
            app.post("/target").input::<()>().handle(handler).unwrap();
            app
        }
        Scope::Route => {
            let mut app = app;
            app.post("/target")
                .middleware(middleware)
                .input::<()>()
                .handle(handler)
                .unwrap();
            app
        }
        Scope::GroupApiRoot => {
            let mut app = app;
            app.group("/api", move |group| {
                group.layer(middleware);
                group.post("").input::<()>().handle(handler)?;
                Ok(())
            })
            .unwrap();
            app
        }
        Scope::GroupRootEmpty => {
            let mut app = app;
            app.group("/", move |group| {
                group.layer(middleware);
                group.post("").input::<()>().handle(handler)?;
                Ok(())
            })
            .unwrap();
            app
        }
        Scope::GroupRootSlash => {
            let mut app = app;
            app.group("/", move |group| {
                group.layer(middleware);
                group.post("/").input::<()>().handle(handler)?;
                Ok(())
            })
            .unwrap();
            app
        }
    }
}

fn locale(tag: &str) -> Locale {
    Locale::new(tag).expect("valid test locale")
}

async fn locale_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<Locale>()
            .expect("locale middleware inserts Locale")
            .as_str()
            .to_owned(),
    )
}

async fn i18n_probe(ctx: Ctx<(), ()>) -> Text<String> {
    let i18n = ctx
        .extensions()
        .get::<I18n>()
        .expect("i18n middleware inserts I18n");
    let locale = ctx
        .extensions()
        .get::<Locale>()
        .expect("i18n middleware inserts Locale");
    Text(format!(
        "{}: {}",
        locale,
        i18n.translate_with("greeting", &[("name", "Ada")])
    ))
}

async fn request_scope_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<RequestScope>()
            .expect("scope layer inserts RequestScope")
            .get::<String>()
            .cloned()
            .unwrap_or_else(|| "none".to_owned()),
    )
}

async fn api_key_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<ApiKeyPrincipal>()
            .expect("api key layer inserts ApiKeyPrincipal")
            .key_id
            .clone(),
    )
}

async fn principal_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<keldstone::Principal>()
            .map(|principal| principal.subject.clone())
            .unwrap_or_else(|| "anonymous".to_owned()),
    )
}

async fn current_user_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<CurrentUser>()
            .map(|user| user.user().id.clone())
            .unwrap_or_else(|| "anonymous".to_owned()),
    )
}

async fn organization_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<OrganizationContext>()
            .expect("organization layer inserts OrganizationContext")
            .role
            .as_str()
            .to_owned(),
    )
}

async fn tenant_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<Tenant>()
            .expect("tenant layer inserts Tenant")
            .id()
            .as_str()
            .to_owned(),
    )
}

async fn webhook_probe(ctx: Ctx<(), ()>) -> Text<&'static str> {
    if ctx.extensions().get::<VerifiedWebhook>().is_some() {
        Text("verified")
    } else {
        Text("unverified")
    }
}

fn companion_sessions() -> keldstone::sessions::Sessions {
    keldstone::sessions::Sessions::new(
        keldstone::sessions::MemorySessionStore::new(),
        keldstone::sessions::Key::from(&[17u8; 64]),
    )
    .secure(false)
    .ttl(Duration::from_secs(3600))
}

fn auth_service() -> Arc<AuthService<MemoryAuthStore>> {
    Arc::new(
        AuthService::new(MemoryAuthStore::new()).with_config(AuthConfig {
            public_url: "http://example.test".to_owned(),
            secure_cookies: false,
            ..AuthConfig::default()
        }),
    )
}

async fn register_and_login(client: &TestClient<()>, email: &str) -> UserResponse {
    let response = client
        .post("/auth/register")
        .json(&json!({"email": email, "password": "password123"}))
        .expect("register json")
        .send()
        .await
        .expect("register request");
    assert_eq!(
        response.status(),
        200,
        "register failed: {}",
        String::from_utf8_lossy(response.body())
    );
    let user: UserResponse = response.json().expect("registered user");
    let response = client
        .post("/auth/login")
        .json(&json!({"email": email, "password": "password123"}))
        .expect("login json")
        .send()
        .await
        .expect("login request");
    assert_eq!(
        response.status(),
        200,
        "login failed: {}",
        String::from_utf8_lossy(response.body())
    );
    user
}

#[tokio::test]
async fn locale_middleware_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            LocaleMiddleware::new(locale("en"), [locale("fr"), locale("de")]),
            locale_probe,
        );
        let response = TestClient::new(app)
            .get(scope.target())
            .header("Accept-Language", "fr-CH;q=0.9, en;q=0.4")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "fr", "{}", scope.label());
    }
}

#[tokio::test]
async fn i18n_middleware_is_mountable_at_every_route_agnostic_scope() {
    let en = locale("en");
    let fr = locale("fr");
    let catalog = Arc::new(
        Catalog::new(en.clone())
            .with_message(en.clone(), "greeting", "Hello {name}")
            .with_message(fr.clone(), "greeting", "Bonjour {name}"),
    );
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            I18nMiddleware::new(Arc::clone(&catalog)),
            i18n_probe,
        );
        let response = TestClient::new(app)
            .get(scope.target())
            .header("Accept-Language", "fr;q=0.9, en;q=0.4")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(
            response.text().unwrap(),
            "fr: Bonjour Ada",
            "{}",
            scope.label()
        );
    }
}

#[tokio::test]
async fn scope_layer_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            ScopeLayer::new(|ctx: &RequestContext<'_, ()>, scope: &mut RequestScope| {
                let Some(tenant) = ctx.headers().get("x-tenant") else {
                    return Err(ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request"));
                };
                scope.with(String::from_utf8_lossy(tenant).into_owned());
                Ok(())
            }),
            request_scope_probe,
        );
        let client = TestClient::new(app);
        let response = client
            .get(scope.target())
            .header("x-tenant", "acme")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "acme", "{}", scope.label());

        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 400, "{}", scope.label());
    }
}

#[tokio::test]
async fn api_key_layer_is_mountable_at_every_route_agnostic_scope() {
    let service = Arc::new(ApiKeyService::new(MemoryApiKeyStore::new()));
    let issued = service
        .issue(Some("user-1"), "matrix", &["read".to_owned()], None)
        .await
        .unwrap();
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app.with_cors(CorsConfig::new(["https://app.example"])),
            ApiKeyLayer::new(Arc::clone(&service)),
            api_key_probe,
        );
        let client = TestClient::new(app);

        let response = client
            .get(scope.target())
            .header("x-api-key", &issued.token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), issued.key.id, "{}", scope.label());

        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 401, "{}", scope.label());

        let response = client.get("/missing").send().await.unwrap();
        let expected = if matches!(scope, Scope::App) {
            401
        } else {
            404
        };
        assert_eq!(response.status(), expected, "404 at {}", scope.label());

        let response = client
            .options(scope.target())
            .header("Origin", "https://app.example")
            .header("Access-Control-Request-Method", "GET")
            .send()
            .await
            .unwrap();
        if matches!(scope, Scope::App) {
            assert_eq!(response.status(), 401, "app preflight");
        } else {
            assert_eq!(response.status(), 204, "preflight at {}", scope.label());
            assert_eq!(
                response.header_str("access-control-allow-origin"),
                Some("https://app.example")
            );
        }
    }
}

fn jwt_encoding_key() -> EncodingKey {
    EncodingKey::from_ed_pem(include_bytes!("keys/private_ed25519_key.pem"))
        .expect("valid test Ed25519 key")
}

fn jwt_key_set() -> JwkSet {
    let mut jwk = JsonJwk::from_encoding_key(&jwt_encoding_key(), Algorithm::EdDSA)
        .expect("derive test public key");
    jwk.common.key_id = Some("matrix-key".to_owned());
    JwkSet { keys: vec![jwk] }
}

fn jwt_verifier() -> JwtVerifier {
    JwtVerifier::new(
        JwtConfig::new(JwksSource::Static(jwt_key_set()))
            .issuer("https://issuer.example")
            .audience("api")
            .leeway(Duration::from_secs(30)),
    )
    .expect("valid JWT verifier")
}

fn jwt_token() -> String {
    let claims = json!({
        "sub": "alice",
        "iss": "https://issuer.example",
        "aud": "api",
        "exp": get_current_timestamp() + 3600,
        "nbf": get_current_timestamp() - 10,
        "roles": ["admin"],
        "scope": "read write",
    });
    let mut header = Header::new(Algorithm::EdDSA);
    header.kid = Some("matrix-key".to_owned());
    encode(&header, &claims, &jwt_encoding_key()).expect("sign test token")
}

#[tokio::test]
async fn jwt_authentication_is_mountable_at_every_route_agnostic_scope() {
    let token = jwt_token();
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app.with_cors(CorsConfig::new(["https://app.example"])),
            JwtAuthentication::new(jwt_verifier()),
            principal_probe,
        );
        let client = TestClient::new(app);

        let response = client
            .get(scope.target())
            .header("Authorization", &format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "alice", "{}", scope.label());

        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 401, "{}", scope.label());

        let response = client.get("/missing").send().await.unwrap();
        let expected = if matches!(scope, Scope::App) {
            401
        } else {
            404
        };
        assert_eq!(response.status(), expected, "404 at {}", scope.label());

        let response = client
            .options(scope.target())
            .header("Origin", "https://app.example")
            .header("Access-Control-Request-Method", "GET")
            .send()
            .await
            .unwrap();
        if matches!(scope, Scope::App) {
            assert_eq!(response.status(), 401, "app preflight");
        } else {
            assert_eq!(response.status(), 204, "preflight at {}", scope.label());
        }
    }
}

#[tokio::test]
async fn auth_layer_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let service = auth_service();
        let router = AuthRouter::new(Arc::clone(&service));
        let layer = router.layer();
        let router_for_outer = router.clone();
        let outer = move |mut app: App<()>| {
            app = app
                .layer(keldstone::cookies::CookieManager::new())
                .layer(companion_sessions());
            router_for_outer.mount(&mut app).expect("mount auth routes");
            app
        };
        let app = scoped_get(scope, outer, layer, current_user_probe);
        let client = TestClient::new(app).with_cookie_jar();

        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "anonymous", "{}", scope.label());

        let user = register_and_login(&client, "matrix@example.test").await;
        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), user.id, "{}", scope.label());
    }
}

#[tokio::test]
async fn organization_context_layer_is_mountable_at_every_route_agnostic_scope() {
    let service = Arc::new(OrgService::new(MemoryOrgStore::new()));
    let organization = service
        .create_organization("user-1", "Acme")
        .await
        .expect("create organization");
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app.layer(CurrentUserInjector),
            OrganizationContextLayer::header(Arc::clone(&service), "x-org-id"),
            organization_probe,
        );
        let client = TestClient::new(app);

        let response = client
            .get(scope.target())
            .header("x-test-user", "user-1")
            .header("x-org-id", &organization.id)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "owner", "{}", scope.label());

        let response = client
            .get(scope.target())
            .header("x-test-user", "user-1")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 400, "{}", scope.label());

        let response = client
            .get(scope.target())
            .header("x-org-id", &organization.id)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401, "{}", scope.label());

        let response = client.get("/missing").send().await.unwrap();
        let expected = if matches!(scope, Scope::App) {
            401
        } else {
            404
        };
        assert_eq!(response.status(), expected, "404 at {}", scope.label());
    }
}

#[tokio::test]
async fn tenant_layer_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            TenantLayer::new(HeaderTenant::new("x-tenant-id")),
            tenant_probe,
        );
        let client = TestClient::new(app);

        let response = client
            .get(scope.target())
            .header("x-tenant-id", "acme")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "acme", "{}", scope.label());

        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 400, "{}", scope.label());

        let response = client.options(scope.target()).send().await.unwrap();
        let expected = if matches!(scope, Scope::App) {
            400
        } else {
            204
        };
        assert_eq!(response.status(), expected, "OPTIONS at {}", scope.label());
    }
}

#[tokio::test]
async fn webhook_verifier_is_mountable_at_every_route_agnostic_scope() {
    let secret = b"matrix-secret";
    let timestamp = "0";
    let body = b"payload";
    let signature = timestamped_signature(secret, timestamp, body);
    for scope in Scope::ALL {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::unix_epoch());
        let verifier = WebhookVerifier::new(secret.to_vec())
            .timestamp_header("x-timestamp")
            .tolerance(Duration::from_secs(300))
            .max_seen(64)
            .with_clock(clock);
        let app = scoped_post(scope, |app| app, verifier, webhook_probe);
        let client = TestClient::new(app);

        let response = client
            .post(scope.target())
            .header("x-timestamp", timestamp)
            .header("x-keldstone-signature", &format!("sha256={signature}"))
            .body(body.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "verified", "{}", scope.label());

        let response = client
            .post(scope.target())
            .body(body.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 401, "{}", scope.label());

        let response = client.options(scope.target()).send().await.unwrap();
        let expected = if matches!(scope, Scope::App) {
            401
        } else {
            204
        };
        assert_eq!(response.status(), expected, "OPTIONS at {}", scope.label());
    }
}

#[tokio::test]
async fn tower_middleware_short_circuits_the_app_boundary() {
    let upstream = tower::service_fn(|_request: http::Request<Full<Bytes>>| async move {
        Ok::<_, std::convert::Infallible>(
            http::Response::builder()
                .status(200)
                .header("x-tower", "1")
                .body(Full::new(Bytes::from_static(b"tower")))
                .expect("valid tower response"),
        )
    });
    let mut app = App::new(()).layer(TowerMiddleware::new(upstream));
    app.get("/target").input::<()>().handle(ok).unwrap();
    let client = TestClient::new(app);

    let response = client.get("/target").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.header_str("x-tower"), Some("1"));
    assert_eq!(response.text().unwrap(), "tower");

    let response = client.get("/missing").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().unwrap(), "tower");

    let response = client.options("/target").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().unwrap(), "tower");
}

struct CurrentUserInjector;

impl<S> Middleware<S> for CurrentUserInjector
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let user = ctx
                .headers()
                .get("x-test-user")
                .and_then(|value| std::str::from_utf8(value).ok())
                .map(str::to_owned);
            if let Some(user_id) = user {
                ctx.extensions_mut().insert(CurrentUser(AuthUser {
                    email: format!("{user_id}@example.test"),
                    id: user_id,
                    email_verified: true,
                    password_hash: None,
                    roles: Vec::new(),
                }));
            }
            next.run(ctx).await
        })
    }
}

#[tokio::test]
async fn scope_guard_runs_after_api_key_authentication_on_the_route() {
    let service = Arc::new(ApiKeyService::new(MemoryApiKeyStore::new()));
    let read = service
        .issue(None, "read", &["read".to_owned()], None)
        .await
        .unwrap();
    let write = service
        .issue(None, "write", &["write".to_owned()], None)
        .await
        .unwrap();
    let mut app = App::new(());
    app.group("/api", |group| -> Result<(), keldstone::RouteError> {
        group.layer(ApiKeyLayer::new(Arc::clone(&service)));
        group
            .get("/report")
            .input::<()>()
            .guard(ScopeGuard::new("read"))
            .handle(ok)?;
        Ok(())
    })
    .unwrap();
    let client = TestClient::new(app);

    let response = client
        .get("/api/report")
        .header("x-api-key", &read.token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let response = client
        .get("/api/report")
        .header("x-api-key", &write.token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
    let response = client.get("/api/report").send().await.unwrap();
    assert_eq!(response.status(), 401);
}

#[tokio::test]
async fn org_role_guard_runs_after_organization_context_on_the_route() {
    let service = Arc::new(OrgService::new(MemoryOrgStore::new()));
    let organization = service.create_organization("user-1", "Acme").await.unwrap();
    service
        .provision_membership(&organization.id, "user-2", Role::Member)
        .await
        .unwrap();
    let mut app = App::new(()).layer(CurrentUserInjector);
    let service_for_group = Arc::clone(&service);
    app.group("/org", move |group| -> Result<(), keldstone::RouteError> {
        group.layer(OrganizationContextLayer::header(
            Arc::clone(&service_for_group),
            "x-org-id",
        ));
        group
            .get("/admin")
            .input::<()>()
            .guard(OrgRoleGuard::admin())
            .handle(ok)?;
        Ok(())
    })
    .unwrap();
    let client = TestClient::new(app);

    let response = client
        .get("/org/admin")
        .header("x-test-user", "user-1")
        .header("x-org-id", &organization.id)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let response = client
        .get("/org/admin")
        .header("x-test-user", "user-2")
        .header("x-org-id", &organization.id)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
}

#[tokio::test]
async fn step_up_guard_requires_a_recent_step_up_for_the_route() {
    let service = auth_service();
    let router = AuthRouter::new(Arc::clone(&service));
    let mut app = App::new(())
        .layer(keldstone::cookies::CookieManager::new())
        .layer(companion_sessions());
    router.mount(&mut app).unwrap();
    app.get("/protected")
        .input::<()>()
        .guard(StepUpGuard::with_ttl(Duration::from_secs(300)))
        .handle(ok)
        .unwrap();
    let client = TestClient::new(app).with_cookie_jar();
    register_and_login(&client, "stepup@example.test").await;

    let response = client.get("/protected").send().await.unwrap();
    assert_eq!(response.status(), 403);

    let response = client
        .post("/auth/step-up")
        .json(&json!({"password": "password123"}))
        .expect("step-up json")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);

    let response = client.get("/protected").send().await.unwrap();
    assert_eq!(response.status(), 200);
}
