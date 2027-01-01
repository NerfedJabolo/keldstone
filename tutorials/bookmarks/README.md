# Bookmarks tutorial reference

This is the reference implementation for the
[Bookmarks write-along](../../docs/tutorials/README.md). It starts from the
CLI's `full` starter and adds a small authenticated bookmarks API, a background
digest job, captured email delivery, and tests.

Use it when you want to compare your work after a chapter or see the complete
version before starting. The chapters contain the same changes step by step.

## What it demonstrates

- typed JSON inputs and Problem Details;
- the session-backed `/auth/register` and `/auth/login` routes with
  `CurrentUser` protection;
- SQLite migrations and SQLx queries;
- a background job queued from an HTTP handler;
- a worker that sends mail through `MemoryTransport`;
- the loopback developer panel in debug builds;
- integration tests using `TestClient`, a cookie jar, and an in-memory SQLite
  database.

The starter's demo users page, welcome job, export binary, database helper,
job admin binary, and doctor binary remain in place so the reference also shows
the complete generated project layout.

The inherited `Dockerfile` targets a standalone generated project. This
in-repository reference uses workspace path dependencies, so build the Docker
image from the generated project you create with `keldstone new` (or adapt the
build context to the repository root) rather than from this directory alone.

## Run it

From the repository root:

```sh
cargo test -p bookmarks
cargo run -p bookmarks --bin bookmarks
```

For a persistent local database:

```sh
DATABASE_URL=sqlite://bookmarks.db cargo run -p bookmarks --bin bookmarks
```

The first build also runs the migrations. The default `sqlite::memory:` URL is
useful for experiments but resets when the process exits.

To run the worker in another terminal:

```sh
cargo run -p bookmarks --bin worker
```

The worker uses the in-memory mail capture transport in this reference. The
integration test inspects the captured message.

## Try the API

```sh
curl -c cookies.txt \
  -H 'content-type: application/json' \
  -d '{"email":"alice@example.com","password":"correct-horse-battery-staple"}' \
  http://127.0.0.1:3000/auth/register

curl -c cookies.txt \
  -H 'content-type: application/json' \
  -d '{"email":"alice@example.com","password":"correct-horse-battery-staple"}' \
  http://127.0.0.1:3000/auth/login

curl -b cookies.txt http://127.0.0.1:3000/auth/me

curl -b cookies.txt \
  -H 'content-type: application/json' \
  -d '{"url":"https://www.rust-lang.org/learn","title":"Rust"}' \
  http://127.0.0.1:3000/api/bookmarks

curl -b cookies.txt http://127.0.0.1:3000/api/bookmarks

curl -b cookies.txt -X POST http://127.0.0.1:3000/api/bookmarks/digest
```

An unauthenticated request to `/api/bookmarks` returns `401 Unauthorized`.
During debug development, open <http://127.0.0.1:3000/_keldstone/> for the
developer panel.

## Source map

| File | Purpose |
| --- | --- |
| `src/bookmarks.rs` | Authenticated bookmark CRUD, validation, and digest enqueue route |
| `src/digest.rs` | `BookmarkDigestJob` and its worker registration |
| `src/lib.rs` | Shared `AppState`, auth layers, and application assembly |
| `src/bin/worker.rs` | Worker that registers the mail and bookmark digest handlers |
| `migrations/0002_bookmarks.sql` | Bookmark table and owner index |
| `tests/bookmarks.rs` | Authenticated API flow and worker/mail regression tests |

## Related material

- [Bookmarks write-along](../../docs/tutorials/README.md)
- [Framework guide](../../docs/framework.md)
- [Cookbook](../../docs/cookbook.md)
- [Integrations guide](../../docs/integrations.md)
