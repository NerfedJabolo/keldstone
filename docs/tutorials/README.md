# Keldstone learning path

This path is for developers who want to learn Keldstone by building something
real. You do not need prior Keldstone knowledge; you should be comfortable with
Rust, Cargo, HTTP, and JSON.

## Choose your route

| You want to... | Start here |
| --- | --- |
| Build a complete app step by step | [Bookmarks write-along](#bookmarks-write-along) |
| Add a feature to an existing app | [Cookbook](../cookbook.md) and [recipes](../recipes.md) |
| Understand a specific subsystem | [Framework guide](../framework.md) and [integrations guide](../integrations.md) |
| Choose dependencies and features | [Which crate do I use?](../which-crate.md) and [compatibility matrix](../compatibility.md) |
| See a working reference | [`tutorials/bookmarks`](../../tutorials/bookmarks/README.md) |

## Bookmarks write-along

You will build **Bookmarks**, a small authenticated API:

- register and sign in with the built-in SQLite auth store;
- save, list, validate, and delete bookmarks owned by the signed-in user;
- queue a background digest job and send captured mail from a worker;
- test the API and worker with an in-memory database and mail transport;
- inspect routes and OpenAPI and use the developer panel while developing.

The chapters build on one another:

| Chapter | You will learn | Outcome |
| --- | --- | --- |
| [1. Tour the full starter](01-tour-the-full-starter.md) | CLI scaffold, auth layers, SQLx, jobs layout, panel | A running starter with a signed-in session |
| [2. Model bookmarks and list them](02-model-and-list.md) | migrations, SQLx queries, `CurrentUser`, protected routes | `GET /api/bookmarks` returns only your bookmarks |
| [3. Create, validate, and delete](03-create-and-delete.md) | typed inputs, Problem Details, URL validation, ownership | A complete owner-scoped CRUD API |
| [4. Queue a digest job and mail](04-jobs-and-mail.md) | `JobClient`, worker registration, mailer, captured email | A digest queued from HTTP and sent by the worker |
| [5. Test, inspect, and ship](05-test-and-ship.md) | `TestClient`, contracts, OpenAPI, panel, production checks | Verified API and a clear deployment checklist |

### Before you start

Install a Rust toolchain (the workspace MSRV is Rust 1.95) and the Keldstone CLI:

```sh
cargo install keldstone-cli
keldstone --version
```

Create the write-along project:

```sh
keldstone new bookmarks --template full --with panel
cd bookmarks
cargo run
```

The `full` template gives you SQLx with SQLite migrations, session-backed auth
routes, an Askama page, mail and job binaries, a database helper, an exporter,
and a doctor command. The `--with panel` flag adds the debug-only developer
panel.

> The checked-in reference project in `tutorials/bookmarks` uses path
> dependencies so it stays in sync with the workspace during CI. Your generated
> project uses released crate versions, which is what you want when you build
> your own app.

### How to follow a chapter

Each chapter has a goal, the code to add, and a checkpoint you can verify before
continuing. Start a new terminal for the server, and keep a second terminal for
`curl`, `cargo test`, or the worker.

The reference implementation shows the final state of the files you touch:

- [`tutorials/bookmarks/src/bookmarks.rs`](../../tutorials/bookmarks/src/bookmarks.rs)
- [`tutorials/bookmarks/src/digest.rs`](../../tutorials/bookmarks/src/digest.rs)
- [`tutorials/bookmarks/src/lib.rs`](../../tutorials/bookmarks/src/lib.rs)
- [`tutorials/bookmarks/tests/bookmarks.rs`](../../tutorials/bookmarks/tests/bookmarks.rs)

From this repository you can also run its tests directly:

```sh
cargo test -p bookmarks
```

## What you will learn by the end

You will be able to:

- use `keldstone new`, `keldstone dev`, `keldstone routes`, and client/OpenAPI
  export with confidence;
- choose between typed input constraints, manual validation, and Problem
  Details responses;
- wire SQLx migrations and keep user-owned data scoped by `CurrentUser`;
- move slow or retryable work into a worker without hiding it in an HTTP
  handler;
- write deterministic tests with `TestClient`, a cookie jar, SQLite, and a
  captured mail transport;
- identify the settings that must change before production.

## Troubleshooting

- **The database starts empty every time.** The default URL is
  `sqlite::memory:`. Use a file URL such as `sqlite://bookmarks.db` for both the
  server and the worker.
- **`/api/bookmarks` returns 401 after login.** Make sure you kept the session
  cookie. With `curl`, use `-c cookies.txt` on login and `-b cookies.txt` on
  later requests.
- **The worker does not see queued jobs.** The server and worker must share the
  same `DATABASE_URL`, and both must run the migrations and
  `keldstone_jobs::setup_sqlite`.
- **A release build exits immediately.** Set `KELDSTONE_SESSION_KEY` to at
  least 64 bytes; release builds intentionally refuse the development default.
- **The login password is rejected.** The default minimum is 8 bytes. The
  tutorial uses a longer password so it also demonstrates a realistic value.

## Recommended next practice projects

These are intentionally not part of the reference implementation:

1. **Tags and search.** Add a tags table or JSON column, filter with query
   parameters, and show constrained query inputs in the generated client.
2. **Ownership tests with two users.** Create two accounts and prove that one
   cannot list, delete, or digest the other's bookmarks. This is the most
   important security exercise in the path.
3. **Idempotent creation.** Accept an `Idempotency-Key` header and verify that
   retries return the same bookmark instead of creating duplicates.
4. **A browser frontend.** Add a small form and CSRF protection, or consume the
   exported client from a TypeScript page.
5. **A real mail transport.** Replace `MemoryTransport` with SMTP or an HTTP
   provider in the worker and keep the tests deterministic with the capture
   transport.
6. **A second backend.** Run the same API against PostgreSQL and compare the
   migration and connection configuration.

If you get stuck, compare your project with the reference and open an issue with
the chapter, the command you ran, and the response or compiler error.
