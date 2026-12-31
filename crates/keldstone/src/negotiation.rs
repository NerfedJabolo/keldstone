//! HTTP content negotiation helpers.
//!
//! Enable `negotiation` to insert an [`Accepted`] extension into requests and
//! select a response media type from `Accept` plus an available list. Media type
//! syntax is parsed with the maintained `mime` crate; preference matching and
//! q-value ordering use the zero-dependency `negotiator` crate.

use std::fmt;
use std::str::FromStr;

use http::StatusCode;
use http::header::{self, HeaderValue};
use keldstone_http::Request;

use crate::ProblemDetails;
use crate::accept::sanitize_accept;
use crate::response::IntoResponse;

/// A parsed media type such as `application/json` or `text/html; charset=utf-8`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaType {
    mime: mime::Mime,
    text: String,
}

impl MediaType {
    /// Parse a media type.
    pub fn parse(value: &str) -> Result<Self, MediaTypeError> {
        let mime = value
            .trim()
            .parse::<mime::Mime>()
            .map_err(|_| MediaTypeError)?;
        let text = mime.to_string();
        Ok(Self { mime, text })
    }

    /// The normalized media type string, including parameters.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The type/subtype without parameters.
    pub fn essence(&self) -> &str {
        self.mime.essence_str()
    }

    /// The underlying `mime` value.
    pub fn mime(&self) -> &mime::Mime {
        &self.mime
    }

    /// Whether this media type matches `actual`.
    ///
    /// Type and subtype wildcards are supported for route `consumes` lists;
    /// parameters are ignored.
    pub fn matches(&self, actual: &MediaType) -> bool {
        let (expected_type, expected_subtype) = self
            .essence()
            .split_once('/')
            .unwrap_or((self.essence(), ""));
        let (actual_type, actual_subtype) = actual
            .essence()
            .split_once('/')
            .unwrap_or((actual.essence(), ""));
        (expected_type == "*" || expected_type.eq_ignore_ascii_case(actual_type))
            && (expected_subtype == "*" || expected_subtype.eq_ignore_ascii_case(actual_subtype))
    }
}

impl fmt::Display for MediaType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl FromStr for MediaType {
    type Err = MediaTypeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// A media type could not be parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaTypeError;

impl fmt::Display for MediaTypeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid media type")
    }
}

impl std::error::Error for MediaTypeError {}

/// A parsed `Accept` header.
///
/// `Accept` is absent by default, which accepts every available media type.
/// Explicitly empty or unparsable values accept nothing, matching the
/// underlying negotiator behavior. Media ranges with a malformed or
/// out-of-range `q` value are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Accept {
    raw: Option<String>,
}

impl Accept {
    /// Parse one `Accept` header value.
    pub fn parse(value: &str) -> Self {
        Self {
            raw: Some(value.to_owned()),
        }
    }

    /// Parse and combine all `Accept` header values in wire order.
    pub fn from_header_values<'a>(values: impl IntoIterator<Item = &'a str>) -> Self {
        let values: Vec<&str> = values.into_iter().collect();
        if values.is_empty() {
            Self::default()
        } else {
            Self {
                raw: Some(values.join(", ")),
            }
        }
    }

    /// The raw combined `Accept` value, or `None` when the header was absent.
    pub fn raw(&self) -> Option<&str> {
        self.raw.as_deref()
    }

    /// Choose the client's preferred media type from `available`.
    ///
    /// Quality values, wildcards, and specificity are evaluated by
    /// `negotiator`; available order breaks ties. Returns `None` when no
    /// available type is acceptable (including an explicit `q=0`). Media
    /// ranges whose `q` parameter is outside the RFC 9110 qvalue syntax are
    /// ignored before negotiation.
    pub fn best_of<'a>(&self, available: &'a [MediaType]) -> Option<&'a MediaType> {
        let provided: Vec<&str> = available.iter().map(MediaType::as_str).collect();
        let raw = self.raw.as_deref().map(sanitize_accept);
        let preferred =
            negotiator::preferred_media_types(raw.as_deref(), Some(provided.as_slice()));
        let selected = preferred.first()?;
        available
            .iter()
            .find(|media| media.as_str().eq_ignore_ascii_case(selected))
    }

    /// Whether `media` is acceptable to the client.
    pub fn accepts(&self, media: &MediaType) -> bool {
        self.best_of(std::slice::from_ref(media)).is_some()
    }
}

