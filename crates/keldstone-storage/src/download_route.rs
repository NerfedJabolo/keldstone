//! Raw HTTP handler for signed object downloads with basic Range support.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use keldstone::http::{HeaderName, HeaderValue, StatusCode, header};
use keldstone::{IntoResponse, ProblemDetails, RawCtx, RawHandler, Response, ResponseBody};
use keldstone_clock::{Clock, SystemClock};

use crate::Storage;
use crate::signed_upload::verify_download_at;

const X_CONTENT_TYPE_OPTIONS: HeaderName = HeaderName::from_static("x-content-type-options");
const DOWNLOAD_CACHE_CONTROL: &str = "private, no-store";

/// Raw handler that verifies `x-keldstone-download-token` and serves the object.
pub struct SignedDownloadHandler {
    storage: Storage,
    secret: Vec<u8>,
    clock: Arc<dyn Clock>,
}

impl SignedDownloadHandler {
    /// Create a handler for an app-owned download route.
    pub fn new(storage: Storage, secret: impl Into<Vec<u8>>) -> Self {
        Self {
            storage,
            secret: secret.into(),
            clock: Arc::new(SystemClock::new()),
        }
    }

    /// Use an injected clock for token-expiry checks.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }
}

impl<S: Send + Sync + 'static> RawHandler<S> for SignedDownloadHandler {
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Self::Response> + Send + 'static>>;

    fn call(&self, ctx: RawCtx<S>) -> Self::Future {
        let storage = self.storage.clone();
        let secret = self.secret.clone();
        let clock = Arc::clone(&self.clock);
        Box::pin(async move {
            let token = match ctx
                .request
                .headers
                .get("x-keldstone-download-token")
                .and_then(|value| value.to_str().ok())
            {
                Some(token) => token,
                None => return problem("missing download token"),
            };
            let (key, _expires, content_type) =
                match verify_download_at(&secret, token, clock.now_unix()) {
                    Ok(value) => value,
                    Err(error) => return problem(&error.to_string()),
                };
            let bytes = match storage.get(&key).await {
                Ok(bytes) => bytes,
                Err(_) => return not_found("object not found"),
            };
            let range = ctx
                .request
                .headers
                .get(header::RANGE)
                .and_then(|value| value.to_str().ok())
                .map(|value| parse_range(value, bytes.len()));
            let (status, body, content_range) = match range {
                Some(Ok((start, end))) => (
                    StatusCode::PARTIAL_CONTENT,
                    bytes.slice(start..=end),
                    Some(format!("bytes {start}-{end}/{}", bytes.len())),
                ),
                Some(Err(())) => {
                    let mut response = ProblemDetails::new(
                        StatusCode::RANGE_NOT_SATISFIABLE,
                        "Range Not Satisfiable",
                    )
                    .into_response();
                    response.headers_mut().insert(
                        header::CONTENT_RANGE,
                        HeaderValue::from_str(&format!("bytes */{}", bytes.len()))
                            .unwrap_or_else(|_| HeaderValue::from_static("bytes */0")),
                    );
                    response
                        .headers_mut()
                        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
                    return with_security_headers(response);
                }
                None => (StatusCode::OK, bytes.clone(), None),
            };
            let mut response = Response::new(status, ResponseBody::full(body));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(&content_type)
                    .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
            );
            response
                .headers_mut()
                .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            if let Some(content_range) = content_range
                && let Ok(value) = HeaderValue::from_str(&content_range)
            {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            // The token's content type is application-controlled and may be
            // active HTML. Never let a browser render a signed object inline,
            // even with nosniff set.
            response.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment"),
            );
            with_security_headers(response)
        })
    }
}

fn parse_range(value: &str, len: usize) -> Result<(usize, usize), ()> {
    if len == 0 {
        return Err(());
    }
    let value = value.strip_prefix("bytes=").ok_or(())?;
    if value.contains(',') {
        return Err(());
    }
    let (start, end) = value.split_once('-').ok_or(())?;
    if start.is_empty() {
        let suffix: usize = end.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = len.saturating_sub(suffix);
        return Ok((start, len - 1));
    }
    let start: usize = start.parse().map_err(|_| ())?;
    if start >= len {
        return Err(());
    }
    let end = if end.is_empty() {
        len - 1
    } else {
        end.parse::<usize>().map_err(|_| ())?.min(len - 1)
    };
    if end < start {
        return Err(());
    }
    Ok((start, end))
}

fn problem(detail: &str) -> Response {
    with_security_headers(
        ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request")
            .with_detail(detail)
            .into_response(),
    )
}

fn not_found(detail: &str) -> Response {
    with_security_headers(
        ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found")
            .with_detail(detail)
            .into_response(),
    )
}

