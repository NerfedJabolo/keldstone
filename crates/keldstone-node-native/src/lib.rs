//! Fresh N-API native transport for the Keldstone Node adapter.
//!
//! Rust owns the listener and the HTTP engine. Every request is forwarded to
//! the shared TypeScript application layer through a Promise-returning
//! dispatch callback; application routing, middleware, validation, contracts,
//! and response shaping stay in TypeScript. This crate deliberately contains
//! no route table or application request decoding.

use std::collections::HashMap;
use std::io;
use std::net::TcpListener as StdTcpListener;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context as TaskContext, Poll};
use std::thread::JoinHandle;
use std::time::Duration;

use bytes::Bytes;
use futures_core::Stream;
use http::StatusCode;
use http::header::{CONTENT_TYPE, HeaderName, HeaderValue};
use keldstone_http::{
    CertificateReloader, Http2Config, Http3Config, Request, RequestBody, Response, ResponseBody,
    ServerConfig, Service, TlsConfig, TransportConfig, Version, serve_transport,
};
use napi::bindgen_prelude::{AsyncTask, Buffer, Either, Function, Promise};
use napi::threadsafe_function::ThreadsafeFunction;
use napi::{Env, Result, Status, Task};
use napi_derive::napi;
use tokio::sync::{mpsc, watch};

type DispatchResult = Either<Promise<DispatchResponse>, DispatchResponse>;

type DispatchTsfn = ThreadsafeFunction<
    DispatchRequest,
    DispatchResult,
    DispatchRequest,
    Status,
    false,
    false,
    1024,
>;

static NEXT_SERVER_ID: AtomicU32 = AtomicU32::new(1);
static NEXT_REQUEST_ID: AtomicU32 = AtomicU32::new(1);
static SERVERS: LazyLock<Mutex<HashMap<u32, ServerControl>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
type StreamSender = mpsc::Sender<std::result::Result<Bytes, io::Error>>;
static STREAMS: LazyLock<Mutex<HashMap<u32, StreamSender>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static REQUEST_BODIES: LazyLock<Mutex<HashMap<u32, RequestBody>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// One additional SNI certificate mapping.
#[napi(object)]
pub struct SniCertificate {
    /// Exact DNS name or single-label wildcard such as `*.example.com`.
    pub name: String,
    /// PEM-encoded certificate chain.
    pub cert: String,
    /// PEM-encoded private key.
    pub key: String,
}

/// Server options supplied at listen time.
#[napi(object)]
pub struct ListenOptions {
    /// Bridge dispatch timeout in milliseconds. Defaults to 30 seconds.
    pub timeout: Option<u32>,
    /// PEM certificate chain for native TLS. Requires `key`.
    pub cert: Option<String>,
    /// PEM private key for native TLS. Requires `cert`.
    pub key: Option<String>,
    /// Enable HTTP/2: ALPN with TLS, or prior-knowledge h2c without TLS.
    pub http2: Option<bool>,
    /// Enable HTTP/3 over QUIC. Requires a native TLS configuration.
    pub http3: Option<bool>,
    /// Allow QUIC 0-RTT early data when HTTP/3 is enabled.
    pub early_data: Option<bool>,
    /// Enables streamed response handoff through `streamChunk`/`streamEnd`.
    pub streaming: Option<bool>,
    /// Bounded per-stream buffer capacity. Defaults to 32.
    pub capacity: Option<u32>,
    /// Stream request bodies to JavaScript through `requestChunk`.
    pub request_streaming: Option<bool>,
    /// Additional exact or wildcard SNI certificate mappings.
    pub sni: Option<Vec<SniCertificate>>,
    /// PEM client CA bundle. When set, client certificates are required.
    pub client_ca: Option<String>,
    /// DER OCSP response attached to the default certificate.
    pub ocsp: Option<Buffer>,
}

/// The address and native server handle returned by [`listen`].
#[napi(object)]
pub struct ListenResult {
    /// Bound address, for example `127.0.0.1:3000`.
    pub address: String,
    /// Resolved host.
    pub host: String,
    /// Resolved port.
    pub port: u16,
    /// Opaque server handle for [`close`].
    pub server: u32,
}

