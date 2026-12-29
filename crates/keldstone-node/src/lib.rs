//! Experimental N-API bridge from the M5 Node adapter spike.
//!
//! Rust owns the listener, HTTP/1.1 parsing, body buffering, routing, and
//! response framing. Requests are handed to the JavaScript main thread through
//! a bounded N-API threadsafe function; JS dispatch returns either a response
//! or a Promise of one.
//!
//! This bridge missed the Node adapter performance gate and is not shipped by
//! the `keldstone-node` package. See ADR 0010 for the Node-native fallback.

use std::collections::HashMap;
use std::net::TcpListener as StdTcpListener;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use http::header::{ALLOW, CONTENT_TYPE, HeaderName, HeaderValue};
use http::{Method, StatusCode};
use keldstone_core::{
    ProblemDetails, RouteMatch, RoutePattern, Router, ValidationErrors, ValidationIssue,
    decode_path_params, expand_allowed_methods, parse_query,
};
use keldstone_http::{Request, Response, ServerConfig, Service, TargetKind, serve};
use napi::bindgen_prelude::{AsyncTask, Buffer, Either, Function, Promise};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::{Env, Result, Status, Task};
use napi_derive::napi;
use tokio::sync::{Semaphore, watch};

const MAX_IN_FLIGHT: usize = 1024;
const MAX_REQUEST_ID: u64 = (1_u64 << 53) - 1;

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
static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);
static SERVERS: LazyLock<Mutex<HashMap<u32, ServerControl>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// One route registered from JavaScript.
#[napi(object)]
pub struct NativeRoute {
    /// HTTP method, for example `GET`.
    pub method: String,
    /// Keldstone route pattern using `{name}` and optional trailing `{*name}`.
    pub path: String,
}

/// Server options supplied at listen time.
#[napi(object)]
pub struct ListenOptions {
    /// Request budget in milliseconds before the Rust side answers 504.
    pub timeout: Option<u32>,
    /// Maximum requests waiting for or running in the Node dispatch. Clamped
    /// to `1..=1024`.
    pub limit: Option<u32>,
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

/// One response header supplied by JavaScript.
#[napi(object)]
pub struct HeaderEntry {
    /// Header field name.
    pub name: String,
    /// Header field value.
    pub value: String,
}

/// One request handed to the Node main thread.
#[napi(object)]
pub struct DispatchRequest {
    /// Unique request id used by timeout cancellation messages.
    pub id: f64,
    /// Whether this message cancels an in-flight request instead of
    /// dispatching one.
    pub cancel: bool,
    /// Native route index.
    pub route: u32,
    /// Request method.
    pub method: String,
    /// Request path, without the query.
    pub path: String,
    /// Decoded path values in route-pattern order.
    pub params: Vec<String>,
    /// Flattened decoded query pairs (`name`, `value`, ...).
    pub query: Vec<String>,
    /// Flattened lower-case request headers (`name`, `value`, ...).
    pub headers: Vec<String>,
    /// Buffered request body, when non-empty.
    pub body: Option<Buffer>,
}

/// One response returned from JavaScript.
#[napi(object)]
pub struct DispatchResponse {
    /// Success or error status code.
    pub status: u16,
    /// Response headers.
    pub headers: Vec<HeaderEntry>,
    /// Response body bytes.
    pub body: Option<Buffer>,
}

struct RouteMeta {
    params: Vec<String>,
}

struct NodeService {
    router: Router<u32>,
    routes: Vec<RouteMeta>,
    allowed_methods: Vec<Method>,
    dispatch: DispatchTsfn,
    in_flight: Arc<Semaphore>,
    timeout: Duration,
}

impl Service for NodeService {
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        let method = request.method().clone();

        if request.target_kind() == TargetKind::Asterisk {
            if method == Method::OPTIONS {
                return no_content_with_allow(&self.allowed_methods);
            }
            return validation_response(ValidationIssue::new(
                "#/path",
                "invalid_target",
                "the asterisk target is valid only for OPTIONS",
            ));
        }

        let path = match std::str::from_utf8(request.path()) {
            Ok(path) => {
                if request.target_kind() == TargetKind::Absolute && path.is_empty() {
                    "/"
                } else {
                    path
                }
            }
            Err(_) => {
                return validation_response(ValidationIssue::new(
                    "#/path",
                    "invalid_encoding",
                    "request path is not valid UTF-8",
                ));
            }
        };

