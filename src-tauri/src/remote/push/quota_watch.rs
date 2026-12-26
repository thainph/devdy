//! Quota alerts ([`PushKind::Quota`](super::coalesce::PushKind::Quota)): tell
//! the phone when a plan window (5h or weekly) of a Claude account or Codex
//! crosses the warning line, runs out, or resets after either.
//!
//! The dispatcher ticks [`run`] once a minute; it reads the stored snapshots
//! (no probe — the numbers come in with runs and the desktop's own probes) and
//! hands them to the pure [`QuotaTracker`], which decides what is news. A
//! reset is noticed by time alone (the window's reset instant passing), which
//! is why this polls instead of waiting for a new snapshot.
//!
//! What it never does: alert on what it saw first (opening Remote Control is
//! not news), flap around the line (a level only drops back once well below
//! it, or on a reset), or repeat itself within [`COOLDOWN`]. The payload is the
//! account label, the % and the window — nothing about any run.

use super::coalesce::{compose_quota, PushMessage};
use super::PushHub;
use crate::commands::stats::{PlanWindowStatus, PlanWindowsStatus};
use crate::db::Db;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// How often the stored numbers are looked at.
pub const TICK: Duration = Duration::from_secs(60);
/// The same alert for the same window is not repeated within this.
pub const COOLDOWN: Duration = Duration::from_secs(30 * 60);
/// A warning re-arms only once the window falls this far below the line.
pub const HYSTERESIS: i64 = 5;
/// The badge's warning line (`stats::PLAN_DISPLAY_WARN_PERCENT`).
const WARN_AT: i64 = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Ok,
    Warning,
    Over,
}

/// One window of one account, as last stored.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Unique per account + window (e.g. `plan_usage:abc/5h`).
    pub key: String,
    pub account: String,
    /// `5h` | `week`.
    pub window: &'static str,
    pub percent: i64,
    pub level: Level,
    pub reset: Option<String>,
    pub rolled_over: bool,
}

impl Reading {
    pub fn from_window(
        snapshot_key: &str,
        account: &str,
        window: &'static str,
        w: &PlanWindowStatus,
    ) -> Reading {
        let level = if w.is_over {
            Level::Over
        } else if w.is_warning {
            Level::Warning
        } else {
            Level::Ok
        };
        Reading {
            key: format!("{snapshot_key}/{window}"),
            account: account.to_string(),
            window,
            percent: w.percent,
            level,
            reset: w.reset.clone(),
            rolled_over: w.rolled_over,
        }
    }
}

