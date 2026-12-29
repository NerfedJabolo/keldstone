# 0053. Wave-one observability, derive, tenancy, clock, and runtime foundations

- Status: Accepted
- Date: 2026-12-28

## Decisions

- Add `rustify-trace` as a small W3C Trace Context leaf crate. Core request
  dispatch extracts `traceparent`/`tracestate` under the `otel` feature and
  parents `rustify.request`; `rustify-http-client` and `rustify-notify` inject
  current trace context when their `otel` features are enabled; `rustify-jobs`
  persists optional trace fields and restores the parent on the worker span.
  Telemetry initializes the W3C propagator.
- Allow generic `#[derive(Input)]` types with generated field trait bounds and
  a container-level `#[input(crate = "...")]` facade override.
- Keep offset pagination and add `CursorParams`, `Cursor`, `CursorPage`, and
  serializable/JsonSchema `Page<T>` in `rustify-sqlx`. Cursor SQL remains
  application-owned.
- Add built-in header, path, host-subdomain, and principal-claim tenant
  resolvers. Add a Postgres-only transaction helper using parameterized
  `set_config('app.tenant_id', $1, true)` for RLS.
- Add `rustify-clock` with `Clock`, `SystemClock`, and `ManualClock`; wire
  API-key expiry/throttling and webhook timestamp/replay windows first.
- Add `rustify-stack::AppRuntime` to sequence HTTP drain, worker drain, lifecycle
  stop, and telemetry flush. `TelemetryGuard::shutdown` makes the flush stage
  explicit.

## Boundaries

Auth-session/rate-limit/jobs clock integration, compile-fail trybuild coverage,
and later waves remain follow-ups. Trace
propagation is propagation of context, not a replacement for an OTel collector.
