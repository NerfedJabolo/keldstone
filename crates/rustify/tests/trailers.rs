use http::StatusCode;
use http::header::{HeaderName, HeaderValue};
use rustify::{App, RawCtx, Response};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use support::TestServer;

mod support;

async fn echo(ctx: RawCtx<()>) -> Response {
    let request_trailer = ctx
        .request
        .trailers
        .get("x-request-trailer")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("missing");
    let response = Response::full(
        StatusCode::OK,
        format!(
            "{}|{request_trailer}",
            String::from_utf8_lossy(&ctx.request.body)
        ),
    )
    .with_trailer(
        HeaderName::from_static("x-response-trailer"),
        HeaderValue::from_static("from-response"),
    )
    // Framing fields must never be emitted as trailers.
    .with_trailer(
        http::header::CONTENT_LENGTH,
        HeaderValue::from_static("999"),
    );
    response
}

fn app() -> App<()> {
    let mut app = App::new(());
    app.post("/trailers").handle_raw(echo).unwrap();
    app
}

fn parse_chunked(input: &[u8]) -> (Vec<u8>, Vec<(String, String)>) {
    let mut body = Vec::new();
    let mut trailers = Vec::new();
    let mut pos = 0;
    loop {
        let line_end = input[pos..]
            .windows(2)
            .position(|window| window == b"\r\n")
            .expect("chunk size line")
            + pos;
        let size =
            usize::from_str_radix(std::str::from_utf8(&input[pos..line_end]).unwrap(), 16).unwrap();
        pos = line_end + 2;
        if size == 0 {
            loop {
                let line_end = input[pos..]
                    .windows(2)
                    .position(|window| window == b"\r\n")
                    .expect("trailer line")
                    + pos;
                if line_end == pos {
                    return (body, trailers);
                }
                let line = std::str::from_utf8(&input[pos..line_end]).unwrap();
                let (name, value) = line.split_once(':').expect("trailer separator");
                trailers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
                pos = line_end + 2;
            }
        }
        body.extend_from_slice(&input[pos..pos + size]);
        assert_eq!(&input[pos + size..pos + size + 2], b"\r\n");
        pos += size + 2;
    }
}

#[tokio::test]
async fn h1_chunked_request_and_response_trailers_round_trip() {
    let server = TestServer::start(app()).await;
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    let request = concat!(
        "POST /trailers HTTP/1.1\r\n",
        "Host: test\r\n",
        "Transfer-Encoding: chunked\r\n",
        "Connection: close\r\n",
        "\r\n",
        "5\r\nhello\r\n",
        "0\r\n",
        "X-Request-Trailer: from-request\r\n",
        "\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let head_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response head");
    let head = std::str::from_utf8(&response[..head_end]).unwrap();
    assert!(head.starts_with("HTTP/1.1 200"));
    assert!(
        head.to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    );
    assert!(!head.to_ascii_lowercase().contains("content-length:"));
    let (body, trailers) = parse_chunked(&response[head_end + 4..]);
    assert_eq!(body, b"hello|from-request");
    assert_eq!(
        trailers,
        vec![("x-response-trailer".to_owned(), "from-response".to_owned())]
    );
    server.stop().await;
}
