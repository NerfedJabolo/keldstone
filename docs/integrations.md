# Official integrations

The main Rustify crate stays lean. Two separate crates provide official SQLx
and template-engine hooks.

## SQLx

```toml
[dependencies]
rustify-sqlx = "1.0.0"
sqlx = { version = "0.8", default-features = false, features = ["runtime-tokio", "postgres"] }
```

`rustify-sqlx` exposes a generic `Database<DB>` wrapper over
`sqlx::Pool<DB>`:

```rust
use rustify::{App, Ctx, Json};
use rustify_sqlx::{Database, DbError};
use sqlx::Postgres;

#[derive(Clone)]
struct State {
    db: Database<Postgres>,
}

async fn count(ctx: Ctx<(), State>) -> Result<Json<Count>, DbError> {
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(ctx.state().db.pool())
        .await?;
    Ok(Json(Count { users }))
}
```

Available helpers are `new`, `pool`, `into_pool`, `close`, `begin`, and `ping`;
the wrapper also implements `Clone`, `Deref<Target = Pool<DB>>`, and
`From<Pool<DB>>`. `DbError` converts SQLx errors into a safe 500 Problem
Details response without exposing database details to clients.

The crate does not choose a driver by default. Enable SQLx drivers through the
application's normal SQLx dependency; the optional `sqlite` Cargo feature is
available for the example and tests. Migrations, pool sizing, and transaction
policy remain application-owned.

```sh
cargo run -p rustify-sqlx --example sqlite --features sqlite
```

## Templates

```toml
[dependencies]
rustify-templates = { version = "1.0.0", features = ["askama"] }
# or features = ["minijinja"]
askama = "0.15" # required when using the askama wrapper
```

### Askama

```rust
use rustify_templates::Askama;

#[derive(askama::Template)]
#[template(source = "<h1>Hello {{ name }}</h1>", ext = "html")]
struct Hello {
    name: &'static str,
}

async fn page(_ctx: rustify::Ctx<(), ()>) -> Askama<Hello> {
    Askama(Hello { name: "Rustify" })
}
```

`Askama<T>` implements `IntoResponse` and returns an HTML response.

### MiniJinja

```rust
use rustify_templates::Templates;

let mut templates = Templates::new();
templates.add_template("hello", "<h1>Hello {{ name }}</h1>")?;
let html = templates.render("hello", serde_json::json!({"name": "Rustify"}))?;
```

`Templates::add_template` accepts static names/sources in this release.
Rendering returns `rustify::Html<String>`; rendering failures become a safe
500 Problem Details response if returned as `TemplateError`.

Both engines are thin response integrations. Template loading/reloading,
asset hashing, minification, and cache headers remain application or reverse
proxy concerns.
