# Fuzzing

Coverage-guided fuzz targets for the HTTP/1.1 parser, chunked decoder, query
decoder, route pattern parser, Keldstone's HTTP/2 semantic conversion,
WebSocket handshake validation, SAML metadata parsing, multipart parsing,
cookie/HMAC/signed-URL verification, outbound URL policy, and static-file/local
storage path normalization.

The targets live outside the main Cargo workspace. They use the
`keldstone-http/fuzz` feature for internal parser entry points, the internal
`fuzz` feature on `keldstone`, `keldstone-storage`, and
`keldstone-http-client` for narrow path, cookie, and policy entry points, and
the public `keldstone/multipart`, `keldstone-storage/signed-upload`, and
`keldstone-webhook` APIs. They require a nightly Rust toolchain and
`cargo-fuzz`:

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked

cargo check --manifest-path fuzz/Cargo.toml --bins

cd fuzz
cargo +nightly fuzz run request_head -- -max_total_time=60
cargo +nightly fuzz run chunked_body -- -max_total_time=60
cargo +nightly fuzz run query_and_route -- -max_total_time=60
cargo +nightly fuzz run http2_semantics -- -max_total_time=60
cargo +nightly fuzz run websocket_handshake -- -max_total_time=60
cargo +nightly fuzz run saml_metadata -- -max_total_time=60
cargo +nightly fuzz run multipart_parser -- -max_total_time=60
cargo +nightly fuzz run crypto_tokens -- -max_total_time=60
cargo +nightly fuzz run url_policy -- -max_total_time=60
cargo +nightly fuzz run path_normalization -- -max_total_time=60
```

`http2_semantics` covers Keldstone-owned HTTP/2 request conversion (header
normalization and span construction, target classification, Host/authority
comparison, Expect parsing) and response-header sanitization. It does not
re-fuzz the upstream h2/rustls framing, HPACK, or TLS implementations.

`websocket_handshake` covers upgrade request validation, subprotocol selection,
the 101 response construction, and the managed-session handshake path without
opening a socket.

`saml_metadata` exercises the `samael` XML metadata parser with the pinned
SP-only feature set. It does not fetch IdP metadata or verify signatures.

`multipart_parser` calls the public `MultipartForm::from_content_type_and_body`
entry point with arbitrary content types and bodies, plus fixed framing for
field and file parts carrying fuzzed payloads. It varies the total, part,
field, and part-count limits and part names, filenames, and content types.
Spooling to temporary files is disabled by raising `memory_threshold`, so the
target stays side-effect-free.

`crypto_tokens` verifies arbitrary webhook signatures
(`keldstone-webhook::verify_signature` and
`verify_timestamped_signature`) and v2 storage upload/download tokens
(`keldstone-storage::signed_upload::verify_upload_at` and
`verify_download_at`) with explicit times. It also signs and verifies tokens
derived from the same input so the valid decode and expiry paths are reached,
and parses a Cookie header to verify signed and private cookies through
Keldstone's cookie jar with fixed current and previous keys. No network,
filesystem, or system-clock access is involved.

`url_policy` parses the first input line as a URL and treats the following
lines as resolver answers, then evaluates `UrlPolicy::public_only`,
`allow_private`, and `allow_host` through a deterministic in-process resolver.
A fixed public address and an empty answer set are also exercised. It checks
the redirect downgrade rule and compares the same-origin decision against
scheme/host/effective-port on two input URLs. No DNS lookup, socket, or reqwest
client is created.

`path_normalization` runs the same relative-path normalization used by
`StaticFiles` and the storage key/prefix validators exposed by
`keldstone-storage`'s `fuzz` feature. Assertions check that normalized static
paths contain only normal components and that validated keys cannot escape a
root, and that validated prefixes cannot escape a root. It performs no
filesystem writes; canonicalization and symlink containment are covered by the
existing tests.

Generated corpora, artifacts, and coverage directories are ignored. A crash
artifact is reproducible with:

```sh
cargo +nightly fuzz run <target> artifacts/<target>/<artifact>
```
