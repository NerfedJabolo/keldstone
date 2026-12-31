//! Streaming multipart/form-data parsing with bounded spooling.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::{self, Stream};
use http::StatusCode;
use keldstone_http::RequestBodyError;
use tokio::io::AsyncWriteExt;

use keldstone_http::Response;

use crate::response::IntoResponse;
use crate::{ProblemDetails, RawRequest};

/// Limits for multipart parsing and spooling.
#[derive(Debug, Clone)]
pub struct MultipartLimits {
    max_total_bytes: u64,
    max_part_bytes: u64,
    max_field_bytes: u64,
    max_parts: usize,
    memory_threshold: u64,
}

impl Default for MultipartLimits {
    fn default() -> Self {
        Self {
            max_total_bytes: 32 * 1024 * 1024,
            max_part_bytes: 16 * 1024 * 1024,
            max_field_bytes: 1024 * 1024,
            max_parts: 64,
            memory_threshold: 256 * 1024,
        }
    }
}

impl MultipartLimits {
    /// Create default multipart limits.
    pub fn new() -> Self {
        Self::default()
    }

    /// Limit the complete decoded multipart body.
    pub fn max_total_bytes(mut self, max_total_bytes: u64) -> Self {
        self.max_total_bytes = max_total_bytes;
        self
    }

    /// Limit one field or file part.
    pub fn max_part_bytes(mut self, max_part_bytes: u64) -> Self {
        self.max_part_bytes = max_part_bytes;
        self
    }

    /// Limit a non-file form field's bytes in memory.
    pub fn max_field_bytes(mut self, max_field_bytes: u64) -> Self {
        self.max_field_bytes = max_field_bytes;
        self
    }

    /// Limit the number of parts.
    pub fn max_parts(mut self, max_parts: usize) -> Self {
        self.max_parts = max_parts;
        self
    }

    /// Spool file parts above this size to a temporary file.
    pub fn memory_threshold(mut self, memory_threshold: u64) -> Self {
        self.memory_threshold = memory_threshold;
        self
    }
}

/// A parsed multipart form.
#[derive(Debug)]
pub struct MultipartForm {
    /// Non-file fields.
    pub fields: Vec<MultipartField>,
    /// File uploads.
    pub files: Vec<Upload>,
}

/// One non-file multipart field.
#[derive(Debug, Clone)]
pub struct MultipartField {
    /// Field name.
    pub name: String,
    /// Raw field value.
    pub value: Vec<u8>,
}

impl MultipartField {
    /// Interpret the field value as UTF-8.
    pub fn text(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.value)
    }
}

/// One file upload.
#[derive(Debug, Clone)]
pub struct Upload {
    inner: Arc<UploadInner>,
}

#[derive(Debug)]
struct UploadInner {
    field: String,
    filename: Option<String>,
    content_type: Option<String>,
    data: UploadData,
}

/// Storage for one uploaded file.
#[derive(Debug)]
pub enum UploadData {
    /// The file fit under the memory threshold.
    Memory(Vec<u8>),
    /// The file was spooled to a temporary file.
    File {
        /// Temporary file path.
        path: PathBuf,
        /// File length in bytes.
        len: u64,
    },
}

impl Upload {
    pub(crate) fn from_inner(
        field: String,
        filename: Option<String>,
        content_type: Option<String>,
        data: UploadData,
    ) -> Self {
        Self {
            inner: Arc::new(UploadInner {
                field,
                filename,
                content_type,
                data,
            }),
        }
    }

    /// The form field name.
    pub fn field_name(&self) -> &str {
        &self.inner.field
    }

    /// The client-provided filename, when present.
    pub fn file_name(&self) -> Option<&str> {
        self.inner.filename.as_deref()
    }

    /// The part content type, when present.
    pub fn content_type(&self) -> Option<&str> {
        self.inner.content_type.as_deref()
    }

    /// File length in bytes.
    pub fn len(&self) -> u64 {
        match &self.inner.data {
            UploadData::Memory(bytes) => bytes.len() as u64,
            UploadData::File { len, .. } => *len,
        }
    }

