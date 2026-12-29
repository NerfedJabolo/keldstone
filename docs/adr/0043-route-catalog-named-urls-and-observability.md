# ADR 0043: Route catalog, named-route URLs, and observability ergonomics

- Status: Accepted
- Scope: Core introspection and developer/operations conveniences

## Decisions

1. `App::route_catalog()` exposes every registered route, including typed, raw,
   and WebSocket routes, in deterministic path/method/kind order. Each entry
   carries method, path, name, optional operation id, summary, description,
   tags, route kind, request-streaming state, and per-route contract metadata.
2. Contract lowering is performed per route. One unsupported schema produces a
   `contract_error` on that entry instead of failing the entire catalog. Full
   manifest exports retain their existing fail-fast behavior and duplicate
   operation-id validation.
3. The catalog does not include request values, environment values,
   credentials, handler internals, or guard/middleware chains. Guard and
   middleware names require new naming metadata and remain out of scope.
4. `RoutePattern::render` and `App::url_for` provide named-route path
   generation. Path values are percent-encoded, catch-all values preserve `/`
   with each segment encoded, duplicate route names with distinct templates
   are reported as ambiguous, and query strings remain caller-owned.
5. Metrics gain an `App::serve_metrics(path, metrics)` convenience helper.
   Tracing completion events and spans include the matched route template in a
   `route` field alongside the raw `path`; no request body or header values are
   added.

## Consequences

- The developer panel ([ADR 0047](0047-developer-panel.md)) consumes the
  catalog without depending on private contract internals.
- Existing `route_metadata()` order and fields remain available; callers can
  use `kind()`, `operation_id()`, and `request_streaming()` for new metadata.
- Route names are not required to be globally unique for registration
  compatibility; `url_for` reports ambiguity instead.
