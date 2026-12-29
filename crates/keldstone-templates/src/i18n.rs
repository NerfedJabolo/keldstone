//! Message catalog lookup and interpolation helpers for template handlers.
//!
//! This module is independent of any template engine. Handlers can call the
//! free functions directly or build [`TemplateMessages`] for one catalog and
//! negotiated locale and pass it to a view model.

use std::sync::Arc;

pub use keldstone_i18n::{Catalog, Locale, interpolate};

/// A shared catalog paired with the locale for one template render.
#[derive(Debug, Clone)]
pub struct TemplateMessages {
    catalog: Arc<Catalog>,
    locale: Locale,
}

impl TemplateMessages {
    /// Create a helper for `catalog` and `locale`.
    pub fn new(catalog: impl Into<Arc<Catalog>>, locale: Locale) -> Self {
        Self {
            catalog: catalog.into(),
            locale,
        }
    }

    /// The locale used for lookup.
    pub fn locale(&self) -> &Locale {
        &self.locale
    }

    /// The shared catalog.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Look up a message using the catalog fallback rules.
    pub fn translate(&self, key: &str) -> String {
        self.catalog.translate(&self.locale, key).to_owned()
    }

    /// Look up and interpolate `{name}` placeholders.
    pub fn translate_with(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.catalog.translate_with(&self.locale, key, args)
    }
}

/// Look up a template message using the catalog fallback rules.
pub fn translate(catalog: &Catalog, locale: &Locale, key: &str) -> String {
    catalog.translate(locale, key).to_owned()
}

/// Look up and interpolate a template message.
pub fn translate_with(
    catalog: &Catalog,
    locale: &Locale,
    key: &str,
    args: &[(&str, &str)],
) -> String {
    catalog.translate_with(locale, key, args)
}
