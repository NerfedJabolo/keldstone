//! Typed URL-encoded and multipart form-body decoding.

use http::StatusCode;
#[cfg(feature = "form")]
use rustify_core::InputError;
use rustify_core::{BodyFormat, ProblemDetails, RawInput, ValidationIssue};
use serde::de::DeserializeOwned;

use crate::response::problem_response;

#[cfg(feature = "form")]
const MAX_MULTIPART_PARTS: usize = 64;
#[cfg(feature = "form")]
const MAX_MULTIPART_FIELD_BYTES: usize = 1024 * 1024;

/// Decode a typed request body according to the contract's declared format.
pub fn parse_body<T: DeserializeOwned>(
    raw: &RawInput<'_>,
    format: BodyFormat,
) -> Result<T, ValidationIssue> {
    match format {
        BodyFormat::Json => raw.parse_body::<T>(),
        BodyFormat::UrlEncoded => parse_urlencoded(raw.body()),
        BodyFormat::Multipart => parse_multipart(raw),
    }
}

fn parse_urlencoded<T: DeserializeOwned>(body: &[u8]) -> Result<T, ValidationIssue> {
    if body.is_empty() {
        return Err(ValidationIssue::new(
            "#/body",
            "missing",
            "request body is required",
        ));
    }
    #[cfg(feature = "form")]
    {
        serde_html_form::from_bytes::<T>(body)
            .map_err(|error| ValidationIssue::new("#/body", "invalid_body", error.to_string()))
    }
    #[cfg(not(feature = "form"))]
    {
        let _ = body;
        Err(form_disabled())
    }
}

fn parse_multipart<T: DeserializeOwned>(raw: &RawInput<'_>) -> Result<T, ValidationIssue> {
    #[cfg(feature = "form")]
    {
        let Some(fields) = raw.form_fields() else {
            return Err(ValidationIssue::new(
                "#/body",
                "invalid_body",
                "multipart form fields were not parsed",
            ));
        };
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        for (name, value) in fields {
            serializer.append_pair(name, value);
        }
        let encoded = serializer.finish();
        if encoded.is_empty() {
            return Err(ValidationIssue::new(
                "#/body",
                "missing",
                "multipart form is empty",
            ));
        }
        serde_html_form::from_str::<T>(&encoded)
            .map_err(|error| ValidationIssue::new("#/body", "invalid_body", error.to_string()))
    }
    #[cfg(not(feature = "form"))]
    {
        let _ = raw;
        Err(form_disabled())
    }
}

#[cfg(not(feature = "form"))]
fn form_disabled() -> ValidationIssue {
    ValidationIssue::new(
        "#/body",
        "unsupported_media_type",
        "form body decoding requires the `form` feature",
    )
}

/// Failure while parsing multipart text fields for a typed input.
#[derive(Debug)]
#[cfg_attr(not(feature = "form"), allow(dead_code))]
pub(crate) enum FormError {
    InvalidContentType,
    Malformed,
    TooLarge,
    FileField(String),
}

impl FormError {
    pub(crate) fn into_response(self) -> rustify_http::Response {
        let (status, title, detail) = match self {
            Self::InvalidContentType => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "multipart/form-data content type is missing or has no valid boundary".to_owned(),
            ),
            Self::Malformed => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                "multipart form body is malformed".to_owned(),
            ),
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "Payload Too Large",
                "multipart form exceeds the typed form limits".to_owned(),
            ),
            Self::FileField(name) => (
                StatusCode::BAD_REQUEST,
                "Bad Request",
                format!(
                    "file part `{name}` is not supported in a typed multipart input; use MultipartForm for uploads"
                ),
            ),
        };
        problem_response(&ProblemDetails::new(status, title).with_detail(detail))
    }
}

