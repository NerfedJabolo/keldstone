# 3. Create, validate, and delete bookmarks

**Goal:** complete the owner-scoped API with create and delete operations, and
make invalid input return useful `422` Problem Details.

## Add the URL parser dependency

The reference project uses the `url` crate to reject malformed links before
they reach the database. Add it to your generated project:

```sh
cargo add url@2
```

Validation is a product decision, not a database concern. Parsing a URL once in
the handler avoids storing malformed values and avoids a second, subtly
different validator later.

## Add request and response types

At the top of `src/bookmarks.rs`, extend the imports with `Input`,
`NoContent`, `Deserialize`, and `url` usage:

```rust
use keldstone::{App, Ctx, Input, Json, JsonSchema, NoContent, ProblemDetails, RouteError};
use keldstone_auth_session::{AuthUser, CurrentUser};
use serde::{Deserialize, Serialize};
```

Below `Bookmark`, add:

```rust
#[derive(Debug, Deserialize, JsonSchema)]
pub struct NewBookmark {
    pub url: String,
    pub title: String,
}

#[derive(Input)]
struct CreateBookmarkInput {
    #[input(body)]
    body: NewBookmark,
}

#[derive(Input)]
struct BookmarkIdInput {
    #[input(path)]
    id: u32,
}
```

The `Input` derive keeps the wire shape and the generated client contract in
one place. `CreateBookmarkInput` is the request envelope; `NewBookmark` is the
JSON body schema.

## Validate before inserting

Add this helper below `bookmark_from_row`:

```rust
fn validated_new_bookmark(input: &NewBookmark) -> Result<(String, String), ProblemDetails> {
    let title = input.title.trim();
    if title.is_empty() {
        return Err(ProblemDetails::unprocessable_entity(
            "title must not be empty",
        ));
    }
    if title.chars().count() > 200 {
        return Err(ProblemDetails::unprocessable_entity(
            "title must be at most 200 characters",
        ));
    }
    let parsed = url::Url::parse(input.url.trim())
        .map_err(|_| ProblemDetails::unprocessable_entity("url must be a valid absolute URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ProblemDetails::unprocessable_entity(
            "url must use http or https",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ProblemDetails::unprocessable_entity(
            "url must not contain credentials",
        ));
    }
    Ok((parsed.to_string(), title.to_owned()))
}
```

Returning `ProblemDetails` gives the caller an RFC 9457 response with a stable
status, title, and detail. Do not put database error text in the detail; the
`database_error()` helper in chapter 2 deliberately returns a generic message.

## Add create and delete

Add the two handlers:

```rust
async fn create_bookmark(
    ctx: Ctx<CreateBookmarkInput, AppState>,
) -> Result<Json<Bookmark>, ProblemDetails> {
    let user = signed_in_user(&ctx)?;
    let (url, title) = validated_new_bookmark(&ctx.input.body)?;
    let result = sqlx::query("INSERT INTO bookmarks (owner_id, url, title) VALUES (?, ?, ?)")
        .bind(&user.id)
        .bind(&url)
        .bind(&title)
        .execute(ctx.state().db.pool())
        .await
        .map_err(|_| database_error())?;
    let row: (i64, String, String, String) =
        sqlx::query_as("SELECT id, url, title, created_at FROM bookmarks WHERE id = ?")
            .bind(result.last_insert_rowid())
            .fetch_one(ctx.state().db.pool())
            .await
            .map_err(|_| database_error())?;
    bookmark_from_row(row)
        .map(Json)
        .ok_or_else(|| ProblemDetails::internal("stored bookmark id is out of range"))
}

async fn delete_bookmark(
    ctx: Ctx<BookmarkIdInput, AppState>,
) -> Result<NoContent, ProblemDetails> {
    let user = signed_in_user(&ctx)?;
    let result = sqlx::query("DELETE FROM bookmarks WHERE id = ? AND owner_id = ?")
        .bind(i64::from(ctx.input.id))
        .bind(&user.id)
        .execute(ctx.state().db.pool())
        .await
        .map_err(|_| database_error())?;
    if result.rows_affected() == 0 {
        return Err(ProblemDetails::not_found("bookmark not found"));
    }
    Ok(NoContent)
}
```

The ownership rule is in the `WHERE` clause of the delete, not just in a
previous `SELECT`. If another user guesses the id, the delete affects zero rows
and returns `404`.

Register both routes inside `register`:

```rust
app.post("/api/bookmarks")
    .input::<CreateBookmarkInput>()
    .operation_id("createBookmark")
    .summary("Create a bookmark")
    .tag("bookmarks")
    .handle(create_bookmark)?;

app.delete("/api/bookmarks/{id}")
    .input::<BookmarkIdInput>()
    .operation_id("deleteBookmark")
    .summary("Delete one of my bookmarks")
    .tag("bookmarks")
    .handle(delete_bookmark)?;
```

## Try the endpoints

With a valid session cookie:

```sh
curl -b cookies.txt \
  -H 'content-type: application/json' \
  -d '{"url":"https://www.rust-lang.org/learn","title":"Rust"}' \
  http://127.0.0.1:3000/api/bookmarks

curl -b cookies.txt http://127.0.0.1:3000/api/bookmarks

curl -i -b cookies.txt \
  -H 'content-type: application/json' \
  -d '{"url":"https://example.com","title":"   "}' \
  http://127.0.0.1:3000/api/bookmarks
```

Use the id returned by the create response for the delete:

```sh
curl -i -b cookies.txt -X DELETE http://127.0.0.1:3000/api/bookmarks/1
```

The last call returns `204 No Content` when the id belongs to the signed-in user.
Creating with a blank title returns `422 Unprocessable Entity`.

## Checkpoint

- You can create a bookmark with a valid `http` or `https` URL.
- The list shows your bookmark in newest-first order.
- Blank titles, malformed URLs, and credentials in URLs are rejected.
- A delete only affects a row owned by the current user.
- `keldstone openapi --out openapi.json` includes the bookmark paths and schemas.

## What you learned

You now have a complete owner-scoped API. The important pattern is that the
same `CurrentUser` extension feeds both list filtering and delete ownership,
while request validation returns structured client errors before SQL runs.

Next you will move a slow operation out of the request path and into a worker.

[Back to the learning path](README.md) · [Next: queue a digest job and mail](04-jobs-and-mail.md)
