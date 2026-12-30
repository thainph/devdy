//! The drain of a sidecar process (`drain_sidecar`): reads its stdout/stderr,
//! persists the stream-json log, re-emits to the webview / Remote Control, and
//! finishes the turn (or parks the process warm for the next one).
//!
//! State is split in three: [`DrainCtx`] (fixed for the drain's lifetime),
//! [`DrainState`] (per process, carried across warm turns) and [`TurnState`]
//! (per turn). Each stdout line kind is handled by its own function below.

use super::*;

/// What a drain knows up front and never changes (across warm turns too).
struct DrainCtx {
    app: AppHandle,
    run_id: String,
    cwd: String,
    db_pool: sqlx::SqlitePool,
    registry: RunRegistry,
    session_id_arc: Arc<TokioMutex<Option<String>>>,
    log_buf: Arc<TokioMutex<String>>,
    // The sidecar's process group, kept here: cancel/resume replace the
    // registry entry, but the notices below are about THIS spawn.
    pgid: Option<u32>,
    // Remote Control (C1) event tap: publish each run event onto the in-process
    // broadcast bus AS WE emit it locally (FR-004 "ưu tiên tap tại nguồn"). When
    // Remote Control is disabled / no forwarder is subscribed, publish is a
    // no-op, so there is zero cost on the local path. Cloned once here (cheap:
    // a broadcast::Sender handle). Absent state → None → never publishes.
    remote_bus: Option<crate::remote::RemoteBus>,
    // Snapshot the run's project + engine once so usage rows are self-contained
    // (they survive deletion of the run/project). `engine` is already updated to
    // the effective engine before this task spawns.
    project_id: String,
    project_name: String,
    engine: String,
    // The account (of this run's engine) the process runs on.
    account_id: Option<String>,
    // Which per-account snapshot key this run's live usage writes to, so
    // parallel runs on different accounts never overwrite each other's badge.
    plan_usage_key: String,
    // This process was spawned with a warm key (see `runs::warm`): it may be
    // kept warm at a turn's end.
    has_warm_key: bool,
}

/// Per-process drain state: lives across the warm turns of one process.
struct DrainState {
    // This spawn's `RunHandles::generation`: the drain only ever touches its own
    // handles, never those of a newer turn of the same run.
    generation: u64,
    merge_existing_log: bool,

    // Most-recent model id seen on a `system.init` event; attached to usage rows.
    last_model: Option<String>,
    // CLI version + results seen in this process: decide whether `modelUsage`
    // continues the previous turn's running totals (see `model_usage`).
    cli_version: Option<String>,
    results_in_process: usize,

    // How many background tasks (backgrounded Bash, Monitor watchers…) the CLI
    // currently has alive, taken from the authoritative `background_tasks_changed`
    // event (its `tasks` array is the full live set, resent on every change).
    // A `result` can arrive with tasks still running: the CLI keeps the session
    // alive and WAKES it in-process when a task finishes (a fresh `init` + turn,
    // no resume). If we close stdin on that result we tear down the permission
    // channel for the wake-up turn, and every tool needing approval then fails
    // with "AbortError: Stream closed". So we only close once this reaches 0.
    live_bg_tasks: usize,

    // Set once the user's own foreground turn has ended (an origin-less `result`)
    // in THIS sidecar. It distinguishes the two look-alike shapes of an
    // origin-tagged `task-notification` result, both of which carry
    // `live_bg_tasks == 0`:
    //   • BEFORE any user turn — a spurious leftover from a previous session that
    //     lands on resume; closing stdin here would strand the real turn's
    //     permission channel (flag false → keep open);
    //   • AFTER the user turn plus all the background tasks it spawned have
    //     drained — the genuine end of the session's work (flag true → close).
    // Without it, a turn that spawns background subagents and finishes via a
    // task-notification wake-up never closes stdin: the process never exits, so
    // `run:done`/`status='done'` never fire and the run is stuck "running".
    user_turn_ended_once: bool,

    // The devdy MCP server writes projects / repos straight into the DB, which
    // tells nobody: the drain announces the project list as changed instead.
    project_writes: ProjectWrites,
    // `gh pr create` calls, to link the run to the PRs it opens (My PRs).
    pr_creates: crate::my_prs::links::PrCreateWatch,

    // The sidecar declared (or proved) its heartbeat: carried into warm turns,
    // whose `_devdy_ready` came long before.
    heartbeat_declared: bool,
    // This turn runs on a process kept warm from the previous one.
    warm_turn: bool,
    // Prompts this process's earlier turns took (see `end_turn_input`).
    consumed_prompts: u64,
    // This process's latest `system.init`, tagged `devdy_replayed`, as a line
    // and as a value: replayed at the start of a warm turn that brings none of
    // its own (codex sends one per process), so the transcript and the
    // controllers still see one per turn (model, session, slash commands).
    replay_init: Option<(String, Value)>,
}

/// Per-turn drain state: rebuilt at the start of every turn.
struct TurnState {
    // Deferred drain-close (fixes "AbortError: Stream closed" on in-process wake
    // turns). `Some(deadline)` means a background task drained to 0 after the
    // user's turn and we are inside the grace window before closing stdin — see
    // the `background_tasks_changed` branch. Disarmed the moment a wake turn shows
    // activity; fires (closes) only if the session stays idle through the window.
    drain_close_deadline: Option<tokio::time::Instant>,

    // True while a MAIN-thread turn is streaming (main-thread content since the
    // last `result`). A drain landing mid-turn must not arm the close — see
    // `drain_should_close_stdin`. Background subagents keep streaming after the
    // parent's `result`; they must not count (see `is_main_turn_activity`).
    turn_active: bool,

    // Watchdog: nothing may wait forever silently, and nothing is stopped or
    // answered on suspicion. Policy lives in `runs::liveness` (notices only);
    // the drain itself only tears down on definitive evidence (process exited,
    // stdout EOF, `_devdy_closed`).
    liveness: Liveness,
    // Armed once the session is provably over (`_devdy_closed`, or the sidecar
    // process exited). If stdout hasn't reached EOF by then, a descendant holds
    // it: we stop waiting and finish the run (descendants are left running —
    // they may be legitimate — and reported), instead of waiting forever.
    exit_deadline: Option<tokio::time::Instant>,
    // The exit code the sidecar reported with `_devdy_closed` (codex: the
    // app-server's code; claude: whether the session loop failed).
    closed_code: Option<i64>,
    // …and the signal, when the engine was killed by one (codex: `code` is
    // then null). Any signal the sidecar reports is a crash: it never reports
    // the one it sends itself on a normal shutdown.
    closed_signal: Option<String>,
    // We stopped reading because the session was over but its output pipes were
    // still held open by descendants.
    detached: bool,
    // The sidecar reported a fatal `_devdy_error` that no later successful turn
    // superseded → the run ends `failed`.
    unresolved_error: bool,

    // Incremental persistence: append what the buffer gained to the on-disk
    // log while the run streams (after the existing log of a resumed run).
    // This lets the frontend recover partial output after an app restart
    // mid-run, instead of only seeing the log once the run finishes.
    log_file: Option<LogFlusher>,

    // Stream events headed for the webview, coalesced per ~40ms (see EventBatch).
    events: EventBatch,
    // Main-thread text deltas headed for a Remote Controller that takes them,
    // merged per `REMOTE_DELTA_WINDOW` (see `remote_deltas`).
    remote_deltas: super::remote_deltas::RemoteDeltas,
    // The turn ended and its process is kept warm (see `runs::warm`).
    warm_end: bool,
    // …and its input, held aside meanwhile: no follow-up reaches a process
    // being parked (a send fails instead), until a resume borrows it.
    warm_input: Option<crate::runs::stdin_writer::SidecarInput>,
    // A warm turn whose first engine event is still to come (see `replay_init`).
    init_pending: bool,
}

/// What `on_engine_message` leaves to its caller, which queues (and taps) the
/// event once `parsed` is no longer borrowed.
struct EngineMessageOutcome {
    tap_remote: bool,
    budget_over: Option<crate::commands::stats::BudgetStatus>,
}

