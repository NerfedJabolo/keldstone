//! Authenticated bookmark API used by the write-along tutorial.

use keldstone::{App, Ctx, Input, Json, JsonSchema, NoContent, ProblemDetails, RouteError};
use keldstone_auth_session::{AuthUser, CurrentUser};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::digest::BookmarkDigestJob;

/// One bookmark owned by the signed-in user.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Bookmark {
    pub id: u32,
    pub url: String,
    pub title: String,
    pub created_at: String,
}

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

#[derive(Debug, Serialize, JsonSchema)]
struct DigestQueued {
    job_id: String,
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

async fn delete_bookmark(ctx: Ctx<BookmarkIdInput, AppState>) -> Result<NoContent, ProblemDetails> {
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

async fn enqueue_digest(ctx: Ctx<(), AppState>) -> Result<Json<DigestQueued>, ProblemDetails> {
    let user = signed_in_user(&ctx)?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bookmarks WHERE owner_id = ?")
        .bind(&user.id)
        .fetch_one(ctx.state().db.pool())
        .await
        .map_err(|_| database_error())?;
    let count =
        u32::try_from(count).map_err(|_| ProblemDetails::internal("bookmark count overflow"))?;
    let job_id = ctx
        .state()
        .jobs
        .enqueue(BookmarkDigestJob {
            email: user.email,
            count,
        })
        .await
        .map_err(|_| ProblemDetails::internal("could not queue bookmark digest"))?;
    Ok(Json(DigestQueued {
        job_id: job_id.to_string(),
    }))
}

pub fn register(app: &mut App<AppState>) -> Result<(), RouteError> {
    app.get("/api/bookmarks")
        .input::<()>()
        .operation_id("listBookmarks")
        .summary("List my bookmarks")
        .tag("bookmarks")
        .handle(list_bookmarks)?;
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
    app.post("/api/bookmarks/digest")
        .input::<()>()
        .operation_id("queueBookmarkDigest")
        .summary("Queue a bookmark digest email")
        .tag("bookmarks")
        .handle(enqueue_digest)?;
    Ok(())
}
