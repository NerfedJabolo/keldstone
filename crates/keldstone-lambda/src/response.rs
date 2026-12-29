//! Buffered API Gateway response mapping.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderName, StatusCode};
use keldstone::ResponseHeaders;
use serde_json::{Map, Value};

/// The API Gateway event shape that determines the serialized response keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LambdaResponseFormat {
    /// HTTP API payload format 2.0.
    HttpApiV2,
    /// REST API Lambda proxy integration.
    RestApiV1,
}

/// A buffered response ready to be returned from a Lambda handler.
///
/// The response retains the API Gateway format of the event that produced it.
/// Serialize it with [`LambdaResponse::to_value`] or [`serde::Serialize`] to
/// obtain the JSON document a Lambda runtime should return:
///
/// - HTTP API v2 uses `headers` (duplicate non-cookie values comma-joined) and
///   a top-level `cookies` array for `set-cookie` values.
/// - REST API v1 uses `headers` with the first value and `multiValueHeaders`
///   with every value, including repeated `set-cookie` fields.
///
/// Hop-by-hop headers, `content-length`, and response header values that are
/// not valid UTF-8 are omitted. The body is base64 encoded when it is not
/// valid UTF-8, or when a non-textual `content-type` is present. A missing
/// `content-type` is treated as text when the body is valid UTF-8.
#[derive(Debug, Clone)]
pub struct LambdaResponse {
    format: LambdaResponseFormat,
    status_code: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    is_base64_encoded: bool,
}

impl LambdaResponse {
    pub(crate) fn new(
        format: LambdaResponseFormat,
        status: StatusCode,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Self {
        let is_base64_encoded = body_needs_base64(&headers, &body);
        Self {
            format,
            status_code: status.as_u16(),
            headers,
            body,
            is_base64_encoded,
        }
    }

    /// The response status code.
    pub fn status_code(&self) -> u16 {
        self.status_code
    }

    /// The response header fields in the order the application produced them.
    ///
    /// Duplicates are retained; cookie and multi-value serialization happens
    /// when the response is converted to its Lambda JSON shape.
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The buffered response body bytes.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Whether the serialized `body` field is base64 encoded.
    pub fn is_base64_encoded(&self) -> bool {
        self.is_base64_encoded
    }

    /// Consume the response and return its owned body bytes.
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }

    /// Convert the response to the JSON shape expected by API Gateway.
    ///
    /// The returned value is suitable for a Lambda runtime to return directly.
    pub fn to_value(&self) -> Value {
        let (body, is_base64_encoded) = self.encoded_body();
        let mut object = Map::new();
        object.insert("statusCode".to_owned(), Value::from(self.status_code));
        object.insert("body".to_owned(), Value::String(body));
        object.insert("isBase64Encoded".to_owned(), Value::Bool(is_base64_encoded));

        let grouped = group_headers(&self.headers);
        match self.format {
            LambdaResponseFormat::HttpApiV2 => {
                let mut headers = Map::new();
                let mut cookies = Vec::new();
                for (name, values) in grouped {
                    if name.eq_ignore_ascii_case("set-cookie") {
                        cookies.extend(values.into_iter().map(Value::String));
                    } else {
                        headers.insert(name, Value::String(values.join(", ")));
                    }
                }
                object.insert("headers".to_owned(), Value::Object(headers));
                if !cookies.is_empty() {
                    object.insert("cookies".to_owned(), Value::Array(cookies));
                }
            }
            LambdaResponseFormat::RestApiV1 => {
                let mut headers = Map::new();
                let mut multi_value_headers = Map::new();
                for (name, values) in grouped {
                    if let Some(first) = values.first() {
                        headers.insert(name.clone(), Value::String(first.clone()));
                    }
                    multi_value_headers.insert(
                        name,
                        Value::Array(values.into_iter().map(Value::String).collect()),
                    );
                }
                object.insert("headers".to_owned(), Value::Object(headers));
                object.insert(
                    "multiValueHeaders".to_owned(),
                    Value::Object(multi_value_headers),
                );
            }
        }

        Value::Object(object)
    }

    fn encoded_body(&self) -> (String, bool) {
        if self.is_base64_encoded {
            return (STANDARD.encode(&self.body), true);
        }
        match std::str::from_utf8(&self.body) {
            Ok(text) => (text.to_owned(), false),
            Err(_) => (STANDARD.encode(&self.body), true),
        }
    }
}

impl serde::Serialize for LambdaResponse {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serde::Serialize::serialize(&self.to_value(), serializer)
    }
}

/// Map application response headers into JSON-safe owned header fields.
pub(crate) fn map_response_headers(headers: &ResponseHeaders) -> Vec<(String, String)> {
    let mut mapped = Vec::new();
    for (name, value) in headers.iter() {
        if skip_response_header(name) {
            continue;
        }
        // API Gateway JSON documents can only carry Unicode strings. Retain
        // values that are valid UTF-8 and omit opaque non-UTF-8 field values.
        if let Ok(value) = std::str::from_utf8(value.as_bytes()) {
            mapped.push((name.as_str().to_owned(), value.to_owned()));
        }
    }
    mapped
}

fn skip_response_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "content-length"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn group_headers(headers: &[(String, String)]) -> BTreeMap<String, Vec<String>> {
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in headers {
        grouped
            .entry(name.to_ascii_lowercase())
            .or_default()
            .push(value.clone());
    }
    grouped
}

fn body_needs_base64(headers: &[(String, String)], body: &[u8]) -> bool {
    if body.is_empty() {
        return false;
    }
    if std::str::from_utf8(body).is_err() {
        return true;
    }
    let content_type = headers
        .iter()
        .rev()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str());
    content_type.is_some_and(|value| !is_textual_content_type(value))
}

fn is_textual_content_type(value: &str) -> bool {
    let media_type = value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    media_type.starts_with("text/")
        || matches!(
            media_type.as_str(),
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-www-form-urlencoded"
                | "application/graphql"
        )
        || media_type.ends_with("+json")
        || media_type.ends_with("+xml")
}
