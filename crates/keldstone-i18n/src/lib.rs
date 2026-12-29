//! Small opt-in internationalization companion for Keldstone.
//!
//! The crate provides four pieces that applications compose explicitly:
//!
//! - [`Locale`], [`AcceptLanguage`], and [`LocaleNegotiator`] parse
//!   `Accept-Language` with bounded work, quality values, wildcards, and
//!   base-language fallback.
//! - [`Catalog`] stores per-locale messages loaded from JSON, TOML, or
//!   app-provided maps and supports `{name}` interpolation.
//! - [`LocaleMiddleware`] and [`I18nMiddleware`] insert request extensions;
//!   [`I18n`] pairs a shared catalog with the negotiated locale.
//! - [`ProblemDetailsI18n`] localizes problem detail fields.
//!
//! JSON and TOML loading are enabled by default through the `json` and `toml`
//! features. Disable them with `default-features = false` when catalogs are
//! constructed from app-provided maps.
//!
//! ```
//! use keldstone_i18n::{Catalog, Locale};
//!
//! let default = Locale::new("en").unwrap();
//! let french = Locale::new("fr").unwrap();
//! let catalog = Catalog::new(default)
//!     .with_message(Locale::new("en").unwrap(), "greeting", "Hello {name}")
//!     .with_message(french.clone(), "greeting", "Bonjour {name}");
//!
//! assert_eq!(catalog.translate_with(&french, "greeting", &[("name", "Ada")]), "Bonjour Ada");
//! assert_eq!(catalog.translate(&french, "missing"), "missing");
//! ```

mod catalog;
mod i18n;
mod locale;
mod middleware;
mod problem;

pub use catalog::{Catalog, CatalogError, interpolate};
pub use i18n::I18n;
pub use locale::{
    AcceptLanguage, Locale, LocaleError, LocaleNegotiator, MAX_ACCEPT_LANGUAGE_BYTES,
    MAX_LANGUAGE_RANGES,
};
pub use middleware::{I18nMiddleware, LocaleMiddleware};
pub use problem::ProblemDetailsI18n;
