//! Remote Control background-process actions ([`FEATURE_PROCESSES`]).
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_PROCESSES`](crate::remote::protocol::FEATURE_PROCESSES) — the
//! gate lives in [`crate::remote::handler::handle`].
//!
//! `list_processes` sends a sanitised snapshot: label, run id, project name,
//! root-process pid, uptime, state, kind, cpu, rss and the child processes'
//! command lines for display (see [`display_command`]).
//!
//! `kill_process` accepts only entry ids tracked by
//! [`crate::procs::ProcTracker`] — never arbitrary pids from the client
//! (SEC-013). An active run entry is cancelled first (mirrors the desktop's
//! Stop button) before its process tree is terminated.
//!
//! `kill_pid` accepts only pids owned by a non-infra tracked entry (SEC-013
//! variant). The entry's ownership is verified before signalling.
//!
//! `cleanup_leftovers` stops the leftover / orphan entries the phone lists
//! (`item_ids`): each must still be a settled leftover or orphan, non-infra
//! entry — anything else (active again, still in its release grace, gone) is
//! skipped.

use crate::procs::{ProcHistorySamples, ProcKind, ProcState, ProcTracker};
use crate::remote::command::RejectReason;
use crate::remote::handler::{
    accept, command_ack, command_ack_count, reject, send_payload, HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, RemoteChildProc, RemoteProcEntry, StreamPayload};
use std::sync::Arc;
use std::time::Duration;
use tauri::Manager;

/// A process command line as the phone shows it: argv[0] reduced to its file
/// name, home directories (`/Users/<name>`, `/home/<name>`) shown as `~`,
/// secrets masked, truncated to `max` bytes.
fn display_command(cmd: &str, max: usize) -> String {
    let cmd = cmd.trim_start();
    let (argv0, rest) = cmd.split_once(char::is_whitespace).unwrap_or((cmd, ""));
    let name = argv0.rsplit('/').next().unwrap_or(argv0);
    let line = if rest.is_empty() {
        name.to_string()
    } else {
        format!("{name} {rest}")
    };
    redact_command(&strip_home_dirs(&line), max)
}

/// Replace `/Users/<name>` and `/home/<name>` with `~` so no account name
/// leaves the Host.
fn strip_home_dirs(s: &str) -> String {
    static HOME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"/(?:Users|home)/[^/\s]+").expect("valid regex")
    });
    HOME.replace_all(s, "~").into_owned()
}

/// Mask secrets and truncate a process command line to at most `max` bytes.
fn redact_command(cmd: &str, max: usize) -> String {
    let redacted = crate::runs::runtime::sanitize(cmd);
    if redacted.len() <= max {
        redacted
    } else {
        // Truncate at a char boundary.
        let mut end = max;
        while !redacted.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &redacted[..end])
    }
}

/// Build and push the current non-infra process snapshot to the Controller.
async fn send_snapshot(ctx: &HandlerCtx) {
    let Some(tracker) = ctx.app.try_state::<ProcTracker>() else {
        send_payload(
            ctx,
            StreamPayload::ProcessList {
                entries: vec![],
                cpu_history: vec![],
                rss_history: vec![],
                sys_mem_total: Some(crate::runs::runtime_snapshot::total_mem_kb()),
                sys_cpu_count: Some(
                    std::thread::available_parallelism()
                        .map(|n| n.get() as u32)
                        .unwrap_or(1),
                ),
                activity: crate::remote::run_menu::live_activity(&ctx.registry).await,
                run_now: crate::remote::run_menu::live_now(&ctx.registry).await,
                run_metrics: crate::remote::run_menu::live_metrics(
                    &ctx.registry,
                    &ctx.db,
                    &Default::default(),
                )
                .await,
            },
        )
        .await;
        return;
    };
    let snap = crate::procs::commands::snapshot(&ctx.app, tracker.inner(), &ctx.db).await;
    // Per-run totals from the sample just taken (no extra `ps`).
    let run_usage = crate::runs::runtime_snapshot::per_run_usage(&tracker.view());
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
            let kind_str = serde_json::to_value(e.kind)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "run".to_string());
            let processes: Vec<RemoteChildProc> = e
                .processes
                .iter()
                .map(|p| RemoteChildProc {
                    pid: p.pid,
                    ppid: p.ppid,
                    command: display_command(&p.command, 200),
                    cpu: p.cpu,
                    rss_kb: p.rss_kb,
                    started_at: p.started_at.clone(),
                    is_root: p.is_root,
                })
                .collect();
            RemoteProcEntry {
                id: e.id.clone(),
                label: e.label.clone(),
                run_id: e.run_id.clone(),
                project_name: e.project_name.clone(),
                pid: root_pid,
                uptime_secs: now_secs.saturating_sub(created_secs),
                state: state_str,
                kind: kind_str,
                cpu: e.cpu,
                rss_kb: e.rss_kb,
                project_id: e.project_id.clone(),
                created_at: e.created_at.clone(),
                ended_at: e.ended_at.clone(),
                processes,
            }
        })
        .collect();
    let (cpu_history, rss_history) = ctx
        .app
        .try_state::<ProcHistorySamples>()
        .map(|h| h.read())
        .unwrap_or_default();
    send_payload(
        ctx,
        StreamPayload::ProcessList {
            entries,
            cpu_history,
            rss_history,
            sys_mem_total: Some(crate::runs::runtime_snapshot::total_mem_kb()),
            sys_cpu_count: Some(
                std::thread::available_parallelism()
                    .map(|n| n.get() as u32)
                    .unwrap_or(1),
            ),
            activity: crate::remote::run_menu::live_activity(&ctx.registry).await,
            run_now: crate::remote::run_menu::live_now(&ctx.registry).await,
            run_metrics: crate::remote::run_menu::live_metrics(&ctx.registry, &ctx.db, &run_usage)
                .await,
        },
    )
    .await;
}

pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "list_processes" => handle_list(ctx, cmd).await,
        "kill_process" => handle_kill(ctx, cmd).await,
        "kill_pid" => handle_kill_pid(ctx, cmd).await,
        "cleanup_leftovers" => handle_cleanup_leftovers(ctx, cmd).await,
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

    // `force`: the desktop's Force kill (SIGKILL at once) — the same targets,
    // so the same SEC-013 limits.
    stop_targets(ctx, &targets, cmd.force == Some(true)).await;

    accept(ctx, action, None, None).await;
    command_ack(ctx, cmd, true, None).await;

    // Push a fresh snapshot so the phone's list is immediately updated.
    send_snapshot(ctx).await;
}

async fn handle_kill_pid(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "kill_pid";
    let Some(pid_str) = cmd.item_id.as_deref().filter(|s| !s.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    let Ok(pid) = pid_str.trim().parse::<u32>() else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };

    let Some(tracker) = ctx.app.try_state::<ProcTracker>() else {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, cmd, false, Some("unavailable")).await;
        return;
    };

    // SEC-013 variant: verify the pid belongs to a non-infra tracked entry.
    let Some((entry_id, start)) = tracker.owner_of(pid) else {
        reject(ctx, action, None, RejectReason::NotFound).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
        return;
    };

    let targets = tracker.targets(Some(std::slice::from_ref(&entry_id)));
    let Some(target) = targets.first() else {
        reject(ctx, action, None, RejectReason::NotFound).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
        return;
    };

    if target.kind.is_infra() {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    crate::procs::terminate(vec![(pid, start)], vec![], false, Duration::from_secs(3)).await;

    accept(ctx, action, None, None).await;
    command_ack(ctx, cmd, true, None).await;

    send_snapshot(ctx).await;
}

async fn handle_cleanup_leftovers(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "cleanup_leftovers";
    let ids: Vec<String> = cmd
        .item_ids
        .iter()
        .flatten()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect();
    if ids.is_empty() {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    }

    let Some(tracker) = ctx.app.try_state::<ProcTracker>() else {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, cmd, false, Some("unavailable")).await;
        return;
    };

    // Only what the phone listed, and only while it is still a settled
    // leftover / orphan of the user's work.
    let targets: Vec<_> = tracker
        .settled_targets(&ids)
        .into_iter()
        .filter(|t| is_cleanup_target(t.kind, t.state))
        .collect();
    stop_targets(ctx, &targets, false).await;

    accept(ctx, action, None, None).await;
    // The Dashboard's toast says how many it stopped (as the desktop's does).
    command_ack_count(ctx, cmd, targets.len() as u64).await;

    send_snapshot(ctx).await;
}

/// Whether "clean up" may stop an entry of this kind in this state.
fn is_cleanup_target(kind: ProcKind, state: ProcState) -> bool {
    !kind.is_infra() && matches!(state, ProcState::Leftover | ProcState::Orphan)
}

/// Stop entries as the desktop's Stop does: a live run is cancelled first,
/// then each process tree gets SIGTERM → grace → SIGKILL (`force`: SIGKILL
/// at once, the desktop's Force kill).
async fn stop_targets(ctx: &HandlerCtx, targets: &[crate::procs::StopTarget], force: bool) {
    for t in targets {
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
    if targets.is_empty() {
        return;
    }
    let pids: Vec<(u32, String)> = targets.iter().flat_map(|t| t.pids.clone()).collect();
    let groups: Vec<u32> = targets.iter().flat_map(|t| t.groups.clone()).collect();
    crate::procs::terminate(pids, groups, force, Duration::from_secs(3)).await;
}

#[cfg(test)]
mod tests {
    use crate::remote::protocol::{RemoteChildProc, RemoteProcEntry};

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
            kind: "run".into(),
            cpu: 1.5,
            rss_kb: 2048,
            project_id: Some("proj1".into()),
            created_at: "2024-01-01T00:00:00Z".into(),
            ended_at: None,
            processes: vec![],
        };
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(j["id"], "abc");
        assert_eq!(j["state"], "active");
        assert_eq!(j["pid"], 1234);
        assert_eq!(j["uptime_secs"], 42);
        assert_eq!(j["kind"], "run");
        assert_eq!(j["cpu"], 1.5);
        assert_eq!(j["rss_kb"], 2048);
        // Optional fields present when Some.
        assert_eq!(j["run_id"], "r1");
        assert_eq!(j["project_name"], "my-project");
        assert_eq!(j["project_id"], "proj1");
        // Vec::is_empty → omitted.
        assert!(j.get("processes").is_none());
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
            kind: "run".into(),
            cpu: 0.0,
            rss_kb: 0,
            project_id: None,
            created_at: "2024-01-01T00:00:00Z".into(),
            ended_at: None,
            processes: vec![],
        };
        let j = serde_json::to_value(&e).unwrap();
        // skip_serializing_if = "Option::is_none" means these keys are absent.
        assert!(j.get("run_id").is_none());
        assert!(j.get("project_name").is_none());
        assert!(j.get("pid").is_none());
        assert!(j.get("project_id").is_none());
        assert!(j.get("ended_at").is_none());
    }

    #[test]
    fn remote_child_proc_serializes() {
        let p = RemoteChildProc {
            pid: 123,
            ppid: 1,
            command: "node server.js".into(),
            cpu: 0.5,
            rss_kb: 512,
            started_at: Some("2024-01-01T00:00:00Z".into()),
            is_root: true,
        };
        let j = serde_json::to_value(&p).unwrap();
        assert_eq!(j["pid"], 123);
        assert_eq!(j["command"], "node server.js");
        assert_eq!(j["is_root"], true);
    }

    #[test]
    fn redact_command_truncates_long_strings() {
        use super::redact_command;
        let long = "a".repeat(300);
        let out = redact_command(&long, 200);
        // Should be ≤ 200 chars (the '…' might push byte length slightly over if
        // the cutoff lands mid-multibyte, but for ASCII it's exactly 200).
        assert!(
            out.chars().count() <= 201,
            "got {} chars",
            out.chars().count()
        );
        assert!(out.ends_with('…'));
    }

    #[test]
    fn redact_command_short_string_unchanged() {
        use super::redact_command;
        let s = "node index.js";
        assert_eq!(redact_command(s, 200), s);
    }

    #[test]
    fn display_command_keeps_only_the_program_name() {
        use super::display_command;
        assert_eq!(
            display_command("/Users/someone/.nvm/versions/node/v22/bin/node /Users/someone/app/server.js --port 3000", 200),
            "node ~/app/server.js --port 3000"
        );
        assert_eq!(display_command("/home/dev/bin/tool", 200), "tool");
        assert_eq!(display_command("sleep 60", 200), "sleep 60");
    }

    #[test]
    fn kill_process_reads_force_and_defaults_to_graceful() {
        let parse = |v: serde_json::Value| {
            serde_json::from_value::<crate::remote::protocol::CmdPayload>(v).unwrap()
        };
        let forced = parse(
            serde_json::json!({ "kind": "cmd", "action": "kill_process", "item_id": "e1", "force": true }),
        );
        assert_eq!(forced.force, Some(true));
        let plain =
            parse(serde_json::json!({ "kind": "cmd", "action": "kill_process", "item_id": "e1" }));
        assert_eq!(plain.force, None, "an older Controller stops gracefully");
    }

    #[test]
    fn cleanup_only_takes_settled_leftovers_of_user_work() {
        use super::is_cleanup_target;
        use crate::procs::{ProcKind, ProcState};
        assert!(is_cleanup_target(ProcKind::Run, ProcState::Leftover));
        assert!(is_cleanup_target(ProcKind::Run, ProcState::Orphan));
        assert!(!is_cleanup_target(ProcKind::Run, ProcState::Active));
        assert!(!is_cleanup_target(ProcKind::SshAgent, ProcState::Orphan));
    }

    #[test]
    fn pid_owned_by_infra_entry_is_refused() {
        // Infra guard: is_infra() returns true for non-Run kinds.
        assert!(crate::procs::ProcKind::SshAgent.is_infra());
        assert!(crate::procs::ProcKind::Probe.is_infra());
        assert!(!crate::procs::ProcKind::Run.is_infra());
    }

    // ── run_metrics in process_list frame ────────────────────────────────────

    #[test]
    fn process_list_frame_carries_run_metrics_only_when_present() {
        use crate::remote::protocol::{RunMetricsInfo, StreamPayload};
        let frame = |run_metrics| StreamPayload::ProcessList {
            entries: vec![],
            cpu_history: vec![],
            rss_history: vec![],
            sys_mem_total: None,
            sys_cpu_count: None,
            activity: vec![],
            run_now: vec![],
            run_metrics,
        };
        let j = serde_json::to_value(frame(vec![])).unwrap();
        assert!(j.get("run_metrics").is_none());
        let j = serde_json::to_value(frame(vec![RunMetricsInfo {
            run_id: "r1".into(),
            cpu: 4.5,
            rss_bytes: 1_048_576,
            context_used: Some(1_000),
            context_limit: Some(200_000),
        }]))
        .unwrap();
        assert_eq!(
            j["run_metrics"],
            serde_json::json!([{"run_id": "r1", "cpu": 4.5, "rss_bytes": 1_048_576, "context_used": 1_000, "context_limit": 200_000}])
        );
    }

    // ── G8: sys_mem_total in process_list frame ──────────────────────────────

    #[test]
    fn process_list_frame_includes_sys_mem_total() {
        use crate::remote::protocol::StreamPayload;
        let payload = StreamPayload::ProcessList {
            entries: vec![],
            cpu_history: vec![],
            rss_history: vec![],
            sys_mem_total: Some(16_777_216), // 16 GiB in KiB
            sys_cpu_count: None,
            activity: vec![],
            run_now: vec![],
            run_metrics: vec![],
        };
        let j = serde_json::to_value(&payload).unwrap();
        assert_eq!(j["kind"], "process_list");
        assert_eq!(j["sys_mem_total"], 16_777_216_u64);
    }

    #[test]
    fn process_list_frame_omits_sys_mem_total_when_none() {
        use crate::remote::protocol::StreamPayload;
        let payload = StreamPayload::ProcessList {
            entries: vec![],
            cpu_history: vec![],
            rss_history: vec![],
            sys_mem_total: None,
            sys_cpu_count: None,
            activity: vec![],
            run_now: vec![],
            run_metrics: vec![],
        };
        let j = serde_json::to_value(&payload).unwrap();
        assert_eq!(j["kind"], "process_list");
        // skip_serializing_if = "Option::is_none" means the key must not appear.
        assert!(
            j.get("sys_mem_total").is_none(),
            "sys_mem_total must be absent when None"
        );
    }

    #[test]
    fn process_list_frame_includes_sys_cpu_count() {
        use crate::remote::protocol::StreamPayload;
        let payload = StreamPayload::ProcessList {
            entries: vec![],
            cpu_history: vec![],
            rss_history: vec![],
            sys_mem_total: None,
            sys_cpu_count: Some(8),
            activity: vec![],
            run_now: vec![],
            run_metrics: vec![],
        };
        let j = serde_json::to_value(&payload).unwrap();
        assert_eq!(j["kind"], "process_list");
        assert_eq!(j["sys_cpu_count"], 8_u32);
    }

    #[test]
    fn process_list_frame_omits_sys_cpu_count_when_none() {
        use crate::remote::protocol::StreamPayload;
        let payload = StreamPayload::ProcessList {
            entries: vec![],
            cpu_history: vec![],
            rss_history: vec![],
            sys_mem_total: None,
            sys_cpu_count: None,
            activity: vec![],
            run_now: vec![],
            run_metrics: vec![],
        };
        let j = serde_json::to_value(&payload).unwrap();
        assert_eq!(j["kind"], "process_list");
        assert!(
            j.get("sys_cpu_count").is_none(),
            "sys_cpu_count must be absent when None"
        );
    }
}
