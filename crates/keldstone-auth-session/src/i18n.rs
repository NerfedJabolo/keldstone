//! Optional `keldstone-i18n` authentication email templates.

use std::sync::Arc;

use keldstone_i18n::{Catalog, Locale};

use crate::mail::{AuthEmailContent, AuthEmailKind, AuthEmailTemplates};

/// Authentication email templates backed by a `keldstone-i18n` catalog.
///
/// The negotiated locale selects the message. Catalog fallback rules apply:
/// requested locale, catalog default locale, then the message key. A malformed
/// locale tag falls back to the catalog default.
#[derive(Debug, Clone)]
pub struct I18nAuthEmailTemplates {
    catalog: Arc<Catalog>,
}

impl I18nAuthEmailTemplates {
    /// Create templates from a shared catalog.
    pub fn new(catalog: impl Into<Arc<Catalog>>) -> Self {
        Self {
            catalog: catalog.into(),
        }
    }

    /// Borrow the catalog.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }
}

impl AuthEmailTemplates for I18nAuthEmailTemplates {
    fn render(&self, kind: AuthEmailKind, locale: Option<&str>, url: &str) -> AuthEmailContent {
        let locale = locale
            .and_then(|tag| Locale::new(tag).ok())
            .unwrap_or_else(|| self.catalog.default_locale().clone());
        let subject = self
            .catalog
            .translate_with(&locale, kind.subject_key(), &[]);
        let text = self
            .catalog
            .translate_with(&locale, kind.body_key(), &[("url", url)]);
        AuthEmailContent::new(subject, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Arc<Catalog> {
        let en = Locale::new("en").expect("locale");
        let fr = Locale::new("fr").expect("locale");
        Arc::new(
            Catalog::new(en.clone())
                .with_message(
                    en.clone(),
                    "auth.email.magic_link.subject",
                    "Your sign-in link",
                )
                .with_message(
                    en.clone(),
                    "auth.email.magic_link.body",
                    "Open {url} to sign in.",
                )
                .with_message(
                    fr.clone(),
                    "auth.email.magic_link.subject",
                    "Votre lien de connexion",
                ),
        )
    }

    #[test]
    fn renders_requested_locale_and_falls_back_per_message() {
        let templates = I18nAuthEmailTemplates::new(catalog());
        let french = templates.render(
            AuthEmailKind::MagicLink,
            Some("fr"),
            "https://example.test/magic?token=t",
        );
        assert_eq!(french.subject, "Votre lien de connexion");
        // The body is missing in French, so it falls back to the catalog default.
        assert_eq!(
            french.text,
            "Open https://example.test/magic?token=t to sign in."
        );
    }

    #[test]
    fn malformed_and_missing_locales_use_the_catalog_default() {
        let templates = I18nAuthEmailTemplates::new(catalog());
        for locale in [None, Some("not_a_locale"), Some("de")] {
            let content = templates.render(
                AuthEmailKind::MagicLink,
                locale,
                "https://example.test/magic?token=t",
            );
            assert_eq!(content.subject, "Your sign-in link");
            assert_eq!(
                content.text,
                "Open https://example.test/magic?token=t to sign in."
            );
        }
    }

    #[test]
    fn missing_catalog_keys_fall_back_to_the_key() {
        let templates = I18nAuthEmailTemplates::new(catalog());
        let content = templates.render(
            AuthEmailKind::EmailVerification,
            Some("fr"),
            "https://example.test/verify?token=t",
        );
        assert_eq!(content.subject, "auth.email.verify.subject");
        assert_eq!(content.text, "auth.email.verify.body");
    }
}
