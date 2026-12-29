//! Raw-engine HTTP/2-over-TLS reference server.
//!
//! This binary uses only `keldstone-http`'s transport-aware raw dispatch seam and
//! mirrors the `hyper-http2-baseline` routes and response bytes.

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;

use http::header::{CONTENT_TYPE, HeaderValue};
use http::{Method, StatusCode};
use keldstone_benchmarks::{
    ECHO_CONTENT_TYPE, JSON_BODY, JSON_CONTENT_TYPE, STATIC_BODY, STATIC_CONTENT_TYPE,
};
use keldstone_http::{
    Http2Config, Request, Response, ServerConfig, Service, TlsConfig, TransportConfig,
    serve_transport,
};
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
        None => "127.0.0.1:3102".to_owned(),
    };

    Ok(addr.parse()?)
}

fn benchmark_tls() -> Result<TlsConfig, Box<dyn Error>> {
    let cert_path = std::env::var("KELDSTONE_BENCH_TLS_CERT")
        .map_err(|_| "KELDSTONE_BENCH_TLS_CERT must name the benchmark certificate PEM")?;
    let key_path = std::env::var("KELDSTONE_BENCH_TLS_KEY")
        .map_err(|_| "KELDSTONE_BENCH_TLS_KEY must name the benchmark private-key PEM")?;
    Ok(TlsConfig::from_pem_files(cert_path, key_path)?)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = parse_addr()?;
    let tls = benchmark_tls()?;
    let transport = TransportConfig::new().tls(tls).http2(Http2Config::new());
    let listener = TcpListener::bind(addr).await?;
    println!(
        "keldstone-http2-engine-baseline listening on https://{}",
        listener.local_addr()?
    );

    let (_shutdown, shutdown_rx) = watch::channel(false);
    serve_transport(
        listener,
        Arc::new(EngineBaseline),
        ServerConfig::default(),
        transport,
        shutdown_rx,
    )
    .await?;

    Ok(())
}
