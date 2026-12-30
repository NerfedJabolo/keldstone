#![cfg(feature = "ssrf")]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keldstone_http_client::{
    DnsResolveFuture, DnsResolver, HttpClient, HttpClientError, UrlPolicy,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

fn v6(segments: [u16; 8]) -> IpAddr {
    IpAddr::V6(Ipv6Addr::from(segments))
}

/// Deterministic resolver used instead of real DNS. The final answer for a
/// host repeats, which is convenient for redirect chains and connection reuse.
#[derive(Default)]
struct TestResolver {
    answers: Mutex<HashMap<String, Vec<Vec<IpAddr>>>>,
    calls: Mutex<Vec<String>>,
}

impl TestResolver {
    fn new() -> Self {
        Self::default()
    }

    fn with_answer(self, host: &str, answers: Vec<Vec<IpAddr>>) -> Self {
        self.answers
            .lock()
            .unwrap()
            .insert(host.to_owned(), answers);
        self
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn call_count(&self, host: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| *call == host)
            .count()
    }
}

impl DnsResolver for TestResolver {
    fn resolve<'a>(&'a self, host: &'a str) -> DnsResolveFuture<'a> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(host.to_owned());
            let mut answers = self.answers.lock().unwrap();
            let Some(queue) = answers.get_mut(host) else {
                return Err(HttpClientError::Transport);
            };
            if queue.is_empty() {
                return Err(HttpClientError::Transport);
            }
            if queue.len() == 1 {
                Ok(queue[0].clone())
            } else {
                Ok(queue.remove(0))
            }
        })
    }
}

struct Response {
    status: u16,
    location: Option<String>,
    body: &'static str,
}

impl Response {
    fn ok(body: &'static str) -> Self {
        Self {
            status: 200,
            location: None,
            body,
        }
    }

    fn redirect(status: u16, location: impl Into<String>) -> Self {
        Self {
            status,
            location: Some(location.into()),
            body: "",
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let reason = match self.status {
            200 => "OK",
            301 => "Moved Permanently",
            302 => "Found",
            303 => "See Other",
            307 => "Temporary Redirect",
            308 => "Permanent Redirect",
            _ => "Response",
        };
        let mut response = format!(
            "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.status,
            self.body.len()
        );
        if let Some(location) = &self.location {
            response.push_str(&format!("Location: {location}\r\n"));
        }
        response.push_str("\r\n");
        response.push_str(self.body);
        response.into_bytes()
    }
}

async fn serve(responses: Vec<Response>) -> (SocketAddr, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let mut requests = Vec::new();
        for response in responses {
            let (mut stream, _) = listener.accept().await.unwrap();
            requests.push(read_request(&mut stream).await);
            stream.write_all(&response.to_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        requests
    });
    (address, handle)
}

async fn read_request(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let read = stream.read(&mut buffer).await.unwrap();
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
        let Some(headers_end) = data.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&data[..headers_end]).to_string();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let total = headers_end + 4 + content_length;
        while data.len() < total {
            let read = stream.read(&mut buffer).await.unwrap();
            if read == 0 {
                break;
            }
            data.extend_from_slice(&buffer[..read]);
        }
        break;
    }
    String::from_utf8_lossy(&data).to_string()
}

async fn assert_no_connection(listener: TcpListener) {
    assert!(
        tokio::time::timeout(Duration::from_millis(150), listener.accept())
            .await
            .is_err(),
        "blocked target unexpectedly received a connection"
    );
}

fn policy_allow(hosts: &[&str]) -> UrlPolicy {
    hosts.iter().fold(UrlPolicy::public_only(), |policy, host| {
        policy.allow_host(*host)
    })
}

#[tokio::test]
async fn blocks_private_loopback_link_local_and_ipv6_mapped_answers() {
    let cases = [
        ("private.test", v4(10, 0, 0, 1)),
        ("loopback.test", v4(127, 0, 0, 1)),
        ("link-local.test", v4(169, 254, 169, 254)),
        ("cgnat.test", v4(100, 64, 0, 1)),
        ("mapped.test", v6([0, 0, 0, 0, 0, 0xffff, 0x7f00, 0x0001])),
        ("loopback-v6.test", v6([0, 0, 0, 0, 0, 0, 0, 1])),
        ("unique-local-v6.test", v6([0xfc00, 0, 0, 0, 0, 0, 0, 1])),
    ];
    for (host, address) in cases {
        let resolver = Arc::new(TestResolver::new().with_answer(host, vec![vec![address]]));
        let client = HttpClient::builder()
            .base_url(format!("http://{host}/"))
            .unwrap()
            .url_policy(UrlPolicy::public_only())
            .dns_resolver(resolver.clone())
            .build()
            .unwrap();
        let error = client.get("/").send().await.unwrap_err();
        assert!(
            matches!(error, HttpClientError::BlockedUrl),
            "{host} produced {error:?}"
        );
        assert_eq!(resolver.calls(), vec![host.to_owned()], "{host}");
    }
}

