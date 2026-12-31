//! HTTP/3 over QUIC configuration and server connection handling.

use std::future::poll_fn;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::{Buf, Bytes};
use h3::error::{Code, StreamError};
use h3::server::RequestStream;
use h3_quinn::quinn;
use http::header::{self, CONTENT_LENGTH};
use http::{HeaderMap, HeaderValue, Method, Response as HttpResponse, StatusCode};
use tokio::sync::{Semaphore, mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout, timeout_at};

use crate::config::ServerConfig;
use crate::date::format_http_date;
use crate::http2::{
    ExpectState, classify_target, copy_h2_response_headers, copy_request_headers, expect_state,
    host_conflicts,
};
use crate::request::{Request, RequestHead, Scheme, TargetKind, Version};
use crate::request_body::{RequestBody, RequestBodyError};
use crate::response::{Response, ResponseBody, error_response};
use crate::server::wait_for_shutdown;
use crate::service::Service;
use crate::transport::TransportConfig;

const DEFAULT_MAX_CONCURRENT_STREAMS: u32 = 100;
const DEFAULT_MAX_IN_FLIGHT_REQUESTS: usize = 256;

type RecvStream = h3_quinn::RecvStream;

/// HTTP/3 transport limits.
///
/// The stream limit is advertised to the peer through QUIC's
/// `initial_max_streams_bidi`; the in-flight limit is shared by all HTTP/3
/// connections owned by the same listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Http3Config {
    pub(crate) max_concurrent_streams: u32,
    pub(crate) max_in_flight_requests: usize,
    pub(crate) allow_early_data: bool,
}

impl Http3Config {
    /// Create a configuration with 100 concurrent streams per connection and
    /// 256 in-flight requests per listener.
    pub fn new() -> Self {
        Self {
            max_concurrent_streams: DEFAULT_MAX_CONCURRENT_STREAMS,
            max_in_flight_requests: DEFAULT_MAX_IN_FLIGHT_REQUESTS,
            allow_early_data: false,
        }
    }

    /// Set the per-connection concurrent bidirectional stream limit.
    pub fn max_concurrent_streams(mut self, max: u32) -> io::Result<Self> {
        if max == 0 {
            return Err(invalid_config(
                "HTTP/3 max concurrent streams must be greater than zero",
            ));
        }
        self.max_concurrent_streams = max;
        Ok(self)
    }

    /// Set the in-flight request limit shared by all HTTP/3 connections on the
    /// listener.
    pub fn max_in_flight_requests(mut self, max: usize) -> io::Result<Self> {
        if max == 0 || max > Semaphore::MAX_PERMITS {
            return Err(invalid_config(
                "HTTP/3 max in-flight requests must be between 1 and Semaphore::MAX_PERMITS",
            ));
        }
        self.max_in_flight_requests = max;
        Ok(self)
    }

    /// Allow QUIC 0-RTT early data.
    ///
    /// Early data is disabled by default. When enabled, only safe HTTP methods
    /// (`GET`, `HEAD`, `OPTIONS`) are dispatched; other early requests receive
    /// 425 Too Early. Applications using early data should also place
    /// idempotency or replay protection in front of any state-changing route.
    pub fn allow_early_data(mut self, allow: bool) -> Self {
        self.allow_early_data = allow;
        self
    }
}

impl Default for Http3Config {
    fn default() -> Self {
        Self::new()
    }
}