        let (route, captures) = match self.router.match_route(&method, path) {
            RouteMatch::Found { endpoint, captures } => (*endpoint, captures),
            RouteMatch::OptionsAutomatic { allowed } => {
                return no_content_with_allow(&allowed);
            }
            RouteMatch::MethodNotAllowed { allowed } => {
                let mut response = problem_response(ProblemDetails::new(
                    StatusCode::METHOD_NOT_ALLOWED,
                    "Method Not Allowed",
                ));
                response
                    .headers_mut()
                    .append(ALLOW, allow_header_value(&allowed));
                return response;
            }
            RouteMatch::NotFound => {
                return problem_response(ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found"));
            }
        };

        let route_meta = &self.routes[route as usize];
        let path_params = match decode_path_params(&route_meta.params, captures.as_slice()) {
            Ok(params) => params,
            Err(issue) => return validation_response(issue),
        };
        let params = path_params
            .entries()
            .map(|(_, value)| value.to_owned())
            .collect::<Vec<_>>();

        let query = match request.query() {
            None => Vec::new(),
            Some(raw) => {
                let query = match std::str::from_utf8(raw) {
                    Ok(query) => query,
                    Err(_) => {
                        return validation_response(ValidationIssue::new(
                            "#/query",
                            "invalid_encoding",
                            "query string is not valid UTF-8",
                        ));
                    }
                };
                let parsed = match parse_query(Some(query)) {
                    Ok(parsed) => parsed,
                    Err(issue) => return validation_response(issue),
                };
                let mut flat = Vec::new();
                for (name, value) in parsed.entries() {
                    flat.push(name.to_owned());
                    flat.push(value.to_owned());
                }
                flat
            }
        };

        let mut headers = Vec::with_capacity(request.headers().len() * 2);
        for header in request.headers().iter() {
            headers.push(latin1(header.name).to_ascii_lowercase());
            headers.push(latin1(header.value));
        }

        let permit = match Arc::clone(&self.in_flight).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                return problem_response(
                    ProblemDetails::new(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable")
                        .with_detail("the Node handler queue is saturated"),
                );
            }
        };

        let id = next_request_id();
        let body = (!request.body().is_empty()).then(|| Buffer::from(request.body().to_vec()));
        let request = DispatchRequest {
            id: id as f64,
            cancel: false,
            route,
            method: method.as_str().to_owned(),
            path: path.to_owned(),
            params,
            query,
            headers,
            body,
        };

        let response = tokio::time::timeout(self.timeout, async {
            match self.dispatch.call_async_catch(request).await? {
                Either::A(promise) => promise.await,
                Either::B(response) => Ok(response),
            }
        })
        .await;

        let response = match response {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                if matches!(error.status, Status::QueueFull | Status::Closing) {
                    return problem_response(
                        ProblemDetails::new(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable")
                            .with_detail("the Node handler queue is saturated"),
                    );
                }
                return problem_response(ProblemDetails::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                ));
            }
            Err(_) => {
                self.cancel_request(id);
                return problem_response(
                    ProblemDetails::new(StatusCode::GATEWAY_TIMEOUT, "Gateway Timeout")
                        .with_detail("the application handler exceeded its execution budget"),
                );
            }
        };
        drop(permit);

        engine_response(response)
    }
}

impl NodeService {
    fn cancel_request(&self, id: u64) {
        let _ = self.dispatch.call(
            DispatchRequest {
                id: id as f64,
                cancel: true,
                route: 0,
                method: String::new(),
                path: String::new(),
                params: Vec::new(),
                query: Vec::new(),
                headers: Vec::new(),
                body: None,
            },
            ThreadsafeFunctionCallMode::NonBlocking,
        );
    }
}

