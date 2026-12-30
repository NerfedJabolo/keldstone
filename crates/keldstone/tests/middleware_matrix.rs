//! Placement matrix for Keldstone's built-in middleware.
//!
//! The matrix is driven by the [`Scope`] table below. App-level, group-level,
//! and route-level placements are exercised through the same generic helpers,
//! so a regression in one scope cannot hide behind a passing test for another.
//! Root groups are represented by the accepted `"/"` prefix with empty and
//! slash child paths (`Group::get("")` and `Group::get("/")`); an empty group
//! prefix is rejected by `App::group` by design and is recorded as an
//! allowlisted gap rather than silently omitted.
//!
//! The [`COVERAGE`] registry lists every built-in surface and every scope it
//! cannot use. A test fails when a gap has no explicit reason, so placing a
//! middleware at a new scope requires updating the registry first.
//! Each entry also names its source builder/type and owning test; a source
//! discovery test fails when a public `Middleware` implementation or
//! `App::with_*` builder is not registered.
//! Non-middleware route/status APIs (fallback handlers, method-not-allowed
//! handlers, custom status handlers, and health/metrics endpoints) are outside
//! this registry; it covers the middleware shapes and the App boundary
//! configuration that participates in the middleware pipeline.

#![cfg(feature = "testing")]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{HeaderName, HeaderValue, Method, StatusCode};
use keldstone::testing::TestClient;
use keldstone::{
    AltSvc, App, CompressionConfig, CorsConfig, Ctx, ErrorContext, Guard, GuardFuture, Handler,
    Layer, Middleware, Next, NextHttp, RequestContext, RequestIdConfig, Response, ResponseFuture,
    Text,
};

#[cfg(feature = "security")]
mod support;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Surface {
    AppBoundary,
    RouteAgnostic,
    RawHandler,
}

struct Gap {
    scope: Scope,
    reason: &'static str,
}

struct Coverage {
    name: &'static str,
    source: &'static str,
    feature: &'static str,
    surface: Surface,
    scopes: &'static [Scope],
    gaps: &'static [Gap],
    tested_by: &'static [&'static str],
}

const ALL_SCOPES: &[Scope] = &Scope::ALL;
const APP_ONLY: &[Scope] = &[Scope::App];

const APP_BOUNDARY_GAPS: &[Gap] = &[
    Gap {
        scope: Scope::GroupApiRoot,
        reason: "configured with an App::with_* builder; no Group mounting API exists",
    },
    Gap {
        scope: Scope::GroupRootEmpty,
        reason: "configured with an App::with_* builder; no Group mounting API exists",
    },
    Gap {
        scope: Scope::GroupRootSlash,
        reason: "configured with an App::with_* builder; no Group mounting API exists",
    },
    Gap {
        scope: Scope::Route,
        reason: "configured with an App::with_* builder; no Route mounting API exists",
    },
];

const STATIC_FILE_GAPS: &[Gap] = &[Gap {
    scope: Scope::Route,
    reason: "StaticFiles is a RawHandler mounted by App::serve_static or Group::serve_static; route placement requires handle_raw plus a catch-all path, not RouteBuilder::middleware",
}];

macro_rules! coverage {
    ($name:literal, $source:literal, $surface:ident, $feature:literal, $scopes:expr, $gaps:expr, $tests:expr) => {
        Coverage {
            name: $name,
            source: $source,
            feature: $feature,
            surface: Surface::$surface,
            scopes: $scopes,
            gaps: $gaps,
            tested_by: $tests,
        }
    };
}

