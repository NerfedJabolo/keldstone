//! One HTTP/1.1 connection task.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use http::{HeaderMap, StatusCode};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, timeout, timeout_at};

use crate::body::ChunkedDecoder;
use crate::config::{Limits, ServerConfig};
use crate::error::{ProtocolError, ProtocolErrorKind};
use crate::parser::{BodyFraming, HeadParser, HeadProgress};
use crate::request::{Request, Scheme};
use crate::request_body::{RequestBody, RequestBodyError};
use crate::response::{WriteContext, error_response, write_response};
use crate::service::Service;
use crate::upgrade::UpgradedStream;

const INITIAL_READ_CAPACITY: usize = 8 * 1024;
const READ_CHUNK: usize = 8 * 1024;
const CONTINUE_RESPONSE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
const BODY_CHANNEL_CAPACITY: usize = 8;

struct ReadBuffer {
    data: Vec<u8>,
    start: usize,
    end: usize,
}

impl ReadBuffer {
    fn new() -> Self {
        Self {
            data: Vec::new(),
            start: 0,
            end: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// Move any unconsumed bytes to the front. Called only between requests,
    /// when no request slices are alive.
    fn compact(&mut self) {
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
            return;
        }
        if self.start != 0 {
            self.data.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
    }

    fn consume(&mut self, count: usize) {
        debug_assert!(count <= self.end - self.start);
        self.start += count;
        if self.start == self.end {
            self.start = 0;
            self.end = 0;
        }
    }

    /// Ensure at least `additional` writable, initialized bytes after
    /// `self.end`. Growth is geometric and only happens on growth, never per
    /// request in steady state.
    fn ensure_spare(&mut self, additional: usize) {
        let needed = self.end.saturating_add(additional);
        if needed > self.data.len() {
            let grown = self.data.len().saturating_mul(2).max(INITIAL_READ_CAPACITY);
            self.data.resize(needed.max(grown), 0);
        }
    }
}

#[derive(Debug)]
enum ReadFailure {
    TimedOut,
    Io(io::Error),
}

#[derive(Clone, Copy)]
enum BodyLocation {
    Empty,
    Buffer { start: usize, end: usize },
    Scratch,
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow() {
            return;
        }
        if shutdown.changed().await.is_err() {
            // The sender was dropped without signalling shutdown. Nothing can
            // flip this receiver to true any more, so stay pending forever.
            std::future::pending::<()>().await;
        }
    }
}

/// Wait for the first byte of a request or close the connection on idle
/// timeout, EOF, or shutdown. Returns `true` when bytes were appended.
async fn wait_for_first_bytes<S>(
    stream: &mut S,
    buffer: &mut ReadBuffer,
    limit: Duration,
    shutdown: &mut watch::Receiver<bool>,
) -> io::Result<bool>
where
    S: AsyncRead + Unpin,
{
    buffer.ensure_spare(READ_CHUNK);
    let start = buffer.end;

    let outcome = tokio::select! {
        biased;
        _ = wait_for_shutdown(shutdown) => return Ok(false),
        timed = timeout(limit, stream.read(&mut buffer.data[start..start + READ_CHUNK])) => timed,
    };

    match outcome {
        // Idle timeout: close silently. The client has not committed to a
        // request, so no error response is appropriate.
        Err(_) => Ok(false),
        Ok(Err(error)) => Err(error),
        Ok(Ok(0)) => Ok(false),
        Ok(Ok(read)) => {
            buffer.end += read;
            Ok(true)
        }
    }
}

async fn read_into<S>(
    stream: &mut S,
    buffer: &mut ReadBuffer,
    max_bytes: usize,
    deadline: Instant,
) -> Result<usize, ReadFailure>
where
    S: AsyncRead + Unpin,
{
    if max_bytes == 0 {
        return Ok(0);
    }
    if Instant::now() >= deadline {
        return Err(ReadFailure::TimedOut);
    }

    buffer.ensure_spare(max_bytes);
    let start = buffer.end;
    let result = timeout_at(
        deadline,
        stream.read(&mut buffer.data[start..start + max_bytes]),
    )
    .await;

    match result {
        Err(_) => Err(ReadFailure::TimedOut),
        Ok(Err(error)) => Err(ReadFailure::Io(error)),
        Ok(Ok(read)) => {
            buffer.end += read;
            Ok(read)
        }
    }
}

fn error_context(parser: &HeadParser) -> WriteContext {
    WriteContext {
        is_head: parser.head_request(),
        version: parser.fields().version,
        request_close: true,
        force_close: true,
        allow_upgrade: false,
    }
}

async fn fail_connection<S>(
    stream: &mut S,
    parser: &HeadParser,
    config: &ServerConfig,
    scratch: &mut Vec<u8>,
    error: ProtocolError,
) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    let response = error_response(error.status());
    let _ = write_response(
        stream,
        response,
        error_context(parser),
        &config.timeouts,
        scratch,
        SystemTime::now(),
    )
    .await?;
    Ok(())
}

