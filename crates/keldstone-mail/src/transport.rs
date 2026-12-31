//! Transport boundary, mailer validation, and in-memory capture.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::error::{MailError, MailResult};
use crate::message::{Address, Message};

const DEFAULT_MAX_ATTACHMENT_BYTES: usize = 25 * 1024 * 1024;

/// A boxed mail-transport future.
pub type MailTransportFuture<'a> = Pin<Box<dyn Future<Output = MailResult<()>> + Send + 'a>>;

/// A mail delivery transport.
pub trait MailTransport: Send + Sync + 'static {
    /// Deliver one fully prepared message.
    fn send<'a>(&'a self, message: &'a Message) -> MailTransportFuture<'a>;
}

/// Cloneable mailer handle.
#[derive(Clone)]
pub struct Mailer {
    transport: Arc<dyn MailTransport>,
    default_from: Option<Address>,
    max_attachment_bytes: usize,
    #[cfg(feature = "activity")]
    activity: Option<crate::MailActivity>,
}

impl Mailer {
    /// Wrap a transport.
    pub fn new(transport: impl MailTransport) -> Self {
        Self {
            transport: Arc::new(transport),
            default_from: None,
            max_attachment_bytes: DEFAULT_MAX_ATTACHMENT_BYTES,
            #[cfg(feature = "activity")]
            activity: None,
        }
    }

    /// Set the sender used when a message has no `from`.
    pub fn with_default_from(mut self, from: impl Into<Address>) -> Self {
        self.default_from = Some(from.into());
        self
    }

    /// Set the total attachment byte limit.
    pub fn with_max_attachment_bytes(mut self, bytes: usize) -> Self {
        self.max_attachment_bytes = bytes;
        self
    }

    /// Attach a bounded activity recorder; bodies and recipients are excluded.
    #[cfg(feature = "activity")]
    pub fn with_activity(mut self, activity: crate::MailActivity) -> Self {
        self.activity = Some(activity);
        self
    }

    /// Borrow the configured activity recorder.
    #[cfg(feature = "activity")]
    pub fn activity(&self) -> Option<crate::MailActivity> {
        self.activity.clone()
    }

    /// Validate and normalize a message without delivering it.
    pub fn prepare(&self, message: &Message) -> MailResult<Message> {
        let mut prepared = message.clone();
        if prepared.from.is_none() {
            prepared.from = self.default_from.clone();
        }
        validate_message(&prepared, self.max_attachment_bytes)?;
        prepared.headers = deduplicate_headers(prepared.headers);
        Ok(prepared)
    }

    /// Validate and deliver a message immediately.
    pub async fn send_now(&self, message: &Message) -> MailResult<()> {
        let prepared = self.prepare(message)?;
        #[cfg(feature = "tracing")]
        let result = {
            use tracing::Instrument;
            self.transport
                .send(&prepared)
                .instrument(tracing::info_span!("mail.send"))
                .await
        };
        #[cfg(not(feature = "tracing"))]
        let result = self.transport.send(&prepared).await;
        #[cfg(feature = "activity")]
        if let Some(activity) = &self.activity {
            activity.record(&prepared, result.is_ok());
        }
        result
    }

    /// Alias for [`Mailer::send_now`].
    pub async fn send(&self, message: &Message) -> MailResult<()> {
        self.send_now(message).await
    }
}

/// In-memory transport that captures successfully validated messages.
#[derive(Clone)]
pub struct MemoryTransport {
    messages: Arc<Mutex<Vec<Message>>>,
}

impl MemoryTransport {
    /// Create an empty capture transport.
    pub fn new() -> Self {
        Self {
            messages: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Snapshot captured messages.
    pub fn sent(&self) -> Vec<Message> {
        self.messages
            .lock()
            .map(|messages| messages.clone())
            .unwrap_or_default()
    }

    /// Number of captured messages.
    pub fn len(&self) -> usize {
        self.messages
            .lock()
            .map(|messages| messages.len())
            .unwrap_or(0)
    }

    /// Whether nothing has been captured.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Remove and return captured messages.
    pub fn take(&self) -> Vec<Message> {
        self.messages
            .lock()
            .map(|mut messages| std::mem::take(&mut *messages))
            .unwrap_or_default()
    }
}

impl Default for MemoryTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl MailTransport for MemoryTransport {
    fn send<'a>(&'a self, message: &'a Message) -> MailTransportFuture<'a> {
        Box::pin(async move {
            let mut messages = self
                .messages
                .lock()
                .map_err(|_| MailError::new("mail capture transport lock poisoned"))?;
            if messages.len() >= 10_000 {
                return Err(MailError::new("mail capture limit reached"));
            }
            messages.push(message.clone());
            Ok(())
        })
    }
}

pub(crate) fn validate_message(message: &Message, max_attachment_bytes: usize) -> MailResult<()> {
    let from = message
        .from
        .as_ref()
        .ok_or_else(|| MailError::new("message has no sender"))?;
    validate_address(from)?;
    if message.to.is_empty() && message.cc.is_empty() && message.bcc.is_empty() {
        return Err(MailError::new("message has no recipients"));
    }
    for address in message
        .to
        .iter()
        .chain(message.cc.iter())
        .chain(message.bcc.iter())
        .chain(message.reply_to.iter())
    {
        validate_address(address)?;
    }
    if contains_ascii_control(&message.subject) {
        return Err(MailError::new(
            "message subject contains a control character",
        ));
    }
    if message.text.is_none() && message.html.is_none() {
        return Err(MailError::new("message has no text or HTML body"));
    }
    for (name, value) in &message.headers {
        validate_custom_header(name, value)?;
    }
    let mut attachment_bytes = 0_usize;
    for attachment in &message.attachments {
        if attachment.filename.is_empty()
            || attachment.filename.contains('/')
            || attachment.filename.contains('\\')
            || attachment.filename.contains('"')
            || contains_ascii_control(&attachment.filename)
        {
            return Err(MailError::new("attachment filename is invalid"));
        }
        if let Some(content_type) = attachment.content_type.as_deref()
            && !is_valid_content_type(content_type)
        {
            return Err(MailError::new("attachment content type is invalid"));
        }
        attachment_bytes = attachment_bytes
            .checked_add(attachment.data.len())
            .ok_or_else(|| MailError::new("attachment size overflow"))?;
    }
    if attachment_bytes > max_attachment_bytes {
        return Err(MailError::new(
            "attachments exceed the configured size limit",
        ));
    }
    Ok(())
}

fn deduplicate_headers(headers: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut normalized: Vec<(String, String)> = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        if let Some(existing) = normalized
            .iter_mut()
            .find(|(existing_name, _)| existing_name.eq_ignore_ascii_case(&name))
        {
            // Match lettre's header replacement: the first position is kept,
            // while the last name spelling and value win.
            *existing = (name, value);
        } else {
            normalized.push((name, value));
        }
    }
    normalized
}

/// Validate a custom header pair before it reaches a transport.
///
/// Header names are case-insensitive and limited to the conservative
/// alphanumeric/hyphen form accepted by this crate. Names that overlap with
/// headers derived from typed message fields or managed by the MIME/envelope
/// layer are rejected so a custom header cannot shadow or duplicate them.
pub(crate) fn validate_custom_header(name: &str, value: &str) -> MailResult<()> {
    if name.is_empty()
        || name.len() > 76
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(MailError::new("message header name is invalid"));
    }
    if is_reserved_header_name(name) {
        return Err(MailError::new(
            "message header name is reserved for a message field",
        ));
    }
    if contains_ascii_control(value) {
        return Err(MailError::new(
            "message header value contains a control character",
        ));
    }
    Ok(())
}