/// Every built-in middleware surface and every scope it supports.
///
/// `source` names the App builder method or public type that implements the
/// surface. `tested_by` names the owning test in this target. The source
/// discovery test below checks both fields against the source tree, so a new
/// public `Middleware` implementation or `App::with_*` builder fails the suite
/// until it is registered and has an owning test.
///
/// `scopes` and `gaps` must partition [`Scope::ALL`]. The registry test below
/// enforces that invariant and rejects reasons that are empty or vague.
const COVERAGE: &[Coverage] = &[
    coverage!(
        "RequestId",
        "with_request_id",
        AppBoundary,
        "app request-id configuration",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["app_boundary_builtins_cover_head_options_404_and_405"]
    ),
    coverage!(
        "CORS",
        "with_cors",
        AppBoundary,
        "app CORS configuration",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["app_boundary_builtins_cover_head_options_404_and_405"]
    ),
    coverage!(
        "Compression",
        "with_compression",
        AppBoundary,
        "app compression configuration",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["app_boundary_builtins_cover_head_options_404_and_405"]
    ),
    coverage!(
        "Tracing",
        "with_tracing",
        AppBoundary,
        "app tracing configuration",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["tracing_is_an_app_boundary_builtin_for_every_response_surface"]
    ),
    coverage!(
        "RequestDecompression",
        "with_request_decompression",
        AppBoundary,
        "request-decompression",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["request_decompression_is_an_app_boundary_builtin"]
    ),
    coverage!(
        "HandlerTimeout",
        "with_handler_timeout",
        AppBoundary,
        "app handler-timeout configuration",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["handler_timeout_is_an_app_boundary_builtin"]
    ),
    coverage!(
        "ErrorHook",
        "with_error_hook",
        AppBoundary,
        "app error-hook configuration",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["scope_boundaries_cover_head_options_404_405_and_error_hook"]
    ),
    coverage!(
        "Cancellation",
        "with_cancellation",
        AppBoundary,
        "app cancellation configuration",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["cancellation_is_an_app_boundary_builtin"]
    ),
    coverage!(
        "Metrics",
        "with_metrics",
        AppBoundary,
        "metrics",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["metrics_is_an_app_boundary_builtin"]
    ),
    coverage!(
        "ContentNegotiation",
        "with_content_negotiation",
        AppBoundary,
        "negotiation",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["content_negotiation_is_an_app_boundary_builtin"]
    ),
    coverage!(
        "DevErrorPage",
        "with_dev_error_page",
        AppBoundary,
        "dev-errors",
        APP_ONLY,
        APP_BOUNDARY_GAPS,
        &["dev_error_page_is_an_app_boundary_builtin"]
    ),
    coverage!(
        "AltSvc",
        "AltSvc",
        RouteAgnostic,
        "core",
        ALL_SCOPES,
        &[],
        &["alt_svc_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "CookieManager",
        "CookieManager",
        RouteAgnostic,
        "cookies",
        ALL_SCOPES,
        &[],
        &["cookie_manager_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "Sessions",
        "Sessions",
        RouteAgnostic,
        "sessions",
        ALL_SCOPES,
        &[],
        &["sessions_are_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "Csrf",
        "Csrf",
        RouteAgnostic,
        "csrf",
        ALL_SCOPES,
        &[],
        &["csrf_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "Flash",
        "Flash",
        RouteAgnostic,
        "flash",
        ALL_SCOPES,
        &[],
        &["flash_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "SecurityHeaders",
        "SecurityHeaders",
        RouteAgnostic,
        "security",
        ALL_SCOPES,
        &[],
        &["security_headers_are_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "TrustedProxies",
        "TrustedProxies",
        RouteAgnostic,
        "security",
        ALL_SCOPES,
        &[],
        &["trusted_proxies_are_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "RateLimit",
        "RateLimit",
        RouteAgnostic,
        "rate-limit",
        ALL_SCOPES,
        &[],
        &["rate_limit_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "BodyLimit",
        "BodyLimit",
        RouteAgnostic,
        "request-limits",
        ALL_SCOPES,
        &[],
        &["body_limit_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "ConcurrencyLimit",
        "ConcurrencyLimit",
        RouteAgnostic,
        "request-limits",
        ALL_SCOPES,
        &[],
        &["concurrency_limit_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "Timeout",
        "Timeout",
        RouteAgnostic,
        "request-limits",
        ALL_SCOPES,
        &[],
        &["timeout_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "Idempotency",
        "Idempotency",
        RouteAgnostic,
        "idempotency",
        ALL_SCOPES,
        &[],
        &["idempotency_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "ResponseCache",
        "ResponseCache",
        RouteAgnostic,
        "response-cache",
        ALL_SCOPES,
        &[],
        &["response_cache_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "Require",
        "Require",
        RouteAgnostic,
        "authorization",
        ALL_SCOPES,
        &[],
        &["authorization_middleware_is_mountable_at_every_route_agnostic_scope"]
    ),
    coverage!(
        "StaticFiles",
        "StaticFiles",
        RawHandler,
        "static-files",
        &[
            Scope::App,
            Scope::GroupApiRoot,
            Scope::GroupRootEmpty,
            Scope::GroupRootSlash,
        ],
        STATIC_FILE_GAPS,
        &["static_files_are_mountable_at_app_and_group_roots"]
    ),
];

struct AppBuilderExclusion {
    method: &'static str,
    reason: &'static str,
    tested_by: &'static [&'static str],
}

/// App builders that are intentionally outside the middleware placement matrix.
///
/// The source-discovery test below still checks that every one is present and
/// that its named test exists, so these cannot silently drift or lose coverage.
const APP_BUILDER_EXCLUSIONS: &[AppBuilderExclusion] = &[
    AppBuilderExclusion {
        method: "with_multipart_limits",
        reason: "configures typed multipart decoding rather than middleware placement; the dedicated multipart suite owns this app-boundary surface",
        tested_by: &["tests/multipart_files.rs::typed_multipart_limits_reject_oversized_files"],
    },
    AppBuilderExclusion {
        method: "with_status_handler",
        reason: "rewrites status responses after routing; it is an app-level response surface outside the middleware placement matrix",
        tested_by: &[
            "tests/fallback_status.rs::status_handlers_see_metadata_shape_after_handlers_and_run_once",
        ],
    },
];

#[test]
fn coverage_registry_records_every_scope_gap_with_an_explicit_reason() {
    let mut names = BTreeSet::new();
    for entry in COVERAGE {
        assert!(
            names.insert(entry.name),
            "duplicate middleware registry entry `{}`",
            entry.name
        );
        assert!(
            !entry.feature.is_empty(),
            "registry entry `{}` has no feature or configuration name",
            entry.name
        );
        assert!(
            !entry.tested_by.is_empty(),
            "registry entry `{}` has no owning test",
            entry.name
        );
        match entry.surface {
            Surface::AppBoundary => assert_eq!(entry.scopes, APP_ONLY, "{}", entry.name),
            Surface::RouteAgnostic => assert_eq!(entry.scopes, ALL_SCOPES, "{}", entry.name),
            Surface::RawHandler => {}
        }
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

fn discover_public_impl_types(src_dir: &Path, trait_fragment: &str) -> BTreeSet<String> {
    let mut files = Vec::new();
    visit_rust_files(src_dir, &mut files);
    let mut discovered = BTreeSet::new();
    for file in files {
        let source = fs::read_to_string(&file)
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

fn core_public_type_exists(src_dir: &Path, name: &str) -> bool {
    let mut files = Vec::new();
    visit_rust_files(src_dir, &mut files);
    files.iter().any(|file| {
        let source = fs::read_to_string(file)
            .unwrap_or_else(|error| panic!("could not read {}: {error}", file.display()));
        declares_public_type(&source, name)
    })
}

fn discover_app_with_methods(manifest_dir: &Path) -> BTreeSet<String> {
    let source = fs::read_to_string(manifest_dir.join("src/app.rs")).expect("read app.rs");
    let start = source.find("impl<S> App<S> {").expect("App impl");
    let block = &source[start..];
    let end = block
        .find("impl<S> Service for App<S>")
        .expect("Service impl");
    let block = &block[..end];
    let mut methods = BTreeSet::new();
    for line in block.lines() {
        let line = line.trim_start();
        let Some(rest) = line.strip_prefix("pub fn with_") else {
            continue;
        };
        let name = rest
            .split(|c: char| c == '(' || c == '<' || c.is_whitespace())
            .next()
            .unwrap_or("");
        if !name.is_empty() {
            methods.insert(format!("with_{name}"));
        }
    }
    methods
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
fn builtin_sources_and_owning_tests_match_the_tree() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let test_source = fs::read_to_string(manifest_dir.join("tests/middleware_matrix.rs"))
        .expect("read this test target");
    for entry in COVERAGE {
        for test in entry.tested_by {
            assert!(
                test_function_exists(&test_source, test),
                "registry entry `{}` names missing owning test `{test}`",
                entry.name
            );
        }
    }

    let src_dir = manifest_dir.join("src");
    let middleware = discover_public_impl_types(&src_dir, "Middleware<");
    let app_methods = discover_app_with_methods(manifest_dir);
    for entry in COVERAGE {
        match entry.surface {
            Surface::AppBoundary => assert!(
                app_methods.contains(entry.source),
                "registry entry `{}` names `{}` but no such App::with_* builder was found",
                entry.name,
                entry.source
            ),
            Surface::RouteAgnostic => assert!(
                middleware.contains(entry.source),
                "registry entry `{}` names `{}` but no public Middleware implementation was found",
                entry.name,
                entry.source
            ),
            Surface::RawHandler => assert!(
                core_public_type_exists(&src_dir, entry.source),
                "registry entry `{}` names `{}` but no public type was found",
                entry.name,
                entry.source
            ),
        }
    }

    for source in &middleware {
        assert!(
            COVERAGE
                .iter()
                .any(|entry| entry.surface == Surface::RouteAgnostic && entry.source == source),
            "public Middleware implementation `{source}` is not registered in COVERAGE"
        );
    }
    for method in &app_methods {
        if COVERAGE
            .iter()
            .any(|entry| entry.surface == Surface::AppBoundary && entry.source == method)
        {
            continue;
        }
        let exclusion = APP_BUILDER_EXCLUSIONS
            .iter()
            .find(|exclusion| exclusion.method == method)
            .unwrap_or_else(|| {
                panic!("App::{method} is neither registered in COVERAGE nor explicitly excluded")
            });
        assert!(
            !exclusion.reason.is_empty(),
            "App::{method} has an empty exclusion reason"
        );
    }
    for exclusion in APP_BUILDER_EXCLUSIONS {
        assert!(
            app_methods.contains(exclusion.method),
            "excluded App::{} no longer exists",
            exclusion.method
        );
        assert!(
            !COVERAGE
                .iter()
                .any(|entry| entry.source == exclusion.method),
            "App::{} is both registered and excluded",
            exclusion.method
        );
        for mapping in exclusion.tested_by {
            let (path, test) = mapping
                .split_once("::")
                .unwrap_or_else(|| panic!("malformed test mapping `{mapping}`"));
            let source = fs::read_to_string(manifest_dir.join(path))
                .unwrap_or_else(|error| panic!("could not read {path}: {error}"));
            assert!(
                test_function_exists(&source, test),
                "excluded App::{} maps to missing test `{mapping}`",
                exclusion.method
            );
        }
    }
}

#[derive(Default)]
struct Trace(Vec<&'static str>);

struct TraceLayer(&'static str);

impl<S> Middleware<S> for TraceLayer
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        mut ctx: RequestContext<'a, S>,
        next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut trace = ctx.extensions_mut().remove::<Trace>().unwrap_or_default();
            trace.0.push(self.0);
            ctx.extensions_mut().insert(trace);
            next.run(ctx).await
        })
    }
}

struct HeaderMarker {
    header: &'static str,
    value: &'static str,
}

impl<S> Middleware<S> for HeaderMarker
where
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, ctx: RequestContext<'a, S>, next: NextHttp<'a, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut response = next.run(ctx).await;
            response.headers_mut().insert(
                HeaderName::from_static(self.header),
                HeaderValue::from_static(self.value),
            );
            response
        })
    }
}

struct OrderLayer;

impl<C, S> Layer<C, S> for OrderLayer
where
    C: Send + 'static,
    S: Send + Sync + 'static,
{
    fn call<'a>(&'a self, mut ctx: Ctx<C, S>, next: Next<'a, C, S>) -> ResponseFuture<'a> {
        Box::pin(async move {
            let mut trace = ctx.extensions_mut().remove::<Trace>().unwrap_or_default();
            trace.0.push("layer");
            ctx.extensions_mut().insert(trace);
            next.run(ctx).await
        })
    }
}

struct OrderGuard;

impl Guard<(), ()> for OrderGuard {
    fn check(&self, mut ctx: Ctx<(), ()>) -> GuardFuture<(), ()> {
        let mut trace = ctx.extensions_mut().remove::<Trace>().unwrap_or_default();
        trace.0.push("guard");
        ctx.extensions_mut().insert(trace);
        Box::pin(async move { Ok(ctx) })
    }
}

struct Reject;

impl<S> Middleware<S> for Reject
where
    S: Send + Sync + 'static,
{
    fn call<'a>(
        &'a self,
        _ctx: RequestContext<'a, S>,
        _next: NextHttp<'a, S>,
    ) -> ResponseFuture<'a> {
        Box::pin(async move { Response::full(StatusCode::UNAUTHORIZED, b"blocked".to_vec()) })
    }
}

async fn ok(_ctx: Ctx<(), ()>) -> Text<&'static str> {
    Text("ok")
}

async fn trace_handler(ctx: Ctx<(), ()>) -> Text<String> {
    let mut trace = ctx
        .extensions()
        .get::<Trace>()
        .map(|trace| trace.0.clone())
        .unwrap_or_default();
    trace.push("handler");
    Text(trace.join(">"))
}

async fn slow(_ctx: Ctx<(), ()>) -> Text<&'static str> {
    tokio::time::sleep(Duration::from_millis(50)).await;
    Text("late")
}

async fn large_text(_ctx: Ctx<(), ()>) -> Text<String> {
    Text("compress me ".repeat(100))
}

fn join_group_target(prefix: &str, path: &str) -> String {
    if path.is_empty() {
        prefix.to_owned()
    } else if prefix == "/" {
        path.to_owned()
    } else {
        format!("{prefix}{path}")
    }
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

#[cfg(any(feature = "csrf", feature = "idempotency", feature = "request-limits"))]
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

fn ordering_app(prefix: &'static str, route_path: &'static str) -> (App<()>, String) {
    let mut app = App::new(()).layer(TraceLayer("app"));
    let target = join_group_target(prefix, route_path);
    app.group(prefix, move |group| {
        group.layer(TraceLayer("group"));
        group
            .get(route_path)
            .middleware(TraceLayer("route"))
            .input::<()>()
            .layer(OrderLayer)
            .guard(OrderGuard)
            .handle(trace_handler)?;
        group.get("/sibling").input::<()>().handle(trace_handler)?;
        Ok(())
    })
    .unwrap();
    app.get("/app-only")
        .input::<()>()
        .handle(trace_handler)
        .unwrap();
    (app, target)
}

#[tokio::test]
async fn middleware_order_is_outer_to_inner_for_app_group_route_and_typed_positions() {
    for (prefix, route_path) in [("/", ""), ("/", "/"), ("/api", ""), ("/api", "/items")] {
        let (app, target) = ordering_app(prefix, route_path);
        let client = TestClient::new(app);

        let response = client.get(&target).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{prefix} {route_path:?}");
        assert_eq!(
            response.text().unwrap(),
            "app>group>route>layer>guard>handler",
            "scope {prefix} route {route_path:?}"
        );

        let response = client.get("/app-only").send().await.unwrap();
        assert_eq!(response.text().unwrap(), "app>handler");

        let sibling = if prefix == "/" {
            "/sibling".to_owned()
        } else {
            format!("{prefix}/sibling")
        };
        let response = client.get(&sibling).send().await.unwrap();
        assert_eq!(
            response.text().unwrap(),
            "app>group>handler",
            "sibling of {prefix} {route_path:?}"
        );
    }
}

#[test]
fn empty_group_prefix_is_rejected_so_the_root_group_is_slash() {
    let mut app = App::new(());
    assert!(matches!(
        app.group("", |_| Ok(())),
        Err(keldstone::RouteError::InvalidGroupPrefix(_))
    ));
    // `App::group("/", ...)` with both empty and "/" child paths is exercised
    // by the ordering and metadata matrices above.
}

#[tokio::test]
async fn typed_route_middleware_runs_before_typed_layers_and_guards() {
    let mut app = App::new(());
    app.get("/target")
        .input::<()>()
        .middleware(TraceLayer("route"))
        .layer(OrderLayer)
        .guard(OrderGuard)
        .handle(trace_handler)
        .unwrap();
    let route = app
        .route_metadata()
        .iter()
        .find(|route| route.template() == "/target")
        .expect("typed route metadata");
    assert_eq!(route.middleware(), ["TraceLayer"]);
    assert_eq!(route.layers(), ["OrderLayer"]);
    assert_eq!(route.guards(), ["OrderGuard"]);

    let response = TestClient::new(app).get("/target").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().unwrap(), "route>layer>guard>handler");
}

#[test]
fn scope_metadata_lists_only_route_scoped_middleware_layers_and_guards() {
    for (prefix, route_path, target) in [
        ("/", "", "/"),
        ("/", "/", "/"),
        ("/api", "", "/api"),
        ("/api", "/items", "/api/items"),
    ] {
        let (app, _) = ordering_app(prefix, route_path);
        let route = app
            .route_metadata()
            .iter()
            .find(|route| route.method() == Method::GET && route.template() == target)
            .unwrap_or_else(|| panic!("missing route {target}"));
        assert_eq!(
            route.middleware(),
            ["TraceLayer"],
            "middleware for {target}"
        );
        assert_eq!(route.layers(), ["OrderLayer"], "layers for {target}");
        assert_eq!(route.guards(), ["OrderGuard"], "guards for {target}");

        let catalog: serde_json::Value =
            serde_json::from_str(&app.route_catalog_json().unwrap()).unwrap();
        let catalog_route = catalog["routes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|route| route["path"] == target)
            .unwrap_or_else(|| panic!("missing catalog route {target}"));
        assert_eq!(
            catalog_route["middleware"],
            serde_json::json!(["TraceLayer"]),
            "catalog middleware for {target}"
        );
        let sibling = if prefix == "/" {
            "/sibling".to_owned()
        } else {
            format!("{prefix}/sibling")
        };
        let sibling_route = catalog["routes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|route| route["path"] == sibling)
            .unwrap_or_else(|| panic!("missing catalog sibling {sibling}"));
        assert!(
            sibling_route.get("middleware").is_none(),
            "group middleware leaked into {sibling} metadata"
        );
    }
}

#[tokio::test]
async fn scope_boundaries_cover_head_options_404_405_and_error_hook() {
    let errors = Arc::new(Mutex::new(Vec::<ErrorContext>::new()));
    let recorded = Arc::clone(&errors);
    let mut app = App::new(())
        .layer(HeaderMarker {
            header: "x-app-scope",
            value: "app",
        })
        .with_cors(CorsConfig::new(["https://app.example"]))
        .with_error_hook(move |context| recorded.lock().unwrap().push(context.clone()));
    app.group("/api", |group| -> Result<(), keldstone::RouteError> {
        group.layer(HeaderMarker {
            header: "x-group-scope",
            value: "group",
        });
        group
            .get("/items")
            .middleware(HeaderMarker {
                header: "x-route-scope",
                value: "route",
            })
            .input::<()>()
            .handle(ok)?;
        group
            .get("/rejected")
            .middleware(HeaderMarker {
                header: "x-route-reject",
                value: "mark",
            })
            .middleware(Reject)
            .input::<()>()
            .handle(ok)?;
        Ok(())
    })
    .unwrap();
    let client = TestClient::new(app);

    let response = client.get("/api/items").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.header_str("x-app-scope"), Some("app"));
    assert_eq!(response.header_str("x-group-scope"), Some("group"));
    assert_eq!(response.header_str("x-route-scope"), Some("route"));

    let response = client.head("/api/items").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.header_str("x-app-scope"), Some("app"));
    assert_eq!(response.header_str("x-group-scope"), Some("group"));
    assert_eq!(response.header_str("x-route-scope"), Some("route"));

    let response = client.options("/api/items").send().await.unwrap();
    assert_eq!(response.status(), 204);
    assert_eq!(response.header_str("x-app-scope"), Some("app"));
    assert_eq!(response.header_str("x-group-scope"), None);
    assert_eq!(response.header_str("x-route-scope"), None);

    let response = client.get("/api/missing").send().await.unwrap();
    assert_eq!(response.status(), 404);
    assert_eq!(response.header_str("x-app-scope"), Some("app"));
    assert_eq!(response.header_str("x-group-scope"), None);

    let response = client
        .request(Method::PATCH, "/api/items")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 405);
    assert_eq!(response.header_str("x-app-scope"), Some("app"));
    assert_eq!(response.header_str("x-group-scope"), None);

    let response = client
        .options("/api/items")
        .header("Origin", "https://app.example")
        .header("Access-Control-Request-Method", "GET")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    assert_eq!(
        response.header_str("access-control-allow-origin"),
        Some("https://app.example")
    );
    assert_eq!(response.header_str("x-app-scope"), Some("app"));
    assert_eq!(response.header_str("x-group-scope"), None);
    assert_eq!(response.header_str("x-route-scope"), None);

    let response = client.get("/api/rejected").send().await.unwrap();
    assert_eq!(response.status(), 401);
    assert_eq!(response.header_str("x-app-scope"), Some("app"));
    assert_eq!(response.header_str("x-group-scope"), Some("group"));
    assert_eq!(response.header_str("x-route-reject"), Some("mark"));

    let errors = errors.lock().unwrap();
    let observations = errors
        .iter()
        .map(|context| (context.method.clone(), context.path.clone(), context.status))
        .collect::<Vec<_>>();
    assert_eq!(
        observations,
        vec![
            (
                Method::GET,
                "/api/missing".to_owned(),
                StatusCode::NOT_FOUND
            ),
            (
                Method::PATCH,
                "/api/items".to_owned(),
                StatusCode::METHOD_NOT_ALLOWED
            ),
            (
                Method::GET,
                "/api/rejected".to_owned(),
                StatusCode::UNAUTHORIZED
            ),
        ]
    );
}

async fn assert_header_scope_semantics(scope: Scope, app: App<()>, header: &str, value: &str) {
    let client = TestClient::new(app);
    let target = scope.target();
    let app_scope = matches!(scope, Scope::App);

    let response = client.get(target).send().await.unwrap();
    assert_eq!(response.status(), 200, "{}", scope.label());
    assert_eq!(
        response.header_str(header),
        Some(value),
        "{}",
        scope.label()
    );

    let response = client.head(target).send().await.unwrap();
    assert_eq!(response.status(), 200, "{}", scope.label());
    assert_eq!(
        response.header_str(header),
        Some(value),
        "{}",
        scope.label()
    );

    for (label, response) in [
        (
            "automatic OPTIONS",
            client.options(target).send().await.unwrap(),
        ),
        ("404", client.get("/missing").send().await.unwrap()),
        (
            "405",
            client.request(Method::PATCH, target).send().await.unwrap(),
        ),
    ] {
        let expected = match label {
            "automatic OPTIONS" => 204,
            "404" => 404,
            "405" => 405,
            _ => unreachable!(),
        };
        assert_eq!(response.status(), expected, "{label} at {}", scope.label());
        assert_eq!(
            response.header_str(header).is_some(),
            app_scope,
            "{label} `{header}` at {}",
            scope.label()
        );
        if app_scope {
            assert_eq!(response.header_str(header), Some(value));
        }
    }
}

#[tokio::test]
async fn alt_svc_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            AltSvc::h3(443, Duration::from_secs(86400)).unwrap(),
            ok,
        );
        assert_header_scope_semantics(scope, app, "alt-svc", "h3=\":443\"; ma=86400").await;
    }
}

#[cfg(feature = "static-files")]
#[tokio::test]
async fn static_files_are_mountable_at_app_and_group_roots() {
    let base = std::env::temp_dir().join(format!(
        "keldstone-middleware-matrix-{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("index.html"), b"index").unwrap();
    std::fs::write(base.join("hello.txt"), b"hello").unwrap();

    let mut app = App::new(());
    app.serve_static("/", keldstone::StaticFiles::new(&base).unwrap())
        .unwrap();
    let client = TestClient::new(app);
    assert_eq!(
        client
            .get("/hello.txt")
            .send()
            .await
            .unwrap()
            .text()
            .unwrap(),
        "hello"
    );
    assert_eq!(
        client.get("/").send().await.unwrap().text().unwrap(),
        "index"
    );

    for (group_prefix, mount_prefix, target) in [
        ("/", "/assets", "/assets/hello.txt"),
        ("/api", "/assets", "/api/assets/hello.txt"),
    ] {
        let base = base.clone();
        let mut app = App::new(());
        app.group(group_prefix, move |group| {
            group
                .serve_static(mount_prefix, keldstone::StaticFiles::new(&base).unwrap())
                .unwrap();
            Ok(())
        })
        .unwrap();
        let response = TestClient::new(app).get(target).send().await.unwrap();
        assert_eq!(response.status(), 200, "{group_prefix}{mount_prefix}");
        assert_eq!(
            response.text().unwrap(),
            "hello",
            "{group_prefix}{mount_prefix}"
        );
    }
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(feature = "security")]
#[tokio::test]
async fn security_headers_are_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(scope, |app| app, keldstone::SecurityHeaders::new(), ok);
        assert_header_scope_semantics(scope, app, "x-content-type-options", "nosniff").await;
    }
}

#[cfg(feature = "security")]
async fn client_ip(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<keldstone::ClientIp>()
            .map(|client| client.ip().to_string())
            .unwrap_or_else(|| "none".to_owned()),
    )
}

#[cfg(feature = "security")]
#[tokio::test]
async fn trusted_proxies_are_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            keldstone::TrustedProxies::loopback(),
            client_ip,
        );
        let server = support::TestServer::start(app).await;
        let response = support::send(
            server.addr,
            "GET",
            scope.target(),
            &[("X-Forwarded-For", "203.0.113.7")],
            b"",
        )
        .await;
        assert_eq!(response.status, 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "203.0.113.7", "{}", scope.label());
        server.stop().await;
    }
}

