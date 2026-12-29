#![cfg(feature = "static-files")]

use std::fs;
use std::path::PathBuf;

use keldstone::{App, StaticFiles};
use support::{TestServer, send};
use uuid::Uuid;

mod support;

struct TempTree {
    base: PathBuf,
}

impl TempTree {
    fn new() -> Self {
        let base = std::env::temp_dir().join(format!("keldstone-static-extras-{}", Uuid::new_v4()));
        fs::create_dir_all(base.join("public/listing")).unwrap();
        fs::write(base.join("public/index.html"), b"root-index").unwrap();
        fs::write(base.join("public/hello.txt"), b"hello world").unwrap();
        fs::write(base.join("public/listing/a&b.txt"), b"amp").unwrap();
        fs::write(base.join("public/listing/space name.txt"), b"space").unwrap();
        fs::write(base.join("secret.txt"), b"outside-secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            base.join("secret.txt"),
            base.join("public/listing/leak.txt"),
        )
        .unwrap();
        Self { base }
    }

    fn public(&self) -> PathBuf {
        self.base.join("public")
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn boundary(content_type: &str) -> String {
    content_type
        .split_once("boundary=")
        .expect("multipart boundary")
        .1
        .trim()
        .to_owned()
}

#[tokio::test]
async fn static_files_serve_multi_range_and_if_range() {
    let tree = TempTree::new();
    let mut app = App::new(());
    app.serve_static(
        "/plain",
        StaticFiles::new(tree.public())
            .unwrap()
            .directory_listing(true),
    )
    .unwrap();
    let server = TestServer::start(app).await;

    let response = send(
        server.addr,
        "GET",
        "/plain/hello.txt",
        &[("Range", "bytes=0-4, 6-10")],
        b"",
    )
    .await;
    assert_eq!(response.status, 206);
    let content_type = response.header("content-type").unwrap().to_owned();
    assert!(content_type.starts_with("multipart/byteranges; boundary="));
    let boundary = boundary(&content_type);
    let length = response.body.len().to_string();
    assert_eq!(response.header("content-length"), Some(length.as_str()));
    let body = response.text().unwrap();
    assert!(body.contains("--keldstone-") || body.contains(&format!("--{boundary}")));
    assert!(body.contains("Content-Type: text/plain"));
    assert!(body.contains("Content-Range: bytes 0-4/11"));
    assert!(body.contains("Content-Range: bytes 6-10/11"));
    assert!(body.contains("hello"));
    assert!(body.contains("world"));
    assert!(body.contains(&format!("--{boundary}--\r\n")));

    let response = send(
        server.addr,
        "HEAD",
        "/plain/hello.txt",
        &[("Range", "bytes=0-4, 6-10")],
        b"",
    )
    .await;
    assert_eq!(response.status, 206);
    assert!(
        response
            .header("content-type")
            .unwrap()
            .starts_with("multipart/byteranges; boundary=")
    );
    assert!(response.header("content-length").is_some());
    assert!(response.body.is_empty());

    let response = send(server.addr, "GET", "/plain/hello.txt", &[], b"").await;
    let etag = response.header("etag").unwrap().to_owned();
    let last_modified = response.header("last-modified").unwrap().to_owned();

    let response = send(
        server.addr,
        "GET",
        "/plain/hello.txt",
        &[("Range", "bytes=0-4"), ("If-Range", &etag)],
        b"",
    )
    .await;
    assert_eq!(response.status, 206);
    assert_eq!(response.body, b"hello");

    let response = send(
        server.addr,
        "GET",
        "/plain/hello.txt",
        &[("Range", "bytes=0-4"), ("If-Range", "\"mismatch\"")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hello world");

    let response = send(
        server.addr,
        "GET",
        "/plain/hello.txt",
        &[("Range", "bytes=0-4"), ("If-Range", &last_modified)],
        b"",
    )
    .await;
    assert_eq!(response.status, 206);
    assert_eq!(response.body, b"hello");

    let response = send(
        server.addr,
        "GET",
        "/plain/hello.txt",
        &[("Range", "bytes=0-4, 99-100")],
        b"",
    )
    .await;
    assert_eq!(response.status, 206);
    assert_eq!(response.header("content-range"), Some("bytes 0-4/11"));
    assert_eq!(response.body, b"hello");

    let response = send(
        server.addr,
        "GET",
        "/plain/hello.txt",
        &[("Range", "bytes=abc-def")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hello world");

    let too_many = format!(
        "bytes={}",
        (0..17).map(|_| "0-0").collect::<Vec<_>>().join(", ")
    );
    let response = send(
        server.addr,
        "GET",
        "/plain/hello.txt",
        &[("Range", &too_many)],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"hello world");

    server.stop().await;
}

#[tokio::test]
async fn static_files_list_directories_safely_and_require_trailing_slashes() {
    let tree = TempTree::new();
    let mut app = App::new(());
    app.serve_static(
        "/plain",
        StaticFiles::new(tree.public())
            .unwrap()
            .directory_listing(true),
    )
    .unwrap();
    app.serve_static("/nolist", StaticFiles::new(tree.public()).unwrap())
        .unwrap();
    let server = TestServer::start(app).await;

    let response = send(server.addr, "GET", "/plain/listing?x=1", &[], b"").await;
    assert_eq!(response.status, 308);
    assert_eq!(response.header("location"), Some("/plain/listing/?x=1"));

    let response = send(server.addr, "GET", "/plain/listing/", &[], b"").await;
    assert_eq!(response.status, 200);
    assert_eq!(
        response.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    let body = response.text().unwrap();
    assert!(body.contains("Index of /listing/"));
    assert!(body.contains("a%26b.txt"));
    assert!(body.contains("a&amp;b.txt"));
    assert!(body.contains("space%20name.txt"));
    assert!(body.contains("space name.txt"));
    assert!(!body.contains("leak.txt"));
    assert!(!body.contains("outside-secret"));

    let response = send(server.addr, "HEAD", "/plain/listing/", &[], b"").await;
    assert_eq!(response.status, 200);
    assert!(response.body.is_empty());
    assert!(response.header("content-length").is_some());

    let response = send(server.addr, "GET", "/nolist/listing/", &[], b"").await;
    assert_eq!(response.status, 404);
    server.stop().await;
}
