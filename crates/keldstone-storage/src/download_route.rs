//! Raw HTTP handler for signed object downloads with basic Range support.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use keldstone::http::{HeaderValue, StatusCode, header};
use keldstone::{IntoResponse, ProblemDetails, RawCtx, RawHandler, Response, ResponseBody};
use keldstone_clock::{Clock, SystemClock};

use crate::Storage;
use crate::signed_upload::verify_download_at;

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
                Err(_) => return problem("object not found"),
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
                    return response;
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
            response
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
    ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request")
        .with_detail(detail)
        .into_response()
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
        let invalid = client
            .get("/download")
            .header("x-keldstone-download-token", &token)
            .header("range", "bytes=99-")
            .send()
            .await
            .expect("range error");
        assert_eq!(invalid.status(), 416);
        let expired = crate::signed_upload::sign_download(b"secret", "a.txt", 0, "text/plain");
        let response = client
            .get("/download")
            .header("x-keldstone-download-token", &expired)
            .send()
            .await
            .expect("download");
        assert_eq!(response.status(), 400);
        assert!(
            response
                .text()
                .expect("problem body")
                .contains("download token expired")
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