async fn write_continue<S>(stream: &mut S, limit: Duration) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    if limit.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "interim response write timed out",
        ));
    }

    let result = timeout(limit, async {
        stream.write_all(CONTINUE_RESPONSE).await?;
        stream.flush().await
    })
    .await;

    match result {
        Ok(result) => result,
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "interim response write timed out",
        )),
    }
}

enum H1PumpOutcome {
    Complete(Vec<u8>),
    Failed,
}

async fn pump_error(
    sender: &mpsc::Sender<Result<Bytes, RequestBodyError>>,
    error: RequestBodyError,
) -> H1PumpOutcome {
    let _ = sender.send(Err(error)).await;
    H1PumpOutcome::Failed
}

async fn send_chunk(sender: &mpsc::Sender<Result<Bytes, RequestBodyError>>, chunk: Bytes) -> bool {
    if chunk.is_empty() {
        return true;
    }
    sender.send(Ok(chunk)).await.is_ok()
}

async fn pump_h1_body<S>(
    stream: &mut S,
    initial: Vec<u8>,
    framing: BodyFraming,
    limits: &Limits,
    deadline: Instant,
    sender: mpsc::Sender<Result<Bytes, RequestBodyError>>,
) -> H1PumpOutcome
where
    S: AsyncRead + Unpin,
{
    match framing {
        BodyFraming::None => H1PumpOutcome::Complete(initial),
        BodyFraming::ContentLength(length) => {
            let Ok(length) = usize::try_from(length) else {
                return pump_error(&sender, RequestBodyError::TooLarge).await;
            };
            let mut initial = initial;
            let body_bytes = initial.len().min(length);
            let leftover = initial.split_off(body_bytes);
            if body_bytes > 0 && !send_chunk(&sender, Bytes::copy_from_slice(&initial)).await {
                return H1PumpOutcome::Failed;
            }
            let mut remaining = length - body_bytes;
            while remaining > 0 {
                let read_max = remaining.min(READ_CHUNK);
                let mut buffer = vec![0u8; read_max];
                match timeout_at(deadline, stream.read(&mut buffer)).await {
                    Err(_) => return pump_error(&sender, RequestBodyError::TimedOut).await,
                    Ok(Err(error)) => {
                        return pump_error(&sender, RequestBodyError::Io(error)).await;
                    }
                    Ok(Ok(0)) => return pump_error(&sender, RequestBodyError::Incomplete).await,
                    Ok(Ok(read)) => {
                        if !send_chunk(&sender, Bytes::copy_from_slice(&buffer[..read])).await {
                            return H1PumpOutcome::Failed;
                        }
                        remaining -= read;
                    }
                }
            }
            H1PumpOutcome::Complete(leftover)
        }
        BodyFraming::Chunked => {
            let mut wire = initial;
            let mut decoder = ChunkedDecoder::new();
            let mut scratch = Vec::new();
            loop {
                let outcome = decoder.decode(&wire, &mut scratch, limits);
                if !scratch.is_empty() {
                    let chunk = Bytes::from(std::mem::take(&mut scratch));
                    if !send_chunk(&sender, chunk).await {
                        return H1PumpOutcome::Failed;
                    }
                }
                match outcome {
                    Ok(crate::body::DecodeOutcome::Complete { raw_len }) => {
                        if raw_len > wire.len() {
                            return pump_error(&sender, RequestBodyError::Malformed).await;
                        }
                        let leftover = wire.split_off(raw_len);
                        return H1PumpOutcome::Complete(leftover);
                    }
                    Ok(crate::body::DecodeOutcome::NeedMore) => {
                        let mut buffer = vec![0u8; READ_CHUNK];
                        match timeout_at(deadline, stream.read(&mut buffer)).await {
                            Err(_) => {
                                return pump_error(&sender, RequestBodyError::TimedOut).await;
                            }
                            Ok(Err(error)) => {
                                return pump_error(&sender, RequestBodyError::Io(error)).await;
                            }
                            Ok(Ok(0)) => {
                                return pump_error(&sender, RequestBodyError::Incomplete).await;
                            }
                            Ok(Ok(read)) => wire.extend_from_slice(&buffer[..read]),
                        }
                    }
                    Err(error) => {
                        let error = match error.kind() {
                            ProtocolErrorKind::ContentTooLarge => RequestBodyError::TooLarge,
                            _ => RequestBodyError::Malformed,
                        };
                        return pump_error(&sender, error).await;
                    }
                }
            }
        }
    }
}

