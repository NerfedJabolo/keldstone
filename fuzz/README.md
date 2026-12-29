# Fuzzing

Coverage-guided fuzz targets for the HTTP/1.1 parser, chunked decoder, query
decoder, route pattern parser, Keldstone's HTTP/2 semantic conversion, and
WebSocket handshake validation.

The targets live outside the main Cargo workspace and use the
`keldstone-http/fuzz` feature for internal parser entry points. They require a
nightly Rust toolchain and `cargo-fuzz`:

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked

cd fuzz
cargo +nightly fuzz run request_head -- -max_total_time=60
cargo +nightly fuzz run chunked_body -- -max_total_time=60
cargo +nightly fuzz run query_and_route -- -max_total_time=60
cargo +nightly fuzz run http2_semantics -- -max_total_time=60
cargo +nightly fuzz run websocket_handshake -- -max_total_time=60
```

`http2_semantics` covers Keldstone-owned HTTP/2 request conversion (header
normalization and span construction, target classification, Host/authority
comparison, Expect parsing) and response-header sanitization. It does not
re-fuzz the upstream h2/rustls framing, HPACK, or TLS implementations.

`websocket_handshake` covers upgrade request validation, subprotocol selection,
the 101 response construction, and the managed-session handshake path without
opening a socket.

Generated corpora, artifacts, and coverage directories are ignored. A crash
artifact is reproducible with:

```sh
cargo +nightly fuzz run <target> artifacts/<target>/<artifact>
```
