//! Implementation of the `session_*` control tools. Each tool reaches into the
//! app's managed state (`Db`, `RunRegistry`) via the `AppHandle` and reuses the
//! same core the desktop UI / Remote Control use (`start_run_inner`,
//! `send_user_message_inner`, `cancel_run_inner`, `resume_run`).

use serde_json::{json, Value};
use sqlx::Row;
use std::path::Path;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

use super::mcp_http::HttpState;
use crate::commands::runs::{start_run_inner, StartRunPayload};
use crate::db::Db;
use crate::runs::RunRegistry;

const DEFAULT_WAIT_MS: u64 = 120_000;
const MAX_WAIT_MS: u64 = 600_000;
pub(crate) const POLL_INTERVAL_MS: u64 = 400;
/// How long a permission request must stay unanswered before a worker is
/// reported as `awaiting_permission`.
const AWAITING_PERMISSION_MIN_MS: u64 = 10_000;

/// Format an elapsed duration in ms as a short, human-readable string the model
/// can quote verbatim (e.g. "58s", "1m 3s", "10m 0s"). Giving the model a ready
/// string stops it inventing a wait time from the `timeout_ms` ceiling it passed
/// in — the single most common "waited 10 minutes" misreport.
pub(crate) fn format_waited(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins == 0 {
        format!("{secs}s")
    } else {
        format!("{mins}m {secs}s")
    }
}

/// The approvals a worker's sidecar is blocked on, oldest first, or `None` when
/// it isn't waiting on any. A worker stuck here makes no progress until a human
/// answers in the desktop permission drawer, so the conductor should surface it
/// to the user rather than treat the worker as merely slow.
pub(crate) fn awaiting_permission(worker_id: &str) -> Option<Value> {
    let pending = crate::runs::permission::pending_for(worker_id);
    let oldest = pending.first()?;
    let waited_ms = chrono::Utc::now()
        .signed_duration_since(oldest.requested_at)
        .num_milliseconds()
        .max(0) as u64;
    // Standing allow-list answers land within milliseconds; only a request that
    // has sat unanswered for a while means a human is actually needed.
    if waited_ms < AWAITING_PERMISSION_MIN_MS {
        return None;
    }
    Some(json!({
        "count": pending.len(),
        "tools": pending.iter().map(|p| p.event.tool_name.clone()).collect::<Vec<_>>(),
        "since": oldest.requested_at.to_rfc3339(),
        "waited_human": format_waited(waited_ms),
        "note": "Blocked on a permission prompt in the desktop app; it will not progress until the user answers it. Tell the user instead of waiting or cancelling.",
    }))
}

/// Attach `awaiting_permission` to a worker status object when it applies.
fn with_awaiting_permission(mut entry: Value, worker_id: &str) -> Value {
    if let (Some(obj), Some(info)) = (entry.as_object_mut(), awaiting_permission(worker_id)) {
        obj.insert("awaiting_permission".to_string(), info);
    }
    entry
}

/// Route a tool name to its handler. `Ok` payloads are surfaced to the model as
/// JSON; `Err(String)` becomes an MCP `isError` tool result.
pub async fn dispatch(
    state: &HttpState,
    conductor_run_id: &str,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    match name {
        "session_spawn" => session_spawn(state, conductor_run_id, args).await,
        "session_list" => session_list(state, conductor_run_id).await,
        "session_poll" => session_poll(state, conductor_run_id, args).await,
        "session_wait" => session_wait(state, conductor_run_id, args).await,
        "session_read" => session_read(state, conductor_run_id, args).await,
        "session_send" => session_send(state, conductor_run_id, args).await,
        "session_cancel" => session_cancel(state, conductor_run_id, args).await,
        other => Err(format!("unknown tool: {}", other)),
    }
}

/// A project by id, else by name (case-insensitive). A name two projects share
/// is refused: guessing could run a worker in the wrong project.
async fn resolve_project(db: &Db, key: &str) -> Result<String, String> {
    let by_id = sqlx::query_scalar::<_, String>("SELECT id FROM projects WHERE id = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(id) = by_id {
        return Ok(id);
    }
    let ids = sqlx::query_scalar::<_, String>("SELECT id FROM projects WHERE lower(name) = lower(?)")
        .bind(key)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        [] => Err(format!("unknown project `{key}` — use projects_list for ids/names")),
        _ => Err(format!("ambiguous project `{key}`: {} projects share that name — pass the project id", ids.len())),
    }
}

