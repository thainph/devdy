//! Remote Control background-process actions ([`FEATURE_PROCESSES`]).
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_PROCESSES`](crate::remote::protocol::FEATURE_PROCESSES) — the
//! gate lives in [`crate::remote::handler::handle`].
//!
//! `list_processes` sends a sanitised snapshot: label, run id, project name,
//! root-process pid, uptime and state. No command lines, no env, no paths.
//!
//! `kill_process` accepts only entry ids tracked by
//! [`crate::procs::ProcTracker`] — never arbitrary pids from the client
//! (SEC-013). An active run entry is cancelled first (mirrors the desktop's
//! Stop button) before its process tree is terminated.

use crate::procs::{ProcKind, ProcState, ProcTracker};
use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, RemoteProcEntry, StreamPayload};
use std::sync::Arc;
use std::time::Duration;
use tauri::Manager;

/// Build and push the current non-infra process snapshot to the Controller.
async fn send_snapshot(ctx: &HandlerCtx) {
    let Some(tracker) = ctx.app.try_state::<ProcTracker>() else {
        send_payload(ctx, StreamPayload::ProcessList { entries: vec![] }).await;
        return;
    };
    let snap =
        crate::procs::commands::snapshot(&ctx.app, tracker.inner(), &ctx.db).await;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let entries: Vec<RemoteProcEntry> = snap
        .entries
        .iter()
        .filter(|e| !e.infra)
        .map(|e| {
            let root_pid = e.processes.iter().find(|p| p.is_root).map(|p| p.pid);
            let created_secs = chrono::DateTime::parse_from_rfc3339(&e.created_at)
                .ok()
                .map(|dt| dt.timestamp() as u64)
                .unwrap_or(0);
            let state_str = serde_json::to_value(e.state)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "active".to_string());
            RemoteProcEntry {
                id: e.id.clone(),
                label: e.label.clone(),
                run_id: e.run_id.clone(),
                project_name: e.project_name.clone(),
                pid: root_pid,
                uptime_secs: now_secs.saturating_sub(created_secs),
                state: state_str,
            }
        })
        .collect();
    send_payload(ctx, StreamPayload::ProcessList { entries }).await;
}

pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "list_processes" => handle_list(ctx, cmd).await,
        "kill_process" => handle_kill(ctx, cmd).await,
        _ => reject(ctx, &cmd.action, None, RejectReason::NotAllowed).await,
    }
}

async fn handle_list(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "list_processes";
    send_snapshot(ctx).await;
    accept(ctx, action, None, None).await;
    command_ack(ctx, cmd, true, None).await;
}

async fn handle_kill(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "kill_process";
    let Some(entry_id) = cmd.item_id.as_deref().filter(|s| !s.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };

    let Some(tracker) = ctx.app.try_state::<ProcTracker>() else {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, cmd, false, Some("unavailable")).await;
        return;
    };

    // SEC-013: only entries the ProcTracker actually tracks and has live
    // processes for — and only the user's work the list shows: app plumbing
    // (SSH agent, probes, translators…) is never stopped from a phone.
    let targets: Vec<_> = tracker
        .targets(Some(&[entry_id.to_string()]))
        .into_iter()
        .filter(|t| !t.kind.is_infra())
        .collect();
    if targets.is_empty() {
        reject(ctx, action, None, RejectReason::NotFound).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
        return;
    }

    // For a live run entry: cancel via the registry first, mirroring the desktop's Stop.
    for t in &targets {
        if t.kind == ProcKind::Run && t.state == ProcState::Active {
            if let Some(run_id) = &t.run_id {
                if ctx.registry.lock().await.contains_key(run_id) {
                    let _ = crate::commands::runs::cancel_run_inner(
                        &ctx.registry,
                        &ctx.db,
                        run_id,
                        true,
                    )
                    .await;
                }
            }
        }
    }

    // Send SIGTERM → grace → SIGKILL to the process tree.
    let pids: Vec<(u32, String)> = targets.iter().flat_map(|t| t.pids.clone()).collect();
    let groups: Vec<u32> = targets.iter().flat_map(|t| t.groups.clone()).collect();
    crate::procs::terminate(pids, groups, false, Duration::from_secs(3)).await;

    accept(ctx, action, None, None).await;
    command_ack(ctx, cmd, true, None).await;

    // Push a fresh snapshot so the phone's list is immediately updated.
    send_snapshot(ctx).await;
}

#[cfg(test)]
mod tests {
    use crate::remote::protocol::RemoteProcEntry;

    #[test]
    fn remote_proc_entry_serializes_state() {
        let e = RemoteProcEntry {
            id: "abc".into(),
            label: "test run".into(),
            run_id: Some("r1".into()),
            project_name: Some("my-project".into()),
            pid: Some(1234),
            uptime_secs: 42,
            state: "active".into(),
        };
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(j["id"], "abc");
        assert_eq!(j["state"], "active");
        assert_eq!(j["pid"], 1234);
        assert_eq!(j["uptime_secs"], 42);
        // Optional fields present when Some.
        assert_eq!(j["run_id"], "r1");
        assert_eq!(j["project_name"], "my-project");
    }

    #[test]
    fn remote_proc_entry_omits_absent_optionals() {
        let e = RemoteProcEntry {
            id: "x".into(),
            label: "y".into(),
            run_id: None,
            project_name: None,
            pid: None,
            uptime_secs: 0,
            state: "orphan".into(),
        };
        let j = serde_json::to_value(&e).unwrap();
        // skip_serializing_if = "Option::is_none" means these keys are absent.
        assert!(j.get("run_id").is_none());
        assert!(j.get("project_name").is_none());
        assert!(j.get("pid").is_none());
    }
}
