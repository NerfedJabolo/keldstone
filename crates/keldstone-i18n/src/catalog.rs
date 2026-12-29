//! Message catalogs and simple named interpolation.

use std::collections::BTreeMap;
use std::fmt;

use crate::Locale;

/// A message catalog with a default locale and per-locale messages.
///
/// Lookups check the requested locale, then the catalog default locale, then
/// return the key itself. Missing entries never panic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog {
    default_locale: Locale,
    messages: BTreeMap<Locale, BTreeMap<String, String>>,
}

impl Catalog {
    /// Create an empty catalog with a default locale.
    pub fn new(default_locale: Locale) -> Self {
        let mut messages = BTreeMap::new();
        messages.insert(default_locale.clone(), BTreeMap::new());
        Self {
            default_locale,
            messages,
        }
    }

    /// Build a catalog from app-provided locale/message maps.
    ///
    /// Locale keys may be strings or [`Locale`] values. Locale tags are
    /// validated and normalized. Duplicate locales merge, with later messages
    /// replacing earlier ones for the same key.
    pub fn from_messages<I, L, M, K, V>(
        default_locale: Locale,
        messages: I,
    ) -> Result<Self, CatalogError>
    where
        I: IntoIterator<Item = (L, M)>,
        L: AsRef<str>,
        M: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let mut catalog = Self::new(default_locale);
        for (locale, entries) in messages {
            let raw_locale = locale.as_ref();
            let locale = Locale::new(raw_locale).map_err(|_| CatalogError::InvalidLocale {
                locale: raw_locale.to_owned(),
            })?;
            let target = catalog.messages.entry(locale).or_default();
            for (key, message) in entries {
                target.insert(key.into(), message.into());
            }
        }
        Ok(catalog)
    }

    /// Insert or replace one message, returning the previous value.
    pub fn insert_message(
        &mut self,
        locale: Locale,
        key: impl Into<String>,
        message: impl Into<String>,
    ) -> Option<String> {
        self.messages
            .entry(locale)
            .or_default()
            .insert(key.into(), message.into())
    }

    /// Builder-style form of [`Catalog::insert_message`].
    pub fn with_message(
        mut self,
        locale: Locale,
        key: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        self.insert_message(locale, key, message);
        self
    }

    /// The fallback locale for this catalog.
    pub fn default_locale(&self) -> &Locale {
        &self.default_locale
    }

    /// All locales known to the catalog in deterministic order.
    pub fn locales(&self) -> impl Iterator<Item = &Locale> {
        self.messages.keys()
    }

    /// Borrow the messages defined for one exact locale.
    pub fn messages(&self, locale: &Locale) -> Option<&BTreeMap<String, String>> {
        self.messages.get(locale)
    }

    /// Look up a message only in the requested locale.
    pub fn message(&self, locale: &Locale, key: &str) -> Option<&str> {
        self.messages.get(locale)?.get(key).map(String::as_str)
    }

    /// Look up a message with fallback: requested locale, then catalog default,
    /// then the key itself.
    pub fn translate<'a>(&'a self, locale: &Locale, key: &'a str) -> &'a str {
        self.message(locale, key)
            .or_else(|| self.message(&self.default_locale, key))
            .unwrap_or(key)
    }

    /// Look up a message and interpolate `{name}` placeholders.
    pub fn translate_with(&self, locale: &Locale, key: &str, args: &[(&str, &str)]) -> String {
        interpolate(self.translate(locale, key), args)
    }

    /// Parse a JSON catalog with the structure
    /// `{"default_locale": "en", "messages": {"en": {"key": "text"}}}`.
    #[cfg(feature = "json")]
    pub fn from_json(json: &str) -> Result<Self, CatalogError> {
        let file: CatalogFile =
            serde_json::from_str(json).map_err(|error| CatalogError::Parse(error.to_string()))?;
        file.into_catalog()
    }

    /// Parse a TOML catalog with the structure
    /// `default_locale = "en"` and `[messages.en] key = "text"`.
    #[cfg(feature = "toml")]
    pub fn from_toml(toml: &str) -> Result<Self, CatalogError> {
        let file: CatalogFile =
            toml::from_str(toml).map_err(|error| CatalogError::Parse(error.to_string()))?;
        file.into_catalog()
    }
}

