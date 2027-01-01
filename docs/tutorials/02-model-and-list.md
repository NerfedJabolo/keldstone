# 2. Model bookmarks and list them

**Goal:** add a bookmark table and a protected `GET /api/bookmarks` endpoint.
Prove that it returns only the signed-in user's rows.

## Add the migration

Create `migrations/0002_bookmarks.sql`:

```sql
CREATE TABLE IF NOT EXISTS bookmarks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    owner_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS bookmarks_owner_idx ON bookmarks(owner_id);
```

The `owner_id` column matches the string id on `CurrentUser`. It is intentionally
not an integer: the auth store owns those ids, and ownership checks should use
the same value the session exposes.

The starter runs migrations when the server starts. If you want data to survive
restarts, run both the server and worker with a file-backed database:

```sh
DATABASE_URL=sqlite://bookmarks.db keldstone dev
```

Stop and restart the dev server after adding the migration. With a file
database, create a new session once; with the default in-memory database, you
will sign in again after every restart.

## Add the bookmark module

Create `src/bookmarks.rs` with the model, the list handler, and route
registration:

```rust
//! Authenticated bookmark API used by the write-along tutorial.

use keldstone::{App, Ctx, Json, JsonSchema, ProblemDetails, RouteError};
use keldstone_auth_session::{AuthUser, CurrentUser};
use serde::Serialize;

use crate::AppState;

/// One bookmark owned by the signed-in user.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Bookmark {
    pub id: u32,
    pub url: String,
    pub title: String,
    pub created_at: String,
}

fn signed_in_user<C, S>(ctx: &Ctx<C, S>) -> Result<AuthUser, ProblemDetails> {
    ctx.extensions()
        .get::<CurrentUser>()
        .map(|current| current.0.clone())
        .ok_or_else(|| ProblemDetails::unauthorized("sign in to manage bookmarks"))
}

fn database_error() -> ProblemDetails {
    ProblemDetails::internal("database operation failed")
}

fn bookmark_from_row(row: (i64, String, String, String)) -> Option<Bookmark> {
    Some(Bookmark {
        id: u32::try_from(row.0).ok()?,
        url: row.1,
        title: row.2,
        created_at: row.3,
    })
}

async fn list_bookmarks(ctx: Ctx<(), AppState>) -> Result<Json<Vec<Bookmark>>, ProblemDetails> {
    let user = signed_in_user(&ctx)?;
    let rows: Vec<(i64, String, String, String)> = sqlx::query_as(
        "SELECT id, url, title, created_at FROM bookmarks WHERE owner_id = ? ORDER BY id DESC",
    )
    .bind(&user.id)
    .fetch_all(ctx.state().db.pool())
    .await
    .map_err(|_| database_error())?;
    Ok(Json(
        rows.into_iter().filter_map(bookmark_from_row).collect(),
    ))
}

pub fn register(app: &mut App<AppState>) -> Result<(), RouteError> {
    app.get("/api/bookmarks")
        .input::<()>()
        .operation_id("listBookmarks")
        .summary("List my bookmarks")
        .tag("bookmarks")
        .handle(list_bookmarks)?;
    Ok(())
}
```

There are four ideas in this module worth keeping:

- **The handler never trusts a client-supplied owner id.** It reads
  `CurrentUser` from request extensions and binds that id into SQL.
- **The SQL is parameterized.** No URL, title, or user value is interpolated
  into a query string.
- **Database errors are not echoed.** A generic `internal` Problem Details
  response hides driver details from clients; log the underlying error in a
  real application if you need diagnostics.
- **IDs are converted explicitly.** SQLite returns `i64`, while the public
  response uses `u32`. That is a small boundary check, not an assumption.

## Register the routes

In `src/lib.rs`, make the module visible:

```rust
pub mod bookmarks;
```

Then register its routes before returning the app:

```rust
bookmarks::register(&mut app).expect("register bookmark routes");
```

Place that next to the existing `routes::register(&mut app)` call.

## Why a module instead of the generated route file?

The CLI's generated `src/routes/` files are convenient for simple route
scaffolds, and the route generator updates their marker comments. The bookmarks
feature needs a private stateful model, a shared auth helper, and multiple
handlers; a named module keeps that logic together. You can still use the CLI
generator for unrelated routes and keep them in `src/routes/`.

## Try it

Start the server, register and log in (or reuse a session from chapter 1), then
call the new endpoint:

```sh
curl -b cookies.txt http://127.0.0.1:3000/api/bookmarks
```

You should see `[]`. Without a session cookie:

```sh
curl -i http://127.0.0.1:3000/api/bookmarks
```

The response is `401 Unauthorized` with a Problem Details body.

## Checkpoint

- The migration created a `bookmarks` table.
- `GET /api/bookmarks` returns `200` with a JSON array for a signed-in user.
- `GET /api/bookmarks` returns `401` without a session.
- The list handler filters by `CurrentUser` rather than a request field.

## What you learned

You connected SQLx to the typed request pipeline without adding a global
database to the library: `AppState` carries the database, and `CurrentUser`
arrives through the existing auth layer.

Next you will add the write side and make validation failures explicit.

[Back to the learning path](README.md) · [Next: create, validate, and delete](03-create-and-delete.md)