/// One request handed to the TypeScript application layer.
#[napi(object)]
pub struct DispatchRequest {
    /// Request/stream id used by streamed requests and responses.
    pub id: u32,
    /// Whether the body must be pulled through `requestChunk`.
    pub request_streaming: Option<bool>,
    /// Flattened request trailers (`name`, `value`, ...).
    pub trailers: Option<Vec<String>>,
    /// HTTP version, for example `1.1` or `2.0`.
    pub version: Option<String>,
    /// Peer source port, when available.
    pub peer_port: Option<u16>,
    /// Extended-CONNECT protocol name, when present.
    pub protocol: Option<String>,
    /// Request method.
    pub method: String,
    /// Raw request target, including path and query.
    pub target: String,
    /// Flattened lower-case request headers (`name`, `value`, ...).
    pub headers: Vec<String>,
    /// Buffered request body, when non-empty.
    pub body: Option<Buffer>,
    /// Peer IP address, when the transport exposes one.
    pub peer: Option<String>,
}

/// One response returned from the TypeScript application layer.
#[napi(object)]
pub struct DispatchResponse {
    /// Final response status.
    pub status: u16,
    /// Flattened response headers (`name`, `value`, ...).
    pub headers: Vec<String>,
    /// Complete buffered response body.
    pub body: Option<Buffer>,
    /// Flattened response trailers (`name`, `value`, ...).
    pub trailers: Option<Vec<String>>,
    /// When true the body is streamed through `streamChunk`/`streamEnd`.
    pub streaming: Option<bool>,
}

struct NodeService {
    dispatch: DispatchTsfn,
    timeout: Duration,
    streaming: bool,
    stream_capacity: usize,
    request_streaming: bool,
}

impl Service for NodeService {
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        let method = request.method().as_str().to_owned();
        let target = latin1(request.raw_target());
        let mut headers = Vec::with_capacity(request.headers().len() * 2);
        for header in request.headers().iter() {
            headers.push(latin1(header.name).to_ascii_lowercase());
            headers.push(latin1(header.value));
        }
        let wants_request_stream = self.request_streaming && request.body_stream().is_some();
        let needs_id = self.streaming || wants_request_stream;
        let (stream_id, receiver) = if needs_id {
            let id = next_request_id();
            if self.streaming {
                let (sender, receiver) = mpsc::channel(self.stream_capacity);
                STREAMS
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(id, sender);
                (id, Some(receiver))
            } else {
                (id, None)
            }
        } else {
            (0, None)
        };
        if wants_request_stream && let Some(body_stream) = request.body_stream() {
            REQUEST_BODIES
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(stream_id, body_stream.clone());
        }
        let body = if wants_request_stream {
            None
        } else {
            (!request.body().is_empty()).then(|| Buffer::from(request.body().to_vec()))
        };
        let peer = request.peer_addr().map(|address| address.ip().to_string());
        let peer_port = request.peer_addr().map(|address| address.port());
        let version = match request.version() {
            Version::Http10 => "1.0",
            Version::Http11 => "1.1",
            Version::Http2 => "2.0",
            Version::Http3 => "3.0",
        };
        let protocol = request.protocol().map(str::to_owned);
        let trailers = request
            .trailers()
            .map(|map| {
                let mut entries = Vec::with_capacity(map.len() * 2);
                for (name, value) in map.iter() {
                    entries.push(name.as_str().to_owned());
                    entries.push(latin1(value.as_bytes()));
                }
                entries
            })
            .unwrap_or_default();
        let message = DispatchRequest {
            id: stream_id,
            request_streaming: Some(wants_request_stream),
            trailers: Some(trailers),
            version: Some(version.to_owned()),
            peer_port,
            protocol,
            method,
            target,
            headers,
            body,
            peer,
        };

        let dispatched = tokio::time::timeout(self.timeout, async {
            match self.dispatch.call_async_catch(message).await? {
                Either::A(promise) => promise.await,
                Either::B(response) => Ok(response),
            }
        })
        .await;