/// A catalog could not be constructed from serialized or provided messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogError {
    /// A locale key was not a valid locale tag.
    InvalidLocale {
        /// The rejected locale tag.
        locale: String,
    },
    /// A JSON or TOML catalog could not be parsed.
    Parse(String),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLocale { locale } => {
                write!(formatter, "invalid catalog locale {locale:?}")
            }
            Self::Parse(message) => write!(formatter, "invalid catalog: {message}"),
        }
    }
}

impl std::error::Error for CatalogError {}

#[cfg(any(feature = "json", feature = "toml"))]
#[derive(serde::Deserialize)]
struct CatalogFile {
    default_locale: String,
    messages: BTreeMap<String, BTreeMap<String, String>>,
}

#[cfg(any(feature = "json", feature = "toml"))]
impl CatalogFile {
    fn into_catalog(self) -> Result<Catalog, CatalogError> {
        let default_locale =
            Locale::new(&self.default_locale).map_err(|_| CatalogError::InvalidLocale {
                locale: self.default_locale,
            })?;
        Catalog::from_messages(default_locale, self.messages)
    }
}

/// Replace simple `{name}` placeholders in a template.
///
/// Placeholder names contain ASCII letters, digits, or underscores. Unknown
/// placeholders and malformed braces are left unchanged. This is intentionally
/// not a plural, date, number, or full ICU formatting engine.
pub fn interpolate(template: &str, args: &[(&str, &str)]) -> String {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        output.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else {
            output.push('{');
            rest = after_open;
            continue;
        };
        let name = &after_open[..close];
        if is_placeholder_name(name)
            && let Some((_, value)) = args.iter().find(|(key, _)| *key == name)
        {
            output.push_str(value);
        } else {
            output.push('{');
            output.push_str(name);
            output.push('}');
        }
        rest = &after_open[close + 1..];
    }
    output.push_str(rest);
    output
}

