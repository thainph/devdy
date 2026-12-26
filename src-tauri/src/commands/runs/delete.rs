//! Deleting and pruning runs (single run, run trees, all runs) and their engine transcripts.

use super::*;

/// Delete a run and, for a session, every worker it spawned (runs whose
/// `conductor_run_id` is this run) — each exactly like a normal run delete (DB
/// row, log, transcript, links). All-or-nothing up front: refuses, deleting
/// nothing, while the run or any of its workers is still active. When
/// `conductor` is given, the deleted runs' in-memory sessions and bearer tokens
/// are revoked too.
pub(crate) async fn delete_run_tree(
    db: &sqlx::SqlitePool,
    registry: &RunRegistry,
    conductor: Option<&crate::conductor::ConductorState>,
    run_id: &str,
) -> Result<DeleteOutcome, String> {
    let worker_ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM runs WHERE conductor_run_id = ? AND id != ?")
            .bind(run_id)
            .bind(run_id)
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?;

    // All-or-nothing: validate the session AND every worker (live handle or a
    // DB status still 'running', e.g. left stuck by a crash) before deleting
    // anything, so a refusal never leaves a half-deleted tree.
    let parent_status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    let parent_status = parent_status.ok_or_else(|| "run not found".to_string())?;
    let (parent_live, worker_live) = {
        let reg = registry.lock().await;
        (
            reg.contains_key(run_id),
            worker_ids.iter().any(|w| reg.contains_key(w)),
        )
    };
    if parent_live {
        return Err("Run is still active — cancel it before deleting".to_string());
    }
    if parent_status == "running" {
        return Err("Run is still running — cancel it before deleting".to_string());
    }
    let workers_running: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM runs WHERE conductor_run_id = ? AND id != ? AND status = 'running'",
    )
    .bind(run_id)
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    if worker_live || workers_running > 0 {
        return Err(
            "A worker of this session is still running — cancel it before deleting".to_string(),
        );
    }

    let mut outcome = DeleteOutcome::default();
    for worker_id in &worker_ids {
        outcome.leftover_files.extend(delete_single_run(db, registry, worker_id).await?);
        if let Some(c) = conductor {
            c.unregister_session(worker_id);
        }
        outcome.deleted_ids.push(worker_id.clone());
    }
    outcome.leftover_files.extend(delete_single_run(db, registry, run_id).await?);
    if let Some(c) = conductor {
        c.unregister_session(run_id);
    }
    outcome.deleted_ids.push(run_id.to_string());
    outcome.deleted = outcome.deleted_ids.len() as u32;
    // Devdy Browser: revoke their gateway tokens and close their tabs.
    crate::browser::on_runs_deleted(outcome.deleted_ids.clone());
    Ok(outcome)
}

/// Drop the Remote Control audit entries of deleted runs.
pub(crate) async fn prune_run_audit(db: &sqlx::SqlitePool, run_ids: &[String]) {
    let _ = crate::remote::audit::delete_for_runs(db, run_ids).await;
}

/// Result of [`delete_run_tree`].
#[derive(Debug, Default)]
pub(crate) struct DeleteOutcome {
    /// Runs deleted (the session plus its workers).
    pub deleted: u32,
    /// Their ids.
    pub deleted_ids: Vec<String>,
    /// Engine transcript paths that could not be removed from disk.
    pub leftover_files: Vec<String>,
}

/// [`delete_run_tree`] without in-memory token revocation (tests and callers
/// without app state).
#[cfg(test)]
pub(crate) async fn delete_run_inner(
    db: &sqlx::SqlitePool,
    registry: &RunRegistry,
    run_id: &str,
) -> Result<(), String> {
    delete_run_tree(db, registry, None, run_id).await.map(|_| ())
}

