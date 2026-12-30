//! Live-run messaging: seen/cancel, user messages, permission responses, stdin and live-run listings.

use super::*;

/// Mark a finished run's result as seen (`runs.seen_at`), which clears its
/// unread dot on every Remote Control device. A run still going, or already
/// seen since it last finished, is left alone. Returns whether it changed.
pub async fn mark_run_seen_inner(db: &Db, run_id: &str) -> Result<bool, String> {
    let done = sqlx::query(
        "UPDATE runs SET seen_at = ? WHERE id = ? AND status != 'running' \
         AND finished_at IS NOT NULL AND (seen_at IS NULL OR seen_at < finished_at)",
    )
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(run_id)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(done.rows_affected() > 0)
}

/// The desktop shows a finished run. It only counts as seen while the user is
/// actually at the desktop (a run finishing on an unattended screen stays
/// unread on the phone).
#[tauri::command]
pub async fn mark_run_seen(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
) -> Result<(), String> {
    if !crate::remote::push::presence::desktop_in_use() {
        return Ok(());
    }
    if mark_run_seen_inner(db.inner(), &run_id).await? {
        crate::remote::live_lists::emit_runs_changed(&app);
    }
    Ok(())
}

#[tauri::command]
pub async fn cancel_run(
    registry: State<'_, RunRegistry>,
    db: State<'_, Db>,
    run_id: String,
) -> Result<(), String> {
    cancel_run_inner(registry.inner(), db.inner(), &run_id, true).await
}

/// Remove a run from the registry and kill its sidecar; false when it was not
/// live here. Writes nothing: the drain sees the missing entry as a cancel.
pub(crate) async fn stop_local_sidecar(registry: &RunRegistry, run_id: &str) -> bool {
    let handle = {
        let mut reg = registry.lock().await;
        let handle = reg.remove(run_id);
        if handle.is_none() {
            // Not live yet but maybe launching: that launch must not start it.
            crate::runs::cancel_launch(&reg, run_id);
        }
        handle
    };
    // Not live, but its finished turn's process may still be warm: let it go.
    crate::runs::warm::release(run_id);
    let Some(mut handles) = handle else {
        return false;
    };
    // Its open prompts die with it. Cleared here, not left to its drain: a
    // resume may register the next turn first, and that drain then leaves the
    // run's prompts alone — stale ones would linger in every Inbox and answer
    // into the new sidecar.
    crate::runs::permission::clear_pending(run_id);
    // Kill the whole process group (node sidecar + claude/codex CLI), then
    // reap the node handle. Group kill prevents an orphaned CLI lingering.
    // The stored group id, not `child.id()`: once the drain has reaped the
    // sidecar, `id()` is None while its CLI/MCP descendants may live on.
    if let Some(pgid) = handles.pgid {
        kill_process_group(pgid);
    }
    let _ = handles.child.kill().await;
    true
}

