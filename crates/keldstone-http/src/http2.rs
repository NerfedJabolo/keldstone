//! HTTP/2 transport configuration and the h2 server connection loop.

use std::future::poll_fn;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use h2::server::{self, SendResponse};
use h2::{Reason, RecvStream, SendStream};
use http::header::{self, CONTENT_LENGTH, HOST};
use http::{
    HeaderMap, HeaderName, HeaderValue, Method, Request as HttpRequest, Response as HttpResponse,
    StatusCode,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout, timeout_at};

use crate::config::ServerConfig;
use crate::date::format_http_date;
use crate::headers::{HeaderSpan, Span};
use crate::request::{Request, RequestHead, Scheme, TargetKind, Version};
use crate::request_body::{RequestBody, RequestBodyError};
use crate::response::{Response, ResponseBody, ResponseHeaders, error_response};
use crate::service::Service;
use crate::upgrade::UpgradedStream;

const DEFAULT_MAX_CONCURRENT_STREAMS: u32 = 32;
const DEFAULT_MAX_IN_FLIGHT_REQUESTS: usize = 256;
const MAX_CAPACITY_RESERVE: usize = 64 * 1024;
const CONNECTION_PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const PROTOCOL_ERROR_GOAWAY: [u8; 17] = [
    0, 0, 8, // length: 8
    7, // GOAWAY
    0, // flags
    0, 0, 0, 0, // stream identifier
    0, 0, 0, 0, // last stream identifier
    0, 0, 0, 1, // PROTOCOL_ERROR
];

/// HTTP/2 transport limits.
///
/// Both limits are request-count limits. The per-connection stream limit is
/// advertised to clients as `SETTINGS_MAX_CONCURRENT_STREAMS`; the in-flight
/// limit is shared by every HTTP/2 connection owned by the same listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Http2Config {
    pub(crate) max_concurrent_streams: u32,
    pub(crate) max_in_flight_requests: usize,
}

impl Http2Config {
    /// Create a configuration with the safety defaults of 32 concurrent
    /// streams per connection and 256 in-flight requests per listener.
    pub fn new() -> Self {
        Self {
            max_concurrent_streams: DEFAULT_MAX_CONCURRENT_STREAMS,
            max_in_flight_requests: DEFAULT_MAX_IN_FLIGHT_REQUESTS,
        }
    }

    /// Set the per-connection concurrent stream limit.
    ///
    /// The limit must be greater than zero. It is validated when set so an
    /// invalid configuration cannot reach a listener.
    pub fn max_concurrent_streams(mut self, max: u32) -> io::Result<Self> {
        if max == 0 {
            return Err(invalid_config(
                "HTTP/2 max concurrent streams must be greater than zero",
            ));
        }
        self.max_concurrent_streams = max;
        Ok(self)
    }

    /// Set the in-flight request limit shared by all HTTP/2 connections on the
    /// listener.
    ///
    /// The limit must be greater than zero and no greater than Tokio's
    /// semaphore capacity.
    pub fn max_in_flight_requests(mut self, max: usize) -> io::Result<Self> {
        if max == 0 || max > Semaphore::MAX_PERMITS {
            return Err(invalid_config(
                "HTTP/2 max in-flight requests must be between 1 and Semaphore::MAX_PERMITS",
            ));
        }
        self.max_in_flight_requests = max;
        Ok(self)
    }
}

impl Default for Http2Config {
    fn default() -> Self {
        Self::new()
    }
}

