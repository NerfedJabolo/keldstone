//! Typed-framework HTTP/2-over-TLS reference server.
//!
//! Diagnostic baseline for framework overhead over the M6 transport. It uses
//! the same routes and response bytes as the HTTP/2 engine baseline.

use std::error::Error;
use std::net::SocketAddr;

use http::StatusCode;
use http::header::{CONTENT_TYPE, HeaderValue};
use keldstone::{
    App, Ctx, Http2Config, Input, RawCtx, Response, ServerConfig, TlsConfig, TransportConfig,
};
use keldstone_benchmarks::{
    ECHO_CONTENT_TYPE, JSON_BODY, JSON_CONTENT_TYPE, STATIC_BODY, STATIC_CONTENT_TYPE,
};

#[derive(Input)]
struct UserInput {
    #[input(path)]
    id: String,
}

fn text_response(status: StatusCode, content_type: &'static str, body: &'static [u8]) -> Response {
    Response::full(status, body).with_header(CONTENT_TYPE, HeaderValue::from_static(content_type))
}

async fn static_get(_ctx: Ctx<(), ()>) -> Response {
    text_response(StatusCode::OK, STATIC_CONTENT_TYPE, STATIC_BODY)
}

async fn json_get(_ctx: Ctx<(), ()>) -> Response {
    text_response(StatusCode::OK, JSON_CONTENT_TYPE, JSON_BODY)
}

async fn get_user(ctx: Ctx<UserInput, ()>) -> Response {
    let id = ctx.id.as_bytes();
    let mut body = Vec::with_capacity(id.len() + 9);
    body.extend_from_slice(br#"{"id":""#);
    body.extend_from_slice(id);
    body.extend_from_slice(br#""}"#);
    Response::full(StatusCode::OK, body)
        .with_header(CONTENT_TYPE, HeaderValue::from_static(JSON_CONTENT_TYPE))
}

async fn echo_raw(mut ctx: RawCtx<()>) -> Response {
    let body = std::mem::take(&mut ctx.request.body);
    Response::full(StatusCode::OK, body)
        .with_header(CONTENT_TYPE, HeaderValue::from_static(ECHO_CONTENT_TYPE))
}

fn build_app() -> Result<App<()>, Box<dyn Error>> {
    let mut app = App::new(());
    app.get("/static").input::<()>().handle(static_get)?;
    app.get("/json").input::<()>().handle(json_get)?;
    app.get("/users/{id}")
        .input::<UserInput>()
        .handle(get_user)?;
    app.post("/echo").handle_raw(echo_raw)?;
    Ok(app)
}

fn parse_addr() -> Result<SocketAddr, Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let addr = match args.next() {
        Some(flag) if flag == "--addr" => args.next().ok_or("--addr requires a socket address")?,
        Some(addr) => addr,
        None => "127.0.0.1:3103".to_owned(),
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
    let app = build_app()?;
    let transport = TransportConfig::new()
        .tls(benchmark_tls()?)
        .http2(Http2Config::new());
    let (server, handle) = app
        .bind_transport(addr, ServerConfig::default(), transport)
        .await?;
    println!(
        "keldstone-http2-framework-baseline listening on https://{}",
        handle.local_addr()
    );
    server.serve().await?;
    Ok(())
}
