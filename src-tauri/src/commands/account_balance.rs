//! Auto-balance policy shared by the Claude and Codex accounts: which managed
//! account should be the default one.
//!
//! Plain "% used" is a poor guide: 46% used with the window resetting in 50
//! minutes is quota about to expire, 34% used with three hours to go is not.
//! So each plan window gets a *surplus*: the share of quota left (up to the
//! run guardrail) over the share of the window's time left. 1.0 = burning
//! exactly on pace, above = quota to spare, below = burning too fast. An
//! account's score is its tightest window's surplus; the highest score wins.

use crate::commands::claude_accounts::{setting_f64, setting_i64, setting_value};
use crate::db::Db;
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::Row;

/// Usage % treated as full when no Usage budget threshold is configured.
const DEFAULT_LIMIT_PCT: f64 = 95.0;
/// Surplus above this is all the same: plenty.
const MAX_SURPLUS: f64 = 2.0;
/// Floor of the time-left share, so a surplus doesn't blow up right before a reset.
const MIN_TIME_SHARE: f64 = 0.05;
/// A snapshot older than this is refreshed before moving the default onto it.
const TARGET_MAX_AGE_MINUTES: i64 = 10;
/// How often the balancers re-evaluate on their own: windows reset and time
/// passes without any usage update to trigger them.
pub const TICK: std::time::Duration = std::time::Duration::from_secs(60);

/// Plan windows: snapshot key, length in minutes, weekly.
const WINDOWS: [(&str, i64, bool); 4] = [
    ("five_hour", 5 * 60, false),
    ("seven_day", 7 * 24 * 60, true),
    ("seven_day_opus", 7 * 24 * 60, true),
    ("seven_day_sonnet", 7 * 24 * 60, true),
];

/// What differs between the two engines' balancers.
pub struct BalanceConfig {
    /// Accounts table (a constant, never user input).
    pub table: &'static str,
    pub key_enabled: &'static str,
    pub key_min_swap_minutes: &'static str,
    pub key_threshold: &'static str,
    pub key_last_swap_at: &'static str,
    pub plan_usage_key: fn(Option<&str>) -> String,
}

/// One plan window as the balancer sees it.
#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct WindowSurplus {
    pub percent: f64,
    /// RFC3339 reset instant; None when the window hasn't started (or has
    /// just rolled over), i.e. it is full.
    pub reset: Option<String>,
    pub surplus: f64,
    /// At its limit: nothing new should go to this account.
    pub exhausted: bool,
}

/// One account's standing, as surfaced to the Settings UI.
#[derive(Debug, Serialize, Clone)]
pub struct AccountLoad {
    pub id: String,
    pub label: String,
    /// The tightest window's surplus (see the module docs).
    pub score: f64,
    pub five_hour: Option<WindowSurplus>,
    /// The tightest weekly window.
    pub week: Option<WindowSurplus>,
    /// When the numbers were read; None = never.
    pub captured_at: Option<String>,
    /// A healthy account new runs can safely go to.
    pub eligible: bool,
}

/// The balancer's verdict: which account should be default and whether the gap
/// is wide enough to act on. Read-only; consumed by the UI and by the automatic
/// swap path alike.
#[derive(Debug, Serialize, Clone)]
pub struct BalanceRecommendation {
    pub enabled: bool,
    pub current_default_id: Option<String>,
    pub recommended_id: Option<String>,
    pub should_swap: bool,
    /// The current default can't take runs (or there is none): don't wait for
    /// the cooldown.
    pub urgent: bool,
    /// Minimum score gap for a swap, in hundredths.
    pub threshold_pct: f64,
    pub min_swap_minutes: i64,
    pub last_swap_at: Option<String>,
    pub accounts: Vec<AccountLoad>,
}

impl BalanceRecommendation {
    /// The account to move the default to now, honouring the cooldown.
    pub fn swap_target(&self, now: DateTime<Utc>) -> Option<&str> {
        let id = self
            .recommended_id
            .as_deref()
            .filter(|_| self.should_swap)?;
        (self.urgent || self.cooldown_passed(now)).then_some(id)
    }

    fn cooldown_passed(&self, now: DateTime<Utc>) -> bool {
        self.last_swap_at
            .as_deref()
            .and_then(parse_time)
            .map(|last| now - last >= Duration::minutes(self.min_swap_minutes))
            .unwrap_or(true)
    }

