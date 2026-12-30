//! Resuming a run: account selection, Claude transcript mirroring and `resume_run` / `resume_run_body`.

use super::*;

pub(super) fn global_claude_transcript_path(
    project_path: &str,
    session_id: &str,
) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".claude")
            .join("projects")
            .join(crate::commands::sessions::encode_project_dir(project_path))
            .join(format!("{session_id}.jsonl")),
    )
}

pub(super) fn claude_transcript_path_for_account(
    config_dir: Option<&str>,
    project_path: &str,
    session_id: &str,
) -> Option<PathBuf> {
    match config_dir.map(str::trim).filter(|v| !v.is_empty()) {
        Some(dir) => Some(
            Path::new(dir)
                .join("projects")
                .join(crate::commands::sessions::encode_project_dir(project_path))
                .join(format!("{session_id}.jsonl")),
        ),
        None => global_claude_transcript_path(project_path, session_id),
    }
}

pub(super) async fn find_existing_claude_transcript(
    db: &Db,
    project_path: &str,
    session_id: &str,
    transcript_path: Option<&str>,
) -> Option<PathBuf> {
    if let Some(path) = transcript_path.map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(path);
    }

    for dir in crate::commands::sessions::claude_sessions_dirs(db, project_path).await {
        let candidate = dir.join(format!("{session_id}.jsonl"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Ensure a resumed Claude session is present in the target account profile.
/// Claude Code stores transcript history under the active `CLAUDE_CONFIG_DIR`;
/// copying the known transcript lets a finished run continue under another
/// account instead of failing because the new profile has never seen that
/// session id.
pub(super) async fn mirror_claude_transcript_for_account(
    db: &Db,
    project_path: &str,
    session_id: &str,
    transcript_path: Option<&str>,
    target_config_dir: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let Some(dest) =
        claude_transcript_path_for_account(target_config_dir, project_path, session_id)
    else {
        return Ok(None);
    };
    // The target profile may already hold an older copy (the run used this
    // account before and continued elsewhere since). The run's recorded
    // transcript is the live one, so refresh the copy when it is newer —
    // resuming the stale copy would silently drop the later turns.
    if dest.is_file() {
        if let Some(live) = transcript_path.map(PathBuf::from).filter(|p| p.is_file()) {
            if live != dest && is_newer_file(&live, &dest) {
                copy_transcript_off_thread(live, dest.clone(), "refresh").await?;
            }
        }
        return Ok(Some(dest));
    }

    let Some(src) =
        find_existing_claude_transcript(db, project_path, session_id, transcript_path).await
    else {
        return Ok(None);
    };
    if src == dest {
        return Ok(Some(dest));
    }
    copy_transcript_off_thread(src, dest.clone(), "copy").await?;
    Ok(Some(dest))
}

/// Copy a transcript (often tens of MB) on the blocking pool, creating the
/// destination's directory first. `verb` names the operation in the error.
pub(super) async fn copy_transcript_off_thread(
    src: PathBuf,
    dest: PathBuf,
    verb: &'static str,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(&src, &dest).map(|_| ()).map_err(|e| {
            format!(
                "Failed to {verb} Claude transcript from {} to {}: {e}",
                src.display(),
                dest.display()
            )
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `a` was modified strictly after `b` (false when either mtime is unreadable).
pub(super) fn is_newer_file(a: &Path, b: &Path) -> bool {
    let mtime = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    match (mtime(a), mtime(b)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Framing appended when a resume has to start a fresh session in an existing run.
pub(super) fn fresh_session_context_note(log_path: &str) -> String {
    format!(
        "This session continues earlier work whose conversation is not loaded (the engine was switched or the old transcript is gone). \
The previous turns are recorded as stream-json in {log_path} — read it if you need that context before continuing."
    )
}

/// The account columns `resume_run_with`'s `mark_running` sets: the Claude
/// account, or the Codex account and its thread origin (they are the same: a
/// Codex thread resumes on the account that holds it).
pub(super) fn resume_account_columns(engine: &str) -> &'static str {
    match engine {
        "claude" => ", claude_account_id = ?",
        "codex" => ", codex_account_id = ?, codex_account_origin = ?",
        _ => "",
    }
}

/// Bind the placeholders of [`resume_account_columns`].
pub(super) fn bind_account<'q>(
    q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>>,
    engine: &str,
    account_id: &'q Option<String>,
) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'q>> {
    match engine {
        "claude" => q.bind(account_id),
        "codex" => q.bind(account_id).bind(account_id),
        _ => q,
    }
}

/// The Codex account a resume of a thread runs on. `thread/resume` only finds
/// a thread in the rollout store of the `CODEX_HOME` it runs under (verified on
/// codex 0.177: another home answers "no rollout found for thread id"), and a
/// copied rollout would replay another account's encrypted reasoning, so a
/// thread always resumes on the account it was created under (`origin`), never
/// on whatever is default now:
/// - `origin` set → that account; if it was removed since, the thread went with
///   its home → `codex_account_missing`.
/// - `origin` unset → the global `~/.codex`, unless the rollout lives in a
///   managed account's store (a session imported from it) → that account.
pub(super) async fn resume_codex_account(
    db: &Db,
    origin: Option<&str>,
    session_id: Option<&str>,
) -> Result<Option<crate::commands::codex_accounts::CodexRuntimeAccount>, String> {
    use crate::commands::codex_accounts as accounts;
    if let Some(id) = origin.map(str::trim).filter(|s| !s.is_empty()) {
        return match accounts::resolve_runtime_account(db, Some(id)).await {
            Err(e) if accounts::account_error_code(&e).as_deref() == Some(accounts::ERR_NOT_FOUND) => {
                Err(accounts::account_error(
                    accounts::ERR_ACCOUNT_MISSING,
                    "This session ran on a Codex account that has been removed, so its conversation can't be \
                     resumed. Start a new session instead.",
                ))
            }
            other => other,
        };
    }
    // Refreshes the account stores the lookup below walks.
    crate::commands::codex_sessions::codex_sessions_roots(db).await;
    let imported_from = session_id
        .and_then(crate::commands::codex_sessions::codex_session_file)
        .and_then(|file| crate::commands::codex_sessions::codex_account_for_rollout(&file));
    match imported_from {
        Some(id) => accounts::resolve_runtime_account(db, Some(&id)).await,
        None => Ok(None),
    }
}

/// Resume a previously completed Claude run by spawning `claude --resume <session_id>`.
/// Only valid for runs where the engine is `claude` and a session id was captured
/// from the original run's `system.init` event.
#[tauri::command]
pub async fn resume_run(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    permission_mode_override: Option<String>,
    override_budget: Option<bool>,
) -> Result<(), String> {
    resume_run_with(
        app,
        db,
        registry,
        run_id,
        permission_mode_override,
        override_budget,
        true,
    )
    .await
}

/// [`resume_run`] with control over whether the resume counts as user activity.
/// The Conductor passes `stamp_activity = false` when it resumes a worker or
/// wakes itself, so agent-driven turns don't reorder History.
///
/// Every resume path (composer, Remote Control, a conductor's session_send or
/// wake, recovery) goes through here, so taking up an `interrupted` run tells
/// the recovery list it changed (`runs:interrupted_changed`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn resume_run_with(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    permission_mode_override: Option<String>,
    override_budget: Option<bool>,
    stamp_activity: bool,
) -> Result<(), String> {
    crate::runs::turn_timing::begin(&run_id, "resume");
    let prior = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT status, finished_at FROM runs WHERE id = ?",
    )
    .bind(&run_id)
    .fetch_optional(db.inner())
    .await
    .ok()
    .flatten();
    let interrupted_at = prior
        .filter(|(status, _)| status == crate::runs::recovery::INTERRUPTED)
        .map(|(_, at)| at);
    let was_interrupted = interrupted_at.is_some();
    let result = resume_run_body(
        app.clone(),
        db,
        registry,
        run_id.clone(),
        permission_mode_override,
        override_budget,
        Launch::Turn { stamp_activity },
    )
    .await
    .map(|_| ());
    if result.is_err() {
        crate::runs::turn_timing::abandon(&run_id);
    }
    if result.is_ok() && was_interrupted {
        // Its next message (recovery's, or the user's) carries what its
        // workers did meanwhile.
        crate::runs::recovery::note_resumed_from_interrupted(&run_id, interrupted_at.flatten());
        crate::runs::recovery::notify_changed(&app);
    }
    result
}

/// Start the process `run_id`'s next resume will use while the user is still
/// typing its follow-up, and park it warm: the engine boot and every MCP /
/// claude.ai connector handshake then overlap the typing, and the send's
/// resume borrows it (same [`WarmKey`](crate::runs::warm::WarmKey), so only
/// when nothing changed in between — otherwise it is released and the send
/// starts cold, as before).
///
/// `permission_mode_override` must be what the send will resume with (the
/// composer's mode); the model, account, MCP servers… are resolved exactly as
/// the resume resolves them. Best-effort and quiet: every reason not to
/// prewarm (live, launching, already warm, budget block, full pool, memory
/// pressure, no session to resume…) is an `Ok` skip code; only a failed
/// spawn is an error. The process runs no turn, and until it is borrowed its
/// broker registration serves MCP server credentials only (see
/// `BrokerRunCtx::mcp_only`). Its SessionStart hooks run now, not at the send.
#[tauri::command]
pub async fn prewarm_run(
    app: AppHandle,
    run_id: String,
    permission_mode_override: Option<String>,
) -> Result<String, String> {
    prewarm_run_inner(&app, &run_id, permission_mode_override)
        .await
        .map(str::to_string)
}

/// Core of [`prewarm_run`] (desktop composer and Remote Control).
pub(crate) async fn prewarm_run_inner(
    app: &AppHandle,
    run_id: &str,
    permission_mode_override: Option<String>,
) -> Result<&'static str, String> {
    let started = std::time::Instant::now();
    let launched = resume_run_body(
        app.clone(),
        app.state::<Db>(),
        app.state::<RunRegistry>(),
        run_id.to_string(),
        permission_mode_override,
        Some(false),
        Launch::Prewarm,
    )
    .await;
    let outcome = match &launched {
        Ok(Launched::Prewarmed) => "prewarmed",
        Ok(Launched::Skipped(why)) => why,
        Ok(Launched::Turn) => "turn",
        Err(_) => "error",
    };
    tracing::debug!(
        event = "prewarm_run",
        run_id,
        outcome,
        ms = started.elapsed().as_millis() as u64
    );
    launched.map(|_| outcome)
}

