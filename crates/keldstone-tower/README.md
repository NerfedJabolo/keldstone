# keldstone-tower

Opt-in adapters between Keldstone raw routes and buffered Tower services.

Keldstone's core crate stays Tower-free. This companion crate adds two bridges:

- **Forward:** mount a Tower `Service<http::Request<Full<Bytes>>>` as a Keldstone
  raw route handler or application middleware.
- **Reverse:** expose a Keldstone `App` as a Tower
  `Service<http::Request<B>>` for embedding in a Tower/hyper server.

Both directions use buffered bodies. Streaming request/response bodies,
WebSocket upgrades, gRPC transports, and trailers are not transparently bridged
in this first slice.

## Installation

```toml
[dependencies]
keldstone-tower = "1.5.1"
tower = "0.5"
http = "1"
http-body-util = "0.1"
bytes = "1"
```

The crate requires `http` 1.x and `tower` 0.5. Enable the optional `http2` and
`http3` features when the reverse adapter must preserve HTTP/2 or HTTP/3 request
versions; by default only HTTP/1.0 and HTTP/1.1 are bridged.

## Forward adapter: Tower service as a Keldstone raw route

`TowerRoute` implements `RawHandler<S>`. The Keldstone method, path, query,
headers, and buffered body become an `http::Request<http_body_util::Full<Bytes>>`.
The service's status and headers are preserved, and its response body is
collected (up to the response limit) into a `keldstone_http::Response`.

```rust
use bytes::Bytes;
use http_body_util::Full;
use keldstone::App;
use keldstone_tower::TowerRoute;
use tower::service_fn;

async fn mount() -> Result<(), keldstone::RouteError> {
    let upstream = service_fn(|request: http::Request<Full<Bytes>>| async move {
        let body = request.into_body().into_inner().unwrap_or_default();
        Ok::<_, std::convert::Infallible>(
            http::Response::builder()
                .status(202)
                .header("x-served-by", "tower")
                .body(Full::new(body))
                .expect("valid response"),
        )
    });

    let mut app = App::new(());
    app.post("/mounted").handle_raw(
        TowerRoute::new(upstream)
            .max_request_body(64 * 1024)
            .max_response_body(256 * 1024),
    )?;
    Ok(())
}
```

Registration works with the normal raw-route entry points:

```rust
app.get("/mounted/{*rest}").handle_raw(TowerRoute::new(service))?;
app = app.fallback(TowerRoute::new(service));
```

`TowerMiddleware` mounts a complete Tower service at the application boundary
instead:

```rust
app = app.layer(TowerMiddleware::new(tower_router));
```

The middleware short-circuits the Keldstone route pipeline (it does not call
`NextHttp`). This is intended for mounting a complete axum/Tower router in front
of Keldstone routes. Applying a Tower `Layer` around the remaining Keldstone route
pipeline is not supported in this slice.

## Reverse adapter: Keldstone app as a Tower service

`KeldstoneService<S>` wraps an `App<S>` (or a shared `Arc<App<S>>`) and implements
`tower::Service<http::Request<B>>` for any `B: http_body::Body`. It buffers the
request body, builds a synthetic Keldstone request, dispatches through the full
app pipeline, and returns `http::Response<Full<Bytes>>`. The service is always
ready and uses `Infallible` as its error type; bridge failures become fixed
Problem Details responses.

```rust
use bytes::Bytes;
use http_body_util::Full;
use keldstone::App;
use keldstone_tower::KeldstoneService;
use tower::Service;

async fn embed(app: App<()>) -> Result<(), Box<dyn std::error::Error>> {
    let mut service = KeldstoneService::new(app)
        .max_request_body(64 * 1024)
        .max_response_body(256 * 1024);

    let request = http::Request::builder()
        .uri("/users/1")
        .body(Full::new(Bytes::new()))?;

    std::future::poll_fn(|cx| service.poll_ready(cx)).await?;
    let response = service.call(request).await?;
    assert!(response.status().is_success());
    Ok(())
}
```

Typical use is handing `KeldstoneService` to a hyper/axum server that expects a
Tower service. The original request target is normalized to its path and query;
the scheme is taken from an absolute-form URI when present. Request headers are
forwarded, but invalid or non-ASCII header values are rejected with
`400 Bad Request`.

## Limits and error mapping

