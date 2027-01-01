# 1. Tour the full starter

**Goal:** create the project, run it, sign in, and understand the pieces you
will extend in the next chapters.

## Create the project

```sh
keldstone new bookmarks --template full --with panel
cd bookmarks
keldstone dev
```

`keldstone dev` builds and starts the app, and restarts it when Rust files
change. Open <http://127.0.0.1:3000/> and the developer panel at
<http://127.0.0.1:3000/_keldstone/>.

The `full` template is deliberately seed-heavy:

| Piece | Where it lives | What it gives you |
| --- | --- | --- |
| Application assembly | `src/lib.rs` | auth service, cookie/session layers, routes, and state |
| Server binary | `src/main.rs` | database connection, migrations, listen address, shutdown |
| Auth routes | mounted by `AuthRouter` | register, login, logout, me, password reset, verification, magic links |
| SQLx setup | `migrations/` and `src/main.rs` | SQLite pool and migrations |
| Worker | `src/bin/worker.rs` | background job handlers and captured mail |
| Job admin | `src/bin/jobs.rs` | list, inspect, retry, cancel, and purge jobs |
| Export | `src/bin/export.rs` | route catalog, OpenAPI, and client manifests |
| Project checks | `src/bin/doctor.rs` | config and production-readiness checks |
| Debug panel | `src/main.rs` and `/_keldstone/` | route/schema inspection and in-browser requests |

Do not copy this scaffolding by hand. The CLI owns the version wiring, feature
flags, and generated file markers.

## Read the application assembly

Open `src/lib.rs`. The important part is the layer order:

```rust
let mut app = App::new(state)
    .layer(CookieManager::new())
    .layer(
        Sessions::new(MemorySessionStore::new(), session_key())
            .secure(!cfg!(debug_assertions)),
    )
    .layer(auth_router.layer());
auth_router.mount(&mut app).expect("register auth routes");
```

`CookieManager` parses and writes cookies. `Sessions` reads and writes the
session cookie. `AuthLayer` then turns a valid session into a
`CurrentUser` request extension, which handlers can read with
`ctx.extensions().get::<CurrentUser>()`.

The auth router mounts these routes by default:

- `POST /auth/register`
- `POST /auth/login`
- `POST /auth/logout`
- `POST /auth/logout-everywhere`
- `GET /auth/me`
- `POST /auth/step-up`
- `POST /auth/verify-email`
- `POST /auth/password/forgot`
- `POST /auth/password/reset`
- `POST /auth/magic-link`
- `POST /auth/magic-link/consume`

Email is not configured in the starter, so verification and reset links are
requested but not delivered. That is deliberate for local development; the
reference project and the worker chapter show where a mailer would plug in.

## Sign in with curl

Start from a fresh terminal. Keep the cookie file; that is what makes later
requests authenticated:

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
```

The last response contains the user id and email. Try `/auth/me` without
`-b cookies.txt`; it returns `401`.

The demo page at `/` lists seeded users, and `/api/users` returns them as JSON.
These are starter demos; keep them for now so you can compare your changes with
the reference project.

## Inspect routes and contracts

In another terminal, from the project directory:

```sh
keldstone routes
keldstone routes --catalog
keldstone openapi --out openapi.json
keldstone client client.ts
```

`keldstone routes` prints the route table, while `--catalog` shows the safe
route catalog. `keldstone openapi` exports the OpenAPI document. Client
generation is covered in chapter 5; running it now is just a useful way to see
what the generated artifacts look like.

## Try the developer panel

Open <http://127.0.0.1:3000/_keldstone/> in a debug build. The panel runs in the
same process, reads the route catalog, and can test requests without a proxy.
It is mounted only in debug builds; a release build must not expose it.

## Checkpoint

- `GET /` returns the starter HTML page.
- `POST /auth/register` and `POST /auth/login` return `200`.
- `GET /auth/me` returns the user when the cookie is sent and `401` without it.
- `keldstone routes` shows the auth routes and the demo `/api/users` route.
- The panel is reachable at `/_keldstone/` while running in debug mode.

## What you learned

You now have a real application shell with three independent concerns:

1. **State** (`AppState`), starting with the SQLx database handle.
2. **Layers** (`CookieManager`, `Sessions`, `AuthLayer`) that enrich each
   request.
3. **Routes** that turn typed inputs and extensions into responses.

The next chapter adds a migration, an owner-scoped model, and the first
protected bookmark endpoint.

[Back to the learning path](README.md) · [Next: model bookmarks and list them](02-model-and-list.md)
