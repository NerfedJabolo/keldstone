//! Streaming static-file serving for HTTP/1.1 and HTTP/2.
//!
//! Enable the `static-files` feature. `StaticFiles` is a raw route handler; use
//! [`App::serve_static`](crate::App::serve_static) or
//! [`Group::serve_static`](crate::Group::serve_static) to register its exact and
//! catch-all routes.

use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures_util::stream;
use http::header::{self, HeaderName, HeaderValue};
use http::{HeaderMap, Method, StatusCode};
use rustify_http::{Response, ResponseBody, ResponseStream};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

use crate::{ProblemDetails, RawCtx, RawHandler};

const STREAM_CHUNK: usize = 64 * 1024;
const DEFAULT_CACHE_CONTROL: &str = "public, max-age=0, must-revalidate";
const X_CONTENT_TYPE_OPTIONS: HeaderName = HeaderName::from_static("x-content-type-options");

/// A static-file service configuration error.
#[derive(Debug)]
pub struct StaticFileError {
    message: String,
}

impl StaticFileError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl std::fmt::Display for StaticFileError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for StaticFileError {}

/// Configuration for a streaming static-file handler.
#[derive(Clone, Debug)]
pub struct StaticFiles {
    root: PathBuf,
    index_files: Vec<String>,
    path_parameter: String,
    spa_fallback: bool,
    precompressed: bool,
    cache_control: String,
}

impl StaticFiles {
    /// Create a static-file handler rooted at an existing directory.
    ///
    /// The root is canonicalized at construction. Path handlers are configured
    /// with a catch-all parameter named `path` by default.
    pub fn new(root: impl AsRef<Path>) -> Result<Self, StaticFileError> {
        let root = std::fs::canonicalize(root.as_ref())
            .map_err(|error| StaticFileError::new(format!("invalid static root: {error}")))?;
        let metadata = std::fs::metadata(&root)
            .map_err(|error| StaticFileError::new(format!("invalid static root: {error}")))?;
        if !metadata.is_dir() {
            return Err(StaticFileError::new(format!(
                "static root `{}` is not a directory",
                root.display()
            )));
        }
        Ok(Self {
            root,
            index_files: vec!["index.html".to_owned()],
            path_parameter: "path".to_owned(),
            spa_fallback: false,
            precompressed: true,
            cache_control: DEFAULT_CACHE_CONTROL.to_owned(),
        })
    }

    /// Replace the index-file candidate list with one filename.
    pub fn index(mut self, file: impl Into<String>) -> Self {
        self.index_files = vec![file.into()];
        self
    }

    /// Append one index-file candidate.
    pub fn add_index(mut self, file: impl Into<String>) -> Self {
        self.index_files.push(file.into());
        self
    }

    /// Change the catch-all route parameter used for the relative path.
    pub fn path_parameter(mut self, name: impl Into<String>) -> Self {
        self.path_parameter = name.into();
        self
    }

    /// Serve the root index for missing paths (single-page-app fallback).
    pub fn spa_fallback(mut self, enabled: bool) -> Self {
        self.spa_fallback = enabled;
        self
    }

    /// Enable or disable `.br`/`.gz` sibling precompressed variants.
    pub fn precompressed(mut self, enabled: bool) -> Self {
        self.precompressed = enabled;
        self
    }

    /// Set the `Cache-Control` response value.
    pub fn cache_control(mut self, value: impl Into<String>) -> Self {
        self.cache_control = value.into();
        self
    }

    /// The canonical root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn path_parameter_name(&self) -> &str {
        &self.path_parameter
    }
}

impl<S> RawHandler<S> for StaticFiles
where
    S: Send + Sync + 'static,
{
    type Response = Response;
    type Future = Pin<Box<dyn Future<Output = Response> + Send + 'static>>;

    fn call(&self, ctx: RawCtx<S>) -> Self::Future {
        let files = self.clone();
        Box::pin(async move { files.serve(&ctx.request).await })
    }
}

