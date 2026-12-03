//! Fresh plan-usage numbers for the Controller (`list_plan_usage`).
//!
//! The Controller asks on connect and from its quota sheet's Refresh button.
//! The Host answers at once with the stored snapshot, and — when a probe is
//! worth it — re-runs the same idle `/usage` / Codex rate-limit probes the
//! desktop's badge uses, then sends the result in a second frame. Probes spawn
//! a CLI process, so [`ProbeGate`] keeps them rare: one at a time per account,
//! not again soon after a success, and backing off after a failure. Nothing about the probe (paths, errors, tokens)
//! reaches the Controller: it only sees the numbers.

use crate::db::Db;
use crate::remote::forwarder::{send_plan_usage_frame, SeqCounter};
use crate::remote::outbound::OutboundTx;
use remote_e2e::Session;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::AppHandle;

/// No new probe this soon after a successful one, even when asked.
pub const MIN_GAP_FORCED: Duration = Duration::from_secs(30);
/// …and without the user asking (on connect), this soon. The phone reconnects
/// on every return to the app, and a snapshot counts as stale after only two
/// minutes, so this — not staleness — is what bounds automatic probes.
pub const MIN_GAP_AUTO: Duration = Duration::from_secs(600);
/// After a failed probe, wait this long before an automatic retry (longer
/// than [`MIN_GAP_AUTO`]: a probe that failed likely fails again — no CLI, an
/// API-key login). A tap still only waits [`MIN_GAP_FORCED`].
pub const FAIL_BACKOFF: Duration = Duration::from_secs(900);

/// Which probe to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeTarget {
    /// A Claude account (`None` = the default / global `~/.claude`).
    Claude(Option<String>),
    Codex,
}

impl ProbeTarget {
    /// The snapshot key it refreshes, which is also its gate key.
    pub fn key(&self) -> String {
        match self {
            ProbeTarget::Claude(id) => crate::commands::stats::claude_plan_usage_key(id.as_deref()),
            ProbeTarget::Codex => "plan_usage_codex".to_string(),
        }
    }
}

/// Rate limit over probes, shared by every Controller room.
#[derive(Debug, Default)]
pub struct ProbeGate {
    inflight: HashSet<String>,
    /// Last finished probe per key: when, and whether it succeeded.
    last: HashMap<String, (Instant, bool)>,
}

impl ProbeGate {
    /// Claim a probe of `key` (it is then in flight until [`finish`](Self::finish)),
    /// or refuse: one already runs, or one ran too recently.
    pub fn admit(&mut self, key: &str, now: Instant, forced: bool) -> bool {
        if self.inflight.contains(key) {
            return false;
        }
        if let Some((at, ok)) = self.last.get(key) {
            let gap = match (ok, forced) {
                (_, true) => MIN_GAP_FORCED,
                (true, false) => MIN_GAP_AUTO,
                (false, false) => FAIL_BACKOFF,
            };
            if now.saturating_duration_since(*at) < gap {
                return false;
            }
        }
        self.inflight.insert(key.to_string());
        true
    }

    pub fn finish(&mut self, key: &str, now: Instant, ok: bool) {
        self.inflight.remove(key);
        self.last.insert(key.to_string(), (now, ok));
    }
}

fn gate() -> &'static Mutex<ProbeGate> {
    static GATE: OnceLock<Mutex<ProbeGate>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(ProbeGate::default()))
}

/// Whether a target is worth probing without the user asking: no data yet,
/// or a window whose snapshot went stale.
pub fn needs_probe(windows: &crate::commands::stats::PlanWindowsStatus) -> bool {
    match (&windows.five_hour, &windows.week) {
        (None, None) => true,
        (a, b) => a.iter().chain(b.iter()).any(|w| w.is_stale),
    }
}

/// The probes a refresh may run: every managed Claude account (or the global
/// one without accounts), and Codex only once it has ever reported usage — a
/// user who never runs Codex should not get a `codex` process per connect.
async fn targets(db: &Db) -> Vec<ProbeTarget> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM claude_accounts ORDER BY is_default DESC, label COLLATE NOCASE ASC",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let mut out: Vec<ProbeTarget> = if ids.is_empty() {
        vec![ProbeTarget::Claude(None)]
    } else {
        ids.into_iter().map(|id| ProbeTarget::Claude(Some(id))).collect()
    };
    if crate::commands::stats::has_plan_snapshot(db, "plan_usage_codex").await {
        out.push(ProbeTarget::Codex);
    }
    out
}

