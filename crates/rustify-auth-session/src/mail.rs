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
}

/// Boxed auth-mail future.
pub type AuthMailFuture<'a> = Pin<Box<dyn Future<Output = AuthResult<()>> + Send + 'a>>;

/// Sends authentication emails.
pub trait AuthMailer: Send + Sync + 'static {
    /// Deliver one email.
    fn send<'a>(&'a self, email: AuthEmail) -> AuthMailFuture<'a>;
}

/// A mailer backed by `rustify-mail`.
#[cfg(feature = "mail")]
#[derive(Clone)]
pub struct MailAuthMailer {
    mailer: rustify_mail::Mailer,
}

#[cfg(feature = "mail")]
impl MailAuthMailer {
    /// Wrap a configured `rustify-mail` mailer.
    pub fn new(mailer: rustify_mail::Mailer) -> Self {
        Self { mailer }
    }
}

#[cfg(feature = "mail")]
impl AuthMailer for MailAuthMailer {
    fn send<'a>(&'a self, email: AuthEmail) -> AuthMailFuture<'a> {
        let mailer = self.mailer.clone();
        Box::pin(async move {
            let message = rustify_mail::Message::new()
                .to(email.to)
                .subject(email.subject)
                .text(email.text);
            mailer.send_now(&message).await.map_err(|_| {
                crate::error::AuthError::internal("authentication email delivery failed")
            })
        })
    }
}

pub(crate) type SharedMailer = Arc<dyn AuthMailer>;
