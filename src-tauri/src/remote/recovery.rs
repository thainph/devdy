//! Power-loss recovery for Remote Control (host feature
//! [`crate::remote::protocol::FEATURE_RUN_RECOVERY`]): the desktop's recovery
//! dialog over the remote protocol (see `runs::recovery`).
//!
//! - `interrupted_runs_list` sends [`StreamPayload::InterruptedRuns`] (read
//!   budget). The same frame, without a `command_id`, is pushed whenever the
//!   interrupted set changes (`live_lists`).
//! - `interrupted_runs_resume` resumes `run_ids` (a conductor brings its
//!   interrupted workers) and sends [`StreamPayload::InterruptedResumed`] with
//!   one outcome per run, before the ack.
//! - `interrupted_runs_dismiss` marks `run_ids` cancelled; the ack's `count`
//!   says how many runs went.
//!
//! All three are [`crate::remote::command::RECOVERY_ACTIONS`]: the client's
//! `run_actions` flag and `multi_run` gate them. Resume / dismiss are on the
//! command budget and idempotent per `client_msg_id`. Errors leave as short
//! codes ([`error_code`]); the raw text only goes to the debug log. Paths are
//! not sent: a run's worktree goes out as its folder name only.

use crate::remote::audit;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::handler::{
    accept, command_ack, command_ack_count, message_claim, reject, send_payload, HandlerCtx,
};
use crate::remote::protocol::{
    CmdPayload, InterruptedResumeWire, InterruptedRunWire, StreamPayload,
};
use crate::runs::recovery::{InterruptedRun, ResumeOutcome, ResumeReport};
use std::sync::Arc;

/// Most runs one resume / dismiss may name.
pub const MAX_RUN_IDS: usize = 200;

/// The wire form of a listed run: no paths (the worktree's folder name only).
pub fn wire_run(r: &InterruptedRun) -> InterruptedRunWire {
    InterruptedRunWire {
        run_id: r.run_id.clone(),
        project_id: r.project_id.clone(),
        project_name: r.project_name.clone(),
        title: r.title.clone(),
        run_type: r.run_type.clone(),
        ref_number: r.ref_number,
        engine: r.engine.clone(),
        model: r.model.clone(),
        worktree_name: r
            .worktree_path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).file_name())
            .map(|n| n.to_string_lossy().into_owned()),
        interrupted_at: r.interrupted_at.clone(),
        resumable: r.resumable,
        role: r.role.clone(),
        conductor_run_id: r.conductor_run_id.clone(),
        worker_ids: r.worker_ids.clone(),
        git_changed: r.git.as_ref().map(|g| g.changed as u32),
        git_untracked: r.git.as_ref().map(|g| g.untracked as u32),
    }
}

/// The stable code a failed resume goes out with.
pub fn error_code(e: &str) -> &'static str {
    if crate::commands::runs::is_already_active(e) {
        return "run_active";
    }
    if e.contains("BUDGET_EXCEEDED") {
        return "over_budget";
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(e) {
        if let Some(code) = v.get("code").and_then(|c| c.as_str()) {
            return match code {
                "engine_missing" => "engine_missing",
                "engine_broken" => "engine_broken",
                "engine_installing" => "engine_installing",
                "engine_outdated" => "engine_outdated",
                "engine_unsupported_platform" => "engine_unsupported_platform",
                _ => "resume_failed",
            };
        }
    }
    let l = e.to_lowercase();
    if l.contains("worktree") {
        "worktree_missing"
    } else if l.contains("transcript") || l.contains("session") && l.contains("not found") {
        "session_missing"
    } else if l.contains("not a conductor") {
        "not_a_conductor"
    } else {
        "resume_failed"
    }
}

/// The wire form of a resume report: outcomes with short error codes.
pub fn wire_report(report: &ResumeReport) -> Vec<InterruptedResumeWire> {
    report
        .results
        .iter()
        .map(|r| InterruptedResumeWire {
            run_id: r.run_id.clone(),
            outcome: match r.outcome {
                ResumeOutcome::Resumed => "resumed",
                ResumeOutcome::NotResumable => "not_resumable",
                ResumeOutcome::NotInterrupted => "not_interrupted",
                ResumeOutcome::CapReached => "cap_reached",
                ResumeOutcome::Failed => "failed",
            }
            .to_string(),
            conductor_run_id: r.conductor_run_id.clone(),
            error: r.error.as_deref().map(|e| error_code(e).to_string()),
        })
        .collect()
}

