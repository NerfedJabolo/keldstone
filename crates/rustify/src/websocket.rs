//! HTTP/1.1 WebSocket upgrades.

use std::fmt;
use std::future::Future;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::header::{self, HeaderValue};
use http::{HeaderMap, StatusCode};
use rustify_http::{Response, Version};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

use crate::raw::RawRequest;
use crate::response::IntoResponse;
use crate::{ProblemDetails, Upgrade};

/// A WebSocket stream after a successful upgrade.
pub type WebSocket = tokio_tungstenite::WebSocketStream<rustify_http::UpgradedStream>;
pub use tokio_tungstenite::tungstenite::Message;
pub use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// A rejected WebSocket upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebSocketError {
    /// The request method was not GET.
    MethodNotAllowed,
    /// The request was not HTTP/1.1 (HTTP/2 extended CONNECT is not enabled).
    UnsupportedVersion,
    /// The WebSocket version was not 13.
    UnsupportedWebSocketVersion,
    /// The upgrade request was malformed or carried a body.
    InvalidHandshake,
}

impl fmt::Display for WebSocketError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MethodNotAllowed => formatter.write_str("WebSocket upgrade requires GET"),
            Self::UnsupportedVersion => formatter.write_str("WebSocket upgrade requires HTTP/1.1"),
            Self::UnsupportedWebSocketVersion => {
                formatter.write_str("WebSocket version 13 is required")
            }
            Self::InvalidHandshake => formatter.write_str("invalid WebSocket upgrade request"),
        }
    }
}

impl std::error::Error for WebSocketError {}

impl IntoResponse for WebSocketError {
    fn into_response(self) -> Response {
        let (status, title, detail) = match self {
            Self::MethodNotAllowed => (
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                "WebSocket upgrade requires GET",
            ),
            Self::UnsupportedVersion => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "WebSocket upgrade requires HTTP/1.1; HTTP/2 extended CONNECT is not enabled",
            ),
            Self::UnsupportedWebSocketVersion => (
                StatusCode::UPGRADE_REQUIRED,
                "Upgrade Required",
                "WebSocket version 13 is required",
            ),
            Self::InvalidHandshake => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "invalid WebSocket upgrade request",
            ),
        };
        let mut response = ProblemDetails::new(status, title)
            .with_detail(detail)
            .into_response();
        if self == Self::MethodNotAllowed {
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET"));
        }
        if self == Self::UnsupportedWebSocketVersion {
            response.headers_mut().insert(
                header::HeaderName::from_static("sec-websocket-version"),
                HeaderValue::from_static("13"),
            );
        }
        response
    }
}

/// Validate a WebSocket upgrade and build the switching-protocols response.
///
/// The handler runs after the `101` response is written and receives the
/// upgraded stream. Only HTTP/1.1 (cleartext or TLS) is supported; HTTP/2
/// extended CONNECT is a later protocol extension.
pub fn accept<H, Fut>(request: &RawRequest, handler: H) -> Result<Response, WebSocketError>
where
    H: FnOnce(WebSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    accept_with_config(request, None, handler)
}

/// Like [`accept`], with an explicit WebSocket frame/message configuration.
pub fn accept_with_config<H, Fut>(
    request: &RawRequest,
    config: Option<WebSocketConfig>,
    handler: H,
) -> Result<Response, WebSocketError>
where
    H: FnOnce(WebSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    if request.method != http::Method::GET {
        return Err(WebSocketError::MethodNotAllowed);
    }
    if request.version != Version::Http11 {
        return Err(WebSocketError::UnsupportedVersion);
    }
    if request.body_stream.is_some() || !request.body.is_empty() {
        return Err(WebSocketError::InvalidHandshake);
    }
    if !header_contains_token(&request.headers, "connection", "upgrade")
        || !header_contains_token(&request.headers, "upgrade", "websocket")
    {
        return Err(WebSocketError::InvalidHandshake);
    }
    let version = request
        .headers
        .get("sec-websocket-version")
        .and_then(|value| value.to_str().ok())
        .map(str::trim);
    if version != Some("13") {
        return Err(WebSocketError::UnsupportedWebSocketVersion);
    }
    let key = request
        .headers
        .get_all("sec-websocket-key")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>();
    if key.len() != 1 || !valid_websocket_key(key[0]) {
        return Err(WebSocketError::InvalidHandshake);
    }

    let accept = derive_accept_key(key[0].as_bytes());
    let upgrade = Upgrade::new(move |stream| async move {
        let socket =
            tokio_tungstenite::WebSocketStream::from_raw_socket(stream, Role::Server, config).await;
        handler(socket).await;
    });
    let response = Response::empty(StatusCode::SWITCHING_PROTOCOLS)
        .with_header(header::CONNECTION, HeaderValue::from_static("Upgrade"))
        .with_header(header::UPGRADE, HeaderValue::from_static("websocket"))
        .with_header(
            header::HeaderName::from_static("sec-websocket-accept"),
            HeaderValue::from_str(&accept).map_err(|_| WebSocketError::InvalidHandshake)?,
        )
        .with_upgrade(upgrade);
    Ok(response)
}

fn header_contains_token(headers: &HeaderMap, name: &str, token: &str) -> bool {
    headers.get_all(name).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    })
}

fn valid_websocket_key(value: &str) -> bool {
    STANDARD
        .decode(value.trim())
        .is_ok_and(|decoded| decoded.len() == 16)
}