#[cfg(feature = "cookies")]
async fn cookie_probe(ctx: Ctx<(), ()>) -> Text<String> {
    let jar = ctx
        .extensions()
        .get::<keldstone::cookies::CookieJar>()
        .expect("cookie middleware inserts CookieJar");
    let incoming = jar
        .get("incoming")
        .map(|cookie| cookie.value().to_owned())
        .unwrap_or_else(|| "none".to_owned());
    jar.add(keldstone::cookies::Cookie::new("outgoing", "1"));
    Text(incoming)
}

#[cfg(feature = "cookies")]
#[tokio::test]
async fn cookie_manager_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            keldstone::cookies::CookieManager::new(),
            cookie_probe,
        );
        let client = TestClient::new(app);
        let response = client
            .get(scope.target())
            .cookie("incoming", "yes")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "yes", "{}", scope.label());
        let set_cookie = response.header_str("set-cookie").unwrap_or_default();
        assert!(
            set_cookie.contains("outgoing=1"),
            "missing outgoing cookie at {}: {set_cookie:?}",
            scope.label()
        );

        let response = client.head(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        let set_cookie = response.header_str("set-cookie").unwrap_or_default();
        assert!(
            set_cookie.contains("outgoing=1"),
            "missing HEAD outgoing cookie at {}",
            scope.label()
        );
    }
}