        let response = match dispatched {
            Ok(Ok(response)) => response,
            Ok(Err(error)) if matches!(error.status, Status::QueueFull | Status::Closing) => {
                remove_stream(stream_id);
                remove_request_body(stream_id);
                return problem_response(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Service Unavailable",
                    "the Node handler queue is saturated",
                );
            }
            Ok(Err(_)) => {
                remove_stream(stream_id);
                remove_request_body(stream_id);
                return problem_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    "the Node handler failed",
                );
            }
            Err(_) => {
                remove_stream(stream_id);
                remove_request_body(stream_id);
                return problem_response(
                    StatusCode::GATEWAY_TIMEOUT,
                    "Gateway Timeout",
                    "the application handler exceeded its execution budget",
                );
            }
        };
        if response.streaming.unwrap_or(false) {
            let Some(receiver) = receiver else {
                remove_request_body(stream_id);
                return problem_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    "streaming is not enabled for this listener",
                );
            };
            return engine_stream_response(response, stream_id, receiver);
        }
        remove_stream(stream_id);
        remove_request_body(stream_id);
        engine_response(response)
    }
}

/// Start a Rust-owned HTTP listener and hand each request to `dispatch`.
#[napi]
pub fn listen(
    host: String,
    port: u16,
    dispatch: Function<'_, (), DispatchResult>,
    options: Option<ListenOptions>,
) -> Result<ListenResult> {
    let timeout = Duration::from_millis(u64::from(
        options
            .as_ref()
            .and_then(|options| options.timeout)
            .unwrap_or(30_000)
            .max(1),
    ));

    let mut transport = TransportConfig::new();
    let mut reloader: Option<CertificateReloader> = None;
    match (
        options.as_ref().and_then(|options| options.cert.as_ref()),
        options.as_ref().and_then(|options| options.key.as_ref()),
    ) {
        (Some(cert), Some(key)) => {
            let mut certificates = CertificateReloader::new()
                .with_default_pem(cert, key)
                .map_err(|error| napi::Error::from_reason(format!("configure TLS: {error}")))?;
            if let Some(ocsp) = options.as_ref().and_then(|options| options.ocsp.as_ref()) {
                certificates
                    .reload_default_pem_with_ocsp(cert, key, ocsp.to_vec())
                    .map_err(|error| {
                        napi::Error::from_reason(format!("configure TLS OCSP: {error}"))
                    })?;
            }
            if let Some(entries) = options.as_ref().and_then(|options| options.sni.as_ref()) {
                for entry in entries {
                    certificates = certificates
                        .with_sni_pem(&entry.name, &entry.cert, &entry.key)
                        .map_err(|error| {
                            napi::Error::from_reason(format!(
                                "configure TLS SNI {}: {error}",
                                entry.name
                            ))
                        })?;
                }
            }
            let tls = if let Some(client_ca) = options
                .as_ref()
                .and_then(|options| options.client_ca.as_ref())
            {
                TlsConfig::from_reloader_with_client_ca(certificates.clone(), client_ca).map_err(
                    |error| napi::Error::from_reason(format!("configure TLS client CA: {error}")),
                )?
            } else {
                TlsConfig::from_reloader(certificates.clone())
                    .map_err(|error| napi::Error::from_reason(format!("configure TLS: {error}")))?
            };
            transport = transport.tls(tls);
            reloader = Some(certificates);
        }
        (Some(_), None) => {
            return Err(napi::Error::from_reason(
                "native TLS requires both cert and key PEM strings",
            ));
        }
        (None, Some(_)) => {
            return Err(napi::Error::from_reason(
                "native TLS requires both cert and key PEM strings",
            ));
        }
        (None, None) => {
            if options.as_ref().is_some_and(|options| {
                options.sni.as_ref().is_some_and(|sni| !sni.is_empty())
                    || options.client_ca.is_some()
                    || options.ocsp.is_some()
            }) {
                return Err(napi::Error::from_reason(
                    "native TLS options require cert and key PEM strings",
                ));
            }
        }
    }
    if options
        .as_ref()
        .and_then(|options| options.http2)
        .unwrap_or(false)
    {
        transport = transport.http2(Http2Config::new());
    }
    let http3 = options
        .as_ref()
        .and_then(|options| options.http3)
        .unwrap_or(false);
    let early_data = options
        .as_ref()
        .and_then(|options| options.early_data)
        .unwrap_or(false);
    if early_data && !http3 {
        return Err(napi::Error::from_reason(
            "native early data requires HTTP/3",
        ));
    }
    if http3 {
        let config = Http3Config::new().allow_early_data(early_data);
        transport = transport
            .http3(config)
            .map_err(|error| napi::Error::from_reason(format!("configure HTTP/3: {error}")))?;
    }

    let tsfn: DispatchTsfn = dispatch
        .build_threadsafe_function::<DispatchRequest>()
        .max_queue_size::<1024>()
        .build_callback(|context| Ok(context.value))
        .map_err(|error| napi::Error::from_reason(format!("build dispatch function: {error}")))?;

    let listener = StdTcpListener::bind((host.as_str(), port))
        .map_err(|error| napi::Error::from_reason(format!("bind {host}:{port}: {error}")))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| napi::Error::from_reason(format!("set nonblocking: {error}")))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| napi::Error::from_reason(format!("read listener address: {error}")))?;

    let (shutdown, shutdown_rx) = watch::channel(false);
    let (done_sender, done_receiver) = std::sync::mpsc::channel();
    let request_streaming = options
        .as_ref()
        .and_then(|options| options.request_streaming)
        .unwrap_or(false);
    let service = Arc::new(NodeService {
        dispatch: tsfn,
        timeout,
        streaming: options
            .as_ref()
            .and_then(|options| options.streaming)
            .unwrap_or(false),
        request_streaming,
        stream_capacity: options
            .as_ref()
            .and_then(|options| options.capacity)
            .unwrap_or(32)
            .clamp(1, 4096) as usize,
    });

    let join = std::thread::Builder::new()
        .name("keldstone-node-native".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(_) => {
                    let _ = done_sender.send(());
                    return;
                }
            };
            runtime.block_on(async move {
                let listener = match tokio::net::TcpListener::from_std(listener) {
                    Ok(listener) => listener,
                    Err(_) => return,
                };
                let config = if request_streaming {
                    ServerConfig::default().with_streaming_request_bodies()
                } else {
                    ServerConfig::default()
                };
                let _ = serve_transport(listener, service, config, transport, shutdown_rx).await;
            });
            let _ = done_sender.send(());
        })
        .map_err(|error| napi::Error::from_reason(format!("start server thread: {error}")))?;

    let mut servers = SERVERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let server = next_server_id(&servers);
    servers.insert(
        server,
        ServerControl {
            shutdown,
            done: done_receiver,
            join,
            reloader,
        },
    );
    drop(servers);

    Ok(ListenResult {
        address: local_addr.to_string(),
        host: local_addr.ip().to_string(),
        port: local_addr.port(),
        server,
    })
}

