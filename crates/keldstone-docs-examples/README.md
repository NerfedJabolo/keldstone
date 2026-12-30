# keldstone-docs-examples

Compile-tested, offline-runnable examples backing the Keldstone documentation
and recipes. The crate is `publish = false`; it fixes the companion-crate
features that the documentation examples need (sessions, CSRF, static files,
SQLite, capture mail, outbox, runtime shutdown, and so on) so a single
`cargo test -p keldstone-docs-examples` exercises the documented paths.

The library modules in `src/` contain the app builders and demo functions. The
integration tests drive them with `TestClient`, `TestServer`, SQLite,
capture transports, and loopback mock upstreams; no external service, internet
access, or environment variable is required.

## Run the gallery

```sh
# Every offline demo; exits after running them all.
cargo run -p keldstone-docs-examples --example gallery

# One capability path.
cargo run -p keldstone-docs-examples --example gallery -- cache-lease
cargo run -p keldstone-docs-examples --example gallery -- --help
```

Runnable server examples:

```sh
cargo run -p keldstone-docs-examples --example core_server
cargo run -p keldstone-docs-examples --example auth_org_server

# Initialize telemetry, drain a worker/server, and stop lifecycle hooks.
cargo run -p keldstone-docs-examples --example observability_shutdown
```

`core_server` and `auth_org_server` listen on `127.0.0.1:8080` by default; set
`KELDSTONE_ADDR` to override the address and stop them with Ctrl-C.

## Documentation index

Each gallery command maps to the docs page or companion README it backs:

