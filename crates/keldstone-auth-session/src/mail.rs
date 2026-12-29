//! Email delivery boundary used by verification, reset, and magic links.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use crate::error::AuthResult;

/// A plain-text authentication email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthEmail {
    /// Recipient address.
    pub to: String,
    /// Subject line.
    pub subject: String,
    /// Text body.
    pub text: String,
    /// Optional HTML body.
    pub html: Option<String>,
}

impl AuthEmail {
    /// Add an HTML body alongside the plain-text body.
    pub fn with_html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }
}

/// The purpose of an authentication email.
///
/// Step-up verification links reuse [`AuthEmailKind::MagicLink`] and point at
/// the distinct `/auth/step-up/magic-link` flow. The public enum is kept
/// stable for compatibility; custom [`AuthEmailTemplates`] implementations can
/// inspect the action URL to render step-up-specific copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthEmailKind {
    /// Verify the recipient's email address.
    EmailVerification,
    /// Reset the recipient's password.
    PasswordReset,
    /// A magic sign-in link.
    MagicLink,
}

impl AuthEmailKind {
    /// Message-catalog key for the subject line.
    pub const fn subject_key(self) -> &'static str {
        match self {
            Self::EmailVerification => "auth.email.verify.subject",
            Self::PasswordReset => "auth.email.reset.subject",
            Self::MagicLink => "auth.email.magic_link.subject",
        }
    }

    /// Message-catalog key for the plain-text body.
    ///
    /// The body receives one placeholder, `{url}`, containing the complete
    /// action URL.
    pub const fn body_key(self) -> &'static str {
        match self {
            Self::EmailVerification => "auth.email.verify.body",
            Self::PasswordReset => "auth.email.reset.body",
            Self::MagicLink => "auth.email.magic_link.body",
        }
    }
}

/// Rendered subject and plain-text body for one authentication email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthEmailContent {
    /// Subject line.
    pub subject: String,
    /// Plain-text body.
    pub text: String,
}

impl AuthEmailContent {
    /// Construct rendered email content.
    pub fn new(subject: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            subject: subject.into(),
            text: text.into(),
        }
    }
}

/// Renders authentication email content before delivery.
///
/// The built-in renderer ignores the locale and keeps the historical English
/// copy. Install a custom renderer with
/// [`AuthService::with_email_templates`](crate::AuthService::with_email_templates),
/// or enable the optional `i18n` feature and use
/// `AuthService::with_i18n`.
pub trait AuthEmailTemplates: Send + Sync + 'static {
    /// Render the subject and plain-text body for one email.
    ///
    /// `url` is the complete action URL (the configured public URL plus the
    /// token query). `locale` is the negotiated request locale, when available.
    fn render(&self, kind: AuthEmailKind, locale: Option<&str>, url: &str) -> AuthEmailContent;
}

/// Render the default English email content used when no templates are set.
pub(crate) fn default_email(kind: AuthEmailKind, url: &str) -> AuthEmailContent {
    match kind {
        AuthEmailKind::EmailVerification => AuthEmailContent::new(
            "Verify your email",
            format!("Open {url} to verify this address."),
        ),
        AuthEmailKind::PasswordReset => AuthEmailContent::new(
            "Reset your password",
            format!("Open {url} to reset this password."),
        ),
        AuthEmailKind::MagicLink => {
            AuthEmailContent::new("Your sign-in link", format!("Open {url} to sign in."))
        }
    }
}

/// Boxed auth-mail future.
pub type AuthMailFuture<'a> = Pin<Box<dyn Future<Output = AuthResult<()>> + Send + 'a>>;

/// Sends authentication emails.
pub trait AuthMailer: Send + Sync + 'static {
    /// Deliver one email.
    fn send<'a>(&'a self, email: AuthEmail) -> AuthMailFuture<'a>;
}

/// A mailer backed by `keldstone-mail`.
#[cfg(feature = "mail")]
#[derive(Clone)]
pub struct MailAuthMailer {
    mailer: keldstone_mail::Mailer,
}

#[cfg(feature = "mail")]
impl MailAuthMailer {
    /// Wrap a configured `keldstone-mail` mailer.
    pub fn new(mailer: keldstone_mail::Mailer) -> Self {
        Self { mailer }
    }
}

#[cfg(feature = "mail")]
impl AuthMailer for MailAuthMailer {
    fn send<'a>(&'a self, email: AuthEmail) -> AuthMailFuture<'a> {
        let mailer = self.mailer.clone();
        Box::pin(async move {
            let mut message = keldstone_mail::Message::new()
                .to(email.to)
                .subject(email.subject)
                .text(email.text);
            if let Some(html) = email.html {
                message = message.html(html);
            }
            mailer.send_now(&message).await.map_err(|_| {
                crate::error::AuthError::internal("authentication email delivery failed")
            })
        })
    }
}

/// Render the plain-text auth email as a small safe HTML body.
pub(crate) fn text_to_html(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    let mut html = String::from("<div style=\"font-family:sans-serif;line-height:1.5\">");
    for line in escaped.lines() {
        html.push_str("<p>");
        let mut first = true;
        for word in line.split_whitespace() {
            if !first {
                html.push(' ');
            }
            first = false;
            if word.starts_with("http://") || word.starts_with("https://") {
                html.push_str(&format!("<a href=\"{word}\">{word}</a>"));
            } else {
                html.push_str(word);
            }
        }
        html.push_str("</p>");
    }
    html.push_str("</div>");
    html
}

pub(crate) type SharedMailer = Arc<dyn AuthMailer>;

pub(crate) type SharedEmailTemplates = Arc<dyn AuthEmailTemplates>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_email_content_keeps_the_existing_english_copy() {
        let verify = default_email(
            AuthEmailKind::EmailVerification,
            "https://example.test/auth/verify-email?token=t",
        );
        assert_eq!(verify.subject, "Verify your email");
        assert_eq!(
            verify.text,
            "Open https://example.test/auth/verify-email?token=t to verify this address."
        );

        let reset = default_email(
            AuthEmailKind::PasswordReset,
            "https://example.test/auth/password/reset?token=t",
        );
        assert_eq!(reset.subject, "Reset your password");
        assert_eq!(
            reset.text,
            "Open https://example.test/auth/password/reset?token=t to reset this password."
        );

        let magic = default_email(
            AuthEmailKind::MagicLink,
            "https://example.test/auth/magic-link?token=t",
        );
        assert_eq!(magic.subject, "Your sign-in link");
        assert_eq!(
            magic.text,
            "Open https://example.test/auth/magic-link?token=t to sign in."
        );
    }
}