fn server_reloader(server: u32) -> Option<CertificateReloader> {
    SERVERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&server)
        .and_then(|control| control.reloader.clone())
}

/// Atomically replace the default TLS certificate for new connections.
#[napi]
pub fn reload_certificate(
    server: u32,
    cert: String,
    key: String,
    ocsp: Option<Buffer>,
) -> Result<bool> {
    let Some(reloader) = server_reloader(server) else {
        return Ok(false);
    };
    let result = match ocsp {
        Some(ocsp) => reloader.reload_default_pem_with_ocsp(&cert, &key, ocsp.to_vec()),
        None => reloader.reload_default_pem(&cert, &key),
    };
    result.map_err(|error| napi::Error::from_reason(format!("reload TLS certificate: {error}")))?;
    Ok(true)
}

/// Atomically add or replace one exact or wildcard TLS SNI certificate.
#[napi]
pub fn reload_sni_certificate(
    server: u32,
    name: String,
    cert: String,
    key: String,
) -> Result<bool> {
    let Some(reloader) = server_reloader(server) else {
        return Ok(false);
    };
    reloader.reload_sni_pem(name, cert, key).map_err(|error| {
        napi::Error::from_reason(format!("reload TLS SNI certificate: {error}"))
    })?;
    Ok(true)
}

