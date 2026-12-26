//! Fresh plan-usage numbers for the Controller (`list_plan_usage`).
//!
//! The Controller asks on connect and from its quota sheet's Refresh button.
//! The Host answers at once with the stored snapshot, and — when a probe is
//! worth it — re-runs the same idle `/usage` / Codex rate-limit probes the
//! desktop's badge uses, then sends the result in a second frame. Those probes
//! share one rate limit with the desktop's ([`crate::plan_probe`]). Nothing
//! about the probe (paths, errors, tokens) reaches the Controller: it only
//! sees the numbers.

use crate::db::Db;
use crate::plan_probe;
use crate::remote::forwarder::{send_plan_usage_frame, SeqCounter};
use crate::remote::outbound::OutboundTx;
use remote_e2e::Session;
use std::sync::Arc;
use tauri::AppHandle;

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
            ProbeTarget::Codex => crate::commands::stats::CODEX_PLAN_USAGE_KEY.to_string(),
        }
    }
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
pub(crate) async fn targets(db: &Db) -> Vec<ProbeTarget> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM claude_accounts ORDER BY is_default DESC, label COLLATE NOCASE ASC",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let mut out: Vec<ProbeTarget> = if ids.is_empty() {
        vec![ProbeTarget::Claude(None)]
    } else {
        ids.into_iter()
            .map(|id| ProbeTarget::Claude(Some(id)))
            .collect()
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
/// may run — fresh ones once the probes finish. The gate is only asked here
/// (a probe claims it itself), so a desktop refresh racing in just means that
/// probe returns the stored snapshot and the second frame repeats it.
pub async fn refresh_and_send(app: &AppHandle, reply: Reply, forced: bool) {
    let mut admitted = Vec::new();
    for t in targets(&reply.db).await {
        let key = t.key();
        if !forced
            && !needs_probe(&crate::commands::stats::plan_windows_status(&reply.db, &key).await)
        {
            continue;
        }
        if plan_probe::would_admit(&key, forced) {
            admitted.push(t);
        }
    }
    let refreshing = !admitted.is_empty();
    send_plan_usage_frame(
        &reply.db,
        &reply.session,
        &reply.room_id,
        &reply.out,
        &reply.seq,
        &reply.run_id,
        refreshing,
    )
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
                    crate::commands::stats::probe_claude_plan_usage(
                        &app,
                        &reply.db,
                        id.as_deref(),
                        forced,
                    )
                    .await
                }
                ProbeTarget::Codex => {
                    crate::commands::stats::probe_codex_plan_usage(&app, &reply.db, forced).await
                }
            };
            if result.is_err() {
                // The reason may name local paths: log the kind only.
                tracing::info!(
                    event = "remote_plan_probe_failed",
                    provider = if t == ProbeTarget::Codex {
                        "codex"
                    } else {
                        "claude"
                    }
                );
            }
        }
        send_plan_usage_frame(
            &reply.db,
            &reply.session,
            &reply.room_id,
            &reply.out,
            &reply.seq,
            &reply.run_id,
            false,
        )
        .await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::stats::{PlanWindowStatus, PlanWindowsStatus};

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
        let fresh = PlanWindowsStatus {
            five_hour: Some(w(false)),
            week: Some(w(false)),
            plan: None,
        };
        assert!(!needs_probe(&fresh));
        let stale = PlanWindowsStatus {
            five_hour: Some(w(true)),
            week: None,
            plan: None,
        };
        assert!(needs_probe(&stale));
    }

    #[test]
    fn targets_key_like_the_snapshots() {
        assert_eq!(ProbeTarget::Claude(Some("x".into())).key(), "plan_usage:x");
        assert_eq!(ProbeTarget::Claude(None).key(), "plan_usage");
        assert_eq!(ProbeTarget::Codex.key(), "plan_usage_codex");
    }
}
