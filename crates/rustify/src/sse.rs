//! Server-Sent Events response streaming.
//!
//! Enable the `sse` feature. `Sse` implements `IntoResponse` over any stream of
//! `io::Result<SseEvent>` and supports optional comment keep-alives.

use std::fmt::Write as _;
use std::io;
use std::pin::Pin;
use std::time::Duration;

use bytes::Bytes;
use futures_util::Stream;
use futures_util::stream::{self, StreamExt};
use http::StatusCode;
use http::header::{self, HeaderName, HeaderValue};

use crate::{IntoResponse, Response, ResponseBody};

const X_ACCEL_BUFFERING: HeaderName = HeaderName::from_static("x-accel-buffering");

/// One Server-Sent Event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    data: String,
    event: Option<String>,
    id: Option<String>,
    retry_ms: Option<u64>,
}

impl SseEvent {
    /// Create an event with one or more data lines.
    pub fn data(data: impl Into<String>) -> Self {
        Self {
            data: data.into(),
            event: None,
            id: None,
            retry_ms: None,
        }
    }

    /// Set the event type.
    pub fn event(mut self, event: impl Into<String>) -> Self {
        self.event = Some(event.into());
        self
    }

    /// Set the event id.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Set the client reconnect delay.
    pub fn retry(mut self, delay: Duration) -> Self {
        self.retry_ms = Some(u64::try_from(delay.as_millis()).unwrap_or(u64::MAX));
        self
    }

    fn encode(&self) -> Bytes {
        let mut encoded = String::new();
        if let Some(event) = &self.event {
            let _ = writeln!(encoded, "event: {}", single_line(event));
        }
        if let Some(id) = &self.id {
            let _ = writeln!(encoded, "id: {}", single_line(id));
        }
        if let Some(retry) = self.retry_ms {
            let _ = writeln!(encoded, "retry: {retry}");
        }
        for line in self.data.split('\n') {
            let line = line.strip_suffix('\r').unwrap_or(line);
            encoded.push_str("data: ");
            encoded.push_str(line);
            encoded.push('\n');
        }
        encoded.push('\n');
        Bytes::from(encoded)
    }
}

fn single_line(value: &str) -> String {
    value.replace(['\r', '\n'], " ")
}

type EventStream = Pin<Box<dyn Stream<Item = io::Result<SseEvent>> + Send>>;

/// A Server-Sent Events response body.
pub struct Sse {
    events: EventStream,
    keep_alive: Option<Duration>,
}

impl Sse {
    /// Wrap a stream of events in an SSE response.
    pub fn new<S>(events: S) -> Self
    where
        S: Stream<Item = io::Result<SseEvent>> + Send + 'static,
    {
        Self {
            events: Box::pin(events),
            keep_alive: None,
        }
    }

    /// Emit a comment line when the event stream is idle for this interval.
    pub fn keep_alive(mut self, interval: Duration) -> Self {
        self.keep_alive = Some(interval.max(Duration::from_millis(1)));
        self
    }
}

impl IntoResponse for Sse {
    fn into_response(self) -> Response {
        let encoded: Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>> =
            Box::pin(self.events.map(|item| item.map(|event| event.encode())));
        let body = if let Some(interval) = self.keep_alive {
            with_keep_alive(encoded, interval)
        } else {
            encoded
        };
        let mut response = Response::new(StatusCode::OK, ResponseBody::stream(body));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        response
            .headers_mut()
            .insert(X_ACCEL_BUFFERING, HeaderValue::from_static("no"));
        response
    }
}

fn with_keep_alive(
    events: Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>,
    interval: Duration,
) -> Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>> {
    let stream = stream::unfold((events, interval), |(mut events, interval)| async move {
        let mut timer = Box::pin(tokio::time::sleep(interval));
        let selected: Result<Option<io::Result<Bytes>>, ()> = tokio::select! {
            item = events.next() => Ok(item),
            _ = &mut timer => Err(()),
        };
        match selected {
            Ok(Some(item)) => Some((item, (events, interval))),
            Ok(None) => None,
            Err(()) => Some((Ok(Bytes::from_static(b":\n\n")), (events, interval))),
        }
    });
    Box::pin(stream)
}