/// Core logic for deleting a single run. Removes the DB row and its linked rows,
/// the per-run log file, every engine transcript of the session, and cached
/// input markdown when no sibling run still references it. Empty task folder is
/// removed. Usage rows are kept for statistics. Refuses to delete runs currently
/// in the registry. Returns the transcript paths that could not be removed.
pub(super) async fn delete_single_run(
    db: &sqlx::SqlitePool,
    registry: &RunRegistry,
    run_id: &str,
) -> Result<Vec<String>, String> {
    use sqlx::Row;

    {
        let reg = registry.lock().await;
        if reg.contains_key(run_id) {
            return Err("Run is still active — cancel it before deleting".to_string());
        }
    }
    // A warm process of a finished turn goes with the run.
    crate::runs::warm::release(run_id);

    let row = sqlx::query(
        "SELECT r.status, r.input_path, r.project_id, r.session_id, r.engine, r.transcript_path, p.path as project_path,
                COALESCE(r.worktree_path, p.path) as run_cwd
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;

    let status: String = row.get("status");
    if status == "running" {
        return Err("Run is still running — cancel it before deleting".to_string());
    }
    let input_path: Option<String> = row.get("input_path");
    let project_path: String = row.get("project_path");
    let run_cwd: String = row.get("run_cwd");
    let project_id: String = row.get("project_id");
    let session_id: Option<String> = row.get("session_id");
    let engine: String = row.get("engine");
    let transcript_path: Option<String> = row.get("transcript_path");

    sqlx::query("DELETE FROM runs WHERE id = ?")
        .bind(run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;

    // Every top-level run owns a conductor session row (events cascade). Drop it
    // so a deleted run is not re-registered on every startup.
    let _ = sqlx::query("DELETE FROM conductor_sessions WHERE id = ?")
        .bind(run_id)
        .execute(db)
        .await;

    // Slack threads linked to this session (no FK to runs in this DB).
    let _ = crate::slack_threads::run_links::delete_for_run(db, run_id).await;
    let _ = crate::item_links::delete_for_run(db, run_id).await;

    // Tombstone the session so the reconcile/watcher can't re-import it from the
    // still-present shared transcript on the next launch. Only session runs are
    // mirrored, so only they can come back — but recording any run with a
    // session_id is harmless and future-proof.
    if let Some(sid) = session_id.as_deref() {
        let _ = sqlx::query(
            "INSERT OR IGNORE INTO deleted_sessions (project_id, session_id, engine, deleted_at) VALUES (?, ?, ?, ?)",
        )
        .bind(&project_id)
        .bind(sid)
        .bind(&engine)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db)
        .await;
    }

    // Usage rows are an independent ledger: keep them, just flag that their
    // originating run no longer exists (so the UI can't link back to it).
    let _ = sqlx::query("UPDATE run_usage SET deleted_run = 1 WHERE run_id = ?")
        .bind(run_id)
        .execute(db)
        .await;
    crate::runs::model_usage::clear_baseline(db, run_id).await;

    let runs_dir = Path::new(&project_path).join(".devdy").join("runs");
    let _ = fs::remove_file(runs_dir.join(format!("{}.log", run_id)));
    let _ = fs::remove_dir_all(runs_dir.join(run_id));

    // Also delete every engine transcript of the session — in every Claude
    // account store (a switched account holds its own copy) plus subagent data —
    // so the session can't be re-mirrored back into history and disappears from
    // the CLI/VS Code resume list too. The tombstone above still guards the
    // window in case a file can't be removed; those are reported to the caller.
    let mut leftover = Vec::new();
    if let Some(sid) = session_id.as_deref() {
        let claude_dirs = if engine == "claude" {
            crate::commands::sessions::claude_sessions_dirs(db, &run_cwd).await
        } else {
            Vec::new()
        };
        // Every Codex rollout store (the global one and each account's).
        let codex_roots: Vec<PathBuf> = if engine == "codex" {
            crate::commands::codex_sessions::codex_sessions_roots(db)
                .await
                .into_iter()
                .map(|(_, root)| root)
                .collect()
        } else {
            Vec::new()
        };
        let targets = engine_transcript_targets(
            &engine,
            sid,
            transcript_path.as_deref(),
            &claude_dirs,
            &codex_roots,
        );
        leftover = remove_paths(&targets);
    }

    if let Some(path) = input_path.as_deref() {
        let still_referenced: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE input_path = ? OR output_path = ?")
                .bind(path)
                .bind(path)
                .fetch_one(db)
                .await
                .map_err(|e| e.to_string())?;
        if still_referenced == 0 {
            let file = Path::new(path);
            let _ = fs::remove_file(file);
            if let Some(parent) = file.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }

    Ok(leftover)
}

/// Session ids come from the CLI but are joined into paths that are removed
/// recursively, so anything other than a plain id is refused.
pub(super) fn is_plain_session_id(sid: &str) -> bool {
    !sid.is_empty()
        && sid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Everything on disk holding a session's engine transcript. Claude: the cached
/// `transcript_path`, plus `<sid>.jsonl` and the `<sid>/` folder (subagent
/// transcripts, tool results) in every account store in `claude_dirs`. Codex:
/// the cached path plus the thread's rollout and its subagent/fork rollouts.
pub(super) fn engine_transcript_targets(
    engine: &str,
    session_id: &str,
    transcript_path: Option<&str>,
    claude_dirs: &[PathBuf],
    codex_roots: &[PathBuf],
) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = transcript_path.map(PathBuf::from).into_iter().collect();
    if !is_plain_session_id(session_id) {
        return targets;
    }
    match engine {
        "claude" => {
            for dir in claude_dirs {
                targets.push(dir.join(format!("{session_id}.jsonl")));
                targets.push(dir.join(session_id));
            }
        }
        "codex" => {
            for root in codex_roots {
                targets.extend(crate::commands::codex_sessions::codex_thread_files(
                    root, session_id,
                ));
            }
        }
        _ => {}
    }
    targets.sort();
    targets.dedup();
    targets
}

/// Remove each path (file or directory tree) that exists, returning the ones
/// that could not be removed.
pub(super) fn remove_paths(paths: &[PathBuf]) -> Vec<String> {
    let mut failed = Vec::new();
    for path in paths {
        let Ok(meta) = fs::symlink_metadata(path) else {
            continue;
        };
        let res = if meta.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        if res.is_err() {
            failed.push(path.to_string_lossy().into_owned());
        }
    }
    failed
}

/// Delete a run together with everything belonging to it (see
/// [`delete_single_run`]). Running runs are refused — cancel first. Returns the
/// transcript paths that could not be removed, so the UI can warn about them.
#[tauri::command]
pub async fn delete_run(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
) -> Result<Vec<String>, String> {
    let conductor = app.try_state::<crate::conductor::ConductorState>();
    let outcome = delete_run_tree(
        db.inner(),
        registry.inner(),
        conductor.as_ref().map(|c| c.inner()),
        &run_id,
    )
    .await?;
    prune_run_audit(db.inner(), &outcome.deleted_ids).await;
    crate::slack_threads::emit_all_changed(&app);
    crate::item_links::emit_changed(&app, None);
    crate::remote::live_lists::emit_runs_changed(&app);
    Ok(outcome.leftover_files)
}

/// Bulk delete all non-running, non-protected runs for a project. Returns the
/// number deleted. Protected runs are kept so an important session survives, and
/// protection cascades: a worker whose conductor is protected is kept too (users
/// can still delete such a worker individually via `delete_run`).
#[tauri::command]
pub async fn delete_all_runs(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    project_id: String,
) -> Result<u32, String> {
    delete_all_runs_inner(&app, db.inner(), registry.inner(), &project_id).await
}

/// [`delete_all_runs`] for callers holding the pool (Remote Control's `runs_clear_all`).
pub async fn delete_all_runs_inner(
    app: &AppHandle,
    db: &Db,
    registry: &RunRegistry,
    project_id: &str,
) -> Result<u32, String> {
    use sqlx::Row;

    let rows = sqlx::query(
        "SELECT id FROM runs r \
         WHERE r.project_id = ? AND r.status != 'running' AND r.protected = 0 \
         AND NOT EXISTS ( \
             SELECT 1 FROM runs c WHERE c.id = r.conductor_run_id AND c.protected = 1 \
         )",
    )
        .bind(project_id)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;

    let conductor = app.try_state::<crate::conductor::ConductorState>();
    let mut deleted = 0u32;
    for row in &rows {
        let id: String = row.get("id");
        // A worker already removed with its session simply fails to load here.
        if let Ok(outcome) = delete_run_tree(
            db,
            registry,
            conductor.as_ref().map(|c| c.inner()),
            &id,
        )
        .await
        {
            deleted += outcome.deleted;
            prune_run_audit(db, &outcome.deleted_ids).await;
            for path in outcome.leftover_files {
                eprintln!("[delete_all_runs] could not remove transcript {path}");
            }
        }
    }
    if deleted > 0 {
        crate::slack_threads::emit_all_changed(app);
        crate::item_links::emit_changed(app, None);
        crate::remote::live_lists::emit_runs_changed(app);
    }
    Ok(deleted)
}

#[cfg(test)]
mod transcript_purge_tests {
    use super::{engine_transcript_targets, remove_paths};
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn claude_purge_covers_every_account_and_subagent_folder() {
        let root = std::env::temp_dir().join(format!("devdy_purge_{}", std::process::id()));
        let global = root.join("global").join("projects").join("-proj");
        let account = root.join("acct").join("projects").join("-proj");
        for dir in [&global, &account] {
            fs::create_dir_all(dir.join("sid-1").join("subagents")).unwrap();
            fs::write(dir.join("sid-1.jsonl"), "{}").unwrap();
            fs::write(dir.join("sid-1").join("subagents").join("a.jsonl"), "{}").unwrap();
            fs::write(dir.join("other.jsonl"), "{}").unwrap();
        }

        let targets = engine_transcript_targets(
            "claude",
            "sid-1",
            None,
            &[global.clone(), account.clone()],
            &[],
        );
        assert!(remove_paths(&targets).is_empty());
        for dir in [&global, &account] {
            assert!(!dir.join("sid-1.jsonl").exists());
            assert!(!dir.join("sid-1").exists());
            // Another session in the same store is untouched.
            assert!(dir.join("other.jsonl").exists());
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unsafe_session_id_only_targets_cached_path() {
        let dirs = [PathBuf::from("/tmp/x")];
        let targets =
            engine_transcript_targets("claude", "../..", Some("/tmp/x/t.jsonl"), &dirs, &[]);
        assert_eq!(targets, vec![PathBuf::from("/tmp/x/t.jsonl")]);
        assert!(engine_transcript_targets("claude", "", None, &dirs, &[]).is_empty());
    }
}
