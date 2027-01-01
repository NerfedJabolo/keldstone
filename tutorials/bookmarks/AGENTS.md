# bookmarks agent guide

- HTTP app: `src/lib.rs`, server binary: `src/main.rs`.
- Background worker: `src/bin/worker.rs`; job admin: `src/bin/jobs.rs`.
- Run checks from the repository root with `cargo test -p bookmarks` and
  `cargo clippy -p bookmarks --all-targets -- -D warnings`; inside a generated
  standalone project use `cargo check`, `cargo test`, and `keldstone routes`.
- Auth routes live under `/auth` and use the fixed SQLx auth store; configure
  session/cookie keys and a mailer for production.
- Never commit `.env` secrets or log credentials.