/// A session linked to an open todo that has since moved to another project (or
/// lost its project) must not go on: it would keep working on that todo in the
/// old project's checkout. Sessions of done todos can still be reopened.
pub(crate) async fn ensure_worker_in_todo_project(db: &Db, run_id: &str) -> Result<(), String> {
    let moved: Option<String> = sqlx::query_scalar(
        "SELECT t.id FROM runs r
         JOIN todo_runs ir ON ir.run_id = r.id AND ir.source = 'created_from_item'
         JOIN todos t ON t.id = ir.todo_id
         WHERE r.id = ? AND t.done = 0 AND t.project_id IS NOT r.project_id
         LIMIT 1",
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;
    match moved {
        Some(todo_id) => Err(format!(
            "wrong_project: todo `{todo_id}` moved to another project — this worker can't go on with it here"
        )),
        None => Ok(()),
    }
}

/// The project a worker runs in: a todo pins it to the todo's project (a
/// different explicit `project` is refused), then the explicit project, then
/// the conductor's.
pub(crate) fn worker_project(
    conductor_project: &str,
    todo: Option<(&str, Option<&str>)>,
    explicit: Option<&str>,
) -> Result<String, String> {
    match (todo.and_then(|(_, p)| p), explicit) {
        (Some(tp), Some(p)) if tp != p => Err(format!(
            "wrong_project: the todo belongs to project `{tp}`, not `{p}` — omit `project` to run it in the todo's project"
        )),
        (Some(tp), _) => Ok(tp.to_string()),
        (None, Some(p)) => Ok(p.to_string()),
        (None, None) => Ok(conductor_project.to_string()),
    }
}

fn db(state: &HttpState) -> Db {
    state.app.state::<Db>().inner().clone()
}

fn registry(state: &HttpState) -> RunRegistry {
    state.app.state::<RunRegistry>().inner().clone()
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

async fn session_spawn(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let session = state
        .conductor
        .session(conductor_run_id)
        .ok_or_else(|| "unknown session".to_string())?;

    let prompt = arg_str(&args, "prompt")
        .ok_or_else(|| "`prompt` is required".to_string())?;
    let role_label = arg_str(&args, "role_label").unwrap_or_else(|| "worker".to_string());
    let instruction = arg_str(&args, "instruction");
    // Passed through as the worker's model override. `start_run_inner` resolves it
    // against the WORKER's engine (which may differ from the conductor's) and drops
    // it when it belongs to the other engine, so a cross-engine spawn falls back to
    // that engine's global default instead of leaking the conductor's model.
    let model = arg_str(&args, "model");
    // No override => worker uses the project's default permission mode, exactly
    // like a normal session; its prompts surface in the standard drawer.
    let permission_mode = arg_str(&args, "permission_mode");

    let db = db(state);
    let engine = match arg_str(&args, "engine") {
        Some(e) => e,
        None => crate::commands::settings::resolve_default_engine(&db).await,
    };

    // The worker can work on a todo, in its own worktree. A worker never runs
    // outside its todo's project (see `worker_project`).
    let todo = match arg_str(&args, "todo_id") {
        Some(id) => Some(crate::commands::todos::get_todo(&db, &id).await?),
        None => None,
    };
    let explicit = match arg_str(&args, "project") {
        Some(p) => Some(resolve_project(&db, &p).await?),
        None => None,
    };
    let project_id = worker_project(
        &session.project_id,
        todo.as_ref().map(|t| (t.id.as_str(), t.project_id.as_deref())),
        explicit.as_deref(),
    )?;
    let use_worktree = args.get("worktree").and_then(|v| v.as_bool()).unwrap_or(false);
    // Prepared before taking the start guard: fetch + setup can take minutes and
    // must not hold up other spawns.
    // A project folder that isn't a git repository root (e.g. a workspace around
    // its repos) can't get a Devdy worktree: the worker then runs in the project
    // folder and the conductor is told (`worktree_skipped`).
    let mut worktree_skipped: Option<String> = None;
    let worktree = if use_worktree {
        let hint = todo.as_ref().map(|t| t.text.clone()).unwrap_or_else(|| role_label.clone());
        let hint = hint.lines().next().unwrap_or("").to_string();
        match crate::worktrees::create(&state.app, &db, &project_id, &hint, todo.as_ref().map(|t| t.id.as_str())).await {
            Ok(wt) => Some(wt),
            Err(e) if e.starts_with("not_git_repo") => {
                worktree_skipped = Some(e);
                None
            }
            Err(e) => return Err(e),
        }
    } else {
        None
    };
    let drop_worktree = |db: Db, wt: Option<crate::worktrees::Worktree>| async move {
        if let Some(wt) = wt {
            let _ = crate::worktrees::remove(&db, &wt.id, true).await;
        }
    };

    // Held until the worker is running, so parallel spawns see each other.
    let _start_guard = state.conductor.lock_worker_start().await;
    let running = match count_running_workers(&db, conductor_run_id).await {
        Ok(n) => n,
        Err(e) => {
            drop_worktree(db.clone(), worktree).await;
            return Err(e);
        }
    };

    // Preparing the worktree can take minutes: the todo may have moved to another
    // project meanwhile. Decide again on fresh data, right before the worker exists.
    if let Some(t) = &todo {
        let fresh = match crate::commands::todos::get_todo(&db, &t.id).await {
            Ok(f) => f,
            Err(e) => {
                drop_worktree(db.clone(), worktree).await;
                return Err(e);
            }
        };
        let again = worker_project(&session.project_id, Some((fresh.id.as_str(), fresh.project_id.as_deref())), explicit.as_deref());
        match again {
            Ok(p) if p == project_id => {}
            Ok(_) => {
                drop_worktree(db.clone(), worktree).await;
                return Err(format!("wrong_project: todo `{}` moved to another project while the worker was being prepared — spawn it again", t.id));
            }
            Err(e) => {
                drop_worktree(db.clone(), worktree).await;
                return Err(e);
            }
        }
    }

    let worker_id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let title = truncate(&format!("[{}] {}", role_label, prompt), 80);

    let inserted = sqlx::query(
        "INSERT INTO runs (id, project_id, type, status, engine, created_at, title, role, conductor_run_id, system_instruction, worktree_path)
         VALUES (?, ?, 'session', 'fetched', ?, ?, ?, 'worker', ?, ?, ?)",
    )
    .bind(&worker_id)
    .bind(&project_id)
    .bind(&engine)
    .bind(&now)
    .bind(&title)
    .bind(conductor_run_id)
    // Persisted so a resume (session_send to a stopped worker) re-applies it.
    .bind(&instruction)
    .bind(worktree.as_ref().map(|w| w.path.as_str()))
    .execute(&db)
    .await;
    if let Err(e) = inserted {
        drop_worktree(db.clone(), worktree).await;
        return Err(e.to_string());
    }

    // Reserve the worker slot (enforces the per-conductor concurrency cap).
    if !state.conductor.add_worker(conductor_run_id, &worker_id, running) {
        let _ = sqlx::query("DELETE FROM runs WHERE id = ?")
            .bind(&worker_id)
            .execute(&db)
            .await;
        drop_worktree(db.clone(), worktree).await;
        return Err(cap_reached(session.max_workers));
    }

    let payload = StartRunPayload {
        run_id: worker_id.clone(),
        engine_override: Some(engine.clone()),
        permission_mode_override: permission_mode,
        prompt_override: Some(prompt.clone()),
        model_override: model,
        images: Vec::new(),
        override_budget: false,
        append_system_prompt: instruction,
        conductor_token: None,
    };

    // Linked before the start: a turn that ends at once must find the link to
    // move the todo on to `waiting`.
    if let Some(todo) = &todo {
        crate::focus::start_todo_for_run(&state.app, &db, &todo.id, &worker_id).await;
    }

    if let Err(e) = start_run_inner(state.app.clone(), db.clone(), registry(state), payload).await {
        // start_run_inner may already have marked it running: it never will be,
        // and a "running" row would hold the cap slot and block the worktree's removal.
        let _ = sqlx::query("UPDATE runs SET status = 'failed' WHERE id = ? AND status = 'running'")
            .bind(&worker_id)
            .execute(&db)
            .await;
        if let Some(todo) = &todo {
            crate::focus::undo_todo_start(&state.app, &db, &todo.id, &worker_id).await;
        }
        drop_worktree(db.clone(), worktree).await;
        return Err(e);
    }

    log_event(
        state,
        conductor_run_id,
        "spawn",
        json!({ "worker_id": worker_id, "role_label": role_label, "engine": engine, "project_id": project_id, "todo_id": todo.as_ref().map(|t| t.id.clone()) }),
    )
    .await;

    Ok(json!({
        "worker_id": worker_id,
        "role_label": role_label,
        "status": "running",
        "project_id": project_id,
        "todo_id": todo.as_ref().map(|t| t.id.clone()),
        "worktree": worktree.as_ref().map(|w| json!({ "path": w.path, "branch": w.branch, "base": w.base_ref })),
        "worktree_skipped": worktree_skipped,
    }))
}

async fn session_list(state: &HttpState, conductor_run_id: &str) -> Result<Value, String> {
    let db = db(state);
    let rows = sqlx::query(
        "SELECT r.id, r.title, r.status, r.finished_at, r.engine, r.role, p.name AS project, w.branch AS worktree_branch,
                (SELECT ir.todo_id FROM todo_runs ir WHERE ir.run_id = r.id AND ir.source = 'created_from_item' ORDER BY ir.linked_at LIMIT 1) AS todo_id
         FROM runs r JOIN projects p ON p.id = r.project_id
         LEFT JOIN worktrees w ON w.path = r.worktree_path
         WHERE r.conductor_run_id = ? ORDER BY r.created_at",
    )
    .bind(conductor_run_id)
    .fetch_all(&db)
    .await
    .map_err(|e| e.to_string())?;

    let workers: Vec<Value> = rows
        .iter()
        .map(|r| {
            let status: String = r.get("status");
            let id: String = r.get("id");
            note_seen(state, conductor_run_id, &id, &status, r.get("finished_at"));
            let entry = json!({
                "worker_id": id,
                "title": r.get::<Option<String>, _>("title"),
                "engine": r.get::<String, _>("engine"),
                "status": normalize_status(&status),
                "project": r.get::<String, _>("project"),
                "todo_id": r.get::<Option<String>, _>("todo_id"),
                "worktree_branch": r.get::<Option<String>, _>("worktree_branch"),
            });
            with_awaiting_permission(entry, &id)
        })
        .collect();
    Ok(json!({ "workers": workers }))
}

async fn session_poll(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let ids = requested_ids(state, conductor_run_id, &args).await?;
    let db = db(state);
    let mut out = Vec::new();
    for id in ids {
        let (status, finished_at) = worker_finish(&db, &id).await?;
        note_seen(state, conductor_run_id, &id, &status, finished_at);
        let entry = json!({ "worker_id": id, "status": normalize_status(&status) });
        out.push(with_awaiting_permission(entry, &id));
    }
    Ok(json!({ "workers": out }))
}

/// Resolve + validate the worker ids a `session_wait` call targets. Shared by the
/// blocking fallback below and the streaming (SSE) path in `mcp_http`.
pub(crate) async fn resolve_wait_ids(
    state: &HttpState,
    conductor_run_id: &str,
    args: &Value,
) -> Result<Vec<String>, String> {
    let ids = requested_ids(state, conductor_run_id, args).await?;
    if ids.is_empty() {
        return Err("`worker_ids` is required and must be non-empty".to_string());
    }
    Ok(ids)
}

/// The effective wait ceiling for a call: the requested `timeout_ms` clamped to
/// `[_, MAX_WAIT_MS]`, defaulting to `DEFAULT_WAIT_MS`. This is only the upper
/// bound; the real elapsed time is always reported via `waited_human`.
pub(crate) fn wait_timeout_ms(args: &Value) -> u64 {
    args.get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_WAIT_MS)
        .min(MAX_WAIT_MS)
}

/// One poll pass over `ids`: partitions them into `done` (status blocks) and
/// `pending` (still running). Cheap — a single status read per worker.
pub(crate) async fn wait_snapshot(
    state: &HttpState,
    conductor_run_id: &str,
    ids: &[String],
) -> Result<(Vec<Value>, Vec<String>), String> {
    let db = db(state);
    let mut done = Vec::new();
    let mut pending = Vec::new();
    for id in ids {
        let (status, finished_at) = worker_finish(&db, id).await?;
        if status == "running" {
            pending.push(id.clone());
        } else {
            note_seen(state, conductor_run_id, id, &status, finished_at);
            done.push(json!({ "worker_id": id, "status": normalize_status(&status) }));
        }
    }
    Ok((done, pending))
}

/// Build the terminal `session_wait` result from a final snapshot + real elapsed.
/// Carries `waited_human` + a pointed `note` so the model quotes the real wait,
/// never the `timeout_ms` ceiling.
pub(crate) fn build_wait_result(done: Vec<Value>, pending: Vec<String>, waited_ms: u64) -> Value {
    let timed_out = !pending.is_empty();
    let note = if timed_out {
        format!(
            "You actually waited {} (the worker is still running); report this, \
             NOT the timeout_ms ceiling you passed in.",
            format_waited(waited_ms)
        )
    } else {
        format!(
            "You actually waited {}; report this exact figure as the wait time.",
            format_waited(waited_ms)
        )
    };
    let awaiting: Vec<Value> = pending
        .iter()
        .filter_map(|id| {
            awaiting_permission(id).map(|info| json!({ "worker_id": id, "awaiting_permission": info }))
        })
        .collect();
    let mut result = json!({
        "done": done,
        "pending": pending,
        "timed_out": timed_out,
        "waited_ms": waited_ms,
        "waited_human": format_waited(waited_ms),
        "note": note,
    });
    if !awaiting.is_empty() {
        result["awaiting_permission"] = Value::Array(awaiting);
    }
    result
}

/// Blocking fallback for `session_wait`. The primary path streams progress over
/// SSE (`mcp_http::session_wait_stream`) to keep the tool call alive; this plain
/// version is kept for any non-streaming dispatch and shares the same helpers.
async fn session_wait(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let ids = resolve_wait_ids(state, conductor_run_id, &args).await?;
    let timeout_ms = wait_timeout_ms(&args);
    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms);

    loop {
        let (done, pending) = wait_snapshot(state, conductor_run_id, &ids).await?;
        if pending.is_empty() || Instant::now() >= deadline {
            let waited_ms = started.elapsed().as_millis() as u64;
            return Ok(build_wait_result(done, pending, waited_ms));
        }
        tokio::time::sleep(Duration::from_millis(POLL_INTERVAL_MS)).await;
    }
}

