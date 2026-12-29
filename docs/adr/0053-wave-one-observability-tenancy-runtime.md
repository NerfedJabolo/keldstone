# 0053. Wave-one observability, derive, tenancy, clock, and runtime foundations

- Status: Accepted
- Date: 2026-12-28

## Decisions

- Add `keldstone-trace` as a small W3C Trace Context leaf crate. Core request
  dispatch extracts `traceparent`/`tracestate` under the `otel` feature and
  parents `keldstone.request`; `keldstone-http-client` and `keldstone-notify` inject
  current trace context when their `otel` features are enabled; `keldstone-jobs`
  persists optional trace fields and restores the parent on the worker span.
  Telemetry initializes the W3C propagator.
- Allow generic `#[derive(Input)]` types with generated field trait bounds and
  a container-level `#[input(crate = "...")]` facade override.
- Keep offset pagination and add `CursorParams`, `Cursor`, `CursorPage`, and
  serializable/JsonSchema `Page<T>` in `keldstone-sqlx`. Cursor SQL remains
  application-owned.
- Add built-in header, path, host-subdomain, and principal-claim tenant
  resolvers. Add a Postgres-only transaction helper using parameterized
  `set_config('app.tenant_id', $1, true)` for RLS.
- Add `keldstone-clock` with `Clock`, `SystemClock`, and `ManualClock`; wire
  API-key expiry/throttling and webhook timestamp/replay windows first.
- Add `keldstone-stack::AppRuntime` to sequence HTTP drain, worker drain, lifecycle
  stop, and telemetry flush. `TelemetryGuard::shutdown` makes the flush stage
  explicit.

## Boundaries

Auth-session/rate-limit/jobs clock integration, compile-fail trybuild coverage,
and later waves remain follow-ups. Trace
propagation is propagation of context, not a replacement for an OTel collector.
