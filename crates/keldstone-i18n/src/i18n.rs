//! Request-scoped catalog and locale bundle.

use std::sync::Arc;

use crate::{Catalog, Locale};

/// A shared catalog paired with the negotiated locale for one request.
///
/// [`I18nMiddleware`](crate::I18nMiddleware) inserts this type, together with
/// [`Locale`], into request extensions. Handlers can also construct it directly
/// for background work or tests.
#[derive(Debug, Clone)]
pub struct I18n {
    catalog: Arc<Catalog>,
    locale: Locale,
}

impl I18n {
    /// Pair a shared catalog with a locale.
    pub fn new(catalog: Arc<Catalog>, locale: Locale) -> Self {
        Self { catalog, locale }
    }

    /// The negotiated locale.
    pub fn locale(&self) -> &Locale {
        &self.locale
    }

    /// The shared catalog.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Look up a message with the catalog fallback rules.
    pub fn translate<'a>(&'a self, key: &'a str) -> &'a str {
        self.catalog.translate(&self.locale, key)
    }

    /// Look up a message and interpolate `{name}` placeholders.
    pub fn translate_with(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.catalog.translate_with(&self.locale, key, args)
    }
}