fn is_placeholder_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(tag: &str) -> Locale {
        Locale::new(tag).expect("valid test locale")
    }

    fn sample_catalog() -> Catalog {
        Catalog::new(locale("en"))
            .with_message(locale("en"), "greeting", "Hello {name}")
            .with_message(locale("en"), "only_en", "English only")
            .with_message(locale("fr"), "greeting", "Bonjour {name}")
    }

    #[test]
    fn requested_locale_then_default_locale_then_key() {
        let catalog = sample_catalog();
        assert_eq!(
            catalog.translate(&locale("fr"), "greeting"),
            "Bonjour {name}"
        );
        assert_eq!(catalog.translate(&locale("fr"), "only_en"), "English only");
        assert_eq!(catalog.translate(&locale("fr"), "missing"), "missing");
        assert_eq!(catalog.translate(&locale("de"), "greeting"), "Hello {name}");
        assert_eq!(
            catalog.translate_with(&locale("fr"), "greeting", &[("name", "Ada")]),
            "Bonjour Ada"
        );
        assert_eq!(
            catalog.translate_with(&locale("fr"), "missing", &[("name", "Ada")]),
            "missing"
        );
    }

    #[test]
    fn missing_keys_and_locales_never_panic() {
        let catalog = Catalog::new(locale("en"));
        assert_eq!(catalog.translate(&locale("zz"), "absent.key"), "absent.key");
        assert_eq!(
            catalog.translate_with(&locale("zz"), "absent.key", &[("name", "Ada")]),
            "absent.key"
        );
        let empty_args: &[(&str, &str)] = &[];
        assert_eq!(
            catalog.translate_with(&locale("en"), "absent", empty_args),
            "absent"
        );
    }

    #[test]
    fn interpolation_handles_known_unknown_and_malformed_placeholders() {
        assert_eq!(
            interpolate("Hello {name}, welcome to {place}!", &[("name", "Ada")]),
            "Hello Ada, welcome to {place}!"
        );
        assert_eq!(interpolate("No placeholders", &[]), "No placeholders");
        assert_eq!(interpolate("{", &[("name", "Ada")]), "{");
        assert_eq!(interpolate("a { broken", &[]), "a { broken");
        assert_eq!(interpolate("{}", &[]), "{}");
        assert_eq!(interpolate("{not-valid}", &[]), "{not-valid}");
        assert_eq!(interpolate("{name}{name}", &[("name", "A")]), "AA");
        assert_eq!(interpolate("{{name}}", &[("name", "A")]), "{{name}}");
    }

    #[test]
    fn catalogs_build_from_app_maps_and_builders() {
        let default = locale("en");
        let messages = BTreeMap::from([
            (
                default.clone(),
                BTreeMap::from([("greeting".to_owned(), "Hello {name}".to_owned())]),
            ),
            (
                locale("fr"),
                BTreeMap::from([("greeting".to_owned(), "Bonjour {name}".to_owned())]),
            ),
        ]);
        let catalog = Catalog::from_messages(default.clone(), messages).unwrap();
        assert_eq!(catalog.locales().count(), 2);
        assert!(catalog.locales().any(|locale| locale == &default));
        assert_eq!(
            catalog.translate_with(&locale("fr"), "greeting", &[("name", "Ada")]),
            "Bonjour Ada"
        );

        let catalog = Catalog::from_messages(
            locale("en"),
            [("en", [("key", "value")]), ("FR", [("key", "valeur")])],
        )
        .unwrap();
        assert_eq!(catalog.translate(&locale("fr"), "key"), "valeur");
        assert!(Catalog::from_messages(locale("en"), [("en_US", [("key", "value")])]).is_err());

        let catalog = Catalog::new(locale("en")).with_message(locale("en"), "key", "first");
        assert_eq!(catalog.message(&locale("en"), "key"), Some("first"));
        assert_eq!(catalog.message(&locale("fr"), "key"), None);
    }

    #[cfg(feature = "json")]
    #[test]
    fn json_catalog_loads_and_validates() {
        let catalog = Catalog::from_json(
            r#"{
                "default_locale": "en",
                "messages": {
                    "en": {"greeting": "Hello {name}", "only_en": "English only"},
                    "fr": {"greeting": "Bonjour {name}"}
                }
            }"#,
        )
        .unwrap();
        assert_eq!(
            catalog.translate_with(&locale("fr"), "greeting", &[("name", "Ada")]),
            "Bonjour Ada"
        );
        assert_eq!(catalog.translate(&locale("fr"), "only_en"), "English only");
        assert!(Catalog::from_json("{not json").is_err());
        assert!(Catalog::from_json(r#"{"default_locale": "en_US", "messages": {}}"#).is_err());
        assert!(Catalog::from_json(r#"{"default_locale": "en"}"#).is_err());
    }

    #[cfg(feature = "toml")]
    #[test]
    fn toml_catalog_loads_and_validates() {
        let catalog = Catalog::from_toml(
            r#"
                default_locale = "en"

                [messages.en]
                greeting = "Hello {name}"
                only_en = "English only"

                [messages.fr]
                greeting = "Bonjour {name}"
            "#,
        )
        .unwrap();
        assert_eq!(
            catalog.translate_with(&locale("fr"), "greeting", &[("name", "Ada")]),
            "Bonjour Ada"
        );
        assert_eq!(catalog.translate(&locale("fr"), "only_en"), "English only");
        assert!(Catalog::from_toml("default_locale = ").is_err());
        assert!(Catalog::from_toml("default_locale = \"en_US\"\n[messages]").is_err());
    }

    #[cfg(all(feature = "json", feature = "toml"))]
    #[test]
    fn json_and_toml_load_the_same_catalog() {
        let json = Catalog::from_json(
            r#"{
                "default_locale": "en",
                "messages": {
                    "en": {"greeting": "Hello {name}"},
                    "fr": {"greeting": "Bonjour {name}"}
                }
            }"#,
        )
        .unwrap();
        let toml = Catalog::from_toml(
            r#"
                default_locale = "en"
                [messages.en]
                greeting = "Hello {name}"
                [messages.fr]
                greeting = "Bonjour {name}"
            "#,
        )
        .unwrap();
        assert_eq!(json, toml);
    }
}