/// Finish a closing response without a TCP reset swallowing it.
///
/// Half-close the write side, then discard remaining peer input until EOF or a
/// short drain deadline. This is deliberately best-effort: a peer that does
/// not close only costs the bounded drain window.
async fn linger_close<S>(stream: &mut S, limit: Duration) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    // Signal that no more responses will follow on this connection.
    let _ = stream.shutdown().await;
    if limit.is_zero() {
        return Ok(());
    }

    let deadline = Instant::now() + limit;
    let mut discard = [0u8; 1024];
    loop {
        if Instant::now() >= deadline {
            return Ok(());
        }
        match timeout_at(deadline, stream.read(&mut discard)).await {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return Ok(()),
            Ok(Ok(_)) => {}
        }
    }
}

async fn body_read<S>(
    stream: &mut S,
    buffer: &mut ReadBuffer,
    max_bytes: usize,
    deadline: Instant,
    parser: &HeadParser,
    config: &ServerConfig,
    scratch: &mut Vec<u8>,
) -> Result<Option<usize>, ReadFailure>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    match read_into(stream, buffer, max_bytes, deadline).await {
        Ok(read) => Ok(Some(read)),
        Err(ReadFailure::TimedOut) => {
            // Send 408 only for a request that has already started. The error
            // response is best effort; a failed write just closes the socket.
            let _ = fail_connection(
                stream,
                parser,
                config,
                scratch,
                ProtocolError::new(ProtocolErrorKind::RequestTimeout),
            )
            .await;
            Ok(None)
        }
        Err(ReadFailure::Io(error)) => Err(ReadFailure::Io(error)),
    }
}