#[tokio::test]
async fn rejects_a_resolution_with_mixed_public_and_private_answers() {
    let resolver = Arc::new(TestResolver::new().with_answer(
        "mixed.test",
        vec![vec![v4(203, 0, 113, 10), v4(127, 0, 0, 1)]],
    ));
    let client = HttpClient::builder()
        .base_url("http://mixed.test/")
        .unwrap()
        .url_policy(UrlPolicy::public_only())
        .dns_resolver(resolver.clone())
        .build()
        .unwrap();
    let error = client.get("/").send().await.unwrap_err();
    assert!(matches!(error, HttpClientError::BlockedUrl));
    assert_eq!(resolver.calls(), vec!["mixed.test".to_owned()]);
}

#[tokio::test]
async fn allowed_host_connects_through_the_injected_resolver_and_keeps_host() {
    let (address, server) = serve(vec![Response::ok("allowed")]).await;
    let resolver =
        Arc::new(TestResolver::new().with_answer("allowed.test", vec![vec![v4(127, 0, 0, 1)]]));
    let client = HttpClient::builder()
        .base_url(format!("http://allowed.test:{}/", address.port()))
        .unwrap()
        .url_policy(UrlPolicy::public_only().allow_host("ALLOWED.TEST"))
        .dns_resolver(resolver)
        .build()
        .unwrap();
    let response = client.get("/").send().await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.bytes(), b"allowed");
    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 1);
    let request = requests[0].to_ascii_lowercase();
    assert!(request.contains(&format!("host: allowed.test:{}", address.port())));
}

#[tokio::test]
async fn allow_host_exception_is_scoped_to_the_named_host() {
    let resolver =
        Arc::new(TestResolver::new().with_answer("other.test", vec![vec![v4(127, 0, 0, 1)]]));
    let client = HttpClient::builder()
        .base_url("http://other.test/")
        .unwrap()
        .url_policy(UrlPolicy::public_only().allow_host("allowed.test"))
        .dns_resolver(resolver.clone())
        .build()
        .unwrap();
    let error = client.get("/").send().await.unwrap_err();
    assert!(matches!(error, HttpClientError::BlockedUrl));
    assert_eq!(resolver.calls(), vec!["other.test".to_owned()]);
}

