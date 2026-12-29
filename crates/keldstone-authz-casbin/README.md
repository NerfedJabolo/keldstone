# keldstone-authz-casbin

An Apache Casbin `Authorizer` adapter for Keldstone applications that already own
a Casbin model, adapter, and policy lifecycle.

The adapter maps an authenticated Keldstone `Principal` to Casbin's
`(subject, object, action)` tuple as `(principal.subject, route template or
raw path, HTTP method)`. It fails closed: a missing principal is unauthorized
and a Casbin denial or error is forbidden.

## Cargo features

None.

## Quick start

```rust
use casbin::prelude::*;
use keldstone::{App, Require};
use keldstone_authz_casbin::CasbinAuthorizer;

// `model` and `adapter` are application-owned Casbin configuration.
let enforcer = Enforcer::new(model, adapter).await?;
let authorizer = CasbinAuthorizer::new(enforcer);

let mut app = App::new(()).layer(Require::new(authorizer));
```

Install the adapter after your authentication middleware (JWT, sessions, API
keys, or a custom layer) has inserted a `Principal`. `Require::new(authorizer)`
returns 401 when no principal exists and 403 when the policy denies the
request. `keldstone`'s `authorization` feature supplies `Principal`, `Authorizer`,
`Require`, and the role/scope guards; this crate enables that feature through
its `keldstone` dependency.

## API

- `CasbinAuthorizer::new(enforcer)` — own an `Enforcer`.
- `CasbinAuthorizer::shared(Arc<RwLock<Enforcer>>)` — share an enforcer with
  policy-management code.
- `CasbinAuthorizer::enforcer()` — retrieve the shared handle.
- `Authorizer::authorize(AuthorizationRequest)` — the Keldstone policy check.
  The request object is the matched route template when available, otherwise
  the raw request path; the action is the request method.

## Guarantees and limits

- Authorization checks hold the enforcer's read lock. With
  `CasbinAuthorizer::shared`, policy updates should hold the write lock only
  briefly and must not be triggered from inside another authorization check;
  doing so can deadlock.
- The adapter passes the principal's subject, not its Keldstone roles/scopes.
  Express role inheritance and matchers in the Casbin model/policy if needed.
- Casbin `Ok(false)` and enforcement errors both become the same safe 403
  response. Instrument Casbin/policy loading yourself if you need diagnostics
  for failing policy engines.
- Route templates are preferred for the object so parameterized routes share
  one policy. If no route template is available, the raw path is used.
- The crate does not embed a policy store, watcher, or admin API. Model
  loading, adapters, policy persistence, and reloads remain application-owned.
- An unauthenticated request is 401; do not use this adapter as the
  authentication layer.

## Documentation

- [Authentication companions](../../docs/integrations.md#authentication-companions)
  and [batteries capability map](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- [Rust framework guide](../../docs/framework.md) for middleware and guards.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone`](../keldstone) — `Principal`, `Authorizer`, `Require`, and the
  built-in role/scope guards.
- [`keldstone-auth-jwt`](../keldstone-auth-jwt),
  [`keldstone-auth-session`](../keldstone-auth-session), and
  [`keldstone-auth-api-key`](../keldstone-auth-api-key) — principal producers.
