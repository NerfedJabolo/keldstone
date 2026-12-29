# ADR 0027: Request-limit middleware

- Status: Accepted
- Date: 2026-12-26
- Scope: Concurrency, timeout, and body-size request limits
- Related: [ADR 0026](0026-static-file-rfc-completeness.md)

## Context

Keldstone had a global handler budget per app, server-level body limits, and
cooperative cancellation, but no reusable concurrency limiter, route-level
timeout wrapper, or middleware-level body-size check. Applications needed to
compose these from external middleware or duplicate Problem Details responses.
The engine also pre-buffers request bodies for typed routes, which constrains
where a body limit can meaningfully run.

## Decisions

- Add the opt-in `request-limits` feature (included in `batteries`) with
  `ConcurrencyLimit`, `Timeout`, and `BodyLimit`; no new dependencies beyond the
  existing Tokio feature set.
- `ConcurrencyLimit` owns a shared semaphore, rejects immediately with 503
  Problem Details and `Retry-After: 1` by default, and supports a bounded
  `queue_timeout` before rejection. It implements `Middleware<S>` and
  `Layer<C, S>`.
- `Timeout` wraps inner pipelines with `tokio::time::timeout`, returns 504
  Problem Details, and cancels a `CancellationToken` extension when present.
  It implements `Middleware<S>` and `Layer<C, S>`. The app's global handler
  budget remains an outer bound.
- `BodyLimit` checks declared `Content-Length` and buffered body length and
  returns 413 Problem Details. It is app/group middleware only because typed
  route layers run after input decoding and could not inspect the raw request.
  It does not replace the engine's `ServerConfig::limits.max_body_bytes`
  pre-read guard, and unbounded streaming bodies without a declared length are
  documented as unenforced by this middleware.
- All limit responses are normal framework Problem Details responses, so they
  flow through status handlers, CORS, request ids, observability, and the error
  hook.

## Consequences

- Applications can shed load, bound route work, and enforce per-app/group body
  sizes without writing custom middleware.
- Body limiting remains layered: engine limits protect buffering, middleware
  limits express semantic bounds, and streaming enforcement remains the
  application's responsibility.
- The feature is additive and opt-in; default request paths are unchanged.

> Update: [ADR 0034](0034-release-followup-hardening.md) adds a streamed-body byte budget to `BodyLimit`, so unbounded streams are now bounded as they are read.