/// Core of [`cancel_run`] over concrete refs so the Remote Control host agent
/// (FR-009 `cancel_run`) can reuse it without a Tauri `State`.
///
/// `stamp_activity`: whether this cancel counts as user activity and floats the
/// run in History. False when an agent (Conductor) cancels its own worker.
pub(crate) async fn cancel_run_inner(
    registry: &RunRegistry,
    db: &sqlx::SqlitePool,
    run_id: &str,
    stamp_activity: bool,
) -> Result<(), String> {
    let run_id = run_id.to_string();
    stop_local_sidecar(registry, &run_id).await;

    let cancelled_at = chrono::Utc::now().to_rfc3339();
    let sql = if stamp_activity {
        "UPDATE runs SET status = 'cancelled', finished_at = ?, last_activity_at = ? WHERE id = ?"
    } else {
        "UPDATE runs SET status = 'cancelled', finished_at = ?, last_activity_at = COALESCE(last_activity_at, ?) WHERE id = ?"
    };
    sqlx::query(sql)
        .bind(&cancelled_at)
        .bind(&cancelled_at)
        .bind(&run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct SendUserMessagePayload {
    pub run_id: String,
    pub content: String,
    /// Images pasted into the composer for this follow-up turn.
    #[serde(default)]
    pub images: Vec<ImageAttachment>,
    /// Proceed even when the global budget is exceeded (user confirmed).
    #[serde(default)]
    pub override_budget: bool,
    /// Should the run's turn end under this send, it is resumed to take it
    /// (see `send_user_message_inner`) with this permission mode — what the
    /// caller resumes the run with otherwise; None means the same as for
    /// `resume_run`: the settings' default mode. The model always follows the
    /// run's pin / Settings.
    #[serde(default)]
    pub resume_permission_mode: Option<String>,
}

/// A launch refused because the run is live, or another launch of it is under
/// way: every such error starts with this (callers match the prefix).
pub const RUN_ALREADY_ACTIVE: &str = "Run is already active";

pub fn is_already_active(e: &str) -> bool {
    e.starts_with(RUN_ALREADY_ACTIVE)
}

/// A follow-up whose run's turn ended under it, and could not be handed to the
/// run once that turn was over (it didn't end in time, or the resume failed).
pub const TURN_ENDED: &str = "TURN_ENDED: the turn just ended — send again";

/// How long a follow-up waits for the turn that ended under it to be over.
pub(super) const TURN_END_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Where a prompt for a run can go right now.
pub(super) enum PromptTarget {
    /// Live and taking input: its log tail and its input (the prompt is
    /// already counted on it, under the registry lock — see `end_turn_input`).
    Ready(Arc<TokioMutex<String>>, SidecarInput),
    /// Live, but its turn is ending: it takes no input any more.
    Ending,
    NotLive,
}

pub(super) async fn prompt_target(registry: &RunRegistry, run_id: &str) -> PromptTarget {
    let reg = registry.lock().await;
    match reg.get(run_id) {
        None => PromptTarget::NotLive,
        Some(h) => match &h.stdin {
            Some(input) => {
                input.note_prompt();
                PromptTarget::Ready(h.log_buf.clone(), input.clone())
            }
            None => PromptTarget::Ending,
        },
    }
}

/// The input a follow-up for `run_id` goes to. A run that isn't live is an
/// error, as before. One whose turn ends under the send — it is ending, or
/// gone by the time it is looked at again — gets it all the same: once that
/// turn is over (at most `wait`), `resume` takes the run up again; a resume
/// refused as already active means another launch (a conductor wake, the
/// phone) is taking it up, and the message goes to that one once it is
/// registered.
pub(crate) async fn prompt_input<F, Fut>(
    registry: &RunRegistry,
    run_id: &str,
    wait: std::time::Duration,
    mut resume: F,
) -> Result<(Arc<TokioMutex<String>>, SidecarInput), String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let mut was_live = false;
    let mut resumed = false;
    let mut deadline = None;
    loop {
        let target = prompt_target(registry, run_id).await;
        let deadline = *deadline.get_or_insert_with(|| tokio::time::Instant::now() + wait);
        match target {
            PromptTarget::Ready(log_buf, input) => return Ok((log_buf, input)),
            PromptTarget::NotLive if !was_live => return Err("run not active".to_string()),
            _ if resumed => {
                // Another launch is taking the run up: wait for it to register.
                if tokio::time::Instant::now() >= deadline {
                    return Err(TURN_ENDED.to_string());
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            _ => {
                was_live = true;
                // The turn ended under this send. Wait for it to be over: off
                // the registry, then through the handover gate, under which its
                // end is written (status, `run:done`) after it unregisters — a
                // resume before that would still find it running.
                while registry.lock().await.contains_key(run_id) {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(TURN_ENDED.to_string());
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                drop(crate::runs::handover_gate(run_id).await);
                // ...then take the run up again for this message.
                match resume().await {
                    Ok(()) => {}
                    Err(e) if is_already_active(&e) => {}
                    Err(e) => return Err(format!("{TURN_ENDED} ({e})")),
                }
                resumed = true;
            }
        }
    }
}

#[tauri::command]
pub async fn send_user_message(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    payload: SendUserMessagePayload,
) -> Result<(), String> {
    send_user_message_inner(&app, db.inner(), registry.inner(), payload, true).await?;
    // The turn stamped last_activity_at: the phone's run order follows.
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(())
}

/// Core of [`send_user_message`] over concrete refs so the Remote Control host
/// agent (FR-009 `send_chat_message`) can reuse it without a Tauri `State`.
///
/// `stamp_activity`: whether this turn counts as user activity and floats the
/// run in History. False for agent-sent turns (Conductor follow-ups and wakes),
/// so sessions don't reshuffle while the user isn't touching them.
pub(crate) async fn send_user_message_inner(
    app: &AppHandle,
    db: &sqlx::SqlitePool,
    registry: &RunRegistry,
    payload: SendUserMessagePayload,
    stamp_activity: bool,
) -> Result<(), String> {
    crate::runs::turn_timing::begin(&payload.run_id, "send");
    // A follow-up turn consumes tokens like any other, so gate it too — against
    // the guardrail for this run's engine and the account the turn runs on (a
    // live run keeps the account it spawned with; a Claude resume takes the
    // default, a Codex resume its thread's own account).
    let engine: String = sqlx::query_scalar("SELECT engine FROM runs WHERE id = ?")
        .bind(&payload.run_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    let account_id =
        crate::commands::stats::turn_account_id(db, &engine, Some(&payload.run_id)).await;
    crate::commands::stats::enforce_budget(
        db,
        &engine,
        account_id.as_deref(),
        payload.override_budget,
    )
    .await?;

    let text = payload.content.trim();
    // A turn must carry text or at least one image.
    if text.is_empty() && payload.images.is_empty() {
        return Err("empty message".to_string());
    }
    // Same for every caller (desktop, Remote Control, the Conductor): a turn
    // that ends under this send doesn't drop the message — the run is
    // resumed for it once that turn is over (see `prompt_input`).
    let resume = || {
        let (app, run_id) = (app.clone(), payload.run_id.clone());
        let (mode, override_budget) = (
            payload.resume_permission_mode.clone(),
            payload.override_budget,
        );
        async move {
            use tauri::Manager;
            resume_run_with(
                app.clone(),
                app.state::<Db>(),
                app.state::<RunRegistry>(),
                run_id,
                mode,
                Some(override_budget),
                stamp_activity,
            )
            .await
        }
    };
    let (log_buf, input) = prompt_input(registry, &payload.run_id, TURN_END_WAIT, resume).await?;
    // A conductor just resumed out of `interrupted` (here or by an earlier
    // resume) learns what its workers did meanwhile.
    let with_note;
    let text = match crate::runs::recovery::take_status_note(db, &payload.run_id).await {
        Some(note) => {
            with_note = format!("{text}\n\n{note}");
            with_note.as_str()
        }
        None => text,
    };
    // Command the sidecar to run another turn with this user text + images.
    let send_line = format!(
        "{}\n",
        serde_json::json!({ "type": "prompt", "text": text, "images": images_payload(&payload.images) })
    );
    // For the persisted log we record the equivalent stream-json user message so
    // the history view renders it (parseStreamLog only understands stream-json).
    let log_line = format!(
        "{}\n",
        log_user_record(log_user_content(text, &payload.images))
    );
    let mut written = input.enqueue(send_line)?;
    // The user's record goes into the log and to the run's viewers once the
    // prompt is written — also when that is only after this call stopped
    // waiting for it (the session isn't reading its input yet).
    let log_buf_for_failure = log_buf.clone();
    let record = {
        let (app, run_id, log_buf, log_line) =
            (app.clone(), payload.run_id.clone(), log_buf, log_line);
        move || async move { log_user_turn(&app, &run_id, &log_buf, &log_line).await }
    };
    match tokio::time::timeout(crate::runs::stdin_writer::ACK_TIMEOUT, &mut written).await {
        Ok(Ok(Ok(()))) => {
            crate::runs::turn_timing::phase(&payload.run_id, "prompt_written");
            record().await
        }
        Ok(Ok(Err(e))) => return Err(e),
        Ok(Err(_)) => return Err("run is not accepting input".to_string()),
        Err(_) => {
            // Queued, and written in order once the session reads again: the
            // run can't answer it before that, so it is logged now, ahead of
            // its answer. A write that fails after all says so in the log.
            record().await;
            let (app, run_id, log_buf) = (app.clone(), payload.run_id.clone(), log_buf_for_failure);
            tauri::async_runtime::spawn(async move {
                if let Ok(Err(e)) | Err(e) = written.await.map_err(|_| "input closed".to_string()) {
                    log_undelivered(&app, &run_id, &log_buf, &e).await;
                }
            });
            return Err(crate::runs::stdin_writer::INPUT_QUEUED.to_string());
        }
    }
    // The turn is now the run's newest activity. Stamped here rather than only on
    // `run:done` so the History row moves the moment the user hits send, even for
    // a turn that then runs for minutes.
    if stamp_activity {
        let _ = sqlx::query("UPDATE runs SET last_activity_at = ? WHERE id = ?")
            .bind(chrono::Utc::now().to_rfc3339())
            .bind(&payload.run_id)
            .execute(db)
            .await;
    }
    Ok(())
}

/// Log a user's turn and send it to the run's viewers as one of its stream
/// events, stamped under the log lock (see `append_log_record`), so a viewer
/// shows it once: live, or from the log it attached to.
pub(super) async fn log_user_turn(
    app: &AppHandle,
    run_id: &str,
    log_buf: &Arc<TokioMutex<String>>,
    log_line: &str,
) {
    use tauri::Emitter;
    let mut buf = log_buf.lock().await;
    buf.push_str(log_line);
    let batch = format!(
        "{{\"seq\":{},\"events\":[{}]}}",
        crate::runs::next_emit_seq(),
        log_line.trim_end()
    );
    let _ = app.emit_str(&format!("run:events:{}", run_id), batch);
}

/// A queued prompt the session never took (its input broke): an error line in
/// the run, after the user's record logged for it.
pub(super) async fn log_undelivered(
    app: &AppHandle,
    run_id: &str,
    log_buf: &Arc<TokioMutex<String>>,
    error: &str,
) {
    use tauri::Emitter;
    let (record, line) = match local_log_record(
        "error",
        &format!("⚠ The message above was not delivered: {error}"),
    ) {
        Ok(r) => r,
        Err(_) => return,
    };
    let mut buf = log_buf.lock().await;
    buf.push_str(&record);
    let _ = app.emit(
        &format!("run:output:{}", run_id),
        serde_json::json!({
            "run_id": run_id, "line": line, "is_stderr": true, "level": "error",
            "seq": crate::runs::next_emit_seq(),
        }),
    );
}

#[tauri::command]
pub async fn end_run_input(registry: State<'_, RunRegistry>, run_id: String) -> Result<(), String> {
    let mut reg = registry.lock().await;
    let handle = reg
        .get_mut(&run_id)
        .ok_or_else(|| "run not active".to_string())?;
    // Dropping the run's input handle closes the pipe (after any queued lines),
    // which tells the sidecar to exit after finishing the current turn.
    handle.stdin.take();
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct RespondPermissionPayload {
    pub run_id: String,
    pub request_id: String,
    pub decision: String,
    #[serde(default)]
    pub reason: Option<String>,
    /// AskUserQuestion answers (question text -> answer string). Folded into the
    /// tool's `updatedInput` by the sidecar so the model receives the selection.
    #[serde(default)]
    pub answers: Option<serde_json::Value>,
    /// Optional freeform text the user typed instead of a structured option.
    #[serde(default)]
    pub response: Option<String>,
    /// The user picked "always" (or the decision came from a standing
    /// allow-list). Forwarded to the sidecar so an engine with its own
    /// session-scoped approval cache (codex `acceptForSession`) can stop
    /// re-asking. Remote decisions are once-only (BR-016/AC-17) and never set it.
    #[serde(default)]
    pub remember: bool,
}

#[tauri::command]
pub async fn respond_permission(
    app: AppHandle,
    registry: State<'_, RunRegistry>,
    broker_approvals: State<'_, crate::runs::BrokerApprovals>,
    payload: RespondPermissionPayload,
) -> Result<(), String> {
    let (run_id, request_id) = (payload.run_id.clone(), payload.request_id.clone());
    match respond_permission_inner(registry.inner(), broker_approvals.inner(), payload).await {
        Ok(_) => {}
        // Someone else (a paired phone) answered first; the prompt is gone
        // either way, so there is nothing to report or to republish.
        Err(e) if e == PERMISSION_ALREADY_HANDLED => return Ok(()),
        Err(e) => return Err(e),
    }
    // Answered here: a paired phone still shows the prompt (its Inbox lists
    // every run's), so tell it to drop it. No-op with Remote Control off.
    if let Some(bus) = app.try_state::<crate::remote::RemoteBus>() {
        bus.publish(crate::remote::RemoteRunEvent::PermissionResolved { run_id, request_id });
    }
    Ok(())
}

/// Error of [`respond_permission_inner`] when the request is no longer open:
/// another surface answered it first, or it was withdrawn.
pub(crate) const PERMISSION_ALREADY_HANDLED: &str = "permission already handled";

/// Core of [`respond_permission`] over concrete refs so background tasks (the
/// Remote Control host agent, FR-007) can reuse the exact same permission-answer
/// path without a Tauri `State`. Same contract as the command.
///
/// The request is CLAIMED first (taken out of the pending store), so when the
/// desktop and a phone answer at once exactly one reaches the sidecar; the
/// other gets [`PERMISSION_ALREADY_HANDLED`] and writes nothing. A delivery
/// failure puts the request back so it can be retried. Returns the request.
pub(crate) async fn respond_permission_inner(
    registry: &RunRegistry,
    broker_approvals: &crate::runs::BrokerApprovals,
    payload: RespondPermissionPayload,
) -> Result<crate::runs::permission::PermissionRequestEvent, String> {
    if !matches!(payload.decision.as_str(), "allow" | "deny" | "ask") {
        return Err(format!("unknown permission decision: {}", payload.decision));
    }
    let Some(claimed) = crate::runs::permission::take_pending(&payload.run_id, &payload.request_id)
    else {
        return Err(PERMISSION_ALREADY_HANDLED.to_string());
    };
    // GĐ3: a broker-side `Ask` (gh/glab) registers its request_id here. If this
    // response matches one, resolve its oneshot and return — the sidecar knows
    // nothing about it, so we must NOT route it over stdin. Non-matching ids fall
    // through to the unchanged sidecar path below.
    {
        let mut pending = broker_approvals.lock().await;
        if let Some(tx) = pending.remove(&payload.request_id) {
            let allow = payload.decision == "allow";
            let _ = tx.send(allow);
            return Ok(claimed.event);
        }
    }
    // Route the decision back to the sidecar's canUseTool callback over stdin.
    let line = format!(
        "{}\n",
        serde_json::json!({
            "type": "permission_response",
            "requestId": payload.request_id,
            "decision": payload.decision,
            "reason": payload.reason,
            "answers": payload.answers,
            "response": payload.response,
            "remember": payload.remember,
        })
    );
    if let Err(e) = write_run_stdin(
        registry,
        &payload.run_id,
        &line,
        "run is not accepting input",
    )
    .await
    {
        crate::runs::permission::restore_pending(claimed);
        return Err(e);
    }
    Ok(claimed.event)
}

/// Queue one NDJSON line for a live run's sidecar and wait (bounded) for it to
/// be written. The registry lock is held only to clone the run's input handle.
/// A timeout never cancels the write or closes the input: the error says the
/// line is still queued (see `stdin_writer`).
pub(crate) async fn write_run_stdin(
    registry: &RunRegistry,
    run_id: &str,
    line: &str,
    not_accepting: &str,
) -> Result<(), String> {
    write_run_input(registry, run_id, line, not_accepting).await
}

pub(super) async fn write_run_input(
    registry: &RunRegistry,
    run_id: &str,
    line: &str,
    not_accepting: &str,
) -> Result<(), String> {
    let input = {
        let reg = registry.lock().await;
        let handle = reg
            .get(run_id)
            .ok_or_else(|| "run not active".to_string())?;
        handle
            .stdin
            .clone()
            .ok_or_else(|| not_accepting.to_string())?
    };
    input
        .send(line.to_string(), crate::runs::stdin_writer::ACK_TIMEOUT)
        .await
}

/// Hand a freshly started run's first turn to its input writer. Never waits
/// for the write: the run is already registered (cancellable) and drained, and
/// a sidecar that doesn't read raises the input-stalled notice instead.
pub(super) fn queue_first_prompt(input: Option<&SidecarInput>, first_line: Option<String>) {
    if let (Some(input), Some(line)) = (input, first_line) {
        input.note_prompt();
        // Only fails when the input is already closed (the sidecar died at
        // startup); the drain reports that run's end. Logged for diagnosis.
        if let Err(e) = input.queue(line) {
            tracing::warn!("failed to queue first prompt for sidecar: {}", e);
        }
    }
}

/// Surface a sidecar that stopped reading its input (a write blocked for long)
/// as a liveness notice with a stop action, and clear it once the write lands.
pub(super) fn input_stall_hook(
    app: &AppHandle,
    run_id: &str,
    registry: &RunRegistry,
    log_path: &Path,
) -> crate::runs::stdin_writer::StallHook {
    use tauri::Emitter;
    let app = app.clone();
    let run_id = run_id.to_string();
    let registry = registry.clone();
    let log_path = log_path.to_path_buf();
    Box::new(move |stalled| {
        let topic = format!("run:attention:{}", run_id);
        let payload = if stalled {
            let message = "The session is not reading its input (a message to it has been waiting). It may be busy or stuck — stop the session if it doesn't recover.";
            let line = format!("⚠ {}", message);
            // Logged like the drain's own notices, wherever the run stands by
            // then (it may have ended, or be parked warm). While it is live the
            // line also goes out, stamped under the log lock (see
            // `append_log_record`).
            let (out_app, out_run, registry, log_path) = (
                app.clone(),
                run_id.clone(),
                registry.clone(),
                log_path.clone(),
            );
            tauri::async_runtime::spawn(async move {
                let record = format!("[log:warn] {}\n", line);
                let _ = append_log_record(&registry, &out_run, &log_path, &record, || {
                    let _ = out_app.emit(
                        &format!("run:output:{}", out_run),
                        serde_json::json!({
                            "run_id": out_run, "line": line, "is_stderr": false, "level": "warn",
                            "seq": crate::runs::next_emit_seq(),
                        }),
                    );
                })
                .await;
            });
            serde_json::json!({
                "run_id": run_id, "key": "input_stalled", "kind": "input_stalled",
                "message": message, "params": {}, "active": true,
            })
        } else {
            serde_json::json!({ "run_id": run_id, "key": "input_stalled", "active": false })
        };
        let _ = app.emit(&topic, payload);
    })
}

/// Permission requests a live run is still blocked on. Lets a webview listener
/// that attached (or re-attached) after the `run:permission_request` event was
/// emitted recover prompts it never received, instead of leaving the run hung.
#[tauri::command]
pub async fn list_pending_permissions(
    run_id: String,
) -> Result<Vec<crate::runs::permission::PermissionRequestEvent>, String> {
    Ok(crate::runs::permission::pending_for(&run_id)
        .into_iter()
        .map(|p| p.event)
        .collect())
}

/// Ids of every run whose sidecar is still registered (alive). The webview uses
/// it to reconcile sessions it still shows as "running" after missing their
/// `run:done` (e.g. the run ended before its listener attached).
#[tauri::command]
pub async fn list_live_runs(registry: State<'_, RunRegistry>) -> Result<Vec<String>, String> {
    Ok(registry.lock().await.keys().cloned().collect())
}

/// Every live run (any project) with its metadata and pending permission
/// prompts, plus the conductors of live workers that sit between turns
/// (`live: false`) — the Runtime Dashboard's session list.
#[tauri::command]
pub async fn list_active_runs(
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
) -> Result<Vec<crate::runs::active::ActiveRun>, String> {
    let ids: Vec<String> = registry.lock().await.keys().cloned().collect();
    let pending = crate::runs::active::pending_by_run();
    crate::runs::active::active_runs(db.inner(), &ids, &pending)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod startup_input_tests {
    use super::*;
    use std::time::{Duration, Instant};

    // Startup path: the sidecar doesn't read its stdin (stuck at startup) and the
    // first prompt is far larger than the pipe buffer (e.g. base64 images). Start
    // must still return at once with the run registered — and Stop must work.
    #[tokio::test]
    async fn large_first_prompt_to_non_reading_sidecar_never_blocks_start() {
        let mut cmd = Command::new("sleep");
        cmd.arg("30").stdin(std::process::Stdio::piped());
        crate::runs::sidecar::detach_process_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pgid = child.id().unwrap();
        let input = child
            .stdin
            .take()
            .map(|w| SidecarInput::spawn(w, Box::new(|_| {})));
        let first_line = Some(format!(
            "{{\"type\":\"prompt\",\"text\":\"{}\"}}\n",
            "x".repeat(8 * 1024 * 1024)
        ));

        // Same sequence as start_run_inner: register, then queue the first turn.
        let registry = crate::runs::new_registry();
        let started = Instant::now();
        registry.lock().await.insert(
            "r1".to_string(),
            RunHandles {
                generation: crate::runs::next_generation(),
                proc: None,
                pgid: Some(pgid),
                child,
                stdin: input.clone(),
                session_id: Arc::new(TokioMutex::new(None)),
                log_buf: Arc::new(TokioMutex::new(String::new())),
                broker_run: None,
                ssh_access: None,
                ctl: None,
            },
        );
        queue_first_prompt(input.as_ref(), first_line);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "start must not wait on the pipe"
        );
        assert!(registry.lock().await.contains_key("r1"));

        // Stop works while the first prompt is still stuck in the pipe.
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE runs (id TEXT PRIMARY KEY, status TEXT, finished_at TEXT, last_activity_at TEXT)")
            .execute(&db)
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            cancel_run_inner(&registry, &db, "r1", true),
        )
        .await
        .expect("cancel must not block on the stuck write")
        .unwrap();
        assert!(!registry.lock().await.contains_key("r1"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !crate::runs::sidecar::kill_process_group(pgid),
            "the sidecar group was killed"
        );
    }
}

#[cfg(test)]
mod run_seen_tests {
    use super::*;

    async fn seen_at(db: &Db, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT seen_at FROM runs WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn only_a_result_not_seen_since_it_finished_is_stamped() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE runs (id TEXT PRIMARY KEY, status TEXT, finished_at TEXT, seen_at TEXT)",
        )
        .execute(&db)
        .await
        .unwrap();
        for (id, status, finished, seen) in [
            ("new", "done", Some("2026-11-16T10:00:00+00:00"), None),
            (
                "later_turn",
                "failed",
                Some("2026-11-16T10:00:00+00:00"),
                Some("2026-11-16T09:00:00+00:00"),
            ),
            (
                "seen",
                "done",
                Some("2026-11-16T10:00:00+00:00"),
                Some("2026-11-16T10:00:00+00:00"),
            ),
            ("running", "running", None, None),
        ] {
            sqlx::query("INSERT INTO runs (id, status, finished_at, seen_at) VALUES (?, ?, ?, ?)")
                .bind(id)
                .bind(status)
                .bind(finished)
                .bind(seen)
                .execute(&db)
                .await
                .unwrap();
        }
        assert!(mark_run_seen_inner(&db, "new").await.unwrap());
        assert!(seen_at(&db, "new").await.is_some());
        assert!(mark_run_seen_inner(&db, "later_turn").await.unwrap());
        assert_ne!(
            seen_at(&db, "later_turn").await.as_deref(),
            Some("2026-11-16T09:00:00+00:00")
        );
        // Nothing to do: already seen, or no result yet (no event, no list push).
        assert!(!mark_run_seen_inner(&db, "seen").await.unwrap());
        assert!(!mark_run_seen_inner(&db, "running").await.unwrap());
        assert_eq!(seen_at(&db, "running").await, None);
        assert!(!mark_run_seen_inner(&db, "missing").await.unwrap());
    }
}