/// Serve one accepted connection until close, error, or shutdown.
///
/// The inner loop uses the generic stream type. The outer wrapper performs a
/// best-effort transport shutdown after every terminal outcome so TLS peers
/// receive a clean close_notify instead of an unexpected EOF.
pub(crate) async fn serve_connection<S, V>(
    mut stream: S,
    service: Arc<V>,
    config: Arc<ServerConfig>,
    shutdown_rx: watch::Receiver<bool>,
    peer_addr: Option<SocketAddr>,
    scheme: Scheme,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
    V: Service,
{
    let result = serve_connection_inner(
        &mut stream,
        service,
        Arc::clone(&config),
        shutdown_rx,
        peer_addr,
        scheme,
    )
    .await;
    let deadline = Instant::now() + config.timeouts.write;
    let _ = timeout_at(deadline, stream.shutdown()).await;
    result
}

async fn serve_connection_inner<S, V>(
    mut stream: S,
    service: Arc<V>,
    config: Arc<ServerConfig>,
    mut shutdown_rx: watch::Receiver<bool>,
    peer_addr: Option<SocketAddr>,
    scheme: Scheme,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
    V: Service,
{
    let limits = &config.limits;
    let timeouts = &config.timeouts;

    let mut buffer = ReadBuffer::new();
    let mut parser = HeadParser::new(scheme);
    let mut body_scratch = Vec::new();
    let mut response_scratch = Vec::with_capacity(512);
    let mut first_request = true;

    loop {
        buffer.compact();
        parser.reset();

        if *shutdown_rx.borrow() {
            return Ok(());
        }

        if buffer.is_empty() {
            let idle_limit = if first_request {
                timeouts.header_read
            } else {
                timeouts.keep_alive_idle
            };
            let ready =
                wait_for_first_bytes(&mut stream, &mut buffer, idle_limit, &mut shutdown_rx)
                    .await?;
            if !ready {
                return Ok(());
            }
        }

        let header_deadline = Instant::now() + timeouts.header_read;

        // Read and parse the head.
        loop {
            match parser.parse(&buffer.data[..buffer.end], limits) {
                Ok(HeadProgress::Complete) => break,
                Ok(HeadProgress::Incomplete) => {
                    match read_into(&mut stream, &mut buffer, READ_CHUNK, header_deadline).await {
                        Ok(0) => return Ok(()),
                        Ok(_) => {}
                        Err(ReadFailure::TimedOut) => {
                            fail_connection(
                                &mut stream,
                                &parser,
                                &config,
                                &mut response_scratch,
                                ProtocolError::new(ProtocolErrorKind::RequestTimeout),
                            )
                            .await?;
                            return Ok(());
                        }
                        Err(ReadFailure::Io(error)) => return Err(error),
                    }
                }
                Err(error) => {
                    fail_connection(&mut stream, &parser, &config, &mut response_scratch, error)
                        .await?;
                    return Ok(());
                }
            }
        }

        let head_end = parser.head_end();
        let framing = parser.framing();

        if parser.expect_continue() {
            // The head has been accepted and the framing indicates a body. Do
            // not wait for body bytes before sending the interim response.
            write_continue(&mut stream, timeouts.write).await?;
        }

        let body_deadline = Instant::now() + timeouts.body_read;
        let mut body_location = BodyLocation::Empty;
        let request_len;

        if config.stream_request_bodies && framing.has_body() {
            let initial = buffer.data[head_end..buffer.end].to_vec();
            buffer.end = head_end;
            let is_head = parser.head_request();
            let version = parser.fields().version;
            let request_close = parser.fields().request_close;
            let (sender, receiver) = mpsc::channel(BODY_CHANNEL_CAPACITY);
            let body_handle = RequestBody::from_receiver(receiver);

            let (response, pump_outcome) = {
                let head = parser.request_head(&buffer.data[..buffer.end]);
                let request = Request::new_streaming(head, &body_handle, peer_addr);
                let mut service_future = Box::pin(service.call(request));
                let mut pump_future = Box::pin(pump_h1_body(
                    &mut stream,
                    initial,
                    framing,
                    &config.limits,
                    body_deadline,
                    sender,
                ));
                let mut pump_outcome = None;
                let response = loop {
                    if pump_outcome.is_some() {
                        drop(pump_future);
                        break service_future.await;
                    }
                    tokio::select! {
                        biased;
                        outcome = &mut pump_future => {
                            pump_outcome = Some(outcome);
                        }
                        response = &mut service_future => {
                            break response;
                        }
                    }
                };
                (response, pump_outcome)
            };

            let pump_complete = matches!(pump_outcome, Some(H1PumpOutcome::Complete(_)));
            let force_close = !pump_complete || *shutdown_rx.borrow();
            let context = WriteContext {
                is_head,
                version,
                request_close,
                force_close,
                allow_upgrade: false,
            };
            let keep_alive = write_response(
                &mut stream,
                response,
                context,
                timeouts,
                &mut response_scratch,
                SystemTime::now(),
            )
            .await?;
            if let Some(H1PumpOutcome::Complete(leftover)) = pump_outcome {
                buffer.data = leftover;
                buffer.start = 0;
                buffer.end = buffer.data.len();
                body_scratch.clear();
                first_request = false;
                if !keep_alive || *shutdown_rx.borrow() {
                    linger_close(&mut stream, timeouts.close_drain).await?;
                    return Ok(());
                }
                continue;
            }
            linger_close(&mut stream, timeouts.close_drain).await?;
            return Ok(());
        }

        let mut request_trailers: Option<HeaderMap> = None;
        match framing {
            BodyFraming::None => {
                request_len = head_end;
            }
            BodyFraming::ContentLength(length) => {
                let Ok(length) = usize::try_from(length) else {
                    fail_connection(
                        &mut stream,
                        &parser,
                        &config,
                        &mut response_scratch,
                        ProtocolError::new(ProtocolErrorKind::ContentTooLarge),
                    )
                    .await?;
                    return Ok(());
                };
                let Some(target) = head_end.checked_add(length) else {
                    fail_connection(
                        &mut stream,
                        &parser,
                        &config,
                        &mut response_scratch,
                        ProtocolError::new(ProtocolErrorKind::ContentTooLarge),
                    )
                    .await?;
                    return Ok(());
                };

                while buffer.end < target {
                    let remaining = target - buffer.end;
                    let read_max = remaining.min(READ_CHUNK);
                    match body_read(
                        &mut stream,
                        &mut buffer,
                        read_max,
                        body_deadline,
                        &parser,
                        &config,
                        &mut response_scratch,
                    )
                    .await
                    {
                        Ok(Some(0)) => return Ok(()),
                        Ok(Some(_)) => {}
                        Ok(None) => return Ok(()),
                        Err(ReadFailure::Io(error)) => return Err(error),
                        Err(ReadFailure::TimedOut) => unreachable!("body_read maps timeouts"),
                    }
                }

                body_location = BodyLocation::Buffer {
                    start: head_end,
                    end: target,
                };
                request_len = target;
            }
            BodyFraming::Chunked => {
                body_scratch.clear();
                let mut decoder = ChunkedDecoder::new();
                let raw_len = loop {
                    let outcome = {
                        let input = &buffer.data[head_end..buffer.end];
                        decoder.decode(input, &mut body_scratch, limits)
                    };

                    match outcome {
                        Ok(crate::body::DecodeOutcome::Complete { raw_len }) => break raw_len,
                        Ok(crate::body::DecodeOutcome::NeedMore) => {
                            match body_read(
                                &mut stream,
                                &mut buffer,
                                READ_CHUNK,
                                body_deadline,
                                &parser,
                                &config,
                                &mut response_scratch,
                            )
                            .await
                            {
                                Ok(Some(0)) => return Ok(()),
                                Ok(Some(_)) => {}
                                Ok(None) => return Ok(()),
                                Err(ReadFailure::Io(error)) => return Err(error),
                                Err(ReadFailure::TimedOut) => {
                                    unreachable!("body_read maps timeouts")
                                }
                            }
                        }
                        Err(error) => {
                            fail_connection(
                                &mut stream,
                                &parser,
                                &config,
                                &mut response_scratch,
                                error,
                            )
                            .await?;
                            return Ok(());
                        }
                    }
                };

                request_trailers = Some(decoder.trailers().clone());
                body_location = BodyLocation::Scratch;
                request_len = head_end + raw_len;
            }
        }

        // Hand the request to the service while all request slices still point
        // into the stable connection buffers.
        let is_head = parser.head_request();
        let version = parser.fields().version;
        let request_close = parser.fields().request_close;

        let mut response = {
            let head = parser.request_head(&buffer.data[..buffer.end]);
            let body = match body_location {
                BodyLocation::Empty => &[][..],
                BodyLocation::Buffer { start, end } => &buffer.data[start..end],
                BodyLocation::Scratch => body_scratch.as_slice(),
            };
            let mut request = Request::new(head, body, peer_addr);
            if let Some(trailers) = request_trailers.as_ref() {
                request = request.with_trailers(trailers);
            }
            service.call(request).await
        };
        let upgrade = if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            response.take_upgrade()
        } else {
            None
        };

        let force_close = *shutdown_rx.borrow();
        let context = WriteContext {
            is_head,
            version,
            request_close,
            force_close,
            allow_upgrade: upgrade.is_some(),
        };

        let keep_alive = write_response(
            &mut stream,
            response,
            context,
            timeouts,
            &mut response_scratch,
            SystemTime::now(),
        )
        .await?;
        if let Some(upgrade) = upgrade {
            let prefill = buffer.data[buffer.start + request_len..buffer.end].to_vec();
            let (client, mut bridge) = tokio::io::duplex(64 * 1024);
            let upgraded = UpgradedStream::new(client, prefill);
            let handler = upgrade.run(upgraded);
            let pump = tokio::io::copy_bidirectional(&mut bridge, &mut stream);
            tokio::select! {
                _ = handler => {}
                _ = pump => {}
            }
            return Ok(());
        }

        buffer.consume(request_len);
        body_scratch.clear();
        first_request = false;

        if !keep_alive || *shutdown_rx.borrow() {
            linger_close(&mut stream, timeouts.close_drain).await?;
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll};

    use http::StatusCode;
    use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
    use tokio::sync::{Notify, watch};
    use tokio::time::{sleep, timeout};

    use crate::response::Response;

    struct CountingStream<S> {
        inner: S,
        reads: Arc<AtomicUsize>,
        bytes_read: Arc<AtomicUsize>,
    }

    impl<S: AsyncRead + Unpin> AsyncRead for CountingStream<S> {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            let this = self.get_mut();
            let before = buf.filled().len();
            let result = Pin::new(&mut this.inner).poll_read(cx, buf);
            if matches!(&result, Poll::Ready(Ok(()))) {
                let read = buf.filled().len().saturating_sub(before);
                this.reads.fetch_add(1, Ordering::SeqCst);
                this.bytes_read.fetch_add(read, Ordering::SeqCst);
            }
            result
        }
    }

    impl<S: AsyncWrite + Unpin> AsyncWrite for CountingStream<S> {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().inner).poll_flush(cx)
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
        }
    }

    struct BlockingService {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }

    impl Service for BlockingService {
        async fn call<'a>(&'a self, request: Request<'a>) -> Response {
            let _ = request.path();
            self.entered.notify_one();
            self.release.notified().await;
            Response::new(StatusCode::OK, b"ok".as_slice())
        }
    }

    #[tokio::test]
    async fn h1_conn_003_no_reads_are_issued_while_a_handler_runs() {
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let reads = Arc::new(AtomicUsize::new(0));
        let bytes_read = Arc::new(AtomicUsize::new(0));
        let stream = CountingStream {
            inner: server,
            reads: Arc::clone(&reads),
            bytes_read: Arc::clone(&bytes_read),
        };

        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let service = Arc::new(BlockingService {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        });
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);

        let task = tokio::spawn(serve_connection(
            stream,
            service,
            Arc::new(ServerConfig::default()),
            shutdown_rx,
            None,
            Scheme::Http,
        ));

        // One complete request followed by far more pipelined bytes than the
        // read-ahead window.
        let mut payload = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n".to_vec();
        payload.extend(std::iter::repeat_n(b'A', 32 * 1024));
        client.write_all(&payload).await.unwrap();

        timeout(Duration::from_secs(1), entered.notified())
            .await
            .expect("handler did not start");

        let reads_at_entry = reads.load(Ordering::SeqCst);
        let bytes_at_entry = bytes_read.load(Ordering::SeqCst);
        assert!(
            bytes_at_entry < 32 * 1024,
            "the whole pipeline was drained before the handler ran"
        );

        sleep(Duration::from_millis(30)).await;
        assert_eq!(reads.load(Ordering::SeqCst), reads_at_entry);
        assert_eq!(bytes_read.load(Ordering::SeqCst), bytes_at_entry);

        task.abort();
        let _ = task.await;
    }
}
