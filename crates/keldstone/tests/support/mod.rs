#![allow(dead_code)]

use std::net::SocketAddr;
use std::time::Duration;

use keldstone::{App, ServerConfig, ServerHandle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

pub struct TestServer {
    pub addr: SocketAddr,
    handle: Option<ServerHandle>,
    task: JoinHandle<std::io::Result<()>>,
}

impl TestServer {
    pub async fn start<S>(app: App<S>) -> Self
    where
        S: Send + Sync + 'static,
    {
        Self::start_with_config(app, ServerConfig::default()).await
    }

    pub async fn start_with_config<S>(app: App<S>, config: ServerConfig) -> Self
    where
        S: Send + Sync + 'static,
    {
        let (server, handle) = app.bind("127.0.0.1:0", config).await.unwrap();
        let addr = handle.local_addr();
        let task = tokio::spawn(server.serve());
        Self {
            addr,
            handle: Some(handle),
            task,
        }
    }

    pub async fn stop(mut self) {
        self.handle.take().unwrap().shutdown();
        let result = tokio::time::timeout(Duration::from_secs(2), self.task)
            .await
            .expect("server shutdown timed out")
            .expect("server task panicked");
        result.expect("server returned an io error");
    }
}

pub struct RawResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RawResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
            .collect()
    }

    pub fn cookie_pairs(&self) -> Vec<String> {
        self.header_values("set-cookie")
            .into_iter()
            .filter_map(|value| value.split(';').next())
            .map(str::to_owned)
            .collect()
    }

    pub fn cookie_header(&self) -> String {
        self.cookie_pairs().join("; ")
    }

    pub fn problem(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("problem JSON")
    }

    pub fn text(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.body)
    }
}

pub async fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> RawResponse {
    let explicit_host = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("host"));
    let mut wire = format!("{method} {target} HTTP/1.1\r\n");
    if !explicit_host {
        wire.push_str("Host: test\r\n");
    }
    wire.push_str("Connection: close\r\n");
    for (name, value) in headers {
        wire.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        wire.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    wire.push_str("\r\n");

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(wire.as_bytes()).await.unwrap();
    if !body.is_empty() {
        stream.write_all(body).await.unwrap();
    }
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut raw))
        .await
        .expect("response timed out")
        .unwrap();

    let boundary = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header terminator");
    let head = String::from_utf8_lossy(&raw[..boundary]);
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status code");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let mut response = RawResponse {
        status,
        headers,
        body: raw[boundary + 4..].to_vec(),
    };
    if response
        .header("transfer-encoding")
        .is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
    {
        response.body = decode_chunked(&response.body);
    }
    response
}

fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    while let Some(line_end) = body.windows(2).position(|window| window == b"\r\n") {
        let Ok(size) =
            usize::from_str_radix(std::str::from_utf8(&body[..line_end]).unwrap().trim(), 16)
        else {
            break;
        };
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        if body.len() < size + 2 {
            return Vec::new();
        }
        decoded.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
    decoded
}