Defaults are 1 MiB per direction. Override them with `BridgeLimits` or the
`max_request_body` / `max_response_body` builders on `TowerRoute`,
`TowerMiddleware`, and `KeldstoneService`. A limit of `0` permits only empty
bodies. There is no unbounded mode.

| Condition | Forward (Tower service as handler) | Reverse (Keldstone app as Tower service) |
| --- | --- | --- |
| Request body above limit | `413 Payload Too Large` | `413 Payload Too Large` |
| Streaming request route / body stream | `501 Not Implemented` | n/a (request bodies are buffered) |
| Invalid target, header conversion, or request body read failure | `400 Bad Request` | `400 Bad Request` |
| Tower readiness, call, or response-body error | `502 Bad Gateway` | n/a (`Infallible` error type) |
| Response body above limit | `502 Bad Gateway` | `502 Bad Gateway` |
| Response body read error | `502 Bad Gateway` | `502 Bad Gateway` |
| HTTP/2 or HTTP/3 request version, features disabled | Mapped from the Keldstone version | `505 HTTP Version Not Supported` |

Error responses use the Keldstone Problem Details shape and fixed titles. The
original Tower error (`Svc::Error`) and any response body that exceeded a limit
are discarded rather than included in the response, so internal details cannot
leak to clients. Response headers from an upstream response are only preserved
when the whole response is bridged successfully.

## Cancellation

No background task is spawned. The forward adapter awaits `poll_ready` and
`call` inside the Keldstone handler future, and the reverse adapter awaits the
Keldstone app future inside the Tower service future. Dropping that future (for
example because of a Keldstone handler timeout, client disconnect, or a
downstream timeout) drops the in-flight Tower service or Keldstone handler future.
The upstream response body is also dropped when a response limit or read error
aborts collection.

## Boundaries of this first slice

- Bodies are buffered. Forward requests are always
  `http::Request<Full<Bytes>>`; Tower response bodies are collected in full
  before a Keldstone response is returned. A streaming Tower response is
  therefore not incremental on the Keldstone side.
- Keldstone raw routes registered with `stream_request_body` are rejected with
  `501 Not Implemented` when mounted through `TowerRoute`, because the adapter
  has no streaming bridge. (The normal Keldstone server still buffers non-streaming
  routes before the handler is called.)
- Streaming Keldstone responses (including SSE and streaming static files) are
  collected by `KeldstoneService` up to the configured limit, not streamed
  incrementally to the Tower caller.
- `101 Switching Protocols` / WebSocket upgrades are not bridged. gRPC
  transports (which normally rely on HTTP/2 streaming and trailers) are not
  supported through this bridge.
- Request and response trailers are ignored. The Tower service sees the
  buffered request body only; Keldstone handlers see the buffered request body and
  headers only.
- Forward requests preserve the original headers, including body-framing
  headers, while the body itself is supplied as a complete `Full<Bytes>` body.
  Services that interpret `Transfer-Encoding` or `Content-Length` as a stream
  protocol should account for that.
- Forward requests use an origin-form URI built from the Keldstone path and query;
  absolute-form target details and per-request TLS state are not carried in the
  `http::Request`.
- The reverse adapter builds its request through Keldstone's synthetic-request
  API. This crate enables the engine's `testing` feature to use that
  constructor; the feature adds no extra dependencies. The peer address and
  arbitrary request extensions are not bridged, and a request target must be
  origin-form (or `*` for `OPTIONS *`).
- The reverse adapter wraps an `App` (or a shared `Arc<App>`), not an
  individual handler function. Mount raw or typed handlers on an app before
  embedding it, because constructing a Keldstone raw context outside the app
  pipeline is not a public operation.
- The forward adapter requires a `Clone + Send + Sync + 'static` Tower service
  (the usual shape for Tower/hyper services); a fresh clone is used per request.

## Verification

```sh
cargo test -p keldstone-tower
cargo clippy -p keldstone-tower --all-targets -- -D warnings
cargo fmt -p keldstone-tower -- --check
RUSTDOCFLAGS="-D warnings" cargo doc -p keldstone-tower --no-deps
```

Tests are offline and use buffered Tower services built with `tower::service_fn`
and small test bodies. They cover status/header/body preservation, service and
readiness error mapping, request and response body limits, streamed Tower
response collection, middleware mounting, reverse round-trips, and cancellation
by dropping the request future.
