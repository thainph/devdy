//! Remote Control view of a conductor's workers: list them, stop one, change
//! the worker cap — the phone's version of the desktop Worker side panel.
//!
//! Advertised as the host feature
//! [`FEATURE_CONDUCTOR_WORKERS`](crate::remote::protocol::FEATURE_CONDUCTOR_WORKERS).
//! Everything reuses the desktop paths: [`crate::conductor::commands::conductor_detail`]
//! (the panel's `get_conductor_detail`), `set_max_workers_inner` and the
//! `cancel_run` path. A worker is an ordinary run, so opening one goes through
//! `open_run` like any other.
//!
//! Every list the Controller asks for is kept live: a worker starting, ending
//! or starting / stopping to wait on a prompt re-pushes its conductor's list.
//! Only run metadata is on the wire — never the conductor's token, a worker's
//! instruction or its prompt.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Listener, Manager};

use crate::conductor::commands::{conductor_detail, ConductorDetail};
use crate::db::Db;
use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, ConductorWorkerInfo, StreamPayload};
use crate::remote::{RemoteBus, RemoteRunEvent};

/// How long the live lists wait for a burst of changes to settle.
const LIVE_DEBOUNCE: Duration = Duration::from_millis(300);
/// How many conductors one Controller keeps live at once (the oldest listed
/// one drops out first). A phone looks at one session at a time.
const WATCH_MAX: usize = 4;

// ---- Wire shape ----------------------------------------------------------------

/// The conductor's vocabulary for a worker's run status (`session_list`), with
/// an errored run shown as failed rather than idle.
pub fn display_status(run_status: &str) -> &'static str {
    match run_status {
        "running" => "running",
        "failed" | "error" => "failed",
        "cancelled" => "cancelled",
        "interrupted" => "interrupted",
        _ => "idle",
    }
}

/// Split a worker title `"[role] text"` (how `session_spawn` names workers)
/// into its role and the rest. A title without the prefix is all text.
pub fn split_role_title(title: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) else {
        return (None, None);
    };
    if let Some(rest) = title.strip_prefix('[') {
        if let Some((role, text)) = rest.split_once(']') {
            let role = role.trim();
            if !role.is_empty() {
                let text = text.trim();
                return (
                    Some(role.to_string()),
                    (!text.is_empty()).then(|| text.to_string()),
                );
            }
        }
    }
    (None, Some(title.to_string()))
}

/// The `conductor_workers` frame for a conductor's detail. The role comes from
/// the worker's `spawn` event (what the conductor asked for), else from its
/// title. `awaiting` says whether a worker has an open permission prompt.
pub fn to_wire(
    conductor_run_id: &str,
    detail: &ConductorDetail,
    awaiting: impl Fn(&str) -> bool,
) -> StreamPayload {
    let spawned_roles: HashMap<&str, &str> = detail
        .events
        .iter()
        .filter(|e| e.kind == "spawn")
        .filter_map(|e| {
            Some((
                e.payload.get("worker_id")?.as_str()?,
                e.payload.get("role_label")?.as_str()?,
            ))
        })
        .collect();
    let workers = detail
        .workers
        .iter()
        .map(|w| {
            let (title_role, title) = split_role_title(w.title.as_deref());
            let role_label = spawned_roles
                .get(w.worker_id.as_str())
                .map(|r| r.to_string())
                .filter(|r| !r.trim().is_empty())
                .or(title_role);
            ConductorWorkerInfo {
                id: w.worker_id.clone(),
                role_label,
                title,
                status: display_status(&w.status).to_string(),
                run_status: w.status.clone(),
                awaiting_permission: awaiting(&w.worker_id),
                engine: w.engine.clone(),
                model: w.model.clone().filter(|m| !m.trim().is_empty()),
                last_activity_at: w.last_activity_at.clone(),
                project_id: w.project_id.clone(),
            }
        })
        .collect();
    StreamPayload::ConductorWorkers {
        conductor_run_id: conductor_run_id.to_string(),
        max_workers: detail.session.as_ref().map(|s| s.max_workers),
        workers,
    }
}

/// The conductor `run_id` works for, or None for a run that is not a worker.
pub async fn worker_parent(db: &Db, run_id: &str) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>("SELECT conductor_run_id FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .flatten()
        .filter(|c| !c.trim().is_empty())
}

/// Name a worker's conductor on its permission prompt (other frames pass through).
pub fn with_conductor(mut payload: StreamPayload, conductor: Option<String>) -> StreamPayload {
    if let StreamPayload::PermissionRequest {
        conductor_run_id, ..
    } = &mut payload
    {
        *conductor_run_id = conductor;
    }
    payload
}

