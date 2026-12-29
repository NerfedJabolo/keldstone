use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

use generated_client_runtime::manifest_client::*;

async fn start_server(responses: Vec<(u16, &'static str)>) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_request(&mut stream).await;
            requests.push(request);
            let reason = match status {
                200 => "OK",
                201 => "Created",
                204 => "No Content",
                400 => "Bad Request",
                404 => "Not Found",
                409 => "Conflict",
                500 => "Internal Server Error",
                _ => "Status",
            };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        }
        requests
    });
    (format!("http://{address}"), handle)
}

async fn read_request(stream: &mut TcpStream) -> String {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let read = stream.read(&mut buffer).await.unwrap();
        if read == 0 {
            break;
        }
        request.extend_from_slice(&buffer[..read]);
        if let Some(header_end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&request).into_owned()
}

fn header<'a>(request: &'a str, name: &str) -> Option<&'a str> {
    request
        .lines()
        .skip(1)
        .take_while(|line| !line.is_empty())
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
}

fn body(request: &str) -> &str {
    request
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .unwrap_or("")
}

#[tokio::test]
async fn get_item_encodes_path_query_headers_and_base_url() {
    let item = r#"{"id":"item-1","name":"Widget","email":null,"priority":"high","labels":["a","b"],"metadata":{"source":"test"},"status":{"kind":"suspended"}}"#;
    let (base, server) = start_server(vec![(200, item)]).await;
    let client = Client::with_auth(format!("{base}/api"), bearer_auth("s3cret")).unwrap();
    let response = client
        .get_item(&GetItemInput {
            item_id: "a b/c".to_owned(),
            q: Some("x y&z".to_owned()),
            sort: Some(GetItemInputSort::Desc),
            tags: vec!["alpha beta".to_owned(), "gamma".to_owned()],
            x_labels: Some(vec!["one".to_owned(), "two".to_owned()]),
            x_trace: "trace value".to_owned(),
        })
        .await
        .unwrap();
    assert_eq!(response.id, "item-1");
    assert_eq!(response.name, "Widget");
    assert_eq!(response.email, None);
    assert_eq!(response.priority, GetItemResponsePriority::High);
    assert_eq!(response.labels, vec!["a", "b"]);
    assert_eq!(
        response.metadata.get("source").map(String::as_str),
        Some("test")
    );
    assert!(matches!(
        response.status,
        GetItemResponseStatus::Suspended(_)
    ));

    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].lines().next(),
        Some("GET /api/items/a%20b%2Fc?q=x+y%26z&sort=desc&tags=alpha+beta&tags=gamma HTTP/1.1")
    );
    assert_eq!(header(&requests[0], "authorization"), Some("Bearer s3cret"));
    assert_eq!(header(&requests[0], "x-trace"), Some("trace value"));
    assert_eq!(header(&requests[0], "x-labels"), Some("one, two"));
}

#[tokio::test]
async fn create_item_serializes_json_and_maps_declared_errors() {
    let created = r#"{"id":"item-2","name":"Gadget"}"#;
    let conflict = r#"{"type":"https://example.test/problems/item-conflict","title":"Item conflict","status":409}"#;
    let (base, server) = start_server(vec![(201, created), (409, conflict)]).await;
    let client = Client::new(format!("{base}/api")).unwrap();
    let input = CreateItemInput {
        draft: CreateItemBody {
            name: "Gadget".to_owned(),
            priority: CreateItemBodyPriority::High,
            labels: Some(vec!["new".to_owned()]),
            details: Some(CreateItemBodyDetails {
                note: Some("careful".to_owned()),
            }),
        },
    };
    let response = client.create_item(&input).await.unwrap();
    assert_eq!(response.id, "item-2");
    assert_eq!(response.name, "Gadget");

    let error = client.create_item(&input).await.unwrap_err();
    assert_eq!(error.status(), Some(409));
    match error {
        CreateItemError::Conflict(problem) => {
            assert_eq!(problem.status, 409);
            assert_eq!(problem.title, "Item conflict");
            assert_eq!(
                problem.type_uri,
                "https://example.test/problems/item-conflict"
            );
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].lines().next(), Some("POST /api/items HTTP/1.1"));
    assert_eq!(
        header(&requests[0], "content-type"),
        Some("application/json")
    );
    let sent: serde_json::Value = serde_json::from_str(body(&requests[0])).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({
            "name": "Gadget",
            "priority": "high",
            "labels": ["new"],
            "details": {"note": "careful"}
        })
    );
    assert_eq!(requests[1].lines().next(), Some("POST /api/items HTTP/1.1"));
}

#[tokio::test]
async fn delete_item_returns_unit_and_undeclared_errors_use_client_error() {
    let (base, server) = start_server(vec![(204, ""), (500, "oops")]).await;
    let client =
        Client::with_auth(format!("{base}/api"), api_key_auth("x-api-key", "key-123")).unwrap();
    client
        .delete_item(&DeleteItemInput {
            item_id: "it em".to_owned(),
        })
        .await
        .unwrap();
    let error = client
        .delete_item(&DeleteItemInput {
            item_id: "it em".to_owned(),
        })
        .await
        .unwrap_err();
    assert_eq!(error.status(), Some(500));
    match error {
        ClientError::Problem { status, problem } => {
            assert_eq!(status, 500);
            assert_eq!(problem.status, 500);
            assert_eq!(problem.title, "HTTP 500");
            assert_eq!(problem.type_uri, "about:blank");
        }
        other => panic!("unexpected error: {other:?}"),
    }

    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].lines().next(),
        Some("DELETE /api/items/it%20em HTTP/1.1")
    );
    assert_eq!(header(&requests[0], "x-api-key"), Some("key-123"));
}

#[test]
fn auth_debug_redacts_secret_values() {
    let auth = api_key_auth("x-api-key", "super-secret-token");
    let debug = format!("{auth:?}");
    assert!(debug.contains("x-api-key"));
    assert!(!debug.contains("super-secret-token"));
}
