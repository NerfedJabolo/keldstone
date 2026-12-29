# __PACKAGE__ agent guide

- HTTP app: `src/lib.rs`, server binary: `src/main.rs`.
- Background worker: `src/bin/worker.rs`; job admin: `src/bin/jobs.rs`.
- Run checks with `cargo check`, `cargo test`, and `keldstone routes`.
- Auth routes live under `/auth` and use the fixed SQLx auth store; configure
  session/cookie keys and a mailer for production.
- Never commit `.env` secrets or log credentials.
