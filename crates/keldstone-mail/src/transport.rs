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
    if contains_line_break(&message.subject) {
        return Err(MailError::new("message subject contains a line break"));
    }
    if message.text.is_none() && message.html.is_none() {
        return Err(MailError::new("message has no text or HTML body"));
    }
    for (name, value) in &message.headers {
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return Err(MailError::new("message header name is invalid"));
        }
        if contains_line_break(value) {
            return Err(MailError::new("message header value contains a line break"));
        }
    }
    let mut attachment_bytes = 0_usize;
    for attachment in &message.attachments {
        if attachment.filename.is_empty()
            || attachment.filename.contains('/')
            || attachment.filename.contains('\\')
            || contains_line_break(&attachment.filename)
        {
            return Err(MailError::new("attachment filename is invalid"));
        }
        if attachment
            .content_type
            .as_deref()
            .is_some_and(contains_line_break)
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

fn validate_address(address: &Address) -> MailResult<()> {
    if address.email.is_empty()
        || address.email.len() > 320
        || contains_line_break(&address.email)
        || address
            .email
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        || !address.email.contains('@')
    {
        return Err(MailError::new("mail address is invalid"));
    }
    if address.name.as_deref().is_some_and(contains_line_break) {
        return Err(MailError::new("mail display name contains a line break"));
    }
    Ok(())
}

fn contains_line_break(value: &str) -> bool {
    value.contains(['\r', '\n'])
}