impl StaticFiles {
    async fn serve(&self, request: &crate::RawRequest) -> Response {
        if request.method != Method::GET && request.method != Method::HEAD {
            let mut response = problem_response(&ProblemDetails::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
            ));
            response
                .headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
            return response;
        }

        let relative = request.path_param(&self.path_parameter).unwrap_or("");
        let trailing_slash = relative.ends_with('/');
        let relative = match relative_path(relative) {
            Some(path) => path,
            None => return bad_request("invalid static path"),
        };

        let resolved = match self.resolve(&relative, trailing_slash).await {
            Ok(Some(path)) => Some(path),
            Ok(None) if self.spa_fallback => match self.resolve_index(&self.root).await {
                Ok(path) => path,
                Err(_) => return internal_server_error(),
            },
            Ok(None) => None,
            Err(_) => return internal_server_error(),
        };
        let Some(path) = resolved else {
            return problem_response(&ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found"));
        };

        let original = path;
        let content_type = mime_guess::from_path(&original)
            .first_or_octet_stream()
            .to_string();
        let selected = match self.select_encoding(&original, &request.headers).await {
            Ok(selected) => selected,
            Err(_) => return internal_server_error(),
        };
        let (path, encoding) = selected;

        let metadata = match tokio::fs::metadata(&path).await {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => {
                return problem_response(&ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found"));
            }
            Err(_) => {
                return problem_response(&ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found"));
            }
        };
        let length = metadata.len();
        let modified = metadata.modified().ok();
        let etag = etag_for(&metadata, modified);
        let last_modified = modified.map(httpdate::fmt_http_date);
        let cache_control = HeaderValue::from_str(&self.cache_control).ok();

        if not_modified(request, &etag, modified) {
            let mut response = Response::empty(StatusCode::NOT_MODIFIED);
            add_validator_headers(
                &mut response,
                &etag,
                last_modified.as_deref(),
                cache_control.as_ref(),
                self.precompressed,
                encoding,
            );
            return response;
        }

        let range = request
            .headers
            .get(header::RANGE)
            .and_then(|value| value.to_str().ok())
            .map(|value| parse_range(value, length))
            .unwrap_or(ByteRange::Full);

        let (status, start, end) = match range {
            ByteRange::Full => (StatusCode::OK, 0, length.saturating_sub(1)),
            ByteRange::Partial { start, end } => (StatusCode::PARTIAL_CONTENT, start, end),
            ByteRange::Unsatisfiable => {
                let mut response = Response::empty(StatusCode::RANGE_NOT_SATISFIABLE);
                add_content_headers(
                    &mut response,
                    &content_type,
                    &etag,
                    last_modified.as_deref(),
                    cache_control.as_ref(),
                    encoding,
                    self.precompressed,
                );
                response.headers_mut().insert(
                    header::CONTENT_RANGE,
                    HeaderValue::from_str(&format!("bytes */{length}"))
                        .unwrap_or_else(|_| HeaderValue::from_static("bytes */0")),
                );
                return response;
            }
        };

        let body_length = if status == StatusCode::PARTIAL_CONTENT {
            end - start + 1
        } else {
            length
        };
        let body = if request.method == Method::HEAD || body_length == 0 {
            ResponseBody::stream(stream::empty::<io::Result<Bytes>>())
        } else {
            let mut file = match File::open(&path).await {
                Ok(file) => file,
                Err(_) => return internal_server_error(),
            };
            if start > 0 && file.seek(SeekFrom::Start(start)).await.is_err() {
                return internal_server_error();
            }
            ResponseBody::stream(file_body(file, body_length))
        };

        let mut response = Response::new(status, body).with_content_length(body_length);
        add_content_headers(
            &mut response,
            &content_type,
            &etag,
            last_modified.as_deref(),
            cache_control.as_ref(),
            encoding,
            self.precompressed,
        );
        if status == StatusCode::PARTIAL_CONTENT {
            response.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{length}"))
                    .unwrap_or_else(|_| HeaderValue::from_static("bytes */0")),
            );
        }
        response
    }

    async fn resolve(&self, relative: &Path, trailing_slash: bool) -> io::Result<Option<PathBuf>> {
        if relative.as_os_str().is_empty() {
            return self.resolve_index(&self.root).await;
        }
        let candidate = self.root.join(relative);
        let path = match tokio::fs::canonicalize(&candidate).await {
            Ok(path) => path,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if !path.starts_with(&self.root) {
            return Ok(None);
        }
        let metadata = tokio::fs::metadata(&path).await?;
        if metadata.is_dir() {
            return self.resolve_index(&path).await;
        }
        if !metadata.is_file() || trailing_slash {
            return Ok(None);
        }
        Ok(Some(path))
    }

    async fn resolve_index(&self, directory: &Path) -> io::Result<Option<PathBuf>> {
        for index in &self.index_files {
            let candidate = directory.join(index);
            let path = match tokio::fs::canonicalize(&candidate).await {
                Ok(path) => path,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            if !path.starts_with(&self.root) {
                continue;
            }
            if tokio::fs::metadata(&path)
                .await
                .is_ok_and(|metadata| metadata.is_file())
            {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    async fn select_encoding(
        &self,
        original: &Path,
        headers: &HeaderMap,
    ) -> io::Result<(PathBuf, Option<&'static str>)> {
        if !self.precompressed {
            return Ok((original.to_owned(), None));
        }
        for (encoding, suffix) in [("br", ".br"), ("gzip", ".gz")] {
            if !accepts_encoding(headers, encoding) {
                continue;
            }
            let candidate = sibling_path(original, suffix);
            let Ok(path) = tokio::fs::canonicalize(&candidate).await else {
                continue;
            };
            if !path.starts_with(&self.root) {
                continue;
            }
            if tokio::fs::metadata(&path)
                .await
                .is_ok_and(|metadata| metadata.is_file())
            {
                return Ok((path, Some(encoding)));
            }
        }
        Ok((original.to_owned(), None))
    }
}

fn relative_path(relative: &str) -> Option<PathBuf> {
    if relative.is_empty() {
        return Some(PathBuf::new());
    }
    if relative.contains(['\\', '\0']) {
        return None;
    }
    let mut path = PathBuf::new();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return None;
            }
        }
    }
    Some(path)
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn etag_for(metadata: &std::fs::Metadata, modified: Option<SystemTime>) -> String {
    let modified = modified
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos());
    format!("\"{:x}-{modified:x}\"", metadata.len())
}

fn not_modified(request: &crate::RawRequest, etag: &str, modified: Option<SystemTime>) -> bool {
    let if_none_match = request.headers.get_all(header::IF_NONE_MATCH);
    let mut has_if_none_match = false;
    for value in if_none_match {
        has_if_none_match = true;
        let Ok(value) = value.to_str() else {
            continue;
        };
        if value
            .split(',')
            .map(str::trim)
            .any(|candidate| etag_matches(candidate, etag))
        {
            return true;
        }
    }
    if has_if_none_match {
        return false;
    }
    let Some(modified) = modified else {
        return false;
    };
    let Some(if_modified_since) = request
        .headers
        .get(header::IF_MODIFIED_SINCE)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let Ok(since) = httpdate::parse_http_date(if_modified_since) else {
        return false;
    };
    let Some(modified_seconds) = modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
    else {
        return false;
    };
    let Some(since_seconds) = since
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
    else {
        return false;
    };
    modified_seconds <= since_seconds
}

fn etag_matches(candidate: &str, etag: &str) -> bool {
    if candidate == "*" {
        return true;
    }
    let candidate = candidate.strip_prefix("W/").unwrap_or(candidate);
    let etag = etag.strip_prefix("W/").unwrap_or(etag);
    candidate == etag
}

enum ByteRange {
    Full,
    Partial { start: u64, end: u64 },
    Unsatisfiable,
}

fn parse_range(value: &str, length: u64) -> ByteRange {
    let Some(specification) = value.trim().strip_prefix("bytes=") else {
        return ByteRange::Full;
    };
    if specification.contains(',') {
        return ByteRange::Full;
    }
    let Some((start, end)) = specification.trim().split_once('-') else {
        return ByteRange::Full;
    };
    let start = start.trim();
    let end = end.trim();
    if start.is_empty() {
        let Ok(suffix) = end.parse::<u64>() else {
            return ByteRange::Unsatisfiable;
        };
        if suffix == 0 || length == 0 {
            return ByteRange::Unsatisfiable;
        }
        return ByteRange::Partial {
            start: length.saturating_sub(suffix),
            end: length - 1,
        };
    }
    let Ok(start) = start.parse::<u64>() else {
        return ByteRange::Unsatisfiable;
    };
    if start >= length {
        return ByteRange::Unsatisfiable;
    }
    if end.is_empty() {
        return ByteRange::Partial {
            start,
            end: length - 1,
        };
    }
    let Ok(end) = end.parse::<u64>() else {
        return ByteRange::Unsatisfiable;
    };
    if end < start {
        return ByteRange::Unsatisfiable;
    }
    ByteRange::Partial {
        start,
        end: end.min(length - 1),
    }
}

fn accepts_encoding(headers: &HeaderMap, encoding: &str) -> bool {
    let mut explicit = None;
    let mut wildcard = None;
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        for part in value.split(',') {
            let mut pieces = part.split(';');
            let Some(name) = pieces.next().map(str::trim) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let quality = pieces
                .find_map(|piece| {
                    let (key, value) = piece.trim().split_once('=')?;
                    key.eq_ignore_ascii_case("q")
                        .then(|| value.trim().parse::<f32>().ok())
                        .flatten()
                })
                .unwrap_or(1.0);
            if name.eq_ignore_ascii_case(encoding) {
                explicit = Some(quality > 0.0);
            } else if name == "*" {
                wildcard = Some(quality > 0.0);
            }
        }
    }
    explicit.or(wildcard).unwrap_or(false)
}

fn file_body(file: File, length: u64) -> ResponseStream {
    Box::pin(stream::unfold(
        (file, length),
        |(mut file, remaining)| async move {
            if remaining == 0 {
                return None;
            }
            let mut buffer = vec![0u8; remaining.min(STREAM_CHUNK as u64) as usize];
            match file.read(&mut buffer).await {
                Ok(0) => Some((
                    Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "static file ended before its declared length",
                    )),
                    (file, 0),
                )),
                Ok(read) => {
                    buffer.truncate(read);
                    Some((Ok(Bytes::from(buffer)), (file, remaining - read as u64)))
                }
                Err(error) => Some((Err(error), (file, 0))),
            }
        },
    ))
}

