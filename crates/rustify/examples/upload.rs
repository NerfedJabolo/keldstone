//! Streaming multipart upload with bounded spooling.
//!
//! ```sh
//! cargo run -p rustify-framework --example upload --features multipart
//! printf 'hello' > demo.txt
//! curl -F note=hi -F file=@demo.txt http://127.0.0.1:8080/upload
//! ```

use std::error::Error;

use rustify::multipart::{MultipartError, MultipartForm, MultipartLimits, UploadData};
use rustify::{App, RawCtx, ServerConfig, Text};

async fn upload(ctx: RawCtx<()>) -> Result<Text<String>, MultipartError> {
    let form = MultipartForm::from_request(
        &ctx.request,
        MultipartLimits::default()
            .max_total_bytes(64 * 1024 * 1024)
            .memory_threshold(256 * 1024),
    )
    .await?;
    let file = form.files.first().ok_or(MultipartError::Malformed)?;
    let bytes = file.read_all().await.map_err(MultipartError::Io)?;
    let storage = match file.data() {
        UploadData::Memory(_) => "memory",
        UploadData::File { .. } => "temp-file",
    };
    Ok(Text(format!(
        "received {} bytes as {} ({storage})\n",
        bytes.len(),
        file.file_name().unwrap_or("unnamed")
    )))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let addr = std::env::var("RUSTIFY_ADDR").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let mut app = App::new(());
    app.post("/upload")
        .stream_request_body()
        .handle_raw(upload)?;
    let config = ServerConfig::default().with_streaming_request_bodies();
    let (server, handle) = app.bind(addr, config).await?;
    println!("listening on http://{}", handle.local_addr());
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            handle.shutdown();
        }
    });
    server.serve().await?;
    Ok(())
}