/// Both windows of one account as readings.
pub fn readings_of(snapshot_key: &str, account: &str, w: &PlanWindowsStatus) -> Vec<Reading> {
    [("5h", &w.five_hour), ("week", &w.week)]
        .into_iter()
        .filter_map(|(win, v)| {
            v.as_ref()
                .map(|v| Reading::from_window(snapshot_key, account, win, v))
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlertKind {
    Warning,
    Over,
    Reset,
}

impl AlertKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AlertKind::Warning => "warning",
            AlertKind::Over => "over",
            AlertKind::Reset => "reset",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub account: String,
    pub window: &'static str,
    pub percent: i64,
    pub kind: AlertKind,
}

impl Alert {
    pub fn message(&self) -> PushMessage {
        PushMessage::quota(&self.account, self.percent, self.window, self.kind.as_str())
    }
}

#[derive(Debug)]
struct Track {
    level: Level,
    reset: Option<String>,
    sent: HashMap<AlertKind, Instant>,
}

/// Remembers each window's level between ticks and turns changes into alerts.
#[derive(Debug, Default)]
pub struct QuotaTracker {
    seen: HashMap<String, Track>,
}

impl QuotaTracker {
    pub fn observe(&mut self, readings: &[Reading], now: Instant) -> Vec<Alert> {
        let mut alerts = Vec::new();
        // A window no longer reported (account removed) is forgotten.
        self.seen
            .retain(|k, _| readings.iter().any(|r| &r.key == k));
        for r in readings {
            let Some(t) = self.seen.get_mut(&r.key) else {
                // First sight: a baseline, not news.
                self.seen.insert(
                    r.key.clone(),
                    Track {
                        level: r.level,
                        reset: r.reset.clone(),
                        sent: HashMap::new(),
                    },
                );
                continue;
            };
            let window_renewed =
                r.rolled_over || (r.reset.is_some() && r.reset != t.reset && r.level < t.level);
            let kind = if r.level > t.level {
                t.level = r.level;
                Some(if r.level == Level::Over {
                    AlertKind::Over
                } else {
                    AlertKind::Warning
                })
            } else if r.level < t.level && window_renewed {
                let was = t.level;
                t.level = r.level;
                (was >= Level::Warning).then_some(AlertKind::Reset)
            } else {
                if r.level < t.level && r.percent < WARN_AT - HYSTERESIS {
                    // Well below the line again (a lower reading, not a reset):
                    // re-arm quietly.
                    t.level = r.level;
                }
                None
            };
            t.reset = r.reset.clone();
            let Some(kind) = kind else { continue };
            let recent = t
                .sent
                .get(&kind)
                .is_some_and(|at| now.saturating_duration_since(*at) < COOLDOWN);
            if recent {
                continue;
            }
            t.sent.insert(kind, now);
            alerts.push(Alert {
                account: r.account.clone(),
                window: r.window,
                percent: r.percent,
                kind,
            });
        }
        alerts
    }
}

/// Every window of every account, from the stored snapshots.
async fn read_all(db: &Db) -> Vec<Reading> {
    use sqlx::Row;
    let rows = sqlx::query(
        "SELECT id, label FROM claude_accounts ORDER BY is_default DESC, label COLLATE NOCASE ASC",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let mut accounts: Vec<(String, String)> = rows
        .iter()
        .map(|r| {
            let id: String = r.get("id");
            (
                crate::commands::stats::claude_plan_usage_key(Some(&id)),
                r.get("label"),
            )
        })
        .collect();
    if accounts.is_empty() {
        accounts.push(("plan_usage".into(), "Claude".into()));
    }
    accounts.push(("plan_usage_codex".into(), "Codex".into()));
    let mut out = Vec::new();
    for (key, label) in accounts {
        let w = crate::commands::stats::plan_windows_status(db, &key).await;
        out.extend(readings_of(&key, &label, &w));
    }
    out
}

/// The worker: one look per tick from the dispatcher; ends with it.
pub async fn run(hub: PushHub, db: Db, mut ticks: mpsc::UnboundedReceiver<()>) {
    let mut tracker = QuotaTracker::default();
    while ticks.recv().await.is_some() {
        let alerts = tracker.observe(&read_all(&db).await, Instant::now());
        // On screen the phone shows quota live; at the desk the badge does.
        if alerts.is_empty() || hub.is_suppressed() || hub.desktop_in_use() {
            continue;
        }
        for a in alerts {
            let msg = a.message();
            super::send_all(&hub, &db, |events| compose_quota(&msg, events)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(pct: i64, reset: &str) -> Reading {
        let level = if pct >= 100 {
            Level::Over
        } else if pct >= WARN_AT {
            Level::Warning
        } else {
            Level::Ok
        };
        Reading {
            key: "plan_usage:a/5h".into(),
            account: "work".into(),
            window: "5h",
            percent: pct,
            level,
            reset: Some(reset.into()),
            rolled_over: false,
        }
    }

    fn kinds(a: &[Alert]) -> Vec<AlertKind> {
        a.iter().map(|a| a.kind).collect()
    }

    #[test]
    fn the_first_reading_is_a_baseline() {
        let mut t = QuotaTracker::default();
        assert!(t.observe(&[r(95, "R1")], Instant::now()).is_empty());
    }

    #[test]
    fn crossing_the_line_then_running_out_then_resetting() {
        let t0 = Instant::now();
        let mut t = QuotaTracker::default();
        t.observe(&[r(60, "R1")], t0);
        let a = t.observe(&[r(81, "R1")], t0 + TICK);
        assert_eq!(
            a,
            vec![Alert {
                account: "work".into(),
                window: "5h",
                percent: 81,
                kind: AlertKind::Warning
            }]
        );
        assert!(
            t.observe(&[r(90, "R1")], t0 + TICK * 2).is_empty(),
            "still warning"
        );
        assert_eq!(
            kinds(&t.observe(&[r(100, "R1")], t0 + TICK * 3)),
            vec![AlertKind::Over]
        );
        // The window rolled over: its reset passed.
        let rolled = Reading {
            rolled_over: true,
            percent: 0,
            level: Level::Ok,
            ..r(0, "R1")
        };
        let a = t.observe(&[rolled], t0 + TICK * 4);
        assert_eq!(kinds(&a), vec![AlertKind::Reset]);
        assert_eq!(a[0].percent, 0);
    }

    #[test]
    fn a_new_window_seen_through_a_fresh_snapshot_counts_as_a_reset() {
        let t0 = Instant::now();
        let mut t = QuotaTracker::default();
        t.observe(&[r(85, "R1")], t0);
        assert_eq!(
            kinds(&t.observe(&[r(3, "R2")], t0 + TICK)),
            vec![AlertKind::Reset]
        );
    }

    #[test]
    fn a_quiet_window_resetting_is_not_news() {
        let t0 = Instant::now();
        let mut t = QuotaTracker::default();
        t.observe(&[r(40, "R1")], t0);
        assert!(t.observe(&[r(2, "R2")], t0 + TICK).is_empty());
    }

    #[test]
    fn no_flapping_around_the_line() {
        let t0 = Instant::now();
        let mut t = QuotaTracker::default();
        t.observe(&[r(70, "R1")], t0);
        assert_eq!(
            kinds(&t.observe(&[r(80, "R1")], t0 + TICK)),
            vec![AlertKind::Warning]
        );
        // Rounding wobble just under the line keeps the warning level…
        assert!(t.observe(&[r(79, "R1")], t0 + TICK * 2).is_empty());
        assert!(t.observe(&[r(80, "R1")], t0 + TICK * 3).is_empty());
        // …well below re-arms, but the cooldown still holds the repeat back.
        t.observe(&[r(60, "R1")], t0 + TICK * 4);
        assert!(
            t.observe(&[r(82, "R1")], t0 + TICK * 5).is_empty(),
            "cooldown"
        );
        t.observe(&[r(60, "R1")], t0 + TICK * 6);
        assert_eq!(
            kinds(&t.observe(&[r(82, "R1")], t0 + COOLDOWN + TICK * 7)),
            vec![AlertKind::Warning]
        );
    }

    #[test]
    fn windows_and_accounts_are_tracked_apart_and_removed_ones_forgotten() {
        let t0 = Instant::now();
        let mut t = QuotaTracker::default();
        let week = |pct| Reading {
            key: "plan_usage:a/week".into(),
            window: "week",
            ..r(pct, "W1")
        };
        t.observe(&[r(10, "R1"), week(10)], t0);
        let a = t.observe(&[r(10, "R1"), week(85)], t0 + TICK);
        assert_eq!((a.len(), a[0].window), (1, "week"));
        // The account went away, then came back: a baseline again.
        t.observe(&[], t0 + TICK * 2);
        assert!(t.observe(&[r(95, "R1")], t0 + TICK * 3).is_empty());
    }

    #[test]
    fn readings_come_from_both_windows() {
        let w = |pct: i64, warn: bool, over: bool| PlanWindowStatus {
            percent: pct,
            is_warning: warn,
            is_over: over,
            reset: Some("R".into()),
            captured_at: None,
            is_stale: false,
            rolled_over: false,
        };
        let s = PlanWindowsStatus {
            five_hour: Some(w(100, true, true)),
            week: Some(w(81, true, false)),
            plan: None,
        };
        let rs = readings_of("plan_usage_codex", "Codex", &s);
        assert_eq!(rs.len(), 2);
        assert_eq!(
            (rs[0].key.as_str(), rs[0].level),
            ("plan_usage_codex/5h", Level::Over)
        );
        assert_eq!((rs[1].window, rs[1].level), ("week", Level::Warning));
        assert!(readings_of("k", "x", &PlanWindowsStatus::default()).is_empty());
    }
}
