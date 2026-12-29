//! Minimal prior-knowledge h2c server used by the pinned h2spec job.
//!
//! Run with:
//! `H2SPEC_PORT=18080 cargo run -p keldstone-http --example h2c_conformance --features http2`

use std::io::Write;
use std::sync::Arc;

use http::StatusCode;
use keldstone_http::{
    Http2Config, Request, Response, ServerConfig, Service, TransportConfig, serve_transport,
};
use tokio::net::TcpListener;
use tokio::sync::watch;

struct ConformanceService;

impl Service for ConformanceService {
    async fn call<'a>(&'a self, _request: Request<'a>) -> Response {
        // A non-empty response keeps h2spec's concurrency probe from
        // completing every stream before it can observe the stream limit.
        Response::new(StatusCode::OK, b"ok".as_slice())
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let port = std::env::var("H2SPEC_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(18_080);
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    println!("listening on {}", listener.local_addr()?);
    std::io::stdout().flush()?;
    let (_shutdown, shutdown) = watch::channel(false);
    serve_transport(
        listener,
        Arc::new(ConformanceService),
        ServerConfig::default(),
        TransportConfig::new().http2(Http2Config::new()),
        shutdown,
    )
    .await
}
