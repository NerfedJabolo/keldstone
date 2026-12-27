//! Notification fan-out for email, signed webhooks, and Slack.
//!
//! Channels are opt-in features. `Notifier` sends to every configured channel
//! and reports whether at least one channel accepted the notification.

mod error;
mod notification;

#[cfg(feature = "jobs")]
mod jobs;
#[cfg(feature = "webhook")]
mod webhook;

pub use error::{NotifyError, NotifyResult};
pub use notification::{Notification, Notifier};

#[cfg(feature = "jobs")]
pub use jobs::{SendNotificationJob, register_notification_worker};
#[cfg(feature = "webhook")]
pub use webhook::{WebhookSender, sign_webhook, verify_webhook_signature};

#[cfg(all(test, feature = "webhook"))]
mod tests;
