# keldstone-config

Layered typed configuration for Keldstone applications: merge TOML files, apply
environment overrides, resolve secret placeholders through pluggable sources,
and deserialize into application-owned serde types. The optional `reload`
feature adds a last-known-good `ConfigHandle` with background polling.

This crate is not a schema validator or a file watcher. Deserialization is
serde's, and the application chooses which files exist at startup.

## Cargo features

| Feature | Adds |
| --- | --- |
| `reload` | Tokio-backed `ConfigHandle::spawn_polling`. |

There are no default features.

## Quick start

```rust
use keldstone_config::{ConfigLoader, EnvSecrets, FileSecrets};

let settings: Settings = ConfigLoader::new()
    .add_file("config/default.toml")
    .add_optional_file("config/local.toml")
    .env_prefix("KELDSTONE")
    .secret_source(FileSecrets::new("/run/secrets"))
    .secret_source(EnvSecrets::new())
    .load()?;
```

`Settings` is an application type deriving `serde::Deserialize`. Use
`SecretString` for secret fields so `Debug` and `Display` print
`SecretString(<redacted>)` / `<redacted>`; call `expose_secret()` only when a
client library needs the value.

Precedence and resolution:

1. Files are merged in the order added. Later files win, including nested
   tables. A required `add_file` that cannot be read fails; an optional file is
   included only if it exists when the builder is called.
2. Environment overrides are applied after files. With `env_prefix("KELDSTONE")`,
   `KELDSTONE__server__port=8080` sets `server.port`; `__` splits nested fields
   and segment names are lowercased. Values are parsed as TOML literals when
   possible and otherwise kept as strings. Without an env prefix, environment
   overrides are disabled.
3. `${secret:name}` placeholders are resolved after environment overrides,
   consulting secret sources in the order added. The first source that returns
   a value wins. A missing secret fails the load and names only the secret,
   never a value.

## Secret sources

`EnvSecrets` reads `name` or `PREFIX<name>` (when constructed with a prefix)
from the process environment. `FileSecrets::new(root)` reads files beneath one
root and rejects absolute or traversal names. `StaticSecrets` is for tests,
and `SecretChain` tries sources in order. Implement `SecretSource` for a
secret manager or Vault client.

`SecretString` redacts formatting, but its `Serialize` implementation emits the
real value. Do not serialize whole settings structures containing secrets;
pass `expose_secret()` only to the receiving client. Do not log `ConfigLoader`
values either: it derives `Debug` over its secret sources, so a source's
`Debug` representation (for example, `StaticSecrets`) can contain raw values.

## Reload

```rust
use std::sync::Arc;
use std::time::Duration;

use keldstone_config::{ConfigHandle, ConfigLoader};

let loader = ConfigLoader::new()
    .add_file("config/default.toml")
    .env_prefix("KELDSTONE");
let handle = Arc::new(ConfigHandle::<Settings>::new(loader)?);
let _task = handle.spawn_polling(Duration::from_secs(30));
let current = handle.current(); // Arc<Settings>
```

`ConfigHandle::new` performs the initial load. `reload()` swaps in a new value
only when loading succeeds; a failed reload keeps the last good value and
records the error for `last_error()`. `spawn_polling` requires the `reload`
feature and a Tokio runtime. Polling uses a fixed interval and re-runs the
complete load each time; it is not an OS file watcher or event-driven notifier.

## Guarantees and limits

- Errors from file and TOML reading name the path but not file contents;
  deserialization failures use a fixed message, and missing-secret errors name
  only the secret. No error interpolates a secret value.
- The loader reads the process environment at load time. There is no dotenv
  parsing, command-line provider, remote config service, or schema validation
  beyond serde.
- Unknown fields are governed by serde (`deny_unknown_fields` is your choice);
  this crate does not add a separate schema.
- Files are read synchronously by `load`. `reload` performs synchronous I/O on
  the polling task; choose an interval appropriate for the filesystem.
- A reload does not invalidate values already cloned or held by consumers.
  Applications must read `current()` again after a reload to observe changes.
- `SecretString` protects formatting, not serialization or memory. It is not a
  secret-manager integration by itself.

## Documentation

- [Secrets and test fixtures](../../docs/cookbook.md#secrets-and-test-fixtures)
  and [developer workflow companions](../../docs/integrations.md#developer-workflow-companions).
- [Batteries and feature reference](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-stack`](../keldstone-stack) — optional `AppContext` wiring with
  configuration.
- [`keldstone`](../keldstone) — the application facade; this crate is not
  re-exported by it.
- [`keldstone-flags`](../keldstone-flags) — runtime feature flags, separate from
  configuration reload.
