//! Internal `Accept` header parsing shared by content negotiation and the
//! development error page.

/// Splits a comma- or semicolon-separated list on top-level delimiters.
///
/// Delimiters inside quoted strings are ignored so parameter values containing
/// commas or semicolons stay attached to their media range.
fn split_list(value: &str, delimiter: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            _ if character == delimiter && !quoted => {
                parts.push(&value[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&value[start..]);
    parts
}

/// The quality parameter of one media range.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Quality {
    Absent,
    Valid(f32),
    Invalid,
}

/// Parses the `q` parameter of one media range.
///
/// RFC 9110 restricts qvalues to `0`, `1`, and values with up to three
/// fractional digits within that range. Malformed or out-of-range parameters
/// invalidate the media range so callers can ignore it rather than treating
/// `q=1.5` as a stronger preference than `q=1`.
fn quality(entry: &str) -> Quality {
    let mut parameters = split_list(entry, ';').into_iter();
    parameters.next();
    for parameter in parameters {
        let parameter = parameter.trim();
        if parameter.is_empty() {
            continue;
        }
        let Some((name, value)) = parameter.split_once('=') else {
            if parameter.eq_ignore_ascii_case("q") {
                return Quality::Invalid;
            }
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("q") {
            continue;
        }
        let Some(value) = unquote(value.trim()) else {
            return Quality::Invalid;
        };
        return parse_qvalue(value).map_or(Quality::Invalid, Quality::Valid);
    }
    Quality::Absent
}

fn unquote(value: &str) -> Option<&str> {
    if let Some(rest) = value.strip_prefix('"') {
        rest.strip_suffix('"')
    } else if value.contains('"') {
        None
    } else {
        Some(value)
    }
}

fn parse_qvalue(value: &str) -> Option<f32> {
    let (whole, fractional) = match value.split_once('.') {
        Some((whole, fractional)) => (whole, Some(fractional)),
        None => (value, None),
    };
    match whole {
        "0" => {
            let Some(fractional) = fractional else {
                return Some(0.0);
            };
            if fractional.len() > 3 || !fractional.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let mut quality = 0.0_f32;
            let mut scale = 0.1_f32;
            for byte in fractional.bytes() {
                quality += f32::from(byte - b'0') * scale;
                scale /= 10.0;
            }
            Some(quality)
        }
        "1" => {
            if let Some(fractional) = fractional
                && (fractional.len() > 3 || !fractional.bytes().all(|byte| byte == b'0'))
            {
                return None;
            }
            Some(1.0)
        }
        _ => None,
    }
}

/// A parsed media range with a validated quality value.
#[cfg(feature = "dev-errors")]
struct MediaRange<'a> {
    type_: &'a str,
    subtype: &'a str,
    quality: f32,
}

#[cfg(feature = "dev-errors")]
fn parse_accept(value: &str) -> Vec<MediaRange<'_>> {
    let mut ranges = Vec::new();
    for entry in split_list(value, ',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let quality = match quality(entry) {
            Quality::Absent => 1.0,
            Quality::Valid(quality) => quality,
            Quality::Invalid => continue,
        };
        let mut parts = split_list(entry, ';').into_iter();
        let essence = parts.next().unwrap_or_default().trim();
        let Some((type_, subtype)) = essence.split_once('/') else {
            continue;
        };
        let type_ = type_.trim();
        let subtype = subtype.trim();
        if type_.is_empty() || subtype.is_empty() || (type_ == "*" && subtype != "*") {
            continue;
        }
        ranges.push(MediaRange {
            type_,
            subtype,
            quality,
        });
    }
    ranges
}

#[cfg(feature = "dev-errors")]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MediaQuality {
    pub(crate) quality: f32,
    pub(crate) specificity: u8,
}

/// Returns the effective quality and specificity of `target` for an `Accept`
/// header value.
///
/// A missing match, an explicit `q=0`, or a malformed ranged entry yields a
/// zero quality. The most specific matching media range wins, matching RFC
/// 9110.
#[cfg(feature = "dev-errors")]
pub(crate) fn accepted_quality(value: &str, target: &str) -> MediaQuality {
    let Some((target_type, target_subtype)) = target.split_once('/') else {
        return MediaQuality::default();
    };
    let mut best: Option<(u8, f32)> = None;
    for range in parse_accept(value) {
        if !(range.type_ == "*" || range.type_.eq_ignore_ascii_case(target_type)) {
            continue;
        }
        if !(range.subtype == "*" || range.subtype.eq_ignore_ascii_case(target_subtype)) {
            continue;
        }
        let specificity = match (range.type_ == "*", range.subtype == "*") {
            (true, true) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (false, false) => 3,
        };
        let replace = match best {
            None => true,
            Some((best_specificity, best_quality)) => {
                specificity > best_specificity
                    || (specificity == best_specificity && range.quality > best_quality)
            }
        };
        if replace {
            best = Some((specificity, range.quality));
        }
    }
    best.map_or_else(MediaQuality::default, |(specificity, quality)| {
        MediaQuality {
            quality,
            specificity,
        }
    })
}

/// Removes media ranges with invalid quality values from an `Accept` value.
///
/// The negotiator crate evaluates valid ranges, but it parses quality values
/// as floats and therefore accepts out-of-range values such as `q=1.5`. Drop
/// those ranges before negotiation so they cannot outrank a valid preference.
#[cfg(feature = "negotiation")]
pub(crate) fn sanitize_accept(value: &str) -> String {
    split_list(value, ',')
        .into_iter()
        .map(str::trim)
        .filter(|entry| !entry.is_empty() && !matches!(quality(entry), Quality::Invalid))
        .collect::<Vec<_>>()
        .join(", ")
}
