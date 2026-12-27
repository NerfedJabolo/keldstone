//! SMTP delivery through lettre with rustls.

use std::str::FromStr;

use lettre::message::header::{ContentDisposition, ContentTransferEncoding, ContentType};
use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message as LettreMessage, Tokio1Executor};

use crate::error::{MailError, MailResult};
use crate::message::{Address, Message};
use crate::transport::{MailTransport, MailTransportFuture};

/// SMTP TLS mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpTls {
    /// Opportunity or explicit STARTTLS on the chosen port.
    StartTls,
    /// Implicit TLS (usually port 465).
    Implicit,
    /// Cleartext SMTP; only use on a trusted local network.
    None,
}

/// SMTP connection settings. The password is redacted from debug output.
#[derive(Clone)]
pub struct SmtpConfig {
    /// SMTP host.
    pub host: String,
    /// Optional port override.
    pub port: Option<u16>,
    /// Optional username.
    pub username: Option<String>,
    /// Optional password.
    pub password: Option<String>,
    /// TLS mode.
    pub tls: SmtpTls,
}

impl std::fmt::Debug for SmtpConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SmtpConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("tls", &self.tls)
            .finish()
    }
}

impl SmtpConfig {
    /// Create a STARTTLS configuration for a host.
    pub fn new(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port: None,
            username: None,
            password: None,
            tls: SmtpTls::StartTls,
        }
    }

    /// Set an explicit port.
    pub fn port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// Set credentials.
    pub fn credentials(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self.password = Some(password.into());
        self
    }

    /// Set the TLS mode.
    pub fn tls(mut self, tls: SmtpTls) -> Self {
        self.tls = tls;
        self
    }
}

/// Async SMTP transport.
#[derive(Clone)]
pub struct SmtpTransport {
    inner: AsyncSmtpTransport<Tokio1Executor>,
}

impl SmtpTransport {
    /// Build a transport from configuration.
    pub fn new(config: SmtpConfig) -> MailResult<Self> {
        let builder = match config.tls {
            SmtpTls::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&config.host)
                .map_err(|error| MailError::new(format!("invalid SMTP configuration: {error}")))?,
            SmtpTls::Implicit => AsyncSmtpTransport::<Tokio1Executor>::relay(&config.host)
                .map_err(|error| MailError::new(format!("invalid SMTP configuration: {error}")))?,
            SmtpTls::None => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&config.host),
        };
        let builder = config
            .port
            .map_or(builder.clone(), |port| builder.port(port));
        let builder = if let Some(username) = config.username {
            builder.credentials(Credentials::new(
                username,
                config.password.unwrap_or_default(),
            ))
        } else {
            builder
        };
        Ok(Self {
            inner: builder.build(),
        })
    }
}

impl MailTransport for SmtpTransport {
    fn send<'a>(&'a self, message: &'a Message) -> MailTransportFuture<'a> {
        Box::pin(async move {
            let email = to_lettre_message(message)?;
            self.inner
                .send(email)
                .await
                .map_err(|error| MailError::new(format!("SMTP delivery failed: {error}")))?;
            Ok(())
        })
    }
}

fn to_lettre_message(message: &Message) -> MailResult<LettreMessage> {
    let from = message
        .from
        .as_ref()
        .ok_or_else(|| MailError::new("message has no sender"))?;
    let mut builder = LettreMessage::builder()
        .from(to_mailbox(from)?)
        .subject(message.subject.clone());
    for address in &message.to {
        builder = builder.to(to_mailbox(address)?);
    }
    for address in &message.cc {
        builder = builder.cc(to_mailbox(address)?);
    }
    for address in &message.bcc {
        builder = builder.bcc(to_mailbox(address)?);
    }
    for address in &message.reply_to {
        builder = builder.reply_to(to_mailbox(address)?);
    }

    let body_part = match (&message.text, &message.html) {
        (Some(text), Some(html)) => MultiPart::alternative()
            .singlepart(
                SinglePart::builder()
                    .header(ContentType::TEXT_PLAIN)
                    .body(text.clone()),
            )
            .singlepart(
                SinglePart::builder()
                    .header(ContentType::TEXT_HTML)
                    .body(html.clone()),
            ),
        (Some(text), None) => {
            let part = SinglePart::builder()
                .header(ContentType::TEXT_PLAIN)
                .body(text.clone());
            return builder
                .singlepart(part)
                .map_err(|error| MailError::new(format!("could not build mail message: {error}")));
        }
        (None, Some(html)) => {
            let part = SinglePart::builder()
                .header(ContentType::TEXT_HTML)
                .body(html.clone());
            return builder
                .singlepart(part)
                .map_err(|error| MailError::new(format!("could not build mail message: {error}")));
        }
        (None, None) => return Err(MailError::new("message has no text or HTML body")),
    };

    if message.attachments.is_empty() {
        return builder
            .multipart(body_part)
            .map_err(|error| MailError::new(format!("could not build mail message: {error}")));
    }
    let mut mixed = MultiPart::mixed().multipart(body_part);
    for attachment in &message.attachments {
        let content_type = attachment
            .content_type
            .as_deref()
            .and_then(|value| ContentType::from_str(value).ok())
            .unwrap_or_else(|| {
                ContentType::from_str("application/octet-stream")
                    .expect("application/octet-stream is a valid content type")
            });
        let part = SinglePart::builder()
            .header(content_type)
            .header(ContentTransferEncoding::Base64)
            .header(ContentDisposition::attachment(&attachment.filename))
            .body(attachment.data.clone());
        mixed = mixed.singlepart(part);
    }
    builder
        .multipart(mixed)
        .map_err(|error| MailError::new(format!("could not build mail message: {error}")))
}

fn to_mailbox(address: &Address) -> MailResult<Mailbox> {
    let email = address
        .email
        .parse()
        .map_err(|_| MailError::new("mail address is invalid"))?;
    Ok(Mailbox::new(address.name.clone(), email))
}
