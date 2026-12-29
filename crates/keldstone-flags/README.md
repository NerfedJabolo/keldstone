# keldstone-flags

In-process typed feature flags for Keldstone applications, with deterministic
boolean rules and runtime replacement/reload.

This crate is **not** a hosted flag-management service. It has no network
control plane, no remote SDK, and no background poller. Flag state is local to
each process: loads, replacements, and reloads affect only that process and are
not synchronized between replicas. Applications that need a central control
plane should deliver an updated JSON file or call `replace` from their own
process (for example from a local admin task or deployment hook).

## Static flags

The original immutable loader is unchanged:

```rust
use keldstone_flags::FlagSet;

let flags = FlagSet::from_env("MY_APP_FLAG_")?;
if flags.is_enabled("checkout_v2") {
    // ...
}
```

`FlagSet` reads environment variables, a JSON object of booleans, or an
explicit in-memory map. Existing files such as `{"checkout_v2": true}` continue
to work.

## Runtime store and handle

```rust
use keldstone_flags::{EvaluationContext, FlagStore};

let store = FlagStore::from_file("config/flags.json")?;
let flags = store.handle(); // cheap to clone and share across tasks

let context = EvaluationContext::new()
    .with_subject("user-123")
    .with_tenant("acme");
if flags.evaluate("checkout_v2", &context) {
    // ...
}

// Each call atomically swaps the whole rule set. On failure the previous
// rules stay installed, the error is returned, and last_error() records it.
let _ = flags.reload();
```

`FlagStore` is the process-local runtime container. Clones and `FlagHandle`
values created with `store.handle()` share the same state, so a replacement or
reload through any of them is visible everywhere. `current()` returns an
`Arc<FlagRules>` snapshot for consistent evaluation across multiple flags.

Construction options:

- `FlagStore::from_json`, `from_file`, `from_env`, and `from_flag_set` load a
  starting rule set. Among those, only `from_file` remembers a reload source;
  `from_loader` below also enables `reload()`.
- `FlagStore::from_loader` accepts a custom reload loader. It is called for the
  initial load and on every `reload()`. Loader panics are caught and converted
  to errors.
- `replace(rules)` and `replace_json(json)` install a complete new rule set.
  Invalid JSON is rejected before anything changes.
- `reload()` rereads the configured file or calls the configured loader.
  Without one it returns an error rather than discarding flags.

Environment variables are loaded once because environment reload is not
predefined. For runtime changes, use a file- or loader-backed store, or call
`replace`/`replace_json`.

## Rule format

A file or JSON string is an object keyed by flag name. A value is either a
boolean shorthand or a rule object:

```json
{
  "checkout_v2": {
    "default": false,
    "allow": ["user-123"],
    "deny": ["user-666"],
    "rollout": 25
  },
  "search": true
}
```

A rule object requires a boolean `default` and accepts these optional fields:

- `allow`: array of subject strings that always enable the flag.
- `deny`: array of subject strings that always disable the flag.
- `rollout`: integer from 0 to 100 enabling the flag for that percentage of
  subjects. `0` never enables and `100` always enables.

Unknown fields and invalid values (including a rollout outside 0 to 100) are
rejected with an error. Missing flags evaluate to `false`.

### Evaluation precedence

1. A subject on the deny list is disabled, even if it is also allowed.
2. A subject on the allow list is enabled.
3. If a rollout is configured, the flag is enabled when the rollout bucket for
   the subject is below the percentage. The subject is used when present;
   otherwise the tenant is used as the stickiness key. Without either, the
   rollout falls through to the default.
4. Otherwise the rule's `default` applies.

Allow/deny lists match only the subject; the tenant is not a subject list
entry. A missing subject still gets the default, not an allow-list match.

### Stable rollouts

Rollout buckets use FNV-1a over `(flag, subject)` followed by a SplitMix64
finalizer, reduced modulo 100. The exact algorithm is observable through
`rollout_bucket(flag, subject)`, which returns `0..=99`. It is stable across
processes and releases; changing it would remap existing rollouts and is a
breaking change. The hash is not cryptographic and is only intended for
uniform flag assignment.

## Reload safety

- Rule sets are swapped atomically; readers never observe a partial rule set.
- A read/parse failure, invalid replacement, loader error, or loader panic keeps
  the last-known-good rules, records `last_error()`, and returns the error.
- A successful replacement or reload clears `last_error()`.
- Internal locks recover from poisoning, so a panicking reload cannot make the
  store unusable for later evaluations.
- Concurrent readers and reloads are supported within one process. There is no
  cross-process coordination or persistence; restart from the configured
  source after a process restart.

## Limitations

- In-process only: no hosted UI, API, network control plane, polling scheduler,
  or shared storage.
- No multi-instance synchronization; each process owns its own snapshot.
- No additional targeting rules beyond defaults, subject allow/deny lists, and
  percentage rollouts.
- No audit log or metrics integration in this crate.
