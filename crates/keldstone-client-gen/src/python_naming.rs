//! Deterministic conversion from contract names to Python identifiers.

use crate::naming;

const PYTHON_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// Whether a candidate identifier is a reserved Python keyword.
pub(crate) fn is_keyword(value: &str) -> bool {
    PYTHON_KEYWORDS.contains(&value)
}

/// Whether a generated name is already a valid, non-keyword Python identifier.
pub(crate) fn is_identifier(value: &str) -> bool {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
        && !is_keyword(value)
}

/// Convert a wire field name to a Python dataclass field identifier.
pub(crate) fn field_identifier(value: &str) -> String {
    let mut identifier = naming::to_snake_case(value);
    if identifier.is_empty() {
        identifier.push_str("field");
    }
    if identifier
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_digit())
    {
        identifier.insert_str(0, "field_");
    }
    if is_keyword(&identifier) {
        identifier.push('_');
    }
    identifier
}

/// Convert an operation id to a Python client method identifier.
pub(crate) fn method_identifier(value: &str) -> String {
    let mut identifier = naming::to_snake_case(value);
    if identifier.is_empty() {
        identifier.push_str("call");
    }
    if identifier
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_digit())
    {
        identifier.insert_str(0, "call_");
    }
    if is_keyword(&identifier) {
        identifier.push('_');
    }
    identifier
}

/// Convert a string enum value to a Python enum member identifier.
pub(crate) fn enum_member_identifier(value: &str) -> String {
    let mut identifier = naming::to_pascal_case(value);
    if identifier.is_empty() {
        identifier.push_str("Value");
    }
    if !identifier
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic())
    {
        identifier.insert_str(0, "Value");
    }
    if is_keyword(&identifier) {
        identifier.push('_');
    }
    identifier
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_identifiers_handle_keywords_and_digits() {
        assert_eq!(field_identifier("class"), "class_");
        assert_eq!(field_identifier("getUser"), "get_user");
        assert_eq!(field_identifier("2fa"), "field_2fa");
        assert_eq!(method_identifier("class"), "class_");
        assert_eq!(method_identifier("123start"), "call_123start");
        assert_eq!(enum_member_identifier("none"), "None_");
        assert_eq!(enum_member_identifier("true"), "True_");
        assert_eq!(enum_member_identifier("in-progress"), "InProgress");
        assert_eq!(enum_member_identifier("2fa"), "Value2fa");
    }
}
