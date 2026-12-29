//! AWS API Gateway event types and conversion into buffered in-process requests.
//!
//! Supported shapes are API Gateway HTTP API payload format 2.0 and REST API
//! Lambda proxy integration (payload format 1.0). Only fields needed to build
//! the Keldstone request are modeled; other event fields are ignored during
//! deserialization.

use std::collections::{BTreeMap, BTreeSet};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderName, HeaderValue, Method};
use keldstone::InProcessRequest;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::error::LambdaError;
use crate::limits::LambdaLimits;
use crate::response::LambdaResponseFormat;

/// An API Gateway event supported by the adapter.
///
/// Parse a JSON event with [`ApiGatewayEvent::from_value`] or
/// [`ApiGatewayEvent::from_json`], or deserialize it directly with Serde.
/// HTTP API payload format 2.0 is detected by `"version": "2.0"`; REST API
/// proxy events are detected by their `httpMethod` field.
#[derive(Debug, Clone)]
pub enum ApiGatewayEvent {
    /// API Gateway HTTP API payload format 2.0.
    HttpApiV2(ApiGatewayV2Event),
    /// API Gateway REST API Lambda proxy integration (payload format 1.0).
    RestApiV1(ApiGatewayV1Event),
}

impl ApiGatewayEvent {
    /// Parse an API Gateway event from a JSON value.
    ///
    /// Unknown event fields are ignored. Missing or invalid required fields
    /// return [`LambdaError::InvalidEvent`] without parser detail.
    pub fn from_value(value: Value) -> Result<Self, LambdaError> {
        let version = value.get("version").and_then(Value::as_str);
        if version == Some("2.0") {
            return serde_json::from_value(value)
                .map(Self::HttpApiV2)
                .map_err(|_| LambdaError::InvalidEvent);
        }
        let looks_like_rest_proxy = value.get("httpMethod").is_some()
            || value.pointer("/requestContext/httpMethod").is_some();
        if looks_like_rest_proxy {
            return serde_json::from_value(value)
                .map(Self::RestApiV1)
                .map_err(|_| LambdaError::InvalidEvent);
        }
        Err(LambdaError::InvalidEvent)
    }

    /// Parse an API Gateway event from a JSON document.
    pub fn from_json(input: &str) -> Result<Self, LambdaError> {
        let value = serde_json::from_str(input).map_err(|_| LambdaError::InvalidEvent)?;
        Self::from_value(value)
    }

    pub(crate) fn format(&self) -> LambdaResponseFormat {
        match self {
            Self::HttpApiV2(_) => LambdaResponseFormat::HttpApiV2,
            Self::RestApiV1(_) => LambdaResponseFormat::RestApiV1,
        }
    }

    pub(crate) fn into_request(
        self,
        limits: &LambdaLimits,
    ) -> Result<InProcessRequest, LambdaError> {
        match self {
            Self::HttpApiV2(event) => build_v2_request(event, limits),
            Self::RestApiV1(event) => build_v1_request(event, limits),
        }
    }
}

impl From<ApiGatewayV1Event> for ApiGatewayEvent {
    fn from(event: ApiGatewayV1Event) -> Self {
        Self::RestApiV1(event)
    }
}

impl From<ApiGatewayV2Event> for ApiGatewayEvent {
    fn from(event: ApiGatewayV2Event) -> Self {
        Self::HttpApiV2(event)
    }
}

impl<'de> Deserialize<'de> for ApiGatewayEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Self::from_value(value).map_err(serde::de::Error::custom)
    }
}

/// An API Gateway HTTP API payload format 2.0 event.
///
/// Only the request-relevant fields are modeled. `headers` values that API
/// Gateway has already comma-joined are preserved as supplied, and `cookies`
/// are converted to one `cookie` request field.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiGatewayV2Event {
    /// The raw request path, already percent-encoded.
    #[serde(default)]
    pub raw_path: String,
    /// The raw query string, already percent-encoded and without `?`.
    #[serde(default)]
    pub raw_query_string: String,
    /// Request headers. Header names are case-insensitive.
    #[serde(default, deserialize_with = "null_as_default")]
    pub headers: BTreeMap<String, String>,
    /// Cookie pairs split from the request's cookie headers.
    #[serde(default, deserialize_with = "null_as_default")]
    pub cookies: Vec<String>,
    /// Request context containing the HTTP method.
    pub request_context: ApiGatewayV2RequestContext,
    /// The request body, encoded as text or base64 according to
    /// `is_base64_encoded`.
    #[serde(default)]
    pub body: Option<String>,
    /// Whether `body` is base64 encoded.
    #[serde(default)]
    pub is_base64_encoded: bool,
}

