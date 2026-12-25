//! Raw-engine reference server for the HTTP/1.1 engine performance gate.
//!
//! This binary uses only `rustify-http`'s raw dispatch seam. It deliberately
//! contains no framework router, typed context, or automatic middleware. Its
//! purpose is to compare the engine and connection path against the minimal
//! hyper server in `hyper_baseline.rs`.

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;

use http::header::{CONTENT_TYPE, HeaderValue};
use http::{Method, StatusCode};
use rustify_benchmarks::{
    ECHO_CONTENT_TYPE, JSON_BODY, JSON_CONTENT_TYPE, STATIC_BODY, STATIC_CONTENT_TYPE,
};
use rustify_http::{Request, Response, ServerConfig, Service, serve};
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

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = parse_addr()?;
    let listener = TcpListener::bind(addr).await?;
    println!(
        "rustify-engine-baseline listening on http://{}",
        listener.local_addr()?
    );

    let (_shutdown, shutdown_rx) = watch::channel(false);
    serve(
        listener,
        Arc::new(EngineBaseline),
        ServerConfig::default(),
        shutdown_rx,
    )
    .await?;

    Ok(())
}
