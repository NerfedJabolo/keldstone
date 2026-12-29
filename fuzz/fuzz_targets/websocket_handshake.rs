#![no_main]

use libfuzzer_sys::fuzz_target;
use keldstone::http::{HeaderMap, HeaderName, HeaderValue, Method};
use keldstone::{
    ManagedWebSocket, RawRequest, Scheme, Version, WebSocket, WebSocketOptions, websocket,
};

const HEADER_NAMES: [&str; 5] = [
    "connection",
    "upgrade",
    "sec-websocket-version",
    "sec-websocket-key",
    "sec-websocket-protocol",
];

fuzz_target!(|data: &[u8]| {
    let mut headers = HeaderMap::new();
    for (index, chunk) in data.split(|&byte| byte == b'\n').take(16).enumerate() {
        let name = HeaderName::from_static(HEADER_NAMES[index % HEADER_NAMES.len()]);
        if let Ok(value) = HeaderValue::from_bytes(chunk) {
            headers.append(name, value);
        }
    }
    let method = if data.first().copied().unwrap_or_default() % 4 == 0 {
        Method::POST
    } else {
        Method::GET
    };
    let request = RawRequest {
        method,
        version: Version::Http11,
        scheme: Scheme::Http,
        target: "/ws".to_owned(),
        path: "/ws".to_owned(),
        query: None,
        headers,
        trailers: HeaderMap::new(),
        protocol: None,
        body: Vec::new(),
        body_stream: None,
        peer_addr: None,
        path_params: Vec::new(),
    };
    let _ = websocket::accept(&request, |_socket: WebSocket| async {});
    let _ = websocket::accept_with_options(
        &request,
        WebSocketOptions::new().protocols(["chat", "superchat"]),
        |_socket: ManagedWebSocket| async {},
    );
});
