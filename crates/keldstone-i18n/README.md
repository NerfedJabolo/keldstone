# keldstone-i18n

Small opt-in internationalization companion for Keldstone: bounded
`Accept-Language` negotiation, JSON/TOML/app-map message catalogs, simple named
interpolation, request extensions, and additive helpers for Problem Details,
auth-session email, and template handlers.

## Features

- `json` (default): `Catalog::from_json`.
- `toml` (default): `Catalog::from_toml`.
- Locale negotiation, catalogs built from maps, middleware, and Problem Details
  helpers are always available.

Existing crates do not depend on this crate unless they opt in. The auth-session
and templates integrations are optional features (`i18n`) and depend on this
crate with `default-features = false`; enable the catalog loaders directly on
this crate when you want to read JSON or TOML files.

## Locale negotiation

```rust
use keldstone_i18n::{AcceptLanguage, Locale, LocaleNegotiator};

let available = [
    Locale::new("en").unwrap(),
    Locale::new("fr").unwrap(),
];
let accept = AcceptLanguage::parse("fr-CA;q=0.9, en;q=0.5, *;q=0.1");
assert_eq!(accept.negotiate(&available).unwrap().as_str(), "fr");

let negotiator = LocaleNegotiator::new(Locale::new("en").unwrap(), available);
assert_eq!(negotiator.negotiate(Some("de;q=0.9")).as_str(), "en");
```

Semantics:

- Ranges are ordered by descending quality value; header order preserves ties.
- Exact tags win over a base-language fallback, which wins over a more specific
  available tag (`fr` matches available `fr-CA`; preference `fr-CA` matches
  available `fr`).
- Wildcards match the first available locale that is not excluded, at the
  wildcard's quality position.
- An explicit `q=0` range excludes matching locales. A more specific positive
  range can override a broader zero (`en;q=0, en-US;q=1` accepts `en-US`).
- Malformed ranges, parameters, or quality values are skipped, not fatal.
- Parsing inspects at most 2048 bytes and 32 ranges. Locale tags are limited to
  35 bytes, 8 subtags, and 8 bytes per subtag. Non-UTF-8 header values are
  skipped.
- An absent, unusable, or unsupported header falls back to the negotiator's
  default locale.

## Request extensions

`LocaleMiddleware` negotiates from all `Accept-Language` header values and
inserts a `Locale` extension. `I18nMiddleware` additionally inserts an `I18n`
bundle containing the shared catalog and locale.

```rust
use std::sync::Arc;
use keldstone::App;
use keldstone_i18n::{Catalog, I18n, I18nMiddleware};

let catalog = Arc::new(Catalog::from_json(include_str!("i18n.json"))?);
let app = App::new(state).layer(I18nMiddleware::new(Arc::clone(&catalog)));
```

```rust
use keldstone::Ctx;
use keldstone::Text;
use keldstone_i18n::I18n;

async fn greeting(ctx: Ctx<(), AppState>) -> Text<String> {
    let i18n = ctx.extensions().get::<I18n>().expect("i18n middleware");
    Text(i18n.translate_with("greeting", &[("name", "Ada")]))
}
```

For locale negotiation without a catalog, use
`LocaleMiddleware::new(default, available)` or
`LocaleMiddleware::from_catalog(&catalog)`. Both middleware insert `Locale`;
only `I18nMiddleware` inserts `I18n`.

## Catalogs

JSON:

```json
{
  "default_locale": "en",
  "messages": {
    "en": { "greeting": "Hello {name}" },
    "fr": { "greeting": "Bonjour {name}" }
  }
}
```

TOML:

```toml
default_locale = "en"

[messages.en]
greeting = "Hello {name}"

[messages.fr]
greeting = "Bonjour {name}"
```

In-code catalogs use `Catalog::new(default)` plus `with_message` /
`insert_message`, or `Catalog::from_messages(default, messages)` with
app-provided locale and message maps. Locale tags in catalogs are validated and
normalized.

Lookup order is requested locale, catalog default locale, then the key itself:

```rust
let greeting = catalog.translate_with(&locale, "greeting", &[("name", "Ada")]);
let fallback = catalog.translate(&locale, "missing.key"); // "missing.key"
```