/// Whether a session may run a recovery `action`: the `run_actions` flag (the
/// handler's Gate 3d) and `multi_run` (resume / dismiss touch any run).
pub fn gate(action: &str, run_actions: bool, multi_run: bool) -> Result<(), RejectReason> {
    if !crate::remote::command::is_recovery_action(action) {
        return Err(RejectReason::NotAllowed);
    }
    if run_actions && multi_run {
        Ok(())
    } else {
        Err(RejectReason::NotAllowed)
    }
}

pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    if let Err(reason) = gate(&cmd.action, ctx.run_actions, ctx.multi_run) {
        return refuse(ctx, cmd, reason).await;
    }
    match cmd.action.as_str() {
        "interrupted_runs_list" => handle_list(ctx, cmd).await,
        "interrupted_runs_resume" => handle_resume(ctx, cmd).await,
        "interrupted_runs_dismiss" => handle_dismiss(ctx, cmd).await,
        _ => refuse(ctx, cmd, RejectReason::NotAllowed).await,
    }
}

async fn refuse(ctx: &HandlerCtx, cmd: &CmdPayload, reason: RejectReason) {
    reject(ctx, &cmd.action, None, reason).await;
    command_ack(ctx, cmd, false, Some(reason.as_str())).await;
}

/// Send the interrupted list (`command_id` None for a live push).
pub async fn send_list(ctx: &HandlerCtx, command_id: Option<String>) -> Result<(), String> {
    let runs = crate::runs::recovery::list_interrupted_runs_inner(&ctx.db).await?;
    send_payload(
        ctx,
        StreamPayload::InterruptedRuns {
            command_id,
            runs: runs.iter().map(wire_run).collect(),
        },
    )
    .await;
    Ok(())
}

async fn handle_list(ctx: &HandlerCtx, cmd: &CmdPayload) {
    match send_list(ctx, cmd.command_id.clone()).await {
        Ok(()) => {
            accept(ctx, &cmd.action, None, None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_recovery_failed", action = %cmd.action, detail = %e);
            refuse(ctx, cmd, RejectReason::ActionFailed).await;
        }
    }
}

/// The ids a resume / dismiss names: trimmed, non-empty, at most [`MAX_RUN_IDS`].
pub fn run_ids(cmd: &CmdPayload) -> Option<Vec<String>> {
    let ids: Vec<String> = cmd
        .run_ids
        .iter()
        .flatten()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_string)
        .collect();
    (!ids.is_empty() && ids.len() <= MAX_RUN_IDS).then_some(ids)
}

/// The idempotency key of a resume / dismiss, when the command carries one.
fn claim_key(cmd: &CmdPayload) -> Option<String> {
    cmd.client_msg_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .map(|id| format!("{}:{id}", cmd.action))
}

/// Claim `cmd`'s key (a duplicate is acked here); false = stop.
async fn claim(ctx: &HandlerCtx, cmd: &CmdPayload, key: &Option<String>) -> bool {
    match key {
        Some(key) => message_claim(ctx, cmd, key).await == MessageClaim::Fresh,
        None => true,
    }
}

async fn finish(ctx: &HandlerCtx, key: &Option<String>, ok: bool) {
    if let Some(key) = key {
        ctx.idem.lock().await.finish_message(key, ok);
    }
}

async fn handle_resume(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let Some(ids) = run_ids(cmd) else {
        return refuse(ctx, cmd, RejectReason::Malformed).await;
    };
    let key = claim_key(cmd);
    if !claim(ctx, cmd, &key).await {
        return;
    }
    use tauri::Manager;
    let Some(conductor) = ctx.app.try_state::<crate::conductor::ConductorState>() else {
        finish(ctx, &key, false).await;
        return refuse(ctx, cmd, RejectReason::ActionFailed).await;
    };
    let result = crate::runs::recovery::resume_interrupted_runs_inner(
        &ctx.app,
        &ctx.db,
        &ctx.registry,
        conductor.inner(),
        &ids,
    )
    .await;
    match result {
        Ok(report) => {
            finish(ctx, &key, true).await;
            for r in report.results.iter().filter(|r| r.error.is_some()) {
                tracing::debug!(event = "remote_recovery_resume_failed", run_id = %r.run_id, detail = ?r.error);
            }
            let resumed = report
                .results
                .iter()
                .filter(|r| r.outcome == ResumeOutcome::Resumed)
                .count();
            send_payload(
                ctx,
                StreamPayload::InterruptedResumed {
                    command_id: cmd.command_id.clone(),
                    results: wire_report(&report),
                },
            )
            .await;
            accept(
                ctx,
                &cmd.action,
                None,
                Some(&format!("resumed={resumed}/{}", report.results.len())),
            )
            .await;
            command_ack_count(ctx, cmd, resumed as u64).await;
        }
        Err(e) => {
            finish(ctx, &key, false).await;
            tracing::debug!(event = "remote_recovery_failed", action = %cmd.action, detail = %e);
            refuse(ctx, cmd, RejectReason::ActionFailed).await;
        }
    }
}