#[cfg(feature = "sessions")]
fn test_sessions() -> keldstone::sessions::Sessions {
    keldstone::sessions::Sessions::new(
        keldstone::sessions::MemorySessionStore::new(),
        keldstone::sessions::Key::from(&[9u8; 64]),
    )
    .secure(false)
}

#[cfg(feature = "sessions")]
async fn session_probe(ctx: Ctx<(), ()>) -> Text<String> {
    let session = ctx
        .extensions()
        .get::<keldstone::sessions::Session>()
        .expect("sessions middleware inserts Session");
    let seen = session
        .get::<String>("seen")
        .unwrap_or_else(|| "none".to_owned());
    session.set("seen", "1").unwrap();
    Text(seen)
}

#[cfg(feature = "sessions")]
#[tokio::test]
async fn sessions_are_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(scope, |app| app, test_sessions(), session_probe);
        let client = TestClient::new(app).with_cookie_jar();
        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "none", "{}", scope.label());

        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "1", "{}", scope.label());
    }
}

#[cfg(feature = "csrf")]
async fn csrf_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<keldstone::csrf::CsrfToken>()
            .expect("csrf middleware inserts CsrfToken")
            .as_str()
            .to_owned(),
    )
}

#[cfg(feature = "csrf")]
#[tokio::test]
async fn csrf_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app.layer(test_sessions()),
            keldstone::csrf::Csrf::new(),
            csrf_probe,
        );
        let response = TestClient::new(app)
            .get(scope.target())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert!(!response.text().unwrap().is_empty(), "{}", scope.label());

        let app = scoped_post(
            scope,
            |app| app.layer(test_sessions()),
            keldstone::csrf::Csrf::new(),
            ok,
        );
        let response = TestClient::new(app)
            .post(scope.target())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403, "{}", scope.label());
    }
}

