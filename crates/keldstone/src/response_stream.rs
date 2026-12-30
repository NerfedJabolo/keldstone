//! Streaming NDJSON and CSV response helpers.
//!
//! Enable the `streaming-response` feature. These helpers produce response
//! bodies from a source stream without buffering the whole export. Response
//! headers are committed before the first item is polled, so any stream or
//! encoding error terminates the stream instead of turning into a Problem
//! Details response. Callers should open/validate any potentially failing
//! query before returning the stream and should not include sensitive error
//! text in stream errors.

use std::io;

use bytes::Bytes;
use futures_util::stream::{self, BoxStream, Stream, StreamExt};
use http::StatusCode;
use http::header::{self, HeaderValue};

use crate::{IntoResponse, Response, ResponseBody};

const NDJSON_CONTENT_TYPE: &str = "application/x-ndjson";
const CSV_CONTENT_TYPE: &str = "text/csv; charset=utf-8";

/// Neutralize a CSV text cell that may be interpreted as a spreadsheet formula.
///
/// Values beginning with `=`, `+`, `-`, `@`, a tab, or a carriage return can be
/// executed by spreadsheet applications. This opt-in helper prefixes those
/// values with a single quote. Do not use it for numeric cells that must remain
/// numeric.
pub fn neutralize_csv_formula(value: &str) -> String {
    match value.chars().next() {
        Some('=' | '+' | '-' | '@' | '\t' | '\r') => format!("'{value}"),
        _ => value.to_owned(),
    }
}

/// A streaming newline-delimited JSON response.
///
/// Each source item is serialized as one JSON value followed by `\n`. Use this
/// with a route whose response contract is declared as NDJSON, for example
/// `TypedRouteBuilder::response_ndjson::<Item>()`.
pub struct NdjsonResponse<T, E> {
    items: BoxStream<'static, Result<T, E>>,
}

impl<T, E> NdjsonResponse<T, E>
where
    T: serde::Serialize + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    /// Create a streaming NDJSON response from a stream of serializable items.
    pub fn new<S>(items: S) -> Self
    where
        S: Stream<Item = Result<T, E>> + Send + 'static,
    {
        Self {
            items: items.boxed(),
        }
    }
}

impl<T, E> IntoResponse for NdjsonResponse<T, E>
where
    T: serde::Serialize + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    fn into_response(self) -> Response {
        let body = self.items.map(|item| match item {
            Ok(item) => {
                let mut bytes = serde_json::to_vec(&item)
                    .map_err(|_| io::Error::other("NDJSON response item could not be encoded"))?;
                bytes.push(b'\n');
                Ok(Bytes::from(bytes))
            }
            Err(_) => Err(io::Error::other("NDJSON response stream failed")),
        });
        let mut response = Response::new(StatusCode::OK, ResponseBody::stream(body));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(NDJSON_CONTENT_TYPE),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response.headers_mut().insert(
            http::HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        );
        response
    }
}

/// A streaming CSV response.
///
/// The header row is written once, followed by one CSV record per source item.
/// Items are serialized with `csv`'s serde support. Use this with a route whose
/// response contract is declared as an opaque byte stream, for example
/// `TypedRouteBuilder::response_bytes()`, and set an appropriate filename in
/// application-specific headers if needed. The runtime response sends
/// `text/csv; charset=utf-8`; the opaque contract metadata still describes
/// `application/octet-stream` because CSV has no dedicated response kind.
///
/// CSV cells are emitted exactly as serialized. If a cell contains untrusted
/// text that may begin with a spreadsheet formula marker, apply
/// [`neutralize_csv_formula`] to that text field before adding the row.
pub struct CsvResponse<T, E> {
    header: Vec<String>,
    items: BoxStream<'static, Result<T, E>>,
}

impl<T, E> CsvResponse<T, E>
where
    T: serde::Serialize + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    /// Create a streaming CSV response.
    ///
    /// `header` must describe the fields in the order they should be emitted.
    pub fn new<S, H, C>(header: H, items: S) -> Self
    where
        S: Stream<Item = Result<T, E>> + Send + 'static,
        H: IntoIterator<Item = C>,
        C: Into<String>,
    {
        Self {
            header: header.into_iter().map(Into::into).collect(),
            items: items.boxed(),
        }
    }
}

impl<T, E> IntoResponse for CsvResponse<T, E>
where
    T: serde::Serialize + Send + 'static,
    E: std::error::Error + Send + Sync + 'static,
{
    fn into_response(self) -> Response {
        let header = csv_header(self.header);
        let rows = self.items.map(|item| match item {
            Ok(item) => csv_record(item),
            Err(_) => Err(io::Error::other("CSV response stream failed")),
        });
        let body = match header {
            Ok(header) => stream::once(async move { Ok(header) }).chain(rows).boxed(),
            Err(error) => stream::iter([Err(error)]).boxed(),
        };
        let mut response = Response::new(StatusCode::OK, ResponseBody::stream(body));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(CSV_CONTENT_TYPE),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response.headers_mut().insert(
            http::HeaderName::from_static("x-accel-buffering"),
            HeaderValue::from_static("no"),
        );
        response
    }
}

fn csv_header(fields: Vec<String>) -> io::Result<Bytes> {
    let mut writer = csv::WriterBuilder::new()
        .has_headers(false)
        .from_writer(Vec::new());
    writer
        .write_record(&fields)
        .map_err(|_| io::Error::other("CSV response header could not be encoded"))?;
    writer
        .into_inner()
        .map(Bytes::from)
        .map_err(|_| io::Error::other("CSV response header could not be encoded"))
}

fn csv_record<T: serde::Serialize>(item: T) -> io::Result<Bytes> {
    let mut writer = csv::WriterBuilder::new()
        .has_headers(false)
        .from_writer(Vec::new());
    writer
        .serialize(item)
        .map_err(|_| io::Error::other("CSV response item could not be encoded"))?;
    writer
        .into_inner()
        .map(Bytes::from)
        .map_err(|_| io::Error::other("CSV response item could not be encoded"))
}
