//! Mail messages, bounded attachments, transports, and queued delivery.
//!
//! The default `memory` feature is intended for tests and local development.
//! SMTP, HTTP, jobs, and template integration are opt-in features. No
//! provider-specific API is hidden behind a misleading universal transport.

mod error;
mod message;
mod transport;

#[cfg(feature = "activity")]
mod activity;

#[cfg(feature = "http")]
mod http;
#[cfg(feature = "jobs")]
mod jobs;
#[cfg(feature = "smtp")]
mod smtp;
#[cfg(feature = "templates")]
mod templates;

#[cfg(feature = "activity")]
pub use activity::{MailActivity, MailSummary};
pub use error::{MailError, MailResult};
pub use message::{Address, Attachment, Message};
pub use transport::{MailTransport, Mailer, MemoryTransport};

#[cfg(feature = "http")]
pub use http::HttpTransport;
#[cfg(feature = "jobs")]
pub use jobs::{SendMailJob, register_mail_worker};
#[cfg(feature = "smtp")]
pub use smtp::{SmtpConfig, SmtpTls, SmtpTransport};
#[cfg(feature = "templates")]
pub use templates::render_template;

#[cfg(test)]
mod tests;
