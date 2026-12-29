# ADR 0016: Wave 3 API export, OpenAPI, and observability

- Status: Accepted
- Date: 2026-12-26
- Scope: Post-M6 Wave 3
- Related: [ADR 0015](0015-wave2-production-web-essentials.md)

## Context

Wave 1 fixed routing, inputs, and contract metadata. Wave 2 added production
web batteries. Wave 3 must expose the existing contract model to API tooling
without forking it, add richer client metadata, and make metrics and health
handlers available without putting work on the default request path.

## Decisions

### Optional features

Wave 3 adds independent opt-in features:

- `openapi` — OpenAPI 3.1 export and self-contained docs handlers;
- `metrics` — route-template Prometheus metrics;
- `health` — liveness/readiness handlers;
- `otel` — implies `metrics`, adds `opentelemetry 0.31`.

The default graph and default request path are unchanged. Existing generated
clients continue to consume manifest version 1.

### Route metadata and constraint metadata

Typed routes can declare `.summary(...)`, `.description(...)`, `.tag(...)`,
and `.tags(...)`. The metadata is available on `RouteMetadata` and is included
in manifest v2 and OpenAPI operations.

The input trait now exposes scalar constraint metadata for path, query, header,
and cookie fields, alongside the Wave 1 header/cookie contracts. This makes
the same compile-time constraints available without re-parsing attributes at
export time.

### Manifest v2

`App::contract_manifest_v2()` and `contract_manifest_v2_json()` export version
2 with:

- route summary, description, and tags;
- path, query, header, and cookie fields;
- per-field constraints (`minimum`, `maximum`, `min_length`, `max_length`,
  `pattern`, `format`, `in`).

Version 1 remains `contract_manifest()`. It remains the format consumed by
the current TypeScript and Node client packages. Manifest v2 is additive
metadata for newer consumers and does not silently change generated client
behavior.

### OpenAPI 3.1 export

`App::openapi()` and `App::openapi_with(OpenApiInfo)` build an OpenAPI 3.1
document from the same schema-bearing route contracts:

- path, query, header, and cookie parameters, with required flags and
  constraint keywords;
- JSON request bodies and declared success response schemas;
- 400 and default Problem Details responses;
- operation ids, summaries, descriptions, and tags;
- schema `$defs` hoisted into `components.schemas` with rewritten references.

Route contracts with raw/text responses, raw routes, and HEAD/OPTIONS routes
are not part of the generated document. The document is generated once and
cached in `OpenApi`; `OpenApi` and `OpenApiDocs` implement `RawHandler` so an
application can register the JSON and docs routes explicitly.

`OpenApiDocs` serves a self-contained HTML viewer with no external assets. It
fetches the configured OpenAPI URL and renders operations, parameters, tags,
and responses using DOM text nodes. It is intentionally a compact viewer, not
a full Swagger UI/Redoc replacement. Because the viewer uses inline script and
`fetch`, an application using the default `SecurityHeaders` CSP must adjust
that policy for the docs route or serve the docs separately.

### Metrics

`Metrics` is an in-process registry with the standard Prometheus text
exporter. When enabled through `App::with_metrics`, the app records method,
route template, status, and latency:

- route labels use registered templates, never raw paths;
- unmatched paths, automatic OPTIONS, and 405s use explicit low-cardinality
  labels (`<not-found>`, `<auto-options>`, `<method-not-allowed>`, and
  related target/path errors);
- status counters and fixed-bucket latency histograms are exported from
  `Metrics::render_prometheus()` / the `RawHandler` implementation;
- route-key lookup avoids per-request path-string allocation when the route is
  already known;
- work is compiled out except for the disabled `Option` check when metrics
  are not enabled.

The exporter records route templates by re-matching the request after the
pipeline; this extra lookup is only performed when metrics are enabled.

### OpenTelemetry bridge

The `otel` feature implies `metrics`. `Metrics::new()` obtains a meter from
the OpenTelemetry global meter provider and creates:

- `http.server.request.count` (`u64` counter);
- `http.server.request.duration` (`f64` histogram, seconds).

Attributes are `http.request.method`, `http.route`, and
`http.response.status_code`. Keldstone does not add an SDK or exporter; the
application initializes its own global meter provider before constructing
metrics.

### Health and readiness

`Health` holds named synchronous readiness checks. A panic in a check is
treated as false. Readiness returns:

- `200 {"status":"ok","checks":{...}}` when all checks pass;
- `503 {"status":"unavailable","checks":{...}}` otherwise.

`Liveness` returns `200 {"status":"ok"}` without running readiness checks.
Both set `Cache-Control: no-store`. `App::serve_liveness` and
`App::serve_readiness` register GET handlers. Readiness checks are synchronous
by design in this wave; callers can read atomics or precomputed state.

## Consequences

- API metadata is generated from the runtime contract model, not a second
  annotation system.
- Manifest v1 and generated TypeScript/Node behavior remain stable; v2 is
  available for a future coordinated client release.
- OpenAPI deliberately excludes raw/text-response routes and does not infer
  security schemes from Wave 2 auth extractors.
- Metrics are in-process and route-template based; the registry is not a
  multi-process aggregation store. OTel export requires an application meter
  provider.
- Health checks are synchronous. SSE replay, WebSockets, streaming bodies,
  and the batteries/CLI wave remain later work.
- No performance-parity claim is made for the new opt-in paths.
