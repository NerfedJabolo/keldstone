//! Notification payload and fan-out handle.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{NotifyError, NotifyResult};

#[cfg(feature = "webhook")]
use crate::webhook::WebhookSender;
#[cfg(feature = "email")]
use keldstone_mail::{Address, Mailer, Message};

/// A channel-neutral notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    /// Email recipients, used by the email channel.
    pub to: Vec<String>,
    /// Subject used by email and Slack text.
    pub subject: String,
    /// Optional plain-text body.
    pub text: Option<String>,
    /// Optional HTML body.
    pub html: Option<String>,
    /// Structured payload delivered to webhooks.
    pub payload: Value,
}

impl Notification {
    /// Create a notification with a JSON payload.
    pub fn new(subject: impl Into<String>, payload: Value) -> Self {
        Self {
            to: Vec::new(),
            subject: subject.into(),
            text: None,
            html: None,
            payload,
        }
    }

    /// Add an email recipient.
    pub fn to(mut self, address: impl Into<String>) -> Self {
        self.to.push(address.into());
        self
    }

    /// Set the plain-text body.
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Set the HTML body.
    pub fn html(mut self, html: impl Into<String>) -> Self {
        self.html = Some(html.into());
        self
    }
}

/// Cloneable notification fan-out handle.
#[derive(Clone, Default)]
pub struct Notifier {
    #[cfg(feature = "email")]
    mailer: Option<Mailer>,
    #[cfg(feature = "webhook")]
    webhook: Option<WebhookSender>,
    #[cfg(feature = "slack")]
    slack: Option<WebhookSender>,
}

impl Notifier {
    /// Create an empty notifier.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an email channel.
    #[cfg(feature = "email")]
    pub fn with_mailer(mut self, mailer: Mailer) -> Self {
        self.mailer = Some(mailer);
        self
    }

    /// Add a signed webhook channel.
    #[cfg(feature = "webhook")]
    pub fn with_webhook(mut self, webhook: WebhookSender) -> Self {
        self.webhook = Some(webhook);
        self
    }

    /// Add a Slack incoming-webhook channel.
    #[cfg(feature = "slack")]
    pub fn with_slack(mut self, webhook_url: impl Into<String>) -> Self {
        self.slack = Some(WebhookSender::new(webhook_url));
        self
    }

    /// Send a notification to every configured channel.
    ///
    /// A failure in one channel does not prevent attempts against the others.
    #[allow(unused_mut, unused_variables)]
    pub async fn notify(&self, notification: &Notification) -> NotifyResult<()> {
        let _ = notification;
        let mut attempted = false;
        let mut failed = false;

        #[cfg(feature = "email")]
        if let Some(mailer) = &self.mailer
            && !notification.to.is_empty()
        {
            attempted = true;
            let mut message = Message::new().subject(notification.subject.clone());
            for recipient in &notification.to {
                message = message.to(Address::new(recipient.clone()));
            }
            message = match &notification.text {
                Some(text) => message.text(text.clone()),
                None => message.text(
                    notification
                        .payload
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| notification.payload.to_string()),
                ),
            };
            if let Some(html) = &notification.html {
                message = message.html(html.clone());
            }
            if mailer.send_now(&message).await.is_err() {
                failed = true;
            }
        }

        #[cfg(feature = "webhook")]
        if let Some(webhook) = &self.webhook {
            attempted = true;
            if webhook.send(&notification.payload).await.is_err() {
                failed = true;
            }
        }

        #[cfg(feature = "slack")]
        if let Some(slack) = &self.slack {
            attempted = true;
            let text = format!(
                "{}: {}",
                notification.subject,
                notification
                    .text
                    .clone()
                    .unwrap_or_else(|| notification.payload.to_string())
            );
            if slack
                .send(&serde_json::json!({ "text": text }))
                .await
                .is_err()
            {
                failed = true;
            }
        }

        if !attempted {
            return Err(NotifyError::new(
                "no notification channel accepted the notification",
            ));
        }
        if failed {
            return Err(NotifyError::new("one or more notification channels failed"));
        }
        Ok(())
    }
}

#[cfg(feature = "jobs")]
impl Notifier {
    /// Enqueue a notification through `keldstone-jobs`.
    pub async fn notify_later(
        &self,
        client: &keldstone_jobs::JobClient,
        notification: Notification,
    ) -> NotifyResult<keldstone_jobs::JobId> {
        client
            .enqueue(crate::jobs::SendNotificationJob { notification })
            .await
            .map_err(|error| NotifyError::new(format!("could not enqueue notification: {error}")))
    }
}