#[cfg(feature = "flash")]
async fn flash_probe(ctx: Ctx<(), ()>) -> Text<String> {
    let flash = ctx
        .extensions()
        .get::<keldstone::flash::FlashMessages>()
        .expect("flash middleware inserts FlashMessages");
    let incoming = flash.len();
    flash.push("notice").unwrap();
    Text(incoming.to_string())
}

#[cfg(feature = "flash")]
#[tokio::test]
async fn flash_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app.layer(test_sessions()),
            keldstone::flash::Flash::new(),
            flash_probe,
        );
        let client = TestClient::new(app).with_cookie_jar();
        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "0", "{}", scope.label());

        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "1", "{}", scope.label());
    }
}

#[cfg(feature = "rate-limit")]
#[tokio::test]
async fn rate_limit_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            keldstone::RateLimit::new(1, Duration::from_secs(60)),
            ok,
        );
        let client = TestClient::new(app);
        let first = client.get(scope.target()).send().await.unwrap();
        assert_eq!(first.status(), 200, "{}", scope.label());
        let second = client.get(scope.target()).send().await.unwrap();
        assert_eq!(second.status(), 429, "{}", scope.label());
    }
}

#[cfg(feature = "request-limits")]
#[tokio::test]
async fn body_limit_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_post(scope, |app| app, keldstone::BodyLimit::new(4), ok);
        let client = TestClient::new(app);
        let response = client
            .post(scope.target())
            .body("hello")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 413, "{}", scope.label());
        let response = client.post(scope.target()).body("hi").send().await.unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
    }
}