async fn session_read(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let worker_id = arg_str(&args, "worker_id")
        .ok_or_else(|| "`worker_id` is required".to_string())?;
    ensure_owned(state, conductor_run_id, &worker_id)?;

    let db = db(state);
    let row = sqlx::query(
        "SELECT r.status, r.finished_at, p.path as project_path FROM runs r
         JOIN projects p ON p.id = r.project_id WHERE r.id = ?",
    )
    .bind(&worker_id)
    .fetch_one(&db)
    .await
    .map_err(|e| e.to_string())?;
    let status: String = row.get("status");
    let project_path: String = row.get("project_path");
    note_seen(state, conductor_run_id, &worker_id, &status, row.get("finished_at"));

    let log_path = Path::new(&project_path)
        .join(".devdy")
        .join("runs")
        .join(format!("{}.log", worker_id));
    // Blocking file read (worker logs reach tens of MB) — off the async workers.
    let reply = tokio::task::spawn_blocking(move || extract_latest_reply(&log_path))
        .await
        .unwrap_or_default();

    let entry = json!({
        "worker_id": worker_id,
        "status": normalize_status(&status),
        "reply": reply,
    });
    Ok(with_awaiting_permission(entry, &worker_id))
}

async fn session_send(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let worker_id = arg_str(&args, "worker_id")
        .ok_or_else(|| "`worker_id` is required".to_string())?;
    let text = arg_str(&args, "text").ok_or_else(|| "`text` is required".to_string())?;
    ensure_owned(state, conductor_run_id, &worker_id)?;

    let db = db(state);
    let reg = registry(state);
    let status = worker_status(&db, &worker_id).await?;
    ensure_worker_in_todo_project(&db, &worker_id).await?;

    // A worker's turn ends by exiting its sidecar, so a follow-up first resumes
    // the session, then delivers the message — mirroring the desktop composer.
    // Resuming makes it running again, so it must fit under the cap too.
    if status != "running" {
        let _start_guard = state.conductor.lock_worker_start().await;
        let max_workers = state
            .conductor
            .session(conductor_run_id)
            .map(|s| s.max_workers)
            .ok_or_else(|| "unknown session".to_string())?;
        if count_running_workers(&db, conductor_run_id).await? >= max_workers {
            return Err(cap_reached(max_workers));
        }
        // Keep the model the worker runs on (its spawn pick, or one set from the
        // worker panel) instead of falling back to the global default each turn.
        let model: Option<String> = sqlx::query_scalar("SELECT model FROM runs WHERE id = ?")
            .bind(&worker_id)
            .fetch_optional(&db)
            .await
            .map_err(|e| e.to_string())?
            .flatten();
        crate::commands::runs::resume_run_with(
            state.app.clone(),
            state.app.state::<Db>(),
            state.app.state::<RunRegistry>(),
            worker_id.clone(),
            None,
            model,
            Some(false),
            false,
        )
        .await?;
    }

    crate::commands::runs::send_user_message_inner(
        &db,
        &reg,
        crate::commands::runs::SendUserMessagePayload {
            run_id: worker_id.clone(),
            content: text,
            images: Vec::new(),
            override_budget: false,
        },
        false,
    )
    .await?;

    log_event(state, conductor_run_id, "send", json!({ "worker_id": worker_id })).await;
    Ok(json!({ "worker_id": worker_id, "accepted": true, "status": "running" }))
}

