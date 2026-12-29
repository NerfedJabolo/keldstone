//! Locale tags and bounded `Accept-Language` negotiation.

use std::fmt;
use std::str::FromStr;

/// Maximum bytes inspected from the combined `Accept-Language` header.
pub const MAX_ACCEPT_LANGUAGE_BYTES: usize = 2048;

/// Maximum number of language ranges parsed from one request.
pub const MAX_LANGUAGE_RANGES: usize = 32;

const MAX_SUBTAGS: usize = 8;
const MAX_TAG_BYTES: usize = 35;
const MAX_SUBTAG_BYTES: usize = 8;

/// A locale tag was empty or malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleError {
    tag: String,
}

impl LocaleError {
    /// The rejected input.
    pub fn tag(&self) -> &str {
        &self.tag
    }
}

impl fmt::Display for LocaleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid locale tag {:?}", self.tag)
    }
}

impl std::error::Error for LocaleError {}

/// A normalized locale tag such as `en` or `fr-ca`.
///
/// Tags are ASCII lowercase, use `-` between subtags, and are validated as a
/// bounded BCP 47-like tag. Comparison and negotiation are case-insensitive
/// because both sides are normalized when constructed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Locale {
    tag: String,
}

impl Locale {
    /// Parse and normalize a locale tag.
    pub fn new(tag: impl AsRef<str>) -> Result<Self, LocaleError> {
        Self::parse(tag.as_ref())
    }

    /// Parse and normalize a locale tag.
    pub fn parse(tag: &str) -> Result<Self, LocaleError> {
        let tag = tag.trim();
        let normalized = normalize_tag(tag).ok_or_else(|| LocaleError {
            tag: tag.to_owned(),
        })?;
        Ok(Self { tag: normalized })
    }

    /// Whether `tag` is a well-formed locale tag.
    pub fn is_valid(tag: &str) -> bool {
        normalize_tag(tag.trim()).is_some()
    }

    /// The normalized tag, for example `fr-ca`.
    pub fn as_str(&self) -> &str {
        &self.tag
    }

    /// The primary language subtag, for example `fr`.
    pub fn primary(&self) -> &str {
        self.tag
            .split_once('-')
            .map_or(self.tag.as_str(), |(primary, _)| primary)
    }
}

impl AsRef<str> for Locale {
    fn as_ref(&self) -> &str {
        &self.tag
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.tag)
    }
}

impl FromStr for Locale {
    type Err = LocaleError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

fn normalize_tag(tag: &str) -> Option<String> {
    if tag.is_empty() || tag.len() > MAX_TAG_BYTES {
        return None;
    }
    let mut normalized = String::with_capacity(tag.len());
    let mut subtags = 0usize;
    for (index, subtag) in tag.split('-').enumerate() {
        subtags += 1;
        if subtags > MAX_SUBTAGS
            || subtag.is_empty()
            || subtag.len() > MAX_SUBTAG_BYTES
            || !subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            return None;
        }
        if index == 0 && !subtag.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return None;
        }
        if index > 0 {
            normalized.push('-');
        }
        normalized.push_str(&subtag.to_ascii_lowercase());
    }
    Some(normalized)
}

/// A parsed `Accept-Language` header.
///
/// Parsing is bounded to [`MAX_ACCEPT_LANGUAGE_BYTES`] bytes and
/// [`MAX_LANGUAGE_RANGES`] ranges. Malformed ranges, parameters, or quality
/// values are skipped instead of failing the whole request. Ranges are ordered
/// by descending quality value with header order preserving ties. Explicit
/// `q=0` ranges exclude matching available locales.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcceptLanguage {
    /// Positive preferences in descending quality order.
    positive: Vec<Preference>,
    /// Explicit `q=0` exclusions.
    excluded: Vec<Range>,
}

impl AcceptLanguage {
    /// Parse one header value with the default bounds.
    pub fn parse(value: &str) -> Self {
        Self::parse_bounded(value, MAX_ACCEPT_LANGUAGE_BYTES)
    }

    /// Parse one header value, inspecting at most `max_bytes` bytes.
    pub fn parse_bounded(value: &str, max_bytes: usize) -> Self {
        let bounded = truncate_bounded(value, max_bytes);
        let mut positive = Vec::new();
        let mut excluded = Vec::new();
        let mut parsed_ranges = 0usize;
        for item in bounded.split(',') {
            if parsed_ranges >= MAX_LANGUAGE_RANGES {
                break;
            }
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            let Some((range, quality)) = parse_preference(item) else {
                continue;
            };
            parsed_ranges += 1;
            if quality == 0 {
                excluded.push(range);
            } else {
                positive.push(Preference { range, quality });
            }
        }
        positive.sort_by_key(|preference| std::cmp::Reverse(preference.quality));
        Self { positive, excluded }
    }

