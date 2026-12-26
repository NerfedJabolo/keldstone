# ADR 0032: OpenAPI UI presets

- Status: Accepted
- Date: 2026-12-26
- Scope: Alternative OpenAPI documentation viewers
- Related: [ADR 0016](0016-wave3-openapi-metrics-and-docs.md) (OpenAPI and docs)

## Context

`OpenApiDocs` rendered a small self-contained viewer that works offline but is
less capable than Scalar, ReDoc, or Swagger UI. Applications wanting those
viewers had to build their own HTML page and know each upstream bundle's
integration shape. Bundling all viewer assets in the core would add weight and
supply-chain maintenance, while hard-coding CDN URLs would prevent
self-hosting.

## Decisions

- Add an `OpenApiUi` enum (`SelfContained`, `Scalar`, `Redoc`, `SwaggerUi`)
  and `OpenApiDocs::with_ui`, plus convenience constructors for each preset.
- Keep `OpenApiDocs::new` as the self-contained default. Preset constructors use
  pinned major-version CDN URLs; `*_with_script` and
  `swagger_ui_with_assets`/`OpenApiUi::*_with_*` allow custom asset URLs.
- Do not bundle upstream viewer assets or add SRI parameters in this revision.
  Production deployments should self-host and pin assets; CSP remains the
  enforcement boundary.
- Use declarative integration where available: Scalar loads its script with a
  `data-url` element and ReDoc uses `<redoc spec-url=...>`. Swagger UI loads its
  CSS/bundle and performs the minimal inline initialization.
- HTML-escape URLs inserted into attributes and JavaScript-string-escape the
  spec URL for the inline Swagger configuration (`<` becomes `\u003c`).
- Document per-viewer CSP allowances and recommend a docs-only app or
  route-specific policy. The default `SecurityHeaders` CSP remains strict and
  is not weakened by OpenAPI feature enablement.

## Consequences

- Applications can choose a richer viewer with one line while retaining an
  offline, dependency-free default.
- The framework does not own the availability or security of external bundles;
  operators must configure CSP and asset hosting appropriately.
- Future work could add SRI, vendored assets, or nonce-based initialization
  without changing the `OpenApiUi` selection surface.

> Update: [ADR 0034](0034-release-followup-hardening.md) adds optional script/style integrity and CSP nonce attributes through `OpenApiDocs`.