    /// [`swap_target`](Self::swap_target), when its numbers are too old to act on.
    pub fn stale_target(&self, now: DateTime<Utc>) -> Option<&str> {
        let id = self.swap_target(now)?;
        let age_ok = self
            .accounts
            .iter()
            .find(|a| a.id == id)
            .and_then(|a| a.captured_at.as_deref())
            .and_then(parse_time)
            .is_some_and(|at| now - at <= Duration::minutes(TARGET_MAX_AGE_MINUTES));
        (!age_ok).then_some(id)
    }
}

fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// Surplus of one window of a snapshot, or None when it reports nothing.
fn window_surplus(
    w: &Value,
    length_minutes: i64,
    limit: f64,
    now: DateTime<Utc>,
) -> Option<WindowSurplus> {
    let reset_at = w
        .get("resets_at")
        .and_then(Value::as_str)
        .and_then(parse_time);
    let rolled_over = reset_at.is_some_and(|r| now >= r);
    let percent = if rolled_over {
        0.0
    } else {
        w.get("utilization").and_then(Value::as_f64)?
    };
    let reset_at = reset_at.filter(|_| !rolled_over);
    let length = Duration::minutes(length_minutes);

    // Snapshots carry the last live status over from older ones, so a block
    // only counts when it was reported within the current window.
    let blocked = !rolled_over
        && w.get("status").and_then(Value::as_str) == Some("blocked")
        && match (
            w.get("status_at")
                .and_then(Value::as_str)
                .and_then(parse_time),
            reset_at,
        ) {
            (Some(at), Some(reset)) => at >= reset - length,
            _ => true,
        };
    // Rounded like the run guardrail, so the two agree on "full".
    let exhausted = blocked || percent.round() >= limit;

    let time_share = reset_at
        .map(|r| (r - now).num_seconds() as f64 / length.num_seconds() as f64)
        .unwrap_or(1.0)
        .clamp(MIN_TIME_SHARE, 1.0);
    let left = if exhausted {
        0.0
    } else {
        ((limit - percent) / 100.0).max(0.0)
    };
    Some(WindowSurplus {
        percent,
        reset: reset_at.map(|r| r.to_rfc3339()),
        surplus: (left / time_share).min(MAX_SURPLUS),
        exhausted,
    })
}

/// The 5h window and the tightest weekly window of a snapshot.
fn surpluses(
    snapshot: Option<&Value>,
    limit_5h: f64,
    limit_week: f64,
    now: DateTime<Utc>,
) -> (Option<WindowSurplus>, Option<WindowSurplus>) {
    let (mut five, mut week): (Option<WindowSurplus>, Option<WindowSurplus>) = (None, None);
    let Some(snapshot) = snapshot.filter(|s| {
        s.get("rate_limits_available")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }) else {
        return (None, None);
    };
    for (key, length, weekly) in WINDOWS {
        let limit = if weekly { limit_week } else { limit_5h };
        let Some(v) = snapshot
            .get("windows")
            .and_then(|w| w.get(key))
            .and_then(|w| window_surplus(w, length, limit, now))
        else {
            continue;
        };
        let slot = if weekly { &mut week } else { &mut five };
        if slot.as_ref().is_none_or(|s| v.surplus < s.surplus) {
            *slot = Some(v);
        }
    }
    (five, week)
}

/// The best eligible account, whether moving the default to it is warranted,
/// and whether that can't wait. Pure.
fn pick(
    accounts: &[AccountLoad],
    default_id: Option<&str>,
    threshold_pct: f64,
) -> (Option<String>, bool, bool) {
    // Equal scores (idle accounts): the one with more room overall, then the
    // current default.
    let rank = |a: &AccountLoad| {
        let room = [&a.five_hour, &a.week]
            .into_iter()
            .map(|w| w.as_ref().map_or(1.0, |w| w.surplus))
            .sum::<f64>();
        (a.score, room, Some(a.id.as_str()) == default_id)
    };
    let best = accounts.iter().filter(|a| a.eligible).max_by(|a, b| {
        let (a, b) = (rank(a), rank(b));
        a.0.total_cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });
    let Some(best) = best else {
        return (None, false, false);
    };
    let (should_swap, urgent) = match accounts.iter().find(|a| Some(a.id.as_str()) == default_id) {
        Some(d) if d.id == best.id => (false, false),
        Some(d) if d.eligible => {
            let gap = (best.score - d.score) * 100.0;
            (gap > 0.0 && gap + 1e-6 >= threshold_pct, false)
        }
        // No default, or one that needs a login / has no quota left.
        _ => (true, true),
    };
    (Some(best.id.clone()), should_swap, urgent)
}