/// Request context for an [`ApiGatewayV2Event`].
#[derive(Debug, Clone, Deserialize)]
pub struct ApiGatewayV2RequestContext {
    /// HTTP request metadata.
    pub http: ApiGatewayV2HttpContext,
}

/// HTTP request metadata for an [`ApiGatewayV2Event`].
#[derive(Debug, Clone, Deserialize)]
pub struct ApiGatewayV2HttpContext {
    /// The request method.
    pub method: String,
}

/// An API Gateway REST API Lambda proxy integration event.
///
/// `multi_value_headers` and `multi_value_query_string_parameters` are used
/// when present; their single-value counterparts fill in names the
/// multi-value maps do not provide. Because API Gateway supplies decoded
/// query values, the query string is re-encoded with form encoding.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiGatewayV1Event {
    /// The request method.
    pub http_method: String,
    /// The request path.
    #[serde(default)]
    pub path: String,
    /// Single-value request headers.
    #[serde(default, deserialize_with = "null_as_default")]
    pub headers: BTreeMap<String, String>,
    /// Multi-value request headers.
    #[serde(default, deserialize_with = "null_as_default")]
    pub multi_value_headers: BTreeMap<String, Vec<String>>,
    /// Single-value query parameters.
    #[serde(default)]
    pub query_string_parameters: Option<BTreeMap<String, String>>,
    /// Multi-value query parameters.
    #[serde(default)]
    pub multi_value_query_string_parameters: Option<BTreeMap<String, Vec<String>>>,
    /// The request body, encoded as text or base64 according to
    /// `is_base64_encoded`.
    #[serde(default)]
    pub body: Option<String>,
    /// Whether `body` is base64 encoded.
    #[serde(default)]
    pub is_base64_encoded: bool,
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn build_v2_request(
    event: ApiGatewayV2Event,
    limits: &LambdaLimits,
) -> Result<InProcessRequest, LambdaError> {
    let ApiGatewayV2Event {
        raw_path,
        raw_query_string,
        headers,
        cookies,
        request_context,
        body,
        is_base64_encoded,
    } = event;

    let method = parse_method(&request_context.http.method)?;
    validate_path(&raw_path)?;
    let mut target = raw_path;
    if !raw_query_string.is_empty() {
        validate_query(&raw_query_string)?;
        target.push('?');
        target.push_str(&raw_query_string);
    }

    let mut budget = HeaderBudget::new(limits);
    let mut request_headers = Vec::new();
    for (name, value) in headers {
        budget.push(&mut request_headers, name, value)?;
    }
    if !cookies.is_empty() {
        budget.push(
            &mut request_headers,
            "cookie".to_owned(),
            cookies.join("; "),
        )?;
    }

    let body = decode_body(body.as_deref(), is_base64_encoded, limits)?;
    build_request(method, target, request_headers, body)
}

fn build_v1_request(
    event: ApiGatewayV1Event,
    limits: &LambdaLimits,
) -> Result<InProcessRequest, LambdaError> {
    let ApiGatewayV1Event {
        http_method,
        path,
        headers,
        multi_value_headers,
        query_string_parameters,
        multi_value_query_string_parameters,
        body,
        is_base64_encoded,
    } = event;

    let method = parse_method(&http_method)?;
    validate_path(&path)?;
    let query = encode_v1_query(
        multi_value_query_string_parameters.as_ref(),
        query_string_parameters.as_ref(),
    );
    let mut target = path;
    if !query.is_empty() {
        target.push('?');
        target.push_str(&query);
    }

    let overridden: BTreeSet<String> = multi_value_headers
        .iter()
        .filter(|(_, values)| !values.is_empty())
        .map(|(name, _)| name.to_ascii_lowercase())
        .collect();

    let mut budget = HeaderBudget::new(limits);
    let mut request_headers = Vec::new();
    for (name, values) in multi_value_headers {
        for value in values {
            budget.push(&mut request_headers, name.clone(), value)?;
        }
    }
    for (name, value) in headers {
        if overridden.contains(&name.to_ascii_lowercase()) {
            continue;
        }
        budget.push(&mut request_headers, name, value)?;
    }

    let body = decode_body(body.as_deref(), is_base64_encoded, limits)?;
    build_request(method, target, request_headers, body)
}

