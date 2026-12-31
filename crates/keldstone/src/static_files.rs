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
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures_util::stream;
use http::header::{self, HeaderName, HeaderValue};
use http::{HeaderMap, Method, StatusCode};
use keldstone_http::{Response, ResponseBody, ResponseStream};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};

use crate::{ProblemDetails, RawCtx, RawHandler};

const STREAM_CHUNK: usize = 64 * 1024;
const DEFAULT_CACHE_CONTROL: &str = "public, max-age=0, must-revalidate";
const X_CONTENT_TYPE_OPTIONS: HeaderName = HeaderName::from_static("x-content-type-options");
const MAX_RANGES: usize = 16;
const LISTING_CONTENT_TYPE: &str = "text/html; charset=utf-8";
static NEXT_BOUNDARY: AtomicU64 = AtomicU64::new(0);

enum Resolved {
    File(PathBuf),
    Directory(PathBuf),
}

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
    directory_listing: bool,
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
            directory_listing: false,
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

    /// Enable an escaped HTML directory listing when no index file exists.
    ///
    /// Listings are disabled by default. Entries that resolve outside the
    /// configured root are omitted, and directory URLs are redirected to a
    /// trailing slash so relative links resolve correctly.
    pub fn directory_listing(mut self, enabled: bool) -> Self {
        self.directory_listing = enabled;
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
            Ok(Some(target)) => Some(target),
            Ok(None) if self.spa_fallback => match self.resolve_index(&self.root).await {
                Ok(Some(path)) => Some(Resolved::File(path)),
                Ok(None) => None,
                Err(_) => return internal_server_error(),
            },
            Ok(None) => None,
            Err(_) => return internal_server_error(),
        };
        let target = match resolved {
            Some(target) => target,
            None => {
                return problem_response(&ProblemDetails::new(StatusCode::NOT_FOUND, "Not Found"));
            }
        };
        let path = match target {
            Resolved::File(path) => path,
            Resolved::Directory(directory) => {
                return self.serve_directory(request, &directory).await;
            }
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

        let range = if encoding.is_some() {
            // A byte range of a precompressed variant is a range of encoded
            // bytes. Multipart ranges would label the container with the
            // variant's Content-Encoding even though the container itself is
            // not encoded, and individual slices of a compressed stream cannot
            // be decoded on their own. Ignore Range for encoded variants and
            // serve the complete representation instead.
            ByteRange::Full
        } else {
            match request
                .headers
                .get(header::RANGE)
                .and_then(|value| value.to_str().ok())
            {
                Some(value) if if_range_matches(request, &etag, modified) => {
                    parse_range(value, length)
                }
                _ => ByteRange::Full,
            }
        };

        let (status, start, end) = match range {
            ByteRange::Full => (StatusCode::OK, 0, length.saturating_sub(1)),
            ByteRange::Partial { start, end } => (StatusCode::PARTIAL_CONTENT, start, end),
            ByteRange::Multiple { parts } => {
                return self
                    .serve_multipart(
                        request,
                        &path,
                        &content_type,
                        length,
                        &etag,
                        last_modified.as_deref(),
                        cache_control.as_ref(),
                        parts,
                    )
                    .await;
            }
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

    #[allow(clippy::too_many_arguments)]
    async fn serve_multipart(
        &self,
        request: &crate::RawRequest,
        path: &Path,
        content_type: &str,
        length: u64,
        etag: &str,
        last_modified: Option<&str>,
        cache_control: Option<&HeaderValue>,
        parts: Vec<ByteRangePart>,
    ) -> Response {
        let boundary = multipart_boundary();
        let Some(body_length) = multipart_length(&parts, &boundary, content_type, length) else {
            return internal_server_error();
        };
        let body = if request.method == Method::HEAD {
            ResponseBody::stream(stream::empty::<io::Result<Bytes>>())
        } else {
            let file = match File::open(path).await {
                Ok(file) => file,
                Err(_) => return internal_server_error(),
            };
            ResponseBody::stream(multipart_body(
                file,
                parts,
                boundary.clone(),
                content_type.to_owned(),
                length,
            ))
        };
        let mut response =
            Response::new(StatusCode::PARTIAL_CONTENT, body).with_content_length(body_length);
        add_content_headers(
            &mut response,
            content_type,
            etag,
            last_modified,
            cache_control,
            None,
            self.precompressed,
        );
        if let Ok(value) =
            HeaderValue::from_str(&format!("multipart/byteranges; boundary={boundary}"))
        {
            response.headers_mut().insert(header::CONTENT_TYPE, value);
        }
        response
    }

    async fn resolve(&self, relative: &Path, trailing_slash: bool) -> io::Result<Option<Resolved>> {
        if relative.as_os_str().is_empty() {
            return self.resolve_directory(&self.root).await;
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
            return self.resolve_directory(&path).await;
        }
        if !metadata.is_file() || trailing_slash {
            return Ok(None);
        }
        Ok(Some(Resolved::File(path)))
    }

    async fn resolve_directory(&self, directory: &Path) -> io::Result<Option<Resolved>> {
        if let Some(index) = self.resolve_index(directory).await? {
            return Ok(Some(Resolved::File(index)));
        }
        if self.directory_listing {
            return Ok(Some(Resolved::Directory(directory.to_owned())));
        }
        Ok(None)
    }

    async fn serve_directory(&self, request: &crate::RawRequest, directory: &Path) -> Response {
        if !request.path.ends_with('/') {
            let mut location = format!("{}/", request.path);
            if let Some(query) = request.query.as_deref()
                && !query.is_empty()
            {
                location.push('?');
                location.push_str(query);
            }
            let Ok(value) = HeaderValue::from_str(&location) else {
                return internal_server_error();
            };
            return Response::empty(StatusCode::PERMANENT_REDIRECT)
                .with_header(header::LOCATION, value);
        }
        let Ok(html) = self.render_directory(directory).await else {
            return internal_server_error();
        };
        // Keep the complete representation for HEAD as well; the HTTP engines
        // suppress the body while deriving `Content-Length` from the body they
        // are given. Downstream response middleware (such as compression) then
        // sees the same representation as GET and produces the same metadata.
        let mut response = Response::full(StatusCode::OK, html);
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(LISTING_CONTENT_TYPE),
        );
        response
            .headers_mut()
            .insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        if let Ok(value) = HeaderValue::from_str(&self.cache_control) {
            response.headers_mut().insert(header::CACHE_CONTROL, value);
        }
        response
    }

    async fn render_directory(&self, directory: &Path) -> io::Result<String> {
        let mut entries = Vec::new();
        let mut reader = tokio::fs::read_dir(directory).await?;
        while let Some(entry) = reader.next_entry().await? {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let canonical = match tokio::fs::canonicalize(entry.path()).await {
                Ok(path) if path.starts_with(&self.root) => path,
                _ => continue,
            };
            let metadata = match tokio::fs::metadata(&canonical).await {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.is_dir() {
                entries.push((name, true));
            } else if metadata.is_file() {
                entries.push((name, false));
            }
        }
        entries.sort_by(|left, right| {
            left.0
                .to_lowercase()
                .cmp(&right.0.to_lowercase())
                .then_with(|| left.0.cmp(&right.0))
        });

        let relative = directory
            .strip_prefix(&self.root)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let title = if relative.is_empty() {
            "/".to_owned()
        } else {
            format!("/{relative}/")
        };
        let mut html = String::from("<!doctype html>\n<html>\n<head><meta charset=\"utf-8\">");
        html.push_str(&format!(
            "<title>Index of {}</title></head>\n<body>\n",
            html_escape(&title)
        ));
        html.push_str(&format!(
            "<h1>Index of {}</h1>\n<ul>\n",
            html_escape(&title)
        ));
        if directory != self.root {
            html.push_str("<li><a href=\"../\">../</a></li>\n");
        }
        for (name, is_directory) in entries {
            let suffix = if is_directory { "/" } else { "" };
            let href = format!("{}{}", percent_encode_segment(&name), suffix);
            html.push_str(&format!(
                "<li><a href=\"{}\">{}{}</a></li>\n",
                html_escape(&href),
                html_escape(&name),
                suffix
            ));
        }
        html.push_str("</ul>\n</body>\n</html>\n");
        Ok(html)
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

pub(crate) fn relative_path(relative: &str) -> Option<PathBuf> {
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
    Multiple { parts: Vec<ByteRangePart> },
    Unsatisfiable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ByteRangePart {
    start: u64,
    end: u64,
}

impl ByteRangePart {
    fn len(self) -> u64 {
        self.end - self.start + 1
    }
}

enum RangePartParse {
    Invalid,
    Unsatisfiable,
    Partial(ByteRangePart),
}

fn parse_range(value: &str, length: u64) -> ByteRange {
    let Some(specification) = value.trim().strip_prefix("bytes=") else {
        return ByteRange::Full;
    };
    let specifications = specification.split(',').map(str::trim).collect::<Vec<_>>();
    if specifications.is_empty() || specifications.len() > MAX_RANGES {
        return ByteRange::Full;
    }
    let mut parts = Vec::new();
    for specification in specifications {
        if specification.is_empty() {
            return ByteRange::Full;
        }
        match parse_range_part(specification, length) {
            RangePartParse::Invalid => return ByteRange::Full,
            RangePartParse::Unsatisfiable => {}
            RangePartParse::Partial(part) => parts.push(part),
        }
    }
    match parts.len() {
        0 => ByteRange::Unsatisfiable,
        1 => ByteRange::Partial {
            start: parts[0].start,
            end: parts[0].end,
        },
        _ => ByteRange::Multiple { parts },
    }
}

fn parse_range_part(specification: &str, length: u64) -> RangePartParse {
    let Some((start, end)) = specification.split_once('-') else {
        return RangePartParse::Invalid;
    };
    let start = start.trim();
    let end = end.trim();
    if start.is_empty() {
        let Ok(suffix) = end.parse::<u64>() else {
            return RangePartParse::Invalid;
        };
        if suffix == 0 || length == 0 {
            return RangePartParse::Unsatisfiable;
        }
        return RangePartParse::Partial(ByteRangePart {
            start: length.saturating_sub(suffix),
            end: length - 1,
        });
    }
    let Ok(start) = start.parse::<u64>() else {
        return RangePartParse::Invalid;
    };
    if start >= length {
        return RangePartParse::Unsatisfiable;
    }
    if end.is_empty() {
        return RangePartParse::Partial(ByteRangePart {
            start,
            end: length - 1,
        });
    }
    let Ok(end) = end.parse::<u64>() else {
        return RangePartParse::Invalid;
    };
    if end < start {
        return RangePartParse::Unsatisfiable;
    }
    RangePartParse::Partial(ByteRangePart {
        start,
        end: end.min(length - 1),
    })
}

fn if_range_matches(request: &crate::RawRequest, etag: &str, modified: Option<SystemTime>) -> bool {
    let Some(value) = request
        .headers
        .get(header::IF_RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
    else {
        return true;
    };
    if value.starts_with("W/") || value.starts_with("w/") {
        return false;
    }
    if value.starts_with('"') {
        return value == etag;
    }
    let Ok(date) = httpdate::parse_http_date(value) else {
        return false;
    };
    let Some(modified) = modified else {
        return false;
    };
    let Some(modified_seconds) = modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
    else {
        return false;
    };
    let Some(date_seconds) = date
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
    else {
        return false;
    };
    modified_seconds == date_seconds
}

fn multipart_boundary() -> String {
    let counter = NEXT_BOUNDARY.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!("keldstone-{nanos:x}-{counter:x}")
}

fn multipart_part_header(
    boundary: &str,
    content_type: &str,
    part: ByteRangePart,
    length: u64,
) -> String {
    format!(
        "--{boundary}\r\nContent-Type: {content_type}\r\nContent-Range: bytes {}-{}/{length}\r\n\r\n",
        part.start, part.end
    )
}

fn multipart_length(
    parts: &[ByteRangePart],
    boundary: &str,
    content_type: &str,
    length: u64,
) -> Option<u64> {
    let mut total = 0u64;
    for part in parts {
        let header = multipart_part_header(boundary, content_type, *part, length);
        total = total
            .checked_add(header.len() as u64)?
            .checked_add(part.len())?
            .checked_add(2)?;
    }
    total.checked_add(format!("--{boundary}--\r\n").len() as u64)
}

struct MultipartState {
    file: File,
    parts: Vec<ByteRangePart>,
    boundary: String,
    content_type: String,
    length: u64,
    index: usize,
    remaining: u64,
    separator_pending: bool,
    closing_sent: bool,
    failed: bool,
}

impl MultipartState {
    async fn next_chunk(&mut self) -> Option<io::Result<Bytes>> {
        if self.failed {
            return None;
        }
        if self.remaining > 0 {
            let mut buffer = vec![0u8; self.remaining.min(STREAM_CHUNK as u64) as usize];
            match self.file.read(&mut buffer).await {
                Ok(0) => {
                    self.failed = true;
                    return Some(Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "static file ended before its declared length",
                    )));
                }
                Ok(read) => {
                    buffer.truncate(read);
                    self.remaining -= read as u64;
                    if self.remaining == 0 {
                        self.separator_pending = true;
                    }
                    return Some(Ok(Bytes::from(buffer)));
                }
                Err(error) => {
                    self.failed = true;
                    return Some(Err(error));
                }
            }
        }
        if self.separator_pending {
            self.separator_pending = false;
            return Some(Ok(Bytes::from_static(b"\r\n")));
        }
        if self.index < self.parts.len() {
            let part = self.parts[self.index];
            self.index += 1;
            if let Err(error) = self.file.seek(SeekFrom::Start(part.start)).await {
                self.failed = true;
                return Some(Err(error));
            }
            self.remaining = part.len();
            let header =
                multipart_part_header(&self.boundary, &self.content_type, part, self.length);
            return Some(Ok(Bytes::from(header)));
        }
        if !self.closing_sent {
            self.closing_sent = true;
            return Some(Ok(Bytes::from(format!("--{}--\r\n", self.boundary))));
        }
        None
    }
}

fn multipart_body(
    file: File,
    parts: Vec<ByteRangePart>,
    boundary: String,
    content_type: String,
    length: u64,
) -> ResponseStream {
    let state = MultipartState {
        file,
        parts,
        boundary,
        content_type,
        length,
        index: 0,
        remaining: 0,
        separator_pending: false,
        closing_sent: false,
        failed: false,
    };
    Box::pin(stream::unfold(state, |mut state| async move {
        let item = state.next_chunk().await?;
        Some((item, state))
    }))
}

fn percent_encode_segment(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn html_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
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
