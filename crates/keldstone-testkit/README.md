# keldstone-testkit

Small test helpers that complement Keldstone's `testing` feature.

```rust
use keldstone_testkit::Testkit;

let mut kit = Testkit::new().unwrap();
kit = kit.with_service("fake mailer");
let context = kit.into_context();
```

`Testkit` owns a temporary directory and an `AppContext<()>` with replaceable
services. `redactions()` returns common patterns for insta snapshot filters so
UUIDs, timestamps, hashes, JWT-like tokens, and numeric IDs do not flap.

Optional features add in-memory SQLite + migration fixtures (`sqlite`), a
captured mail transport (`mail`), memory jobs/storage services, and typed
service overrides. `http` adds `MockUpstream`: an explicit loopback HTTP server
that records requests and serves queued scripted responses/faults. Fake clocks
remain follow-ups.

`RecordedRequest` exposes case-insensitive `header`, `header_str`,
`header_values`, `header_strs`, and `header_contains` helpers; the lookup
methods accept both `&str` and owned `String` header names.