async fn session_cancel(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let worker_id = arg_str(&args, "worker_id")
        .ok_or_else(|| "`worker_id` is required".to_string())?;
    ensure_owned(state, conductor_run_id, &worker_id)?;

    let db = db(state);
    // Its exit would otherwise wake this conductor to report the stop it asked for.
    let was_running = worker_status(&db, &worker_id).await? == "running";
    if was_running {
        state.conductor.mark_cancelling(conductor_run_id, &worker_id);
    }
    if let Err(e) =
        crate::commands::runs::cancel_run_inner(&registry(state), &db, &worker_id, false).await
    {
        if was_running {
            // No exit is coming to consume the marker; don't let it swallow the
            // worker's next real finish.
            state.conductor.clear_cancelling(conductor_run_id, &worker_id);
        }
        return Err(e);
    }
    log_event(state, conductor_run_id, "cancel", json!({ "worker_id": worker_id })).await;
    Ok(json!({ "worker_id": worker_id, "status": "cancelled" }))
}

// ---- helpers ---------------------------------------------------------------

/// The worker ids the tool should act on: an explicit `worker_ids` (scoped to
/// this conductor) or all of the conductor's workers.
async fn requested_ids(
    state: &HttpState,
    conductor_run_id: &str,
    args: &Value,
) -> Result<Vec<String>, String> {
    if let Some(arr) = args.get("worker_ids").and_then(|v| v.as_array()) {
        let mut ids = Vec::new();
        for v in arr {
            if let Some(s) = v.as_str() {
                ensure_owned(state, conductor_run_id, s)?;
                ids.push(s.to_string());
            }
        }
        Ok(ids)
    } else {
        Ok(state
            .conductor
            .session(conductor_run_id)
            .map(|s| s.worker_ids)
            .unwrap_or_default())
    }
}