/// Remove one exact or wildcard TLS SNI certificate mapping.
#[napi]
pub fn remove_sni_certificate(server: u32, name: String) -> Result<bool> {
    let Some(reloader) = server_reloader(server) else {
        return Ok(false);
    };
    reloader.remove_sni(&name).map_err(|error| {
        napi::Error::from_reason(format!("remove TLS SNI certificate: {error}"))
    })?;
    Ok(true)
}

/// Attach a DER OCSP response to the current default certificate.
#[napi]
pub fn set_ocsp_response(server: u32, ocsp: Buffer) -> Result<bool> {
    let Some(reloader) = server_reloader(server) else {
        return Ok(false);
    };
    reloader
        .set_default_ocsp(ocsp.to_vec())
        .map_err(|error| napi::Error::from_reason(format!("set TLS OCSP response: {error}")))?;
    Ok(true)
}

/// Clear the OCSP response attached to the default certificate.
#[napi]
pub fn clear_ocsp_response(server: u32) -> Result<bool> {
    let Some(reloader) = server_reloader(server) else {
        return Ok(false);
    };
    reloader
        .clear_default_ocsp()
        .map_err(|error| napi::Error::from_reason(format!("clear TLS OCSP response: {error}")))?;
    Ok(true)
}

/// Stop accepting connections, signal graceful shutdown, and resolve after the
/// server thread has finished.
#[napi]
pub fn close(server: u32) -> AsyncTask<CloseTask> {
    let control = SERVERS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&server);
    if let Some(control) = control {
        let _ = control.shutdown.send(true);
        AsyncTask::new(CloseTask {
            done: Some(control.done),
            join: Some(control.join),
        })
    } else {
        AsyncTask::new(CloseTask {
            done: None,
            join: None,
        })
    }
}

struct ServerControl {
    shutdown: watch::Sender<bool>,
    done: std::sync::mpsc::Receiver<()>,
    join: JoinHandle<()>,
    reloader: Option<CertificateReloader>,
}

/// Task that waits for one stopped server thread.
pub struct CloseTask {
    done: Option<std::sync::mpsc::Receiver<()>>,
    join: Option<JoinHandle<()>>,
}

impl Task for CloseTask {
    type Output = ();
    type JsValue = ();

    fn compute(&mut self) -> Result<Self::Output> {
        if let Some(done) = self.done.take() {
            let _ = done.recv();
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        Ok(())
    }

    fn resolve(&mut self, _env: Env, _output: Self::Output) -> Result<Self::JsValue> {
        Ok(())
    }
}

fn next_request_id() -> u32 {
    loop {
        let id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 {
            return id;
        }
    }
}

fn remove_request_body(id: u32) {
    if id != 0 {
        REQUEST_BODIES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
    }
}

/// Pull the next chunk of a streamed request body, or `null` at the end.
#[napi]
pub async fn request_chunk(id: u32) -> Result<Option<Buffer>> {
    let body = REQUEST_BODIES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&id)
        .cloned();
    let Some(body) = body else {
        return Ok(None);
    };
    match body.next_chunk().await {
        Ok(Some(bytes)) => Ok(Some(Buffer::from(bytes.to_vec()))),
        Ok(None) => {
            remove_request_body(id);
            Ok(None)
        }
        Err(error) => {
            remove_request_body(id);
            Err(napi::Error::from_reason(error.to_string()))
        }
    }
}

fn remove_stream(id: u32) {
    if id != 0 {
        STREAMS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
    }
}

/// Send one streamed response chunk to an active native response stream.
///
/// Returns 1 when accepted, 0 when the bounded buffer is full, and -1 when
/// the stream is closed or unknown.
#[napi]
pub fn stream_chunk(id: u32, chunk: Buffer) -> i32 {
    let mut streams = STREAMS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(sender) = streams.get(&id) else {
        return -1;
    };
    match sender.try_send(Ok(Bytes::from(chunk.to_vec()))) {
        Ok(()) => 1,
        Err(mpsc::error::TrySendError::Full(_)) => 0,
        Err(mpsc::error::TrySendError::Closed(_)) => {
            streams.remove(&id);
            -1
        }
    }
}

/// End one streamed response after all chunks have been accepted.
#[napi]
pub fn stream_end(id: u32) -> bool {
    remove_stream(id);
    true
}

