# rustify-tenancy

Optional typed tenant resolution middleware.

```rust
use rustify_tenancy::{TenantId, TenantLayer};

app.layer(TenantLayer::new(|ctx: &rustify::RequestContext<()>| {
    ctx.headers()
        .get("x-tenant")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| TenantId::new(value).ok())
        .ok_or_else(|| rustify::ProblemDetails::new(
            rustify::http::StatusCode::BAD_REQUEST,
            "Missing tenant",
        ))
}));
```

The layer inserts a `Tenant` extension. Database row scoping remains the
application's responsibility; this crate deliberately does not claim automatic
SQLx filtering.