Interpolation replaces simple `{name}` placeholders where the name contains
ASCII letters, digits, or underscores. Unknown placeholders and malformed braces
are preserved. Empty or missing messages never panic.

## Problem Details

`ProblemDetailsI18n` is an extension trait for the framework's `ProblemDetails`
type:

```rust
use keldstone::http::StatusCode;
use keldstone::ProblemDetails;
use keldstone_i18n::ProblemDetailsI18n;

let problem = ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found")
    .with_instance("/items/42")
    .localized_detail(
        &catalog,
        &locale,
        "problem.not_found.detail",
        &[("id", "42")],
    );
```

`localized_detail` replaces only `detail`. `localized_title` rebuilds the
problem with a localized `title` while preserving status, type URI, detail,
instance, and validation issues. Missing keys use the catalog fallback and
ultimately the key. Validation issue messages themselves are not rewritten.

## Auth-session email

Enable `keldstone-auth-session`'s optional `i18n` feature and install a catalog:

```rust
use std::sync::Arc;
use keldstone_i18n::{Catalog, LocaleMiddleware};

let catalog = Arc::new(catalog);
let service = AuthService::new(store)
    .with_mailer(mailer)
    .with_i18n(Arc::clone(&catalog));
let app = App::new(state).layer(LocaleMiddleware::from_catalog(&catalog));
AuthRouter::new(Arc::new(service)).mount(&mut app)?;
```

When the `i18n` feature is enabled, the built-in routes pass the negotiated
`keldstone_i18n::Locale` extension to the email renderer. Without a `Locale`
extension or `with_i18n`, behavior is unchanged: existing methods and routes
use the historical English copy.

| Key | Default English value |
| --- | --- |
| `auth.email.verify.subject` | `Verify your email` |
| `auth.email.verify.body` | `Open {url} to verify this address.` |
| `auth.email.reset.subject` | `Reset your password` |
| `auth.email.reset.body` | `Open {url} to reset this password.` |
| `auth.email.magic_link.subject` | `Your sign-in link` |
| `auth.email.magic_link.body` | `Open {url} to sign in.` |

`{url}` is the complete action URL (the configured public URL plus the token
query). `AuthEmailKind::subject_key` and `body_key` expose these keys. A custom
renderer can implement `AuthEmailTemplates` and be installed with
`AuthService::with_email_templates`. Service methods also expose
`*_with_locale` variants for background work that selects a locale itself.

When `with_i18n` is installed, missing keys follow catalog fallback rules
(requested locale, catalog default, then the key); they do not fall back to the
built-in English strings. Include English defaults in the catalog if that is
desired.

## Template helper

Enable `keldstone-templates`'s optional `i18n` feature:

```rust
use std::sync::Arc;
use keldstone_templates::i18n::{Catalog, Locale, TemplateMessages};

let messages = TemplateMessages::new(Arc::clone(&catalog), locale);
let greeting = messages.translate_with("greeting", &[("name", "Ada")]);
```

`TemplateMessages` stores a shared `Catalog` and `Locale`; `translate` and
`translate_with` apply the same fallback and interpolation rules. Free functions
`translate`, `translate_with`, and `interpolate` are also available, and the
module re-exports `Catalog` and `Locale`. The helper is engine-agnostic: insert
the resulting strings into an Askama or MiniJinja view model.

## Verification

```sh
cargo test -p keldstone-i18n
cargo test -p keldstone-i18n --no-default-features
cargo clippy -p keldstone-i18n --all-targets --all-features -- -D warnings
cargo doc -p keldstone-i18n --no-deps --all-features
```

## Limitations

- No ICU, plural, gender, number, date, or list formatting engine.
- No template-engine-native filters/functions; only the helper APIs above.
- No automatic translation of framework-generated Problem Details titles/details
  or validation issue messages; call the helper at the point you construct the
  response.
- `Accept-Language` is the only locale source. Cookie, query, and user-profile
  preferences are application-owned. No `Content-Language` response header is
  added.
- Catalog lookups do not add base-language fallback beyond what negotiation
  selects; fallback is requested locale, then catalog default, then key.
- Catalogs are immutable in-memory data with no file watching or hot reload.
- Negotiation caps are fixed at 2048 header bytes and 32 ranges; extra input is
  ignored.