/// Whether auto-balance is on: yes unless explicitly "false".
pub async fn enabled(db: &Db, cfg: &BalanceConfig) -> bool {
    setting_value(db, cfg.key_enabled)
        .await
        .is_none_or(|v| v.trim() != "false")
}

/// Compute the current verdict without changing anything.
pub async fn compute(db: &Db, cfg: &BalanceConfig) -> Result<BalanceRecommendation, String> {
    let now = Utc::now();
    let limit = |v: Option<String>| match setting_i64(v, 0, 0, 100) {
        0 => DEFAULT_LIMIT_PCT,
        n => n as f64,
    };
    let limit_5h = limit(setting_value(db, "budget_5h_percent").await);
    let limit_week = limit(setting_value(db, "budget_week_percent").await);
    let threshold_pct = setting_f64(setting_value(db, cfg.key_threshold).await, 10.0, 0.0, 100.0);

    let rows = sqlx::query(&format!(
        "SELECT id, label, status, is_default FROM {} ORDER BY created_at, id",
        cfg.table
    ))
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let mut accounts = Vec::with_capacity(rows.len());
    let mut current_default_id = None;
    for row in &rows {
        let id: String = row.get("id");
        let status: String = row.get("status");
        if row.get::<i64, _>("is_default") != 0 {
            current_default_id = Some(id.clone());
        }
        let snapshot = setting_value(db, &(cfg.plan_usage_key)(Some(&id)))
            .await
            .and_then(|j| serde_json::from_str::<Value>(&j).ok());
        let (five_hour, week) = surpluses(snapshot.as_ref(), limit_5h, limit_week, now);
        let windows = || [&five_hour, &week].into_iter().flatten();
        // No numbers yet (never run) counts as untouched: it gets picked, runs
        // once, and reports its real usage from then on.
        let score = windows()
            .map(|w| w.surplus)
            .reduce(f64::min)
            .unwrap_or(limit_5h.min(limit_week) / 100.0);
        accounts.push(AccountLoad {
            eligible: status == "ready" && !windows().any(|w| w.exhausted),
            captured_at: snapshot
                .as_ref()
                .filter(|_| five_hour.is_some() || week.is_some())
                .and_then(|s| s.get("captured_at"))
                .and_then(Value::as_str)
                .map(str::to_string),
            label: row.get("label"),
            id,
            score,
            five_hour,
            week,
        });
    }
    let (recommended_id, should_swap, urgent) =
        pick(&accounts, current_default_id.as_deref(), threshold_pct);
    Ok(BalanceRecommendation {
        enabled: enabled(db, cfg).await,
        current_default_id,
        recommended_id,
        should_swap,
        urgent,
        threshold_pct,
        min_swap_minutes: setting_i64(
            setting_value(db, cfg.key_min_swap_minutes).await,
            10,
            0,
            1440,
        ),
        last_swap_at: setting_value(db, cfg.key_last_swap_at)
            .await
            .filter(|v| !v.trim().is_empty()),
        accounts,
    })
}