#[tokio::test]
async fn allow_private_permits_loopback_answers() {
    let (address, server) = serve(vec![Response::ok("private")]).await;
    let resolver =
        Arc::new(TestResolver::new().with_answer("private.test", vec![vec![v4(127, 0, 0, 1)]]));
    let client = HttpClient::builder()
        .base_url(format!("http://private.test:{}/", address.port()))
        .unwrap()
        .url_policy(UrlPolicy::public_only().allow_private())
        .dns_resolver(resolver)
        .build()
        .unwrap();
    let response = client.get("/").send().await.unwrap();
    assert_eq!(response.bytes(), b"private");
    assert_eq!(server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn rejects_dns_rebinding_when_the_connection_answer_becomes_private() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let resolver = Arc::new(TestResolver::new().with_answer(
        "rebind.test",
        vec![vec![v4(203, 0, 113, 10)], vec![v4(127, 0, 0, 1)]],
    ));
    let client = HttpClient::builder()
        .base_url(format!("http://rebind.test:{port}/"))
        .unwrap()
        .url_policy(UrlPolicy::public_only())
        .dns_resolver(resolver.clone())
        .build()
        .unwrap();
    let error = client.get("/").send().await.unwrap_err();
    assert!(
        matches!(error, HttpClientError::BlockedUrl),
        "rebinding produced {error:?}"
    );
    assert!(
        resolver.calls().len() >= 2,
        "validation and connection should both resolve"
    );
    assert_no_connection(listener).await;
}

#[tokio::test]
async fn rejects_redirect_target_rebinding() {
    let forbidden = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let forbidden_port = forbidden.local_addr().unwrap().port();
    let (source_address, source) = serve(vec![Response::redirect(
        302,
        format!("http://rebind-target.test:{forbidden_port}/secret"),
    )])
    .await;
    let resolver = Arc::new(
        TestResolver::new()
            .with_answer("source.test", vec![vec![v4(127, 0, 0, 1)]])
            .with_answer(
                "rebind-target.test",
                vec![vec![v4(203, 0, 113, 10)], vec![v4(127, 0, 0, 1)]],
            ),
    );
    let client = HttpClient::builder()
        .base_url(format!("http://source.test:{}/", source_address.port()))
        .unwrap()
        .url_policy(policy_allow(&["source.test"]))
        .dns_resolver(resolver.clone())
        .build()
        .unwrap();
    let error = client.get("/start").send().await.unwrap_err();
    assert!(
        matches!(error, HttpClientError::BlockedUrl),
        "redirect rebinding produced {error:?}"
    );
    assert!(resolver.call_count("rebind-target.test") >= 2);
    assert_no_connection(forbidden).await;
    assert_eq!(source.await.unwrap().len(), 1);
}

#[tokio::test]
async fn redirect_to_a_loopback_ip_is_blocked_before_connecting() {
    let forbidden = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let forbidden_port = forbidden.local_addr().unwrap().port();
    let (source_address, source) = serve(vec![Response::redirect(
        302,
        format!("http://127.0.0.1:{forbidden_port}/secret"),
    )])
    .await;
    let resolver =
        Arc::new(TestResolver::new().with_answer("source.test", vec![vec![v4(127, 0, 0, 1)]]));
    let client = HttpClient::builder()
        .base_url(format!("http://source.test:{}/", source_address.port()))
        .unwrap()
        .url_policy(policy_allow(&["source.test"]))
        .dns_resolver(resolver)
        .build()
        .unwrap();
    let error = client.get("/start").send().await.unwrap_err();
    assert!(matches!(error, HttpClientError::BlockedUrl));
    assert_no_connection(forbidden).await;
    assert_eq!(source.await.unwrap().len(), 1);
}

#[tokio::test]
async fn redirect_to_a_private_resolved_host_is_blocked() {
    let forbidden = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let forbidden_port = forbidden.local_addr().unwrap().port();
    let (source_address, source) = serve(vec![Response::redirect(
        302,
        format!("http://private-target.test:{forbidden_port}/secret"),
    )])
    .await;
    let resolver = Arc::new(
        TestResolver::new()
            .with_answer("source.test", vec![vec![v4(127, 0, 0, 1)]])
            .with_answer("private-target.test", vec![vec![v4(127, 0, 0, 1)]]),
    );
    let client = HttpClient::builder()
        .base_url(format!("http://source.test:{}/", source_address.port()))
        .unwrap()
        .url_policy(policy_allow(&["source.test"]))
        .dns_resolver(resolver.clone())
        .build()
        .unwrap();
    let error = client.get("/start").send().await.unwrap_err();
    assert!(matches!(error, HttpClientError::BlockedUrl));
    assert_eq!(resolver.call_count("private-target.test"), 1);
    assert_no_connection(forbidden).await;
    assert_eq!(source.await.unwrap().len(), 1);
}

#[tokio::test]
async fn redirect_to_an_allowed_host_is_followed_and_revalidated() {
    let (target_address, target) = serve(vec![Response::ok("final")]).await;
    let (source_address, source) = serve(vec![Response::redirect(
        302,
        format!("http://target.test:{}/final", target_address.port()),
    )])
    .await;
    let resolver = Arc::new(
        TestResolver::new()
            .with_answer("source.test", vec![vec![v4(127, 0, 0, 1)]])
            .with_answer("target.test", vec![vec![v4(127, 0, 0, 1)]]),
    );
    let client = HttpClient::builder()
        .base_url(format!("http://source.test:{}/", source_address.port()))
        .unwrap()
        .url_policy(policy_allow(&["source.test", "target.test"]))
        .dns_resolver(resolver.clone())
        .build()
        .unwrap();
    let response = client.get("/start").send().await.unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.bytes(), b"final");
    let source_requests = source.await.unwrap();
    assert_eq!(source_requests.len(), 1);
    let target_requests = target.await.unwrap();
    assert_eq!(target_requests.len(), 1);
    assert!(
        target_requests[0]
            .to_ascii_lowercase()
            .contains(&format!("host: target.test:{}", target_address.port()))
    );
    assert_eq!(
        resolver.call_count("target.test"),
        1,
        "the allow-listed target is resolved by the connection-time pinning hook"
    );
}

#[tokio::test]
async fn cross_origin_redirect_strips_authorization_and_cookie_headers() {
    let (target_address, target) = serve(vec![Response::ok("done")]).await;
    let (source_address, source) = serve(vec![Response::redirect(
        302,
        format!("http://target.test:{}/final", target_address.port()),
    )])
    .await;
    let resolver = Arc::new(
        TestResolver::new()
            .with_answer("source.test", vec![vec![v4(127, 0, 0, 1)]])
            .with_answer("target.test", vec![vec![v4(127, 0, 0, 1)]]),
    );
    let client = HttpClient::builder()
        .base_url(format!("http://source.test:{}/", source_address.port()))
        .unwrap()
        .url_policy(policy_allow(&["source.test", "target.test"]))
        .dns_resolver(resolver)
        .default_header("authorization", "Bearer default-token")
        .unwrap()
        .build()
        .unwrap();
    let response = client
        .get("/start")
        .header("cookie", "session=abc")
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let source_requests = source.await.unwrap();
    let source_request = source_requests[0].to_ascii_lowercase();
    assert!(source_request.contains("authorization: bearer default-token"));
    assert!(source_request.contains("cookie: session=abc"));
    let target_requests = target.await.unwrap();
    let target_request = target_requests[0].to_ascii_lowercase();
    assert!(!target_request.contains("authorization:"));
    assert!(!target_request.contains("cookie:"));
}

