//! WebSocket echo server over HTTP/1.1.
//!
//! ```sh
//! cargo run -p rustify-framework --example websocket --features websocket
//! ```

use std::error::Error;

use futures_util::{SinkExt, StreamExt};
use rustify::websocket::{WebSocketError, accept};
use rustify::{App, Message, RawCtx, Response, ServerConfig, WebSocket};

async fn echo(ctx: RawCtx<()>) -> Result<Response, WebSocketError> {
    accept(&ctx.request, |mut socket: WebSocket| async move {
        while let Some(Ok(message)) = socket.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            if socket
                .send(Message::Text(format!("echo:{text}").into()))
                .await
                .is_err()
            {
                break;
            }
        }
    })
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = std::env::var("RUSTIFY_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let mut app = App::new(());
    app.get("/ws").handle_raw(echo)?;
    let (server, handle) = app.bind(addr, ServerConfig::default()).await?;
    println!("listening on ws://{}/ws", handle.local_addr());
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
