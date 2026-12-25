use serde::Deserialize;

use super::*;

fn query(raw: &str) -> QueryParams {
    parse_query(Some(raw)).expect("valid query")
}

#[test]
fn parses_query_values_with_escapes_repeats_and_plus() {
    let params = query("page=2&tag=a&tag=b&q=hello+world&pct=%2F%3F&empty=");
    let empty_path = PathParams::new();
    let raw = RawInput::new(&empty_path, &params, b"");

    assert_eq!(raw.parse_query::<u32>("page").unwrap(), 2);
    assert_eq!(
        raw.parse_query::<Vec<String>>("tag").unwrap(),
        vec!["a".to_owned(), "b".to_owned()]
    );
    assert_eq!(raw.parse_query::<String>("q").unwrap(), "hello world");
    assert_eq!(raw.parse_query::<String>("pct").unwrap(), "/?");
    assert_eq!(raw.parse_query::<String>("empty").unwrap(), "");
    assert_eq!(raw.parse_query::<Option<u32>>("missing").unwrap(), None);
}

#[test]
fn query_parsing_reports_missing_duplicate_and_invalid_values() {
    let params = query("id=1&id=2&bad=nope");
    let empty_path = PathParams::new();
    let raw = RawInput::new(&empty_path, &params, b"");

    let missing = raw.parse_query::<u32>("page").unwrap_err();
    assert_eq!(missing.pointer(), "#/query/page");
    assert_eq!(missing.code(), "missing");

    let duplicate = raw.parse_query::<u32>("id").unwrap_err();
    assert_eq!(duplicate.pointer(), "#/query/id");
    assert_eq!(duplicate.code(), "duplicate");

    let invalid = raw.parse_query::<u32>("bad").unwrap_err();
    assert_eq!(invalid.pointer(), "#/query/bad");
    assert_eq!(invalid.code(), "invalid");

    assert_eq!(
        raw.parse_query::<Option<u32>>("id").unwrap_err().code(),
        "duplicate"
    );
}

#[test]
fn malformed_query_encoding_is_reported_at_the_query_part() {
    let error = parse_query(Some("x=%G1")).unwrap_err();
    assert_eq!(error.pointer(), "#/query");
    assert_eq!(error.code(), "invalid_encoding");

    let error = parse_query(Some("x=%FF")).unwrap_err();
    assert_eq!(error.pointer(), "#/query");
    assert_eq!(error.code(), "invalid_encoding");
}

#[test]
fn decodes_path_captures_but_does_not_treat_plus_as_space() {
    let names = vec!["id".to_owned(), "name".to_owned()];
    let params = decode_path_params(&names, &["a%2Fb", "hello+world"]).unwrap();
    let empty_query = QueryParams::new();
    let raw = RawInput::new(&params, &empty_query, b"");

    assert_eq!(raw.parse_path::<String>("id").unwrap(), "a/b");
    assert_eq!(raw.parse_path::<String>("name").unwrap(), "hello+world");
    assert_eq!(raw.parse_path::<Option<u64>>("other").unwrap(), None);
}

#[test]
fn path_and_query_pointers_are_json_pointer_escaped() {
    let mut path = PathParams::new();
    path.push("a/b~c", "not-a-number");
    let empty_query = QueryParams::new();
    let raw = RawInput::new(&path, &empty_query, b"");

    let error = raw.parse_path::<u32>("missing").unwrap_err();
    assert_eq!(error.pointer(), "#/path/missing");
    let error = raw.parse_path::<u32>("a/b~c").unwrap_err();
    assert_eq!(error.pointer(), "#/path/a~1b~0c");
}

#[derive(Debug, Deserialize, PartialEq)]
struct Item {
    name: String,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Payload {
    items: Vec<Item>,
}

#[test]
fn decodes_json_body() {
    let value: Payload = decode_json_body(br#"{"items":[{"name":"a"},{"name":"b"}]}"#).unwrap();
    assert_eq!(value.items.len(), 2);
    assert_eq!(value.items[1].name, "b");
}

#[test]
fn json_body_errors_have_body_pointers() {
    let missing = decode_json_body::<Payload>(b"").unwrap_err();
    assert_eq!(missing.pointer(), "#/body");
    assert_eq!(missing.code(), "missing");

    let syntax = decode_json_body::<Payload>(b"{").unwrap_err();
    assert_eq!(syntax.pointer(), "#/body");
    assert_eq!(syntax.code(), "invalid_json");

    let nested =
        decode_json_body::<Payload>(br#"{"items":[{"name":"a"},{"name":5}]}"#).unwrap_err();
    assert_eq!(nested.pointer(), "#/body/items/1/name");
    assert_eq!(nested.code(), "invalid_value");

    let trailing = decode_json_body::<Payload>(br#"{"items":[]} trailing"#).unwrap_err();
    assert_eq!(trailing.pointer(), "#/body");
    assert_eq!(trailing.code(), "invalid_json");
}

#[test]
fn unit_contract_has_no_inputs() {
    assert!(<() as Input>::PATH_FIELDS.is_empty());
    assert!(<() as Input>::QUERY_FIELDS.is_empty());
    const { assert!(!<() as Input>::HAS_BODY) };
    let path = PathParams::new();
    let query = QueryParams::new();
    let raw = RawInput::new(&path, &query, b"ignored");
    assert_eq!(<() as Input>::decode(raw).unwrap(), ());
}