fn ensure_owned(
    state: &HttpState,
    conductor_run_id: &str,
    worker_id: &str,
) -> Result<(), String> {
    if state.conductor.owns_worker(conductor_run_id, worker_id) {
        Ok(())
    } else {
        Err(format!("worker {} is not owned by this session", worker_id))
    }
}

/// Workers of this conductor whose turn is in progress. Finished, failed and
/// cancelled workers don't occupy a slot under the cap.
async fn count_running_workers(db: &Db, conductor_run_id: &str) -> Result<usize, String> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM runs WHERE conductor_run_id = ? AND role = 'worker' AND status = 'running'",
    )
    .bind(conductor_run_id)
    .fetch_one(db)
    .await
    .map(|n| n.max(0) as usize)
    .map_err(|e| e.to_string())
}

fn cap_reached(max_workers: usize) -> String {
    format!(
        "worker cap reached ({max_workers} running max) — wait for or cancel a running worker first"
    )
}

/// A worker's status plus the `finished_at` that identifies its latest finish.
async fn worker_finish(db: &Db, worker_id: &str) -> Result<(String, Option<String>), String> {
    sqlx::query_as::<_, (String, Option<String>)>("SELECT status, finished_at FROM runs WHERE id = ?")
        .bind(worker_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("worker {} not found", worker_id))
}