    /// Parse and combine several header values in wire order.
    pub fn from_header_values<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let mut combined = String::new();
        for value in values {
            if combined.len() >= MAX_ACCEPT_LANGUAGE_BYTES {
                break;
            }
            if !combined.is_empty() {
                combined.push(',');
            }
            let remaining = MAX_ACCEPT_LANGUAGE_BYTES.saturating_sub(combined.len());
            let end = floor_char_boundary(value, remaining);
            combined.push_str(&value[..end]);
        }
        Self::parse(&combined)
    }

    /// Whether no ranges were parsed.
    pub fn is_empty(&self) -> bool {
        self.positive.is_empty() && self.excluded.is_empty()
    }

    /// Choose the best available locale for these preferences.
    ///
    /// Exact tags win over base-language fallbacks, which win over more
    /// specific available tags. Available order breaks ties within one match
    /// quality. A wildcard range matches the first available locale that is not
    /// excluded. Returns `None` when nothing is acceptable.
    pub fn negotiate<'a>(&self, available: &'a [Locale]) -> Option<&'a Locale> {
        if available.is_empty() {
            return None;
        }
        for preference in &self.positive {
            match &preference.range {
                Range::Wildcard => {
                    let candidate = available
                        .iter()
                        .find(|candidate| !self.is_excluded(candidate, WILDCARD_RANK));
                    if let Some(candidate) = candidate {
                        return Some(candidate);
                    }
                }
                Range::Locale(range) => {
                    let mut best: Option<(&Locale, (u8, usize))> = None;
                    for candidate in available {
                        let Some(rank) = match_rank(range, candidate) else {
                            continue;
                        };
                        if self.is_excluded(candidate, rank) {
                            continue;
                        }
                        if best.is_none_or(|(_, best_rank)| rank > best_rank) {
                            best = Some((candidate, rank));
                        }
                    }
                    if let Some((candidate, _)) = best {
                        return Some(candidate);
                    }
                }
            }
        }
        None
    }

    fn is_excluded(&self, candidate: &Locale, matched: (u8, usize)) -> bool {
        self.excluded.iter().any(|exclusion| {
            let rank = match exclusion {
                Range::Wildcard => Some(WILDCARD_RANK),
                Range::Locale(range) => match_rank(range, candidate),
            };
            rank.is_some_and(|rank| rank >= matched)
        })
    }
}

/// Choose a request locale from `Accept-Language` with a default fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocaleNegotiator {
    default: Locale,
    available: Vec<Locale>,
}

impl LocaleNegotiator {
    /// Create a negotiator from a default and the locales the app supports.
    ///
    /// Duplicate available locales are ignored; the first occurrence wins.
    pub fn new(default: Locale, available: impl IntoIterator<Item = Locale>) -> Self {
        let mut locales = Vec::new();
        for locale in available {
            if !locales.contains(&locale) {
                locales.push(locale);
            }
        }
        Self {
            default,
            available: locales,
        }
    }

    /// Create a negotiator from a catalog's default and available locales.
    pub fn from_catalog(catalog: &crate::Catalog) -> Self {
        Self::new(
            catalog.default_locale().clone(),
            catalog.locales().cloned().collect::<Vec<_>>(),
        )
    }

    /// The fallback locale.
    pub fn default_locale(&self) -> &Locale {
        &self.default
    }

    /// The supported locales in preference order.
    pub fn available(&self) -> &[Locale] {
        &self.available
    }

