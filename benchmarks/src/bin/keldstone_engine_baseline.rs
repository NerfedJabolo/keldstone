//! Raw-engine reference server for the HTTP/1.1 engine performance gate.
//!
//! This binary uses only `keldstone-http`'s raw dispatch seam. It deliberately
//! contains no framework router, typed context, or automatic middleware. Its
//! purpose is to compare the engine and connection path against the minimal
//! hyper server in `hyper_baseline.rs`.

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use http::header::{CONTENT_TYPE, HeaderValue};
use http::{Method, StatusCode};
use keldstone_benchmarks::{
    ECHO_CONTENT_TYPE, JSON_BODY, JSON_CONTENT_TYPE, STATIC_BODY, STATIC_CONTENT_TYPE,
};
use keldstone_http::{Request, Response, ServerConfig, Service, serve};
use tokio::net::TcpListener;
use tokio::sync::watch;

struct EngineBaseline;

fn text(status: StatusCode, content_type: &'static str, body: &'static [u8]) -> Response {
    let mut response = Response::new(status, body);
    response
        .headers_mut()
        .append(CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

fn not_found() -> Response {
    text(StatusCode::NOT_FOUND, STATIC_CONTENT_TYPE, b"not found")
}

fn param_response(path: &[u8]) -> Option<Response> {
    let id = path.strip_prefix(b"/users/")?;
    if id.is_empty()
        || !id
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'-' || *byte == b'_')
    {
        return None;
    }

    let mut body = Vec::with_capacity(id.len() + 9);
    body.extend_from_slice(br#"{"id":""#);
    body.extend_from_slice(id);
    body.extend_from_slice(br#""}"#);

    let mut response = Response::new(StatusCode::OK, body);
    response
        .headers_mut()
        .append(CONTENT_TYPE, HeaderValue::from_static(JSON_CONTENT_TYPE));
    Some(response)
}

impl Service for EngineBaseline {
    async fn call<'a>(&'a self, request: Request<'a>) -> Response {
        match (request.method(), request.path()) {
            (&Method::GET, b"/static") => text(StatusCode::OK, STATIC_CONTENT_TYPE, STATIC_BODY),
            (&Method::GET, b"/json") => text(StatusCode::OK, JSON_CONTENT_TYPE, JSON_BODY),
            (&Method::GET, path) if path.starts_with(b"/users/") => {
                param_response(path).unwrap_or_else(not_found)
            }
            (&Method::POST, b"/echo") => {
                let mut response = Response::new(StatusCode::OK, request.body().to_vec());
                response
                    .headers_mut()
                    .append(CONTENT_TYPE, HeaderValue::from_static(ECHO_CONTENT_TYPE));
                response
            }
            _ => not_found(),
        }
    }
}

fn parse_addr() -> Result<SocketAddr, Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let addr = match args.next() {
        Some(flag) if flag == "--addr" => args.next().ok_or("--addr requires a socket address")?,
        Some(addr) => addr,
        None => "127.0.0.1:3003".to_owned(),
    };

    Ok(addr.parse()?)
}

fn benchmark_config() -> Result<ServerConfig, Box<dyn Error>> {
    let mut config = ServerConfig::default();

    match std::env::var("KELDSTONE_BENCH_TIMEOUTS") {
        Ok(value) if value.is_empty() || value == "default" => {}
        Ok(value) if value == "relaxed" => {
            let relaxed = Duration::from_secs(3600);
            config.timeouts.header_read = relaxed;
            config.timeouts.body_read = relaxed;
            config.timeouts.keep_alive_idle = relaxed;
            config.timeouts.write = relaxed;
        }
        Ok(value) => {
            return Err(format!("invalid KELDSTONE_BENCH_TIMEOUTS={value:?}").into());
        }
        Err(std::env::VarError::NotPresent) => {}
        Err(error) => return Err(error.into()),
    }

    match std::env::var("KELDSTONE_BENCH_MAX_CONNECTIONS") {
        Ok(value) if value.is_empty() => {}
        Ok(value) => {
            let parsed: usize = value.parse().map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid KELDSTONE_BENCH_MAX_CONNECTIONS={value:?}"),
                )
            })?;
            if parsed == 0 {
                return Err("KELDSTONE_BENCH_MAX_CONNECTIONS must be greater than zero".into());
            }
            config.limits.max_connections = parsed;
        }
        Err(std::env::VarError::NotPresent) => {}
        Err(error) => return Err(error.into()),
    }

    Ok(config)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = parse_addr()?;
    let config = benchmark_config()?;
    let listener = TcpListener::bind(addr).await?;
    println!(
        "keldstone-engine-baseline listening on http://{}",
        listener.local_addr()?
    );
    println!(
        "keldstone-engine-baseline timeouts={:?} max_connections={}",
        config.timeouts, config.limits.max_connections
    );

    let (_shutdown, shutdown_rx) = watch::channel(false);
    serve(listener, Arc::new(EngineBaseline), config, shutdown_rx).await?;

    Ok(())
}
