# 4. Queue a digest job and send mail

**Goal:** move a potentially slow or retryable task out of the HTTP request.
The API will queue a digest job; a worker will send a short email.

## Put a job client in application state

The HTTP app needs to enqueue jobs, and the worker needs to claim them. Both
use the same SQLite database. In `src/lib.rs`, add the import:

```rust
use keldstone_jobs::JobClient;
```

Extend `AppState`:

```rust
#[derive(Clone)]
pub struct AppState {
    pub db: Database<Sqlite>,
    /// SQLite-backed job client used by the bookmark API and worker.
    pub jobs: JobClient,
}
```

Create the client from the existing database pool before building state:

```rust
let jobs = JobClient::sqlite(db.pool().clone());
let state = AppState { db, jobs };
```

`JobClient` is cheap to clone; it owns a pool handle and not a worker loop.

The starter's worker binary already calls `keldstone_jobs::setup_sqlite`, but
the server process must also create the job tables before its first enqueue.
Add this beside the auth setup in `src/main.rs`:

```rust
keldstone_jobs::setup_sqlite(&pool).await?;
```

## Define the job

Create `src/digest.rs`:

```rust
//! Background bookmark digest jobs.

use keldstone_jobs::{BoxError, Job, Worker};
use keldstone_mail::{Mailer, Message};
use serde::{Deserialize, Serialize};

/// Queue a short summary of a user's saved bookmarks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarkDigestJob {
    /// Recipient email address captured from the signed-in user.
    pub email: String,
    /// Number of bookmarks at the time the job was queued.
    pub count: u32,
}

impl Job for BookmarkDigestJob {
    const NAME: &'static str = "bookmark.digest";
}

/// Register the bookmark digest handler on a worker with a mailer state.
pub fn register_bookmark_jobs(worker: Worker<Mailer>) -> Worker<Mailer> {
    worker.register::<BookmarkDigestJob, _, _>(|context, job| {
        let mailer = context.state().clone();
        async move {
            let message = Message::new()
                .to(job.email)
                .subject("Your bookmarks digest")
                .text(format!("You have {} saved bookmark(s).", job.count));
            mailer
                .send_now(&message)
                .await
                .map_err(|error| Box::new(error) as BoxError)
        }
    })
}
```

The payload is intentionally small and serializable. It captures the email and
count at enqueue time; a real digest might include bookmark ids or query the
database from worker state instead. The important part is that the HTTP
request only enqueues work.

Make the module available from the library:

```rust
pub mod digest;
pub use digest::register_bookmark_jobs;
```

## Add the enqueue route

In `src/bookmarks.rs`, import the job and add a response type:

```rust
use crate::digest::BookmarkDigestJob;

#[derive(Debug, Serialize, JsonSchema)]
struct DigestQueued {
    job_id: String,
}
```

Add the handler:

```rust
async fn enqueue_digest(
    ctx: Ctx<(), AppState>,
) -> Result<Json<DigestQueued>, ProblemDetails> {
    let user = signed_in_user(&ctx)?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bookmarks WHERE owner_id = ?")
        .bind(&user.id)
        .fetch_one(ctx.state().db.pool())
        .await
        .map_err(|_| database_error())?;
    let count = u32::try_from(count)
        .map_err(|_| ProblemDetails::internal("bookmark count overflow"))?;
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
```

Register it in `register`:

```rust
app.post("/api/bookmarks/digest")
    .input::<()>()
    .operation_id("queueBookmarkDigest")
    .summary("Queue a bookmark digest email")
    .tag("bookmarks")
    .handle(enqueue_digest)?;
```

The response returns a job id instead of pretending the email has already been
sent. The caller can inspect the job with `keldstone jobs -- get <id>`.

## Register the job in the worker

In `src/bin/worker.rs`, the worker state is a mailer so both the built-in queued
mail handler and the bookmark handler can send mail. Change the worker
construction to clone the mailer into state:

```rust
let worker = Worker::new(jobs.clone(), mailer.clone())
    .queues(["default", "mail"])
    .concurrency(2)
    .register::<WelcomeJob, _, _>(|_context, job| async move {
        println!("welcome job for {}", job.user_id);
        Ok(())
    });
let worker = register_bookmark_jobs(worker);
let worker = register_mail_worker(worker, mailer);
```

`register_bookmark_jobs` is re-exported from the library; the reference worker
imports it with `use bookmarks::register_bookmark_jobs;`.

The worker starts with `keldstone dev --bin worker` in a generated project. In
the reference project from this repository:

```sh
cargo run -p bookmarks --bin worker
```

The reference uses `MemoryTransport`, which captures messages for tests and
local development. A deployed app should replace it with an SMTP or HTTP
transport and keep the `MemoryTransport` path for deterministic tests.

## Try it

Start the server with a file-backed database so the server and worker agree:

```sh
DATABASE_URL=sqlite://bookmarks.db keldstone dev
```

Create a bookmark, then queue the digest:

```sh
curl -b cookies.txt \
  -H 'content-type: application/json' \
  -d '{"url":"https://www.rust-lang.org/learn","title":"Rust"}' \
  http://127.0.0.1:3000/api/bookmarks

curl -b cookies.txt -X POST http://127.0.0.1:3000/api/bookmarks/digest
```

The second response looks like:

```json
{"job_id":"3f1c...-..."}
```

Inspect it in a second terminal:

```sh
DATABASE_URL=sqlite://bookmarks.db keldstone jobs -- get 3f1c...-...
DATABASE_URL=sqlite://bookmarks.db keldstone jobs -- list
```

Start the worker once to process queued jobs:

```sh
DATABASE_URL=sqlite://bookmarks.db keldstone dev --bin worker
```

The job moves from queued to completed. Because the reference uses
`MemoryTransport`, the captured message is best inspected through the test in
chapter 5; with a real transport, the message would be delivered.

## Checkpoint

- `POST /api/bookmarks/digest` requires a signed-in user.
- The response contains a job id.
- `DATABASE_URL=sqlite://bookmarks.db keldstone jobs -- list` shows the job with
  queue `default` and name `bookmark.digest`.
- The worker registers both `bookmark.digest` and the queued mail handler
  without a duplicate handler error.
- The worker test in chapter 5 captures the email subject, recipient, and body.

## What you learned

The request path does only fast work: authorize, count, and enqueue. The worker
handles retryable delivery. That separation is what lets jobs survive a process
restart and lets you inspect or retry failures from the CLI.

[Back to the learning path](README.md) · [Next: test, inspect, and ship](05-test-and-ship.md)
