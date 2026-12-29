# Keldstone Project Review

Date: 2026-12-28

A technical review of **Keldstone** based on an inspection of the workspace, core/companion crates, CLI, TypeScript packages, CI, and documentation.

---

## 1. What Is Genuinely Strong

### Architecture & Dependency Hygiene
- **Disciplined core vs. companion split:** [crates/keldstone/Cargo.toml](../crates/keldstone/Cargo.toml) keeps the default dependency graph lean while offering fine-grained opt-in features (`tls`, `http2`, `http3`, `sessions`, `openapi`, etc.) and pushing heavier application concerns (jobs, mail, auth flows, storage, pub/sub, SeaORM, telemetry, dev panel) into separate `crates/keldstone-*` packages.
- **Clean engine boundary:** [crates/keldstone-http/src/lib.rs](../crates/keldstone-http/src/lib.rs) isolates protocol details behind Keldstone-owned semantic `Request`/`Response` types, and [crates/keldstone-http/src/parser.rs](../crates/keldstone-http/src/parser.rs) is a solid incremental, offset-based HTTP/1.1 parser (`SmallVec`, `memchr`) that remembers scan offsets against slow senders.
- **Zero `unsafe` and virtually zero production `.unwrap()`:** Workspace-wide `unsafe_code = "deny"` in [Cargo.toml](../Cargo.toml#L49-L50) holds across ~64k lines of production Rust, with errors cleanly propagated throughout.
- **Security-first defaults:** Token hashing at rest (`keldstone-auth-session`, `keldstone-auth-api-key`), redacted `SecretString` (`keldstone-config`), loopback-only dev panel (`keldstone-panel`) with CSP guidance, bounded request/response/multipart limits, and safe error surfaces that avoid leaking credentials or bodies.

### Engineering Process & Honesty
- **Unusually rigorous documentation & ADRs:** 52 ADRs under `docs/adr/`, explicit [limitations.md](limitations.md), HTTP/1.1 & HTTP/2 requirement matrices (with automated freshness checks in CI), and `h2spec` conformance + `fuzz/` targets.
- **Intellectual honesty on performance:** Instead of publishing misleading microbenchmarks from a noisy dev laptop, the repo pre-registers dedicated-host protocols ([performance-protocol.md](../benchmarks/performance-protocol.md)) and explicitly marks performance certification as pending in [node-parity-certification.md](node-parity-certification.md).
- **Strong end-to-end typed contract story:** Typed `#[derive(Input)]` + `ApiError` contracts → OpenAPI 3.1 / contract manifests → generated TypeScript client (`packages/client`) + contract diffing (`keldstone contract diff`) + embedded [keldstone-panel](../crates/keldstone-panel/src/lib.rs) make for a cohesive DX.

---

## 2. Concrete Bugs & Security/Reliability Issues Found

These are real issues found in the current code that are worth fixing first:

1. **`bearer_auth` does not prepend `"Bearer "` ([crates/keldstone-http-client/src/lib.rs](../crates/keldstone-http-client/src/lib.rs#L344-L350)):**
   `RequestBuilder::bearer_auth(token)` inserts raw `token` into `Authorization` instead of `format!("Bearer {token}")`. Also, invalid header names/values in `header()` and `bearer_auth()` return `HttpClientError::InvalidUrl` instead of a dedicated `InvalidHeader` variant.
2. **Webhook replay protection can be bypassed ([crates/keldstone-webhook/src/lib.rs](../crates/keldstone-webhook/src/lib.rs#L70-L110)):**
   - `verify()` checks `HMAC(secret, body)` and checks the `timestamp` header separately, **without including the timestamp in the signed payload**. An attacker who captures one valid `(body, signature)` can replay it indefinitely by substituting a fresh `timestamp` header, which also generates a new `"{timestamp}:{signature}"` cache key.
   - The in-memory `seen: BTreeMap<String, Instant>` has **no maximum capacity**, creating an unbounded memory growth vector.
   - `constant_time_eq` ([lib.rs#L147-L155](../crates/keldstone-webhook/src/lib.rs#L147-L155)) is a hand-rolled XOR loop instead of using `subtle::ConstantTimeEq` (already in workspace deps).
3. **Blocking OTLP exporter inside async runtime ([crates/keldstone-telemetry/src/lib.rs](../crates/keldstone-telemetry/src/lib.rs#L87-L140), [Cargo.toml](../crates/keldstone-telemetry/Cargo.toml#L19)):**
   `opentelemetry-otlp` is configured with `reqwest-blocking-client` and wired with `.with_simple_exporter(exporter)` for both traces and logs. In production under Tokio, this performs synchronous blocking HTTP calls on every span/log completion (risking worker-thread stalls or blocking-client panics inside a Tokio runtime). Switching to a batch exporter (`with_batch_exporter`) with an async client is critical for production use.
4. **Timing-based account enumeration on login ([crates/keldstone-auth-session/src/service.rs](../crates/keldstone-auth-session/src/service.rs#L183-L210)):**
   `AuthService::login` returns immediately when an email is unknown or has no `password_hash`, skipping Argon2id. Because Argon2id takes tens of milliseconds, an attacker can reliably distinguish registered password accounts from non-existent or OAuth-only emails. Running a dummy Argon2id verification against a constant dummy hash closes this side channel.
5. **Write amplification on every API-key request ([crates/keldstone-auth-api-key/src/lib.rs](../crates/keldstone-auth-api-key/src/lib.rs#L316)):**
   `verify_inner` awaits `self.store.touch_last_used(id, now)` synchronously on **every** authenticated request. Under high concurrency on SQLite or PostgreSQL, this creates heavy write contention on the API-key row. Consider debouncing/throttling updates (e.g., only update if `now - last_used_at >= 60s`) or making it opt-in/async.
6. **Signed storage token edge cases ([crates/keldstone-storage/src/lib.rs](../crates/keldstone-storage/src/lib.rs#L569-L645)):**
   - `verify_upload` and `verify_download` verify the MAC and return `expires_unix`, but do **not** check whether the token is expired—a footgun for callers assuming `verify_*` enforces expiry.
   - `sign_upload` signs newline-delimited fields and formats pipe-delimited tokens, while `validate_key` does not forbid `\n` or `|` (and `content_type` is unvalidated). Base64url-encoding a structured payload (or rejecting control chars/`|`) plus using `subtle::ConstantTimeEq` avoids delimiter ambiguities.
7. **HTTP client retry behavior ([crates/keldstone-http-client/src/lib.rs](../crates/keldstone-http-client/src/lib.rs#L444-L478)):**
   Retries lack jitter (risking thundering herds), ignore `Retry-After` headers on `429`/`503`, and sleep flat `base_delay` on timeout/transport errors rather than exponential backoff.
8. **CI trigger branch mismatch ([.github/workflows/ci.yml](../.github/workflows/ci.yml#L4-L5)):**
   `ci.yml` triggers pushes on `branches: ["main"]`, while the local git repository's branch is `master`. (If the remote uses `main`, this is fine; if `master`, push CI won't fire.)

---

## 3. What Should Be Added

### Testing & Verification Gaps
- **Companion crate test depth:** Core `keldstone` (185 tests, ~11.3k lines) and `keldstone-http` (136 tests, ~3.1k lines) are well tested, but many newer companion crates are thinly tested:
  - `keldstone-telemetry`: **0 tests**
  - `keldstone-derive`: **0 `trybuild` compile-fail tests** for 1,329 lines of proc-macro code (needed to ensure bad `#[input(...)]` / `#[derive(ApiError)]` attributes emit helpful diagnostics and never panic)
  - `keldstone-auth-api-key`, `keldstone-webhook`, `keldstone-tenancy`, `keldstone-seaorm`, `keldstone-authz-casbin`: **1 test each**
  - `keldstone-audit`, `keldstone-auth-passkey`, `keldstone-flags`, `keldstone-auth-ui`: **2 tests each**
  - `keldstone-http-client`, `keldstone-auth-oauth`, `keldstone-config`: **3 tests each**
  - Adding `bearer_auth`, replay-tampering, expiry, error-path, and concurrency tests here would immediately catch bugs like those in Section 2.
- **Security & supply-chain checks in CI:** Add `cargo-deny` (license/advisory/duplicate-dep audit) and `cargo-semver-checks` (crucial now that crates are at `1.0.0`).
- **MSRV job in CI:** [Cargo.toml](../Cargo.toml#L46) declares `rust-version = "1.89"`, while [ci.yml](../.github/workflows/ci.yml#L17) only tests `1.100.0`. Without an MSRV CI job, edition-2024 / newer-stdlib features (like `let`-chains or newer `Option` methods) can silently break 1.89 compatibility.
- **Dedicated-host benchmark execution:** Run the pre-registered H1 and TLS/HTTP2 benchmark suites on a dedicated Linux machine to close the open performance gate for both Rust and Node.

### Developer Experience & Features
- **Generic structs & crate-path override in `keldstone-derive`:** [crates/keldstone-derive/src/lib.rs](../crates/keldstone-derive/src/lib.rs#L37-L39) currently disallows generics (preventing reusable wrappers like `Paginated<T>`) and hardcodes `::keldstone` (adding `#[input(crate = "...")]` helps downstream wrappers/macros).
- **Webhook secret rotation & pluggable replay store:** Support a list/ring of secrets (like `keldstone`'s session signing-key rotation) and an optional Redis/SQL replay store for multi-instance deployments.
- **Outbound HTTP client hardening:** Add SSRF-safe host/IP filtering option (block loopback/link-local/RFC1918 when calling user-supplied URLs), configurable redirect policy, `Retry-After` support, and full-jitter exponential backoff.
- **Interactive auth completeness:** Add account lockout / per-account login rate limiting hooks, TOTP/MFA support, and automatic session revocation on password reset (verify whether `reset_password` revokes all active sessions).
- **Rust client generator (or OpenAPI-first interoperability):** Right now `keldstone client` requires Node.js + `keldstone-client-gen` and only targets TypeScript. For Rust microservices talking to each other, generating a typed Rust client atop `keldstone-http-client` would be a natural fit.

---

## 4. Maintainability & Strategic Observations

### Refactor Monolithic Files
Several core files have grown very large and would benefit from splitting into focused submodules:
- [crates/keldstone/src/app.rs](../crates/keldstone/src/app.rs): **3,736 lines** (app core, `RouteBuilder`, `TypedRouteBuilder`, `WebSocketRouteBuilder`, `StreamingRouteBuilder`, `Group`, endpoints, metadata, errors all in one file).
- [crates/keldstone/src/manifest.rs](../crates/keldstone/src/manifest.rs): **2,190 lines** across 6 separate versioned struct families (`ContractManifest` through `ContractManifestV6`).
- [crates/keldstone-cli/src/main.rs](../crates/keldstone-cli/src/main.rs): **1,979 lines** (and uses manual arg parsing; consider splitting subcommands cleanly or adopting a lightweight parser if flags keep growing).
- [crates/keldstone-derive/src/lib.rs](../crates/keldstone-derive/src/lib.rs): **1,329 lines** in a single file.

### Surface Area & Version Proliferation Risk
- **36 crates + 6 manifest versions (`v1`–`v6`) in a `1.0.0` workspace:** Shipping `v1` through `v6` manifests simultaneously (each with duplicated structs and exporter flags `--manifest-v3`..`v6`) creates high maintenance overhead. Before publishing to crates.io, consider whether consolidating around one extensible, capability-flagged manifest schema (e.g., `v1` + a single current schema with optional fields) would dramatically reduce code and cognitive load.
- **Keep `README.md` in sync with the workspace:** The workspace table in [README.md](../README.md#L244-L273) currently omits ~14 crates that exist in [Cargo.toml](../Cargo.toml) (`keldstone-cli`, `keldstone-jobs`, `keldstone-mail`, `keldstone-notify`, `keldstone-auth-session`, `keldstone-auth-sqlx`, `keldstone-auth-oauth`, `keldstone-auth-passkey`, `keldstone-pubsub`, `keldstone-storage`, `keldstone-config`, `keldstone-sqlx`, `keldstone-templates`, `keldstone-node-native`). Adding a quick CI check (or generating the table) will prevent doc drift.
- **Clarify `crates/keldstone-node` vs `crates/keldstone-node-native` vs `packages/node`:** Having two unpublished Rust N-API crates alongside the pure-TS `packages/node` is confusing to new contributors; consider moving deprecated/experimental spikes to an `experimental/` directory or clearly marking their status in the workspace table.

### CI Performance & Release Readiness
- **Parallelize CI:** The single `rust` job in [.github/workflows/ci.yml](../.github/workflows/ci.yml#L11-L220) runs ~25 sequential test/clippy/doc/starter/h2spec blocks. Splitting this into parallel jobs (core + protocols, companion crates, starters/CLI, `h2spec`/fuzz/docs) will cut wall-clock feedback time substantially.
- **Pre-publish crate metadata:** As noted in [release.md](release.md), none of the 34 publishable crates yet specify `repository`, `homepage`, `documentation`, `keywords`, or `categories` in `Cargo.toml`. Defining shared `repository`/`homepage` in `[workspace.package]` and adding `keywords`/`categories` per crate will improve crates.io discoverability, and a tool like `release-plz` or `cargo-release` will make coordinating 34 inter-dependent crates far less error-prone than manual ordered publishing.

---

## Suggested Priority Order

1. **Immediate fixes:** `keldstone-http-client` `bearer_auth`, `keldstone-webhook` signed timestamp + bounded replay cache + `subtle`, `keldstone-telemetry` batch async exporter, `keldstone-auth-session` constant-time login dummy hash, `keldstone-storage` expiry enforcement.
2. **Hardening:** Expand unit/integration tests on the thinly-tested companion crates, add `trybuild` tests for `keldstone-derive`, add MSRV + `cargo-deny` + parallelized jobs to CI.
3. **Polish before public launch:** Split `app.rs`/`manifest.rs`/`main.rs`, update the `README.md` crate table, add workspace `repository`/`keywords`/`categories`, and run the dedicated-host benchmarks.
