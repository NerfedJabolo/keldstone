//! Typed streaming request-body decoders.

use std::fmt;
use std::future::Future;
use std::marker::PhantomData;

use bytes::BytesMut;
use http::StatusCode;
use keldstone_http::{RequestBody, RequestBodyError};
use serde::de::DeserializeOwned;

use crate::{Ctx, IntoResponse, ProblemDetails, Response};

/// Failure while consuming a typed streaming request body.
#[derive(Debug)]
pub enum StreamingBodyError {
    /// The engine could not deliver the next body chunk.
    Transport(RequestBodyError),
    /// One line exceeded the configured byte limit.
    LineTooLarge {
        /// 1-based line number.
        line: usize,
        /// Maximum line bytes.
        limit: usize,
    },
    /// A line was not valid JSON for the item type.
    InvalidJson {
        /// 1-based line number.
        line: usize,
        /// Underlying parser error.
        error: serde_json::Error,
    },
    /// The server did not enable streaming request bodies.
    StreamingDisabled,
}

impl fmt::Display for StreamingBodyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(formatter, "streaming request body error: {error}"),
            Self::LineTooLarge { line, limit } => {
                write!(
                    formatter,
                    "line {line} exceeds the {limit}-byte streaming limit"
                )
            }
            Self::InvalidJson { line, error } => {
                write!(formatter, "line {line} is not valid JSON: {error}")
            }
            Self::StreamingDisabled => {
                formatter.write_str("streaming request bodies are not enabled on the server")
            }
        }
    }
}

impl std::error::Error for StreamingBodyError {}

impl IntoResponse for StreamingBodyError {
    fn into_response(self) -> Response {
        let (status, detail) = match self {
            Self::Transport(RequestBodyError::TooLarge) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "streaming request body exceeds its limit".to_owned(),
            ),
            Self::Transport(_) => (
                StatusCode::BAD_REQUEST,
                "streaming request body could not be read".to_owned(),
            ),
            Self::LineTooLarge { .. } => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "a streamed NDJSON line exceeds its limit".to_owned(),
            ),
            Self::InvalidJson { .. } => (
                StatusCode::BAD_REQUEST,
                "a streamed NDJSON line is not valid JSON".to_owned(),
            ),
            Self::StreamingDisabled => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "streaming request bodies are not enabled on the server".to_owned(),
            ),
        };
        ProblemDetails::new(status, status.canonical_reason().unwrap_or("Error"))
            .with_detail(detail)
            .into_response()
    }
}

/// A bounded newline-delimited JSON request stream.
pub struct NdjsonStream<T> {
    body: RequestBody,
    buffer: BytesMut,
    line_limit: usize,
    line_number: usize,
    finished: bool,
    _marker: PhantomData<fn() -> T>,
}

impl<T> NdjsonStream<T> {
    pub(crate) fn new(body: RequestBody, line_limit: usize) -> Self {
        Self {
            body,
            buffer: BytesMut::new(),
            line_limit: line_limit.max(1),
            line_number: 0,
            finished: false,
            _marker: PhantomData,
        }
    }
}

impl<T: DeserializeOwned> NdjsonStream<T> {
    /// Read the next non-empty NDJSON line.
    pub async fn next(&mut self) -> Result<Option<T>, StreamingBodyError> {
        loop {
            if let Some(index) = self.buffer.iter().position(|byte| *byte == b'\n') {
                self.line_number += 1;
                let mut line = self.buffer.split_to(index + 1);
                line.truncate(line.len() - 1);
                if let Some(value) = self.decode_line(line.freeze(), self.line_number)? {
                    return Ok(Some(value));
                }
                continue;
            }
            if self.finished {
                if self.buffer.is_empty() {
                    return Ok(None);
                }
                if self.buffer.iter().all(u8::is_ascii_whitespace) {
                    self.buffer.clear();
                    return Ok(None);
                }
                self.line_number += 1;
                let line = self.buffer.split().freeze();
                return self.decode_line(line, self.line_number);
            }
            if self.buffer.len() > self.line_limit {
                return Err(StreamingBodyError::LineTooLarge {
                    line: self.line_number + 1,
                    limit: self.line_limit,
                });
            }
            match self.body.next_chunk().await {
                Ok(Some(chunk)) => self.buffer.extend_from_slice(&chunk),
                Ok(None) => self.finished = true,
                Err(error) => return Err(StreamingBodyError::Transport(error)),
            }
        }
    }

    fn decode_line(
        &self,
        mut line: bytes::Bytes,
        line_number: usize,
    ) -> Result<Option<T>, StreamingBodyError> {
        if line.last() == Some(&b'\r') {
            line.truncate(line.len() - 1);
        }
        if line.is_empty() {
            return Ok(None);
        }
        if line.len() > self.line_limit {
            return Err(StreamingBodyError::LineTooLarge {
                line: line_number,
                limit: self.line_limit,
            });
        }
        serde_json::from_slice(&line)
            .map(Some)
            .map_err(|error| StreamingBodyError::InvalidJson {
                line: line_number,
                error,
            })
    }
}

/// A handler receiving a typed streaming request body.
pub trait StreamingHandler<C, S, T>: Send + Sync + 'static {
    /// Handler response.
    type Response: IntoResponse + 'static;
    /// Handler future.
    type Future: Future<Output = Self::Response> + Send + 'static;

    /// Invoke the handler.
    fn call(&self, ctx: Ctx<C, S>, body: NdjsonStream<T>) -> Self::Future;
}

impl<C, S, T, F, Fut, R> StreamingHandler<C, S, T> for F
where
    C: Send + 'static,
    S: Send + Sync + 'static,
    T: Send + 'static,
    R: IntoResponse + 'static,
    F: Fn(Ctx<C, S>, NdjsonStream<T>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
{
    type Response = R;
    type Future = Fut;

    fn call(&self, ctx: Ctx<C, S>, body: NdjsonStream<T>) -> Self::Future {
        self(ctx, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_stream(chunks: Vec<&'static [u8]>, limit: usize) -> NdjsonStream<serde_json::Value> {
        let (sender, receiver) = tokio::sync::mpsc::channel(chunks.len() + 1);
        for chunk in chunks {
            sender
                .try_send(Ok(bytes::Bytes::from_static(chunk)))
                .expect("channel");
        }
        let body = RequestBody::from_receiver(receiver);
        NdjsonStream::new(body, limit)
    }

    #[tokio::test]
    async fn handles_chunk_boundaries_crlf_blank_lines_and_final_line() {
        let mut stream = make_stream(vec![br#"{"n":"#, b"1}\r\n", b"\n", br#"{"n":2}"#], 1024);
        assert_eq!(
            stream.next().await.expect("first"),
            Some(serde_json::json!({"n": 1}))
        );
        assert_eq!(
            stream.next().await.expect("second"),
            Some(serde_json::json!({"n": 2}))
        );
        assert_eq!(stream.next().await.expect("eof"), None);
    }

    #[tokio::test]
    async fn reports_line_limit_and_invalid_json_with_line_numbers() {
        let mut stream = make_stream(vec![b"{\"n\":1}\n"], 4);
        let error = stream.next().await.expect_err("line too large");
        assert!(matches!(
            error,
            StreamingBodyError::LineTooLarge { line: 1, .. }
        ));

        let mut stream = make_stream(vec![b"{\"n\":1}\nnot-json\n"], 1024);
        assert!(stream.next().await.expect("first").is_some());
        let error = stream.next().await.expect_err("invalid json");
        assert!(matches!(
            error,
            StreamingBodyError::InvalidJson { line: 2, .. }
        ));
    }
}