#[cfg(feature = "request-limits")]
#[tokio::test]
async fn timeout_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app,
            keldstone::Timeout::new(Duration::from_millis(10)),
            slow,
        );
        let response = TestClient::new(app)
            .get(scope.target())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 504, "{}", scope.label());
    }
}

#[cfg(feature = "request-limits")]
struct HoldState {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[cfg(feature = "request-limits")]
#[tokio::test]
async fn concurrency_limit_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let hold = Arc::new(HoldState {
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        });
        let handler = {
            let hold = Arc::clone(&hold);
            move |_ctx: Ctx<(), ()>| {
                let hold = Arc::clone(&hold);
                async move {
                    hold.entered.notify_one();
                    hold.release.notified().await;
                    Text("ok")
                }
            }
        };
        let app = scoped_get(
            scope,
            |app| app,
            keldstone::ConcurrencyLimit::new(1),
            handler,
        );
        let client = Arc::new(TestClient::new(app));
        let target = scope.target();
        let first_client = Arc::clone(&client);
        let first = tokio::spawn(async move { first_client.get(target).send().await });
        tokio::time::timeout(Duration::from_secs(2), hold.entered.notified())
            .await
            .unwrap_or_else(|_| panic!("first request did not enter at {}", scope.label()));

        let second = client.get(target).send().await.unwrap();
        assert_eq!(second.status(), 503, "{}", scope.label());

        hold.release.notify_one();
        let first = first.await.unwrap().unwrap();
        assert_eq!(first.status(), 200, "{}", scope.label());
    }
}

