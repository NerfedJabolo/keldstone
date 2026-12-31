# Recipes and playbooks

These are end-to-end wiring recipes for the most common production shapes.
Each recipe points at the official capability instead of asking you to invent
auth, job, cache, webhook, flag, translation, or observability plumbing.

- Capability map: [batteries](batteries.md)
- Choose the right crate: [which crate do I use?](which-crate.md)
- Middleware placement and ordering: [middleware ordering and placement](middleware-ordering.md)
- Exhaustive wiring guide: [integrations](integrations.md)
- Core framework guide: [framework](framework.md)
- Compatibility and feature matrix: [compatibility](compatibility.md)
- Security and operations checklist: [security](security.md)
- Provider and backend recipes: [providers](providers.md)
- Billing and subscription entitlements: [billing](billing.md)
- Compile-tested/runnable examples: [keldstone-docs-examples](../crates/keldstone-docs-examples/README.md)

Most recipes have an offline, compile-tested counterpart in
`keldstone-docs-examples`. Run
`cargo run -p keldstone-docs-examples --example gallery` to execute the gallery,
or pass a command such as `jobs`, `webhooks`, `cache-lease`, `flags-i18n`,
`adapters`, `billing`, or `client` to isolate a recipe. The example README
maps each gallery command to its guide and states what the test exercises.

## Multi-tenant SaaS

**Use:** `keldstone-auth-session`, `keldstone-auth-sqlx`, `keldstone-orgs`,
`keldstone-audit`, `keldstone-tenancy`, and `keldstone-sqlx`'s `tenancy` feature.

1. Set up the auth stores with `setup_sqlite` (or Postgres/MySQL) and mount
   `AuthRouter`.
2. Set up the organization store and mount `OrgRouter` under the same auth
   routes.
3. Install `OrganizationContextLayer::header` or `::active`.
4. Add `OrgRoleGuard::member/admin/owner()` to organization-scoped routes.
5. For Postgres RLS, start a transaction with
   `keldstone_sqlx::begin_tenant_transaction(&pool, &tenant)` from an explicit
   policy; the framework does not silently set database claims.

```rust
let auth = AuthService::new(store)
    .with_audit(audit.clone())
    .with_login_throttle(
        MemoryLoginLockoutStore::new(),
        LoginThrottleConfig::new(5, Duration::from_secs(900), Duration::from_secs(900)),
    );
AuthRouter::new(Arc::new(auth)).mount(&mut app)?;

let orgs = Arc::new(
    OrgService::new(org_store)
        .with_audit(audit)
        .with_invitation_ttl(Duration::from_secs(7 * 24 * 3600)),
);
OrgRouter::new(Arc::clone(&orgs)).mount(&mut app)?;
app.layer(OrganizationContextLayer::header(
    Arc::clone(&orgs),
    "x-organization-id",
));

app.post("/billing/charge")
    .guard(OrgRoleGuard::admin())
    .handle(charge)?;
```

Invitation tokens are returned once, stored as hashes, expire, and are
single-use. Organization ids from browsers are candidates only; membership and
role are checked by the service/guard.

## Durable work, outbox, and customer webhooks

**Use:** `keldstone-jobs` (`sqlite|postgres|mysql|redis`, `outbox`, `cron`,
`maintenance`) and `keldstone-webhooks` (`sqlite|postgres|mysql`).

1. Set up the jobs schema/store and create one `JobClient`.
2. Keep the business write and outbox enqueue in one SQL transaction.
3. Register typed outbox handlers with `OutboxRegistry::register` and mount
   them on a worker.
4. Create a `WebhookDispatcher` with the same `JobClient`; register its worker
   and spawn it with the shutdown signal.
5. Enqueue domain events through `dispatcher.dispatch`; the dispatcher persists
   delivery records and signs each attempt.
6. Enable webhook retention explicitly with `purge_deliveries` or
   `purge_deliveries_with_defaults`, or register it on a jobs `Maintenance`
   runner (the `keldstone-stack` `housekeeping` bundle wires the common cleanup
   handles with explicit retention choices). Register
   `Housekeeping::webhooks_reconcile(dispatcher)` there if you also want the
   bounded crash-window reconciliation sweep scheduled. Nothing is purged
   automatically.