fn invalid_config(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum H3HeaderError {
    ContentLength,
    ConnectionSpecific,
    InvalidTe,
}

/// Validate HTTP/3 request fields that the `h3` crate leaves to the
/// application. Connection-specific fields are prohibited by RFC 9114 §4.2,
/// `TE` may only name `trailers`, and `Content-Length` must be a single
/// decimal value. These checks cover the same framing concerns that the `h2`
/// crate enforces for HTTP/2 requests and the HTTP/1.1 parser enforces for
/// buffered bodies.
fn validate_h3_request_headers(headers: &HeaderMap) -> Result<Option<u64>, H3HeaderError> {
    let mut content_length = None;
    let mut content_length_seen = false;
    for (name, value) in headers.iter() {
        match name.as_str() {
            "content-length" => {
                if content_length_seen {
                    return Err(H3HeaderError::ContentLength);
                }
                content_length_seen = true;
                content_length = Some(parse_h3_content_length(value.as_bytes())?);
            }
            "connection" | "proxy-connection" | "keep-alive" | "transfer-encoding" | "upgrade"
            | "http2-settings" => return Err(H3HeaderError::ConnectionSpecific),
            "te" => validate_h3_te(value.as_bytes())?,
            _ => {}
        }
    }
    Ok(content_length)
}

fn parse_h3_content_length(value: &[u8]) -> Result<u64, H3HeaderError> {
    let value = value.trim_ascii();
    if value.is_empty() {
        return Err(H3HeaderError::ContentLength);
    }
    let mut length = 0_u64;
    for &byte in value {
        if !byte.is_ascii_digit() {
            return Err(H3HeaderError::ContentLength);
        }
        length = length
            .checked_mul(10)
            .and_then(|current| current.checked_add(u64::from(byte - b'0')))
            .ok_or(H3HeaderError::ContentLength)?;
    }
    Ok(length)
}

fn validate_h3_te(value: &[u8]) -> Result<(), H3HeaderError> {
    let value = std::str::from_utf8(value).map_err(|_| H3HeaderError::InvalidTe)?;
    let mut trailers_seen = false;
    for item in value.split(',') {
        let item = item.trim_matches([' ', '\t']);
        if item.is_empty() {
            continue;
        }
        if !item.eq_ignore_ascii_case("trailers") {
            return Err(H3HeaderError::InvalidTe);
        }
        trailers_seen = true;
    }
    if trailers_seen {
        Ok(())
    } else {
        Err(H3HeaderError::InvalidTe)
    }
}

pub(crate) async fn serve_http3_transport<S>(
    local_addr: SocketAddr,
    service: Arc<S>,
    config: Arc<ServerConfig>,
    transport: TransportConfig,
    http3: Http3Config,
    connections: Arc<Semaphore>,
    mut shutdown: watch::Receiver<bool>,
) -> io::Result<()>
where
    S: Service + Send + Sync + 'static,
{
    let mut server_config = transport.quic_server_config(http3.allow_early_data)?;
    server_config.max_incoming(config.limits.max_connections);
    let mut quic_transport = quinn::TransportConfig::default();
    quic_transport.max_concurrent_bidi_streams(http3.max_concurrent_streams.into());
    let idle = config
        .timeouts
        .keep_alive_idle
        .max(Duration::from_millis(1));
    let idle = quinn::IdleTimeout::try_from(idle)
        .map_err(|_| invalid_config("HTTP/3 keep-alive idle timeout is out of range"))?;
    quic_transport.max_idle_timeout(Some(idle));
    server_config.transport_config(Arc::new(quic_transport));

    let endpoint = quinn::Endpoint::server(server_config, local_addr)?;
    let in_flight = Arc::new(Semaphore::new(http3.max_in_flight_requests));
    let mut tasks: JoinSet<()> = JoinSet::new();

    loop {
        while tasks.try_join_next().is_some() {}

        let permit = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown) => break,
            permit = connections.clone().acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => break,
            },
        };

        let incoming = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown) => {
                drop(permit);
                break;
            }
            incoming = endpoint.accept() => incoming,
        };
        let Some(incoming) = incoming else {
            drop(permit);
            break;
        };

        let service = Arc::clone(&service);
        let config = Arc::clone(&config);
        let in_flight = Arc::clone(&in_flight);
        let shutdown = shutdown.clone();
        tasks.spawn(async move {
            let _permit = permit;
            serve_http3_connection(incoming, service, config, in_flight, shutdown).await;
        });
    }

    let deadline = Instant::now() + config.timeouts.shutdown_grace;
    loop {
        if tasks.is_empty() {
            break;
        }
        match timeout_at(deadline, tasks.join_next()).await {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {
                tasks.abort_all();
                while tasks.join_next().await.is_some() {}
                break;
            }
        }
    }
    endpoint.close(0u32.into(), b"shutdown");
    Ok(())
}

