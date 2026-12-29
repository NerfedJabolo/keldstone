//! Bounded, metadata-only mail activity for development panels.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::Message;

/// One safe mail summary. Bodies, recipients, attachments, and headers are
/// deliberately excluded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailSummary {
    pub subject: String,
    pub to_count: usize,
    pub cc_count: usize,
    pub bcc_count: usize,
    pub attachment_count: usize,
    pub has_html: bool,
    pub delivered: bool,
    pub timestamp: u64,
}

/// Bounded in-memory recent-mail summaries.
#[derive(Debug, Clone)]
pub struct MailActivity {
    entries: Arc<Mutex<VecDeque<MailSummary>>>,
    capacity: usize,
}

impl MailActivity {
    /// Create an activity buffer with a clamped capacity.
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: Arc::new(Mutex::new(VecDeque::new())),
            capacity: capacity.clamp(1, 1024),
        }
    }

    /// Capacity of the ring buffer.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn record(&self, message: &Message, delivered: bool) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        entries.push_back(MailSummary {
            subject: message.subject.clone(),
            to_count: message.to.len(),
            cc_count: message.cc.len(),
            bcc_count: message.bcc.len(),
            attachment_count: message.attachments.len(),
            has_html: message.html.is_some(),
            delivered,
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        });
        while entries.len() > self.capacity {
            entries.pop_front();
        }
    }

    /// Snapshot summaries, newest first.
    pub fn entries(&self) -> Vec<MailSummary> {
        self.entries
            .lock()
            .map(|entries| entries.iter().rev().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Message;

    #[test]
    fn summaries_are_bounded_and_exclude_bodies() {
        let activity = MailActivity::new(1);
        let message = Message::new()
            .to("recipient@example.com")
            .subject("Subject")
            .text("body-text")
            .html("<p>body-html</p>");
        activity.record(&message, true);
        let entries = activity.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].subject, "Subject");
        assert_eq!(entries[0].to_count, 1);
        assert!(entries[0].has_html);
        assert!(entries[0].delivered);
        let text = format!("{entries:?}");
        assert!(!text.contains("body-text"));
        assert!(!text.contains("body-html"));
        assert!(!text.contains("recipient@example.com"));
        activity.record(&message, false);
        assert_eq!(activity.entries().len(), 1);
        assert!(!activity.entries()[0].delivered);
    }
}