async fn append_log(buf: &Arc<TokioMutex<String>>, line: &str) {
    buf.lock().await.push_str(line);
}

// Surface a watchdog message as a log line in the run (live + log + remote).
async fn watchdog_line(
    app: &AppHandle,
    buf: &Arc<TokioMutex<String>>,
    bus: &Option<crate::remote::RemoteBus>,
    run_id: &str,
    level: &str,
    msg: &str,
) {
    let is_err = level == "error";
    let tag = if is_err {
        "[stderr]".to_string()
    } else {
        format!("[log:{}]", level)
    };
    append_log(buf, &tagged_lines(&tag, msg)).await;
    if let Some(bus) = bus {
        bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
            run_id: run_id.to_string(),
            line: msg.to_string(),
            is_stderr: is_err,
        });
    }
    let _ = app.emit(
        &format!("run:output:{}", run_id),
        serde_json::json!({
            "run_id": run_id, "line": msg, "is_stderr": is_err, "level": level,
            "seq": crate::runs::next_emit_seq(),
        }),
    );
}

// Carry out the liveness decisions: notices go to the UI as a banner with a
// stop action (plus a log line); reminders re-alert about an open prompt.
async fn apply_liveness(
    actions: Vec<LivenessAction>,
    app: &AppHandle,
    buf: &Arc<TokioMutex<String>>,
    bus: &Option<crate::remote::RemoteBus>,
    run_id: &str,
) {
    for action in actions {
        match action {
            LivenessAction::Notice(notice) => {
                let msg = notice.message();
                watchdog_line(app, buf, bus, run_id, "warn", &format!("⚠ {}", msg)).await;
                let _ = app.emit(
                    &format!("run:attention:{}", run_id),
                    serde_json::json!({
                        "run_id": run_id, "key": notice.key(), "kind": notice.kind(),
                        "message": msg, "params": notice.params(), "active": true,
                    }),
                );
                if let Some(b) = bus {
                    b.publish(crate::remote::RemoteRunEvent::Attention {
                        run_id: run_id.to_string(),
                        key: notice.key(),
                        active: true,
                        kind: notice.kind().to_string(),
                        message: msg,
                        params: notice.params(),
                    });
                }
            }
            LivenessAction::Clear { key } => {
                let _ = app.emit(
                    &format!("run:attention:{}", run_id),
                    serde_json::json!({ "run_id": run_id, "key": key, "active": false }),
                );
                if let Some(b) = bus {
                    b.publish(crate::remote::RemoteRunEvent::Attention {
                        run_id: run_id.to_string(),
                        key: key.clone(),
                        active: false,
                        kind: String::new(),
                        message: String::new(),
                        params: serde_json::Value::Null,
                    });
                }
            }
            LivenessAction::RemindPermission { request_id } => {
                let _ = app.emit(
                    &format!("run:permission_reminder:{}", run_id),
                    serde_json::json!({ "run_id": run_id, "request_id": request_id }),
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn drain_sidecar(
    app: AppHandle,
    run_id: String,
    cwd: String,
    stdout: ChildStdout,
    stderr: ChildStderr,
    db_pool: sqlx::SqlitePool,
    registry: RunRegistry,
    session_id_arc: Arc<TokioMutex<Option<String>>>,
    log_buf: Arc<TokioMutex<String>>,
    log_path: PathBuf,
    merge_existing_log: bool,
    // This spawn's `RunHandles::generation`: the drain only ever touches its own
    // handles, never those of a newer turn of the same run.
    generation: u64,
    // The receiving end of `RunHandles::ctl` (see `runs::RunCtl`).
    ctl_rx: crate::runs::RunCtlRx,
) {
    drain_with(
        app,
        run_id,
        cwd,
        stdout,
        stderr,
        db_pool,
        registry,
        session_id_arc,
        log_buf,
        log_path,
        merge_existing_log,
        generation,
        ctl_rx,
        None,
    )
    .await
}

/// A process spawned ahead of its run's next turn and parked in the warm pool
/// as `token` before any turn ran on it (prewarm, see `runs::warm`). Its drain
/// starts parked, with these handles and this control channel.
pub struct Prewarmed {
    pub handles: crate::runs::RunHandles,
    pub token: u64,
    pub ctl_rx: tokio::sync::mpsc::UnboundedReceiver<crate::runs::warm::Ctl>,
    /// The account (of the run's engine) it was spawned on. The run's row
    /// still names the previous turn's until the borrowing resume marks it
    /// running, so the drain must not read it from there.
    pub account_id: Option<String>,
}

/// [`drain_sidecar`] for a prewarmed process: waits parked for the resume that
/// borrows it (or lets it go), then drains its turns like any resumed run's.
/// The lines a fresh process sends before its first turn (`_devdy_ready`, the
/// Codex sidecar's `system.init`) are held and handled when that turn begins,
/// so they are logged and shown with it.
#[allow(clippy::too_many_arguments)]
pub async fn drain_prewarmed(
    app: AppHandle,
    run_id: String,
    cwd: String,
    stdout: ChildStdout,
    stderr: ChildStderr,
    db_pool: sqlx::SqlitePool,
    registry: RunRegistry,
    session_id_arc: Arc<TokioMutex<Option<String>>>,
    log_buf: Arc<TokioMutex<String>>,
    log_path: PathBuf,
    generation: u64,
    ctl_rx: crate::runs::RunCtlRx,
    prewarmed: Prewarmed,
) {
    drain_with(
        app,
        run_id,
        cwd,
        stdout,
        stderr,
        db_pool,
        registry,
        session_id_arc,
        log_buf,
        log_path,
        true,
        generation,
        ctl_rx,
        Some(prewarmed),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn drain_with(
    app: AppHandle,
    run_id: String,
    cwd: String,
    stdout: ChildStdout,
    stderr: ChildStderr,
    db_pool: sqlx::SqlitePool,
    registry: RunRegistry,
    session_id_arc: Arc<TokioMutex<Option<String>>>,
    log_buf: Arc<TokioMutex<String>>,
    log_path: PathBuf,
    merge_existing_log: bool,
    generation: u64,
    mut ctl_rx: crate::runs::RunCtlRx,
    prewarm: Option<Prewarmed>,
) {
    // Raw bytes, decoded lossily per line: one invalid UTF-8 byte must not read
    // as EOF and end the run.
    // Options: kept across warm turns, dropped when the process is done with.
    let mut stdout_reader = Some(BufReader::new(stdout));
    let mut stdout_buf: Vec<u8> = Vec::new();
    let mut stderr_reader = Some(CappedLines::new(BufReader::new(stderr), STDERR_LINE_MAX));
    // stderr reached EOF (or failed): stop polling it, or `select!` would spin
    // on its instant `None` until stdout closes.
    let mut stderr_done = false;
    // Every `RunHandles::ctl` sender is gone (the handles were dropped): stop
    // polling the channel, as for stderr.
    let mut ctl_done = false;
    // The sidecar's process group, kept here: cancel/resume replace the
    // registry entry, but the notices below are about THIS spawn.
    // A prewarmed process is not registered yet: its handles are at hand.
    let pgid = match &prewarm {
        Some(p) => p.handles.pgid,
        None => crate::runs::own_handles(&mut *registry.lock().await, &run_id, generation)
            .and_then(|h| h.pgid),
    };
    // Remote Control event tap (see `DrainCtx::remote_bus`).
    let remote_bus = app
        .try_state::<crate::remote::RemoteBus>()
        .map(|s| s.inner().clone());

    // Snapshot the run's project + engine once so usage rows are self-contained
    // (they survive deletion of the run/project). `engine` is already updated to
    // the effective engine before this task spawns.
    let (project_id, project_name, engine, claude_account_id, codex_account_id) = {
        use sqlx::Row;
        match sqlx::query(
            "SELECT r.project_id, r.engine, r.claude_account_id, r.codex_account_id, p.name AS project_name
             FROM runs r JOIN projects p ON p.id = r.project_id
             WHERE r.id = ?",
        )
        .bind(&run_id)
        .fetch_one(&db_pool)
        .await
        {
            Ok(row) => (
                row.get::<String, _>("project_id"),
                row.get::<String, _>("project_name"),
                row.get::<String, _>("engine"),
                row.get::<Option<String>, _>("claude_account_id"),
                row.get::<Option<String>, _>("codex_account_id"),
            ),
            Err(_) => (String::new(), String::new(), String::new(), None, None),
        }
    };
    // The account (of this run's engine) the process runs on.
    let account_id = match &prewarm {
        Some(p) => p.account_id.clone(),
        None if engine == "codex" => codex_account_id,
        None => claude_account_id,
    };

    // Which per-account snapshot key this run's live usage writes to, so
    // parallel runs on different accounts never overwrite each other's badge.
    let plan_usage_key = run_plan_usage_key(&engine, account_id.as_deref());

    let mut st = DrainState {
        generation,
        merge_existing_log,
        last_model: None,
        cli_version: None,
        results_in_process: 0,
        live_bg_tasks: 0,
        user_turn_ended_once: false,
        project_writes: ProjectWrites::default(),
        pr_creates: crate::my_prs::links::PrCreateWatch::default(),
        heartbeat_declared: false,
        warm_turn: false,
        consumed_prompts: 0,
        replay_init: None,
    };

    // Warm sidecars (see `runs::warm`): the config this process was spawned
    // with. None (translation and other drains): never kept warm.
    let warm_key = crate::runs::warm::take_spawn_key(st.generation);
    // Engine versions this process runs on: held until the drain returns,
    // i.e. after the process exited (or was killed) — across warm turns too.
    let engine_leases = crate::runs::warm::take_spawn_leases(st.generation);

    let cx = DrainCtx {
        app,
        run_id,
        cwd,
        db_pool,
        registry,
        session_id_arc,
        log_buf,
        pgid,
        remote_bus,
        project_id,
        project_name,
        engine,
        account_id,
        plan_usage_key,
        has_warm_key: warm_key.is_some(),
    };

    // A prewarmed process waits parked for its first turn (see `Prewarmed`).
    let mut held: Vec<String> = Vec::new();
    if let Some(p) = prewarm {
        let next = park_warm(
            &cx.app,
            &cx.db_pool,
            &cx.run_id,
            p.handles,
            p.token,
            p.ctl_rx,
            stdout_reader.as_mut().expect("stdout open"),
            &mut stdout_buf,
            stderr_reader.as_mut().expect("stderr open"),
            &mut stderr_done,
            &cx.plan_usage_key,
            crate::runs::warm::PREWARM_IDLE_TIMEOUT,
            Some(&mut held),
        )
        .await;
        let Some(next) = next else {
            return;
        };
        st.generation = next;
    }

    loop {
        // A turn of a todo's session is under way (start, resume or follow-up).
        crate::focus::sync_todo_with_run(&cx.app, &cx.db_pool, &cx.run_id, true).await;

        // Runtime Dashboard: per-run activity (last event, tool, context) for this turn.
        crate::runs::runtime::begin(&cx.run_id, &cx.engine);
        // A warm turn may get no `system.init` (codex sends one per process), and
        // that is what marks a conductor's turn live: mark it here instead.
        if st.warm_turn {
            if let Some(cst) = cx.app.try_state::<crate::conductor::ConductorState>() {
                cst.turn_started(&cx.run_id);
            }
        }

        // Announce this run to the desktop webview so app-wide surfaces (the active-
        // runs dock, the permission notifier and its native OS notification) attach
        // their per-run listeners even when the user never opened this run's view —
        // e.g. a run started/resumed entirely from a remote Controller, or one still
        // live after an app restart. Without this, `startListening` only ever runs
        // from RunView, so a remotely-driven run's permission prompts reach the phone
        // but nothing on the desktop. Keyed globally (not by run id) because the
        // webview cannot subscribe to a run id it does not yet know. Idempotent on the
        // JS side, so this is a no-op for runs the desktop already started locally.
        // On a resume, `history_end` is the log size before this turn (nothing of it
        // is flushed yet), so a window that first sees the run here can load the
        // earlier conversation up to that point instead of showing only new turns.
        if !cx.project_id.is_empty() {
            let history_end = if st.merge_existing_log {
                std::fs::metadata(&log_path).ok().map(|m| m.len())
            } else {
                None
            };
            let _ = cx.app.emit(
                "run:activated",
                serde_json::json!({ "run_id": cx.run_id, "project_id": cx.project_id, "history_end": history_end }),
            );
        }

        let mut liveness = Liveness::new(tokio::time::Instant::now());
        if st.warm_turn {
            // Up and heartbeating since earlier turns: not "not started".
            let _ = liveness.on_ready(tokio::time::Instant::now(), st.heartbeat_declared);
        }
        let mut watchdog_tick = tokio::time::interval(WATCHDOG_TICK);
        watchdog_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let log_file = Some(LogFlusher::new(log_path.clone(), st.merge_existing_log));
        let mut flush_tick = tokio::time::interval(std::time::Duration::from_millis(500));
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut turn = TurnState {
            drain_close_deadline: None,
            turn_active: false,
            liveness,
            exit_deadline: None,
            closed_code: None,
            closed_signal: None,
            detached: false,
            unresolved_error: false,
            log_file,
            events: EventBatch::new(),
            remote_deltas: Default::default(),
            warm_end: false,
            warm_input: None,
            init_pending: st.warm_turn,
        };
        // What a prewarmed process said before this, its first turn.
        for l in std::mem::take(&mut held) {
            let _ = handle_stdout_line(&cx, &mut st, &mut turn, l).await;
        }

        loop {
            // Read before the select: no arm's handler runs until one has won.
            let batch_deadline = turn.events.deadline;
            let delta_deadline = turn.remote_deltas.deadline();
            let drain_close_deadline = turn.drain_close_deadline;
            let exit_deadline = turn.exit_deadline;
            tokio::select! {
                // The batch window elapsed: hand the buffered events to the webview.
                // Pends forever while nothing is buffered.
                _ = async {
                    match batch_deadline {
                        Some(dl) => tokio::time::sleep_until(dl).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    turn.events.flush(&cx.app, &cx.run_id);
                }
                // Merged remote text deltas are due. Pends while none are buffered.
                _ = async {
                    match delta_deadline {
                        Some(dl) => tokio::time::sleep_until(dl).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    flush_remote_deltas(&cx, &mut turn);
                }
                _ = flush_tick.tick() => {
                    flush_log_off_thread(&mut turn.log_file, &cx.log_buf).await;
                }
                ctl = ctl_rx.recv(), if !ctl_done => match ctl {
                    Some(crate::runs::RunCtl::Sync(reply)) => {
                        let point = sync_point(&mut turn.events, &cx.app, &cx.run_id, &mut turn.log_file, &cx.log_buf).await;
                        let _ = reply.send(point);
                    }
                    None => ctl_done = true,
                },
                // Watchdog: surface long waits (notices only), and detect the one
                // definitive hang the drain can see itself — the sidecar process has
                // exited but stdout never reached EOF (an orphan still holds the pipe).
                _ = watchdog_tick.tick() => {
                    on_watchdog_tick(&cx, st.generation, &mut turn).await;
                }
                // Deferred drain-close safety net: a background task drained to 0 and no
                // wake turn started within the grace window, so the session is genuinely
                // idle — close stdin now so the process exits and the run isn't stuck
                // "running". Pends forever while unarmed so this arm never wins then.
                _ = async {
                    match drain_close_deadline {
                        Some(dl) => tokio::time::sleep_until(dl).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    if on_drain_close_deadline(&cx, &mut st, &mut turn).await {
                        break;
                    }
                }
                // The session is provably over (`_devdy_closed`, or the sidecar process
                // exited) yet stdout is still open: something it started inherited
                // the pipe. Nothing more can come from the session, so stop waiting
                // and finish the run. The descendants are NOT killed (they may be
                // legitimate, e.g. a dev server); they are reported with their group.
                _ = async {
                    match exit_deadline {
                        Some(dl) => tokio::time::sleep_until(dl).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    on_exit_deadline(&cx, &mut turn).await;
                    break;
                }
                read = stdout_reader.as_mut().expect("stdout open while draining").read_until(b'\n', &mut stdout_buf) => {
                    // `read_until` keeps a partial line in `stdout_buf` when another
                    // branch wins, so nothing is lost across iterations.
                    let line = match read {
                        Ok(0) if stdout_buf.is_empty() => Ok(None),
                        Ok(_) => Ok(Some(take_line(&mut stdout_buf))),
                        Err(e) => Err(e),
                    };
                    match line {
                        Ok(Some(l)) => {
                            if handle_stdout_line(&cx, &mut st, &mut turn, l).await {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
                line = stderr_reader.as_mut().expect("stderr open while draining").next_line(), if !stderr_done => {
                    let l = match line {
                        Ok(Some(l)) => l,
                        _ => {
                            stderr_done = true;
                            continue;
                        }
                    };
                    on_stderr_line(&cx, &mut turn, l).await;
                }
            }
        }

        // Whatever is still batched precedes everything below, `run:done` included.
        turn.events.flush(&cx.app, &cx.run_id);
        // A turn that stopped (cancelled, crashed) after such a tool ran but
        // before its result came back may still have written the project.
        if st.project_writes.take_pending() {
            crate::commands::projects::emit_projects_changed(&cx.app);
        }

        // Drain any trailing stderr after stdout closed — bounded: a descendant may
        // hold stderr open long after the session ended. (Skipped when we already
        // stopped waiting on the pipes.)
        // (Also skipped for a warm process: it is still running, and keeps its pipes.)
        let (trailing, stderr_complete) = if turn.detached || turn.warm_end {
            (Vec::new(), true)
        } else {
            drain_trailing_lines(
                stderr_reader.as_mut().expect("stderr open"),
                SIDECAR_EXIT_GRACE,
            )
            .await
        };
        if !stderr_complete {
            watchdog_line(
                &cx.app,
                &cx.log_buf,
                &cx.remote_bus,
                &cx.run_id,
                "warn",
                &detach_notice(cx.pgid),
            )
            .await;
        }
        // Stop reading for good: from here on nothing is emitted for this run except
        // its `run:done` below.
        if !turn.warm_end {
            stdout_reader = None;
            stderr_reader = None;
        }
        for l in trailing {
            append_log(&cx.log_buf, &format!("[stderr] {}\n", l)).await;
            if let Some(bus) = &cx.remote_bus {
                bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
                    run_id: cx.run_id.clone(),
                    line: l.clone(),
                    is_stderr: true,
                });
            }
            turn.events.push_stderr(l);
        }
        turn.events.flush(&cx.app, &cx.run_id);

        // Final persist (anything appended since the last periodic flush),
        // fsynced: the turn is over.
        if let Some(f) = turn.log_file.as_mut() {
            f.request_sync();
        }
        flush_log_off_thread(&mut turn.log_file, &cx.log_buf).await;

        // How the sidecar process ended. stdout EOF usually lands just before the
        // exit, so poll briefly — without holding the registry lock across the wait.
        // A warm process is meant to keep running: nothing to wait for.
        let mut exit_status: Option<std::process::ExitStatus> = None;
        let polls = if turn.warm_end { 0 } else { 60 };
        for _ in 0..polls {
            let polled = {
                let mut reg = cx.registry.lock().await;
                match crate::runs::own_handles(&mut reg, &cx.run_id, st.generation) {
                    Some(h) => h.child.try_wait().ok().flatten().map(Some),
                    None => Some(None), // cancelled (removed by cancel_run) or superseded
                }
            };
            if let Some(status) = polled {
                exit_status = status;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        // Hold the handover gate until `run:done` is emitted. A resume (e.g. a
        // conductor `session_send` that sees the DB status flip) needs it to register
        // the next turn, so its `run:activated` can never overtake this turn's
        // `run:done` — otherwise the webview applies them out of order and shows the
        // live worker as finished. The registry lock itself is only held to
        // unregister: it is not held across the DB write, so a slow write never
        // stalls input, cancels or permission answers of every other run.
        let gate = crate::runs::handover_gate(&cx.run_id).await;
        let (turn_end, kept) =
            crate::runs::take_turn(&mut *cx.registry.lock().await, &cx.run_id, st.generation);
        // Unregistered: nothing can find this turn's log buffer any more. Persist
        // what reached it since the final flush (a follow-up or a line appended
        // meanwhile), and answer the syncs that came in after the loop stopped
        // polling for them — the run is still live until its `run:done` below.
        answer_late_syncs(
            &mut ctl_rx,
            &mut turn.events,
            &cx.app,
            &cx.run_id,
            &mut turn.log_file,
            &cx.log_buf,
        )
        .await;
        // Where this turn's log ends: everything it emitted is before it, and
        // nothing after it is (a next turn registers only after `run:done`).
        let log_end = turn.log_file.as_ref().and_then(|f| f.synced_end().ok());
        // Only a warm end keeps the handles; any other end drops them here, as
        // before. A kept process is parked right away — under the gate, before
        // the status write — so a follow-up that sees this turn finished finds it.
        // Processes killed with a dropped turn: waited for after the gate (a
        // crashed sidecar's engine processes can take a moment to go), but
        // before the leases go with this drain.
        let mut killed: Vec<u32> = Vec::new();
        let parked = match (kept, warm_key.clone()) {
            (Some(mut handles), Some(key)) if turn.warm_end => {
                // Its input goes back with it; what it was handed so far
                // belonged to the turns that are over.
                handles.stdin = turn.warm_input.take();
                st.consumed_prompts = handles
                    .stdin
                    .as_ref()
                    .map_or(st.consumed_prompts, |i| i.prompts());
                // Idle, it gets no credentials: whatever the turn left running
                // in the background must not keep reaching the broker as this
                // run. A borrower registers it again for the next turn.
                drop(handles.broker_run.take());
                let (ctl_tx, warm_ctl_rx) = tokio::sync::mpsc::unbounded_channel();
                let token = crate::runs::warm::park(
                    &cx.run_id,
                    crate::runs::warm::ParkInfo {
                        key,
                        session_id: cx.session_id_arc.lock().await.clone(),
                        pgid: handles.pgid,
                        ctl: ctl_tx,
                        leases: engine_leases.clone(),
                        prewarmed: false,
                    },
                );
                Some((handles, token, warm_ctl_rx))
            }
            (kept, _) => {
                killed = release_turn_handles(kept, exit_status.is_some(), &engine_leases).await;
                None
            }
        };
        if turn_end == TurnEnd::Superseded {
            // This turn was cancelled and a newer one already took over the run: its
            // status, events and pending prompts are no longer this drain's to touch.
            drop(gate);
            wait_killed_gone(&killed).await;
            consume_conductor_cancel(&cx.app, &cx.db_pool, &cx.run_id).await;
            return;
        }
        // The sidecar is gone, so any request it was blocked on can never be answered.
        crate::runs::permission::clear_pending(&cx.run_id);
        let final_status = final_run_status(
            turn_end == TurnEnd::Cancelled,
            turn.unresolved_error,
            turn.closed_code,
            turn.closed_signal.as_deref(),
            exit_status,
        );
        crate::runs::runtime::end(
            &cx.run_id,
            final_status,
            crate::runs::runtime::exit_reason(
                turn.closed_code,
                turn.closed_signal.as_deref(),
                exit_status.map(|s| s.success()),
            )
            .as_deref(),
        );
        let finished_at = chrono::Utc::now().to_rfc3339();
        let _ = sqlx::query("UPDATE runs SET output_path = ? WHERE id = ?")
            .bind(log_path.to_string_lossy().as_ref())
            .bind(&cx.run_id)
            .execute(&cx.db_pool)
            .await;
        // A turn finishing is not user activity, so it must not float the run in
        // History. last_activity_at is only pinned to the run's existing sort key
        // (old row values) so the new finished_at can't take over the COALESCE.
        // After a cancel, cancel_run has written the status: a row back at
        // `running` is a resume already under way, which must not be overwritten.
        let _ = sqlx::query(final_status_sql(turn_end))
            .bind(final_status)
            .bind(&finished_at)
            .bind(&finished_at)
            .bind(&cx.run_id)
            .execute(&cx.db_pool)
            .await;
        crate::runs::runtime_snapshot::invalidate_today();

        if let Some(bus) = &cx.remote_bus {
            bus.publish(crate::remote::RemoteRunEvent::Done {
                run_id: cx.run_id.clone(),
                status: final_status.to_string(),
            });
        }
        let _ = cx.app.emit(
            &format!("run:done:{}", cx.run_id),
            serde_json::json!({ "run_id": cx.run_id, "status": final_status, "log_end": log_end }),
        );
        drop(gate);
        wait_killed_gone(&killed).await;
        // Done, failed or stopped: the outcome waits for the user either way.
        crate::focus::sync_todo_with_run(&cx.app, &cx.db_pool, &cx.run_id, false).await;

        // Close the conductor control loop: hand this finished run's id to the
        // conductor wake consumer (a channel send, never a direct resume). If the run
        // is a worker, the consumer auto-resumes its idle conductor so it reads the
        // result and continues without the human having to prod it; if the run is
        // itself a conductor, the consumer frees its auto-wake slot. The channel hop
        // keeps this drain future independent of `resume_run` (which spawns another
        // drain), which would otherwise make the drain's auto-traits cyclic.
        if let Some(cst) = cx.app.try_state::<crate::conductor::ConductorState>() {
            cst.notify_run_finished(cx.run_id.clone());
        }

        // The turn is over and reported. A warm process now waits for a follow-up
        // (a resume with the same config borrows it back for a new turn) and
        // otherwise ends silently: its exit is not a turn event.
        let Some((handles, token, warm_ctl_rx)) = parked else {
            return;
        };
        let next = park_warm(
            &cx.app,
            &cx.db_pool,
            &cx.run_id,
            handles,
            token,
            warm_ctl_rx,
            stdout_reader.as_mut().expect("stdout open"),
            &mut stdout_buf,
            stderr_reader.as_mut().expect("stderr open"),
            &mut stderr_done,
            &cx.plan_usage_key,
            crate::runs::warm::IDLE_TIMEOUT,
            None,
        )
        .await;
        let Some(next) = next else {
            return;
        };
        st.generation = next;
        st.merge_existing_log = true;
        st.warm_turn = true;
    }
}

/// Watchdog tick: surface long waits (notices only), and arm the exit deadline
/// once the sidecar process is gone.
async fn on_watchdog_tick(cx: &DrainCtx, generation: u64, turn: &mut TurnState) {
    let pending: Vec<(String, String)> = crate::runs::permission::pending_for(&cx.run_id)
        .into_iter()
        .map(|p| (p.event.request_id, p.event.tool_name))
        .collect();
    // Quiet notices are Claude only: codex emits nothing while a long
    // command runs.
    let actions = turn.liveness.tick(
        tokio::time::Instant::now(),
        turn.turn_active,
        &pending,
        cx.engine == "claude",
    );
    if !actions.is_empty() {
        turn.events.flush(&cx.app, &cx.run_id);
    }
    apply_liveness(actions, &cx.app, &cx.log_buf, &cx.remote_bus, &cx.run_id).await;

    if turn.exit_deadline.is_none() {
        // No handles of ours any more: cancel_run killed and reaped
        // the sidecar, so it has exited too.
        let exited = {
            let mut reg = cx.registry.lock().await;
            crate::runs::own_handles(&mut reg, &cx.run_id, generation)
                .map(|h| matches!(h.child.try_wait(), Ok(Some(_))))
                .unwrap_or(true)
        };
        if exited {
            turn.exit_deadline = Some(tokio::time::Instant::now() + SIDECAR_EXIT_GRACE);
        }
    }
}

/// The deferred drain-close deadline fired. Returns true when the turn ended
/// warm (the caller stops reading this turn).
async fn on_drain_close_deadline(cx: &DrainCtx, st: &mut DrainState, turn: &mut TurnState) -> bool {
    turn.drain_close_deadline = None;
    if drain_should_close_stdin(st.live_bg_tasks, st.user_turn_ended_once, turn.turn_active) {
        let mut reg = cx.registry.lock().await;
        if let Some(handles) = crate::runs::own_handles(&mut reg, &cx.run_id, st.generation) {
            let warm_ok = can_keep_warm(
                cx.has_warm_key && usage_safe_warm(&cx.engine, st.cli_version.as_deref()),
                turn.unresolved_error,
                handles,
            );
            turn.warm_input = end_turn_input(handles, warm_ok, st.consumed_prompts);
            turn.warm_end = turn.warm_input.is_some();
        }
    }
    turn.warm_end
}

/// Publish the merged remote text deltas still buffered, if any.
fn flush_remote_deltas(cx: &DrainCtx, turn: &mut TurnState) {
    if let Some(ev) = turn.remote_deltas.flush() {
        if let Some(bus) = &cx.remote_bus {
            bus.publish_delta(&cx.run_id, ev);
        }
    }
}

/// The session is over but a descendant still holds stdout: report it. The
/// caller then stops reading.
async fn on_exit_deadline(cx: &DrainCtx, turn: &mut TurnState) {
    turn.events.flush(&cx.app, &cx.run_id);
    watchdog_line(
        &cx.app,
        &cx.log_buf,
        &cx.remote_bus,
        &cx.run_id,
        "warn",
        &detach_notice(cx.pgid),
    )
    .await;
    turn.detached = true;
}

/// One stdout line of the sidecar. Returns true when the turn ended warm (the
/// caller stops reading this turn).
async fn handle_stdout_line(
    cx: &DrainCtx,
    st: &mut DrainState,
    turn: &mut TurnState,
    l: String,
) -> bool {
    // Partial-message deltas (one per token chunk) are most of
    // stdout during a turn, but all they do here is prove the
    // engine alive and go to the webview: read only their kind
    // and thread (the whole line is still checked to be JSON)
    // instead of building a `Value` for each. The first engine
    // event of a turn takes the full path (init replay).
    if !turn.init_pending {
        if let Some(main_thread) = partial_delta_head(&l) {
            crate::runs::runtime::observe_delta(&cx.run_id);
            let actions = turn
                .liveness
                .on_engine_progress(tokio::time::Instant::now());
            if !actions.is_empty() {
                turn.events.flush(&cx.app, &cx.run_id);
            }
            apply_liveness(actions, &cx.app, &cx.log_buf, &cx.remote_bus, &cx.run_id).await;
            // As `is_wake_activity` / `is_main_turn_activity`
            // decide for a delta on the full path. Never logged;
            // main-thread text goes to a Remote Controller that
            // takes deltas, merged (see `remote_deltas`).
            turn.drain_close_deadline = None;
            if main_thread {
                turn.turn_active = true;
                crate::runs::turn_timing::first_token(&cx.run_id);
                if let Some(bus) = cx.remote_bus.as_ref().filter(|b| b.wants_deltas()) {
                    for ev in turn.remote_deltas.on_line(&l, tokio::time::Instant::now()) {
                        bus.publish_delta(&cx.run_id, ev);
                    }
                }
            }
            turn.events.push(l);
            if turn.events.is_full() {
                turn.events.flush(&cx.app, &cx.run_id);
            }
            return false;
        }
    }
    // Merged text still buffered for the remote precedes this line (the
    // complete message that supersedes it, a tool call, the result…).
    flush_remote_deltas(cx, turn);
    let parsed = serde_json::from_str::<Value>(&l).ok();
    let kind = parsed
        .as_ref()
        .and_then(|v| v.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    // Engine events and output lines join the batch; other
    // control lines emit on their own channels, so release the
    // batch first to keep the webview's view in stdout order.
    let is_engine_event = parsed.is_some() && !kind.starts_with("_devdy_");
    if is_engine_event {
        crate::runs::turn_timing::first_event(&cx.run_id);
        if kind == "assistant" {
            crate::runs::turn_timing::first_token(&cx.run_id);
        }
    }
    let is_output_line =
        parsed.is_none() || matches!(kind, "_devdy_log" | "_devdy_stderr" | "_devdy_error");
    if !is_engine_event && !is_output_line {
        turn.events.flush(&cx.app, &cx.run_id);
    }
    let is_result = kind == "result";
    // A finished turn is fsynced by the next periodic
    // flush (≤500ms), not inline on the hot path.
    if is_result {
        if let Some(f) = turn.log_file.as_mut() {
            f.request_sync();
        }
    }
    let mut budget_over: Option<crate::commands::stats::BudgetStatus> = None;
    let mut queue_event = false;
    let mut tap_remote = false;
    if is_engine_event && std::mem::take(&mut turn.init_pending) && !is_init_event(parsed.as_ref())
    {
        if let Some((line, value)) = st.replay_init.as_ref() {
            append_log(&cx.log_buf, &format!("{}\n", line)).await;
            if let Some(bus) = &cx.remote_bus {
                bus.publish_stream(|| crate::remote::RemoteRunEvent::Event {
                    run_id: cx.run_id.clone(),
                    event: value.clone(),
                });
            }
            turn.events.push(line.clone());
        }
    }
    if let Some(v) = parsed.as_ref() {
        crate::runs::runtime::observe(&cx.run_id, v);
    }

    // Liveness bookkeeping: `_devdy_*` lines prove the sidecar
    // alive; anything else is the engine making progress.
    let now = tokio::time::Instant::now();
    let actions = match (parsed.as_ref(), kind) {
        (Some(_), "_devdy_heartbeat") => {
            st.heartbeat_declared = true;
            turn.liveness.on_heartbeat(now)
        }
        (Some(v), "_devdy_ready") => {
            let heartbeat = ready_declares_heartbeat(v);
            st.heartbeat_declared |= heartbeat;
            if !heartbeat {
                watchdog_line(
                    &cx.app, &cx.log_buf, &cx.remote_bus, &cx.run_id, "info",
                    "This session bridge doesn't report liveness; only long silences during a turn will be flagged.",
                )
                .await;
            }
            turn.liveness.on_ready(now, heartbeat)
        }
        (Some(_), k) if k.starts_with("_devdy_") => turn.liveness.on_output(now),
        (Some(v), _) => turn.liveness.on_engine_event(now, v),
        (None, _) => turn.liveness.on_output(now),
    };
    if !actions.is_empty() {
        turn.events.flush(&cx.app, &cx.run_id);
    }
    apply_liveness(actions, &cx.app, &cx.log_buf, &cx.remote_bus, &cx.run_id).await;
    match (parsed.as_ref(), kind) {
        (Some(_), "_devdy_error") => turn.unresolved_error = true,
        (Some(v), "result") if v.get("subtype").and_then(|x| x.as_str()) == Some("success") => {
            turn.unresolved_error = false;
        }
        _ => {}
    }

    match (parsed.as_ref(), kind) {
        // ---- control: sidecar heartbeat (liveness only) -----
        (Some(_), "_devdy_heartbeat") => {}
        // ---- control: permission request withdrawn ----------
        (Some(v), "_devdy_permission_cancelled") => on_permission_cancelled(cx, v).await,
        // ---- control: permission request --------------------
        // A request still buffered from a cancelled sidecar is
        // dropped: nobody can answer it, and once a newer turn
        // is live it must not show up as that turn's prompt.
        (Some(_), "_devdy_permission_request")
            if crate::runs::own_handles(
                &mut *cx.registry.lock().await,
                &cx.run_id,
                st.generation,
            )
            .is_none() => {}
        (Some(v), "_devdy_permission_request") => on_permission_request(cx, st.generation, v).await,
        // ---- control: diagnostic log (codex tracing / notes) -
        (Some(v), "_devdy_log") => on_log_line(cx, turn, v).await,
        // ---- control: sidecar stderr / errors ---------------
        (Some(v), "_devdy_stderr") | (Some(v), "_devdy_error") => {
            on_stderr_or_error(cx, turn, v).await
        }
        // ---- control: structured /usage snapshot ------------
        // Real claude.ai plan rate-limit utilization + reset
        // windows from the live session. Persisted as the
        // latest-known plan-usage state and broadcast so the
        // budget badge / settings panel refresh.
        (Some(v), "_devdy_usage") => {
            persist_usage_snapshot(&cx.app, &cx.db_pool, &cx.plan_usage_key, &cx.run_id, v).await;
        }
        // ---- control: claude.ai connectors of this session ---
        // Their real status on the run's account: refreshes the
        // cache and warns about enabled ones it can't use.
        (Some(v), "_devdy_connectors") => {
            crate::commands::claude_connectors::on_run_status(
                &cx.app,
                &cx.db_pool,
                &cx.run_id,
                cx.account_id.as_deref(),
                v,
            )
            .await;
        }
        // ---- control: Codex thread now carries its framing ----
        // (thread/start developer instructions, or a one-time
        // <session-framing> seed on a resumed turn). Persisted so
        // later resumes don't seed it again.
        (Some(_), "_devdy_framing_seeded") => {
            crate::conductor::commands::mark_framing_seeded(&cx.db_pool, &cx.run_id).await;
        }
        // ---- control: lifecycle (swallow) -------------------
        (Some(_), "_devdy_ready") | (Some(_), "_devdy_done") => {}
        // The session is torn down for good (finished, or the
        // engine died).
        (Some(v), "_devdy_closed") => on_closed(cx, st.generation, turn, v).await,
        // ---- raw stream-json SDK message --------------------
        (Some(v), _) => {
            let outcome = on_engine_message(cx, st, turn, v, kind, &l).await;
            budget_over = outcome.budget_over;
            // Queued (and tapped for remote) below, once `parsed`
            // is no longer borrowed: moved rather than cloned.
            queue_event = true;
            tap_remote = outcome.tap_remote;
        }
        // ---- non-JSON line (rare) ---------------------------
        (None, _) => on_non_json_line(cx, turn, &l).await,
    }
    if queue_event {
        if let (true, Some(bus), Some(v)) = (tap_remote, &cx.remote_bus, parsed) {
            bus.publish_stream(|| crate::remote::RemoteRunEvent::Event {
                run_id: cx.run_id.clone(),
                event: v,
            });
        }
        // The line parsed as JSON, so it goes to the webview
        // as is (see `EventBatch::push`).
        turn.events.push(l);
        // A turn's end goes out at once: `run:done` and the
        // finished state shouldn't wait on the window.
        if is_result {
            turn.events.flush(&cx.app, &cx.run_id);
        }
    }
    // The notice that the turn tipped the budget over joins
    // the transcript (log and webview) right after its result.
    if let Some(status) = budget_over.take() {
        let notice = budget_notice(&status.source, status.percent);
        append_log(&cx.log_buf, &format!("[stderr] {}\n", notice)).await;
        turn.events.push_output(serde_json::json!({
            "run_id": cx.run_id, "line": notice, "is_stderr": true, "level": "error",
        }));
        turn.events.flush(&cx.app, &cx.run_id);
    }
    if turn.events.is_full() {
        turn.events.flush(&cx.app, &cx.run_id);
    }
    turn.warm_end
}

// ---- control: permission request withdrawn ----------
// The sidecar settled a request itself (the CLI cancelled
// the tool, or its input channel closed so no answer could
// ever arrive). Drop the prompt everywhere.
async fn on_permission_cancelled(cx: &DrainCtx, v: &Value) {
    let request_id = v
        .get("requestId")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    let was_pending = crate::runs::permission::resolve_pending(&cx.run_id, &request_id);
    // A paired phone holds the prompt too (its Inbox
    // lists every run's): withdraw it there as well.
    if was_pending {
        if let Some(bus) = &cx.remote_bus {
            bus.publish(crate::remote::RemoteRunEvent::PermissionResolved {
                run_id: cx.run_id.clone(),
                request_id: request_id.clone(),
            });
        }
    }
    let _ = cx.app.emit(
        &format!("run:permission_resolved:{}", cx.run_id),
        serde_json::json!({ "request_id": request_id }),
    );
    if let Some(text) = v.get("text").and_then(|x| x.as_str()) {
        let level = v.get("level").and_then(|x| x.as_str()).unwrap_or("info");
        watchdog_line(
            &cx.app,
            &cx.log_buf,
            &cx.remote_bus,
            &cx.run_id,
            level,
            text,
        )
        .await;
    }
}

// ---- control: permission request --------------------
// (Requests from a superseded sidecar are dropped by the caller.)
async fn on_permission_request(cx: &DrainCtx, generation: u64, v: &Value) {
    let session_id = cx.session_id_arc.lock().await.clone();
    let evt = PermissionRequestEvent {
        run_id: cx.run_id.clone(),
        request_id: v
            .get("requestId")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        tool_name: v
            .get("tool_name")
            .and_then(|x| x.as_str())
            .unwrap_or("tool")
            .to_string(),
        tool_input: v.get("tool_input").cloned().unwrap_or(Value::Null),
        session_id,
        cwd: Some(cx.cwd.clone()),
        title: v.get("title").and_then(|x| x.as_str()).map(str::to_string),
        description: v
            .get("description")
            .and_then(|x| x.as_str())
            .map(str::to_string),
        display_name: v
            .get("display_name")
            .and_then(|x| x.as_str())
            .map(str::to_string),
        once_only: false,
    };
    // Safe built-in devdy tools (todos, notes, Slack
    // threads, read-only lookups) are allowed without a
    // prompt. `remember` lets codex cache it for the
    // session. A failed delivery falls back to the prompt.
    if crate::runs::permission::is_auto_allowed(&evt.tool_name) {
        let line = format!(
            "{}\n",
            serde_json::json!({
                "type": "permission_response",
                "requestId": evt.request_id,
                "decision": "allow",
                "reason": "Auto-allowed Devdy tool",
                "remember": true,
            })
        );
        let (app, registry, remote_bus) =
            (cx.app.clone(), cx.registry.clone(), cx.remote_bus.clone());
        tauri::async_runtime::spawn(async move {
            if crate::commands::runs::write_run_stdin(
                &registry,
                &evt.run_id,
                &line,
                "run is not accepting input",
            )
            .await
            .is_err()
            {
                surface_permission_request(&app, &remote_bus, evt);
            }
        });
    } else {
        let request_id = evt.request_id.clone();
        surface_permission_request(&cx.app, &cx.remote_bus, evt);
        // A cancel that slipped in since the check above
        // has already cleared the run's prompts: don't
        // leave this one behind.
        if crate::runs::own_handles(&mut *cx.registry.lock().await, &cx.run_id, generation)
            .is_none()
        {
            crate::runs::permission::resolve_pending(&cx.run_id, &request_id);
        }
    }
}

// ---- control: diagnostic log (codex tracing / notes) -
// Carries a level so the UI renders it calmly, not as a
// system error. Only `error` level counts as stderr.
async fn on_log_line(cx: &DrainCtx, turn: &mut TurnState, v: &Value) {
    let text = v
        .get("text")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let level = v
        .get("level")
        .and_then(|x| x.as_str())
        .unwrap_or("info")
        .to_string();
    let is_err = level == "error";
    // An error-level line reads back as an error, as it shows live.
    let tag = if is_err {
        "[stderr]".to_string()
    } else {
        format!("[log:{}]", level)
    };
    append_log(&cx.log_buf, &tagged_lines(&tag, &text)).await;
    if let Some(bus) = &cx.remote_bus {
        bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
            run_id: cx.run_id.clone(),
            line: text.clone(),
            is_stderr: is_err,
        });
    }
    turn.events.push_output(
        serde_json::json!({ "run_id": cx.run_id, "line": text, "is_stderr": is_err, "level": level }),
    );
}

// ---- control: sidecar stderr / errors ---------------
async fn on_stderr_or_error(cx: &DrainCtx, turn: &mut TurnState, v: &Value) {
    let text = v
        .get("text")
        .or_else(|| v.get("error"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    // A structured failure (`codex_not_logged_in`): the
    // UI keys its banner on `code`.
    let code = error_code(v);
    if code.as_deref() == Some(crate::commands::codex_accounts::ERR_NOT_LOGGED_IN) {
        codex_login_lost(&cx.app, &cx.db_pool, &cx.run_id, cx.account_id.as_deref()).await;
    }
    append_log(&cx.log_buf, &tagged_lines("[stderr]", &text)).await;
    if let Some(bus) = &cx.remote_bus {
        bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
            run_id: cx.run_id.clone(),
            line: text.clone(),
            is_stderr: true,
        });
    }
    let mut payload = serde_json::json!({ "run_id": cx.run_id, "line": text, "is_stderr": true, "level": "error" });
    if let Some(code) = code {
        payload["code"] = Value::String(code);
    }
    turn.events.push_output(payload);
}

// The session is torn down for good (finished, or the
// engine died). Release stdin so the sidecar can exit,
// and make sure it does: a sidecar lingering here would
// keep the run "running" and silently swallow follow-ups.
async fn on_closed(cx: &DrainCtx, generation: u64, turn: &mut TurnState, v: &Value) {
    turn.closed_code = v.get("code").and_then(|c| c.as_i64());
    turn.closed_signal = v.get("signal").and_then(|c| c.as_str()).map(str::to_string);
    let mut reg = cx.registry.lock().await;
    if let Some(handles) = crate::runs::own_handles(&mut reg, &cx.run_id, generation) {
        handles.stdin.take();
    }
    drop(reg);
    turn.exit_deadline
        .get_or_insert(tokio::time::Instant::now() + SIDECAR_EXIT_GRACE);
}

// ---- raw stream-json SDK message --------------------
async fn on_engine_message(
    cx: &DrainCtx,
    st: &mut DrainState,
    turn: &mut TurnState,
    v: &Value,
    kind: &str,
    l: &str,
) -> EngineMessageOutcome {
    // Partial-message deltas are UI-only: the complete
    // `assistant` message that follows carries the same
    // text, so persisting every delta would only bloat the
    // log. They never ride the remote transcript tap either:
    // a Controller that takes them gets them merged, from the
    // fast path (`remote_deltas`).
    let is_delta = is_partial_delta(v);
    if !is_delta {
        append_log(&cx.log_buf, &format!("{}\n", l)).await;
    }
    capture_session_id(&cx.session_id_arc, &cx.db_pool, &cx.run_id, v).await;
    // Track the active model from the init event so it
    // can be stamped onto the usage row at turn end.
    if v.get("type").and_then(|x| x.as_str()) == Some("system")
        && v.get("subtype").and_then(|x| x.as_str()) == Some("init")
    {
        on_system_init(cx, st, v).await;
    }
    if cx.engine != "codex"
        && v.get("type").and_then(|x| x.as_str()) == Some("rate_limit_event")
        && persist_plan_rate_limit_event(&cx.db_pool, &cx.plan_usage_key, v).await
    {
        let _ = cx.app.emit(
            "plan_usage_updated",
            serde_json::json!({ "run_id": cx.run_id }),
        );
        crate::commands::claude_accounts::request_balance_eval(&cx.app);
    }
    // Keep the live background-task count current: its
    // `tasks` array is the full set the CLI still has
    // running, so we gate the turn-end stdin close on it.
    if v.get("type").and_then(|x| x.as_str()) == Some("system")
        && v.get("subtype").and_then(|x| x.as_str()) == Some("background_tasks_changed")
    {
        on_background_tasks_changed(st, turn, v);
    }
    // Any wake-turn activity cancels a pending deferred
    // drain-close: the turn is live, so its own `result` will
    // close stdin once its tasks drain. Closing mid-turn here
    // is exactly what caused "AbortError: Stream closed".
    if is_wake_activity(v) {
        turn.drain_close_deadline = None;
    }
    if is_main_turn_activity(v) {
        turn.turn_active = true;
    }
    if st.project_writes.see(v, kind) {
        crate::commands::projects::emit_projects_changed(&cx.app);
    }
    let created = st.pr_creates.see(v);
    if !created.is_empty()
        && crate::my_prs::links::record_created(&cx.db_pool, &cx.run_id, &created).await
    {
        crate::my_prs::announce(&cx.app, &cx.db_pool).await;
    }
    // End the turn: closing stdin makes the sidecar's
    // input stream close, the query finish, and the
    // process exit so `run:done` can fire. Follow-ups
    // continue via resume_run.
    let mut budget_over = None;
    if v.get("type").and_then(|x| x.as_str()) == Some("result") {
        budget_over = on_result(cx, st, turn, v).await;
    }
    EngineMessageOutcome {
        tap_remote: !is_delta,
        budget_over,
    }
}

/// A `system.init` event: model, CLI version and init replay for this process.
async fn on_system_init(cx: &DrainCtx, st: &mut DrainState, v: &Value) {
    if let Some(m) = v.get("model").and_then(|x| x.as_str()) {
        st.last_model = Some(m.to_string());
    }
    st.cli_version = v
        .get("claude_code_version")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    st.replay_init = Some(replayed_init(v));
    st.results_in_process = 0;
    // A conductor's turn is live: a worker finishing now
    // defers its wake until this turn's `result`.
    if let Some(cst) = cx.app.try_state::<crate::conductor::ConductorState>() {
        cst.turn_started(&cx.run_id);
    }
    // Claude-shaped plan windows (Codex reports via `_devdy_usage`).
    if cx.engine != "codex"
        && persist_plan_init_rate_limits(&cx.db_pool, &cx.plan_usage_key, v).await
    {
        let _ = cx.app.emit(
            "plan_usage_updated",
            serde_json::json!({ "run_id": cx.run_id }),
        );
        crate::commands::claude_accounts::request_balance_eval(&cx.app);
    }
}

/// A `system.background_tasks_changed` event.
fn on_background_tasks_changed(st: &mut DrainState, turn: &mut TurnState, v: &Value) {
    if let Some(tasks) = v.get("tasks").and_then(|t| t.as_array()) {
        st.live_bg_tasks = count_blocking_bg_tasks(tasks);
    }
    // A `background_tasks_changed` that drains the last
    // task must EVENTUALLY close stdin (otherwise the
    // process never exits and the run is stuck "running"),
    // but it must NOT close it immediately: the CLI reacts
    // to a task finishing by WAKING the session in-process
    // for a fresh turn, and that drain event usually
    // arrives just BEFORE the wake turn starts. Closing on
    // it tears down the permission channel for the wake
    // turn, so every tool needing approval there fails with
    // "AbortError: Stream closed".
    //
    // So we DEFER: arm a short grace deadline instead of
    // closing. If a wake turn starts (any assistant/init/
    // stream activity) we disarm it below and let the wake
    // turn's own `result` close stdin via
    // `result_should_close_stdin`. If nothing comes (the
    // session is genuinely idle — the drain arrived after
    // the wake turn's result), the timer fires and closes.
    if drain_should_close_stdin(st.live_bg_tasks, st.user_turn_ended_once, turn.turn_active) {
        turn.drain_close_deadline = Some(tokio::time::Instant::now() + DRAIN_CLOSE_GRACE);
    } else {
        // Count went back up (a new task spawned) — cancel
        // any pending deferred close; the new work will
        // re-arm when it drains.
        turn.drain_close_deadline = None;
    }
}

/// A `result` event: records usage, ends the turn (warm when it can) and
/// returns the budget status when this turn tipped it over.
async fn on_result(
    cx: &DrainCtx,
    st: &mut DrainState,
    turn: &mut TurnState,
    v: &Value,
) -> Option<crate::commands::stats::BudgetStatus> {
    let usage_recorded = capture_usage(
        &cx.db_pool,
        &cx.run_id,
        &cx.project_id,
        &cx.project_name,
        &cx.engine,
        st.last_model.as_deref(),
        st.cli_version.as_deref(),
        st.results_in_process,
        v,
    )
    .await;
    st.results_in_process += 1;
    if usage_recorded {
        let _ = cx.app.emit(
            "budget_status_updated",
            serde_json::json!({ "run_id": cx.run_id }),
        );
    }
    // …but ONLY when this result truly ends the
    // session's work. Two cases must NOT close it,
    // or the permission channel dies mid-turn and
    // tools fail with "AbortError: Stream closed":
    //   1. a `result` the user never asked for (a
    //      resumed session's leftover background
    //      task) — see `result_ends_user_turn`;
    //   2. a `result` emitted while background tasks
    //      are still running — the CLI keeps the
    //      session alive and wakes it in-process
    //      when a task finishes.
    // The run stays "running" until the last task
    // drains; follow-ups then go to this same live
    // sidecar rather than a resume.
    turn.turn_active = false;
    if result_ends_user_turn(v) {
        st.user_turn_ended_once = true;
    }
    if result_should_close_stdin(v, st.live_bg_tasks, st.user_turn_ended_once) {
        // The turn is over. Rather than closing stdin
        // (the process then exits), keep the process
        // warm for a follow-up when it can be.
        let mut reg = cx.registry.lock().await;
        if let Some(handles) = crate::runs::own_handles(&mut reg, &cx.run_id, st.generation) {
            let warm_ok = can_keep_warm(
                cx.has_warm_key && usage_safe_warm(&cx.engine, st.cli_version.as_deref()),
                turn.unresolved_error,
                handles,
            );
            turn.warm_input = end_turn_input(handles, warm_ok, st.consumed_prompts);
            turn.warm_end = turn.warm_input.is_some();
        }
    } else if let Some(cst) = cx.app.try_state::<crate::conductor::ConductorState>() {
        // A conductor's turn ended but its sidecar stays
        // alive (e.g. a backgrounded Bash), so `run:done`
        // won't fire. Signal the turn end on the wake
        // channel so a wake a worker deferred meanwhile is
        // delivered to the live sidecar instead of lost.
        // (When stdin closes, `run:done` covers it.)
        if cst.session(&cx.run_id).is_some() {
            cst.notify_run_finished(cx.run_id.clone());
        }
    }
    // This turn's usage is now recorded. Re-check
    // the global budget; if it tipped over, tell
    // the UI to lock the composer so the next turn
    // (resume / follow-up) can't be started.
    let mut budget_over = None;
    if let Ok(status) =
        crate::commands::stats::budget_status_for(&cx.db_pool, &cx.engine, cx.account_id.as_deref())
            .await
    {
        if status.is_over {
            // Announced below, after the result.
            budget_over = Some(status);
        }
    }
    budget_over
}

// ---- non-JSON line (rare) ---------------------------
async fn on_non_json_line(cx: &DrainCtx, turn: &mut TurnState, l: &str) {
    append_log(&cx.log_buf, &format!("{}\n", l)).await;
    if let Some(bus) = &cx.remote_bus {
        bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
            run_id: cx.run_id.clone(),
            line: l.to_string(),
            is_stderr: false,
        });
    }
    turn.events
        .push_output(serde_json::json!({ "run_id": cx.run_id, "line": l, "is_stderr": false }));
}

/// One stderr line of the sidecar (raw, not a `_devdy_stderr` record).
async fn on_stderr_line(cx: &DrainCtx, turn: &mut TurnState, l: String) {
    let actions = turn.liveness.on_output(tokio::time::Instant::now());
    if !actions.is_empty() {
        turn.events.flush(&cx.app, &cx.run_id);
    }
    apply_liveness(actions, &cx.app, &cx.log_buf, &cx.remote_bus, &cx.run_id).await;
    append_log(&cx.log_buf, &format!("[stderr] {}\n", l)).await;
    if let Some(bus) = &cx.remote_bus {
        bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
            run_id: cx.run_id.clone(),
            line: l.clone(),
            is_stderr: true,
        });
    }
    // Batched rather than emitted (and the batch flushed) per
    // line: see `EventBatch` / `STDERR_LINES_PER_FLUSH`.
    turn.events.push_stderr(l);
    if turn.events.is_full() {
        turn.events.flush(&cx.app, &cx.run_id);
    }
}
