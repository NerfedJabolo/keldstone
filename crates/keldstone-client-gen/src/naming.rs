//! Deterministic conversion from contract names to Rust identifiers.

/// Split a contract name into ASCII words.
///
/// Non-alphanumeric characters are separators, and camel-case transitions are
/// split so `getUser`, `get_user`, and `GetUser` all produce the same words.
pub(crate) fn split_words(value: &str) -> Vec<String> {
    let chars = value.chars().collect::<Vec<_>>();
    let mut words = Vec::new();
    let mut word = String::new();
    for (index, character) in chars.iter().copied().enumerate() {
        if !character.is_ascii_alphanumeric() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        if !word.is_empty() && character.is_ascii_uppercase() {
            let previous = word.chars().last().unwrap_or('a');
            let next_is_lower = chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_lowercase());
            if previous.is_ascii_lowercase()
                || previous.is_ascii_digit()
                || (previous.is_ascii_uppercase() && next_is_lower)
            {
                words.push(std::mem::take(&mut word));
            }
        }
        word.push(character);
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// Convert a contract name to lower snake case.
pub(crate) fn to_snake_case(value: &str) -> String {
    split_words(value)
        .into_iter()
        .map(|word| word.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

/// Convert a contract name to upper camel case.
pub(crate) fn to_pascal_case(value: &str) -> String {
    split_words(value)
        .into_iter()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_ascii_uppercase().to_string();
                    word.push_str(&chars.as_str().to_ascii_lowercase());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<String>()
}

fn is_keyword(value: &str) -> bool {
    matches!(
        value,
        "as" | "break"
            | "const"
            | "continue"
            | "crate"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
            | "async"
            | "await"
            | "dyn"
            | "abstract"
            | "become"
            | "box"
            | "do"
            | "final"
            | "macro"
            | "override"
            | "priv"
            | "typeof"
            | "unsized"
            | "virtual"
            | "yield"
            | "try"
            | "union"
            | "gen"
    )
}

/// Convert a wire field name to a Rust field identifier.
pub(crate) fn field_identifier(value: &str) -> String {
    let mut identifier = to_snake_case(value);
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

/// Convert an operation id to a Rust method identifier.
pub(crate) fn method_identifier(value: &str) -> String {
    let mut identifier = to_snake_case(value);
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

/// Convert an operation id to the base of its generated type names.
pub(crate) fn operation_type_base(value: &str) -> String {
    let base = to_pascal_case(value);
    if base.is_empty() {
        "Operation".to_owned()
    } else if base
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic())
    {
        base
    } else {
        format!("Operation{base}")
    }
}

/// Build the Pascal-case suffix used for a field's generated type names.
pub(crate) fn field_type_fragment(value: &str) -> String {
    let fragment = to_pascal_case(value);
    if fragment.is_empty() {
        "Field".to_owned()
    } else if fragment
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_digit())
    {
        format!("Field{fragment}")
    } else {
        fragment
    }
}

/// Convert a string enum value to a Rust variant identifier.
pub(crate) fn enum_variant_identifier(value: &str) -> String {
    let mut identifier = to_pascal_case(value);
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

/// The conventional CamelCase name for an HTTP status, when known.
pub(crate) fn standard_status_name(status: u16) -> Option<&'static str> {
    Some(match status {
        300 => "MultipleChoices",
        301 => "MovedPermanently",
        302 => "Found",
        303 => "SeeOther",
        304 => "NotModified",
        307 => "TemporaryRedirect",
        308 => "PermanentRedirect",
        400 => "BadRequest",
        401 => "Unauthorized",
        402 => "PaymentRequired",
        403 => "Forbidden",
        404 => "NotFound",
        405 => "MethodNotAllowed",
        406 => "NotAcceptable",
        407 => "ProxyAuthenticationRequired",
        408 => "RequestTimeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "LengthRequired",
        412 => "PreconditionFailed",
        413 => "PayloadTooLarge",
        414 => "UriTooLong",
        415 => "UnsupportedMediaType",
        416 => "RangeNotSatisfiable",
        417 => "ExpectationFailed",
        418 => "ImATeapot",
        421 => "MisdirectedRequest",
        422 => "UnprocessableEntity",
        423 => "Locked",
        424 => "FailedDependency",
        425 => "TooEarly",
        426 => "UpgradeRequired",
        428 => "PreconditionRequired",
        429 => "TooManyRequests",
        431 => "RequestHeaderFieldsTooLarge",
        451 => "UnavailableForLegalReasons",
        500 => "InternalServerError",
        501 => "NotImplemented",
        502 => "BadGateway",
        503 => "ServiceUnavailable",
        504 => "GatewayTimeout",
        505 => "HttpVersionNotSupported",
        506 => "VariantAlsoNegotiates",
        507 => "InsufficientStorage",
        508 => "LoopDetected",
        510 => "NotExtended",
        511 => "NetworkAuthenticationRequired",
        _ => return None,
    })
}

/// Variant name used for a declared error status.
pub(crate) fn error_status_variant(status: u16) -> String {
    match standard_status_name(status) {
        Some(name) => name.to_owned(),
        None => format!("HttpStatus{status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_normalized_consistently() {
        assert_eq!(to_snake_case("getUser"), "get_user");
        assert_eq!(to_snake_case("get_user"), "get_user");
        assert_eq!(to_snake_case("GetUser"), "get_user");
        assert_eq!(to_snake_case("x-api-key"), "x_api_key");
        assert_eq!(to_pascal_case("getUser"), "GetUser");
        assert_eq!(to_pascal_case("HTTP_server"), "HttpServer");
        assert_eq!(operation_type_base("get-user"), "GetUser");
        assert_eq!(field_identifier("type"), "type_");
        assert_eq!(field_identifier("2fa"), "field_2fa");
        assert_eq!(method_identifier("new"), "new");
        assert_eq!(enum_variant_identifier("in-progress"), "InProgress");
        assert_eq!(enum_variant_identifier(""), "Value");
        assert_eq!(error_status_variant(404), "NotFound");
        assert_eq!(error_status_variant(499), "HttpStatus499");
    }

    #[test]
    fn keyword_and_digit_edges_are_handled() {
        assert_eq!(field_identifier("self"), "self_");
        assert_eq!(field_identifier("gen"), "gen_");
        assert_eq!(method_identifier("123start"), "call_123start");
        assert_eq!(operation_type_base("123start"), "Operation123start");
        assert_eq!(enum_variant_identifier("self"), "Self_");
    }
}