#[tokio::test]
async fn same_origin_redirect_keeps_authorization_and_cookie_headers() {
    let (address, server) =
        serve(vec![Response::redirect(302, "/same"), Response::ok("done")]).await;
    let resolver =
        Arc::new(TestResolver::new().with_answer("same.test", vec![vec![v4(127, 0, 0, 1)]]));
    let client = HttpClient::builder()
        .base_url(format!("http://same.test:{}/", address.port()))
        .unwrap()
        .url_policy(policy_allow(&["same.test"]))
        .dns_resolver(resolver)
        .build()
        .unwrap();
    let response = client
        .get("/start")
        .bearer_auth("token-123")
        .unwrap()
        .header("cookie", "session=abc")
        .unwrap()
        .send()
        .await
        .unwrap();
    assert_eq!(response.bytes(), b"done");
    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests {
        let request = request.to_ascii_lowercase();
        assert!(request.contains("authorization: bearer token-123"));
        assert!(request.contains("cookie: session=abc"));
    }
}

#[tokio::test]
async fn enforces_the_redirect_limit() {
    let (address, server) = serve(vec![
        Response::redirect(302, "/next"),
        Response::redirect(302, "/next"),
        Response::redirect(302, "/next"),
    ])
    .await;
    let resolver =
        Arc::new(TestResolver::new().with_answer("limit.test", vec![vec![v4(127, 0, 0, 1)]]));
    let client = HttpClient::builder()
        .base_url(format!("http://limit.test:{}/", address.port()))
        .unwrap()
        .url_policy(policy_allow(&["limit.test"]))
        .dns_resolver(resolver)
        .max_redirects(2)
        .build()
        .unwrap();
    let error = client.get("/start").send().await.unwrap_err();
    assert!(
        matches!(error, HttpClientError::BlockedUrl),
        "unexpected redirect-limit error: {error:?}"
    );
    assert_eq!(server.await.unwrap().len(), 3);
}

#[tokio::test]
async fn redirect_to_a_disallowed_scheme_is_blocked() {
    let (address, server) = serve(vec![Response::redirect(302, "ftp://example.test/file")]).await;
    let resolver =
        Arc::new(TestResolver::new().with_answer("scheme.test", vec![vec![v4(127, 0, 0, 1)]]));
    let client = HttpClient::builder()
        .base_url(format!("http://scheme.test:{}/", address.port()))
        .unwrap()
        .url_policy(policy_allow(&["scheme.test"]))
        .dns_resolver(resolver)
        .build()
        .unwrap();
    let error = client.get("/start").send().await.unwrap_err();
    assert!(matches!(error, HttpClientError::BlockedUrl));
    assert_eq!(server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn without_a_policy_reqwest_still_follows_redirects() {
    let (target_address, target) = serve(vec![Response::ok("final")]).await;
    let (source_address, source) = serve(vec![Response::redirect(
        302,
        format!("http://127.0.0.1:{}/final", target_address.port()),
    )])
    .await;
    let client = HttpClient::builder()
        .base_url(format!("http://127.0.0.1:{}/", source_address.port()))
        .unwrap()
        .build()
        .unwrap();
    let response = client.get("/start").send().await.unwrap();
    assert_eq!(response.bytes(), b"final");
    assert_eq!(source.await.unwrap().len(), 1);
    assert_eq!(target.await.unwrap().len(), 1);
}

#[tokio::test]
async fn injected_resolver_is_used_without_a_policy() {
    let (address, server) = serve(vec![Response::ok("resolved")]).await;
    let resolver =
        Arc::new(TestResolver::new().with_answer("no-policy.test", vec![vec![v4(127, 0, 0, 1)]]));
    let client = HttpClient::builder()
        .base_url(format!("http://no-policy.test:{}/", address.port()))
        .unwrap()
        .dns_resolver(resolver.clone())
        .build()
        .unwrap();
    let response = client.get("/").send().await.unwrap();
    assert_eq!(response.bytes(), b"resolved");
    assert_eq!(resolver.call_count("no-policy.test"), 1);
    assert_eq!(server.await.unwrap().len(), 1);
}