| Gallery command / example | Backing documentation | What the example exercises |
| --- | --- | --- |
| `gallery -- http`; `--example core_server` | [framework.md: Quick start, Web batteries, Static files, Cookies and sessions](../../docs/framework.md#quick-start); [cookbook.md: Sessions, CSRF, and auth](../../docs/cookbook.md#sessions-csrf-and-auth) | Typed `GET /api/users/{id}`, session login/regenerate/me, CSRF form token plus body-preserving echo, and static files. |
| `gallery -- auth`; `--example auth_org_server` | [framework.md: Web batteries](../../docs/framework.md#web-batteries); [integrations.md: Session accounts and email flows](../../docs/integrations.md#session-accounts-and-email-flows); [keldstone-auth-session README](../keldstone-auth-session/README.md#account-lockout) | `AuthRouter`, localized capture email (`keldstone-i18n`), login lockout with 429/`Retry-After`, and step-up-protected route. |
| `gallery -- orgs`; `--example auth_org_server` | [recipes.md: Multi-tenant SaaS](../../docs/recipes.md#multi-tenant-saas); [keldstone-orgs README](../keldstone-orgs/README.md#roles-and-authorization) | `OrgRouter`, invitation accept, `OrganizationContextLayer::header`/`::active`, and `OrgRoleGuard` admin/owner checks. |
| `gallery -- jobs` | [integrations.md: Background jobs and scheduling](../../docs/integrations.md#background-jobs-and-scheduling); [integrations.md: Lifecycle and outbox](../../docs/integrations.md#lifecycle-and-outbox); [recipes.md: Durable work, outbox, and customer webhooks](../../docs/recipes.md#durable-work-outbox-and-customer-webhooks); [cookbook.md: Background jobs and mail](../../docs/cookbook.md#background-jobs-and-mail) | Memory job enqueue/handler/complete; SQLite `OutboxRegistry` commit and rollback behavior. |
| `gallery -- mail` | [integrations.md: Mail and notifications](../../docs/integrations.md#mail-and-notifications); [recipes.md: Transactional mail and notifications](../../docs/recipes.md#transactional-mail-and-notifications) | Capture transport `send_now`, queued `send_later` + mail worker, `Notifier::notify_later` fan-out, and metadata-only `MailActivity`. |
| `gallery -- webhooks` | [integrations.md: B2B authentication and reliable webhooks](../../docs/integrations.md#b2b-authentication-and-reliable-webhooks); [recipes.md: Durable work, outbox, and customer webhooks](../../docs/recipes.md#durable-work-outbox-and-customer-webhooks); [keldstone-webhook README](../keldstone-webhook/README.md); [keldstone-webhooks README](../keldstone-webhooks/README.md) | Inbound timestamp/signature verification, replay rejection, and timestamp tolerance; outbound endpoint creation, timestamped signing, job-backed delivery to a loopback `MockUpstream`, and signature verification with `verify_timestamped_signature`. |
| `gallery -- billing` | [billing.md: Billing and subscription entitlements](../../docs/billing.md) | Stripe-style exact-body signature verification, a durable provider event id, transactional outbox enqueue, idempotent entitlement upsert, and duplicate-delivery suppression. |
| `gallery -- sqlx` | [integrations.md: Database migrations and SeaORM](../../docs/integrations.md#database-migrations-and-seaorm); [cookbook.md: SQLx](../../docs/cookbook.md#sqlx) | Reversible SQLite migrations (`status`, `run`, `verify`, `rollback`) and `CursorParams`/`CursorPage` keyset pagination with invalid-cursor handling. |
| `gallery -- cache-lease` | [recipes.md: Cache, singleflight, and leases](../../docs/recipes.md#cache-singleflight-and-leases); [keldstone-cache README](../keldstone-cache/README.md); [keldstone-lease README](../keldstone-lease/README.md) | `ManualClock`-driven cache TTL/stale load, tag and prefix invalidation, lease contention, expiry, stale renewal rejection, and fencing-token advance. |
| `gallery -- flags-i18n` | [recipes.md: Runtime flags and localization](../../docs/recipes.md#runtime-flags-and-localization); [keldstone-flags README](../keldstone-flags/README.md); [keldstone-i18n README](../keldstone-i18n/README.md) | `FlagStore` allow/deny evaluation and last-known-good behavior after a rejected reload; JSON catalog, `I18nMiddleware`, `Accept-Language`, and `ProblemDetailsI18n`. |
| `gallery -- observability` | [framework.md: Observability and health](../../docs/framework.md#observability-and-health); [recipes.md: Observability and ordered shutdown](../../docs/recipes.md#observability-and-ordered-shutdown); [cookbook.md: Metrics and health](../../docs/cookbook.md#metrics-and-health) | Route-template Prometheus metrics, liveness/readiness, worker draining, lifecycle stop, and ordered `AppRuntime::serve_until`. |
| `--example observability_shutdown` | [integrations.md: Tracing and OpenTelemetry](../../docs/integrations.md#tracing-and-opentelemetry); [keldstone-telemetry README](../keldstone-telemetry/README.md) | Initializes `keldstone-telemetry` and passes its guard into the ordered shutdown runtime. |
| `gallery -- adapters` | [recipes.md: Transports and adapters](../../docs/recipes.md#transports-and-adapters); [integrations.md: Wave-four operations adapters](../../docs/integrations.md#wave-four-operations-adapters); [framework.md: Typed WebSocket routes](../../docs/framework.md#typed-websocket-routes); [keldstone-tower README](../keldstone-tower/README.md); [keldstone-lambda README](../keldstone-lambda/README.md) | Production `InProcessClient`; temporary-path UDS server and raw request; Tower forward route and reverse `KeldstoneService`; Lambda HTTP API v2 and REST v1 events; MessagePack binary WebSocket route compilation and manifest v5 codec metadata. |
| `gallery -- client`; `--example client_workflow` | [client.md: Rust-native client generator](../../docs/client.md#rust-native-client-generator); [recipes.md: Contracts and generated clients](../../docs/recipes.md#contracts-and-generated-clients); [keldstone-client-gen README](../keldstone-client-gen/README.md) | Manifest v6 export/drift check, generated client source, compiled generated module, and a generated-client round trip (success and declared 404/400 errors) against the sample server. |

## Client generator workflow

The checked-in `contracts/items-manifest-v6.json` is generated from the sample
app, and `build.rs` feeds it to `keldstone-client-gen` so the generated client
module is compiled as part of this crate. Keep the fixture in sync after route
changes:

```sh
# Regenerate the checked-in manifest from the sample application.
cargo run -p keldstone-docs-examples --example client_workflow -- --write

# CI drift check (also exercised by the integration test).
cargo run -p keldstone-docs-examples --example client_workflow -- --check

# Write generated client source somewhere for inspection.
cargo run -p keldstone-docs-examples --example client_workflow -- \
  --output target/items-client.rs

# Equivalent CLI invocation for an application's exported manifest.
cargo run -p keldstone-client-gen -- \
  --input crates/keldstone-docs-examples/contracts/items-manifest-v6.json \
  --output-path target/items-client.rs

# Check the generated file for drift without rewriting it.
cargo run -p keldstone-client-gen -- \
  --input crates/keldstone-docs-examples/contracts/items-manifest-v6.json \
  --output-path target/items-client.rs --check
```

The generated module is exported as `keldstone_docs_examples::generated_client`.
The runtime round trip starts a local `TestServer`, so it needs no outbound
network, but it does bind a loopback socket like the other server-based demos.

## Contract-safety snapshots

The `contract_safety` test target audits every public `*Router` type, verifies
manifest v2-v6, OpenAPI, AsyncAPI, Rust/Python client generation, and a combined
app that mounts every representative router whose contracts can be exported. It
keeps two reviewed snapshots in sync:

- `tests/contract_safety/route-inventory.txt` by rerunning
  `cargo test -p keldstone-docs-examples --test contract_safety -- --ignored regenerate_route_inventory`.
- `tests/contract_safety/typescript-fixtures.json` by rerunning
  `cargo test -p keldstone-docs-examples --test contract_safety -- --ignored regenerate_typescript_fixtures`.
  The TypeScript client package consumes this snapshot in
  `packages/client/tests/contract_safety.test.mjs`; the Rust target itself
  never requires Node.

Passkey is excluded from the combined app because its recorded contract errors
make every manifest version fail; the registry records that reason and the
TypeScript snapshot records the missing manifest.

## CI command list

No feature flags are required; the examples' companion features are declared on
the dependencies in this crate's manifest.

```sh
cargo fmt -p keldstone-docs-examples -- --check
cargo test -p keldstone-docs-examples
cargo clippy -p keldstone-docs-examples --all-targets --no-deps -- -D warnings
cargo run -q -p keldstone-docs-examples --example gallery
cargo check -p keldstone-docs-examples --examples
RUSTDOCFLAGS="-D warnings" cargo doc -p keldstone-docs-examples --no-deps
```

`cargo test` is the primary gate: it runs the library integration tests, the
separate telemetry-shutdown test binary, and the generated-client round trip.
The gallery command is a fast smoke test for the same code paths.

`tests/clock_epochs.rs` is a dedicated epoch matrix: it runs the same
`ManualClock` scenarios at 2020-01-01 and 2040-01-01 for sessions and the SQLx
session store, idempotency and the SQLx idempotency store, signed storage
download/upload handlers, cache TTL/stale windows, response caching, SQLite job
delay/rate timing, fenced leases, inbound webhook verification, and the webhook
dispatcher. A surface that silently reads the host clock fails at one of the
two epochs; the scenarios never sleep on wall time.

## Coverage and limitations

- The examples deliberately use offline substitutes: in-memory jobs, SQLite
  for SQLx/outbox, `MemoryTransport` for mail, capture/cookie sessions, a
  `ManualClock`, and `MockUpstream` or a loopback receiver for HTTP/webhooks.
- PostgreSQL/MySQL/Redis backends, SMTP/HTTP mail providers, OAuth/OIDC
  providers, passkeys, ACME, and real customer endpoints are not exercised.
  Their companion READMEs cover the env-gated integration tests.
- The outbound webhook demo explicitly allows `127.0.0.1` only to reach its
  loopback mock receiver; the default SSRF policy still blocks private and
  loopback destinations.
- The binary WebSocket route is compile-tested and its manifest v5 codec metadata
  is verified. The gallery does not add a WebSocket client, browser WebAuthn, or
  HTTP/2/HTTP/3 transport coverage.
- UDS coverage is Unix-only. `gallery -- adapters` skips the UDS sub-check on
  non-Unix targets; the UDS code path is compiled only on Unix.
- Telemetry is initialized with the default `fmt` subscriber. OTLP exporters,
  provider lifecycles, and external collectors are left to applications.
- Secrets, keys, and demo tokens in this crate are fixtures only. Examples do
  not log raw mail bodies, session cookies, webhook secrets, or invitation
  tokens.