    /// Whether the upload is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The upload storage.
    pub fn data(&self) -> &UploadData {
        &self.inner.data
    }

    /// The temporary file path when the upload was spooled.
    pub fn path(&self) -> Option<&Path> {
        match &self.inner.data {
            UploadData::Memory(_) => None,
            UploadData::File { path, .. } => Some(path),
        }
    }

    /// Read the complete upload into memory.
    pub async fn read_all(&self) -> io::Result<Vec<u8>> {
        match &self.inner.data {
            UploadData::Memory(bytes) => Ok(bytes.clone()),
            UploadData::File { path, .. } => tokio::fs::read(path).await,
        }
    }

    /// Open the upload as an async reader for pass-through streaming.
    ///
    /// In-memory uploads clone their bytes; spooled uploads stream from the
    /// temporary file until the upload is dropped.
    pub async fn open(&self) -> io::Result<Box<dyn tokio::io::AsyncRead + Unpin + Send + 'static>> {
        match &self.inner.data {
            UploadData::Memory(bytes) => Ok(Box::new(std::io::Cursor::new(bytes.clone()))),
            UploadData::File { path, .. } => Ok(Box::new(tokio::fs::File::open(path).await?)),
        }
    }
}

impl Drop for UploadInner {
    fn drop(&mut self) {
        if let UploadData::File { path, .. } = &self.data {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// A multipart parsing or limit failure.
#[derive(Debug)]
pub enum MultipartError {
    /// The request had no body.
    MissingBody,
    /// The Content-Type was missing or not multipart/form-data.
    InvalidContentType,
    /// The body exceeded a configured size limit or the engine limit.
    TooLarge,
    /// More parts than allowed were supplied.
    TooManyParts,
    /// A part lacked a field name.
    MissingFieldName,
    /// The multipart framing was malformed.
    Malformed,
    /// The body-read timeout elapsed.
    TimedOut,
    /// Temporary-file I/O failed.
    Io(io::Error),
}

impl fmt::Display for MultipartError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBody => formatter.write_str("multipart request body is missing"),
            Self::InvalidContentType => {
                formatter.write_str("expected multipart/form-data content type")
            }
            Self::TooLarge => formatter.write_str("multipart body exceeds the configured limit"),
            Self::TooManyParts => formatter.write_str("too many multipart parts"),
            Self::MissingFieldName => formatter.write_str("multipart part is missing a field name"),
            Self::Malformed => formatter.write_str("malformed multipart body"),
            Self::TimedOut => formatter.write_str("multipart body read timed out"),
            Self::Io(error) => write!(formatter, "multipart storage I/O error: {error}"),
        }
    }
}

impl std::error::Error for MultipartError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl IntoResponse for MultipartError {
    fn into_response(self) -> Response {
        let (status, title, detail) = match self {
            Self::MissingBody => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "multipart request body is missing",
            ),
            Self::InvalidContentType => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Media Type",
                "expected multipart/form-data content type",
            ),
            Self::TooLarge | Self::TooManyParts => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                "multipart body exceeds the configured limits",
            ),
            Self::MissingFieldName => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "multipart part is missing a field name",
            ),
            Self::Malformed => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "malformed multipart body",
            ),
            Self::TimedOut => (
                StatusCode::REQUEST_TIMEOUT,
                "Request Timeout",
                "multipart body read timed out",
            ),
            Self::Io(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                "multipart storage failed",
            ),
        };
        ProblemDetails::new(status, title)
            .with_detail(detail)
            .into_response()
    }
}

#[cfg(feature = "form")]
pub(crate) struct TypedMultipart {
    pub fields: Vec<(String, String)>,
    pub uploads: Vec<Upload>,
}

#[cfg(feature = "form")]
pub(crate) async fn parse_multipart_input(
    content_type: &str,
    body: &[u8],
    limits: MultipartLimits,
) -> Result<TypedMultipart, MultipartError> {
    let form = MultipartForm::from_content_type_and_body(content_type, body, limits).await?;
    let mut fields = Vec::with_capacity(form.fields.len());
    for field in form.fields {
        let value = String::from_utf8(field.value).map_err(|_| MultipartError::Malformed)?;
        fields.push((field.name, value));
    }
    Ok(TypedMultipart {
        fields,
        uploads: form.files,
    })
}