```rust
let jobs = JobClient::sqlite(pool.clone());
let outbox = OutboxRegistry::new()
    .register("invoice.paid", |_ctx, event: InvoicePaid| async move {
        // Send the customer notification or update projections here.
        let _ = event;
        Ok(())
    })?;
let worker = outbox.mount(Worker::new(jobs.clone(), state));

let dispatcher = WebhookDispatcher::new(
    SqlxWebhookStore::new(pool.clone()),
    jobs.clone(),
    WebhookConfig::default(),
)?;
let webhook_worker = dispatcher.worker(());

let endpoint = dispatcher
    .create_endpoint(NewWebhookEndpoint::new(
        "owner_1",
        "https://customer.example/hooks",
        ["invoice.paid", "invoice.failed"],
    ))
    .await?;
let raw_secret = endpoint.secret.secret.clone(); // return once; never log

let mut tx = pool.begin().await?;
sqlx::query("INSERT INTO invoices (id, total) VALUES (?, ?)")
    .bind(42)
    .bind(100)
    .execute(&mut *tx)
    .await?;
keldstone_jobs::enqueue_sqlite_transaction(
    &mut tx,
    "invoice.paid",
    &InvoicePaid { id: 42 },
    JobOptions::default(),
).await?;
tx.commit().await?;

dispatcher
    .dispatch(WebhookEvent::new(
        "owner_1",
        "invoice.paid",
        serde_json::json!({ "id": 42 }),
    ))
    .await?;
```

Jobs and webhook deliveries are at-least-once: make handlers idempotent and
never assume exactly-once. Endpoint secret rotation can dual-sign with the
previous key; keep both verification keys during the grace window. The default
webhook URL policy blocks private/loopback destinations; explicitly allow
trusted local hosts only for development. Public non-loopback webhook
destinations must use HTTPS (loopback HTTP is allowed by the scheme rule but
still needs the URL policy), and plaintext public HTTP requires the explicit
`WebhookDispatcher::allow_insecure_http` opt-in. Deliveries never follow redirects.

## Transactional mail and notifications

**Use:** `keldstone-mail` and `keldstone-notify`.

1. Configure `Mailer` with capture, SMTP, or HTTP transport.
2. Call `register_notification_worker` to attach queued notification delivery.
3. Enqueue with `Notifier::notify_later`; do not block request handlers on SMTP.
4. Use `MailActivity` for bounded operational summaries, not message bodies.
5. Use `keldstone-auth-session`'s `with_i18n` for localized auth email copy.

```rust
let mailer = Mailer::new(SmtpTransport::new(config)?)
    .with_default_from("no-reply@example.com")
    .with_activity(activity.clone());
let notifier = Notifier::new().with_mailer(mailer);
let worker = register_notification_worker(
    Worker::new(jobs.clone(), ()),
    notifier.clone(),
).queues(["notifications"]);

notifier
    .notify_later(&jobs, Notification::new("Invoice paid", payload).to("user@example.com"))
    .await?;
```

For per-customer webhooks use `keldstone-webhooks`, not ad-hoc `Notifier` code;
for inbound provider callbacks use `keldstone-webhook`.

## Cache, singleflight, and leases

**Use:** `keldstone-cache` (`redis`) and `keldstone-lease` (`postgres`, `redis`).

1. Use `Cache::get_or_load` when concurrent requests should coalesce behind one
   loader. `get_or_load_swr` returns stale immediately and refreshes once.
2. Tag writes with `SetOptions` and invalidate by tag/prefix rather than
   scanning keys.
3. Use `LeaseManager` for single-writer coordination; pass
   `lease.fencing_token()` to every downstream write and reject older tokens.
4. Renew only the current owner; release on completion; crash recovery relies
   on expiry.
5. For cache fills shared across instances on standalone Redis, use
   `Cache::get_or_load_distributed` with `RedisSingleflight`; publication is
   fenced by a lease token, but this is not a general lock and does not fence
   cache invalidation.

```rust
let cache = Cache::<String>::memory_with(
    CacheConfig::new(Duration::from_secs(60))
        .stale_while_revalidate(Duration::from_secs(300))
        .max_inflight_loaders(64),
);
let value = cache
    .get_or_load_swr("invoice:42", &["invoices:42"], || async {
        load_invoice(42).await
    })
    .await?;

let leases = LeaseManager::redis(redis_url).await?;
let Some(mut lease) = leases.try_acquire("invoice-runner", Duration::from_secs(30)).await? else {
    return Ok(());
};
let fence = lease.fencing_token();
run_exclusive_work(fence).await?;
lease.renew(Duration::from_secs(30)).await?;
lease.release().await?;
```

Cache singleflight is process-local by default; the opt-in Redis coordinator
adds cross-instance cache-fill singleflight on a standalone Redis deployment
with the same database and prefix for the cache and coordinator. It requires a
durable fence counter, has a failure window after the guarded cache write, and
does not fence invalidations. `Lease::is_current` is an advisory ownership
check; lease fencing only protects resources that enforce fencing tokens.