/// Let go of `run_id`'s prewarmed process if it never ran a turn (the draft
/// was cleared, or the user left the run). A process kept warm after a real
/// turn is left alone. Returns whether one was released.
#[tauri::command]
pub async fn release_prewarm(run_id: String) -> Result<bool, String> {
    Ok(crate::runs::warm::release_prewarmed(&run_id))
}

/// What [`resume_run_body`] launches the run's process for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Launch {
    /// A turn (the caller sends its prompt next). `stamp_activity`: see
    /// [`resume_run_with`].
    Turn { stamp_activity: bool },
    /// No turn: spawn the process the next resume would, and park it warm for
    /// that resume to borrow (see `runs::warm`, [`prewarm_run`]).
    Prewarm,
}

/// What [`resume_run_body`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Launched {
    /// The run is live for a turn.
    Turn,
    /// A process is parked for the next turn.
    Prewarmed,
    /// No prewarm, and why (a short code, for the debug log / the caller).
    Skipped(&'static str),
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn resume_run_body(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    permission_mode_override: Option<String>,
    override_budget: Option<bool>,
    launch_for: Launch,
) -> Result<Launched, String> {
    use sqlx::Row;

    let prewarm = launch_for == Launch::Prewarm;
    let stamp_activity = matches!(
        launch_for,
        Launch::Turn {
            stamp_activity: true
        }
    );
    // A resume waits for a prewarm of this run that is under way, then borrows
    // what it parked; a prewarm never waits (see `warm::GATES`). Held to the end.
    let _launch_gate = if prewarm {
        match crate::runs::warm::try_launch_gate(&run_id) {
            Some(g) => Some(g),
            None => return Ok(Launched::Skipped("launching")),
        }
    } else {
        crate::runs::warm::launch_gate(&run_id).await
    };
    // Never in a full pool or under memory pressure (a process this run
    // already has parked is judged once its config is known, below).
    if prewarm && !crate::runs::warm::is_warm(&run_id) {
        if let Err(why) = crate::runs::warm::prewarm_admits(
            crate::runs::warm::count(),
            crate::runs::mem_pressure::current(),
        ) {
            return Ok(Launched::Skipped(why));
        }
    }

    // Every resume path (desktop, Remote Control, a conductor's session_send):
    // a session working on a todo that moved to another project stops here.
    crate::conductor::tools::ensure_worker_in_todo_project(db.inner(), &run_id).await?;

    let row = sqlx::query(
        "SELECT r.engine, r.status, r.session_id, r.transcript_path, r.project_id, r.model_pin, p.path as project_path,
                COALESCE(r.worktree_path, p.path) as run_cwd, r.codex_account_origin
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let engine: String = row.get("engine");
    let status: String = row.get("status");
    let session_id: Option<String> = row.get("session_id");
    let transcript_path: Option<String> = row.get("transcript_path");
    let project_id: String = row.get("project_id");
    let model_pin: Option<String> = row.get("model_pin");
    let project_path: String = row.get("project_path");
    let run_cwd: String = row.get("run_cwd");
    let codex_origin: Option<String> = row.get("codex_account_origin");
    require_worktree(&project_path, &run_cwd)?;

    // A Codex thread resumes only on its own account (see `resume_codex_account`).
    let codex_account = if engine == "codex" {
        resume_codex_account(db.inner(), codex_origin.as_deref(), session_id.as_deref()).await?
    } else {
        None
    };
    if let Some(account) = &codex_account {
        crate::commands::codex_accounts::ensure_runtime_login(db.inner(), account).await?;
    }

    // Resume runs on the current default account (Settings / auto-balance),
    // whatever account the run used before; only with no managed account at all
    // does it stay on the global `~/.claude`. The transcript is mirrored into
    // that profile below, so switching profiles keeps the conversation.
    let claude_account = if engine == "claude" {
        crate::commands::claude_accounts::default_runtime_account(db.inner()).await?
    } else {
        None
    };

    // Same budget guardrail as start_run — resuming a finished run starts a new
    // turn and consumes tokens, so it must be gated too. Checked against the
    // account the resume will actually run under. A prewarm never overrides
    // it: a run the user would first have to confirm the budget for is not
    // prewarmed at all.
    let budget = crate::commands::stats::enforce_budget(
        db.inner(),
        &engine,
        claude_account
            .as_ref()
            .map(|a| a.id.as_str())
            .or(codex_account.as_ref().map(|a| a.id.as_str())),
        override_budget.unwrap_or(false) && !prewarm,
    )
    .await;
    match budget {
        Err(_) if prewarm => return Ok(Launched::Skipped("budget")),
        other => other?,
    }
    crate::runs::turn_timing::phase(&run_id, "budget_checked");

    if engine != "claude" && engine != "codex" {
        return Err("Only Claude and Codex runs can be resumed".to_string());
    }
    if status == "running" {
        if prewarm {
            return Ok(Launched::Skipped("running"));
        }
        return Err("Run is already active".to_string());
    }
    let Some(session_id) = session_id else {
        if prewarm {
            return Ok(Launched::Skipped("no_session"));
        }
        return Err("This run has no captured session id — cannot resume".to_string());
    };

    // Refuse if the run is live or another launch of it is under way, before any
    // per-run resource keyed by its id is set up (see `start_run_inner`).
    let Some(claim) = crate::runs::claim_run(registry.inner(), &run_id).await else {
        if prewarm {
            return Ok(Launched::Skipped("launching"));
        }
        return Err(format!(
            "{RUN_ALREADY_ACTIVE} (another launch of it is under way)"
        ));
    };

    // A resumed top-level run is (or becomes) a conductor: re-inject its
    // `conductor` MCP server + framing on BOTH engines — neither the Claude SDK
    // nor Codex keeps an appended system prompt across a resume. Workers get None.
    let cst = app.try_state::<crate::conductor::ConductorState>();
    let crate::conductor::commands::ResumeFraming {
        launch: conductor_launch,
        mut framing,
        seeded: framing_seeded,
    } = crate::conductor::commands::resume_framing(
        db.inner(),
        cst.as_ref().map(|c| c.inner()),
        &run_id,
    )
    .await?;

    // Load engine settings (path, extra_args, default permission mode).
    let settings_rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(db.inner())
        .await
        .map_err(|e| e.to_string())?;

    let mut sidecar_path = String::new();
    let mut codex_sidecar_path = String::new();
    let mut claude_model = String::new();
    let mut codex_model = String::new();
    let mut default_permission_mode = "default".to_string();
    for row in &settings_rows {
        let key: String = row.get("key");
        let value: String = row.get("value");
        match key.as_str() {
            "sidecar_path" => sidecar_path = value,
            "codex_sidecar_path" => codex_sidecar_path = value,
            "claude_model" => claude_model = value,
            "codex_model" => codex_model = value,
            "default_permission_mode" => default_permission_mode = value,
            _ => {}
        }
    }

    let engine_default_model = if engine == "codex" {
        codex_model
    } else {
        claude_model
    };
    let model = resolve_model_for_engine(&engine, model_pin, engine_default_model);

    let permission_mode = permission_mode_override
        .filter(|v| is_valid_permission_mode(v))
        .unwrap_or_else(|| {
            if is_valid_permission_mode(&default_permission_mode) {
                default_permission_mode
            } else {
                "default".to_string()
            }
        });

    let runs_dir = Path::new(&project_path).join(".devdy").join("runs");
    fs::create_dir_all(&runs_dir).map_err(|e| e.to_string())?;
    let log_path = runs_dir.join(format!("{}.log", run_id));

    // The CLI transcript behind `session_id` can be gone (e.g. the Stats screen's
    // storage cleanup wiped ~/.claude/projects or ~/.codex/sessions). Resuming a
    // missing session hard-fails in the CLI ("No conversation found"), so start a
    // fresh session in the same run instead; the earlier context is lost.
    let (transcript_available, mirrored_transcript) = if engine == "codex" {
        // Only the store of the account the thread resumes on counts.
        let roots: Vec<PathBuf> = crate::commands::codex_sessions::sessions_root_of(
            codex_account.as_ref().map(|a| a.codex_home.as_path()),
        )
        .into_iter()
        .collect();
        (
            crate::commands::codex_sessions::codex_session_file_in(&roots, &session_id).is_some(),
            None,
        )
    } else {
        let mirrored = mirror_claude_transcript_for_account(
            db.inner(),
            &run_cwd,
            &session_id,
            transcript_path.as_deref(),
            claude_account.as_ref().map(|a| a.config_dir.as_str()),
        )
        .await?;
        (mirrored.is_some(), mirrored)
    };
    crate::runs::turn_timing::phase(&run_id, "transcript_ready");
    // A prewarmed process resumes the session it is parked for: a fresh one
    // (no transcript) is started by the turn itself, as before.
    if prewarm && !transcript_available {
        return Ok(Launched::Skipped("fresh_session"));
    }
    // A fresh session (engine switched, or the transcript was cleaned up) starts
    // without the earlier turns; point it at this run's log so it can catch up —
    // the same "read the previous conversation" idea as the composer's handoff.
    if !transcript_available && log_path.is_file() {
        let note = fresh_session_context_note(&log_path.to_string_lossy());
        framing = Some(match framing {
            Some(f) => format!("{f}\n\n{note}"),
            None => note,
        });
    }
    // The resumed CLI appends to the copy inside the resolved profile; point the
    // run at it so transcript readers follow the live file, not the old one.
    // (Left to the turn's own resume when prewarming: nothing writes it before.)
    if let Some(path) = mirrored_transcript
        .as_ref()
        .filter(|_| !prewarm)
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|p| transcript_path.as_deref() != Some(p.as_str()))
    {
        let _ = sqlx::query(
            "UPDATE runs SET transcript_path = ?, transcript_synced_size = NULL WHERE id = ?",
        )
        .bind(&path)
        .bind(&run_id)
        .execute(db.inner())
        .await;
    }

    // Mark running; finished_at cleared so the UI reflects the active state.
    // Resuming is the clearest signal of "I'm working on this one again", so it
    // also stamps last_activity_at and floats the session to the top of History.
    // A fresh fallback session also drops the stale transcript pointer.
    // An agent-driven resume (stamp_activity = false) instead pins
    // last_activity_at to the run's current sort key — the old row values, since
    // SQLite evaluates SET expressions against them — so overwriting started_at /
    // finished_at here can't move it either.
    let started_at = chrono::Utc::now().to_rfc3339();
    let activity = if stamp_activity {
        "?"
    } else {
        "COALESCE(last_activity_at, finished_at, started_at, created_at, ?)"
    };
    // Run by `register_spawned` once the sidecar is spawned, as a compare-and-set
    // (a last guard; the launch claim already keeps resumes from racing).
    // A resume also records the account it runs on (display / stats).
    let account = resume_account_columns(&engine);
    let mark_running = if transcript_available {
        format!(
            "UPDATE runs SET status = 'running', model = ?{account}, started_at = ?, finished_at = NULL, last_activity_at = {activity} \
             WHERE id = ? AND status != 'running'"
        )
    } else {
        format!(
            "UPDATE runs SET status = 'running', model = ?{account}, started_at = ?, finished_at = NULL, last_activity_at = {activity}, \
             transcript_path = NULL, transcript_synced_size = NULL, framing_seeded = 0 WHERE id = ? AND status != 'running'"
        )
    };
    let account_id = if engine == "codex" {
        codex_account.as_ref().map(|a| a.id.clone())
    } else {
        claude_account.as_ref().map(|a| a.id.clone())
    };

    // Managed node + engine. Resolved before the warm check: a warm process
    // runs on the version it was spawned with, and the warm key (node / engine
    // paths name the version) only matches while that is still the pinned one.
    let launch = if engine == "codex" {
        resolve_sidecar(&app, Engine::Codex, &codex_sidecar_path)?
    } else {
        resolve_sidecar(&app, Engine::Claude, &sidecar_path)?
    };
    let node_bin = launch.node_bin();
    let engine_path = launch.engine.bin.to_string_lossy().into_owned();

    // The process config, resolved once for both the warm check and the spawn.
    // Re-inject the project's MCP servers on resume: a resumed run spawns a
    // FRESH sidecar/query whose first prompt arrives via send_user_message
    // WITHOUT options, so (unlike start_run) MCP would otherwise be lost. A
    // resumed conductor keeps its `session_*` control tools: its session
    // (restored on startup for pre-restart sessions) is still registered.
    let is_conductor = conductor_launch.is_some();
    let (run_mcp, _skipped) = assemble_run_mcp(
        &app,
        db.inner(),
        &engine,
        &node_bin,
        &project_id,
        &run_cwd,
        &run_id,
        is_conductor,
    )
    .await?;
    let (usage_capture_mode, strict_mcp) = if engine == "claude" {
        (
            claude_usage_capture_mode(db.inner(), claude_account.as_ref().map(|a| a.id.as_str()))
                .await,
            crate::commands::mcp::strict_mcp_config_enabled(db.inner()).await,
        )
    } else {
        ("", false)
    };
    let connectors =
        crate::commands::claude_connectors::run_connectors(db.inner(), &project_id, strict_mcp)
            .await;
    // Notices and refreshes belong to the turn (its own resume does them).
    if connectors.is_none() && !prewarm {
        crate::commands::claude_connectors::on_run_without(&app, db.inner(), &run_id).await;
    }
    if strict_mcp && !prewarm {
        crate::commands::claude_connectors::refresh_if_stale(&app, db.inner());
    }
    crate::runs::turn_timing::phase(&run_id, "mcp_resolved");
    let account_context =
        crate::runs::broker::token::build_account_context(db.inner(), &project_id, Some(&run_id))
            .await;
    let warm_key = warm_key_for(
        &app,
        db.inner(),
        &WarmInputs {
            engine: &engine,
            model: model.as_deref(),
            permission_mode: &permission_mode,
            claude_account: claude_account.as_ref(),
            codex_account: codex_account.as_ref(),
            run_cwd: &run_cwd,
            node_bin: &node_bin,
            sidecar_script: &launch.script,
            engine_path: &engine_path,
            mcp: &run_mcp,
            framing: framing.as_deref(),
            account_context: account_context.as_deref(),
            conductor: is_conductor,
            conductor_tools_allowed: engine == "claude"
                && is_conductor
                && permission_mode != "bypassPermissions",
            strict_mcp,
            connectors: connectors.as_deref(),
            usage_capture_mode,
        },
        &run_id,
        &project_id,
    )
    .await;
    crate::runs::turn_timing::phase(&run_id, "warm_key_ready");
    if prewarm {
        let Some(key) = warm_key.as_ref() else {
            // It could never be borrowed.
            return Ok(Launched::Skipped("no_warm_key"));
        };
        // The run already has a process the send can borrow: nothing to do.
        // One it couldn't (its config changed since) is replaced now rather
        // than released at the send.
        if crate::runs::warm::keep_if_reusable(&run_id, key, Some(&session_id)).await {
            return Ok(Launched::Skipped("already_warm"));
        }
    }

    // The run's previous turn may have left its process warm (see `runs::warm`):
    // with the very same config and session, the follow-up runs on it instead of
    // a cold start. Anything else releases it first.
    if let (true, Some(key), false) = (transcript_available, warm_key.as_ref(), prewarm) {
        if let Some(lent) = crate::runs::warm::borrow(&run_id, key, Some(&session_id)).await {
            crate::runs::turn_timing::path(
                &run_id,
                if lent.prewarmed { "prewarmed" } else { "warm" },
            );
            let generation = crate::runs::next_generation();
            let mut handles = lent.handles;
            handles.generation = generation;
            if lent.prewarmed {
                // Its first turn: the log notes the resume boundary as a cold
                // resume's does.
                handles.log_buf.lock().await.push_str(&format!(
                    "[stderr] --- resumed session {} at {} ---\n",
                    session_id, started_at
                ));
            }
            // Registered with the credential broker only while it runs a turn
            // (see `warm::borrow`). Without the broker this turn can't be
            // served: let the process go (killed with its group) and fail as a
            // cold start would.
            let Some(runs) = app.try_state::<BrokerRuns>().map(|r| r.inner().clone()) else {
                if let Some(pgid) = handles.pgid {
                    kill_process_group(pgid);
                }
                let _ = handles.child.start_kill();
                let _ = lent.go.send(None);
                return Err("credential broker not initialized".to_string());
            };
            let ctx = BrokerRunCtx {
                cwd: Some(run_cwd.clone()),
                project_id: Some(project_id.clone()),
                mcp_only: false,
                reg_id: 0,
            };
            match &mut handles.broker_run {
                // A prewarmed process's MCP-only registration becomes the
                // turn's full one in place (it is never missing in between).
                Some(guard) => guard.set_ctx(ctx),
                None => {
                    handles.broker_run = Some(BrokerRunGuard::register(runs, run_id.clone(), ctx));
                }
            }
            let mark = async {
                bind_account(
                    sqlx::query(&mark_running).bind(&model),
                    &engine,
                    &account_id,
                )
                .bind(&started_at)
                .bind(&started_at)
                .bind(&run_id)
                .execute(db.inner())
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| {
                    (r.rows_affected() > 0)
                        .then_some(())
                        .ok_or_else(|| "Run is already active".to_string())
                })
            };
            let registered =
                register_spawned(db.inner(), registry.inner(), claim, &run_id, handles, mark).await;
            // Its drain starts the new turn, or (not registered: the process
            // was killed) just sees it out.
            let _ = lent
                .go
                .send(matches!(registered, Ok(true)).then_some(generation));
            if stamp_activity {
                crate::remote::live_lists::emit_runs_changed(&app);
            }
            return registered.map(|_| Launched::Turn);
        }
    }
    if !prewarm {
        crate::runs::warm::release(&run_id);
        crate::runs::turn_timing::path(&run_id, "cold");
    }

    let mut cmd = launch.command();
    cmd.current_dir(&run_cwd);
    if transcript_available {
        // The sidecar resumes this session/thread on its first prompt.
        cmd.env("DEVDY_RESUME_SESSION", &session_id);
    }
    apply_mcp_tool_timeout(&mut cmd);
    // Wire the broker + shims for both Claude and Codex resumes so resumed
    // sessions get the same per-project credential treatment as fresh runs.
    let (mut broker, ssh_access) =
        wire_broker(&app, db.inner(), &mut cmd, &run_id, &project_id, &run_cwd).await?;
    // A prewarmed process is wired exactly like the turn's (same env), but
    // registered MCP-only before it exists: its MCP servers (launcher-wrapped
    // stdio env, headers helpers, the conductor's bearer) get their
    // credentials so they connect while the user types, and every other
    // broker request (gh, git, aws, az, terraform…) is denied until the
    // resume that borrows it makes the registration full for its turn. It
    // lives in the parked handles, so releasing the process removes it. One
    // with transparent SSH could never be parked (see `can_keep_warm`).
    if prewarm {
        if ssh_access.is_some() {
            return Ok(Launched::Skipped("ssh_access"));
        }
        broker.set_ctx(BrokerRunCtx {
            cwd: Some(run_cwd.clone()),
            project_id: Some(project_id.clone()),
            mcp_only: true,
            reg_id: 0,
        });
    }
    let broker_run: Option<BrokerRunGuard> = Some(broker);
    if engine == "codex" {
        cmd.env("DEVDY_PERMISSION_MODE", &permission_mode);
        if let Some(m) = &model {
            cmd.env("DEVDY_CODEX_MODEL", m);
        }
        // The thread's own account home (no-op for the global `~/.codex`).
        apply_codex_home(
            &mut cmd,
            codex_account.as_ref().map(|a| a.codex_home.as_path()),
        );
        // MCP servers re-injected on resume (resolved above).
        if !run_mcp.is_null() {
            cmd.env("DEVDY_CODEX_MCP", run_mcp.to_string());
        }
        // Codex ignores developerInstructions on thread/resume (verified against a
        // real Codex), so a thread never started with this framing (e.g. a legacy
        // plain session) is seeded ONCE by prepending it to the next turn's prompt.
        // The sidecar reports `_devdy_framing_seeded`, which sets
        // runs.framing_seeded so later resumes don't repeat it.
        if !transcript_available {
            // Fresh thread: the framing goes in as developer instructions, as on start.
            if let Some(framing) = &framing {
                cmd.env("DEVDY_CODEX_DEVELOPER_INSTRUCTIONS", framing);
            }
        } else if let Some(seed) =
            crate::conductor::codex_resume_seed(framing.as_deref(), framing_seeded)
        {
            cmd.env("DEVDY_CODEX_SEED_FRAMING", seed);
        }
    } else {
        cmd.env(
            "DEVDY_PERMISSION_MODE",
            sdk_permission_mode(&permission_mode),
        );
        cmd.env("DEVDY_USAGE_CAPTURE_MODE", usage_capture_mode);
        cmd.env("DEVDY_USAGE_POLL_MS", "60000");
        cmd.env("DEVDY_PARTIAL_MESSAGES", "1");
        if strict_mcp {
            cmd.env("DEVDY_STRICT_MCP", "1");
        }
        crate::commands::claude_connectors::apply_connectors_env(&mut cmd, connectors.as_deref());
        if let Some(m) = &model {
            cmd.env("DEVDY_MODEL", m);
        }
        // Re-inject MCP on resume (resolved above). The sidecar reads
        // DEVDY_MCP_SERVERS as a fallback when the first prompt carries no options.
        if !run_mcp.is_null() {
            cmd.env("DEVDY_MCP_SERVERS", run_mcp.to_string());
        }
        // Sidecar fallbacks for a resumed first prompt that carries no options:
        // the Claude SDK does not persist an appended system prompt, so the
        // framing (session framing and/or a worker's instruction) is re-sent on
        // every resume.
        if let Some(framing) = &framing {
            cmd.env("DEVDY_APPEND_SYSTEM_PROMPT", framing);
        }
        if conductor_launch.is_some()
            && sdk_permission_mode(&permission_mode) != "bypassPermissions"
        {
            cmd.env(
                "DEVDY_ALLOWED_TOOLS",
                serde_json::json!([crate::conductor::CONDUCTOR_TOOLS_ALLOW]).to_string(),
            );
        }
        // Run on the default account's profile (clears inherited auth env
        // overrides). No-op with no managed account → keeps the global profile.
        apply_claude_config_dir(
            &mut cmd,
            claude_account.as_ref().map(|a| a.config_dir.as_str()),
        );
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    detach_sidecar_process_group(&mut cmd);
    cmd.kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn sidecar ({}): {}", node_bin, e))?;
    crate::runs::turn_timing::phase(&run_id, "spawned");

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    // The first prompt of a resume arrives later via send_user_message (through
    // the writer); nothing writes the pipe here.
    let stdin_handle = child.stdin.take();

    let session_id_state = Arc::new(TokioMutex::new(Some(session_id.clone())));
    let log_buf = Arc::new(TokioMutex::new(String::new()));

    if prewarm {
        let Some(key) = warm_key else {
            unreachable!("checked above");
        };
        let generation = crate::runs::next_generation();
        let (ctl, ctl_rx) = crate::runs::control_channel();
        let input = stdin_handle.map(|w| {
            SidecarInput::spawn(
                w,
                input_stall_hook(&app, &run_id, registry.inner(), &log_path),
            )
        });
        // Bring the session up now, without a prompt (the Claude sidecar starts
        // its query on an empty input; the Codex one brings its thread up at
        // spawn anyway and ignores the line).
        if let Some(Err(e)) = input
            .as_ref()
            .map(|i| i.queue(format!("{}\n", serde_json::json!({ "type": "prewarm" }))))
        {
            abort_spawned(&mut child);
            return Err(e);
        }
        // Cancelled (or deleted) while it was being set up: no process for it.
        if claim.cancelled() {
            abort_spawned(&mut child);
            return Ok(Launched::Skipped("cancelled"));
        }
        // Parked before the gate opens: a resume waiting on it finds it. Never
        // into a pool that filled up since the prewarm was admitted (it would
        // evict another run's warm process): then it is let go at once.
        let (warm_tx, warm_rx) = tokio::sync::mpsc::unbounded_channel();
        let Some(token) = crate::runs::warm::park_prewarmed(
            &run_id,
            crate::runs::warm::ParkInfo {
                key: key.clone(),
                session_id: Some(session_id.clone()),
                pgid: child.id(),
                ctl: warm_tx,
                leases: launch.leases(),
                prewarmed: true,
            },
        ) else {
            abort_spawned(&mut child);
            return Ok(Launched::Skipped("pool_full"));
        };
        let handles = RunHandles {
            generation,
            proc: crate::procs::track(
                crate::procs::ProcSpec::new(crate::procs::ProcKind::Run, "Session")
                    .run(&run_id, &project_id),
                child.id(),
            ),
            pgid: child.id(),
            child,
            stdin: input,
            session_id: session_id_state.clone(),
            log_buf: log_buf.clone(),
            broker_run,
            ssh_access: None,
            ctl: Some(ctl),
        };
        crate::runs::warm::set_spawn_key(generation, key);
        crate::runs::warm::set_spawn_leases(generation, launch.leases());
        tokio::spawn(crate::runs::sidecar::drain_prewarmed(
            app,
            run_id.clone(),
            run_cwd,
            stdout,
            stderr,
            db.inner().clone(),
            registry.inner().clone(),
            session_id_state,
            log_buf,
            log_path,
            generation,
            ctl_rx,
            crate::runs::sidecar::Prewarmed {
                handles,
                token,
                ctl_rx: warm_rx,
                account_id: account_id.clone(),
            },
        ));
        drop(claim);
        tracing::debug!(event = "warm_sidecar_prewarmed", run_id);
        return Ok(Launched::Prewarmed);
    }

    // Seed the buffer with a resume marker so the persisted log notes the resume
    // boundary between the original conversation and the new turns. The actual
    // follow-up text arrives via send_user_message, which kicks off the turn.
    {
        let mut buf = log_buf.lock().await;
        if transcript_available {
            buf.push_str(&format!(
                "[stderr] --- resumed session {} at {} ---\n",
                session_id, started_at
            ));
        } else {
            buf.push_str(&format!(
                "[stderr] --- transcript for session {} no longer exists; started a new session at {} (earlier context is not available to the agent) ---\n",
                session_id, started_at
            ));
        }
    }

    let generation = crate::runs::next_generation();
    let (ctl, ctl_rx) = crate::runs::control_channel();
    let mark = async {
        bind_account(
            sqlx::query(&mark_running).bind(&model),
            &engine,
            &account_id,
        )
        .bind(&started_at)
        .bind(&started_at)
        .bind(&run_id)
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| {
            (r.rows_affected() > 0)
                .then_some(())
                .ok_or_else(|| "Run is already active".to_string())
        })
    };
    let registered = register_spawned(
        db.inner(),
        registry.inner(),
        claim,
        &run_id,
        RunHandles {
            generation,
            proc: crate::procs::track(
                crate::procs::ProcSpec::new(crate::procs::ProcKind::Run, "Session")
                    .run(&run_id, &project_id),
                child.id(),
            ),
            pgid: child.id(),
            child,
            stdin: stdin_handle.map(|w| {
                SidecarInput::spawn(
                    w,
                    input_stall_hook(&app, &run_id, registry.inner(), &log_path),
                )
            }),
            session_id: session_id_state.clone(),
            log_buf: log_buf.clone(),
            broker_run,
            ssh_access,
            ctl: Some(ctl),
        },
        mark,
    )
    .await?;
    crate::runs::turn_timing::phase(&run_id, "registered");
    if stamp_activity {
        crate::remote::live_lists::emit_runs_changed(&app);
    }
    if !registered {
        return Ok(Launched::Turn);
    }

    let db_pool = db.inner().clone();
    let registry_arc = registry.inner().clone();

    if let Some(key) = warm_key {
        crate::runs::warm::set_spawn_key(generation, key);
    }
    crate::runs::warm::set_spawn_leases(generation, launch.leases());
    tokio::spawn(drain_sidecar(
        app,
        run_id.clone(),
        run_cwd,
        stdout,
        stderr,
        db_pool,
        registry_arc,
        session_id_state,
        log_buf,
        log_path,
        true,
        generation,
        ctl_rx,
    ));

    Ok(Launched::Turn)
}