/// The conductor just saw this worker's state through one of its tools; if it
/// has finished, that finish no longer needs an auto-wake nudge.
fn note_seen(
    state: &HttpState,
    conductor_run_id: &str,
    worker_id: &str,
    status: &str,
    finished_at: Option<String>,
) {
    if status == "running" {
        return;
    }
    if let Some(f) = finished_at {
        state.conductor.mark_finish_seen(conductor_run_id, worker_id, &f);
    }
}

async fn worker_status(db: &Db, worker_id: &str) -> Result<String, String> {
    sqlx::query_scalar::<_, String>("SELECT status FROM runs WHERE id = ?")
        .bind(worker_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("worker {} not found", worker_id))
}

/// Map DB run status onto the conductor's vocabulary. `running` == turn in
/// progress; everything terminal is idle/awaitable.
fn normalize_status(status: &str) -> &'static str {
    match status {
        "running" => "running",
        "done" => "idle",
        "failed" => "failed",
        "cancelled" => "cancelled",
        _ => "idle",
    }
}

/// First tail window `extract_latest_reply` reads; grown 4x until it holds a
/// user record (or the whole file).
const REPLY_TAIL_BYTES: u64 = 256 * 1024;

/// Parse the worker's stream-json log and return the assistant text produced
/// since its last user turn. Empty string when nothing is readable yet.
///
/// Only the reply after the LAST user record matters, and user records (tool
/// result echoes included) are frequent, so this reads a tail window and only
/// widens it when no user record is in it — never the whole multi-MB log in the
/// common case. Blocking I/O.
fn extract_latest_reply(log_path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut file) = std::fs::File::open(log_path) else {
        return String::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return String::new();
    };
    let mut window = REPLY_TAIL_BYTES;
    loop {
        let start = len.saturating_sub(window);
        let mut bytes = Vec::with_capacity((len - start) as usize);
        if file.seek(SeekFrom::Start(start)).is_err()
            || file.by_ref().take(len - start).read_to_end(&mut bytes).is_err()
        {
            return String::new();
        }
        let text = String::from_utf8_lossy(&bytes);
        // A window starting mid-file begins mid-line: drop that fragment.
        let body = if start == 0 {
            &text[..]
        } else {
            text.split_once('\n').map(|(_, rest)| rest).unwrap_or("")
        };
        let (reply, saw_user) = reply_since_last_user(body);
        if saw_user || start == 0 {
            return reply;
        }
        window = window.saturating_mul(4);
    }
}

