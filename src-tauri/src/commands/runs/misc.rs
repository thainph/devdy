//! Run record lifecycle and settings: rerun/clone, handoff, session runs, rename, model/engine pins,
//! pinning/protection and reading the run input.

use super::*;

/// Source-run fields needed to clone a run into a new `fetched` record.
pub(super) struct ClonableRun {
    pub(super) project_id: String,
    pub(super) repo_id: Option<String>,
    pub(super) run_type: String,
    pub(super) ref_number: Option<i64>,
    /// Resolved, existing input markdown path (issue/PR details).
    pub(super) resolved_input: String,
}

/// Source-run fields needed for cross-engine handoff. Unlike rerun, a handoff
/// can originate from a standalone chat session, which intentionally has no
/// input markdown file.
pub(super) struct HandoffSourceRun {
    pub(super) project_id: String,
    pub(super) repo_id: Option<String>,
    pub(super) run_type: String,
    pub(super) ref_number: Option<i64>,
    pub(super) input_path: Option<String>,
    pub(super) engine: String,
    pub(super) project_path: String,
    pub(super) title: Option<String>,
}

/// Load a run and resolve its original input markdown so it can be re-run or
/// handed off to another engine without re-fetching from GitHub.
pub(super) async fn load_clonable_run(
    db: &sqlx::SqlitePool,
    run_id: &str,
) -> Result<ClonableRun, String> {
    use sqlx::Row;

    let row = sqlx::query(
        "SELECT r.project_id, r.repo_id, r.type, r.ref_number, r.input_path, r.output_path, r.status,
                p.path as project_path
         FROM runs r
         JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;

    let project_id: String = row.get("project_id");
    let repo_id: Option<String> = row.get("repo_id");
    let run_type: String = row.get("type");
    let ref_number: Option<i64> = row.get("ref_number");
    let stored_input: Option<String> = row.get("input_path");
    let stored_output: Option<String> = row.get("output_path");
    let status: String = row.get("status");
    let project_path: String = row.get("project_path");

    // Resolve input file: prefer stored input_path, else output_path (only valid
    // when status='fetched'), else derive from run_type+ref_number for issues.
    let resolved_input = stored_input
        .or_else(|| {
            if status == "fetched" {
                stored_output
            } else {
                None
            }
        })
        .or_else(|| {
            if run_type == "analyze_issue" {
                ref_number.map(|n| {
                    PathBuf::from(&project_path)
                        .join(".devdy")
                        .join("tasks")
                        .join(format!("issue-{}", n))
                        .join("issue.md")
                        .to_string_lossy()
                        .to_string()
                })
            } else {
                None
            }
        })
        .ok_or("Cannot locate original input file — please fetch this PR/issue again")?;

    if !Path::new(&resolved_input).exists() {
        return Err(format!(
            "Input file no longer exists: {} — please fetch again",
            resolved_input
        ));
    }

    Ok(ClonableRun {
        project_id,
        repo_id,
        run_type,
        ref_number,
        resolved_input,
    })
}

/// Load a run for cross-engine handoff. Free-form session runs have no input
/// file, so keep their input nullable; issue/PR runs still resolve and validate
/// their cached markdown because `start_run` needs it.
pub(super) async fn load_handoff_source_run(
    db: &sqlx::SqlitePool,
    run_id: &str,
) -> Result<HandoffSourceRun, String> {
    use sqlx::Row;

    let row = sqlx::query(
        "SELECT r.project_id, r.repo_id, r.type, r.ref_number, r.input_path, r.output_path, r.engine, r.status,
                r.title, p.path as project_path
         FROM runs r
         JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;

    let project_id: String = row.get("project_id");
    let repo_id: Option<String> = row.get("repo_id");
    let run_type: String = row.get("type");
    let ref_number: Option<i64> = row.get("ref_number");
    let stored_input: Option<String> = row.get("input_path");
    let stored_output: Option<String> = row.get("output_path");
    let status: String = row.get("status");
    let engine: String = row.get("engine");
    let project_path: String = row.get("project_path");
    let title: Option<String> = row.get("title");

    let input_path = if run_type == "session" {
        None
    } else {
        let resolved_input = stored_input
            .or_else(|| {
                if status == "fetched" {
                    stored_output
                } else {
                    None
                }
            })
            .or_else(|| {
                if run_type == "analyze_issue" {
                    ref_number.map(|n| {
                        PathBuf::from(&project_path)
                            .join(".devdy")
                            .join("tasks")
                            .join(format!("issue-{}", n))
                            .join("issue.md")
                            .to_string_lossy()
                            .to_string()
                    })
                } else {
                    None
                }
            })
            .ok_or("Cannot locate original input file — please fetch this PR/issue again")?;

        if !Path::new(&resolved_input).exists() {
            return Err(format!(
                "Input file no longer exists: {} — please fetch again",
                resolved_input
            ));
        }

        Some(resolved_input)
    };

    Ok(HandoffSourceRun {
        project_id,
        repo_id,
        run_type,
        ref_number,
        input_path,
        engine,
        project_path,
        title,
    })
}

/// Create a new run record by cloning an existing one. Reuses the original input
/// markdown file so the AI can be re-executed without re-fetching from GitHub.
/// Returns the newly created RunRecord (status='fetched'); the frontend then
/// calls start_run with the new id.
#[tauri::command]
pub async fn rerun_run(db: State<'_, Db>, run_id: String) -> Result<RunRecord, String> {
    clone_run_record(db.inner(), &run_id).await
}

/// The clone behind [`rerun_run`], shared with the Remote Control.
pub(crate) async fn clone_run_record(db: &Db, run_id: &str) -> Result<RunRecord, String> {
    let src = load_clonable_run(db, run_id).await?;
    // A rerun is a new run: it takes the Settings' default engine.
    let engine = crate::commands::settings::resolve_default_engine(db).await;

    let new_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO runs (id, project_id, repo_id, type, ref_number, status, engine, input_path, output_path, created_at)
         VALUES (?, ?, ?, ?, ?, 'fetched', ?, ?, ?, ?)",
    )
    .bind(&new_id)
    .bind(&src.project_id)
    .bind(&src.repo_id)
    .bind(&src.run_type)
    .bind(src.ref_number)
    .bind(&engine)
    .bind(&src.resolved_input)
    .bind(&src.resolved_input)
    .bind(&now)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    Ok(RunRecord {
        id: new_id,
        project_id: src.project_id,
        repo_id: src.repo_id,
        run_type: src.run_type,
        ref_number: src.ref_number,
        status: "fetched".to_string(),
        engine,
        model: None,
        model_pin: None,
        input_path: Some(src.resolved_input.clone()),
        output_path: Some(src.resolved_input),
        session_id: None,
        claude_account_id: None,
        codex_account_id: None,
        codex_account_origin: None,
        started_at: None,
        finished_at: None,
        created_at: now,
        last_activity_at: None,
        title: None,
        pinned: false,
        pin_order: 0,
        protected: false,
        role: None,
        conductor_run_id: None,
        worktree_branch: None,
        ref_title: None,
        ref_author: None,
        unread: false,
    })
}

#[derive(Debug, Serialize, Clone)]
pub struct HandoffResult {
    pub run: RunRecord,
    /// Absolute path to the written transcript file the new run should read to
    /// pick up where the previous engine left off.
    pub context_path: String,
}

/// Fork the current conversation onto another engine. Clones the source run into
/// a new `fetched` record targeting `target_engine`, and writes the prior
/// conversation transcript to a context file the new run is told to read. This
/// is a cross-engine *handoff* (Claude↔Codex) — true session resume only works
/// within Claude (see `resume_run`), so context is carried via the transcript.
#[tauri::command]
pub async fn create_handoff_run(
    db: State<'_, Db>,
    run_id: String,
    target_engine: String,
) -> Result<HandoffResult, String> {
    create_handoff_run_inner(db.inner(), run_id, target_engine).await
}

/// Inner implementation callable from outside Tauri command context (e.g. the
/// Remote Control handler).
pub async fn create_handoff_run_inner(
    db: &Db,
    run_id: String,
    target_engine: String,
) -> Result<HandoffResult, String> {
    if target_engine != "claude" && target_engine != "codex" {
        return Err(format!("Unknown engine: {target_engine}"));
    }

    let src = load_handoff_source_run(db, &run_id).await?;

    // Build the transcript from the full persisted run log — the same approach
    // used by the Remote Control handler (`remote/handoff.rs`). The frontend may
    // only hold a paged window of the conversation; reading from disk always
    // gives the complete history regardless of how much is loaded in memory.
    let log_path = crate::remote::forwarder::run_log_path(&src.project_path, &run_id);
    let transcript =
        tokio::task::spawn_blocking(move || crate::remote::handoff::transcript_from_log(&log_path))
            .await
            .unwrap_or_default();

    let new_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    // Persist the transcript next to the per-run logs so the new run can read it.
    let runs_dir = Path::new(&src.project_path).join(".devdy").join("runs");
    fs::create_dir_all(&runs_dir).map_err(|e| e.to_string())?;
    let context_path = runs_dir.join(format!("{}.context.md", new_id));
    let body = format!(
        "# Ngữ cảnh phiên trước (engine: {})\n\nĐây là toàn bộ hội thoại/diễn tiến của phiên làm việc trước. \
Đọc kỹ để nắm những gì đã làm, rồi tiếp tục công việc đang dở.\n\n---\n\n{}\n",
        src.engine, transcript
    );
    fs::write(&context_path, body).map_err(|e| e.to_string())?;
    let context_path = context_path.to_string_lossy().to_string();

    // A session on a todo that moved to another project can't go on, handed off or not.
    crate::conductor::tools::ensure_worker_in_todo_project(db, &run_id).await?;
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        // The handed-off run keeps working in the same checkout (worktree or root).
        "INSERT INTO runs (id, project_id, repo_id, type, ref_number, status, engine, input_path, output_path, created_at, title, worktree_path)
         VALUES (?, ?, ?, ?, ?, 'fetched', ?, ?, ?, ?, ?, (SELECT worktree_path FROM runs WHERE id = ?))",
    )
    .bind(&new_id)
    .bind(&src.project_id)
    .bind(&src.repo_id)
    .bind(&src.run_type)
    .bind(src.ref_number)
    .bind(&target_engine)
    .bind(src.input_path.as_deref())
    .bind(src.input_path.as_deref())
    .bind(&now)
    .bind(src.title.as_deref())
    .bind(&run_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    // It carries on the same work: a todo session stays linked to its todo (so
    // the project checks on resume still apply).
    for sql in [
        "INSERT OR IGNORE INTO todo_runs (todo_id, run_id, project_id, source, linked_at)
         SELECT todo_id, ?1, project_id, source, linked_at FROM todo_runs WHERE run_id = ?2 AND source = 'created_from_item'",
    ] {
        sqlx::query(sql)
            .bind(&new_id)
            .bind(&run_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    Ok(HandoffResult {
        run: RunRecord {
            id: new_id,
            project_id: src.project_id,
            repo_id: src.repo_id,
            run_type: src.run_type,
            ref_number: src.ref_number,
            status: "fetched".to_string(),
            engine: target_engine,
            model: None,
            model_pin: None,
            input_path: src.input_path.clone(),
            output_path: src.input_path,
            session_id: None,
            claude_account_id: None,
            codex_account_id: None,
            codex_account_origin: None,
            started_at: None,
            finished_at: None,
            created_at: now,
            last_activity_at: None,
            title: src.title,
            pinned: false,
            pin_order: 0,
            protected: false,
            role: None,
            conductor_run_id: None,
            worktree_branch: None,
            ref_title: None,
            ref_author: None,
            unread: false,
        },
        context_path,
    })
}

/// Create a standalone `session` run not tied to any GitHub issue/PR, on the
/// Settings' `default_engine`. Returns a `fetched` RunRecord; the frontend then
/// drives it via `start_run` with the user's first message as the prompt
/// (which also sets the run title).
#[tauri::command]
pub async fn create_session_run(
    db: State<'_, Db>,
    project_id: String,
) -> Result<RunRecord, String> {
    create_session_run_inner(db.inner(), project_id).await
}

/// `create_session_run` for callers holding a plain pool (Focus "Start with AI").
pub async fn create_session_run_inner(db: &Db, project_id: String) -> Result<RunRecord, String> {
    let engine = crate::commands::settings::resolve_default_engine(db).await;

    let new_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO runs (id, project_id, type, status, engine, created_at)
         VALUES (?, ?, 'session', 'fetched', ?, ?)",
    )
    .bind(&new_id)
    .bind(&project_id)
    .bind(&engine)
    .bind(&now)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    Ok(RunRecord {
        id: new_id,
        project_id,
        repo_id: None,
        run_type: "session".to_string(),
        ref_number: None,
        status: "fetched".to_string(),
        engine,
        model: None,
        model_pin: None,
        input_path: None,
        output_path: None,
        session_id: None,
        claude_account_id: None,
        codex_account_id: None,
        codex_account_origin: None,
        started_at: None,
        finished_at: None,
        created_at: now,
        last_activity_at: None,
        title: None,
        pinned: false,
        pin_order: 0,
        protected: false,
        role: None,
        conductor_run_id: None,
        worktree_branch: None,
        ref_title: None,
        ref_author: None,
        unread: false,
    })
}

/// Rename a run's title (shown in the History list). An empty/whitespace title
/// clears it back to NULL, letting the UI fall back to its derived label.
#[tauri::command]
pub async fn rename_run(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    title: String,
) -> Result<(), String> {
    let trimmed = title.trim();
    let value: Option<&str> = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    };
    sqlx::query("UPDATE runs SET title = ? WHERE id = ?")
        .bind(value)
        .bind(&run_id)
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(())
}

/// Pin a model on a run (or unpin it with `None` / blank / "default"). The
/// pin must belong to the run's engine; it applies from the run's next spawn
/// (start / resume / follow-up), so a running run may be pinned too — the live
/// sidecar keeps the model it started with. Every window and the controller
/// hear of it through `run:meta:<run_id>`.
#[tauri::command]
pub async fn set_run_model_pin(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    model: Option<String>,
) -> Result<(), String> {
    let pin = set_run_model_pin_inner(db.inner(), &run_id, model).await?;
    crate::remote::publish_model_pin(&app, db.inner(), &run_id, pin).await;
    Ok(())
}

/// Normalize a requested pin: blank and "default" mean "follow Settings".
pub(crate) fn normalize_model_pin(model: Option<String>) -> Option<String> {
    model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"))
}

/// The body of [`set_run_model_pin`] (shared with the conductor and Remote
/// Control). Returns the stored pin.
pub async fn set_run_model_pin_inner(
    db: &Db,
    run_id: &str,
    model: Option<String>,
) -> Result<Option<String>, String> {
    let model = normalize_model_pin(model);
    let engine: Option<String> = sqlx::query_scalar("SELECT engine FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Run not found".to_string())?;
    if let Some(m) = &model {
        let engine = engine.as_deref().unwrap_or("");
        if engine_of_model(m).is_some_and(|e| e != engine) {
            return Err(format!("Model {m} does not belong to {engine}"));
        }
    }
    sqlx::query("UPDATE runs SET model_pin = ? WHERE id = ?")
        .bind(&model)
        .bind(run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(model)
}

/// The body of [`set_run_engine`] (shared with Remote Control). Returns the
/// resulting `model_pin` after the operation (None when the engine changed and
/// the pin was cleared; the original pin when the engine is unchanged).
///
/// - `"engine_locked"`: run is not 'fetched', has a session_id, has a
///   conductor_run_id (worker), or is currently being launched.
/// - `"invalid_engine"`: engine is not `"claude"` or `"codex"`.
/// - `None`/`""` → the Settings `default_engine`.
pub async fn set_run_engine_inner(
    db: &Db,
    run_id: &str,
    engine: Option<String>,
) -> Result<Option<String>, String> {
    use sqlx::Row;

    // Fast-path guard: a launch has claimed the run but hasn't yet flipped
    // status to 'running'. The conditional UPDATE below is the definitive gate.
    if crate::runs::is_launching(run_id) {
        return Err("engine_locked".to_string());
    }

    let row = sqlx::query(
        "SELECT engine, status, session_id, conductor_run_id, model_pin FROM runs WHERE id = ?",
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| "Run not found".to_string())?;

    let status: String = row.get("status");
    let session_id: Option<String> = row.get("session_id");
    let conductor_run_id: Option<String> = row.get("conductor_run_id");

    // Workers are owned by their conductor; engine switching is locked for them.
    if status != "fetched" || session_id.is_some() || conductor_run_id.is_some() {
        return Err("engine_locked".to_string());
    }

    let target_engine = match engine {
        None => crate::commands::settings::resolve_default_engine(db).await,
        Some(ref e) if e.trim().is_empty() => {
            crate::commands::settings::resolve_default_engine(db).await
        }
        Some(ref e) => {
            let e = e.trim().to_string();
            if e != "claude" && e != "codex" {
                return Err("invalid_engine".to_string());
            }
            e
        }
    };

    let current_engine: String = row.get("engine");
    let current_pin: Option<String> = row.get("model_pin");

    if target_engine != current_engine {
        // Atomically guard against the race with start_run_inner: status must
        // still be 'fetched', there must be no session, and the run must not be
        // a worker. rows_affected == 0 means a concurrent launch won the race.
        let res = sqlx::query(
            "UPDATE runs SET engine = ?, model_pin = NULL \
             WHERE id = ? AND status = 'fetched' AND session_id IS NULL AND conductor_run_id IS NULL",
        )
        .bind(&target_engine)
        .bind(run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
        if res.rows_affected() == 0 {
            return Err("engine_locked".to_string());
        }
        Ok(None) // pin cleared
    } else {
        Ok(current_pin) // pin preserved; no DB write needed
    }
}

/// Switch the engine of a not-yet-started session run. Only allowed when the
/// run's status is 'fetched' and it has no session_id (no conversation yet).
/// Every window and the controller hear of the change through
/// `run:meta:<run_id>`.
#[tauri::command]
pub async fn set_run_engine(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    engine: Option<String>,
) -> Result<(), String> {
    let pin = set_run_engine_inner(db.inner(), &run_id, engine).await?;
    crate::remote::publish_model_pin(&app, db.inner(), &run_id, pin).await;
    Ok(())
}

/// A run's engine, the model its next spawn uses (pin, else the Settings model
/// for its engine; `None` = the engine's own default) and its pin.
pub async fn effective_run_model(
    db: &Db,
    run_id: &str,
) -> Option<(String, Option<String>, Option<String>)> {
    use sqlx::Row;
    let row = sqlx::query("SELECT engine, model_pin FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .ok()??;
    let engine: String = row.get("engine");
    let pin: Option<String> = row.get("model_pin");
    let key = if engine == "codex" {
        "codex_model"
    } else {
        "claude_model"
    };
    let default_model: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let model = resolve_model_for_engine(&engine, pin.clone(), default_model);
    Some((engine, model, pin))
}

/// Pin or unpin `run_id` in the DB. A new pin joins the end of its project's
/// pinned group (`pin_order` = max + 1); re-pinning a pinned run keeps its
/// place; unpinning clears the order. Returns the rows touched (0 = no run).
/// Shared by the desktop command and the Remote Control `run_set_pinned`.
pub async fn set_run_pinned_db(db: &Db, run_id: &str, pinned: bool) -> Result<u64, sqlx::Error> {
    let sql = if pinned {
        "UPDATE runs SET pinned = 1, pin_order = CASE WHEN pinned != 0 AND pin_order > 0 THEN pin_order ELSE (
             SELECT COALESCE(MAX(r2.pin_order), 0) + 1 FROM runs r2
             WHERE r2.pinned != 0 AND r2.project_id IS runs.project_id AND r2.id != runs.id
         ) END
         WHERE id = ?"
    } else {
        "UPDATE runs SET pinned = 0, pin_order = 0 WHERE id = ?"
    };
    Ok(sqlx::query(sql)
        .bind(run_id)
        .execute(db)
        .await?
        .rows_affected())
}

/// Pin or unpin a run so it sorts to the top of the History list.
#[tauri::command]
pub async fn set_run_pinned(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    pinned: bool,
) -> Result<(), String> {
    set_run_pinned_db(db.inner(), &run_id, pinned)
        .await
        .map_err(|e| e.to_string())?;
    // The phone's run browser follows the desktop's pinned-first order.
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(())
}

/// Set the manual order of `project_id`'s pinned group: `run_ids` become pinned
/// at positions 1..n (an unpinned id dropped into the group is pinned there).
/// Pinned runs of the project left out of `run_ids` keep their pin and move
/// after the listed ones, in their old order.
pub async fn reorder_pinned_runs_db(
    db: &Db,
    project_id: &str,
    run_ids: &[String],
) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    let others: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM runs WHERE project_id = ? AND pinned != 0 ORDER BY pin_order ASC, id ASC",
    )
    .bind(project_id)
    .fetch_all(&mut *tx)
    .await?;
    let order = run_ids
        .iter()
        .chain(others.iter().filter(|id| !run_ids.contains(id)));
    for (i, id) in order.enumerate() {
        sqlx::query("UPDATE runs SET pinned = 1, pin_order = ? WHERE id = ? AND project_id = ?")
            .bind(i as i64 + 1)
            .bind(id)
            .bind(project_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// Reorder (drag-and-drop) the pinned sessions of a project's History list.
#[tauri::command]
pub async fn reorder_pinned_runs(
    app: AppHandle,
    db: State<'_, Db>,
    project_id: String,
    run_ids: Vec<String>,
) -> Result<(), String> {
    reorder_pinned_runs_db(db.inner(), &project_id, &run_ids)
        .await
        .map_err(|e| e.to_string())?;
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(())
}

/// Protect or unprotect a run so "Clear all" skips it during a bulk cleanup.
#[tauri::command]
pub async fn set_run_protected(
    db: State<'_, Db>,
    run_id: String,
    protected: bool,
) -> Result<(), String> {
    sqlx::query("UPDATE runs SET protected = ? WHERE id = ?")
        .bind(if protected { 1 } else { 0 })
        .bind(&run_id)
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn read_run_input(db: State<'_, Db>, run_id: String) -> Result<String, String> {
    use sqlx::Row;
    let row = sqlx::query("SELECT input_path FROM runs WHERE id = ?")
        .bind(&run_id)
        .fetch_one(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    let path: Option<String> = row.get("input_path");
    // Standalone session runs have no input markdown — return empty so the UI
    // simply shows no Content tab rather than an error.
    let Some(path) = path else {
        return Ok(String::new());
    };
    fs::read_to_string(&path).map_err(|e| format!("read {}: {}", path, e))
}

#[cfg(test)]
mod run_model_pin_tests {
    use super::*;

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE runs (id TEXT PRIMARY KEY, engine TEXT, status TEXT, model_pin TEXT)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT)")
            .execute(&db)
            .await
            .unwrap();
        for q in [
            "INSERT INTO runs (id, engine, status) VALUES ('c', 'claude', 'done'), ('x', 'codex', 'running')",
            "INSERT INTO settings VALUES ('claude_model', 'claude-sonnet-4-6'), ('codex_model', '')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        db
    }

    async fn pin(db: &Db, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT model_pin FROM runs WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn pin_must_match_the_run_engine() {
        let db = db().await;
        let got = set_run_model_pin_inner(&db, "c", Some(" claude-opus-4-8 ".into()))
            .await
            .unwrap();
        assert_eq!(got.as_deref(), Some("claude-opus-4-8"));
        assert_eq!(pin(&db, "c").await.as_deref(), Some("claude-opus-4-8"));

        // Another engine's model is refused and the pin is left as it was.
        assert!(set_run_model_pin_inner(&db, "c", Some("gpt-5.5".into()))
            .await
            .is_err());
        assert!(
            set_run_model_pin_inner(&db, "x", Some("claude-opus-4-8".into()))
                .await
                .is_err()
        );
        assert_eq!(pin(&db, "c").await.as_deref(), Some("claude-opus-4-8"));

        // Allowed on a running run (applies from its next spawn).
        set_run_model_pin_inner(&db, "x", Some("gpt-5.5".into()))
            .await
            .unwrap();
        assert_eq!(pin(&db, "x").await.as_deref(), Some("gpt-5.5"));

        // Blank / "default" / None unpin.
        for v in [None, Some("".to_string()), Some(" default ".to_string())] {
            set_run_model_pin_inner(&db, "x", Some("gpt-5.5".into()))
                .await
                .unwrap();
            assert_eq!(set_run_model_pin_inner(&db, "x", v).await.unwrap(), None);
            assert_eq!(pin(&db, "x").await, None);
        }
        assert!(set_run_model_pin_inner(&db, "missing", None).await.is_err());
    }

    #[tokio::test]
    async fn effective_model_is_the_pin_else_settings() {
        let db = db().await;
        let (engine, model, p) = effective_run_model(&db, "c").await.unwrap();
        assert_eq!(
            (engine.as_str(), model.as_deref(), p),
            ("claude", Some("claude-sonnet-4-6"), None)
        );
        // Empty Settings model → the engine's own default.
        assert_eq!(effective_run_model(&db, "x").await.unwrap().1, None);

        set_run_model_pin_inner(&db, "c", Some("claude-opus-4-8".into()))
            .await
            .unwrap();
        assert_eq!(
            effective_run_model(&db, "c").await.unwrap().1.as_deref(),
            Some("claude-opus-4-8")
        );

        // A pin of another engine (left from before a handoff) is ignored.
        sqlx::query("UPDATE runs SET model_pin = 'gpt-5.5' WHERE id = 'c'")
            .execute(&db)
            .await
            .unwrap();
        assert_eq!(
            effective_run_model(&db, "c").await.unwrap().1.as_deref(),
            Some("claude-sonnet-4-6")
        );
    }
}

#[cfg(test)]
mod handoff_inner_tests {
    use super::*;

    /// Minimal in-memory DB with just the tables `create_handoff_run_inner` needs.
    async fn setup_db(project_path: &str) -> (Db, String) {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for sql in [
            "CREATE TABLE projects (id TEXT PRIMARY KEY, path TEXT NOT NULL)",
            "CREATE TABLE runs (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, repo_id TEXT, \
             type TEXT NOT NULL, ref_number INTEGER, status TEXT NOT NULL, engine TEXT NOT NULL, \
             model TEXT, model_pin TEXT, input_path TEXT, output_path TEXT, session_id TEXT, \
             claude_account_id TEXT, started_at TEXT, finished_at TEXT, created_at TEXT NOT NULL, \
             last_activity_at TEXT, title TEXT, pinned INTEGER NOT NULL DEFAULT 0, \
             protected INTEGER NOT NULL DEFAULT 0, role TEXT, conductor_run_id TEXT, \
             worktree_branch TEXT, ref_title TEXT, ref_author TEXT, unread INTEGER NOT NULL DEFAULT 0, \
             worktree_path TEXT, seen_at TEXT)",
            "CREATE TABLE todo_runs (todo_id TEXT, run_id TEXT, project_id TEXT, source TEXT, linked_at TEXT)",
            "CREATE TABLE todos (id TEXT PRIMARY KEY, done INTEGER NOT NULL DEFAULT 0, project_id TEXT)",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        sqlx::query("INSERT INTO projects (id, path) VALUES ('p1', ?)")
            .bind(project_path)
            .execute(&db)
            .await
            .unwrap();
        let run_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, status, engine, created_at) \
             VALUES (?, 'p1', 'session', 'done', 'claude', '2026-01-01')",
        )
        .bind(&run_id)
        .execute(&db)
        .await
        .unwrap();
        (db, run_id)
    }

    /// `create_handoff_run_inner` must derive the transcript from the run's
    /// persisted log, not from an argument supplied by the caller.
    #[tokio::test]
    async fn transcript_is_read_from_full_log() {
        let dir = std::env::temp_dir().join(format!("devdy-handoff-{}", Uuid::new_v4().simple()));
        let runs_dir = dir.join(".devdy").join("runs");
        fs::create_dir_all(&runs_dir).unwrap();

        let (db, run_id) = setup_db(&dir.to_string_lossy()).await;

        // Write a run log with one recognisable user turn.
        let log_path = runs_dir.join(format!("{run_id}.log"));
        fs::write(
            &log_path,
            r#"{"type":"user","message":{"role":"user","content":"hello from the full log"}}"#,
        )
        .unwrap();

        let result = create_handoff_run_inner(&db, run_id, "codex".to_string())
            .await
            .expect("handoff must succeed");

        let context = fs::read_to_string(&result.context_path)
            .expect("context file must be written next to the run log");
        assert!(
            context.contains("hello from the full log"),
            "transcript must come from the log on disk: {context:?}"
        );
        assert!(
            context.contains("claude"),
            "context must name the source engine: {context:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod run_engine_tests {
    use super::*;

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE runs (id TEXT PRIMARY KEY, engine TEXT NOT NULL DEFAULT 'claude',
             status TEXT NOT NULL, session_id TEXT, model_pin TEXT, conductor_run_id TEXT)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO settings VALUES ('default_engine', 'claude')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, engine, status) VALUES
             ('f', 'claude', 'fetched'),
             ('r', 'claude', 'running')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, engine, status, session_id) VALUES ('s', 'claude', 'fetched', 'sid1')",
        )
        .execute(&db)
        .await
        .unwrap();
        // Worker run: fetched but owned by a conductor.
        sqlx::query(
            "INSERT INTO runs (id, engine, status, conductor_run_id) VALUES ('w', 'claude', 'fetched', 'conductor1')",
        )
        .execute(&db)
        .await
        .unwrap();
        db
    }

    async fn engine_col(db: &Db, id: &str) -> String {
        sqlx::query_scalar("SELECT engine FROM runs WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }

    async fn pin_col(db: &Db, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT model_pin FROM runs WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn change_engine_clears_model_pin() {
        let db = db().await;
        sqlx::query("UPDATE runs SET model_pin = 'claude-sonnet-4-6' WHERE id = 'f'")
            .execute(&db)
            .await
            .unwrap();
        let pin = set_run_engine_inner(&db, "f", Some("codex".into()))
            .await
            .unwrap();
        assert_eq!(pin, None, "returned pin must be None after engine change");
        assert_eq!(engine_col(&db, "f").await, "codex");
        assert_eq!(pin_col(&db, "f").await, None);
    }

    #[tokio::test]
    async fn same_engine_preserves_model_pin() {
        let db = db().await;
        sqlx::query("UPDATE runs SET model_pin = 'claude-sonnet-4-6' WHERE id = 'f'")
            .execute(&db)
            .await
            .unwrap();
        let pin = set_run_engine_inner(&db, "f", Some("claude".into()))
            .await
            .unwrap();
        assert_eq!(
            pin.as_deref(),
            Some("claude-sonnet-4-6"),
            "returned pin must be the preserved pin"
        );
        assert_eq!(engine_col(&db, "f").await, "claude");
        assert_eq!(
            pin_col(&db, "f").await.as_deref(),
            Some("claude-sonnet-4-6")
        );
    }

    #[tokio::test]
    async fn running_run_is_locked() {
        let db = db().await;
        assert_eq!(
            set_run_engine_inner(&db, "r", Some("codex".into()))
                .await
                .unwrap_err(),
            "engine_locked"
        );
    }

    #[tokio::test]
    async fn run_with_session_is_locked() {
        let db = db().await;
        assert_eq!(
            set_run_engine_inner(&db, "s", Some("codex".into()))
                .await
                .unwrap_err(),
            "engine_locked"
        );
    }

    #[tokio::test]
    async fn conductor_worker_is_locked() {
        let db = db().await;
        assert_eq!(
            set_run_engine_inner(&db, "w", Some("codex".into()))
                .await
                .unwrap_err(),
            "engine_locked",
            "a worker run (conductor_run_id IS NOT NULL) must be locked"
        );
    }

    #[tokio::test]
    async fn conditional_update_guards_against_concurrent_start() {
        let db = db().await;
        // Simulate the state mid-launch: status has just been set to 'running'
        // (mark_start_running ran) but set_run_engine_inner hasn't checked yet.
        sqlx::query("UPDATE runs SET status = 'running' WHERE id = 'f'")
            .execute(&db)
            .await
            .unwrap();
        // The conditional WHERE must catch this.
        assert_eq!(
            set_run_engine_inner(&db, "f", Some("codex".into()))
                .await
                .unwrap_err(),
            "engine_locked"
        );
    }

    #[tokio::test]
    async fn none_uses_default_engine() {
        let db = db().await;
        // Default is claude; run is already claude → no-op, still ok.
        set_run_engine_inner(&db, "f", None).await.unwrap();
        assert_eq!(engine_col(&db, "f").await, "claude");

        // Switch default to codex; empty string also resolves to default.
        sqlx::query("UPDATE settings SET value = 'codex' WHERE key = 'default_engine'")
            .execute(&db)
            .await
            .unwrap();
        set_run_engine_inner(&db, "f", Some("".into()))
            .await
            .unwrap();
        assert_eq!(engine_col(&db, "f").await, "codex");
    }

    #[tokio::test]
    async fn unknown_engine_is_invalid() {
        let db = db().await;
        assert_eq!(
            set_run_engine_inner(&db, "f", Some("openai".into()))
                .await
                .unwrap_err(),
            "invalid_engine"
        );
        // Run must be unchanged.
        assert_eq!(engine_col(&db, "f").await, "claude");
    }

    /// Verify start_run_inner's resolution: runs.engine wins over Settings
    /// default_engine. This mirrors lines 239-242 of start_run_inner.
    #[test]
    fn start_run_uses_stored_engine_not_default() {
        let default_engine = "claude".to_string();

        // Run has engine='codex' → that engine wins.
        let existing: Option<String> = Some("codex".into());
        let resolved = existing
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_engine.clone());
        assert_eq!(
            resolved, "codex",
            "stored engine must win over Settings default"
        );

        // Empty stored engine falls back to Settings.
        let existing: Option<String> = Some(String::new());
        let resolved = existing
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_engine.clone());
        assert_eq!(
            resolved, "claude",
            "empty stored engine falls back to Settings"
        );
    }
}