fn invalid_config(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// Serve one HTTP/2 connection after the TLS handshake (or directly for h2c).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn serve_http2_connection<S, V>(
    mut stream: S,
    service: Arc<V>,
    config: Arc<ServerConfig>,
    http2: Http2Config,
    in_flight: Arc<Semaphore>,
    mut shutdown: watch::Receiver<bool>,
    peer_addr: Option<SocketAddr>,
    scheme: Scheme,
    handshake_deadline: Instant,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    V: Service + Send + Sync + 'static,
{
    let header_list_size = u32::try_from(config.limits.max_header_bytes).unwrap_or(u32::MAX);
    let mut builder = server::Builder::new();
    builder
        .max_concurrent_streams(http2.max_concurrent_streams)
        .max_header_list_size(header_list_size);
    builder.enable_connect_protocol();

    let mut preface = [0u8; 24];
    let preface_read = tokio::select! {
        biased;
        _ = wait_for_shutdown(&mut shutdown) => return Ok(()),
        result = timeout_at(handshake_deadline, stream.read_exact(&mut preface)) => result,
    };
    match preface_read {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Err(error),
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP/2 connection preface timed out",
            ));
        }
    }
    if &preface != CONNECTION_PREFACE {
        send_protocol_error_goaway(&mut stream).await;
        return Ok(());
    }
    let stream = PrefixedStream::new(preface.to_vec(), stream);

    let mut handshake_shutdown = shutdown.clone();
    let handshake = tokio::select! {
        biased;
        _ = wait_for_shutdown(&mut handshake_shutdown) => return Ok(()),
        result = timeout_at(handshake_deadline, builder.handshake(stream)) => result,
    };
    let mut connection = match handshake {
        Ok(Ok(connection)) => connection,
        Ok(Err(error)) => return Err(io::Error::other(error)),
        Err(_) => {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP/2 connection preface timed out",
            ));
        }
    };

    let mut tasks: JoinSet<()> = JoinSet::new();
    let mut server_shutting_down = false;
    let mut idle_closing = false;
    let mut idle_close_deadline: Option<Instant> = None;
    let mut idle_deadline = Some(Instant::now() + config.timeouts.keep_alive_idle);

    loop {
        if !server_shutting_down && !idle_closing {
            if !tasks.is_empty() {
                idle_deadline = None;
            } else if idle_deadline.is_none() {
                idle_deadline = Some(Instant::now() + config.timeouts.keep_alive_idle);
            }
        } else {
            idle_deadline = None;
        }

        let idle_wait = async {
            match idle_deadline {
                Some(deadline) => sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };
        let idle_close_wait = async {
            match idle_close_deadline {
                Some(deadline) => sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        };

        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown), if !server_shutting_down => {
                server_shutting_down = true;
                connection.graceful_shutdown();
            }
            maybe = connection.accept() => {
                match maybe {
                    Some(Ok((request, respond))) => {
                        if idle_closing {
                            let mut respond = respond;
                            respond.send_reset(Reason::REFUSED_STREAM);
                            continue;
                        }
                        match in_flight.clone().try_acquire_owned() {
                            Ok(permit) => {
                                let service = Arc::clone(&service);
                                let config = Arc::clone(&config);
                                tasks.spawn(async move {
                                    let _permit = permit;
                                    handle_h2_stream(
                                        request,
                                        respond,
                                        service,
                                        config,
                                        scheme,
                                        peer_addr,
                                    ).await;
                                });
                                idle_deadline = None;
                            }
                            Err(_) => {
                                let mut respond = respond;
                                respond.send_reset(Reason::REFUSED_STREAM);
                            }
                        }
                    }
                    Some(Err(_)) | None => break,
                }
            }
            joined = tasks.join_next(), if !tasks.is_empty() => {
                // A stream task's panic or cancellation is stream-local. The
                // h2 connection remains available for other streams, and the
                // dropped response handle lets h2 reset only that stream.
                let _ = joined;
            }
            _ = idle_close_wait, if idle_close_deadline.is_some() => {
                break;
            }
            _ = idle_wait, if idle_deadline.is_some()
                && !server_shutting_down
                && !idle_closing =>
            {
                // No stream is active. Send GOAWAY and give the flush a
                // bounded window before dropping the connection.
                connection.abrupt_shutdown(Reason::NO_ERROR);
                idle_closing = true;
                idle_close_deadline = Some(Instant::now() + config.timeouts.write);
            }
        }
    }

    while let Some(joined) = tasks.join_next().await {
        let _ = joined;
    }
    Ok(())
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    loop {
        if *shutdown.borrow() {
            return;
        }
        if shutdown.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

struct PrefixedStream<S> {
    prefix: Vec<u8>,
    offset: usize,
    inner: S,
}

impl<S> PrefixedStream<S> {
    fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self {
            prefix,
            offset: 0,
            inner,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let remaining = &this.prefix[this.offset..];
        if !remaining.is_empty() {
            let length = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..length]);
            this.offset += length;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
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

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

async fn send_protocol_error_goaway<S>(stream: &mut S)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let _ = stream.write_all(&PROTOCOL_ERROR_GOAWAY).await;
    let _ = stream.flush().await;
    let _ = stream.shutdown().await;
    // The invalid preface can be longer than the 24 bytes we inspected.
    // Drain briefly so closing the socket does not turn into a TCP reset
    // that hides the GOAWAY frame from the peer.
    let _ = timeout(Duration::from_millis(100), async {
        let mut buffer = [0u8; 256];
        loop {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await;
}

async fn handle_h2_stream<V>(
    request: HttpRequest<RecvStream>,
    mut respond: SendResponse<Bytes>,
    service: Arc<V>,
    config: Arc<ServerConfig>,
    listener_scheme: Scheme,
    peer_addr: Option<SocketAddr>,
) where
    V: Service + Send + Sync + 'static,
{
    let write_timeout = config.timeouts.write;
    let body_deadline = Instant::now() + config.timeouts.body_read;
    let (parts, mut recv) = request.into_parts();
    let upgrade_protocol = parts
        .extensions
        .get::<h2::ext::Protocol>()
        .map(|protocol| protocol.as_str().to_owned());
    let method = parts.method;
    let uri = parts.uri;
    let headers = parts.headers;
    let is_head = method == Method::HEAD;
    let has_body = !recv.is_end_stream() && upgrade_protocol.is_none();

    if method == Method::CONNECT {
        if upgrade_protocol.is_none() {
            reject_h2_stream(respond, StatusCode::NOT_IMPLEMENTED, is_head, write_timeout).await;
            return;
        }
    } else if upgrade_protocol.is_some() {
        reject_h2_stream(respond, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    }

    if headers.iter().count() > config.limits.max_header_count {
        reject_h2_stream(
            respond,
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            is_head,
            write_timeout,
        )
        .await;
        return;
    }

    let Some(authority) = uri.authority() else {
        reject_h2_stream(respond, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    };
    if authority.as_str().is_empty() {
        reject_h2_stream(respond, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    }

    let request_scheme = match uri.scheme_str() {
        Some(value) if value.eq_ignore_ascii_case("https") => Scheme::Https,
        Some(value) if value.eq_ignore_ascii_case("http") => Scheme::Http,
        _ => {
            reject_h2_stream(respond, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
            return;
        }
    };
    if request_scheme != listener_scheme {
        reject_h2_stream(respond, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    }

    let authority = authority.as_str().as_bytes().to_vec();
    if host_conflicts(&authority, &headers) {
        reject_h2_stream(respond, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    }

    let Some(target) = uri
        .path_and_query()
        .map(|path| path.as_str().as_bytes().to_vec())
    else {
        reject_h2_stream(respond, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    };
    let Some(target_kind) = classify_target(&method, &target) else {
        reject_h2_stream(respond, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    };

    let oversized_declared_body = headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .is_some_and(|length| length > config.limits.max_body_bytes);
    if oversized_declared_body {
        reject_h2_stream(
            respond,
            StatusCode::PAYLOAD_TOO_LARGE,
            is_head,
            write_timeout,
        )
        .await;
        return;
    }

    match expect_state(&headers) {
        ExpectState::Unsupported => {
            reject_h2_stream(
                respond,
                StatusCode::EXPECTATION_FAILED,
                is_head,
                write_timeout,
            )
            .await;
            return;
        }
        ExpectState::Continue if has_body => {
            let mut informational = HttpResponse::new(());
            *informational.status_mut() = StatusCode::CONTINUE;
            if respond.send_informational(informational).is_err() {
                respond.send_reset(Reason::CANCEL);
                return;
            }
        }
        ExpectState::None | ExpectState::Continue => {}
    }

    if let Some(protocol) = upgrade_protocol {
        let (header_buffer, header_spans) = copy_request_headers(&headers);
        let (path_end, query) = match target.iter().position(|&byte| byte == b'?') {
            Some(index) => (&target[..index], Some(&target[index + 1..])),
            None => (target.as_slice(), None),
        };
        let path = if target_kind == TargetKind::Asterisk {
            target.as_slice()
        } else {
            path_end
        };
        let head = RequestHead::new(
            &method,
            Version::Http2,
            listener_scheme,
            target_kind,
            &header_buffer,
            &header_spans,
            &target,
            path,
            query,
            Some(authority.as_slice()),
        );
        let request = Request::new(head, &[], peer_addr).with_protocol(Some(protocol.as_str()));
        let response = tokio::select! {
            biased;
            response = service.call(request) => Some(response),
            _ = wait_for_h2_peer_reset(&mut respond) => None,
        };
        let Some(response) = response else {
            respond.send_reset(Reason::CANCEL);
            return;
        };
        let _ = send_h2_upgrade_response(response, respond, recv, write_timeout).await;
        return;
    }

    if config.stream_request_bodies && has_body {
        let (header_buffer, header_spans) = copy_request_headers(&headers);
        let (path_end, query) = match target.iter().position(|&byte| byte == b'?') {
            Some(index) => (&target[..index], Some(&target[index + 1..])),
            None => (target.as_slice(), None),
        };
        let path = if target_kind == TargetKind::Asterisk {
            target.as_slice()
        } else {
            path_end
        };
        let head = RequestHead::new(
            &method,
            Version::Http2,
            listener_scheme,
            target_kind,
            &header_buffer,
            &header_spans,
            &target,
            path,
            query,
            Some(authority.as_slice()),
        );
        let (sender, receiver) = mpsc::channel(8);
        let body_handle = RequestBody::from_receiver(receiver);
        let request = Request::new_streaming(head, &body_handle, peer_addr);
        let mut service_future = Box::pin(service.call(request));
        let mut pump_future = Box::pin(pump_h2_body(
            &mut recv,
            body_deadline,
            config.limits.max_body_bytes,
            sender,
        ));
        let mut pump_done = false;
        let response = loop {
            if pump_done {
                drop(pump_future);
                break tokio::select! {
                    biased;
                    response = &mut service_future => Some(response),
                    _ = wait_for_h2_peer_reset(&mut respond) => None,
                };
            }
            tokio::select! {
                biased;
                response = &mut service_future => break Some(response),
                _ = wait_for_h2_peer_reset(&mut respond) => break None,
                outcome = &mut pump_future => {
                    match outcome {
                        H2PumpOutcome::Complete | H2PumpOutcome::Failed => {
                            pump_done = true;
                        }
                        H2PumpOutcome::Cancelled => break None,
                    }
                }
            }
        };
        let Some(response) = response else {
            respond.send_reset(Reason::CANCEL);
            return;
        };
        let _ = send_h2_response(response, respond, is_head, write_timeout).await;
        return;
    }

    let (body, request_trailers) =
        match read_h2_body(&mut recv, body_deadline, config.limits.max_body_bytes).await {
            BodyRead::Complete(body, trailers) => (body, trailers),
            BodyRead::TooLarge => {
                reject_h2_stream(
                    respond,
                    StatusCode::PAYLOAD_TOO_LARGE,
                    is_head,
                    write_timeout,
                )
                .await;
                return;
            }
            BodyRead::TimedOut => {
                reject_h2_stream(respond, StatusCode::REQUEST_TIMEOUT, is_head, write_timeout)
                    .await;
                return;
            }
            BodyRead::Error => return,
        };

    let (header_buffer, header_spans) = copy_request_headers(&headers);

    let (path_end, query) = match target.iter().position(|&byte| byte == b'?') {
        Some(index) => (&target[..index], Some(&target[index + 1..])),
        None => (target.as_slice(), None),
    };
    let path = if target_kind == TargetKind::Asterisk {
        target.as_slice()
    } else {
        path_end
    };

    let request = {
        let head = RequestHead::new(
            &method,
            Version::Http2,
            listener_scheme,
            target_kind,
            &header_buffer,
            &header_spans,
            &target,
            path,
            query,
            Some(authority.as_slice()),
        );
        let mut request = Request::new(head, &body, peer_addr);
        if !request_trailers.is_empty() {
            request = request.with_trailers(&request_trailers);
        }
        request
    };
    let response = tokio::select! {
        biased;
        response = service.call(request) => Some(response),
        _ = wait_for_h2_peer_reset(&mut respond) => None,
    };
    let Some(response) = response else {
        respond.send_reset(Reason::CANCEL);
        return;
    };
    let _ = send_h2_response(response, respond, is_head, write_timeout).await;
}

pub(crate) enum ExpectState {
    None,
    Continue,
    Unsupported,
}

pub(crate) fn expect_state(headers: &HeaderMap) -> ExpectState {
    let mut continue_seen = false;
    for value in headers.get_all(header::EXPECT).iter() {
        for item in value.as_bytes().split(|&byte| byte == b',') {
            let item = trim_ows(item);
            if item.is_empty() {
                continue;
            }
            if !item.eq_ignore_ascii_case(b"100-continue") {
                return ExpectState::Unsupported;
            }
            continue_seen = true;
        }
    }
    if continue_seen {
        ExpectState::Continue
    } else {
        ExpectState::None
    }
}

pub(crate) fn host_conflicts(authority: &[u8], headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(HOST).iter();
    match hosts.next() {
        Some(host) => {
            hosts.next().is_some() || !trim_ows(host.as_bytes()).eq_ignore_ascii_case(authority)
        }
        None => false,
    }
}

pub(crate) fn classify_target(method: &Method, target: &[u8]) -> Option<TargetKind> {
    if target == b"*" {
        (method == Method::OPTIONS).then_some(TargetKind::Asterisk)
    } else if target.starts_with(b"/") {
        Some(TargetKind::Origin)
    } else {
        None
    }
}

pub(crate) fn copy_request_headers(headers: &HeaderMap) -> (Vec<u8>, Vec<HeaderSpan>) {
    let mut buffer = Vec::new();
    let mut spans = Vec::with_capacity(headers.len());
    for (name, value) in headers.iter() {
        let value = trim_ows(value.as_bytes());
        let start = buffer.len();
        buffer.extend_from_slice(name.as_str().as_bytes());
        buffer.extend_from_slice(b": ");
        let value_start = buffer.len();
        buffer.extend_from_slice(value);
        buffer.extend_from_slice(b"\r\n");
        spans.push(HeaderSpan {
            name: Span::new(start, value_start - 2),
            value: Span::new(value_start, value_start + value.len()),
        });
    }
    (buffer, spans)
}

enum BodyRead {
    Complete(Vec<u8>, HeaderMap),
    TooLarge,
    TimedOut,
    Error,
}

enum H2PumpOutcome {
    Complete,
    Failed,
    Cancelled,
}

/// True when an h2 error reports a stream reset sent by the peer rather than
/// a local library or stream failure. A peer `RST_STREAM` cancels the handler;
/// local body failures (timeout, size limit, or transport errors) are delivered
/// to the handler through the body channel instead.
fn is_h2_peer_reset(error: &h2::Error) -> bool {
    error.is_reset() && error.is_remote()
}

/// Resolve when the peer resets this HTTP/2 stream.
///
/// `SendResponse::poll_reset` reports the reset reason, or an error if the
/// stream can no longer be used. Either result means the peer has abandoned
/// the exchange, so the waiting handler can be dropped.
async fn wait_for_h2_peer_reset(respond: &mut SendResponse<Bytes>) {
    poll_fn(|cx| match respond.poll_reset(cx) {
        Poll::Ready(_) => Poll::Ready(()),
        Poll::Pending => Poll::Pending,
    })
    .await;
}

async fn pump_h2_body(
    recv: &mut RecvStream,
    deadline: Instant,
    max_body_bytes: u64,
    sender: mpsc::Sender<Result<Bytes, RequestBodyError>>,
) -> H2PumpOutcome {
    let mut total = 0u64;
    loop {
        match timeout_at(deadline, recv.data()).await {
            Err(_) => {
                let _ = sender.send(Err(RequestBodyError::TimedOut)).await;
                return H2PumpOutcome::Failed;
            }
            Ok(None) => return H2PumpOutcome::Complete,
            Ok(Some(Err(error))) => {
                if is_h2_peer_reset(&error) {
                    return H2PumpOutcome::Cancelled;
                }
                let _ = sender
                    .send(Err(RequestBodyError::Io(io::Error::other(
                        "HTTP/2 request body stream failed",
                    ))))
                    .await;
                return H2PumpOutcome::Failed;
            }
            Ok(Some(Ok(data))) => {
                total = total.saturating_add(data.len() as u64);
                if total > max_body_bytes {
                    let _ = sender.send(Err(RequestBodyError::TooLarge)).await;
                    return H2PumpOutcome::Failed;
                }
                let len = data.len();
                if sender.send(Ok(data)).await.is_err() {
                    return H2PumpOutcome::Failed;
                }
                let _ = recv.flow_control().release_capacity(len);
            }
        }
    }
}

async fn read_h2_body(recv: &mut RecvStream, deadline: Instant, max_body_bytes: u64) -> BodyRead {
    let mut body = Vec::new();
    loop {
        match timeout_at(deadline, recv.data()).await {
            Err(_) => return BodyRead::TimedOut,
            Ok(None) => break,
            Ok(Some(Err(_))) => return BodyRead::Error,
            Ok(Some(Ok(data))) => {
                let next_len = (body.len() as u64).saturating_add(data.len() as u64);
                if next_len > max_body_bytes {
                    return BodyRead::TooLarge;
                }
                let len = data.len();
                body.extend_from_slice(&data);
                let _ = recv.flow_control().release_capacity(len);
            }
        }
    }

    match timeout_at(deadline, recv.trailers()).await {
        Err(_) => BodyRead::TimedOut,
        Ok(Err(_)) => BodyRead::Error,
        Ok(Ok(trailers)) => BodyRead::Complete(body, trailers.unwrap_or_default()),
    }
}

async fn send_h2_upgrade_response(
    mut response: Response,
    mut respond: SendResponse<Bytes>,
    recv: RecvStream,
    write_timeout: Duration,
) -> Result<(), H2SendError> {
    if response.status().is_informational() {
        response = error_response(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let upgraded = response.status() == StatusCode::OK
        && response.has_upgrade()
        && matches!(response.body(), ResponseBody::Empty);
    if response.has_upgrade() && !upgraded {
        response = error_response(StatusCode::INTERNAL_SERVER_ERROR);
    }

    if upgraded {
        let upgrade = response.take_upgrade().ok_or(H2SendError::H2)?;
        let response_headers = response.headers().clone();
        let mut http_response = HttpResponse::new(());
        *http_response.status_mut() = StatusCode::OK;
        copy_h2_response_headers(&response_headers, http_response.headers_mut());
        let date = format_http_date(SystemTime::now());
        let date = HeaderValue::from_bytes(&date).map_err(|_| H2SendError::InvalidHeader)?;
        http_response.headers_mut().insert(header::DATE, date);
        let send = match respond.send_response(http_response, false) {
            Ok(send) => send,
            Err(_) => {
                respond.send_reset(Reason::INTERNAL_ERROR);
                return Err(H2SendError::H2);
            }
        };
        let stream = H2TunnelStream::new(recv, send);
        upgrade.run(UpgradedStream::new(stream, Vec::new())).await;
        Ok(())
    } else {
        send_h2_response(response, respond, false, write_timeout).await
    }
}

struct H2TunnelStream {
    recv: RecvStream,
    send: SendStream<Bytes>,
    read_buf: Option<Bytes>,
    read_eof: bool,
    write_closed: bool,
}

impl H2TunnelStream {
    fn new(recv: RecvStream, send: SendStream<Bytes>) -> Self {
        Self {
            recv,
            send,
            read_buf: None,
            read_eof: false,
            write_closed: false,
        }
    }
}

impl Unpin for H2TunnelStream {}

impl AsyncRead for H2TunnelStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if buf.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            if let Some(pending) = this.read_buf.take() {
                let take = pending.len().min(buf.remaining());
                buf.put_slice(&pending[..take]);
                if take < pending.len() {
                    this.read_buf = Some(pending.slice(take..));
                }
                return Poll::Ready(Ok(()));
            }
            if this.read_eof {
                return Poll::Ready(Ok(()));
            }
            match this.recv.poll_data(cx) {
                Poll::Ready(Some(Ok(data))) => {
                    let len = data.len();
                    let _ = this.recv.flow_control().release_capacity(len);
                    if len == 0 {
                        continue;
                    }
                    this.read_buf = Some(data);
                }
                Poll::Ready(Some(Err(error))) => {
                    return Poll::Ready(Err(io::Error::other(error)));
                }
                Poll::Ready(None) => {
                    this.read_eof = true;
                    return Poll::Ready(Ok(()));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl AsyncWrite for H2TunnelStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let this = self.get_mut();
        if this.write_closed {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "HTTP/2 tunnel is closed",
            )));
        }
        this.send
            .reserve_capacity(buf.len().min(MAX_CAPACITY_RESERVE));
        if this.send.capacity() == 0 {
            match this.send.poll_capacity(cx) {
                Poll::Ready(Some(Ok(_))) => {}
                Poll::Ready(Some(Err(error))) => {
                    return Poll::Ready(Err(io::Error::other(error)));
                }
                Poll::Ready(None) => {
                    this.write_closed = true;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "HTTP/2 tunnel is closed",
                    )));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
        let capacity = this.send.capacity();
        if capacity == 0 {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let take = capacity.min(buf.len());
        if let Err(error) = this
            .send
            .send_data(Bytes::copy_from_slice(&buf[..take]), false)
        {
            this.write_closed = true;
            return Poll::Ready(Err(io::Error::other(error)));
        }
        Poll::Ready(Ok(take))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.write_closed {
            return Poll::Ready(Ok(()));
        }
        this.write_closed = true;
        match this.send.send_data(Bytes::new(), true) {
            Ok(()) => Poll::Ready(Ok(())),
            Err(error) => Poll::Ready(Err(io::Error::other(error))),
        }
    }
}

async fn reject_h2_stream(
    respond: SendResponse<Bytes>,
    status: StatusCode,
    is_head: bool,
    write_timeout: Duration,
) {
    let _ = send_h2_response(error_response(status), respond, is_head, write_timeout).await;
}

enum SendBody {
    None,
    Full(Bytes),
    Stream(crate::response::ResponseStream),
}

#[derive(Debug)]
enum H2SendError {
    H2,
    Timeout,
    Body,
    Length,
    InvalidHeader,
}

impl H2SendError {
    fn reset_reason(&self) -> Reason {
        match self {
            Self::Timeout => Reason::CANCEL,
            Self::Body | Self::Length | Self::InvalidHeader => Reason::INTERNAL_ERROR,
            Self::H2 => Reason::CANCEL,
        }
    }
}

async fn send_h2_response(
    response: Response,
    mut respond: SendResponse<Bytes>,
    is_head: bool,
    write_timeout: Duration,
) -> Result<(), H2SendError> {
    let response = if response.status().is_informational() {
        error_response(StatusCode::INTERNAL_SERVER_ERROR)
    } else {
        response
    };
    let status = response.status();
    let response_headers = response.headers().clone();
    let content_length_hint = response.content_length_hint();
    let mut trailers = response.sanitized_trailers();
    let body = response.into_body();

    let no_content = status == StatusCode::NO_CONTENT || status == StatusCode::NOT_MODIFIED;
    let reset_content = status == StatusCode::RESET_CONTENT;
    if no_content || reset_content || is_head {
        trailers.clear();
    }
    let has_trailers = !trailers.is_empty();
    let (content_length, send_body) = if no_content {
        (None, SendBody::None)
    } else if reset_content {
        (Some(0), SendBody::None)
    } else if is_head {
        match body {
            ResponseBody::Empty => (Some(0), SendBody::None),
            ResponseBody::Full(body) => (Some(body.len() as u64), SendBody::None),
            ResponseBody::Stream(_) => (content_length_hint, SendBody::None),
        }
    } else {
        match body {
            ResponseBody::Empty => (Some(0), SendBody::None),
            ResponseBody::Full(body) => (Some(body.len() as u64), SendBody::Full(body)),
            ResponseBody::Stream(stream) => (content_length_hint, SendBody::Stream(stream)),
        }
    };

    let mut http_response = HttpResponse::new(());
    *http_response.status_mut() = status;
    copy_h2_response_headers(&response_headers, http_response.headers_mut());
    if let Some(length) = content_length {
        let value =
            HeaderValue::from_str(&length.to_string()).map_err(|_| H2SendError::InvalidHeader)?;
        http_response.headers_mut().insert(CONTENT_LENGTH, value);
    }
    let date = format_http_date(SystemTime::now());
    let date = HeaderValue::from_bytes(&date).map_err(|_| H2SendError::InvalidHeader)?;
    http_response.headers_mut().insert(header::DATE, date);

    let needs_body = !matches!(send_body, SendBody::None) || has_trailers;
    let mut send = match respond.send_response(http_response, !needs_body) {
        Ok(send) => send,
        Err(_) => {
            respond.send_reset(Reason::INTERNAL_ERROR);
            return Err(H2SendError::H2);
        }
    };

    match send_body {
        SendBody::None => {}
        SendBody::Full(body) => {
            if let Err(error) = send_body_bytes(&mut send, body, !has_trailers, write_timeout).await
            {
                send.send_reset(error.reset_reason());
                return Err(error);
            }
        }
        SendBody::Stream(mut stream) => {
            let mut remaining = content_length;
            loop {
                match poll_fn(|cx| stream.as_mut().poll_next(cx)).await {
                    Some(Ok(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        if let Some(remaining) = remaining.as_mut() {
                            if chunk.len() as u64 > *remaining {
                                send.send_reset(Reason::INTERNAL_ERROR);
                                return Err(H2SendError::Length);
                            }
                            *remaining -= chunk.len() as u64;
                        }
                        if let Err(error) =
                            send_body_bytes(&mut send, chunk, false, write_timeout).await
                        {
                            send.send_reset(error.reset_reason());
                            return Err(error);
                        }
                    }
                    Some(Err(_)) => {
                        send.send_reset(Reason::INTERNAL_ERROR);
                        return Err(H2SendError::Body);
                    }
                    None => break,
                }
            }
            if remaining.is_some_and(|remaining| remaining != 0) {
                send.send_reset(Reason::INTERNAL_ERROR);
                return Err(H2SendError::Length);
            }
            if !has_trailers && send.send_data(Bytes::new(), true).is_err() {
                send.send_reset(Reason::CANCEL);
                return Err(H2SendError::H2);
            }
        }
    }
    if has_trailers && send.send_trailers(trailers).is_err() {
        send.send_reset(Reason::INTERNAL_ERROR);
        return Err(H2SendError::H2);
    }

    Ok(())
}

impl From<h2::Error> for H2SendError {
    fn from(_: h2::Error) -> Self {
        Self::H2
    }
}

pub(crate) fn is_h2_managed_response_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-connection"
            | "transfer-encoding"
            | "upgrade"
            | "te"
            | "trailer"
            | "date"
            | "content-length"
            | "http2-settings"
    )
}

pub(crate) fn copy_h2_response_headers(headers: &ResponseHeaders, destination: &mut HeaderMap) {
    for (name, value) in headers.iter() {
        if is_h2_managed_response_header(name) {
            continue;
        }
        destination.append(name.clone(), value.clone());
    }
}

async fn send_body_bytes(
    send: &mut SendStream<Bytes>,
    mut data: Bytes,
    end_of_stream: bool,
    write_timeout: Duration,
) -> Result<(), H2SendError> {
    if data.is_empty() {
        if end_of_stream {
            send.send_data(Bytes::new(), true)?;
        }
        return Ok(());
    }

    let deadline = Instant::now() + write_timeout;
    while !data.is_empty() {
        if send.capacity() == 0 {
            send.reserve_capacity(data.len().min(MAX_CAPACITY_RESERVE));
            wait_for_capacity(send, deadline).await?;
        }
        let capacity = send.capacity();
        if capacity == 0 {
            wait_for_capacity(send, deadline).await?;
            continue;
        }
        let take = capacity.min(data.len());
        let piece = data.split_to(take);
        let last = data.is_empty();
        send.send_data(piece, end_of_stream && last)?;
        if !last {
            send.reserve_capacity(data.len().min(MAX_CAPACITY_RESERVE));
        }
    }
    Ok(())
}

async fn wait_for_capacity(
    send: &mut SendStream<Bytes>,
    deadline: Instant,
) -> Result<(), H2SendError> {
    let capacity = poll_fn(|cx| match send.poll_capacity(cx) {
        Poll::Ready(Some(Ok(capacity))) => Poll::Ready(Ok(capacity)),
        Poll::Ready(Some(Err(_))) => Poll::Ready(Err(H2SendError::H2)),
        Poll::Ready(None) => Poll::Ready(Err(H2SendError::H2)),
        Poll::Pending => Poll::Pending,
    });
    match timeout_at(deadline, capacity).await {
        Ok(result) => result.map(|_| ()),
        Err(_) => Err(H2SendError::Timeout),
    }
}

fn trim_ows(value: &[u8]) -> &[u8] {
    let mut start = 0;
    while matches!(value.get(start), Some(b' ' | b'\t')) {
        start += 1;
    }
    let mut end = value.len();
    while end > start && matches!(value.get(end - 1), Some(b' ' | b'\t')) {
        end -= 1;
    }
    &value[start..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h2_lim_001_config_defaults_and_validation() {
        let defaults = Http2Config::new();
        assert_eq!(defaults.max_concurrent_streams, 32);
        assert_eq!(defaults.max_in_flight_requests, 256);

        let configured = Http2Config::new()
            .max_concurrent_streams(64)
            .expect("positive stream limit")
            .max_in_flight_requests(512)
            .expect("positive in-flight limit");
        assert_eq!(configured.max_concurrent_streams, 64);
        assert_eq!(configured.max_in_flight_requests, 512);

        assert!(Http2Config::new().max_concurrent_streams(0).is_err());
        assert!(Http2Config::new().max_in_flight_requests(0).is_err());
        assert!(
            Http2Config::new()
                .max_in_flight_requests(Semaphore::MAX_PERMITS)
                .is_ok()
        );
        assert!(
            Http2Config::new()
                .max_in_flight_requests(Semaphore::MAX_PERMITS + 1)
                .is_err()
        );
    }
}
