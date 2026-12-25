# Fuzzing

Coverage-guided fuzz targets for the HTTP/1.1 parser, chunked decoder, query
decoder, and route pattern parser.

The targets live outside the main Cargo workspace and use the
`rustify-http/fuzz` feature for internal parser entry points. They require a
nightly Rust toolchain and `cargo-fuzz`:

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked

cd fuzz
cargo +nightly fuzz run request_head -- -max_total_time=60
cargo +nightly fuzz run chunked_body -- -max_total_time=60
cargo +nightly fuzz run query_and_route -- -max_total_time=60
```

Generated corpora, artifacts, and coverage directories are ignored. A crash
artifact is reproducible with:

```sh
cargo +nightly fuzz run <target> artifacts/<target>/<artifact>
```