/// Assistant text after the last `user` record in `content`, and whether a
/// user record was seen at all.
fn reply_since_last_user(content: &str) -> (String, bool) {
    let mut saw_user = false;
    let mut reply = String::new();
    for line in content.lines() {
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("user") => {
                saw_user = true;
                reply.clear();
            }
            Some("assistant") => {
                if let Some(blocks) = v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    for b in blocks {
                        if b.get("type").and_then(|t| t.as_str()) == Some("text") {
                            if let Some(t) = b.get("text").and_then(|t| t.as_str()) {
                                if !reply.is_empty() {
                                    reply.push('\n');
                                }
                                reply.push_str(t);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (reply.trim().to_string(), saw_user)
}

/// Append a control-plane event AND notify the UI. The emit is the push signal
/// that replaces the old 2s `get_conductor_detail` poll: it fires exactly at the
/// discrete points that change a conductor's worker membership / timeline
/// (spawn/send/cancel), so the frontend can refresh on demand instead of on a
/// timer. (Per-worker run status changes are not emitted here — the frontend
/// reads those live from the `liveRuns` store via `run:done:{workerId}`.)
async fn log_event(state: &HttpState, session_id: &str, kind: &str, payload: Value) {
    let _ = sqlx::query(
        "INSERT INTO conductor_events (session_id, ts, kind, payload_json) VALUES (?, ?, ?, ?)",
    )
    .bind(session_id)
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(kind)
    .bind(payload.to_string())
    .execute(&db(state))
    .await;

    let _ = state.app.emit(
        &format!("conductor:changed:{}", session_id),
        json!({ "kind": kind }),
    );
}

/// Called (via the wake channel) when ANY run's sidecar exits, and when a
/// conductor's turn ends while its sidecar stays alive. Closes the conductor
/// control loop so the human never has to prod it:
///   • if the run is a conductor, its turn is over: release its auto-wake slot
///     and deliver any wake a worker deferred while it was busy;
///   • if the run is a worker, wake its conductor.
/// A no-op for ordinary (non-conductor, non-worker) runs.
pub async fn on_run_finished(app: &tauri::AppHandle, run_id: &str) {
    let Some(cst) = app.try_state::<crate::conductor::ConductorState>() else {
        return;
    };
    let cst = cst.inner().clone();

    // A finishing conductor frees its slot BEFORE we consider any worker wake, so
    // a worker that finished during the conductor's turn can wake it next.
    if cst.session(run_id).is_some() {
        if cst.turn_ended(run_id) {
            wake_conductor(app, &cst, run_id, None).await;
        }
        return;
    }

    wake_conductor_for_worker(app, &cst, run_id).await;
}

/// If `worker_run_id` is a worker of a live (tracked) conductor, wake that
/// conductor. No-op when the run isn't a worker or its conductor is a
/// finished/forgotten session.
async fn wake_conductor_for_worker(
    app: &tauri::AppHandle,
    cst: &crate::conductor::ConductorState,
    worker_run_id: &str,
) {
    let db = db_from(app);

    // DB is the source of truth for the role + conductor link.
    let row = match sqlx::query("SELECT role, conductor_run_id, finished_at FROM runs WHERE id = ?")
        .bind(worker_run_id)
        .fetch_optional(&db)
        .await
    {
        Ok(Some(r)) => r,
        _ => return,
    };
    let role: Option<String> = row.get("role");
    if role.as_deref() != Some("worker") {
        return;
    }
    let Some(conductor_run_id) = row.get::<Option<String>, _>("conductor_run_id") else {
        return;
    };

    // Only wake a conductor tracked in memory — it has a live token so the
    // resumed run keeps its `session_*` tools. Sessions from before a restart
    // are registered lazily (see `commands::reconnect_running`): restore one
    // here, exactly as its resume would, so a worker resumed on its own still
    // wakes its conductor. A deleted conductor is left alone.
    if cst.session(&conductor_run_id).is_none()
        && !matches!(
            super::commands::ensure_conductor_launch(&db, cst, &conductor_run_id).await,
            Ok(Some(_))
        )
    {
        return;
    }

    // A finish the conductor already saw for itself (its `session_wait` returned
    // it, it polled it idle) or a stop it asked for needs no nudge — that was
    // the redundant extra turn after every waited-on worker.
    let finished_at: String = row.get::<Option<String>, _>("finished_at").unwrap_or_default();
    if cst.take_finish_seen(&conductor_run_id, worker_run_id, &finished_at) {
        return;
    }

    wake_conductor(app, cst, &conductor_run_id, Some((worker_run_id, &finished_at))).await;
}

/// Nudge a conductor to read its finished workers. Three cases:
///   • mid-turn → defer; the nudge is delivered when that turn ends (injecting
///     now would collide with the in-flight turn);
///   • turn over but sidecar still alive (DB `running`, e.g. kept up by a
///     backgrounded Bash) → send the nudge straight to the live sidecar;
///   • sidecar exited → resume the conductor, then send the nudge.
/// A burst of workers finishing produces one nudge: the woken conductor polls
/// ALL its workers, covering the rest. `finish` is the worker + `finished_at`
/// behind the wake, so a deferred one is dropped if the conductor observes that
/// finish itself before its turn ends.
async fn wake_conductor(
    app: &tauri::AppHandle,
    cst: &crate::conductor::ConductorState,
    conductor_run_id: &str,
    finish: Option<(&str, &str)>,
) {
    let db = db_from(app);

    if cst.defer_wake_if_busy(conductor_run_id, finish) {
        return;
    }
    let alive = match worker_status(&db, conductor_run_id).await {
        Ok(s) => s == "running",
        Err(_) => return,
    };
    if !cst.begin_wake_turn(conductor_run_id) {
        return;
    }

    let nudge = "[session] A worker you spawned has finished its turn. \
Call session_poll() or session_list() to see which of your workers are now idle, \
session_read() each finished worker's result, then continue toward the goal \
(send follow-ups, spawn a specialist, or conclude). If the goal is now met, give \
the human your final summary.";

    let outcome = async {
        if !alive {
            crate::commands::runs::resume_run_with(
                app.clone(),
                app.state::<Db>(),
                app.state::<RunRegistry>(),
                conductor_run_id.to_string(),
                None,
                None,
                Some(false),
                false,
            )
            .await?;
        }
        crate::commands::runs::send_user_message_inner(
            &db,
            &registry_from(app),
            crate::commands::runs::SendUserMessagePayload {
                run_id: conductor_run_id.to_string(),
                content: nudge.to_string(),
                images: Vec::new(),
                override_budget: false,
            },
            false,
        )
        .await
    }
    .await;

    if let Err(e) = outcome {
        // Couldn't wake now (budget gate, lost race, sidecar shutting down…).
        // Release the slot and keep the wake pending: if the live sidecar was on
        // its way out, its exit (`run:done`) delivers it via a resume instead.
        eprintln!("conductor auto-wake failed for {}: {}", conductor_run_id, e);
        cst.turn_ended(conductor_run_id);
        if alive {
            cst.defer_wake(conductor_run_id);
        }
    }
}

fn db_from(app: &tauri::AppHandle) -> Db {
    app.state::<Db>().inner().clone()
}

fn registry_from(app: &tauri::AppHandle) -> RunRegistry {
    app.state::<RunRegistry>().inner().clone()
}

fn truncate(s: &str, max: usize) -> String {
    let t: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        format!("{}…", t)
    } else {
        t
    }
}

#[cfg(test)]
mod reply_tests {
    use super::extract_latest_reply;

    fn write_log(lines: &[String]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("devdy-reply-{}.log", uuid::Uuid::new_v4().simple()));
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    fn assistant(text: &str) -> String {
        serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } })
            .to_string()
    }

    fn user() -> String {
        serde_json::json!({ "type": "user", "message": { "content": "hi" } }).to_string()
    }

    #[test]
    fn returns_text_after_the_last_user_record() {
        let p = write_log(&[assistant("old"), user(), assistant("a"), assistant("b")]);
        assert_eq!(extract_latest_reply(&p), "a\nb");
    }

    #[test]
    fn widens_the_tail_window_until_it_finds_the_user_record() {
        let mut lines = vec![assistant("stale"), user(), assistant("first")];
        // > 256KB of non-reply records pushes the user record out of the first window.
        let pad = serde_json::json!({ "type": "system", "note": "x".repeat(1000) }).to_string();
        lines.extend(std::iter::repeat_n(pad, 400));
        lines.push(assistant("last"));
        let p = write_log(&lines);
        assert_eq!(extract_latest_reply(&p), "first\nlast");
    }

    #[test]
    fn no_user_record_reads_the_whole_file_and_missing_file_is_empty() {
        let p = write_log(&[assistant("only")]);
        assert_eq!(extract_latest_reply(&p), "only");
        assert_eq!(extract_latest_reply(std::path::Path::new("/nonexistent/devdy.log")), "");
    }
}

#[cfg(test)]
mod worker_project_tests {
    use super::worker_project;

    #[test]
    fn a_todo_pins_the_worker_to_its_project() {
        assert_eq!(worker_project("home", Some(("t", Some("shop"))), None).unwrap(), "shop");
        assert_eq!(worker_project("home", Some(("t", Some("shop"))), Some("shop")).unwrap(), "shop");
        assert!(worker_project("home", Some(("t", Some("shop"))), Some("admin")).unwrap_err().starts_with("wrong_project"));
        assert_eq!(worker_project("home", Some(("t", None)), Some("admin")).unwrap(), "admin");
        assert_eq!(worker_project("home", None, Some("admin")).unwrap(), "admin");
        assert_eq!(worker_project("home", None, None).unwrap(), "home");
    }
}