async fn handle_dismiss(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let Some(ids) = run_ids(cmd) else {
        return refuse(ctx, cmd, RejectReason::Malformed).await;
    };
    let key = claim_key(cmd);
    if !claim(ctx, cmd, &key).await {
        return;
    }
    match crate::runs::recovery::dismiss_interrupted_runs_inner(&ctx.db, &ids).await {
        Ok(dismissed) => {
            finish(ctx, &key, true).await;
            crate::runs::recovery::notify_changed(&ctx.app);
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                None,
                &cmd.action,
                audit::RESULT_ACCEPTED,
                Some(&format!("dismissed={}", dismissed.len())),
            )
            .await;
            command_ack_count(ctx, cmd, dismissed.len() as u64).await;
        }
        Err(e) => {
            finish(ctx, &key, false).await;
            tracing::debug!(event = "remote_recovery_failed", action = %cmd.action, detail = %e);
            refuse(ctx, cmd, RejectReason::ActionFailed).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runs::recovery::{GitDirty, ResumeResult};

    fn cmd(json: serde_json::Value) -> CmdPayload {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn errors_go_out_as_short_codes() {
        assert_eq!(
            error_code("Run is already active (resume under way)"),
            "run_active"
        );
        assert_eq!(
            error_code("BUDGET_EXCEEDED: claude daily cap $12.00 reached"),
            "over_budget"
        );
        assert_eq!(
            error_code(
                r#"{"code":"engine_missing","engine":"claude","message":"/usr/x not found"}"#
            ),
            "engine_missing"
        );
        assert_eq!(
            error_code(r#"{"code":"engine_weird","message":"secret"}"#),
            "resume_failed"
        );
        assert_eq!(
            error_code("worktree /Users/me/p/.devdy/worktrees/x is gone"),
            "worktree_missing"
        );
        assert_eq!(
            error_code("No session id captured; cannot resume"),
            "resume_failed"
        );
        assert_eq!(
            error_code("some provider said: token abc123 refused"),
            "resume_failed"
        );
    }

    #[test]
    fn the_report_never_carries_raw_text() {
        let report = ResumeReport {
            results: vec![
                ResumeResult {
                    run_id: "a".into(),
                    outcome: ResumeOutcome::Resumed,
                    conductor_run_id: None,
                    error: None,
                },
                ResumeResult {
                    run_id: "b".into(),
                    outcome: ResumeOutcome::Failed,
                    conductor_run_id: Some("a".into()),
                    error: Some("failed to spawn /Users/me/.secret/claude: denied".into()),
                },
                ResumeResult {
                    run_id: "c".into(),
                    outcome: ResumeOutcome::CapReached,
                    conductor_run_id: Some("a".into()),
                    error: None,
                },
            ],
        };
        let wire = wire_report(&report);
        let json = serde_json::to_string(&wire).unwrap();
        assert!(!json.contains("/Users"), "{json}");
        assert_eq!(wire[1].error.as_deref(), Some("resume_failed"));
        assert_eq!(
            wire.iter().map(|r| r.outcome.as_str()).collect::<Vec<_>>(),
            ["resumed", "failed", "cap_reached"]
        );
    }

    #[test]
    fn a_listed_run_goes_out_without_paths() {
        let run = InterruptedRun {
            run_id: "r".into(),
            project_id: "p".into(),
            project_name: "P".into(),
            title: Some("t".into()),
            run_type: "session".into(),
            ref_number: None,
            engine: "claude".into(),
            model: None,
            worktree_path: Some("/Users/me/proj/.devdy/worktrees/fix-x".into()),
            cwd: "/Users/me/proj/.devdy/worktrees/fix-x".into(),
            interrupted_at: Some("2026-12-24T00:00:00Z".into()),
            started_at: None,
            resumable: true,
            role: Some("conductor".into()),
            conductor_run_id: None,
            worker_ids: vec!["w".into()],
            git: Some(GitDirty {
                changed: 2,
                untracked: 1,
            }),
        };
        let wire = wire_run(&run);
        assert_eq!(wire.worktree_name.as_deref(), Some("fix-x"));
        assert_eq!((wire.git_changed, wire.git_untracked), (Some(2), Some(1)));
        let json = serde_json::to_string(&wire).unwrap();
        assert!(!json.contains("/Users"), "{json}");
    }

    #[test]
    fn run_ids_are_trimmed_and_capped() {
        assert_eq!(
            run_ids(&cmd(
                serde_json::json!({ "action": "interrupted_runs_resume", "run_ids": [" a ", "", "b"] })
            )),
            Some(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(
            run_ids(&cmd(
                serde_json::json!({ "action": "interrupted_runs_resume", "run_ids": [] })
            )),
            None
        );
        assert_eq!(
            run_ids(&cmd(
                serde_json::json!({ "action": "interrupted_runs_resume" })
            )),
            None
        );
        let many: Vec<String> = (0..=MAX_RUN_IDS).map(|i| i.to_string()).collect();
        assert_eq!(
            run_ids(&cmd(
                serde_json::json!({ "action": "interrupted_runs_dismiss", "run_ids": many })
            )),
            None
        );
    }

    #[test]
    fn the_gate_needs_run_actions_and_multi_run() {
        for a in crate::remote::command::RECOVERY_ACTIONS {
            assert!(gate(a, true, true).is_ok(), "{a}");
            assert_eq!(
                gate(a, false, true),
                Err(RejectReason::NotAllowed),
                "{a} without run_actions"
            );
            assert_eq!(
                gate(a, true, false),
                Err(RejectReason::NotAllowed),
                "{a} on a legacy single-run link"
            );
        }
        assert_eq!(
            gate("run_rename", true, true),
            Err(RejectReason::NotAllowed),
            "not a recovery action"
        );
    }

    #[test]
    fn a_replayed_resume_is_answered_once() {
        use crate::remote::command::IdempotencyGuard;
        let c = cmd(
            serde_json::json!({ "action": "interrupted_runs_resume", "run_ids": ["a"], "client_msg_id": "m1" }),
        );
        let key = claim_key(&c).unwrap();
        let mut idem = IdempotencyGuard::new();
        assert_eq!(idem.begin_message(&key), MessageClaim::Fresh);
        assert_eq!(
            idem.begin_message(&key),
            MessageClaim::InFlight,
            "a resend while resuming waits"
        );
        idem.finish_message(&key, true);
        assert_eq!(
            idem.begin_message(&key),
            MessageClaim::Delivered,
            "a resend after the ack is a duplicate"
        );
        // A failed attempt may be retried with the same id.
        let d = cmd(
            serde_json::json!({ "action": "interrupted_runs_dismiss", "run_ids": ["a"], "client_msg_id": "m2" }),
        );
        let k2 = claim_key(&d).unwrap();
        assert_eq!(idem.begin_message(&k2), MessageClaim::Fresh);
        idem.finish_message(&k2, false);
        assert_eq!(idem.begin_message(&k2), MessageClaim::Fresh);
    }

    #[test]
    fn payloads_and_feature_are_on_the_wire() {
        assert!(crate::remote::protocol::HOST_FEATURES
            .contains(&crate::remote::protocol::FEATURE_RUN_RECOVERY));
        let v = serde_json::to_value(StreamPayload::InterruptedRuns {
            command_id: None,
            runs: vec![],
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "kind": "interrupted_runs", "runs": [] })
        );
        let v = serde_json::to_value(StreamPayload::InterruptedResumed {
            command_id: Some("c1".into()),
            results: vec![InterruptedResumeWire {
                run_id: "a".into(),
                outcome: "resumed".into(),
                conductor_run_id: None,
                error: None,
            }],
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "kind": "interrupted_resumed", "command_id": "c1", "results": [{ "run_id": "a", "outcome": "resumed" }] })
        );
    }

    #[test]
    fn claim_keys_are_per_action() {
        let a =
            cmd(serde_json::json!({ "action": "interrupted_runs_resume", "client_msg_id": "m1" }));
        let b =
            cmd(serde_json::json!({ "action": "interrupted_runs_dismiss", "client_msg_id": "m1" }));
        assert_eq!(claim_key(&a).as_deref(), Some("interrupted_runs_resume:m1"));
        assert_ne!(claim_key(&a), claim_key(&b));
        assert_eq!(
            claim_key(&cmd(
                serde_json::json!({ "action": "interrupted_runs_resume", "client_msg_id": "  " })
            )),
            None
        );
    }
}
