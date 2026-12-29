//! Minimal hyper HTTP/2-over-TLS server used as the HTTP/2 engine baseline.
//!
//! The server mirrors the routes and bytes of `hyper_baseline.rs` but serves
//! ALPN `h2` over TLS. Keldstone's HTTP/2 engine is compared against this server
//! with the same advertised stream/header limits.

use std::convert::Infallible;
use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http2;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use keldstone_benchmarks::{
    ECHO_CONTENT_TYPE, JSON_BODY, JSON_CONTENT_TYPE, STATIC_BODY, STATIC_CONTENT_TYPE,
};
use rustls::ServerConfig as RustlsServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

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
        None => "127.0.0.1:3101".to_owned(),
    };

    Ok(addr.parse()?)
}

fn tls_acceptor() -> Result<TlsAcceptor, Box<dyn Error>> {
    let cert_path = std::env::var("KELDSTONE_BENCH_TLS_CERT")
        .map_err(|_| "KELDSTONE_BENCH_TLS_CERT must name the benchmark certificate PEM")?;
    let key_path = std::env::var("KELDSTONE_BENCH_TLS_KEY")
        .map_err(|_| "KELDSTONE_BENCH_TLS_KEY must name the benchmark private-key PEM")?;
    let certs = CertificateDer::pem_slice_iter(std::fs::read(cert_path)?.as_slice())
        .collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_slice(std::fs::read(key_path)?.as_slice())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = RustlsServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    config.alpn_protocols = vec![b"h2".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = parse_addr()?;
    let acceptor = tls_acceptor()?;
    let listener = TcpListener::bind(addr).await?;
    println!(
        "hyper-http2-baseline listening on https://{}",
        listener.local_addr()?
    );

    loop {
        let (stream, _peer) = listener.accept().await?;
        stream.set_nodelay(true)?;
        let acceptor = acceptor.clone();

        tokio::spawn(async move {
            let tls = match acceptor.accept(stream).await {
                Ok(tls) => tls,
                Err(_) => return,
            };
            let io = TokioIo::new(tls);
            let mut builder = http2::Builder::new(TokioExecutor::new());
            builder
                .max_concurrent_streams(32)
                .max_header_list_size(32 * 1024);
            if let Err(error) = builder.serve_connection(io, service_fn(handle)).await {
                eprintln!("hyper-http2-baseline connection error: {error}");
            }
        });
    }
}
