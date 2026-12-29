//! HTTPS with ALPN `h2`/`http/1.1` fallback.
//!
//! Generate a development certificate, then run:
//!
//! ```sh
//! openssl req -x509 -newkey rsa:2048 -nodes \
//!   -keyout key.pem -out cert.pem -days 30 -subj "/CN=localhost"
//! KELDSTONE_TLS_CERT=cert.pem KELDSTONE_TLS_KEY=key.pem \
//!   cargo run -p keldstone --example tls_http2 --features tls,http2
//! ```

use std::error::Error;

use http::StatusCode;
use keldstone::{
    App, Ctx, Http2Config, Input, RawCtx, Response, ServerConfig, TlsConfig, TransportConfig,
};

#[derive(Input)]
struct UserInput {
    #[input(path)]
    id: u32,
}

async fn user(ctx: Ctx<UserInput, ()>) -> Response {
    Response::new(StatusCode::OK, ctx.id.to_string().into_bytes())
}

async fn scheme(ctx: RawCtx<()>) -> Response {
    Response::new(
        StatusCode::OK,
        ctx.request.scheme.as_str().as_bytes().to_vec(),
    )
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let cert = std::env::var("KELDSTONE_TLS_CERT").unwrap_or_else(|_| "cert.pem".to_owned());
    let key = std::env::var("KELDSTONE_TLS_KEY").unwrap_or_else(|_| "key.pem".to_owned());
    let addr = std::env::var("KELDSTONE_ADDR").unwrap_or_else(|_| "127.0.0.1:3443".to_owned());

    let mut app = App::new(());
    app.get("/users/{id}").input::<UserInput>().handle(user)?;
    app.get("/scheme").handle_raw(scheme)?;

    let http2 = Http2Config::new()
        .max_concurrent_streams(64)?
        .max_in_flight_requests(512)?;
    let transport = TransportConfig::new()
        .tls(TlsConfig::from_pem_files(cert, key)?)
        .http2(http2);
    let (server, handle) = app
        .bind_transport(addr, ServerConfig::default(), transport)
        .await?;
    println!(
        "listening on https://{} (ALPN h2, then http/1.1 fallback)",
        handle.local_addr()
    );

    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            println!("shutting down");
            handle.shutdown();
        }
    });

    server.serve().await?;
    Ok(())
}