fn with_security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(DOWNLOAD_CACHE_CONTROL),
    );
    response
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;
    use std::time::{SystemTime, UNIX_EPOCH};

    use keldstone::App;
    use keldstone::testing::TestClient;
    use keldstone_clock::{Clock, ManualClock};

    use super::*;

    #[tokio::test]
    async fn signed_download_serves_content_and_single_range() {
        let storage = Storage::memory();
        storage.put("a.txt", "hello").await.expect("put");
        let mut app = App::new(());
        app.get("/download")
            .handle_raw(SignedDownloadHandler::new(storage, b"secret".to_vec()))
            .expect("route");
        let client = TestClient::new(app);
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            + 60;
        let token = crate::signed_upload::sign_download(b"secret", "a.txt", expires, "text/plain");
        let full = client
            .get("/download")
            .header("x-keldstone-download-token", &token)
            .send()
            .await
            .expect("download");
        assert_eq!(full.status(), 200);
        assert_eq!(full.text().expect("text"), "hello");
        assert_eq!(
            full.header("content-type").and_then(|v| v.to_str().ok()),
            Some("text/plain")
        );
        assert_eq!(
            full.header("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            full.header("content-disposition")
                .and_then(|v| v.to_str().ok()),
            Some("attachment")
        );
        assert_eq!(
            full.header("cache-control").and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
        let partial = client
            .get("/download")
            .header("x-keldstone-download-token", &token)
            .header("range", "bytes=1-3")
            .send()
            .await
            .expect("range");
        assert_eq!(partial.status(), 206);
        assert_eq!(partial.text().expect("text"), "ell");
        assert_eq!(
            partial
                .header("content-range")
                .and_then(|v| v.to_str().ok()),
            Some("bytes 1-3/5")
        );
        assert_eq!(
            partial
                .header("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        let invalid = client
            .get("/download")
            .header("x-keldstone-download-token", &token)
            .header("range", "bytes=99-")
            .send()
            .await
            .expect("range error");
        assert_eq!(invalid.status(), 416);
        assert_eq!(
            invalid
                .header("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            invalid
                .header("accept-ranges")
                .and_then(|v| v.to_str().ok()),
            Some("bytes")
        );
        let expired = crate::signed_upload::sign_download(b"secret", "a.txt", 0, "text/plain");
        let response = client
            .get("/download")
            .header("x-keldstone-download-token", &expired)
            .send()
            .await
            .expect("download");
        assert_eq!(response.status(), 400);
        assert_eq!(
            response
                .header("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert!(
            response
                .text()
                .expect("problem body")
                .contains("download token expired")
        );
    }

    #[tokio::test]
    async fn signed_download_serves_html_as_an_attachment_and_404s_missing_objects() {
        let storage = Storage::memory();
        storage
            .put("evil.html", "<script>alert(1)</script>")
            .await
            .expect("put");
        let mut app = App::new(());
        app.get("/download")
            .handle_raw(SignedDownloadHandler::new(
                storage.clone(),
                b"secret".to_vec(),
            ))
            .expect("route");
        let client = TestClient::new(app);
        let expires = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            + 60;
        let token =
            crate::signed_upload::sign_download(b"secret", "evil.html", expires, "text/html");

        let head = client
            .head("/download")
            .header("x-keldstone-download-token", &token)
            .send()
            .await
            .expect("head");
        assert_eq!(head.status(), 200);
        assert_eq!(
            head.header("content-type").and_then(|v| v.to_str().ok()),
            Some("text/html")
        );
        assert_eq!(
            head.header("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            head.header("content-disposition")
                .and_then(|v| v.to_str().ok()),
            Some("attachment")
        );
        assert_eq!(
            head.header("cache-control").and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );

        let missing_token = client.get("/download").send().await.expect("missing token");
        assert_eq!(missing_token.status(), 400);
        assert_eq!(
            missing_token
                .header("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );

        let missing_object =
            crate::signed_upload::sign_download(b"secret", "missing.txt", expires, "text/plain");
        let missing = client
            .get("/download")
            .header("x-keldstone-download-token", &missing_object)
            .send()
            .await
            .expect("missing object");
        assert_eq!(missing.status(), 404);
        assert_eq!(
            missing
                .header("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            missing
                .header("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store")
        );
    }

    #[tokio::test]
    async fn signed_download_handler_uses_the_injected_clock() {
        let storage = Storage::memory();
        storage.put("a.txt", "hello").await.expect("put");
        let manual = Arc::new(ManualClock::new(UNIX_EPOCH + Duration::from_secs(99)));
        let clock: Arc<dyn Clock> = manual.clone();
        let mut app = App::new(());
        app.get("/download")
            .handle_raw(
                SignedDownloadHandler::new(storage.clone(), b"secret".to_vec()).with_clock(clock),
            )
            .expect("route");
        let client = TestClient::new(app);
        let token = crate::signed_upload::sign_download(b"secret", "a.txt", 100, "text/plain");
        let response = client
            .get("/download")
            .header("x-keldstone-download-token", &token)
            .send()
            .await
            .expect("download");
        assert_eq!(response.status(), 200);
        manual.advance(Duration::from_secs(2));
        let response = client
            .get("/download")
            .header("x-keldstone-download-token", &token)
            .send()
            .await
            .expect("expired download");
        assert_eq!(response.status(), 400);
    }
}