/// Start the cooldown after an automatic swap.
pub async fn record_swap(db: &Db, cfg: &BalanceConfig) -> Result<(), String> {
    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(cfg.key_last_swap_at)
        .bind(Utc::now().to_rfc3339())
        .execute(db)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        parse_time("2026-01-10T12:00:00Z").unwrap()
    }

    /// `(used %, minutes to reset)` per window.
    fn account(id: &str, five: (f64, i64), week: (f64, i64)) -> AccountLoad {
        let w = |(pct, mins): (f64, i64)| json!({ "utilization": pct, "resets_at": (now() + Duration::minutes(mins)).to_rfc3339() });
        let snap = json!({ "rate_limits_available": true, "windows": { "five_hour": w(five), "seven_day": w(week) } });
        let (five_hour, week) = surpluses(Some(&snap), 95.0, 95.0, now());
        let windows = [five_hour.clone().unwrap(), week.clone().unwrap()];
        AccountLoad {
            id: id.into(),
            label: id.into(),
            score: windows[0].surplus.min(windows[1].surplus),
            eligible: !windows.iter().any(|w| w.exhausted),
            five_hour,
            week,
            captured_at: Some(now().to_rfc3339()),
        }
    }

    const DAY: i64 = 24 * 60;

    #[test]
    fn prefers_quota_that_resets_sooner_over_the_lower_percent() {
        let a = account("a", (34.0, 171), (23.0, 5 * DAY + 531));
        let b = account("b", (46.0, 51), (29.0, 4 * DAY + 231));
        assert!((a.score - 0.94).abs() < 0.01, "{}", a.score);
        assert!((b.score - 1.11).abs() < 0.01, "{}", b.score);
        assert_eq!(b.five_hour.as_ref().unwrap().surplus, MAX_SURPLUS);
        assert_eq!(
            pick(&[a, b], Some("a"), 10.0),
            (Some("b".into()), true, false)
        );
    }

    #[test]
    fn a_tight_week_outweighs_an_empty_five_hours() {
        let a = account("a", (0.0, 299), (85.0, 5 * DAY));
        let b = account("b", (50.0, 150), (40.0, 4 * DAY));
        assert_eq!(
            pick(&[a, b], Some("a"), 10.0),
            (Some("b".into()), true, false)
        );
    }

    #[test]
    fn small_gaps_and_ties_stay_put() {
        let a = account("a", (50.0, 150), (50.0, 3 * DAY));
        let b = account("b", (46.0, 150), (50.0, 3 * DAY));
        assert_eq!(
            pick(&[a.clone(), b], Some("a"), 10.0),
            (Some("b".into()), false, false)
        );
        let twin = AccountLoad {
            id: "z".into(),
            ..a.clone()
        };
        assert_eq!(
            pick(&[a, twin], Some("a"), 0.0),
            (Some("a".into()), false, false),
            "no ping-pong at threshold 0"
        );
    }

    #[test]
    fn a_spent_default_is_left_at_once_and_a_spent_account_never_picked() {
        let spent = account("a", (95.0, 10), (10.0, DAY));
        let ok = account("b", (90.0, 200), (80.0, 5 * DAY));
        assert!(!spent.eligible);
        assert_eq!(
            pick(&[spent.clone(), ok], Some("a"), 10.0),
            (Some("b".into()), true, true)
        );
        assert_eq!(pick(&[spent], Some("a"), 10.0), (None, false, false));
    }

    #[test]
    fn rolled_over_windows_are_full_and_old_blocks_ignored() {
        let past = json!({ "utilization": 99.0, "resets_at": "2026-01-10T11:00:00Z", "status": "blocked" });
        let w = window_surplus(&past, 300, 95.0, now()).unwrap();
        assert_eq!(
            (w.percent, w.reset, w.exhausted, w.surplus),
            (0.0, None, false, 0.95)
        );

        let blocked = |at: &str| {
            let v = json!({ "utilization": 5.0, "resets_at": "2026-01-10T14:00:00Z", "status": "blocked", "status_at": at });
            window_surplus(&v, 300, 95.0, now()).unwrap().exhausted
        };
        assert!(blocked("2026-01-10T11:30:00Z"));
        assert!(
            !blocked("2026-01-10T08:30:00Z"),
            "reported before this window started"
        );
        assert!(window_surplus(
            &json!({ "utilization": null, "resets_at": null }),
            300,
            95.0,
            now()
        )
        .is_none());
    }

    #[test]
    fn cooldown_holds_unless_urgent_and_old_targets_are_stale() {
        let mut rec = BalanceRecommendation {
            enabled: true,
            current_default_id: None,
            recommended_id: Some("b".into()),
            should_swap: true,
            urgent: false,
            threshold_pct: 10.0,
            min_swap_minutes: 10,
            last_swap_at: None,
            accounts: vec![account("b", (1.0, 100), (1.0, DAY))],
        };
        assert_eq!(rec.swap_target(now()), Some("b"));
        assert_eq!(rec.stale_target(now()), None);
        rec.last_swap_at = Some((now() - Duration::minutes(5)).to_rfc3339());
        assert_eq!(rec.swap_target(now()), None);
        rec.urgent = true;
        assert_eq!(rec.swap_target(now()), Some("b"));
        rec.urgent = false;
        assert_eq!(rec.swap_target(now() + Duration::minutes(6)), Some("b"));
        assert_eq!(rec.stale_target(now() + Duration::minutes(6)), None);
        assert_eq!(rec.stale_target(now() + Duration::minutes(11)), Some("b"));
        rec.should_swap = false;
        assert_eq!(rec.swap_target(now() + Duration::minutes(11)), None);
    }
}