async fn serve_http3_connection<S>(
    incoming: quinn::Incoming,
    service: Arc<S>,
    config: Arc<ServerConfig>,
    in_flight: Arc<Semaphore>,
    mut shutdown: watch::Receiver<bool>,
) where
    S: Service + Send + Sync + 'static,
{
    let connection = match incoming.await {
        Ok(connection) => connection,
        Err(_) => return,
    };
    let peer_addr = connection.remote_address();
    let mut builder = h3::server::builder();
    builder.max_field_section_size(config.limits.max_header_bytes as u64);
    let mut connection = match builder
        .build(h3_quinn::Connection::new(connection.clone()))
        .await
    {
        Ok(connection) => connection,
        Err(_) => {
            connection.close(0u32.into(), b"h3 setup failed");
            return;
        }
    };

    let mut tasks: JoinSet<()> = JoinSet::new();
    let mut shutting_down = false;
    loop {
        if shutting_down && tasks.is_empty() {
            break;
        }
        let mut send_goaway = false;
        tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown), if !shutting_down => {
                shutting_down = true;
                send_goaway = true;
            }
            accepted = connection.accept(), if !shutting_down => {
                match accepted {
                    Ok(Some(resolver)) => {
                        match in_flight.clone().try_acquire_owned() {
                            Ok(permit) => {
                                let service = Arc::clone(&service);
                                let config = Arc::clone(&config);
                                tasks.spawn(async move {
                                    let _permit = permit;
                                    handle_h3_stream(resolver, service, config, Some(peer_addr))
                                        .await;
                                });
                            }
                            Err(_) => {
                                let header_deadline =
                                    Instant::now() + config.timeouts.header_read;
                                if let Ok(Ok((request, stream))) =
                                    timeout_at(header_deadline, resolver.resolve_request()).await
                                {
                                    let is_head = request.method() == Method::HEAD;
                                    reject_h3_stream(
                                        stream,
                                        StatusCode::SERVICE_UNAVAILABLE,
                                        is_head,
                                        config.timeouts.write,
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            joined = tasks.join_next(), if !tasks.is_empty() => {
                let _ = joined;
            }
        }
        if send_goaway {
            let _ = connection.shutdown(0).await;
        }
    }
}

async fn handle_h3_stream<V>(
    resolver: h3::server::RequestResolver<h3_quinn::Connection, Bytes>,
    service: Arc<V>,
    config: Arc<ServerConfig>,
    peer_addr: Option<SocketAddr>,
) where
    V: Service + Send + Sync + 'static,
{
    let write_timeout = config.timeouts.write;
    let header_deadline = Instant::now() + config.timeouts.header_read;
    let (request, stream) = match timeout_at(header_deadline, resolver.resolve_request()).await {
        Ok(Ok(resolved)) => resolved,
        _ => return,
    };
    let early_data = stream.is_0rtt();
    let body_deadline = Instant::now() + config.timeouts.body_read;
    let (parts, _) = request.into_parts();
    let has_protocol = parts.extensions.get::<h3::ext::Protocol>().is_some();
    let method = parts.method;
    let uri = parts.uri;
    let headers = parts.headers;
    let is_head = method == Method::HEAD;

    if early_data && !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
        reject_h3_stream(stream, StatusCode::TOO_EARLY, is_head, write_timeout).await;
        return;
    }

    if method == Method::CONNECT {
        reject_h3_stream(stream, StatusCode::NOT_IMPLEMENTED, is_head, write_timeout).await;
        return;
    }
    if has_protocol {
        // `:protocol` is only meaningful for extended CONNECT, which this
        // server does not implement. A regular request carrying it is
        // malformed.
        reject_h3_stream(stream, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    }
    if headers.iter().count() > config.limits.max_header_count {
        reject_h3_stream(
            stream,
            StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE,
            is_head,
            write_timeout,
        )
        .await;
        return;
    }
    let declared_length = match validate_h3_request_headers(&headers) {
        Ok(length) => length,
        Err(_) => {
            reject_h3_stream(stream, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
            return;
        }
    };
    let Some(authority) = uri.authority() else {
        reject_h3_stream(stream, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    };
    if authority.as_str().is_empty() {
        reject_h3_stream(stream, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    }
    let scheme_valid = uri
        .scheme_str()
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https"));
    if !scheme_valid {
        reject_h3_stream(stream, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    }
    let authority = authority.as_str().as_bytes().to_vec();
    if host_conflicts(&authority, &headers) {
        reject_h3_stream(stream, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    }
    let Some(target) = uri
        .path_and_query()
        .map(|path| path.as_str().as_bytes().to_vec())
    else {
        reject_h3_stream(stream, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    };
    let Some(target_kind) = classify_target(&method, &target) else {
        reject_h3_stream(stream, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
        return;
    };
    let oversized_declared_body =
        declared_length.is_some_and(|length| length > config.limits.max_body_bytes);
    if oversized_declared_body {
        reject_h3_stream(
            stream,
            StatusCode::PAYLOAD_TOO_LARGE,
            is_head,
            write_timeout,
        )
        .await;
        return;
    }
    if !matches!(expect_state(&headers), ExpectState::None) {
        reject_h3_stream(
            stream,
            StatusCode::EXPECTATION_FAILED,
            is_head,
            write_timeout,
        )
        .await;
        return;
    }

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
    let (mut send, mut recv) = stream.split();

    if config.stream_request_bodies {
        let (sender, receiver) = mpsc::channel(8);
        let body_handle = RequestBody::from_receiver(receiver);
        let head = RequestHead::new(
            &method,
            Version::Http3,
            Scheme::Https,
            target_kind,
            &header_buffer,
            &header_spans,
            &target,
            path,
            query,
            Some(&authority),
        );
        let request =
            Request::new_streaming(head, &body_handle, peer_addr).with_early_data(early_data);
        let mut service_future = Box::pin(service.call(request));
        let mut pump_future = Box::pin(pump_h3_body(
            &mut recv,
            body_deadline,
            config.limits.max_body_bytes,
            declared_length,
            sender,
        ));
        let mut pump_done = false;
        let response = loop {
            if pump_done {
                drop(pump_future);
                break service_future.await;
            }
            tokio::select! {
                biased;
                response = &mut service_future => {
                    break response;
                }
                outcome = &mut pump_future => {
                    match outcome {
                        H3PumpOutcome::Complete | H3PumpOutcome::Failed => {
                            pump_done = true;
                        }
                        H3PumpOutcome::Cancelled => {
                            send.stop_stream(Code::H3_REQUEST_CANCELLED);
                            return;
                        }
                    }
                }
            }
        };
        let _ = send_h3_response(response, send, is_head, write_timeout).await;
        return;
    }

    let (body, request_trailers) = match read_h3_body(
        &mut recv,
        body_deadline,
        config.limits.max_body_bytes,
        declared_length,
    )
    .await
    {
        H3BodyRead::Complete(body, trailers) => (body, trailers),
        H3BodyRead::TooLarge => {
            reject_h3_stream(send, StatusCode::PAYLOAD_TOO_LARGE, is_head, write_timeout).await;
            return;
        }
        H3BodyRead::Mismatched => {
            reject_h3_stream(send, StatusCode::BAD_REQUEST, is_head, write_timeout).await;
            return;
        }
        H3BodyRead::TimedOut => {
            reject_h3_stream(send, StatusCode::REQUEST_TIMEOUT, is_head, write_timeout).await;
            return;
        }
        H3BodyRead::Error => return,
    };
    let request = {
        let head = RequestHead::new(
            &method,
            Version::Http3,
            Scheme::Https,
            target_kind,
            &header_buffer,
            &header_spans,
            &target,
            path,
            query,
            Some(&authority),
        );
        let mut request = Request::new(head, &body, peer_addr).with_early_data(early_data);
        if !request_trailers.is_empty() {
            request = request.with_trailers(&request_trailers);
        }
        request
    };
    let response = service.call(request).await;
    let _ = send_h3_response(response, send, is_head, write_timeout).await;
}

enum H3BodyRead {
    Complete(Vec<u8>, HeaderMap),
    TooLarge,
    Mismatched,
    TimedOut,
    Error,
}

async fn read_h3_body(
    recv: &mut RequestStream<RecvStream, Bytes>,
    deadline: Instant,
    max_body_bytes: u64,
    declared_length: Option<u64>,
) -> H3BodyRead {
    let mut body = Vec::new();
    loop {
        match timeout_at(deadline, recv.recv_data()).await {
            Err(_) => return H3BodyRead::TimedOut,
            Ok(Err(_)) => return H3BodyRead::Error,
            Ok(Ok(None)) => break,
            Ok(Ok(Some(mut data))) => {
                let len = data.remaining();
                if (body.len() as u64).saturating_add(len as u64) > max_body_bytes {
                    return H3BodyRead::TooLarge;
                }
                let chunk = data.copy_to_bytes(len);
                body.extend_from_slice(&chunk);
            }
        }
    }
    if declared_length.is_some_and(|expected| body.len() as u64 != expected) {
        return H3BodyRead::Mismatched;
    }
    match timeout_at(deadline, recv.recv_trailers()).await {
        Err(_) => H3BodyRead::TimedOut,
        Ok(Err(_)) => H3BodyRead::Error,
        Ok(Ok(trailers)) => H3BodyRead::Complete(body, trailers.unwrap_or_default()),
    }
}

/// True when h3 reports that the peer reset or stopped the request stream.
/// Local QUIC or HTTP/3 errors keep flowing through the body channel so the
/// handler can still return its normal rejection response.
fn is_h3_peer_cancelled(error: &StreamError) -> bool {
    matches!(error, StreamError::RemoteTerminate { .. })
}

enum H3PumpOutcome {
    Complete,
    Failed,
    Cancelled,
}

async fn pump_h3_body(
    recv: &mut RequestStream<RecvStream, Bytes>,
    deadline: Instant,
    max_body_bytes: u64,
    declared_length: Option<u64>,
    sender: mpsc::Sender<Result<Bytes, RequestBodyError>>,
) -> H3PumpOutcome {
    let mut total = 0u64;
    loop {
        match timeout_at(deadline, recv.recv_data()).await {
            Err(_) => {
                let _ = sender.send(Err(RequestBodyError::TimedOut)).await;
                return H3PumpOutcome::Failed;
            }
            Ok(Err(error)) => {
                if is_h3_peer_cancelled(&error) {
                    return H3PumpOutcome::Cancelled;
                }
                let _ = sender
                    .send(Err(RequestBodyError::Io(io::Error::other(
                        "HTTP/3 request body stream failed",
                    ))))
                    .await;
                return H3PumpOutcome::Failed;
            }
            Ok(Ok(None)) => {
                if declared_length.is_some_and(|expected| total != expected) {
                    let _ = sender.send(Err(RequestBodyError::Incomplete)).await;
                    return H3PumpOutcome::Failed;
                }
                return H3PumpOutcome::Complete;
            }
            Ok(Ok(Some(mut data))) => {
                let len = data.remaining();
                if len == 0 {
                    continue;
                }
                total = total.saturating_add(len as u64);
                if declared_length.is_some_and(|expected| total > expected) {
                    let _ = sender.send(Err(RequestBodyError::Malformed)).await;
                    return H3PumpOutcome::Failed;
                }
                if total > max_body_bytes {
                    let _ = sender.send(Err(RequestBodyError::TooLarge)).await;
                    return H3PumpOutcome::Failed;
                }
                let chunk = data.copy_to_bytes(len);
                if sender.send(Ok(chunk)).await.is_err() {
                    return H3PumpOutcome::Failed;
                }
            }
        }
    }
}

enum H3SendError {
    Stream,
    Timeout,
    Body,
    Length,
    InvalidHeader,
}

enum SendBody {
    None,
    Full(Bytes),
    Stream(crate::response::ResponseStream),
}

async fn send_h3_response<S>(
    response: Response,
    mut stream: RequestStream<S, Bytes>,
    is_head: bool,
    write_timeout: Duration,
) -> Result<(), H3SendError>
where
    S: h3::quic::SendStream<Bytes>,
{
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
            HeaderValue::from_str(&length.to_string()).map_err(|_| H3SendError::InvalidHeader)?;
        http_response.headers_mut().insert(CONTENT_LENGTH, value);
    }
    let date = format_http_date(SystemTime::now());
    let date = HeaderValue::from_bytes(&date).map_err(|_| H3SendError::InvalidHeader)?;
    http_response.headers_mut().insert(header::DATE, date);

    match timeout(write_timeout, stream.send_response(http_response)).await {
        Err(_) => {
            stream.stop_stream(Code::H3_INTERNAL_ERROR);
            return Err(H3SendError::Timeout);
        }
        Ok(Err(_)) => {
            stream.stop_stream(Code::H3_INTERNAL_ERROR);
            return Err(H3SendError::Stream);
        }
        Ok(Ok(())) => {}
    }

    match send_body {
        SendBody::None => {}
        SendBody::Full(body) => {
            if !body.is_empty() {
                match timeout(write_timeout, stream.send_data(body)).await {
                    Err(_) => {
                        stream.stop_stream(Code::H3_INTERNAL_ERROR);
                        return Err(H3SendError::Timeout);
                    }
                    Ok(Err(_)) => {
                        stream.stop_stream(Code::H3_INTERNAL_ERROR);
                        return Err(H3SendError::Stream);
                    }
                    Ok(Ok(())) => {}
                }
            }
        }
        SendBody::Stream(mut body) => {
            let mut remaining = content_length;
            loop {
                match poll_fn(|cx| body.as_mut().poll_next(cx)).await {
                    Some(Ok(chunk)) => {
                        if chunk.is_empty() {
                            continue;
                        }
                        if let Some(remaining) = remaining.as_mut() {
                            if chunk.len() as u64 > *remaining {
                                stream.stop_stream(Code::H3_INTERNAL_ERROR);
                                return Err(H3SendError::Length);
                            }
                            *remaining -= chunk.len() as u64;
                        }
                        match timeout(write_timeout, stream.send_data(chunk)).await {
                            Err(_) => {
                                stream.stop_stream(Code::H3_INTERNAL_ERROR);
                                return Err(H3SendError::Timeout);
                            }
                            Ok(Err(_)) => {
                                stream.stop_stream(Code::H3_INTERNAL_ERROR);
                                return Err(H3SendError::Stream);
                            }
                            Ok(Ok(())) => {}
                        }
                    }
                    Some(Err(_)) => {
                        stream.stop_stream(Code::H3_INTERNAL_ERROR);
                        return Err(H3SendError::Body);
                    }
                    None => break,
                }
            }
            if remaining.is_some_and(|remaining| remaining != 0) {
                stream.stop_stream(Code::H3_INTERNAL_ERROR);
                return Err(H3SendError::Length);
            }
        }
    }

    if !trailers.is_empty() {
        match timeout(write_timeout, stream.send_trailers(trailers)).await {
            Err(_) => {
                stream.stop_stream(Code::H3_INTERNAL_ERROR);
                return Err(H3SendError::Timeout);
            }
            Ok(Err(_)) => {
                stream.stop_stream(Code::H3_INTERNAL_ERROR);
                return Err(H3SendError::Stream);
            }
            Ok(Ok(())) => {}
        }
    }

    match timeout(write_timeout, stream.finish()).await {
        Err(_) => {
            stream.stop_stream(Code::H3_INTERNAL_ERROR);
            Err(H3SendError::Timeout)
        }
        Ok(Err(_)) => Err(H3SendError::Stream),
        Ok(Ok(())) => Ok(()),
    }
}

async fn reject_h3_stream<S>(
    stream: RequestStream<S, Bytes>,
    status: StatusCode,
    is_head: bool,
    write_timeout: Duration,
) where
    S: h3::quic::SendStream<Bytes>,
{
    let _ = send_h3_response(error_response(status), stream, is_head, write_timeout).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h3_config_defaults_and_validation() {
        let defaults = Http3Config::new();
        assert_eq!(defaults.max_concurrent_streams, 100);
        assert_eq!(defaults.max_in_flight_requests, 256);

        let configured = Http3Config::new()
            .max_concurrent_streams(128)
            .expect("positive stream limit")
            .max_in_flight_requests(512)
            .expect("positive in-flight limit");
        assert_eq!(configured.max_concurrent_streams, 128);
        assert_eq!(configured.max_in_flight_requests, 512);

        assert!(Http3Config::new().max_concurrent_streams(0).is_err());
        assert!(Http3Config::new().max_in_flight_requests(0).is_err());
        assert!(
            Http3Config::new()
                .max_in_flight_requests(Semaphore::MAX_PERMITS)
                .is_ok()
        );
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(
                http::HeaderName::from_bytes(name.as_bytes()).expect("header name"),
                HeaderValue::from_str(value).expect("header value"),
            );
        }
        headers
    }

    #[test]
    fn h3_content_length_must_be_one_decimal_value() {
        assert_eq!(validate_h3_request_headers(&headers(&[])), Ok(None));
        assert_eq!(
            validate_h3_request_headers(&headers(&[("content-length", "5")])),
            Ok(Some(5))
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[("content-length", " 5 ")])),
            Ok(Some(5))
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[("content-length", " 00 5 ")])),
            Err(H3HeaderError::ContentLength)
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[("content-length", "abc")])),
            Err(H3HeaderError::ContentLength)
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[("content-length", "5, 5")])),
            Err(H3HeaderError::ContentLength)
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[
                ("content-length", "5"),
                ("content-length", "5")
            ])),
            Err(H3HeaderError::ContentLength)
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[("content-length", "99999999999999999999999")])),
            Err(H3HeaderError::ContentLength)
        );
    }

    #[test]
    fn h3_rejects_connection_specific_fields_and_checks_te() {
        for name in [
            "connection",
            "proxy-connection",
            "keep-alive",
            "transfer-encoding",
            "upgrade",
            "http2-settings",
        ] {
            assert_eq!(
                validate_h3_request_headers(&headers(&[(name, "x")])),
                Err(H3HeaderError::ConnectionSpecific),
                "{name} must be rejected"
            );
        }
        assert_eq!(
            validate_h3_request_headers(&headers(&[("te", "trailers")])),
            Ok(None)
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[("te", "Trailers, trailers")])),
            Ok(None)
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[("te", "gzip")])),
            Err(H3HeaderError::InvalidTe)
        );
        assert_eq!(
            validate_h3_request_headers(&headers(&[("te", "")])),
            Err(H3HeaderError::InvalidTe)
        );
    }
}