    /// Choose a locale from parsed preferences, falling back to the default.
    pub fn select<'a>(&'a self, accept: &AcceptLanguage) -> &'a Locale {
        accept.negotiate(&self.available).unwrap_or(&self.default)
    }

    /// Choose a locale from one raw header value.
    pub fn negotiate(&self, accept_language: Option<&str>) -> Locale {
        let Some(header) = accept_language else {
            return self.default.clone();
        };
        self.select(&AcceptLanguage::parse(header)).clone()
    }

    /// Choose a locale from several raw header values in wire order.
    pub fn negotiate_values<'a>(&self, values: impl IntoIterator<Item = &'a str>) -> Locale {
        let accept = AcceptLanguage::from_header_values(values);
        self.select(&accept).clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Range {
    Wildcard,
    Locale(Locale),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Preference {
    range: Range,
    quality: u16,
}

const WILDCARD_RANK: (u8, usize) = (0, 0);

fn parse_preference(item: &str) -> Option<(Range, u16)> {
    let mut segments = item.split(';');
    let raw_range = segments.next()?.trim();
    if raw_range.is_empty() {
        return None;
    }
    let range = if raw_range == "*" {
        Range::Wildcard
    } else {
        Range::Locale(Locale::parse(raw_range).ok()?)
    };
    let mut quality = 1000u16;
    for parameter in segments.take(MAX_SUBTAGS) {
        let parameter = parameter.trim();
        let Some((name, value)) = parameter.split_once('=') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("q") {
            quality = parse_quality(value)?;
            break;
        }
    }
    Some((range, quality))
}

fn parse_quality(value: &str) -> Option<u16> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (value, ""),
    };
    if (whole != "0" && whole != "1")
        || fraction.len() > 3
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || (whole == "1" && fraction.bytes().any(|byte| byte != b'0'))
    {
        return None;
    }
    let mut quality = if whole == "1" { 1000u16 } else { 0 };
    if !fraction.is_empty() {
        let mut scaled = 0u16;
        for byte in fraction.bytes() {
            scaled = scaled * 10 + u16::from(byte - b'0');
        }
        for _ in fraction.len()..3 {
            scaled *= 10;
        }
        quality += scaled;
    }
    (quality <= 1000).then_some(quality)
}

fn match_rank(range: &Locale, candidate: &Locale) -> Option<(u8, usize)> {
    let range = range.as_str();
    let candidate_tag = candidate.as_str();
    if range == candidate_tag {
        return Some((3, 0));
    }
    if range
        .strip_prefix(candidate_tag)
        .is_some_and(|rest| rest.starts_with('-'))
    {
        return Some((2, candidate_tag.len()));
    }
    if candidate_tag
        .strip_prefix(range)
        .is_some_and(|rest| rest.starts_with('-'))
    {
        return Some((1, usize::MAX - candidate_tag.len()));
    }
    None
}

