# rustify-stack

Optional application context and service wiring for Rustify.

```rust
use rustify_stack::AppContext;

let context = AppContext::builder(())
    .with_service("database")
    .build();
let _app = rustify::App::new(context);
```

Services are opt-in, stored by type, and retrieved with typed accessors. Feature
flags add config loading, SQLx, jobs, mail, storage, and panel helpers,
including memory-service constructors for tests and starters. The `scope`
feature adds `ScopeLayer`/`RequestScope` for request-local services.
`rustify new
--template stack` wires these into a runnable SQLite-backed starter. Heavy
companions stay optional; `rustify` itself gains no dependencies.