fn encode_v1_query(
    multi: Option<&BTreeMap<String, Vec<String>>>,
    single: Option<&BTreeMap<String, String>>,
) -> String {
    let multi_names: BTreeSet<&str> = multi
        .map(|parameters| {
            parameters
                .iter()
                .filter(|(_, values)| !values.is_empty())
                .map(|(name, _)| name.as_str())
                .collect()
        })
        .unwrap_or_default();

    let mut serializer = form_urlencoded::Serializer::new(String::new());
    if let Some(multi) = multi {
        for (name, values) in multi {
            for value in values {
                serializer.append_pair(name, value);
            }
        }
    }
    if let Some(single) = single {
        for (name, value) in single {
            if !multi_names.contains(name.as_str()) {
                serializer.append_pair(name, value);
            }
        }
    }
    serializer.finish()
}

fn parse_method(method: &str) -> Result<Method, LambdaError> {
    Method::from_bytes(method.as_bytes()).map_err(|_| LambdaError::InvalidEvent)
}

fn validate_path(path: &str) -> Result<(), LambdaError> {
    if !path.starts_with('/') || path.contains('?') || path.contains('#') || has_control_byte(path)
    {
        return Err(LambdaError::InvalidEvent);
    }
    Ok(())
}

fn validate_query(query: &str) -> Result<(), LambdaError> {
    if query.starts_with('?') || query.contains('#') || has_control_byte(query) {
        return Err(LambdaError::InvalidEvent);
    }
    Ok(())
}

fn has_control_byte(value: &str) -> bool {
    value.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
}

struct HeaderBudget<'a> {
    limits: &'a LambdaLimits,
    count: usize,
    bytes: usize,
}

impl<'a> HeaderBudget<'a> {
    fn new(limits: &'a LambdaLimits) -> Self {
        Self {
            limits,
            count: 0,
            bytes: 0,
        }
    }

    fn push(
        &mut self,
        headers: &mut Vec<(String, String)>,
        name: String,
        value: String,
    ) -> Result<(), LambdaError> {
        let parsed_name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| LambdaError::InvalidEvent)?;
        let trimmed = value.trim_matches([' ', '\t']);
        HeaderValue::from_str(trimmed).map_err(|_| LambdaError::InvalidEvent)?;

        if self.count >= self.limits.max_header_count() {
            return Err(LambdaError::TooManyHeaders {
                limit: self.limits.max_header_count(),
            });
        }
        let field_bytes = name.len().saturating_add(value.len());
        if self.bytes.saturating_add(field_bytes) > self.limits.max_header_bytes() {
            return Err(LambdaError::HeadersTooLarge {
                limit: self.limits.max_header_bytes(),
            });
        }

        self.count += 1;
        self.bytes += field_bytes;
        headers.push((parsed_name.as_str().to_owned(), trimmed.to_owned()));
        Ok(())
    }
}

fn decode_body(
    body: Option<&str>,
    is_base64_encoded: bool,
    limits: &LambdaLimits,
) -> Result<Vec<u8>, LambdaError> {
    let Some(body) = body else {
        return Ok(Vec::new());
    };
    let limit = limits.max_request_body_bytes();
    if !is_base64_encoded {
        if body.len() > limit {
            return Err(LambdaError::RequestBodyTooLarge { limit });
        }
        return Ok(body.as_bytes().to_vec());
    }

    let decoded_len = base64_decoded_len(body).ok_or(LambdaError::InvalidEvent)?;
    if decoded_len > limit {
        return Err(LambdaError::RequestBodyTooLarge { limit });
    }
    STANDARD
        .decode(body.as_bytes())
        .map_err(|_| LambdaError::InvalidEvent)
}

fn base64_decoded_len(input: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let padding = bytes.iter().rev().take_while(|byte| **byte == b'=').count();
    if padding > 2 {
        return None;
    }
    Some(bytes.len() / 4 * 3 - padding)
}

fn build_request(
    method: Method,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
) -> Result<InProcessRequest, LambdaError> {
    let mut request =
        InProcessRequest::new(method, target).map_err(|_| LambdaError::InvalidEvent)?;
    for (name, value) in headers {
        request = request
            .header(&name, &value)
            .map_err(|_| LambdaError::InvalidEvent)?;
    }
    Ok(request.body(body))
}
