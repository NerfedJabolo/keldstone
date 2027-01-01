//! Generic JSON-over-HTTP mail transport for provider adapters and tests.
//!
//! The transport is intentionally conservative:
//!
//! - only `http` and `https` URLs with a host are accepted, and the URL is
//!   re-validated before every send;
//! - the default client does not follow redirects and applies a total request
//!   timeout ([`HttpTransport::DEFAULT_TIMEOUT`]) and a TCP connect timeout
//!   ([`HttpTransport::DEFAULT_CONNECT_TIMEOUT`]);
//! - errors never contain the provider URL or response body and remain bounded
//!   by [`MailError`].
//!
//! Use [`HttpTransport::client`] to supply a preconfigured [`reqwest::Client`]
//! (for example one with a custom redirect policy or proxy). The supplied
//! client then owns redirect handling and its own timeout, unless an explicit
//! [`HttpTransport::timeout`] is set.

use std::time::Duration;

use reqwest::Url;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::redirect::Policy;

use crate::error::{MailError, MailResult};
use crate::message::Message;
use crate::transport::{MailTransport, MailTransportFuture};

/// A generic HTTP transport that POSTs the serialized message as JSON.
///
/// `HttpTransport::new` and [`HttpTransport::try_new`] use the hardened
/// default client: no redirects, a 30-second total request timeout, and a
/// 10-second TCP connect timeout. Use [`HttpTransport::client`] for a custom
/// client and [`HttpTransport::timeout`] for a per-request timeout override.
#[derive(Clone)]
pub struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: HeaderMap,
    timeout: Timeout,
}

/// How a transport bounds the duration of each provider request.
#[derive(Clone, Copy)]
enum Timeout {
    /// Use the transport's built-in default.
    Default,
    /// Use an explicit per-request timeout.
    Explicit(Duration),
    /// The injected client owns timeout enforcement.
    Client,
}

impl Timeout {
    fn request_timeout(self) -> Option<Duration> {
        match self {
            Self::Default => Some(HttpTransport::DEFAULT_TIMEOUT),
            Self::Explicit(timeout) => Some(timeout),
            Self::Client => None,
        }
    }
}

impl HttpTransport {
    /// Default total request timeout for the built-in client: 30 seconds.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
    /// Default TCP connect timeout for the built-in client: 10 seconds.
    pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

    /// Create a transport targeting a URL.
    ///
    /// The URL is validated when the transport sends, so an invalid URL becomes
    /// a bounded [`MailError`] at send time. Use [`Self::try_new`] to reject an
    /// unsupported URL at configuration time. Only `http` and `https` URLs with
    /// a host are accepted; prefer `https` for remote providers.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            client: default_client().expect("the default HTTP mail client should build"),
            url: url.into(),
            headers: HeaderMap::new(),
            timeout: Timeout::Default,
        }
    }

    /// Create a transport targeting a URL, validating the URL immediately.
    ///
    /// Unlike [`Self::new`], invalid or unsupported URLs and a failed default
    /// client build are returned as bounded [`MailError`] values. The client
    /// uses no redirects and the default request/connect timeouts.
    pub fn try_new(url: impl Into<String>) -> MailResult<Self> {
        let url = url.into();
        validate_url(&url)?;
        Ok(Self {
            client: default_client()?,
            url,
            headers: HeaderMap::new(),
            timeout: Timeout::Default,
        })
    }

    /// Use a preconfigured `reqwest::Client`.
    ///
    /// The supplied client controls redirects, proxies, TLS, DNS, and its own
    /// timeout. Installing a client replaces the transport's default timeout;
    /// an explicit timeout set with [`Self::timeout`] is retained and applied
    /// per request regardless of call order. The URL scheme check still runs
    /// before every send, but redirects followed by the injected client are
    /// outside that check.
    pub fn client(mut self, client: reqwest::Client) -> Self {
        self.client = client;
        if matches!(self.timeout, Timeout::Default) {
            self.timeout = Timeout::Client;
        }
        self
    }

    /// Set a per-request timeout.
    ///
    /// This overrides the default timeout and any timeout configured on an
    /// injected client for this transport's requests.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Timeout::Explicit(timeout);
        self
    }

    /// Add a static request header.
    pub fn header(mut self, name: &str, value: &str) -> MailResult<Self> {
        let name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| MailError::new("invalid HTTP mail header name"))?;
        let value = HeaderValue::from_str(value)
            .map_err(|_| MailError::new("invalid HTTP mail header value"))?;
        self.headers.insert(name, value);
        Ok(self)
    }

    /// Add an authorization bearer token.
    pub fn bearer(mut self, token: impl Into<String>) -> MailResult<Self> {
        let value = format!("Bearer {}", token.into());
        let value = HeaderValue::from_str(&value)
            .map_err(|_| MailError::new("invalid HTTP authorization header"))?;
        self.headers.insert(reqwest::header::AUTHORIZATION, value);
        Ok(self)
    }
}