#[cfg(feature = "idempotency")]
#[tokio::test]
async fn idempotency_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_post(
            scope,
            |app| app,
            keldstone::Idempotency::new(keldstone::IdempotencyConfig::new()),
            ok,
        );
        let client = TestClient::new(app);
        let first = client
            .post(scope.target())
            .header("Idempotency-Key", "matrix-key")
            .body("payload")
            .send()
            .await
            .unwrap();
        assert_eq!(first.status(), 200, "{}", scope.label());
        let replay = client
            .post(scope.target())
            .header("Idempotency-Key", "matrix-key")
            .body("payload")
            .send()
            .await
            .unwrap();
        assert_eq!(replay.status(), 200, "{}", scope.label());
        assert_eq!(
            replay.header_str("idempotent-replayed"),
            Some("true"),
            "{}",
            scope.label()
        );
        let missing = client
            .post(scope.target())
            .body("payload")
            .send()
            .await
            .unwrap();
        assert_eq!(missing.status(), 400, "{}", scope.label());
    }
}

#[cfg(feature = "response-cache")]
#[tokio::test]
async fn response_cache_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let hits = Arc::new(AtomicUsize::new(0));
        let handler = {
            let hits = Arc::clone(&hits);
            move |_ctx: Ctx<(), ()>| {
                let hits = Arc::clone(&hits);
                async move { Text(hits.fetch_add(1, Ordering::SeqCst).to_string()) }
            }
        };
        let app = scoped_get(
            scope,
            |app| app,
            keldstone::ResponseCache::new(keldstone::ResponseCacheConfig::new(
                Duration::from_secs(30),
            )),
            handler,
        );
        let client = TestClient::new(app);
        let first = client.get(scope.target()).send().await.unwrap();
        assert_eq!(first.status(), 200, "{}", scope.label());
        assert_eq!(first.text().unwrap(), "0", "{}", scope.label());
        let second = client.get(scope.target()).send().await.unwrap();
        assert_eq!(second.status(), 200, "{}", scope.label());
        assert_eq!(second.text().unwrap(), "0", "{}", scope.label());
        assert_eq!(hits.load(Ordering::SeqCst), 1, "{}", scope.label());
    }
}

#[cfg(feature = "authorization")]
struct PrincipalInjector;

#[cfg(feature = "authorization")]
impl<S> Middleware<S> for PrincipalInjector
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
            if let Some(user) = user {
                ctx.extensions_mut().insert(keldstone::Principal::new(user));
            }
            next.run(ctx).await
        })
    }
}

#[cfg(feature = "authorization")]
async fn principal_probe(ctx: Ctx<(), ()>) -> Text<String> {
    Text(
        ctx.extensions()
            .get::<keldstone::Principal>()
            .map(|principal| principal.subject.clone())
            .unwrap_or_else(|| "anonymous".to_owned()),
    )
}

#[cfg(feature = "authorization")]
#[tokio::test]
async fn authorization_middleware_is_mountable_at_every_route_agnostic_scope() {
    for scope in Scope::ALL {
        let app = scoped_get(
            scope,
            |app| app.layer(PrincipalInjector),
            keldstone::Require::new(keldstone::RequireAuthenticated),
            principal_probe,
        );
        let client = TestClient::new(app);

        let response = client
            .get(scope.target())
            .header("x-test-user", "alice")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{}", scope.label());
        assert_eq!(response.text().unwrap(), "alice", "{}", scope.label());

        let response = client.get(scope.target()).send().await.unwrap();
        assert_eq!(response.status(), 401, "{}", scope.label());

        let response = client.options(scope.target()).send().await.unwrap();
        let expected = if matches!(scope, Scope::App) {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::NO_CONTENT
        };
        assert_eq!(response.status(), expected, "{}", scope.label());
    }
}

#[tokio::test]
async fn app_boundary_builtins_cover_head_options_404_and_405() {
    let mut app = App::new(())
        .with_request_id(RequestIdConfig::new())
        .with_cors(CorsConfig::new(["https://app.example"]))
        .with_compression(CompressionConfig::new().min_size(1).level(1));
    app.get("/target").input::<()>().handle(large_text).unwrap();
    let client = TestClient::new(app);

    let response = client
        .get("/target")
        .header("Origin", "https://app.example")
        .header("Accept-Encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.header_str("x-request-id").is_some());
    assert_eq!(
        response.header_str("access-control-allow-origin"),
        Some("https://app.example")
    );
    assert_eq!(response.header_str("content-encoding"), Some("gzip"));

    let response = client.head("/target").send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.header_str("x-request-id").is_some());

    let response = client
        .options("/target")
        .header("Origin", "https://app.example")
        .header("Access-Control-Request-Method", "GET")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 204);
    assert!(response.header_str("x-request-id").is_some());
    assert_eq!(
        response.header_str("access-control-allow-origin"),
        Some("https://app.example")
    );

    let response = client
        .get("/missing")
        .header("Origin", "https://app.example")
        .header("Accept-Encoding", "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
    assert!(response.header_str("x-request-id").is_some());
    assert_eq!(
        response.header_str("access-control-allow-origin"),
        Some("https://app.example")
    );
    assert!(
        response
            .header_strs("vary")
            .iter()
            .any(|value| value.contains("Accept-Encoding")),
        "404 should still participate in compression negotiation"
    );

    let response = client
        .request(Method::PATCH, "/target")
        .header("Origin", "https://app.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 405);
    assert!(response.header_str("x-request-id").is_some());
    assert_eq!(
        response.header_str("access-control-allow-origin"),
        Some("https://app.example")
    );
}

#[cfg(feature = "request-decompression")]
async fn decompressed_body_probe(ctx: keldstone::RawCtx<()>) -> Text<String> {
    Text(String::from_utf8_lossy(&ctx.request.body).into_owned())
}

#[cfg(feature = "request-decompression")]
#[tokio::test]
async fn request_decompression_is_an_app_boundary_builtin() {
    use std::io::Write;

    let mut app =
        App::new(()).with_request_decompression(keldstone::RequestDecompressionConfig::new());
    app.post("/target")
        .handle_raw(decompressed_body_probe)
        .unwrap();
    let client = TestClient::new(app);

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(b"hello decompressed").unwrap();
    let compressed = encoder.finish().unwrap();
    let response = client
        .post("/target")
        .header("content-encoding", "gzip")
        .body(compressed)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().unwrap(), "hello decompressed");

    let response = client
        .post("/target")
        .header("content-encoding", "not-a-coding")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 415);
}

