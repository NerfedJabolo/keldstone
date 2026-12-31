#![cfg(feature = "static-files")]

use std::fs;
use std::path::PathBuf;

use keldstone::{App, CompressionConfig, StaticFiles};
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
        fs::write(base.join("public/app.txt"), b"plain").unwrap();
        fs::write(base.join("public/app.txt.gz"), b"gzip").unwrap();
        fs::write(base.join("public/app.txt.br"), b"brotli").unwrap();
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
async fn static_files_ignore_ranges_for_precompressed_variants() {
    let tree = TempTree::new();
    let mut app = App::new(());
    app.serve_static("/plain", StaticFiles::new(tree.public()).unwrap())
        .unwrap();
    let server = TestServer::start(app).await;

    for range in ["bytes=0-1", "bytes=0-1, 2-3"] {
        let response = send(
            server.addr,
            "GET",
            "/plain/app.txt",
            &[("Accept-Encoding", "gzip"), ("Range", range)],
            b"",
        )
        .await;
        assert_eq!(response.status, 200, "range {range} must be ignored");
        assert_eq!(response.header("content-encoding"), Some("gzip"));
        assert_eq!(response.header("vary"), Some("Accept-Encoding"));
        assert_eq!(response.header("content-range"), None);
        assert_eq!(response.header("content-length"), Some("4"));
        assert_eq!(response.body, b"gzip");
        assert!(
            !response
                .header("content-type")
                .is_some_and(|value| value.starts_with("multipart/byteranges"))
        );
    }

    let response = send(
        server.addr,
        "HEAD",
        "/plain/app.txt",
        &[("Accept-Encoding", "br"), ("Range", "bytes=0-1")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-encoding"), Some("br"));
    assert_eq!(response.header("content-length"), Some("6"));
    assert!(response.body.is_empty());

    let response = send(
        server.addr,
        "GET",
        "/plain/app.txt",
        &[("Accept-Encoding", "gzip")],
        b"",
    )
    .await;
    assert_eq!(response.status, 200);
    assert_eq!(response.header("content-encoding"), Some("gzip"));
    assert_eq!(response.body, b"gzip");

    let response = send(
        server.addr,
        "GET",
        "/plain/hello.txt",
        &[("Accept-Encoding", "gzip"), ("Range", "bytes=0-4, 6-10")],
        b"",
    )
    .await;
    assert_eq!(response.status, 206);
    assert_eq!(response.header("content-encoding"), None);
    let content_type = response.header("content-type").unwrap().to_owned();
    assert!(content_type.starts_with("multipart/byteranges; boundary="));
    let body = response.text().unwrap();
    assert!(body.contains("Content-Range: bytes 0-4/11"));
    assert!(body.contains("Content-Range: bytes 6-10/11"));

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
    let get_content_length = response
        .header("content-length")
        .expect("GET listing length")
        .to_owned();
    let get_content_type = response
        .header("content-type")
        .expect("GET listing type")
        .to_owned();
    let get_cache_control = response
        .header("cache-control")
        .expect("GET listing cache control")
        .to_owned();

    let response = send(server.addr, "HEAD", "/plain/listing/", &[], b"").await;
    assert_eq!(response.status, 200);
    assert!(response.body.is_empty());
    assert_eq!(
        response.header("content-length"),
        Some(get_content_length.as_str())
    );
    assert_eq!(
        response.header("content-type"),
        Some(get_content_type.as_str())
    );
    assert_eq!(
        response.header("cache-control"),
        Some(get_cache_control.as_str())
    );
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));

    let response = send(server.addr, "GET", "/nolist/listing/", &[], b"").await;
    assert_eq!(response.status, 404);
    server.stop().await;
}

#[tokio::test]
async fn compressed_directory_listing_head_matches_get_representation_headers() {
    let tree = TempTree::new();
    let listing = tree.public().join("compressible");
    fs::create_dir_all(&listing).unwrap();
    for index in 0..128 {
        fs::write(listing.join(format!("entry-{index:03}.txt")), b"x").unwrap();
    }
    let mut app = App::new(()).with_compression(CompressionConfig::new().min_size(0));
    app.serve_static(
        "/plain",
        StaticFiles::new(tree.public())
            .unwrap()
            .directory_listing(true),
    )
    .unwrap();
    let server = TestServer::start(app).await;

    let headers = [("Accept-Encoding", "gzip")];
    let get = send(server.addr, "GET", "/plain/compressible/", &headers, b"").await;
    assert_eq!(get.status, 200);
    assert_eq!(get.header("content-encoding"), Some("gzip"));
    assert_eq!(get.header("vary"), Some("Accept-Encoding"));
    assert_eq!(get.header("content-type"), Some("text/html; charset=utf-8"));
    let content_length = get
        .header("content-length")
        .expect("GET listing length")
        .to_owned();

    let head = send(server.addr, "HEAD", "/plain/compressible/", &headers, b"").await;
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert_eq!(head.header("content-length"), Some(content_length.as_str()));
    assert_eq!(head.header("content-encoding"), Some("gzip"));
    assert_eq!(head.header("vary"), Some("Accept-Encoding"));
    assert_eq!(
        head.header("content-type"),
        Some("text/html; charset=utf-8")
    );

    server.stop().await;
}