#[cfg(feature = "form")]
pub(crate) async fn parse_multipart_fields(
    content_type: &str,
    body: &[u8],
) -> Result<Vec<(String, String)>, FormError> {
    use bytes::Bytes;
    use futures_util::{StreamExt, stream};

    let boundary =
        multer::parse_boundary(content_type).map_err(|_| FormError::InvalidContentType)?;
    if body.is_empty() {
        return Err(FormError::Malformed);
    }
    let source = stream::iter([Ok::<Bytes, std::io::Error>(Bytes::copy_from_slice(body))]);
    let mut multipart = multer::Multipart::new(source, boundary);
    let mut fields = Vec::new();
    let mut count = 0_usize;
    while let Some(mut field) = multipart.next_field().await.map_err(|error| match error {
        multer::Error::FieldSizeExceeded { .. } | multer::Error::StreamSizeExceeded { .. } => {
            FormError::TooLarge
        }
        _ => FormError::Malformed,
    })? {
        count += 1;
        if count > MAX_MULTIPART_PARTS {
            return Err(FormError::TooLarge);
        }
        let name = field
            .name()
            .map(str::to_owned)
            .ok_or(FormError::Malformed)?;
        if field.file_name().is_some() {
            return Err(FormError::FileField(name));
        }
        let mut value = Vec::new();
        while let Some(chunk) = field.next().await {
            let chunk = chunk.map_err(|_| FormError::Malformed)?;
            if value.len().saturating_add(chunk.len()) > MAX_MULTIPART_FIELD_BYTES {
                return Err(FormError::TooLarge);
            }
            value.extend_from_slice(&chunk);
        }
        let value = String::from_utf8(value).map_err(|_| FormError::Malformed)?;
        fields.push((name, value));
    }
    Ok(fields)
}

#[cfg(not(feature = "form"))]
pub(crate) async fn parse_multipart_fields(
    _content_type: &str,
    _body: &[u8],
) -> Result<Vec<(String, String)>, FormError> {
    Err(FormError::Malformed)
}

/// Parse one multipart file field for a schema-bearing input.
#[cfg(feature = "form")]
pub fn parse_file<T: FromFileInput>(raw: &RawInput<'_>, name: &str) -> Result<T, ValidationIssue> {
    let Some(uploads) = raw.uploads() else {
        return Err(ValidationIssue::new(
            format!("#/body/{name}"),
            "invalid_body",
            "multipart file fields were not parsed",
        ));
    };
    let Some(uploads) = uploads.downcast_ref::<Vec<crate::Upload>>() else {
        return Err(ValidationIssue::new(
            format!("#/body/{name}"),
            "invalid_body",
            "multipart file fields were not parsed",
        ));
    };
    T::from_files(uploads.iter().filter(|upload| upload.field_name() == name))
        .map_err(|error| ValidationIssue::new(format!("#/body/{name}"), error.code, error.message))
}

/// A field value decoded from multipart uploads.
#[cfg(feature = "form")]
pub trait FromFileInput: Sized {
    /// Whether a missing field is accepted.
    const OPTIONAL: bool = false;
    /// Whether repeated file parts are collected into a sequence.
    const REPEATED: bool = false;

    /// Decode values for one field.
    fn from_files<'a>(
        uploads: impl IntoIterator<Item = &'a crate::Upload>,
    ) -> Result<Self, InputError>;
}

#[cfg(feature = "form")]
impl FromFileInput for crate::Upload {
    fn from_files<'a>(
        uploads: impl IntoIterator<Item = &'a crate::Upload>,
    ) -> Result<Self, InputError> {
        let mut uploads = uploads.into_iter();
        match (uploads.next(), uploads.next()) {
            (None, _) => Err(InputError::new("missing", "required file is missing")),
            (Some(upload), None) => Ok(upload.clone()),
            (Some(_), Some(_)) => Err(InputError::new("duplicate", "file appears more than once")),
        }
    }
}

#[cfg(feature = "form")]
impl FromFileInput for Option<crate::Upload> {
    const OPTIONAL: bool = true;

    fn from_files<'a>(
        uploads: impl IntoIterator<Item = &'a crate::Upload>,
    ) -> Result<Self, InputError> {
        let mut uploads = uploads.into_iter();
        match (uploads.next(), uploads.next()) {
            (None, _) => Ok(None),
            (Some(upload), None) => Ok(Some(upload.clone())),
            (Some(_), Some(_)) => Err(InputError::new("duplicate", "file appears more than once")),
        }
    }
}

#[cfg(feature = "form")]
impl FromFileInput for Vec<crate::Upload> {
    const OPTIONAL: bool = true;
    const REPEATED: bool = true;

    fn from_files<'a>(
        uploads: impl IntoIterator<Item = &'a crate::Upload>,
    ) -> Result<Self, InputError> {
        Ok(uploads.into_iter().cloned().collect())
    }
}

#[cfg(feature = "form")]
impl FromFileInput for Option<Vec<crate::Upload>> {
    const OPTIONAL: bool = true;
    const REPEATED: bool = true;

    fn from_files<'a>(
        uploads: impl IntoIterator<Item = &'a crate::Upload>,
    ) -> Result<Self, InputError> {
        Ok(Some(uploads.into_iter().cloned().collect()))
    }
}