/// Request-scoped content-negotiation extension.
#[derive(Debug, Clone, PartialEq)]
pub struct Accepted {
    accept: Accept,
    content_type: Option<MediaType>,
}

impl Accepted {
    /// Parse the `Accept` and `Content-Type` headers from a request.
    pub fn from_request(request: &Request<'_>) -> Self {
        let mut accept_values = Vec::new();
        let mut content_type = None;
        for header in request.headers().iter() {
            if header.name.eq_ignore_ascii_case(b"accept") {
                accept_values.push(String::from_utf8_lossy(header.value).into_owned());
            } else if content_type.is_none() && header.name.eq_ignore_ascii_case(b"content-type") {
                content_type = MediaType::parse(&String::from_utf8_lossy(header.value)).ok();
            }
        }
        Self {
            accept: Accept::from_header_values(accept_values.iter().map(String::as_str)),
            content_type,
        }
    }

    /// The parsed `Accept` header.
    pub fn accept(&self) -> &Accept {
        &self.accept
    }

    /// The parsed `Content-Type` header, when present and valid.
    pub fn content_type(&self) -> Option<&MediaType> {
        self.content_type.as_ref()
    }

    /// Choose the preferred available media type.
    pub fn best_of<'a>(&self, available: &'a [MediaType]) -> Option<&'a MediaType> {
        self.accept.best_of(available)
    }

    /// Append `Vary: Accept` to a negotiated response.
    pub fn vary_accept(&self, response: &mut crate::Response) {
        append_vary_accept(response.headers_mut());
    }
}

/// Append `Vary: Accept` without duplicating an existing Accept entry.
pub fn append_vary_accept(headers: &mut keldstone_http::ResponseHeaders) {
    let exists = headers.iter().any(|(name, value)| {
        *name == header::VARY
            && value.to_str().is_ok_and(|value| {
                value
                    .split(',')
                    .any(|entry| entry.trim().eq_ignore_ascii_case("accept"))
            })
    });
    if !exists {
        headers.append(header::VARY, HeaderValue::from_static("Accept"));
    }
}

/// Build a `406 Not Acceptable` Problem Details response.
pub fn not_acceptable() -> crate::Response {
    let mut response =
        ProblemDetails::new(StatusCode::NOT_ACCEPTABLE, "Not Acceptable").into_response();
    append_vary_accept(response.headers_mut());
    response
}

pub(crate) fn apply_route_constraints(
    request: &Request<'_>,
    extensions: &mut crate::Extensions,
    consumes: &[MediaType],
    produces: &[MediaType],
) -> Result<(), Box<crate::Response>> {
    let accepted = Accepted::from_request(request);
    let has_body = request.body_stream().is_some() || !request.body().is_empty();
    if !consumes.is_empty() && has_body {
        let Some(content_type) = accepted.content_type() else {
            return Err(Box::new(unsupported_media_type()));
        };
        if !consumes.iter().any(|allowed| allowed.matches(content_type)) {
            return Err(Box::new(unsupported_media_type()));
        }
    }
    if !produces.is_empty() && accepted.best_of(produces).is_none() {
        return Err(Box::new(not_acceptable()));
    }
    if !consumes.is_empty() || !produces.is_empty() {
        extensions.insert(accepted);
    }
    Ok(())
}

fn unsupported_media_type() -> crate::Response {
    ProblemDetails::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported Media Type")
        .into_response()
}