/// Abort one streamed response, causing the engine to drop the connection.
#[napi]
pub fn stream_abort(id: u32) -> bool {
    let sender = STREAMS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&id);
    match sender {
        Some(sender) => sender
            .try_send(Err(io::Error::other("response stream aborted")))
            .is_ok(),
        None => false,
    }
}

struct ReceiverStream {
    id: u32,
    receiver: mpsc::Receiver<std::result::Result<Bytes, io::Error>>,
}

impl Stream for ReceiverStream {
    type Item = io::Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, context: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().receiver.poll_recv(context)
    }
}

impl Drop for ReceiverStream {
    fn drop(&mut self) {
        remove_stream(self.id);
    }
}

fn parse_headers(
    headers: Vec<String>,
) -> std::result::Result<Vec<(HeaderName, HeaderValue)>, &'static str> {
    if !headers.len().is_multiple_of(2) {
        return Err("the Node handler returned malformed headers");
    }
    let mut output = Vec::with_capacity(headers.len() / 2);
    let mut iterator = headers.into_iter();
    while let (Some(name), Some(value)) = (iterator.next(), iterator.next()) {
        let Ok(name) = HeaderName::from_bytes(name.as_bytes()) else {
            return Err("the Node handler returned an invalid header name");
        };
        let Ok(value) = HeaderValue::from_str(&value) else {
            return Err("the Node handler returned an invalid header value");
        };
        output.push((name, value));
    }
    Ok(output)
}

fn engine_stream_response(
    response: DispatchResponse,
    id: u32,
    receiver: mpsc::Receiver<std::result::Result<Bytes, io::Error>>,
) -> Response {
    let Some(status) = StatusCode::from_u16(response.status).ok() else {
        remove_stream(id);
        return problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            "the Node handler returned an invalid status",
        );
    };
    let headers = match parse_headers(response.headers) {
        Ok(headers) => headers,
        Err(message) => {
            remove_stream(id);
            return problem_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                message,
            );
        }
    };
    let trailers = match parse_headers(response.trailers.unwrap_or_default()) {
        Ok(trailers) => trailers,
        Err(message) => {
            remove_stream(id);
            return problem_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                message,
            );
        }
    };
    let mut result = Response::new(
        status,
        ResponseBody::stream(ReceiverStream { id, receiver }),
    );
    for (name, value) in headers {
        result.headers_mut().append(name, value);
    }
    let mut trailer_map = http::HeaderMap::new();
    for (name, value) in trailers {
        trailer_map.append(name, value);
    }
    result.with_trailers(trailer_map)
}

fn next_server_id(servers: &HashMap<u32, ServerControl>) -> u32 {
    loop {
        let id = NEXT_SERVER_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 && !servers.contains_key(&id) {
            return id;
        }
    }
}

fn latin1(bytes: &[u8]) -> String {
    let mut value = String::with_capacity(bytes.len());
    for &byte in bytes {
        value.push(byte as char);
    }
    value
}

fn problem_response(status: StatusCode, title: &str, detail: &str) -> Response {
    let body = format!(
        r#"{{"type":"about:blank","title":"{title}","status":{},"detail":"{detail}"}}"#,
        status.as_u16()
    )
    .into_bytes();
    let mut response = Response::new(status, body);
    response.headers_mut().append(
        CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    response
}

fn engine_response(response: DispatchResponse) -> Response {
    let Some(status) = StatusCode::from_u16(response.status).ok() else {
        return problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            "the Node handler returned an invalid status",
        );
    };
    let headers = match parse_headers(response.headers) {
        Ok(headers) => headers,
        Err(message) => {
            return problem_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                message,
            );
        }
    };
    let trailers = match parse_headers(response.trailers.unwrap_or_default()) {
        Ok(trailers) => trailers,
        Err(message) => {
            return problem_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                message,
            );
        }
    };
    let body = response
        .body
        .map(|buffer| buffer.to_vec())
        .unwrap_or_default();
    let mut result = Response::new(status, body);
    for (name, value) in headers {
        result.headers_mut().append(name, value);
    }
    let mut trailer_map = http::HeaderMap::new();
    for (name, value) in trailers {
        trailer_map.append(name, value);
    }
    result.with_trailers(trailer_map)
}