/// Where the answer goes.
pub struct Reply {
    pub db: Db,
    pub session: Arc<Session>,
    pub room_id: String,
    pub out: OutboundTx,
    pub seq: Arc<SeqCounter>,
    pub run_id: String,
}

/// Answer a `list_plan_usage`: the stored numbers now, then — if any probe
/// was admitted — fresh ones once the probes finish.
pub async fn refresh_and_send(app: &AppHandle, reply: Reply, forced: bool) {
    let mut admitted = Vec::new();
    for t in targets(&reply.db).await {
        let key = t.key();
        if !forced && !needs_probe(&crate::commands::stats::plan_windows_status(&reply.db, &key).await) {
            continue;
        }
        if gate().lock().unwrap_or_else(|e| e.into_inner()).admit(&key, Instant::now(), forced) {
            admitted.push(t);
        }
    }
    let refreshing = !admitted.is_empty();
    send_plan_usage_frame(&reply.db, &reply.session, &reply.room_id, &reply.out, &reply.seq, &reply.run_id, refreshing)
        .await;
    if !refreshing {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // One at a time: each probe is a CLI process.
        for t in admitted {
            let result = match &t {
                ProbeTarget::Claude(id) => {
                    crate::commands::stats::probe_claude_plan_usage(&app, &reply.db, id.as_deref()).await
                }
                ProbeTarget::Codex => crate::commands::stats::probe_codex_plan_usage(&app, &reply.db).await,
            };
            let ok = result.is_ok();
            if !ok {
                // The reason may name local paths: log the kind only.
                tracing::info!(event = "remote_plan_probe_failed", provider = if t == ProbeTarget::Codex { "codex" } else { "claude" });
            }
            gate().lock().unwrap_or_else(|e| e.into_inner()).finish(&t.key(), Instant::now(), ok);
        }
        send_plan_usage_frame(&reply.db, &reply.session, &reply.room_id, &reply.out, &reply.seq, &reply.run_id, false)
            .await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::stats::{PlanWindowStatus, PlanWindowsStatus};

    #[test]
    fn one_probe_per_account_at_a_time() {
        let t0 = Instant::now();
        let mut g = ProbeGate::default();
        assert!(g.admit("plan_usage:a", t0, true));
        assert!(!g.admit("plan_usage:a", t0, true), "already in flight");
        assert!(g.admit("plan_usage:b", t0, true), "accounts are independent");
        g.finish("plan_usage:a", t0, true);
        assert!(!g.admit("plan_usage:a", t0 + Duration::from_secs(10), true), "just refreshed");
        assert!(g.admit("plan_usage:a", t0 + MIN_GAP_FORCED, true));
    }

    #[test]
    fn automatic_refreshes_wait_longer_and_back_off_after_a_failure() {
        let t0 = Instant::now();
        let mut g = ProbeGate::default();
        assert!(g.admit("k", t0, false), "never probed");
        g.finish("k", t0, true);
        assert!(!g.admit("k", t0 + MIN_GAP_FORCED, false));
        assert!(g.admit("k", t0 + MIN_GAP_AUTO, false));
        g.finish("k", t0 + MIN_GAP_AUTO, false);
        let failed = t0 + MIN_GAP_AUTO;
        assert!(!g.admit("k", failed + MIN_GAP_AUTO, false), "backing off after a failure");
        assert!(g.admit("k", failed + MIN_GAP_FORCED, true), "a tap retries sooner");
        g.finish("k", failed + MIN_GAP_FORCED, false);
        assert!(g.admit("k", failed + MIN_GAP_FORCED + FAIL_BACKOFF, false));
    }

    #[test]
    fn only_missing_or_stale_numbers_are_probed_unasked() {
        let w = |stale: bool| PlanWindowStatus {
            percent: 10,
            is_warning: false,
            is_over: false,
            reset: None,
            captured_at: None,
            is_stale: stale,
            rolled_over: false,
        };
        assert!(needs_probe(&PlanWindowsStatus::default()));
        let fresh = PlanWindowsStatus { five_hour: Some(w(false)), week: Some(w(false)), plan: None };
        assert!(!needs_probe(&fresh));
        let stale = PlanWindowsStatus { five_hour: Some(w(true)), week: None, plan: None };
        assert!(needs_probe(&stale));
    }

    #[test]
    fn targets_key_like_the_snapshots() {
        assert_eq!(ProbeTarget::Claude(Some("x".into())).key(), "plan_usage:x");
        assert_eq!(ProbeTarget::Claude(None).key(), "plan_usage");
        assert_eq!(ProbeTarget::Codex.key(), "plan_usage_codex");
    }
}