fn is_reserved_header_name(name: &str) -> bool {
    const RESERVED_HEADER_NAMES: &[&str] = &[
        "from",
        "sender",
        "to",
        "cc",
        "bcc",
        "reply-to",
        "subject",
        "mime-version",
        "content-type",
        "content-transfer-encoding",
        "content-disposition",
        "return-path",
        "date",
        "message-id",
        "received",
    ];
    RESERVED_HEADER_NAMES
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

fn validate_address(address: &Address) -> MailResult<()> {
    if address.email.is_empty()
        || address.email.len() > 320
        || contains_ascii_control(&address.email)
        || address.email.bytes().any(|byte| byte.is_ascii_whitespace())
        || !is_plausible_email(&address.email)
    {
        return Err(MailError::new("mail address is invalid"));
    }
    if address.name.as_deref().is_some_and(contains_ascii_control) {
        return Err(MailError::new(
            "mail display name contains a control character",
        ));
    }
    Ok(())
}

fn is_plausible_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    // Reject address-list delimiters and quoting characters. This crate does
    // not support RFC 5322 comments or quoted local parts, and rejecting them
    // keeps validation aligned across memory, HTTP, and SMTP transports.
    !email.bytes().any(|byte| {
        matches!(
            byte,
            b'<' | b'>' | b',' | b';' | b':' | b'"' | b'(' | b')' | b'[' | b']' | b'\\'
        )
    })
}

fn is_valid_content_type(value: &str) -> bool {
    if contains_ascii_control(value) || !value.is_ascii() {
        return false;
    }
    let value = value.trim();
    let mut parts = split_content_type(value);
    let Some(media_type) = parts.next() else {
        return false;
    };
    let Some((kind, subtype)) = media_type.split_once('/') else {
        return false;
    };
    if !is_mime_token(kind) || !is_mime_token(subtype) {
        return false;
    }
    for parameter in parts {
        let parameter = parameter.trim_start();
        if parameter.is_empty() {
            return false;
        }
        let Some((name, raw_value)) = parameter.split_once('=') else {
            return false;
        };
        if !is_mime_token(name) {
            return false;
        }
        if raw_value.is_empty() {
            return false;
        }
        if raw_value.starts_with('"') {
            if raw_value.len() < 2 || !raw_value.ends_with('"') {
                return false;
            }
            if !is_valid_quoted_string(&raw_value[1..raw_value.len() - 1]) {
                return false;
            }
        } else if !is_mime_token(raw_value) {
            return false;
        }
    }
    true
}

fn split_content_type(value: &str) -> std::vec::IntoIter<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        if in_quotes {
            current.push(character);
            if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_quotes = false;
            }
        } else if character == '"' {
            in_quotes = true;
            current.push(character);
        } else if character == ';' {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(character);
        }
    }
    if in_quotes || escaped {
        // An unterminated quoted string is not a valid content type. Push a
        // sentinel that the parameter validation will reject.
        parts.push(String::new());
    } else {
        parts.push(current);
    }
    parts.into_iter()
}

fn is_mime_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_graphic()
                && !matches!(
                    byte,
                    b'(' | b')'
                        | b'<'
                        | b'>'
                        | b'@'
                        | b','
                        | b';'
                        | b':'
                        | b'\\'
                        | b'"'
                        | b'/'
                        | b'['
                        | b']'
                        | b'?'
                        | b'='
                )
        })
}

fn is_valid_quoted_string(inner: &str) -> bool {
    let mut escaped = false;
    for character in inner.chars() {
        if character.is_ascii_control() {
            return false;
        }
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == '"' {
            return false;
        }
    }
    !escaped
}

fn contains_ascii_control(value: &str) -> bool {
    value.bytes().any(|byte| byte.is_ascii_control())
}