fn add_validator_headers(
    response: &mut Response,
    etag: &str,
    last_modified: Option<&str>,
    cache_control: Option<&HeaderValue>,
    precompressed: bool,
    encoding: Option<&'static str>,
) {
    if let Ok(value) = HeaderValue::from_str(etag) {
        response.headers_mut().insert(header::ETAG, value);
    }
    if let Some(last_modified) = last_modified
        && let Ok(value) = HeaderValue::from_str(last_modified)
    {
        response.headers_mut().insert(header::LAST_MODIFIED, value);
    }
    if let Some(cache_control) = cache_control {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, cache_control.clone());
    }
    if precompressed {
        response
            .headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    if let Some(encoding) = encoding {
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding));
    }
}

fn add_content_headers(
    response: &mut Response,
    content_type: &str,
    etag: &str,
    last_modified: Option<&str>,
    cache_control: Option<&HeaderValue>,
    encoding: Option<&'static str>,
    precompressed: bool,
) {
    add_validator_headers(
        response,
        etag,
        last_modified,
        cache_control,
        precompressed,
        encoding,
    );
    if let Ok(value) = HeaderValue::from_str(content_type) {
        response.headers_mut().insert(header::CONTENT_TYPE, value);
    }
    response
        .headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response
        .headers_mut()
        .insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
}

fn bad_request(detail: &'static str) -> Response {
    problem_response(
        &ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request").with_detail(detail),
    )
}

fn problem_response(problem: &ProblemDetails) -> Response {
    crate::response::problem_response(problem)
}

fn internal_server_error() -> Response {
    crate::response::internal_server_error()
}
