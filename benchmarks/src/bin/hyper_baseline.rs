//! Minimal hyper HTTP/1.1 server used as the engine performance baseline.
//!
//! It deliberately contains no framework layer: one connection task per
//! accepted socket, hyper's HTTP/1.1 server, and hand-written route matching.
//! Keldstone's own engine must be compared against this server under identical
//! runtime settings.

use std::convert::Infallible;
use std::error::Error;
use std::net::SocketAddr;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use keldstone_benchmarks::{
    ECHO_CONTENT_TYPE, JSON_BODY, JSON_CONTENT_TYPE, STATIC_BODY, STATIC_CONTENT_TYPE,
};
use tokio::net::TcpListener;

type BoxBody = Full<Bytes>;

fn response(
    status: StatusCode,
    content_type: &'static str,
    body: impl Into<Bytes>,
) -> Response<BoxBody> {
    Response::builder()
        .status(status)
        .header("content-type", content_type)
        .body(Full::new(body.into()))
        .expect("static response metadata is valid")
}

fn param_response(path: &str) -> Option<Response<BoxBody>> {
    let id = path.strip_prefix("/users/")?;
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return None;
    }

    let mut body = Vec::with_capacity(id.len() + 9);
    body.extend_from_slice(br#"{"id":""#);
    body.extend_from_slice(id.as_bytes());
    body.extend_from_slice(br#""}"#);
    Some(response(
        StatusCode::OK,
        JSON_CONTENT_TYPE,
        Bytes::from(body),
    ))
}

async fn handle(request: Request<Incoming>) -> Result<Response<BoxBody>, Infallible> {
    let response = match (request.method(), request.uri().path()) {
        (&Method::GET, "/static") => response(StatusCode::OK, STATIC_CONTENT_TYPE, STATIC_BODY),
        (&Method::GET, "/json") => response(StatusCode::OK, JSON_CONTENT_TYPE, JSON_BODY),
        (&Method::GET, path) if path.starts_with("/users/") => {
            param_response(path).unwrap_or_else(|| {
                response(
                    StatusCode::NOT_FOUND,
                    STATIC_CONTENT_TYPE,
                    b"not found".as_slice(),
                )
            })
        }
        (&Method::POST, "/echo") => match request.into_body().collect().await {
            Ok(body) => response(StatusCode::OK, ECHO_CONTENT_TYPE, body.to_bytes()),
            Err(_) => response(
                StatusCode::BAD_REQUEST,
                STATIC_CONTENT_TYPE,
                b"bad request".as_slice(),
            ),
        },
        _ => response(
            StatusCode::NOT_FOUND,
            STATIC_CONTENT_TYPE,
            b"not found".as_slice(),
        ),
    };

    Ok(response)
}

fn parse_addr() -> Result<SocketAddr, Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let addr = match args.next() {
        Some(flag) if flag == "--addr" => args.next().ok_or("--addr requires a socket address")?,
        Some(addr) => addr,
        None => "127.0.0.1:3001".to_owned(),
    };

    Ok(addr.parse()?)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = parse_addr()?;
    let listener = TcpListener::bind(addr).await?;
    println!(
        "hyper-baseline listening on http://{}",
        listener.local_addr()?
    );

    loop {
        let (stream, _peer) = listener.accept().await?;
        stream.set_nodelay(true)?;
        let io = TokioIo::new(stream);

        tokio::spawn(async move {
            if let Err(error) = http1::Builder::new()
                .keep_alive(true)
                .serve_connection(io, service_fn(handle))
                .await
            {
                eprintln!("hyper-baseline connection error: {error}");
            }
        });
    }
}