impl MultipartForm {
    /// Find the first non-file field with `name`.
    pub fn field(&self, name: &str) -> Option<&MultipartField> {
        self.fields.iter().find(|field| field.name == name)
    }

    /// Read the first UTF-8 non-file field with `name`.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.field(name).and_then(|field| field.text().ok())
    }

    /// Iterate over file uploads with `name`.
    pub fn files_named<'a>(&'a self, name: &str) -> impl Iterator<Item = &'a Upload> + 'a {
        let name = name.to_owned();
        self.files
            .iter()
            .filter(move |upload| upload.field_name() == name)
    }

    /// Find the first file upload with `name`.
    pub fn file(&self, name: &str) -> Option<&Upload> {
        self.files_named(name).next()
    }

    /// Parse a buffered multipart body from a content type and body bytes.
    ///
    /// This is the buffered counterpart used by typed multipart inputs. Files
    /// are spooled according to the supplied limits and cleaned up when their
    /// last [`Upload`] handle is dropped.
    pub async fn from_content_type_and_body(
        content_type: &str,
        body: &[u8],
        limits: MultipartLimits,
    ) -> Result<Self, MultipartError> {
        let boundary =
            multer::parse_boundary(content_type).map_err(|_| MultipartError::InvalidContentType)?;
        if body.is_empty() {
            return Err(MultipartError::MissingBody);
        }
        let source: std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send>> =
            Box::pin(stream::iter([Ok(Bytes::copy_from_slice(body))]));
        Self::from_source(source, boundary, limits).await
    }

    /// Parse a multipart body from a raw request.
    ///
    /// When the request has a streamed body, parts are consumed as the stream
    /// arrives. File parts up to `memory_threshold` stay in memory; larger
    /// files spill to a temporary file and are removed when the upload drops.
    pub async fn from_request(
        request: &RawRequest,
        limits: MultipartLimits,
    ) -> Result<Self, MultipartError> {
        let content_type = request
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .ok_or(MultipartError::InvalidContentType)?;
        let boundary =
            multer::parse_boundary(content_type).map_err(|_| MultipartError::InvalidContentType)?;
        if request.body_stream.is_none() && request.body.is_empty() {
            return Err(MultipartError::MissingBody);
        }

        let source: std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send>> =
            match &request.body_stream {
                Some(body) => {
                    let body = body.clone();
                    Box::pin(stream::unfold(body, |body| async move {
                        match body.next_chunk().await {
                            Ok(Some(chunk)) => Some((Ok(chunk), body)),
                            Ok(None) => None,
                            Err(error) => Some((Err(io::Error::other(error)), body)),
                        }
                    }))
                }
                None => Box::pin(stream::iter([Ok(Bytes::copy_from_slice(&request.body))])),
            };
        Self::from_source(source, boundary, limits).await
    }

    async fn from_source(
        source: std::pin::Pin<Box<dyn Stream<Item = Result<Bytes, io::Error>> + Send>>,
        boundary: String,
        limits: MultipartLimits,
    ) -> Result<Self, MultipartError> {
        let mut multipart = multer::Multipart::new(source, boundary);
        let mut form = Self {
            fields: Vec::new(),
            files: Vec::new(),
        };
        let mut total_bytes = 0u64;
        let mut part_count = 0usize;

        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(MultipartError::from_multer)?
        {
            part_count += 1;
            if part_count > limits.max_parts {
                return Err(MultipartError::TooManyParts);
            }
            let name = field
                .name()
                .ok_or(MultipartError::MissingFieldName)?
                .to_owned();
            let filename = field.file_name().map(str::to_owned);
            let content_type = field.content_type().map(ToString::to_string);

            if let Some(filename) = filename {
                let mut upload =
                    read_upload(field, filename, content_type, &limits, &mut total_bytes).await?;
                Arc::get_mut(&mut upload.inner)
                    .expect("fresh upload is uniquely owned")
                    .field = name;
                form.files.push(upload);
            } else {
                let mut value = Vec::new();
                let mut part_bytes = 0u64;
                let mut field = field;
                while let Some(chunk) = field.next().await {
                    let chunk = chunk.map_err(MultipartError::from_multer)?;
                    let len = chunk.len() as u64;
                    part_bytes = part_bytes.saturating_add(len);
                    total_bytes = total_bytes.saturating_add(len);
                    if part_bytes > limits.max_part_bytes
                        || total_bytes > limits.max_total_bytes
                        || part_bytes > limits.max_field_bytes
                    {
                        return Err(MultipartError::TooLarge);
                    }
                    value.extend_from_slice(&chunk);
                }
                form.fields.push(MultipartField { name, value });
            }
        }

        Ok(form)
    }
}

