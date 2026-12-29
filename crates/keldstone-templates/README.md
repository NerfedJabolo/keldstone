# keldstone-templates

Official template-engine response helpers for Keldstone.

- `askama`: `Askama<T>` turns a compile-time `askama::Template` into an
  `IntoResponse` value.
- `minijinja`: `Templates` wraps a MiniJinja environment and renders typed
  contexts into HTML responses.
- `assets`: Vite manifest and development-tag helpers.
- `i18n`: catalog lookup and `{name}` interpolation helpers for template
  handlers.

All features are opt-in. The default feature set is empty.

## Template engines

```rust
use keldstone_templates::Templates;

let mut templates = Templates::new();
templates.add_template("page", "<h1>Hello {{ name }}</h1>")?;
let html = templates.render("page", &serde_json::json!({ "name": "Ada" }))?;
```

Askama responses use `Askama(page)`. Rendering failures map to a generic safe
`500` problem response.

## Template messages (optional)

Enable the `i18n` feature to expose engine-independent catalog helpers:

```rust
use std::sync::Arc;
use keldstone_templates::i18n::{Catalog, Locale, TemplateMessages};

let en = Locale::new("en")?;
let fr = Locale::new("fr")?;
let catalog = Arc::new(
    Catalog::new(en)
        .with_message(Locale::new("en")?, "greeting", "Hello {name}")
        .with_message(fr.clone(), "greeting", "Bonjour {name}"),
);
let messages = TemplateMessages::new(Arc::clone(&catalog), fr);
let greeting = messages.translate_with("greeting", &[("name", "Ada")]);
```

`TemplateMessages` holds a shared `Catalog` plus a `Locale` and applies the
catalog fallback rules: requested locale, catalog default locale, then the key.
`translate` returns the raw template, while `translate_with` replaces simple
`{name}` placeholders. Free functions `translate`, `translate_with`, and
`interpolate` mirror these helpers, and the module re-exports `Catalog` and
`Locale`.

The helper does not modify MiniJinja or Askama environments; it produces
strings that you insert into view models or serializable contexts. The
`i18n` feature depends on `keldstone-i18n` with `default-features = false`; enable
`keldstone-i18n`'s `json`/`toml` features on your direct dependency when loading
catalogs from files.

## Verification

```sh
cargo test -p keldstone-templates --features askama,minijinja,assets,i18n
cargo clippy -p keldstone-templates --all-targets --features askama,minijinja,assets,i18n -- -D warnings
cargo doc -p keldstone-templates --no-deps --features i18n
```

## Limitations

The i18n helpers are intentionally small: no plural, gender, number, or date
formatting, no template-engine-native translation filter, and no automatic
locale selection. Pair them with `keldstone-i18n`'s `Locale` extension or a locale
stored in your own view model.
