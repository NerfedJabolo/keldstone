//! Small, dependency-free `.env` parser used by `keldstone dev` only.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

pub(crate) fn parse(contents: &str) -> Result<BTreeMap<String, String>, String> {
    let mut values = BTreeMap::new();
    for (index, raw_line) in contents.lines().enumerate() {
        let line_number = index + 1;
        let line = raw_line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!(
                "line {line_number}: expected `KEY=value`, `export KEY=value`, or a comment"
            ));
        };
        let key = key.trim();
        if !valid_key(key) {
            return Err(format!(
                "line {line_number}: `{key}` is not a valid environment variable name"
            ));
        }
        let value = parse_value(value.trim_start(), line_number)?;
        values.insert(key.to_owned(), value);
    }
    Ok(values)
}

fn valid_key(key: &str) -> bool {
    let mut characters = key.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn parse_value(raw: &str, line_number: usize) -> Result<String, String> {
    let mut characters = raw.chars().peekable();
    let Some(first) = characters.next() else {
        return Ok(String::new());
    };
    match first {
        '"' => parse_double_quoted(characters, line_number),
        '\'' => parse_single_quoted(characters, line_number),
        _ => {
            let mut value = String::new();
            let mut previous_whitespace = first.is_whitespace();
            value.push(first);
            for character in characters {
                if character == '#' && previous_whitespace {
                    break;
                }
                value.push(character);
                previous_whitespace = character.is_whitespace();
            }
            Ok(value.trim_end().to_owned())
        }
    }
}

fn parse_double_quoted(
    mut characters: impl Iterator<Item = char>,
    line_number: usize,
) -> Result<String, String> {
    let mut value = String::new();
    let mut closed = false;
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                closed = true;
                break;
            }
            '\\' => {
                let Some(escaped) = characters.next() else {
                    return Err(format!(
                        "line {line_number}: unterminated escape in double-quoted value"
                    ));
                };
                match escaped {
                    'n' => value.push('\n'),
                    'r' => value.push('\r'),
                    't' => value.push('\t'),
                    '"' => value.push('"'),
                    '\\' => value.push('\\'),
                    '$' => value.push('$'),
                    other => {
                        value.push('\\');
                        value.push(other);
                    }
                }
            }
            other => value.push(other),
        }
    }
    if !closed {
        return Err(format!(
            "line {line_number}: unterminated double-quoted value"
        ));
    }
    let remainder: String = characters.collect();
    if !valid_remainder(&remainder) {
        return Err(format!(
            "line {line_number}: unexpected characters after a quoted value"
        ));
    }
    Ok(value)
}

fn parse_single_quoted(
    mut characters: impl Iterator<Item = char>,
    line_number: usize,
) -> Result<String, String> {
    let mut value = String::new();
    let mut closed = false;
    for character in characters.by_ref() {
        if character == '\'' {
            closed = true;
            break;
        }
        value.push(character);
    }
    if !closed {
        return Err(format!(
            "line {line_number}: unterminated single-quoted value"
        ));
    }
    let remainder: String = characters.collect();
    if !valid_remainder(&remainder) {
        return Err(format!(
            "line {line_number}: unexpected characters after a quoted value"
        ));
    }
    Ok(value)
}

fn valid_remainder(remainder: &str) -> bool {
    let trimmed = remainder.trim_start();
    trimmed.is_empty() || trimmed.starts_with('#')
}

/// Read a `.env` file. A missing automatically discovered file is not an
/// error; an explicitly requested file must exist.
pub(crate) fn read_file(path: &Path, explicit: bool) -> Result<BTreeMap<String, String>, String> {
    match fs::read_to_string(path) {
        Ok(contents) => parse(&contents)
            .map_err(|error| format!("invalid env file {}: {error}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound && !explicit => Ok(BTreeMap::new()),
        Err(error) => Err(format!("cannot read env file {}: {error}", path.display())),
    }
}

/// Drop file entries that would override an already-set process variable.
pub(crate) fn apply_process_precedence(
    file: &BTreeMap<String, String>,
    is_set: impl Fn(&str) -> bool,
) -> BTreeMap<String, String> {
    file.iter()
        .filter(|(key, _)| !is_set(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_quotes_and_exports() {
        let parsed = parse(
            r#"
# comment
PLAIN=value
SPACED=  value with spaces  
INLINE=value # trailing comment
HASH=value#kept
SINGLE='literal # value'
DOUBLE="line\nquote\"slash\\dollar\$"
EXPORTED=export is only special as a prefix
export EXPORT_PREFIX=value
"#,
        )
        .unwrap();
        assert_eq!(parsed["PLAIN"], "value");
        assert_eq!(parsed["SPACED"], "value with spaces");
        assert_eq!(parsed["INLINE"], "value");
        assert_eq!(parsed["HASH"], "value#kept");
        assert_eq!(parsed["SINGLE"], "literal # value");
        assert_eq!(parsed["DOUBLE"], "line\nquote\"slash\\dollar$");
        assert_eq!(parsed["EXPORTED"], "export is only special as a prefix");
        assert_eq!(parsed["EXPORT_PREFIX"], "value");
    }

    #[test]
    fn rejects_unterminated_and_invalid_values() {
        assert!(parse("A=\"unterminated").is_err());
        assert!(parse("A='unterminated").is_err());
        assert!(parse("A=\"value\" trailing").is_err());
        assert!(parse("NO_EQUALS").is_err());
        assert!(parse("1BAD=value").is_err());
        assert!(parse("=value").is_err());
    }

    #[test]
    fn process_environment_wins_over_file_values() {
        let file = BTreeMap::from([
            ("EXISTING".to_owned(), "file".to_owned()),
            ("MISSING".to_owned(), "file".to_owned()),
        ]);
        let selected = apply_process_precedence(&file, |key| key == "EXISTING");
        assert!(!selected.contains_key("EXISTING"));
        assert_eq!(selected["MISSING"], "file");
    }

    #[test]
    fn missing_files_are_only_errors_when_explicit() {
        let missing =
            std::env::temp_dir().join(format!("keldstone-missing-env-{}.env", std::process::id()));
        let _ = fs::remove_file(&missing);
        assert!(read_file(&missing, false).unwrap().is_empty());
        assert!(read_file(&missing, true).is_err());
    }
}
