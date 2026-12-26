//! What a clicked notification asks the PR Inbox to show.

use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// Sent with an [`InboxTarget`] when a notification was clicked, for a PR Inbox
/// already on screen (its window, or its tab in the main one).
const FOCUS_EVENT: &str = "pr-inbox-focus";
/// How long a PR Inbox that has to be opened can take to ask for its target.
const TTL: Duration = Duration::from_secs(60);
/// The same when its window exists: it got [`FOCUS_EVENT`], unless it is only
/// just loading. Short, so the next time it opens it doesn't jump there again.
const TTL_OPEN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxTab {
    /// The PRs the user was asked to review.
    Asked,
    /// The user's own PRs.
    Mine,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InboxTarget {
    pub tab: InboxTab,
    /// PR to show in it (`owner/repo#number`, lowercased).
    pub key: Option<String>,
}

/// The latest target, until it is taken or expires.
struct Slot(Mutex<Option<(InboxTarget, Instant)>>);

static SLOT: Slot = Slot(Mutex::new(None));

impl Slot {
    fn set(&self, target: InboxTarget, window_open: bool, now: Instant) {
        if let Ok(mut slot) = self.0.lock() {
            *slot = Some((target, now + if window_open { TTL_OPEN } else { TTL }));
        }
    }

    fn take(&self, now: Instant) -> Option<InboxTarget> {
        let (target, until) = self.0.lock().ok()?.take()?;
        (now < until).then_some(target)
    }
}

/// Show the PR Inbox at `target` (notification click).
pub fn open_at(app: &AppHandle, target: InboxTarget) {
    let window_open = app.get_webview_window(super::WINDOW_LABEL).is_some();
    SLOT.set(target.clone(), window_open, Instant::now());
    super::open_window(app);
    let _ = app.emit(FOCUS_EVENT, target);
}

/// The target of the notification just clicked, once.
#[tauri::command]
pub fn take_pr_inbox_target() -> Option<InboxTarget> {
    SLOT.take(Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mine() -> InboxTarget {
        InboxTarget {
            tab: InboxTab::Mine,
            key: Some("org/repo#1".into()),
        }
    }

    fn asked() -> InboxTarget {
        InboxTarget {
            tab: InboxTab::Asked,
            key: None,
        }
    }

    #[test]
    fn shape() {
        assert_eq!(json!(mine()), json!({ "tab": "mine", "key": "org/repo#1" }));
        assert_eq!(json!(asked()), json!({ "tab": "asked", "key": null }));
    }

    #[test]
    fn the_latest_target_is_taken_once() {
        let (slot, now) = (Slot(Mutex::new(None)), Instant::now());
        slot.set(mine(), false, now);
        slot.set(asked(), false, now);
        assert_eq!(slot.take(now), Some(asked()));
        assert_eq!(slot.take(now), None);
    }

    #[test]
    fn an_old_target_is_dropped() {
        let (slot, now) = (Slot(Mutex::new(None)), Instant::now());
        for (window_open, late) in [(false, 60), (true, 5)] {
            slot.set(mine(), window_open, now);
            assert_eq!(slot.take(now + Duration::from_secs(late - 1)), Some(mine()));
            slot.set(mine(), window_open, now);
            assert_eq!(slot.take(now + Duration::from_secs(late)), None);
        }
    }
}