## Runtime flags and localization

**Use:** `keldstone-flags`, `keldstone-i18n`, and optional auth/template i18n
features.

1. Build `FlagStore` from validated JSON/rules and share `FlagHandle`.
2. Evaluate with `EvaluationContext` containing subject/tenant; deny beats
   allow, then rollout, then default.
3. On reload failure, keep serving the last-known-good rules and inspect
   `last_error`.
4. Install `LocaleMiddleware` and load catalogs from JSON/TOML.
5. Pass the catalog to `AuthService::with_i18n` and use `TemplateMessages` for
   server-rendered copy.

```rust
let flags = FlagStore::from_json(flag_json)?;
let handle = flags.handle();
let context = EvaluationContext::new()
    .with_subject(&user.id)
    .with_tenant(&org.id);
let enabled = handle.evaluate("new-billing", &context);

let catalog = Arc::new(Catalog::from_json(catalog_json)?);
let service = AuthService::new(store).with_i18n(Arc::clone(&catalog));
let app = App::new(state).layer(LocaleMiddleware::from_catalog(&catalog));
```

Runtime flags are in-process; there is no hosted control plane. Localization is
negotiation + catalogs + named interpolation, not an ICU plural/date engine.

## Observability and ordered shutdown

**Use:** `keldstone-telemetry`, core `metrics`/`health`/`otel`, `keldstone-stack`.

1. Initialize `Telemetry::builder(...)` and keep the guard alive.
2. Attach it to `AppRuntime` with workers and lifecycle hooks.
3. `AppRuntime::serve_until` drains HTTP, then workers, then lifecycle stop,
   then flushes telemetry.
4. Use W3C trace context across HTTP, jobs, notifications, and outbound calls;
   jobs persist trace fields.

```rust
let guard = Telemetry::builder("orders").init()?;
let runtime = AppRuntime::new(server, server_handle)
    .with_worker(worker_handle)
    .with_lifecycle(lifecycle)
    .with_telemetry(guard);
runtime.serve_until(shutdown_signal()).await?;
```

## Transports and adapters

Choose the adapter instead of writing a custom runtime:

- **UDS / systemd:** `uds` and `systemd` features; `App::bind_uds_with` and
  `App::bind_systemd`. HTTP/3 activation is unsupported; existing socket paths
  are not silently removed.
- **In-process / Lambda:** `in-process` feature for buffered pipeline
  invocation; `keldstone-lambda` maps API Gateway HTTP API v2/REST proxy v1
  events. Both are buffered, not TCP/HTTP servers.
- **Tower:** `keldstone-tower` bridges buffered Tower services and Keldstone raw
  routes, or exposes an `App` as a Tower service. Streaming/WebSockets/gRPC are
  not bridged.

## Contracts and generated clients

**Use:** `keldstone` OpenAPI/manifest export, `keldstone-cli`, and
`keldstone-client-gen`.

1. Declare `operation_id`, responses/errors, deprecations, and security
   metadata on routes.
2. Export with `keldstone routes --catalog` and `keldstone openapi --out openapi.json`.
3. Generate TypeScript with `keldstone client --manifest-v6 --check client.ts`.
4. Generate Rust with `cargo run -p keldstone-client-gen -- --input openapi.json --output-path src/api_client.rs --check`.
5. Keep the generated output in CI; both generators are deterministic drift
   checks.

The Rust generator supports buffered JSON operations, path/query/header
parameters, declared errors, base URL/auth helpers, and `--check`. TypeScript
clients remain the path for streaming and WebSocket methods.

## Deterministic tests

**Use:** `testing`/`in-process`, `keldstone-testkit`, and `keldstone-clock`.

1. Use `app.test_client()` for route tests and `InProcessClient` where the app
   is production code.
2. Use `TestServer` only when the listener/socket is part of the contract;
   `connect_ws` (`testing` + `websocket`) and `connect_sse` (`testing`) drive
   real WebSocket and SSE routes without extra test dependencies or hand-built
   upgrade/framing headers.
3. Inject `ManualClock` into auth/cache/memory leases/jobs/webhooks/rate limits.
   Core sessions, idempotency, response caching, the jobs scheduler, signed
   storage URL handlers, and the in-process test client also accept clocks.
4. Use `TestClient::with_cookie_jar` when the flow depends on cookies; it is
   an explicitly bounded browser subset.
5. Use `MockUpstream` for outbound HTTP and env-gated database/Redis tests.
6. Assert idempotency for jobs/webhooks and migration checksum/missing-version
   failures for SQLx.