/// Start a Rust-owned HTTP server and hand requests to the JavaScript
/// `dispatch` function.
#[napi]
pub fn listen(
    host: String,
    port: u16,
    routes: Vec<NativeRoute>,
    dispatch: Function<'_, (), DispatchResult>,
    options: Option<ListenOptions>,
) -> Result<ListenResult> {
    let mut router = Router::new();
    let mut route_meta = Vec::with_capacity(routes.len());
    let mut registered_methods = Vec::new();

    for (index, route) in routes.into_iter().enumerate() {
        let method = Method::from_bytes(route.method.as_bytes()).map_err(|_| {
            napi::Error::from_reason(format!("invalid HTTP method {:?}", route.method))
        })?;
        let pattern = RoutePattern::parse(&route.path).map_err(|error| {
            napi::Error::from_reason(format!("invalid route pattern {:?}: {error}", route.path))
        })?;
        if index > u32::MAX as usize {
            return Err(napi::Error::from_reason("too many routes"));
        }
        router
            .insert(method.clone(), &pattern, index as u32)
            .map_err(|error| {
                napi::Error::from_reason(format!(
                    "route conflict at {:?} {}: {error}",
                    method, route.path
                ))
            })?;
        route_meta.push(RouteMeta {
            params: pattern.params().to_vec(),
        });
        if !registered_methods.contains(&method) {
            registered_methods.push(method);
        }
    }

    let allowed_methods = expand_allowed_methods(registered_methods);
    let timeout = Duration::from_millis(u64::from(
        options
            .as_ref()
            .and_then(|options| options.timeout)
            .unwrap_or(30_000)
            .max(1),
    ));
    let in_flight = options
        .as_ref()
        .and_then(|options| options.limit)
        .unwrap_or(MAX_IN_FLIGHT as u32)
        .clamp(1, MAX_IN_FLIGHT as u32) as usize;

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
    let service = Arc::new(NodeService {
        router,
        routes: route_meta,
        allowed_methods,
        dispatch: tsfn,
        in_flight: Arc::new(Semaphore::new(in_flight)),
        timeout,
    });

    let join = std::thread::Builder::new()
        .name("keldstone-node-server".to_owned())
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
                let _ = serve(listener, service, ServerConfig::default(), shutdown_rx).await;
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

fn next_server_id(servers: &HashMap<u32, ServerControl>) -> u32 {
    loop {
        let id = NEXT_SERVER_ID.fetch_add(1, Ordering::Relaxed);
        if id != 0 && !servers.contains_key(&id) {
            return id;
        }
    }
}

fn next_request_id() -> u64 {
    loop {
        let id = NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed) & MAX_REQUEST_ID;
        if id != 0 {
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

fn allow_header_value(allowed: &[Method]) -> HeaderValue {
    let joined = allowed
        .iter()
        .map(Method::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    HeaderValue::from_str(&joined).unwrap_or_else(|_| HeaderValue::from_static("OPTIONS"))
}

fn no_content_with_allow(allowed: &[Method]) -> Response {
    let mut response = Response::empty(StatusCode::NO_CONTENT);
    response
        .headers_mut()
        .append(ALLOW, allow_header_value(allowed));
    response
}

fn validation_response(issue: ValidationIssue) -> Response {
    problem_response(ProblemDetails::validation(ValidationErrors::from(issue)))
}

fn problem_response(problem: ProblemDetails) -> Response {
    match serde_json::to_vec(&problem) {
        Ok(body) => {
            let mut response = Response::new(problem.status(), body);
            response.headers_mut().append(
                CONTENT_TYPE,
                HeaderValue::from_static("application/problem+json"),
            );
            response
        }
        Err(_) => {
            let mut response = Response::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                br#"{"type":"about:blank","title":"Internal Server Error","status":500}"#.to_vec(),
            );
            response.headers_mut().append(
                CONTENT_TYPE,
                HeaderValue::from_static("application/problem+json"),
            );
            response
        }
    }
}

fn engine_response(response: DispatchResponse) -> Response {
    let Some(status) = StatusCode::from_u16(response.status).ok() else {
        return problem_response(ProblemDetails::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
        ));
    };
    let mut headers = Vec::with_capacity(response.headers.len());
    for header in response.headers {
        let Ok(name) = HeaderName::from_bytes(header.name.as_bytes()) else {
            return problem_response(ProblemDetails::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
            ));
        };
        let Ok(value) = HeaderValue::from_str(&header.value) else {
            return problem_response(ProblemDetails::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
            ));
        };
        headers.push((name, value));
    }
    let body = response
        .body
        .map(|buffer| buffer.to_vec())
        .unwrap_or_default();
    let mut result = Response::new(status, body);
    for (name, value) in headers {
        result.headers_mut().append(name, value);
    }
    result
}