/// Whether a worker has a prompt nobody answered yet.
fn awaiting_permission(worker_id: &str) -> bool {
    !crate::runs::permission::pending_for(worker_id).is_empty()
}

async fn send_workers(ctx: &HandlerCtx, conductor_run_id: &str) -> bool {
    match conductor_detail(&ctx.db, conductor_run_id).await {
        Ok(detail) => {
            send_payload(ctx, to_wire(conductor_run_id, &detail, awaiting_permission)).await;
            true
        }
        Err(e) => {
            tracing::debug!(event = "remote_conductor_workers_failed", error = %e);
            false
        }
    }
}

// ---- Live lists ----------------------------------------------------------------

/// The conductors a Controller listed, kept live until the session ends.
/// Dropped with the session's [`HandlerCtx`].
pub struct LiveConductorWorkers {
    watched: Arc<Mutex<VecDeque<String>>>,
    app: AppHandle,
    listener: tauri::EventId,
    tasks: Vec<tokio::task::AbortHandle>,
}

impl Drop for LiveConductorWorkers {
    fn drop(&mut self) {
        self.app.unlisten(self.listener);
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl LiveConductorWorkers {
    fn watch(&self, conductor_run_id: &str) {
        let mut w = self.watched.lock().unwrap_or_else(|e| e.into_inner());
        w.retain(|c| c != conductor_run_id);
        w.push_back(conductor_run_id.to_string());
        while w.len() > WATCH_MAX {
            w.pop_front();
        }
    }
}

/// What changed: one run (a worker's status / prompt), or anything (the run
/// list moved — a worker was spawned or resumed).
type Change = Option<String>;

fn live(ctx: &Arc<HandlerCtx>) -> &LiveConductorWorkers {
    ctx.live_conductor.get_or_init(|| start_live(ctx))
}

fn start_live(ctx: &Arc<HandlerCtx>) -> LiveConductorWorkers {
    let watched: Arc<Mutex<VecDeque<String>>> = Arc::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Change>();
    let mut tasks = Vec::new();

    // Starting a run (a spawn, a resume) re-sends the run list.
    let runs_tx = tx.clone();
    let listener = ctx
        .app
        .listen_any(crate::remote::live_lists::RUNS_CHANGED_EVENT, move |_| {
            let _ = runs_tx.send(None);
        });
    // A run ending and a prompt opening / closing come over the bus.
    if let Some(bus) = ctx.app.try_state::<RemoteBus>() {
        let mut bus_rx = bus.subscribe();
        tasks.push(
            tokio::spawn(async move {
                loop {
                    let change = match bus_rx.recv().await {
                        Ok(
                            RemoteRunEvent::Done { run_id, .. }
                            | RemoteRunEvent::PermissionRequest { run_id, .. }
                            | RemoteRunEvent::PermissionResolved { run_id, .. },
                        ) => Some(run_id),
                        Ok(_) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    };
                    if tx.send(change).is_err() {
                        break;
                    }
                }
            })
            .abort_handle(),
        );
    }

    let weak = Arc::downgrade(ctx);
    let watched_task = watched.clone();
    tasks.push(
        tokio::spawn(async move {
            while let Some(first) = rx.recv().await {
                tokio::time::sleep(LIVE_DEBOUNCE).await;
                let mut changes = vec![first];
                while let Ok(more) = rx.try_recv() {
                    changes.push(more);
                }
                let Some(ctx) = weak.upgrade() else { break };
                let list: Vec<String> = watched_task
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .iter()
                    .cloned()
                    .collect();
                if list.is_empty() {
                    continue;
                }
                let due = if changes.iter().any(Option::is_none) {
                    list
                } else {
                    let mut due = Vec::new();
                    for run_id in changes.into_iter().flatten() {
                        let parent = worker_parent(&ctx.db, &run_id).await;
                        if let Some(c) = parent.filter(|c| list.contains(c) && !due.contains(c)) {
                            due.push(c);
                        }
                    }
                    due
                };
                for c in due {
                    send_workers(&ctx, &c).await;
                }
            }
        })
        .abort_handle(),
    );

    LiveConductorWorkers {
        watched,
        app: ctx.app.clone(),
        listener,
        tasks,
    }
}

// ---- Dispatch ------------------------------------------------------------------

pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    // Gate 0 already proved a named run exists; every action names the conductor.
    let Some(conductor) = cmd.run_id.clone().filter(|r| !r.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    match action {
        "conductor_workers_list" => {
            live(ctx).watch(&conductor);
            if send_workers(ctx, &conductor).await {
                accept(ctx, action, Some(&conductor), None).await;
                command_ack(ctx, cmd, true, None).await;
            } else {
                reject(ctx, action, Some(&conductor), RejectReason::Malformed).await;
                command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            }
        }
        "conductor_worker_cancel" => cancel_worker(ctx, cmd, &conductor).await,
        "conductor_set_max_workers" => set_max_workers(ctx, cmd, &conductor).await,
        _ => reject(ctx, action, Some(&conductor), RejectReason::NotAllowed).await,
    }
}

/// Whether `worker_id` is one of `conductor_run_id`'s workers.
pub async fn is_worker_of(db: &Db, conductor_run_id: &str, worker_id: &str) -> bool {
    worker_parent(db, worker_id).await.as_deref() == Some(conductor_run_id)
}

/// Stop one worker, exactly like the desktop's Stop (`cancel_run`). The
/// conductor hears about it the way it does for a desktop stop.
async fn cancel_worker(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload, conductor: &str) {
    let action = "conductor_worker_cancel";
    let Some(worker) = cmd.item_id.clone().filter(|w| !w.trim().is_empty()) else {
        reject(ctx, action, Some(conductor), RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    if !is_worker_of(&ctx.db, conductor, &worker).await {
        reject(ctx, action, Some(conductor), RejectReason::NotFound).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
        return;
    }
    match crate::commands::runs::cancel_run_inner(&ctx.registry, &ctx.db, &worker, true).await {
        Ok(()) => {
            accept(ctx, action, Some(&worker), None).await;
            command_ack(ctx, cmd, true, None).await;
            // A worker that was not live sends no `done`: push the new status.
            send_workers(ctx, conductor).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_conductor_worker_cancel_failed", error = %e);
            reject(ctx, action, Some(&worker), RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        }
    }
}

/// Change the conductor's worker cap (the desktop's max-workers stepper).
async fn set_max_workers(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload, conductor: &str) {
    let action = "conductor_set_max_workers";
    let (Some(max), Some(cst)) = (
        cmd.max_workers.filter(|m| *m >= 1),
        ctx.app.try_state::<crate::conductor::ConductorState>(),
    ) else {
        reject(ctx, action, Some(conductor), RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    let max = u32::try_from(max).unwrap_or(u32::MAX);
    match crate::conductor::commands::set_max_workers_inner(&ctx.db, cst.inner(), conductor, max)
        .await
    {
        Ok(applied) => {
            accept(
                ctx,
                action,
                Some(conductor),
                Some(&format!("max_workers={applied}")),
            )
            .await;
            command_ack(ctx, cmd, true, None).await;
            // The desktop panel re-reads the detail on this signal.
            let _ = ctx.app.emit(
                &format!("conductor:changed:{conductor}"),
                serde_json::json!({ "kind": "max_workers" }),
            );
            send_workers(ctx, conductor).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_conductor_set_max_workers_failed", error = %e);
            reject(ctx, action, Some(conductor), RejectReason::NotFound).await;
            command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conductor::commands::{ConductorEvent, ConductorSessionRow, ConductorWorker};
    use sqlx::sqlite::SqlitePoolOptions;

    fn worker(id: &str, title: Option<&str>, status: &str) -> ConductorWorker {
        ConductorWorker {
            worker_id: id.into(),
            title: title.map(str::to_string),
            status: status.into(),
            engine: "claude".into(),
            model: Some("claude-opus-5-5".into()),
            claude_account_id: Some("acct".into()),
            codex_account_id: None,
            model_pin: None,
            project_id: "p1".into(),
            last_activity_at: Some("2026-12-01T00:00:00Z".into()),
        }
    }

    #[test]
    fn statuses_map_to_the_conductor_vocabulary() {
        assert_eq!(display_status("running"), "running");
        assert_eq!(display_status("done"), "idle");
        assert_eq!(display_status("fetched"), "idle");
        assert_eq!(display_status("failed"), "failed");
        assert_eq!(display_status("error"), "failed");
        assert_eq!(display_status("cancelled"), "cancelled");
        assert_eq!(display_status("interrupted"), "interrupted");
    }

    #[test]
    fn titles_split_into_role_and_text() {
        assert_eq!(
            split_role_title(Some("[reviewer] Check PR #4")),
            (Some("reviewer".into()), Some("Check PR #4".into()))
        );
        assert_eq!(
            split_role_title(Some("[worker]")),
            (Some("worker".into()), None)
        );
        assert_eq!(
            split_role_title(Some("Plain title")),
            (None, Some("Plain title".into()))
        );
        assert_eq!(
            split_role_title(Some("[] odd")),
            (None, Some("[] odd".into()))
        );
        assert_eq!(split_role_title(Some("  ")), (None, None));
        assert_eq!(split_role_title(None), (None, None));
    }

    #[test]
    fn detail_shapes_into_the_wire_frame() {
        let detail = ConductorDetail {
            session: Some(ConductorSessionRow {
                id: "c".into(),
                project_id: "p1".into(),
                goal: "secret goal".into(),
                status: "running".into(),
                max_workers: 3,
                worker_count: 2,
                created_at: "2026-12-01".into(),
                finished_at: None,
            }),
            workers: vec![
                worker("w1", Some("[impl] Build it"), "running"),
                worker("w2", None, "error"),
            ],
            events: vec![ConductorEvent {
                ts: "2026-12-01".into(),
                kind: "spawn".into(),
                payload: serde_json::json!({ "worker_id": "w2", "role_label": "tester" }),
            }],
        };
        let v = serde_json::to_value(to_wire("c", &detail, |id| id == "w1")).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "kind": "conductor_workers", "conductor_run_id": "c", "max_workers": 3,
                "workers": [
                    {
                        "id": "w1", "role_label": "impl", "title": "Build it", "status": "running",
                        "run_status": "running", "awaiting_permission": true, "engine": "claude",
                        "model": "claude-opus-5-5", "last_activity_at": "2026-12-01T00:00:00Z",
                        "project_id": "p1"
                    },
                    {
                        "id": "w2", "role_label": "tester", "status": "failed", "run_status": "error",
                        "engine": "claude", "model": "claude-opus-5-5",
                        "last_activity_at": "2026-12-01T00:00:00Z", "project_id": "p1"
                    }
                ]
            })
        );
        // Run metadata only: no goal, account or instruction leaks onto the wire.
        let text = v.to_string();
        assert!(!text.contains("secret goal") && !text.contains("acct"));
    }

    #[test]
    fn a_run_without_a_session_lists_no_cap() {
        let detail = ConductorDetail {
            session: None,
            workers: vec![],
            events: vec![],
        };
        let v = serde_json::to_value(to_wire("r", &detail, |_| false)).unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "kind": "conductor_workers", "conductor_run_id": "r", "workers": [] })
        );
    }

    #[test]
    fn only_permission_requests_carry_the_conductor() {
        let req = StreamPayload::PermissionRequest {
            run_id: "w".into(),
            request_id: "q".into(),
            tool: "Bash".into(),
            input: serde_json::Value::Null,
            cwd: None,
            once_only: false,
            conductor_run_id: None,
        };
        let v = serde_json::to_value(with_conductor(req, Some("c".into()))).unwrap();
        assert_eq!(v["conductor_run_id"], "c");
        let done = StreamPayload::Done {
            run_id: "w".into(),
            status: "done".into(),
        };
        let v = serde_json::to_value(with_conductor(done, Some("c".into()))).unwrap();
        assert!(v.get("conductor_run_id").is_none());
    }

    #[tokio::test]
    async fn parents_and_ownership_come_from_the_run_rows() {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'proj', '/tmp/p1', '2026-01-01')")
            .execute(&db)
            .await
            .unwrap();
        for (id, parent) in [
            ("c", None),
            ("w", Some("c")),
            ("other", None),
            ("blank", Some(" ")),
        ] {
            sqlx::query(
                "INSERT INTO runs (id, project_id, type, status, engine, created_at, conductor_run_id)
                 VALUES (?, 'p1', 'session', 'done', 'claude', '2026-01-01', ?)",
            )
            .bind(id)
            .bind(parent)
            .execute(&db)
            .await
            .unwrap();
        }
        assert_eq!(worker_parent(&db, "w").await.as_deref(), Some("c"));
        assert_eq!(worker_parent(&db, "c").await, None);
        assert_eq!(worker_parent(&db, "blank").await, None);
        assert_eq!(worker_parent(&db, "missing").await, None);
        assert!(is_worker_of(&db, "c", "w").await);
        assert!(
            !is_worker_of(&db, "other", "w").await,
            "a worker of another conductor"
        );
        assert!(!is_worker_of(&db, "c", "other").await);

        // The panel's detail lists the worker with its activity time.
        let detail = conductor_detail(&db, "c").await.unwrap();
        assert_eq!(detail.workers.len(), 1);
        assert_eq!(
            detail.workers[0].last_activity_at.as_deref(),
            Some("2026-01-01")
        );
    }
}
