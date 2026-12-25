//! Typed-framework reference server for measuring framework overhead.
//!
//! This server registers the same reference paths and response bytes as the
//! raw engine and hyper baselines, but sends requests through the `rustify`
//! application router, typed input decoding, context, timeout/panic boundary,
//! and handler dispatch. The echo route is a raw route because the echo
//! workload sends `application/octet-stream`, not a typed JSON body. Its
//! snapshot copies the body, so echo numbers include that framework cost.

use std::error::Error;
use std::net::SocketAddr;

use http::StatusCode;
use http::header::{CONTENT_TYPE, HeaderValue};
use rustify::{App, Ctx, Input, RawCtx, Response, ServerConfig};
use rustify_benchmarks::{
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
        None => "127.0.0.1:3006".to_owned(),
    };
    Ok(addr.parse()?)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = parse_addr()?;
    let app = build_app()?;
    let (server, handle) = app.bind(addr, ServerConfig::default()).await?;
    println!(
        "rustify-framework-baseline listening on http://{}",
        handle.local_addr()
    );
    server.serve().await?;
    Ok(())
}