#[cfg(test)]
mod claude_account_resume_tests {
    use super::*;

    async fn db_with_accounts(default_dir: &str) -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE projects (id TEXT PRIMARY KEY, claude_account_id TEXT)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE claude_accounts (id TEXT PRIMARY KEY, label TEXT, config_dir TEXT, is_default INTEGER, created_at TEXT)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO projects (id, claude_account_id) VALUES ('p1', NULL)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO claude_accounts VALUES ('acc-default', 'Claude 1', ?, 1, '2026-01-01')",
        )
        .bind(default_dir)
        .execute(&db)
        .await
        .unwrap();
        db
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("devdy-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[tokio::test]
    async fn every_run_resolves_to_the_default_account() {
        let dir = temp_dir("claude-default");
        let db = db_with_accounts(dir.to_str().unwrap()).await;
        // A project / run that still carries an old account id is ignored: the
        // runtime account is always the current default (Settings / auto-balance).
        sqlx::query(
            "INSERT INTO claude_accounts VALUES ('acc-old', 'Claude 2', ?, 0, '2025-01-01')",
        )
        .bind(dir.to_str().unwrap())
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("UPDATE projects SET claude_account_id = 'acc-old'")
            .execute(&db)
            .await
            .unwrap();
        let acct = crate::commands::claude_accounts::default_runtime_account(&db)
            .await
            .unwrap();
        assert_eq!(acct.map(|a| a.id).as_deref(), Some("acc-default"));

        // Auto-balance moves the default: the next spawn follows it.
        crate::commands::claude_accounts::set_default_claude_account_inner(&db, "acc-old")
            .await
            .unwrap();
        let acct = crate::commands::claude_accounts::default_runtime_account(&db)
            .await
            .unwrap();
        assert_eq!(acct.map(|a| a.id).as_deref(), Some("acc-old"));

        // No managed account at all → the global ~/.claude.
        sqlx::query("DELETE FROM claude_accounts")
            .execute(&db)
            .await
            .unwrap();
        let acct = crate::commands::claude_accounts::default_runtime_account(&db)
            .await
            .unwrap();
        assert!(acct.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn mirror_refreshes_a_stale_copy_from_the_live_transcript() {
        let dir = temp_dir("claude-mirror");
        let db = db_with_accounts(dir.to_str().unwrap()).await;
        let project_path = "/tmp/devdy-mirror-project";
        let dest = claude_transcript_path_for_account(dir.to_str(), project_path, "s1").unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, "old\n").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let live = dir.join("live.jsonl");
        fs::write(&live, "old\nnew turn\n").unwrap();

        let got = mirror_claude_transcript_for_account(
            &db,
            project_path,
            "s1",
            live.to_str(),
            dir.to_str(),
        )
        .await
        .unwrap();
        assert_eq!(got.as_deref(), Some(dest.as_path()));
        assert_eq!(fs::read_to_string(&dest).unwrap(), "old\nnew turn\n");

        // A copy newer than the recorded transcript is never overwritten.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&dest, "old\nnew turn\nnewest\n").unwrap();
        mirror_claude_transcript_for_account(&db, project_path, "s1", live.to_str(), dir.to_str())
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(&dest).unwrap(),
            "old\nnew turn\nnewest\n"
        );
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod codex_account_resume_tests {
    use super::*;
    use crate::commands::codex_accounts as accounts;

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p', 'proj', '/tmp/p', '2026-01-01')")
            .execute(&db)
            .await
            .unwrap();
        db
    }

    async fn add_account(db: &Db, id: &str, home: &Path, is_default: bool) {
        sqlx::query(
            "INSERT INTO codex_accounts (id, label, codex_home, is_default, created_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(format!("Codex {id}"))
        .bind(home.to_string_lossy().into_owned())
        .bind(is_default as i64)
        .bind(format!("2026-01-0{}", if is_default { 1 } else { 2 }))
        .execute(db)
        .await
        .unwrap();
    }

    fn temp_root(tag: &str) -> PathBuf {
        // Account homes live in a `codex-accounts` dir (the managed-home check).
        let root = std::env::temp_dir()
            .join(format!("devdy_cx_resume_{tag}_{}", uuid::Uuid::new_v4()))
            .join("codex-accounts");
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// A thread resumes on the account it was created under — not on the
    /// current default — and a removed account is a clear error, not a
    /// silent switch. A legacy thread (no origin) stays on `~/.codex` unless
    /// its rollout lives in a managed account's store.
    #[tokio::test]
    async fn resume_stays_on_the_threads_own_account() {
        let db = db().await;
        let root = temp_root("own");
        let (home_a, home_b) = (root.join("acc-a"), root.join("acc-b"));
        add_account(&db, "acc-a", &home_a, false).await;
        add_account(&db, "acc-b", &home_b, true).await;

        // Origin A while B is default → A's home.
        let acct = resume_codex_account(&db, Some("acc-a"), Some("t1"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(acct.id, "acc-a");
        assert_eq!(acct.codex_home, home_a);

        // No origin, rollout nowhere managed → the global ~/.codex (None).
        let none = resume_codex_account(&db, None, Some("00000000-0000-4000-8000-00000000dead"))
            .await
            .unwrap();
        assert!(none.is_none());

        // No origin, but the rollout sits in B's store (imported) → B.
        let thread = "11111111-2222-4333-8444-555555555555";
        let day = home_b.join("sessions").join("2026").join("12").join("14");
        fs::create_dir_all(&day).unwrap();
        fs::write(
            day.join(format!("rollout-2026-12-14T10-00-00-{thread}.jsonl")),
            "{}\n",
        )
        .unwrap();
        let imported = resume_codex_account(&db, None, Some(thread))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(imported.id, "acc-b");
        // …and only B's store counts as the thread's transcript for that resume.
        let roots: Vec<PathBuf> = crate::commands::codex_sessions::sessions_root_of(Some(&home_b))
            .into_iter()
            .collect();
        assert!(crate::commands::codex_sessions::codex_session_file_in(&roots, thread).is_some());
        let roots_a: Vec<PathBuf> =
            crate::commands::codex_sessions::sessions_root_of(Some(&home_a))
                .into_iter()
                .collect();
        assert!(crate::commands::codex_sessions::codex_session_file_in(&roots_a, thread).is_none());

        // Origin A removed (runs.codex_account_id is SET NULL; the origin stays).
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, engine, status, session_id, codex_account_id, codex_account_origin, created_at) \
             VALUES ('r', 'p', 'session', 'codex', 'completed', 't1', 'acc-a', 'acc-a', '2026-01-01')",
        )
        .execute(&db)
        .await
        .unwrap();
        accounts::delete_codex_account_inner(&db, "acc-a")
            .await
            .unwrap();
        let (id, origin): (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT codex_account_id, codex_account_origin FROM runs WHERE id = 'r'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!((id, origin.as_deref()), (None, Some("acc-a")));
        let err = resume_codex_account(&db, origin.as_deref(), Some("t1"))
            .await
            .unwrap_err();
        assert_eq!(
            accounts::account_error_code(&err).as_deref(),
            Some(accounts::ERR_ACCOUNT_MISSING)
        );
        // Structured like an engine error, so the Conductor/Remote key on `code`.
        assert_eq!(
            crate::runs::sidecar::parse_engine_error(&err).unwrap()["code"],
            accounts::ERR_ACCOUNT_MISSING
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// The account a turn is gated on: a live run's own, a resume's thread
    /// origin, a fresh start's current default.
    #[tokio::test]
    async fn turn_account_follows_the_spawn_rules() {
        let db = db().await;
        let root = temp_root("turn");
        add_account(&db, "acc-a", &root.join("acc-a"), false).await;
        add_account(&db, "acc-b", &root.join("acc-b"), true).await;
        for q in [
            "INSERT INTO runs (id, project_id, type, engine, status, session_id, codex_account_id, codex_account_origin, created_at) \
             VALUES ('live', 'p', 'session', 'codex', 'running', 't', 'acc-a', 'acc-a', '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, status, session_id, codex_account_id, codex_account_origin, created_at) \
             VALUES ('done', 'p', 'session', 'codex', 'completed', 't2', 'acc-a', 'acc-a', '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, status, session_id, codex_account_id, codex_account_origin, created_at) \
             VALUES ('legacy', 'p', 'session', 'codex', 'completed', 't3', NULL, NULL, '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, status, created_at) \
             VALUES ('fresh', 'p', 'session', 'codex', 'fetched', '2026-01-01')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        let turn = |id: &'static str| {
            let db = db.clone();
            async move { crate::commands::stats::turn_account_id(&db, "codex", Some(id)).await }
        };
        assert_eq!(turn("live").await.as_deref(), Some("acc-a"));
        assert_eq!(turn("done").await.as_deref(), Some("acc-a"));
        assert_eq!(turn("legacy").await, None);
        assert_eq!(turn("fresh").await.as_deref(), Some("acc-b"));
        assert_eq!(
            crate::commands::stats::turn_account_id(&db, "codex", None)
                .await
                .as_deref(),
            Some("acc-b")
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// No `auth.json` in the account home: refused before any spawn with the
    /// structured `codex_not_logged_in`, and the account is flagged.
    #[tokio::test]
    async fn a_managed_account_without_login_fails_fast() {
        let db = db().await;
        let root = temp_root("login");
        let home = root.join("acc-a");
        add_account(&db, "acc-a", &home, true).await;
        let acct = accounts::default_runtime_account(&db)
            .await
            .unwrap()
            .unwrap();
        let err = accounts::ensure_runtime_login(&db, &acct)
            .await
            .unwrap_err();
        assert_eq!(
            accounts::account_error_code(&err).as_deref(),
            Some(accounts::ERR_NOT_LOGGED_IN)
        );
        let status: String =
            sqlx::query_scalar("SELECT status FROM codex_accounts WHERE id = 'acc-a'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(status, "needs_login");

        fs::write(home.join("auth.json"), "{}").unwrap();
        accounts::ensure_runtime_login(&db, &acct).await.unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resume_records_the_engines_account_columns() {
        assert_eq!(resume_account_columns("claude"), ", claude_account_id = ?");
        assert_eq!(
            resume_account_columns("codex"),
            ", codex_account_id = ?, codex_account_origin = ?"
        );
        assert_eq!(resume_account_columns("other"), "");
    }
}
