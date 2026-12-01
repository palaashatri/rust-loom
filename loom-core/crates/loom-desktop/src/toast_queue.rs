//! Bounded non-blocking toast notification queue with auto-dismiss TTL.

use std::time::{Duration, Instant};

/// Maximum number of simultaneous visible toasts.
pub const MAX_VISIBLE_TOASTS: usize = 3;

/// Default auto-dismiss duration for transient notifications.
pub const DEFAULT_TOAST_TTL: Duration = Duration::from_secs(4);

/// One active toast entry in [`ToastQueue`].
#[derive(Debug, Clone)]
pub struct ToastEntry {
    /// Monotonic identifier used for manual dismissal.
    pub id: i32,
    /// User-facing notification text.
    pub message: String,
    /// Visual intent (`"info"`, `"success"`, `"warning"`, `"danger"`).
    pub intent: String,
    /// Timestamp when the toast expires.
    pub expires_at: Instant,
}

/// Bounded queue of active toast notifications.
#[derive(Debug, Default)]
pub struct ToastQueue {
    next_id: i32,
    entries: Vec<ToastEntry>,
}

impl ToastQueue {
    /// Creates an empty [`ToastQueue`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Pushes a new toast notification, evicting the oldest if at capacity.
    pub fn push(&mut self, message: impl Into<String>, intent: impl Into<String>) -> i32 {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        if self.entries.len() >= MAX_VISIBLE_TOASTS {
            self.entries.remove(0);
        }
        self.entries.push(ToastEntry {
            id,
            message: message.into(),
            intent: intent.into(),
            expires_at: Instant::now() + DEFAULT_TOAST_TTL,
        });
        id
    }

    /// Dismisses the toast with `id`, returning `true` if one was removed.
    pub fn dismiss(&mut self, id: i32) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        self.entries.len() != before
    }

    /// Removes all expired toasts, returning `true` if any were removed.
    pub fn prune_expired(&mut self, now: Instant) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.expires_at > now);
        self.entries.len() != before
    }

    /// Returns the currently active toast entries.
    pub fn entries(&self) -> &[ToastEntry] {
        &self.entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_queue_caps_at_three_and_dismisses() {
        let mut queue = ToastQueue::new();
        let id1 = queue.push("One", "info");
        let _id2 = queue.push("Two", "success");
        let id3 = queue.push("Three", "warning");
        let id4 = queue.push("Four", "danger");
        assert_eq!(queue.entries().len(), 3);
        assert!(queue.entries().iter().all(|e| e.id != id1));
        assert!(queue.dismiss(id3));
        assert_eq!(queue.entries().len(), 2);
        assert!(queue.prune_expired(Instant::now() + Duration::from_secs(10)));
        assert!(queue.entries().is_empty());
        assert!(!queue.dismiss(id4));
    }
}