#[tokio::test]
async fn handler_timeout_is_an_app_boundary_builtin() {
    let mut app = App::new(()).with_handler_timeout(Duration::from_millis(10));
    app.get("/target").input::<()>().handle(slow).unwrap();
    let response = TestClient::new(app).get("/target").send().await.unwrap();
    assert_eq!(response.status(), 504);
}

async fn cancellation_probe(ctx: Ctx<(), ()>) -> Text<&'static str> {
    if ctx
        .extensions()
        .get::<keldstone::CancellationToken>()
        .is_some()
    {
        Text("present")
    } else {
        Text("missing")
    }
}

#[tokio::test]
async fn cancellation_is_an_app_boundary_builtin() {
    let mut app = App::new(()).with_cancellation();
    app.get("/target")
        .input::<()>()
        .handle(cancellation_probe)
        .unwrap();
    let response = TestClient::new(app).get("/target").send().await.unwrap();
    assert_eq!(response.text().unwrap(), "present");

    let mut plain = App::new(());
    plain
        .get("/target")
        .input::<()>()
        .handle(cancellation_probe)
        .unwrap();
    let response = TestClient::new(plain).get("/target").send().await.unwrap();
    assert_eq!(response.text().unwrap(), "missing");

    let captured = Arc::new(Mutex::new(None::<keldstone::CancellationToken>));
    let handler = {
        let captured = Arc::clone(&captured);
        move |ctx: Ctx<(), ()>| {
            let captured = Arc::clone(&captured);
            async move {
                let token = ctx
                    .extensions()
                    .get::<keldstone::CancellationToken>()
                    .cloned()
                    .expect("cancellation token");
                *captured.lock().unwrap() = Some(token);
                tokio::time::sleep(Duration::from_millis(50)).await;
                Text("late")
            }
        }
    };
    let mut timed = App::new(())
        .with_cancellation()
        .with_handler_timeout(Duration::from_millis(10));
    timed.get("/target").input::<()>().handle(handler).unwrap();
    let response = TestClient::new(timed).get("/target").send().await.unwrap();
    assert_eq!(response.status(), 504);
    let token = captured
        .lock()
        .unwrap()
        .take()
        .expect("handler captured the token");
    assert!(token.is_cancelled());
}

#[cfg(feature = "metrics")]
#[tokio::test]
async fn metrics_is_an_app_boundary_builtin() {
    let metrics = keldstone::Metrics::new();
    let mut app = App::new(()).with_metrics(metrics.clone());
    app.get("/target").input::<()>().handle(ok).unwrap();
    let client = TestClient::new(app);
    assert_eq!(client.get("/target").send().await.unwrap().status(), 200);
    assert_eq!(client.get("/missing").send().await.unwrap().status(), 404);

    let rendered = metrics.render_prometheus();
    assert!(rendered.contains("route=\"/target\""), "{rendered}");
    assert!(rendered.contains("route=\"<not-found>\""), "{rendered}");
}

#[cfg(feature = "negotiation")]
async fn negotiation_probe(ctx: Ctx<(), ()>) -> Text<String> {
    let accepted = ctx
        .extensions()
        .get::<keldstone::Accepted>()
        .expect("content negotiation inserts Accepted");
    let available = [
        keldstone::MediaType::parse("application/json").unwrap(),
        keldstone::MediaType::parse("text/html").unwrap(),
    ];
    Text(
        accepted
            .best_of(&available)
            .map(keldstone::MediaType::as_str)
            .unwrap_or("none")
            .to_owned(),
    )
}

#[cfg(feature = "negotiation")]
#[tokio::test]
async fn content_negotiation_is_an_app_boundary_builtin() {
    let mut app = App::new(()).with_content_negotiation();
    app.get("/target")
        .input::<()>()
        .handle(negotiation_probe)
        .unwrap();
    let response = TestClient::new(app)
        .get("/target")
        .header("Accept", "text/html;q=0.9, application/json;q=0.4")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().unwrap(), "text/html");
}

#[cfg(feature = "dev-errors")]
#[tokio::test]
async fn dev_error_page_is_an_app_boundary_builtin() {
    let mut app = App::new(());
    app.get("/target").input::<()>().handle(ok).unwrap();
    let app = app.with_dev_error_page(keldstone::DevErrorPage::new().allow_remote());
    let client = TestClient::new(app);

    let response = client
        .get("/missing")
        .header("Accept", "text/html")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
    assert!(
        response
            .header_str("content-type")
            .is_some_and(|value| value.starts_with("text/html"))
    );
    assert!(
        response
            .text()
            .unwrap()
            .contains("Keldstone development diagnostic")
    );

    let response = client.get("/missing").accept_json().send().await.unwrap();
    assert_eq!(response.status(), 404);
    assert!(
        response
            .header_str("content-type")
            .is_some_and(|value| value.starts_with("application/problem+json"))
    );
}

struct EventCounter(Arc<AtomicUsize>);

impl tracing::Subscriber for EventCounter {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, _event: &tracing::Event<'_>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

#[tokio::test]
async fn tracing_is_an_app_boundary_builtin_for_every_response_surface() {
    let events = Arc::new(AtomicUsize::new(0));
    let _guard = tracing::subscriber::set_default(EventCounter(Arc::clone(&events)));
    let mut app = App::new(()).with_tracing(keldstone::TracingConfig::new());
    app.get("/target").input::<()>().handle(ok).unwrap();
    let client = TestClient::new(app);

    assert_eq!(client.get("/target").send().await.unwrap().status(), 200);
    assert_eq!(client.head("/target").send().await.unwrap().status(), 200);
    assert_eq!(
        client.options("/target").send().await.unwrap().status(),
        204
    );
    assert_eq!(client.get("/missing").send().await.unwrap().status(), 404);
    assert_eq!(
        client
            .request(Method::PATCH, "/target")
            .send()
            .await
            .unwrap()
            .status(),
        405
    );
    assert_eq!(events.load(Ordering::SeqCst), 5);
}
