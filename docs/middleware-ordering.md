# Middleware ordering and placement

Middleware scope is part of the request contract. This page is the placement
cheatsheet; the complete pipeline and trait definitions are in the
[framework guide](framework.md#middleware-and-layers). Use it when a layer is
not running for a route, a CORS preflight returns 401, a handler cannot see an
extension, or an API route fails CSRF/session checks.

For choosing the crate that supplies a layer, see
[which crate do I use?](which-crate.md).

## Pipeline at a glance

The built-in order is fixed. User middleware is inserted at the marked points:

1. request-id resolution;
2. app-level (global) middleware, outermost to innermost, wrapping
   preflight/routing;
3. CORS preflight handling;
4. route matching;
5. group middleware, outermost to innermost;
6. route middleware, outermost to innermost;
7. input extraction and validation;
8. typed route layers, outermost to innermost;
9. guards, in registration order;
10. handler;
11. response shaping: CORS response headers, compression, request-id response
    headers, tracing, and the error hook.

Consequences worth remembering:

- **CORS preflight never reaches group or route middleware.** It is handled
  before routing. A requiring layer mounted at app scope can still reject it;
  that is why `ApiKeyLayer`, `OrganizationContextLayer`, and mandatory
  `JwtAuthentication` belong on groups/routes, not globally.
- App middleware wraps routing, so it also sees unmatched routes, automatic
  `OPTIONS`, and `405` responses. Group middleware only wraps matched group
  endpoints registered after the layer call, plus implicit `HEAD`; it does not
  cover automatic `OPTIONS`, `404`, or `405` (use app middleware or a fallback
  for those).
- Group middleware applies to routes and nested groups registered **after**
  `Group::layer`. A route added before the call is not covered.
- Route middleware applies only to that route (and its implicit `HEAD`).
- Typed route layers run **after** input extraction, around guards and the
  handler. They are not a replacement for app/group middleware when the body
  has not been parsed yet. Short-circuiting middleware such as idempotency or
  rate limiting is route-agnostic (`Middleware<S>`): use app, group, or route
  `.middleware(...)` as appropriate, never a typed route layer when it must run
  before input extraction.
- Guards run after typed layers, in registration order. Use guards for
  authorization policy that needs the parsed input or a verified principal.
- The request-id, CORS, compression, tracing, and error surfaces are configured
  on `App` with `with_*` builders. They are not reorderable layers.

## Three scopes

| Scope | API | Covers | Typical use |
| --- | --- | --- | --- |
| Global (app) | `App::layer` | Matched, unmatched, `404`/`405`/automatic `OPTIONS`, CORS preflight, implicit `HEAD` | Session loading, cookie/session plumbing, security headers, trusted proxies, global rate limits, request limits, observability |
| Group | `Group::layer` | Group endpoints registered after the call, nested groups created afterward, implicit `HEAD` | API-key authentication for `/api`, organization/membership context for `/orgs`-scoped routes, tenant context |
| Route-scoped | `RouteBuilder::middleware`, `TypedRouteBuilder::middleware` | Only that route and its implicit `HEAD` | Idempotency on selected methods, per-route rate limits, route-specific short-circuits |
| Typed route layer | `TypedRouteBuilder::layer` | After input extraction, before guards and the handler, only that route | Typed policy/transform needing decoded input, response decoration requiring a typed context |
| Guard | `.guard(...)` | After typed layers, only that route | Authorization checks (`Require`, `RequireRole`, `ScopeGuard`, `OrgRoleGuard`, `StepUpGuard`, application guards) |

Registration order is outermost first for app, group, route, and typed
layers. `app.layer(A).layer(B)` runs `A` first and unwraps `A` last; `B` is
inside `A`. Extensions inserted before `next.run(...)` are visible to inner
layers, extraction, guards, and the handler. Extensions inserted after the
await are not visible to work that already ran.

## Where auth, API keys, and organization context belong

### Session accounts

Mount the session stack globally, in this registration order, for applications
that use browser sessions for any route:

```rust
let mut app = App::new(())
    .layer(CookieManager::new())
    .layer(Sessions::new(store, key).secure(true))
    .layer(auth_router.layer());

auth_router.mount(&mut app)?;
```

- `CookieManager` must be outside `Sessions`; `Sessions` must be outside
  `AuthLayer` (and outside `Csrf`/`Flash` when those are used). The first
  registered layer is outermost.
- `AuthLayer` loads the session user and remember-me cookie into `CurrentUser`
  and `Principal`. It requires `Sessions` and returns `500` if it is missing.
- `AuthLayer` does **not** reject unauthenticated requests. It only populates
  extensions. Add guards (for example `Require`) or use routers that require
  `CurrentUser` (`OrgRouter`, auth account routes) to enforce access.
- `Csrf` and `Flash` require `Sessions` and will fail without it. They also
  reject requests that do not participate in the session flow. In a shared app,
  scope them to browser/session route groups instead of mounting them globally
  over machine-facing APIs.

### API keys, JWT, and mixed authentication

- `ApiKeyLayer` authenticates an API key on each request and rejects missing or
  invalid keys with `401`. Attach it to the machine-facing group or route, not
  the whole app:

  ```rust
  app.group("/api/v1", |group| {
      group.layer(ApiKeyLayer::new(keys.clone()));
      group
          .get("/exports")
          .input::<()>()
          .guard(ScopeGuard::new("exports:read"))
          .handle(export_list)?;
      Ok(())
  })?;
  ```

  It inserts `ApiKeyPrincipal` and `Principal`; use `ScopeGuard` on the routes
  that need a scope.
- `JwtAuthentication::new(...)` also rejects requests without a Bearer token.
  Scope it to the protected group/route. Use `JwtAuthentication::from_verifier`
  with `.optional()` at app scope only when unauthenticated requests should
  proceed and guards enforce later.
- Do not stack `ApiKeyLayer` and `AuthLayer` on the same group and expect "either
  session or API key". `ApiKeyLayer` rejects a request without a key, so browser
  authenticated requests never reach the inner route. Use separate groups (or a
  custom selector middleware) for separate authentication modes.
- `AuthLayer` never rejects a request for a missing session; `ApiKeyLayer`
  always rejects a missing API key. Decide the acceptable credential for each
  route group explicitly.

### Organization and tenant context

`OrganizationContextLayer` verifies membership and inserts
`OrganizationContext`; it needs a `CurrentUser` from `AuthLayer`. Its failures
are deliberate: `401` when there is no authenticated user, `400` when the
organization header is missing or no active organization is selected, and `403`
when the user is not a member. Mount it on the group whose routes actually
require an organization, not globally:

```rust
app.group("/org", |group| {
    group.layer(OrganizationContextLayer::active(orgs.clone()));
    group
        .get("/reports")
        .input::<()>()
        .guard(OrgRoleGuard::admin())
        .handle(org_reports)?;
    Ok(())
})?;
```

- `OrganizationContextLayer::header(service, "x-organization-id")` treats the
  header as a candidate id and checks membership server-side.
- `OrganizationContextLayer::active(service)` uses the user's selected
  organization.
- `OrgRoleGuard::member()`, `::admin()`, and `::owner()` enforce the role and
  re-check that the context user matches `CurrentUser`.
- `TenantLayer` from `keldstone-tenancy` resolves tenant context; it does not
  authorize membership or set database claims. Mount it where a tenant is
  required, after the organization context when one feeds the other. Use the
  explicit SQLx tenant transaction helper for database policy.

### Guards versus middleware

Authentication middleware proves a principal or context exists. Authorization
guards decide whether that principal may use this route. Keep the two separate:

- Loading extensions with no rejection: `AuthLayer`.
- Requiring a credential on a group: `ApiKeyLayer`, mandatory
  `JwtAuthentication`.
- Requiring membership/role/organization: `OrganizationContextLayer` plus
  `OrgRoleGuard`.
- Requiring session step-up: a `StepUpGuard` on the sensitive route.
- Requiring a scope: `ScopeGuard` on the route.

## Ordering traps

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| CORS preflight gets `401` | `ApiKeyLayer`, mandatory `JwtAuthentication`, or an organization/tenant layer is mounted globally and runs before preflight handling | Mount it on the matched group/route, or make JWT authentication `.optional()` |
| API POST fails with a session/CSRF error | `Csrf`, `Flash`, or `AuthLayer` is global and `Sessions` is missing or not outside it | Register `CookieManager`, `Sessions`, then the session-dependent layer; scope CSRF/flash to browser routes |
| Machine API returns `500` because `Session` is required | `Csrf` or `Flash` was mounted over routes that do not have a session | Scope it to the browser group; keep machine groups separate |
| A group route does not see the group layer | The route was registered before `group.layer(...)` | Register the layer first, or use route `.middleware(...)` |
| A group layer does not run for `404`/`405`/`OPTIONS` | Group middleware only wraps matched registered endpoints | Use app middleware (or a fallback/status handler) for those responses |
| A handler cannot see an extension | The layer inserts it after `next.run(...)`, or it is outside not inside the scope you think | Insert before `next.run`; check registration order and scope |
| `BodyLimit` or another body-aware middleware does nothing | It is not covering the route, or you expected it in a typed route layer | `BodyLimit` is route-agnostic `Middleware`; add it at app/group scope (or route `.middleware(...)`) before body extraction |
| Rate limits use the load-balancer IP | `TrustedProxies` is inside `RateLimit` or missing | Register `TrustedProxies` before `RateLimit` so the rate limiter sees `ClientIp` |
| `Require` returns `401`, or a scope/role check is missing its principal | Authentication/context middleware is missing or inside the guard's route group in the wrong order | Put verification/context middleware outside the guard; check `AuthLayer` and required store setup |
| Idempotency rejects normal routes | It was mounted at app scope for methods eligible by default | Mount route/group-scoped on the endpoints that accept `Idempotency-Key` |
| The panel's route catalog is missing application routes | The panel was mounted before the application routes | Mount it after application routes; keep it loopback-only and do not proxy |

## Placement checklist

- [ ] Request-id, CORS, compression, and tracing are configured on `App`.
- [ ] App-level middleware is only for behavior that should cover preflight,
  unmatched routes, and errors.
- [ ] `CookieManager` → `Sessions` → `AuthLayer` is registered in that order.
- [ ] Session-dependent layers (`Csrf`, `Flash`, `AuthLayer`) are not applied to
  machine-only API groups without a session.
- [ ] `ApiKeyLayer` is on machine-facing groups/routes; mandatory JWT
  authentication is scoped similarly (or JWT is `.optional()` with guards).
- [ ] `OrganizationContextLayer` and `TenantLayer` are on the routes that need
  them, after authentication, and not global.
- [ ] Group layers are registered before the routes they must cover.
- [ ] Short-circuit middleware that must run before body extraction is
  route-agnostic `.middleware(...)` at the appropriate scope, not a typed
  layer.
- [ ] Authorization checks are guards, not only authentication middleware.
- [ ] The developer panel is mounted after application routes.
- [ ] Anything that requires a session, API key, organization, or tenant has a
  test proving both the allowed and rejected path.

See the [security checklist](security.md#authentication-and-identity) for the
credential and tenancy rules, the
[framework guide](framework.md#middleware-and-layers) for trait signatures,
and the [recipes and playbooks](recipes.md) for complete wiring.
