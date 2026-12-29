//! Localization helpers for RFC 9457 problem details.

use keldstone::ProblemDetails;

use crate::{Catalog, Locale};

/// Extension methods for localizing problem detail fields.
///
/// The helper only replaces the requested field. Type URI, instance, status,
/// validation issues, and any other field remain untouched. Missing keys follow
/// the catalog fallback rules and ultimately use the key itself.
pub trait ProblemDetailsI18n {
    /// Replace the `detail` member with the localized message for `key`.
    fn localized_detail(
        self,
        catalog: &Catalog,
        locale: &Locale,
        key: &str,
        args: &[(&str, &str)],
    ) -> Self;

    /// Rebuild the problem with a localized `title` member.
    fn localized_title(
        self,
        catalog: &Catalog,
        locale: &Locale,
        key: &str,
        args: &[(&str, &str)],
    ) -> Self;
}

impl ProblemDetailsI18n for ProblemDetails {
    fn localized_detail(
        self,
        catalog: &Catalog,
        locale: &Locale,
        key: &str,
        args: &[(&str, &str)],
    ) -> Self {
        self.with_detail(catalog.translate_with(locale, key, args))
    }

    fn localized_title(
        self,
        catalog: &Catalog,
        locale: &Locale,
        key: &str,
        args: &[(&str, &str)],
    ) -> Self {
        let title = catalog.translate_with(locale, key, args);
        let mut localized = ProblemDetails::new(self.status(), title).with_type(self.type_uri());
        if let Some(detail) = self.detail() {
            localized = localized.with_detail(detail);
        }
        if let Some(instance) = self.instance() {
            localized = localized.with_instance(instance);
        }
        if !self.errors().is_empty() {
            localized = localized.with_errors(self.errors().to_vec());
        }
        localized
    }
}