async fn read_upload(
    mut field: multer::Field<'_>,
    filename: String,
    content_type: Option<String>,
    limits: &MultipartLimits,
    total_bytes: &mut u64,
) -> Result<Upload, MultipartError> {
    let mut memory = Vec::new();
    let mut guard = TempFileGuard::default();
    let mut file: Option<tokio::fs::File> = None;
    let mut part_bytes = 0u64;

    while let Some(chunk) = field.next().await {
        let chunk = chunk.map_err(MultipartError::from_multer)?;
        let len = chunk.len() as u64;
        part_bytes = part_bytes.saturating_add(len);
        *total_bytes = total_bytes.saturating_add(len);
        if part_bytes > limits.max_part_bytes || *total_bytes > limits.max_total_bytes {
            return Err(MultipartError::TooLarge);
        }

        if file.is_none() && part_bytes <= limits.memory_threshold {
            memory.extend_from_slice(&chunk);
        } else {
            if file.is_none() {
                let target = temp_path();
                let mut handle = create_spool_file(&target)
                    .await
                    .map_err(MultipartError::Io)?;
                guard.path = Some(target);
                if !memory.is_empty() {
                    handle
                        .write_all(&memory)
                        .await
                        .map_err(MultipartError::Io)?;
                    memory.clear();
                }
                file = Some(handle);
            }
            if let Some(handle) = file.as_mut() {
                handle.write_all(&chunk).await.map_err(MultipartError::Io)?;
            }
        }
    }

    let data = if let Some(mut handle) = file {
        handle.flush().await.map_err(MultipartError::Io)?;
        let path = guard.path.take().expect("spooled upload has a path");
        UploadData::File {
            path,
            len: part_bytes,
        }
    } else {
        guard.path = None;
        UploadData::Memory(memory)
    };

    Ok(Upload::from_inner(
        String::new(),
        Some(filename),
        content_type,
        data,
    ))
}

impl MultipartError {
    fn from_multer(error: multer::Error) -> Self {
        match error {
            multer::Error::FieldSizeExceeded { .. } | multer::Error::StreamSizeExceeded { .. } => {
                Self::TooLarge
            }
            multer::Error::NoMultipart
            | multer::Error::NoBoundary
            | multer::Error::DecodeContentType(_) => Self::InvalidContentType,
            multer::Error::StreamReadFailed(error) => match body_error(error.as_ref()) {
                Some(RequestBodyError::TooLarge) => Self::TooLarge,
                Some(RequestBodyError::TimedOut) => Self::TimedOut,
                _ => Self::Malformed,
            },
            multer::Error::UnknownField { .. } => Self::Malformed,
            _ => Self::Malformed,
        }
    }
}

fn body_error<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a RequestBodyError> {
    if let Some(error) = error.downcast_ref::<RequestBodyError>() {
        return Some(error);
    }
    let error = error.downcast_ref::<io::Error>()?;
    error.get_ref()?.downcast_ref::<RequestBodyError>()
}

#[derive(Default)]
struct TempFileGuard {
    path: Option<PathBuf>,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn temp_path() -> PathBuf {
    std::env::temp_dir().join(format!("keldstone-upload-{}.tmp", uuid::Uuid::new_v4()))
}

async fn create_spool_file(path: &Path) -> io::Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path).await
}