impl MailTransport for HttpTransport {
    fn send<'a>(&'a self, message: &'a Message) -> MailTransportFuture<'a> {
        Box::pin(async move {
            let url = validate_url(&self.url)?;
            let mut request = self
                .client
                .post(url)
                .headers(self.headers.clone())
                .json(message);
            if let Some(timeout) = self.timeout.request_timeout() {
                request = request.timeout(timeout);
            }
            let response = request.send().await.map_err(|error| {
                if error.is_timeout() {
                    MailError::new("HTTP mail provider request timed out")
                } else {
                    MailError::new("HTTP mail provider request failed")
                }
            })?;
            if !response.status().is_success() {
                return Err(MailError::new(format!(
                    "HTTP mail provider returned {}",
                    response.status()
                )));
            }
            Ok(())
        })
    }
}

/// Build the default client: no redirects and bounded request/connect time.
#[allow(clippy::disallowed_methods)]
fn default_client() -> MailResult<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(HttpTransport::DEFAULT_TIMEOUT)
        .connect_timeout(HttpTransport::DEFAULT_CONNECT_TIMEOUT)
        .redirect(Policy::none())
        .build()
        .map_err(|_| MailError::new("could not build HTTP mail client"))
}

/// Parse and validate a provider URL without including it in error messages.
fn validate_url(raw: &str) -> MailResult<Url> {
    let url = Url::parse(raw).map_err(|_| MailError::new("HTTP mail provider URL is invalid"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(MailError::new(
            "HTTP mail provider URL must use http or https",
        ));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(MailError::new("HTTP mail provider URL has no host"));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::*;

    fn message() -> Message {
        Message::new()
            .from("sender@example.com")
            .to("recipient@example.com")
            .subject("Hello")
            .text("body")
    }

    fn header_end(request: &[u8]) -> Option<usize> {
        request
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .map(|index| index + 4)
    }

    fn content_length(headers: &[u8]) -> usize {
        String::from_utf8_lossy(headers)
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().ok())
                    .flatten()
            })
            .unwrap_or(0)
    }

    /// Spawn a one-shot local HTTP server, returning its URL and captured request.
    fn serve_once<F>(respond: F) -> (String, Arc<Mutex<Vec<u8>>>)
    where
        F: FnOnce(&mut TcpStream) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let address = listener.local_addr().expect("test server address");
        let captured = Arc::new(Mutex::new(Vec::new()));
        let thread_capture = Arc::clone(&captured);
        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        request.extend_from_slice(&buffer[..read]);
                        if let Some(end) = header_end(&request)
                            && request.len() >= end + content_length(&request[..end])
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            *thread_capture.lock().expect("capture lock") = request;
            respond(&mut stream);
        });
        (format!("http://{address}/send"), captured)
    }

    fn respond_ok(stream: &mut TcpStream) {
        let _ =
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }

    #[test]
    fn validates_scheme_and_host() {
        for url in [
            "ftp://mail.example/send",
            "file:///etc/passwd",
            "mail.example/send",
            "http://",
            "https://",
        ] {
            assert!(validate_url(url).is_err(), "{url} should be rejected");
            assert!(
                HttpTransport::try_new(url).is_err(),
                "{url} should be rejected"
            );
        }
        assert_eq!(
            validate_url("ftp://mail.example/send")
                .unwrap_err()
                .to_string(),
            "HTTP mail provider URL must use http or https"
        );
        assert_eq!(
            validate_url("mail.example/send").unwrap_err().to_string(),
            "HTTP mail provider URL is invalid"
        );
        assert!(HttpTransport::try_new("https://mail-gateway.internal/send").is_ok());
        assert!(HttpTransport::try_new("http://127.0.0.1:8080/send").is_ok());
        assert!(HttpTransport::try_new("http://[::1]:8080/send").is_ok());
    }

    #[tokio::test]
    async fn send_rejects_unsupported_scheme_without_a_request() {
        let transport = HttpTransport::new("ftp://user:secret@mail.example/send");
        let error = transport.send(&message()).await.expect_err("scheme");
        assert_eq!(
            error.to_string(),
            "HTTP mail provider URL must use http or https"
        );
        assert!(!error.to_string().contains("secret"));
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn timeout_and_client_configuration() {
        assert_eq!(HttpTransport::DEFAULT_TIMEOUT, Duration::from_secs(30));
        assert_eq!(
            HttpTransport::DEFAULT_CONNECT_TIMEOUT,
            Duration::from_secs(10)
        );

        let default = HttpTransport::new("http://127.0.0.1:1/send");
        assert!(matches!(default.timeout, Timeout::Default));
        assert_eq!(
            default.timeout.request_timeout(),
            Some(HttpTransport::DEFAULT_TIMEOUT)
        );

        let client = reqwest::Client::builder().build().expect("custom client");
        let injected = HttpTransport::new("http://127.0.0.1:1/send").client(client.clone());
        assert!(matches!(injected.timeout, Timeout::Client));
        assert_eq!(injected.timeout.request_timeout(), None);

        // An explicit timeout is retained in either builder order.
        let explicit_first = HttpTransport::new("http://127.0.0.1:1/send")
            .timeout(Duration::from_millis(500))
            .client(client.clone());
        assert_eq!(
            explicit_first.timeout.request_timeout(),
            Some(Duration::from_millis(500))
        );
        let client_first = HttpTransport::new("http://127.0.0.1:1/send")
            .client(client)
            .timeout(Duration::from_millis(750));
        assert_eq!(
            client_first.timeout.request_timeout(),
            Some(Duration::from_millis(750))
        );
    }

    #[tokio::test]
    async fn request_timeout_is_generic_and_bounded() {
        let (url, _) = serve_once(|stream| {
            thread::sleep(Duration::from_millis(300));
            respond_ok(stream);
        });
        let transport = HttpTransport::new(url).timeout(Duration::from_millis(50));
        let error = transport.send(&message()).await.expect_err("timeout");
        assert_eq!(error.to_string(), "HTTP mail provider request timed out");
    }

    #[tokio::test]
    async fn redirects_are_not_followed_by_default() {
        let (url, _) = serve_once(|stream| {
            let _ = stream.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        });
        let transport = HttpTransport::new(url);
        let error = transport.send(&message()).await.expect_err("redirect");
        assert_eq!(error.to_string(), "HTTP mail provider returned 302 Found");
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods)]
    async fn injected_client_is_used() {
        let (url, _) = serve_once(respond_ok);
        let client = reqwest::Client::builder().build().expect("custom client");
        let transport = HttpTransport::new(url)
            .client(client)
            .timeout(Duration::from_secs(5));
        transport.send(&message()).await.expect("send");
    }

    #[tokio::test]
    async fn default_client_sends_with_headers() {
        let (url, captured) = serve_once(respond_ok);
        let transport = HttpTransport::new(url)
            .header("X-Provider-Key", "key")
            .expect("header")
            .bearer("token")
            .expect("bearer");
        transport.send(&message()).await.expect("send");
        let request = captured.lock().expect("capture lock");
        let request = String::from_utf8_lossy(request.as_slice());
        assert!(request.starts_with("POST /send HTTP/1.1\r\n"));
        let request = request.to_ascii_lowercase();
        assert!(request.contains("\r\nx-provider-key: key\r\n"));
        assert!(request.contains("\r\nauthorization: bearer token\r\n"));
        assert!(request.contains("\r\ncontent-type: application/json\r\n"));
    }
}