fn floor_char_boundary(value: &str, max_bytes: usize) -> usize {
    if max_bytes >= value.len() {
        return value.len();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn truncate_bounded(value: &str, max_bytes: usize) -> &str {
    &value[..floor_char_boundary(value, max_bytes)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locales(tags: &[&str]) -> Vec<Locale> {
        tags.iter()
            .map(|tag| Locale::new(*tag).expect("valid test locale"))
            .collect()
    }

    fn negotiated<'a>(header: &str, available: &'a [Locale]) -> Option<&'a str> {
        AcceptLanguage::parse(header)
            .negotiate(available)
            .map(Locale::as_str)
    }

    #[test]
    fn locale_normalizes_case_and_rejects_malformed_tags() {
        assert_eq!(Locale::new(" FR-ca ").unwrap().as_str(), "fr-ca");
        assert_eq!(Locale::new("zh-Hans-CN").unwrap().primary(), "zh");
        assert!(Locale::new("en_US").is_err());
        assert!(Locale::new("en--US").is_err());
        assert!(Locale::new("").is_err());
        assert!(Locale::new("123").is_err());
        assert!(Locale::new("en-").is_err());
        assert!(Locale::new("en-abcdefghi").is_err());
        assert!(Locale::is_valid("en-US"));
    }

    #[test]
    fn negotiation_orders_by_quality_with_header_order_ties() {
        let available = locales(&["en", "fr", "de"]);
        assert_eq!(
            negotiated("de;q=0.5, fr;q=0.9, en;q=0.8", &available),
            Some("fr")
        );
        assert_eq!(
            negotiated("de;q=0.9, fr;q=0.8, en;q=0.7", &available),
            Some("de")
        );
        // Equal quality preserves the order in the header.
        assert_eq!(negotiated("en;q=0.8, fr;q=0.8", &available), Some("en"));
        assert_eq!(negotiated("fr;q=0.8, en;q=0.8", &available), Some("fr"));
        assert_eq!(negotiated("fr;q=0", &available), None);
    }

    #[test]
    fn negotiation_falls_back_across_subtags() {
        let available = locales(&["en", "fr"]);
        assert_eq!(negotiated("fr-CA, en;q=0.5", &available), Some("fr"));
        assert_eq!(negotiated("fr-BE;q=0.9", &available), Some("fr"));

        let available = locales(&["en", "fr-CA"]);
        assert_eq!(negotiated("fr;q=0.9", &available), Some("fr-ca"));
        assert_eq!(negotiated("fr-CA;q=0.9", &available), Some("fr-ca"));

        let available = locales(&["zh-Hans", "en"]);
        assert_eq!(negotiated("zh-Hans-CN", &available), Some("zh-hans"));

        let available = locales(&["en", "fr"]);
        assert_eq!(negotiated("fr-CA;q=0, fr;q=0.5", &available), Some("fr"));
        assert_eq!(negotiated("fr;q=0, en;q=0", &available), None);
    }

    #[test]
    fn wildcard_uses_quality_order_and_available_order() {
        let available = locales(&["en", "fr"]);
        assert_eq!(negotiated("de;q=0.9, *;q=0.5", &available), Some("en"));
        assert_eq!(negotiated("de;q=0.5, *;q=0.9", &available), Some("en"));
        assert_eq!(negotiated("*;q=0.5, de;q=0.9", &available), Some("en"));
        assert_eq!(negotiated("*;q=0", &available), None);
        assert_eq!(negotiated("*", &available), Some("en"));
        assert_eq!(negotiated("*;q=0.5", &[]), None);
    }

    #[test]
    fn explicit_zero_excludes_more_specific_negative_matches() {
        let available = locales(&["en", "fr"]);
        assert_eq!(negotiated("en;q=0, *;q=0.5", &available), Some("fr"));

        let available = locales(&["en-US"]);
        assert_eq!(negotiated("en;q=0, *;q=0.5", &available), None);
        assert_eq!(negotiated("en;q=0, en-US;q=1", &available), Some("en-us"));

        let available = locales(&["en-US", "en"]);
        assert_eq!(negotiated("en-US;q=0, en;q=1", &available), Some("en"));
    }

    #[test]
    fn malformed_ranges_and_parameters_are_skipped_safely() {
        let available = locales(&["en", "fr"]);
        assert_eq!(
            negotiated(";;;, en;q=abc, fr;q=0.5, !!!", &available),
            Some("fr")
        );
        assert_eq!(negotiated("en;q=1.5, fr;q=0.5", &available), Some("fr"));
        assert_eq!(negotiated("en;q=0.1234, fr;q=0.5", &available), Some("fr"));
        assert_eq!(negotiated("en_US, fr", &available), Some("fr"));
        assert_eq!(negotiated("nonsense", &available), None);
        assert!(AcceptLanguage::parse(";;;").is_empty());
        // Quality values are case-insensitive parameters.
        assert_eq!(negotiated("en;Q=0.2, fr;q=0.8", &available), Some("fr"));
    }

    #[test]
    fn parsing_is_bounded_and_case_insensitive() {
        let available = locales(&["en-US", "fr"]);
        assert_eq!(
            negotiated("FR-ca;q=0.9, EN-us;q=0.4", &available),
            Some("fr")
        );

        // Only the first MAX_ACCEPT_LANGUAGE_BYTES are inspected.
        let filler = "x".repeat(MAX_ACCEPT_LANGUAGE_BYTES);
        let bounded = format!("fr;q=0.9, {filler}, en;q=0.8");
        assert_eq!(negotiated(&bounded, &available), Some("fr"));

        // Extra ranges beyond the cap are ignored.
        let many = (0..MAX_LANGUAGE_RANGES + 5)
            .map(|_| "de;q=0.1")
            .collect::<Vec<_>>()
            .join(",");
        let many = format!("{many}, fr;q=0.5");
        assert_eq!(negotiated(&many, &available), None);

        // Huge malformed input is truncated without panicking.
        let huge = "fr;q=0.9,".repeat(10_000);
        assert_eq!(negotiated(&huge, &available), Some("fr"));
    }

    #[test]
    fn header_values_are_combined_in_order() {
        let accept = AcceptLanguage::from_header_values(["fr;q=0.5", "en;q=0.9"]);
        let available = locales(&["en", "fr"]);
        assert_eq!(accept.negotiate(&available).unwrap().as_str(), "en");
    }

    #[test]
    fn negotiator_defaults_and_wildcard_selection() {
        let negotiator =
            LocaleNegotiator::new(Locale::new("en").unwrap(), locales(&["en", "fr", "en"]));
        assert_eq!(negotiator.available().len(), 2);
        assert_eq!(negotiator.negotiate(None).as_str(), "en");
        assert_eq!(negotiator.negotiate(Some("fr;q=0.9")).as_str(), "fr");
        assert_eq!(negotiator.negotiate(Some("de;q=0.9")).as_str(), "en");
        assert_eq!(negotiator.negotiate(Some("*")).as_str(), "en");
        assert_eq!(
            negotiator
                .negotiate_values(["fr;q=0.4", "de;q=0.9"])
                .as_str(),
            "fr"
        );
    }
}
