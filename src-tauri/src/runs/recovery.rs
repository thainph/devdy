//! Power-loss recovery: runs the previous app session left `running` are
//! marked `interrupted` at startup (`db::reconcile_interrupted_runs`). This
//! module lists them, resumes a selection (each with a follow-up telling the
//! engine what happened) and dismisses the rest.
//!
//! The `*_inner` functions take concrete refs (no Tauri `State`) so the desktop
//! commands (`commands::recovery`), the Conductor and — later — Remote Control
//! Host actions share them.
//!
//! A conductor brings its workers along: resuming a conductor first
//! re-registers its session (as `ensure_conductor_launch` does for any
//! resume), resumes its interrupted workers under the worker cap, then resumes
//! the conductor with a message listing which workers were resumed and which
//! were not. Dismissing a conductor dismisses its interrupted workers.
//!
//! An interrupted conductor hears nothing of its workers (the wake path skips
//! it), so whatever resumes it — recovery, or the composer / History through
//! `resume_run_with` — its next message carries a report of every worker's
//! status read from the DB then ([`take_status_note`]).

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::Row;
use tauri::{AppHandle, Emitter, Manager};

use crate::conductor::ConductorState;
use crate::db::Db;
use crate::runs::RunRegistry;

/// The run status `reconcile_interrupted_runs` gives a run a crash left `running`.
pub const INTERRUPTED: &str = "interrupted";

/// Desktop event after a resume / dismiss changed the interrupted set.
pub const INTERRUPTED_CHANGED_EVENT: &str = "runs:interrupted_changed";

/// Engine-facing follow-up sent to every resumed run (English on purpose: it
/// goes to the model, not the user).
pub const RECOVERY_MESSAGE: &str =
    "Your previous session was interrupted by an unexpected shutdown \
(e.g. power loss). Check the current state first (git status, files you were editing, any \
half-finished command) and then continue the task.";

/// How long the git dirty probe of one working directory may take.
const GIT_DIRTY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Uncommitted changes in a run's working directory when it was listed.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GitDirty {
    /// Tracked files modified / added / deleted / renamed.
    pub changed: usize,
    /// Untracked files.
    pub untracked: usize,
}

/// One interrupted run, as `list_interrupted_runs` returns it.
#[derive(Debug, Clone, Serialize)]
pub struct InterruptedRun {
    pub run_id: String,
    pub project_id: String,
    pub project_name: String,
    /// Run title, else the issue/PR title, else None (the UI falls back to the type).
    pub title: Option<String>,
    /// `session` | `analyze_issue` | `review_pr` | …
    pub run_type: String,
    pub ref_number: Option<i64>,
    /// `claude` | `codex`.
    pub engine: String,
    pub model: Option<String>,
    /// The run's own worktree, when it has one.
    pub worktree_path: Option<String>,
    /// Where the run works: its worktree, else the project path.
    pub cwd: String,
    /// When the interruption was noticed (the run's `finished_at`).
    pub interrupted_at: Option<String>,
    pub started_at: Option<String>,
    /// Has a CLI session to resume (Claude/Codex with a captured session id).
    pub resumable: bool,
    /// `conductor` | `worker` | None.
    pub role: Option<String>,
    /// The conductor this run is a worker of.
    pub conductor_run_id: Option<String>,
    /// Interrupted workers of this run (when it is a conductor).
    pub worker_ids: Vec<String>,
    /// None when git is unavailable, the cwd is not a repository, or the probe
    /// timed out.
    pub git: Option<GitDirty>,
}

/// What happened to one run of a `resume_interrupted_runs` call.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResumeOutcome {
    Resumed,
    /// No CLI session to resume (no session id / unsupported engine).
    NotResumable,
    /// Not (or no longer) interrupted: already resumed, dismissed, deleted.
    NotInterrupted,
    /// A worker left stopped because its conductor's worker cap is full.
    CapReached,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResumeResult {
    pub run_id: String,
    pub outcome: ResumeOutcome,
    /// Set for a worker resumed (or not) as part of its conductor.
    pub conductor_run_id: Option<String>,
    /// The resume error, for `failed`.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ResumeReport {
    pub results: Vec<ResumeResult>,
}

// ---- Pure selection logic ------------------------------------------------------

/// One unit of a resume: a run, plus — for a conductor — its interrupted workers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeGroup {
    pub lead: String,
    /// Interrupted workers with a session to resume.
    pub workers: Vec<String>,
    /// Interrupted workers without one (reported to the conductor).
    pub workers_not_resumable: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResumePlan {
    pub groups: Vec<ResumeGroup>,
    pub not_resumable: Vec<String>,
    pub not_interrupted: Vec<String>,
}

/// Turn a selection into what to resume. Selecting a conductor brings all its
/// interrupted workers (selected or not); a worker selected without its
/// conductor is resumed on its own; ids not interrupted any more are reported.
/// A conductor without a session can't carry its workers: they are resumed
/// on their own instead. Order follows the selection; duplicates are dropped.
pub fn plan_resume(rows: &[InterruptedRun], selected: &[String]) -> ResumePlan {
    let by_id: HashMap<&str, &InterruptedRun> =
        rows.iter().map(|r| (r.run_id.as_str(), r)).collect();
    let chosen: HashSet<&str> = selected.iter().map(String::as_str).collect();
    // Conductors that will carry their workers.
    let carriers: HashSet<&str> = selected
        .iter()
        .filter_map(|id| by_id.get(id.as_str()))
        .filter(|r| r.resumable && !r.worker_ids.is_empty())
        .map(|r| r.run_id.as_str())
        .collect();
    let mut plan = ResumePlan::default();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut ids: Vec<&str> = Vec::new();
    for id in selected {
        let id = id.as_str();
        ids.push(id);
        // A non-resumable conductor's workers go on their own.
        if let Some(r) = by_id.get(id) {
            if !r.resumable {
                ids.extend(r.worker_ids.iter().map(String::as_str));
            }
        }
    }
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        let Some(row) = by_id.get(id) else {
            if chosen.contains(id) {
                plan.not_interrupted.push(id.to_string());
            }
            continue;
        };
        if row
            .conductor_run_id
            .as_deref()
            .is_some_and(|c| carriers.contains(c))
        {
            continue; // resumed with its conductor
        }
        if !row.resumable {
            plan.not_resumable.push(id.to_string());
            continue;
        }
        let (mut workers, mut workers_not_resumable) = (Vec::new(), Vec::new());
        if carriers.contains(id) {
            for w in &row.worker_ids {
                seen.insert(w.as_str());
                match by_id.get(w.as_str()) {
                    Some(wr) if wr.resumable => workers.push(w.clone()),
                    Some(_) => workers_not_resumable.push(w.clone()),
                    None => {}
                }
            }
        }
        plan.groups.push(ResumeGroup {
            lead: id.to_string(),
            workers,
            workers_not_resumable,
        });
    }
    plan
}

/// The runs a dismiss of `selected` marks: each selected interrupted run, plus
/// the interrupted workers of a selected conductor. Deduplicated, in order.
pub fn dismiss_targets(rows: &[InterruptedRun], selected: &[String]) -> Vec<String> {
    let by_id: HashMap<&str, &InterruptedRun> =
        rows.iter().map(|r| (r.run_id.as_str(), r)).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in selected {
        let Some(row) = by_id.get(id.as_str()) else {
            continue;
        };
        for target in std::iter::once(&row.run_id).chain(row.worker_ids.iter()) {
            if by_id.contains_key(target.as_str()) && seen.insert(target.clone()) {
                out.push(target.clone());
            }
        }
    }
    out
}

/// The follow-up a resumed conductor gets: the recovery message plus what
/// happened to its workers. Empty lists are left out.
pub fn conductor_message(results: &[ResumeResult]) -> String {
    let list = |outcome: ResumeOutcome| -> Vec<&str> {
        results
            .iter()
            .filter(|r| r.outcome == outcome)
            .map(|r| r.run_id.as_str())
            .collect()
    };
    let (resumed, not_resumable, capped, failed) = (
        list(ResumeOutcome::Resumed),
        list(ResumeOutcome::NotResumable),
        list(ResumeOutcome::CapReached),
        list(ResumeOutcome::Failed),
    );
    if results.is_empty() {
        return RECOVERY_MESSAGE.to_string();
    }
    let mut msg =
        format!("{RECOVERY_MESSAGE}\n\nYour workers were interrupted by the same shutdown.");
    if !resumed.is_empty() {
        msg.push_str(&format!(
            "\n- Resumed (told to check their state and continue): {}",
            resumed.join(", ")
        ));
    }
    if !not_resumable.is_empty() {
        msg.push_str(&format!(
            "\n- Not resumable (no saved session; spawn a new worker if the work is still needed): {}",
            not_resumable.join(", ")
        ));
    }
    if !capped.is_empty() {
        msg.push_str(&format!(
            "\n- Not resumed (worker cap reached; resume them with session_send when a slot frees up): {}",
            capped.join(", ")
        ));
    }
    if !failed.is_empty() {
        msg.push_str(&format!(
            "\n- Failed to resume (try session_send, or spawn a new worker): {}",
            failed.join(", ")
        ));
    }
    msg
}

/// One worker of a conductor, as [`worker_status_note`] reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerStatus {
    pub run_id: String,
    pub title: Option<String>,
    pub status: String,
    pub finished_at: Option<String>,
}

/// Whether timestamp `a` is later than `b` (RFC 3339 compared as instants,
/// anything else as text).
fn later_than(a: &str, b: &str) -> bool {
    match (
        chrono::DateTime::parse_from_rfc3339(a),
        chrono::DateTime::parse_from_rfc3339(b),
    ) {
        (Ok(a), Ok(b)) => a > b,
        _ => a > b,
    }
}

/// What an interrupted conductor is told about its workers when it is resumed,
/// whatever resumed it: every worker with its current status, and the ones
/// that finished or changed since it was interrupted (`interrupted_at`) — it
/// heard nothing of them meanwhile, the wake path skips interrupted
/// conductors. None when it has no workers.
pub fn worker_status_note(
    workers: &[WorkerStatus],
    interrupted_at: Option<&str>,
) -> Option<String> {
    if workers.is_empty() {
        return None;
    }
    let changed: Vec<&str> = workers
        .iter()
        .filter(|w| {
            w.status != INTERRUPTED
                && (w.status == "running"
                    || match (w.finished_at.as_deref(), interrupted_at) {
                        (Some(f), Some(at)) => later_than(f, at),
                        (Some(_), None) => true,
                        (None, _) => false,
                    })
        })
        .map(|w| w.run_id.as_str())
        .collect();
    let mut note = String::from("[Devdy] Your workers while you were interrupted (you were not notified of their progress):");
    for w in workers {
        match w.title.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(t) => note.push_str(&format!("\n- {} ({}): {}", w.run_id, t.trim(), w.status)),
            None => note.push_str(&format!("\n- {}: {}", w.run_id, w.status)),
        }
    }
    if !changed.is_empty() {
        note.push_str(&format!(
            "\nFinished or changed since you were interrupted: {}",
            changed.join(", ")
        ));
    }
    note.push_str("\nUse session_list / session_read to check on them before continuing.");
    Some(note)
}

/// [`worker_status_note`] for `conductor_run_id`, read from the DB now.
pub async fn conductor_status_note(
    db: &Db,
    conductor_run_id: &str,
    interrupted_at: Option<&str>,
) -> Option<String> {
    let rows = sqlx::query(
        "SELECT id, COALESCE(NULLIF(TRIM(title), ''), NULLIF(TRIM(ref_title), '')) AS title, status, finished_at
         FROM runs WHERE conductor_run_id = ? AND role = 'worker' ORDER BY created_at, id",
    )
    .bind(conductor_run_id)
    .fetch_all(db)
    .await
    .ok()?;
    let workers: Vec<WorkerStatus> = rows
        .into_iter()
        .map(|r| WorkerStatus {
            run_id: r.get("id"),
            title: r.get("title"),
            status: r.get("status"),
            finished_at: r.get("finished_at"),
        })
        .collect();
    worker_status_note(&workers, interrupted_at)
}

/// Conductors resumed out of `interrupted` whose next message has not gone
/// out yet, with when they were interrupted. Every resume path records here
/// (`commands::runs::resume_run_with`) and `send_user_message_inner` appends
/// the worker status report to that next message — recovery's own message,
/// or what the user typed in the composer.
static PENDING_STATUS_NOTES: std::sync::Mutex<Option<HashMap<String, Option<String>>>> =
    std::sync::Mutex::new(None);

/// Remember that `run_id` was just resumed out of `interrupted` at `interrupted_at`.
pub fn note_resumed_from_interrupted(run_id: &str, interrupted_at: Option<String>) {
    if let Ok(mut map) = PENDING_STATUS_NOTES.lock() {
        map.get_or_insert_with(HashMap::new)
            .insert(run_id.to_string(), interrupted_at);
    }
}

/// The worker status report owed to `run_id`'s next message, if it was resumed
/// out of `interrupted` and has workers. Taken once.
pub async fn take_status_note(db: &Db, run_id: &str) -> Option<String> {
    let pending = PENDING_STATUS_NOTES.lock().ok()?.as_mut()?.remove(run_id)?;
    conductor_status_note(db, run_id, pending.as_deref()).await
}

/// Parse `git status --porcelain` into counts.
fn parse_dirty(porcelain: &str) -> GitDirty {
    let mut dirty = GitDirty {
        changed: 0,
        untracked: 0,
    };
    for line in porcelain.lines().filter(|l| l.len() > 2) {
        if line.starts_with("??") {
            dirty.untracked += 1;
        } else {
            dirty.changed += 1;
        }
    }
    dirty
}

// ---- DB-backed operations ------------------------------------------------------

/// Every interrupted run, newest interruption first, with the git state of
/// each distinct working directory (probed concurrently, best-effort).
pub async fn list_interrupted_runs_inner(db: &Db) -> Result<Vec<InterruptedRun>, String> {
    let mut rows = interrupted_rows(db).await?;
    let mut probes = tokio::task::JoinSet::new();
    let cwds: HashSet<String> = rows.iter().map(|r| r.cwd.clone()).collect();
    for cwd in cwds {
        probes.spawn(async move {
            let out = if std::path::Path::new(&cwd).is_dir() {
                crate::remote::forwarder::git_probe(
                    &cwd,
                    &["status", "--porcelain"],
                    GIT_DIRTY_TIMEOUT,
                )
                .await
            } else {
                None
            };
            (cwd, out.map(|o| parse_dirty(&o)))
        });
    }
    let mut dirty: HashMap<String, GitDirty> = HashMap::new();
    while let Some(done) = probes.join_next().await {
        if let Ok((cwd, Some(d))) = done {
            dirty.insert(cwd, d);
        }
    }
    for r in &mut rows {
        r.git = dirty.get(&r.cwd).cloned();
    }
    Ok(rows)
}

/// [`list_interrupted_runs_inner`] without the git probe.
pub async fn interrupted_rows(db: &Db) -> Result<Vec<InterruptedRun>, String> {
    let rows = sqlx::query(
        "SELECT r.id, r.project_id, p.name AS project_name, COALESCE(NULLIF(TRIM(r.title), ''), NULLIF(TRIM(r.ref_title), '')) AS title,
                r.type, r.ref_number, r.engine, r.model, r.worktree_path, COALESCE(r.worktree_path, p.path) AS cwd,
                r.finished_at, r.started_at, r.session_id, r.role, r.conductor_run_id
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.status = 'interrupted'
         ORDER BY r.finished_at DESC, r.id",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let mut out: Vec<InterruptedRun> = rows
        .into_iter()
        .map(|row| {
            let engine: String = row.get("engine");
            let session_id: Option<String> = row.get("session_id");
            let resumable = matches!(engine.as_str(), "claude" | "codex")
                && session_id.as_deref().is_some_and(|s| !s.trim().is_empty());
            InterruptedRun {
                run_id: row.get("id"),
                project_id: row.get("project_id"),
                project_name: row.get("project_name"),
                title: row.get("title"),
                run_type: row.get("type"),
                ref_number: row.get("ref_number"),
                engine,
                model: row.get("model"),
                worktree_path: row.get("worktree_path"),
                cwd: row.get("cwd"),
                interrupted_at: row.get("finished_at"),
                started_at: row.get("started_at"),
                resumable,
                role: row.get("role"),
                conductor_run_id: row
                    .get::<Option<String>, _>("conductor_run_id")
                    .filter(|c| !c.trim().is_empty()),
                worker_ids: Vec::new(),
                git: None,
            }
        })
        .collect();
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    for r in &out {
        if let Some(c) = &r.conductor_run_id {
            children
                .entry(c.clone())
                .or_default()
                .push(r.run_id.clone());
        }
    }
    for r in &mut out {
        if let Some(ws) = children.remove(&r.run_id) {
            r.worker_ids = ws;
        }
    }
    Ok(out)
}

/// Mark the selected interrupted runs (and the interrupted workers of selected
/// conductors) `cancelled`, as a user stop would have; their conductor
/// sessions close the same way. Returns the dismissed run ids.
pub async fn dismiss_interrupted_runs_inner(
    db: &Db,
    run_ids: &[String],
) -> Result<Vec<String>, String> {
    // Not while a recovery is resuming these runs; the rows (and each update,
    // `AND status = 'interrupted'`) are read under the lock, so a run taken up
    // meanwhile is skipped.
    let _recovery = RECOVERY_LOCK.lock().await;
    let rows = interrupted_rows(db).await?;
    let targets = dismiss_targets(&rows, run_ids);
    let mut dismissed = Vec::new();
    for id in targets {
        let n = sqlx::query(
            "UPDATE runs SET status = 'cancelled' WHERE id = ? AND status = 'interrupted'",
        )
        .bind(&id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();
        sqlx::query("UPDATE conductor_sessions SET status = 'cancelled' WHERE id = ? AND status = 'interrupted'")
            .bind(&id)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
        if n > 0 {
            dismissed.push(id);
        }
    }
    Ok(dismissed)
}

/// Resume the selected interrupted runs (see [`plan_resume`]), each with
/// [`RECOVERY_MESSAGE`]; a conductor's message also lists its workers'
/// outcomes. Never fails as a whole: per-run outcomes are in the report.
pub async fn resume_interrupted_runs_inner(
    app: &AppHandle,
    db: &Db,
    registry: &RunRegistry,
    conductor: &ConductorState,
    run_ids: &[String],
) -> Result<ResumeReport, String> {
    // One recovery at a time: a second call for the same runs (a double click,
    // the phone and the desktop together) waits, then finds them no longer
    // interrupted and says so — it never builds a conductor message out of
    // workers the first call already took up.
    let _recovery = RECOVERY_LOCK.lock().await;
    let rows = interrupted_rows(db).await?;
    let by_id: HashMap<&str, &InterruptedRun> =
        rows.iter().map(|r| (r.run_id.as_str(), r)).collect();
    let plan = plan_resume(&rows, run_ids);
    let mut report = ResumeReport::default();
    let result = |run_id: &str,
                  (outcome, error): (ResumeOutcome, Option<String>),
                  conductor_run_id: Option<&str>| ResumeResult {
        run_id: run_id.to_string(),
        outcome,
        conductor_run_id: conductor_run_id.map(str::to_string),
        error,
    };
    for id in &plan.not_interrupted {
        report
            .results
            .push(result(id, (ResumeOutcome::NotInterrupted, None), None));
    }
    for id in &plan.not_resumable {
        report
            .results
            .push(result(id, (ResumeOutcome::NotResumable, None), None));
    }

    for group in plan.groups {
        let lead = group.lead.as_str();
        if group.workers.is_empty() && group.workers_not_resumable.is_empty() {
            // A worker resumed without its conductor still counts against
            // that conductor's worker cap.
            let parent = by_id.get(lead).and_then(|r| r.conductor_run_id.as_deref());
            let outcome = match parent {
                Some(parent) => {
                    let _start_guard = conductor.lock_worker_start().await;
                    if worker_slot_free(db, conductor, parent).await {
                        resume_if_interrupted(app, db, registry, lead, RECOVERY_MESSAGE.to_string())
                            .await
                    } else {
                        (ResumeOutcome::CapReached, None)
                    }
                }
                None => {
                    resume_if_interrupted(app, db, registry, lead, RECOVERY_MESSAGE.to_string())
                        .await
                }
            };
            report.results.push(result(lead, outcome, None));
            continue;
        }
        // Register the conductor's session (and token) before its workers run.
        // Its run stays `interrupted` until it is resumed last, so a worker that
        // finishes meanwhile does not wake it (the wake path skips interrupted
        // conductors): it always gets the recovery message, and its message
        // tells it to check on workers that may already be done.
        let launch =
            match crate::conductor::commands::ensure_conductor_launch(db, conductor, lead).await {
                Ok(Some(launch)) => launch,
                Ok(None) => {
                    report.results.push(result(
                        lead,
                        (ResumeOutcome::Failed, Some("not a conductor".to_string())),
                        None,
                    ));
                    continue;
                }
                Err(e) => {
                    report
                        .results
                        .push(result(lead, (ResumeOutcome::Failed, Some(e)), None));
                    continue;
                }
            };
        let mut worker_results = Vec::new();
        for w in &group.workers {
            let _start_guard = conductor.lock_worker_start().await;
            let running = running_workers(db, lead).await.unwrap_or(0);
            let outcome = if running >= launch.max_workers {
                (ResumeOutcome::CapReached, None)
            } else {
                resume_if_interrupted(app, db, registry, w, RECOVERY_MESSAGE.to_string()).await
            };
            worker_results.push(result(w, outcome, Some(lead)));
        }
        for w in &group.workers_not_resumable {
            worker_results.push(result(w, (ResumeOutcome::NotResumable, None), Some(lead)));
        }
        let msg = conductor_message(&worker_results);
        let outcome = resume_if_interrupted(app, db, registry, lead, msg).await;
        report.results.push(result(lead, outcome, None));
        report.results.extend(worker_results);
    }
    notify_changed(app);
    Ok(report)
}

/// A clean quit (`procs::quit::stop_app_sidecars`): the runs it is about to
/// stop are marked `cancelled` — as a user stop — with their conductor
/// sessions, so only a crash or power loss leaves `running` rows for the next
/// launch to mark `interrupted`. Only the given (live) runs: another Devdy
/// build sharing the DB keeps its own.
pub async fn mark_quit_cancelled(db: &Db, run_ids: &[String]) -> Result<u64, String> {
    // Quit must not hang on a busy DB: past this, the next launch just sees
    // these runs as interrupted.
    tokio::time::timeout(QUIT_MARK_TIMEOUT, mark_cancelled(db, run_ids))
        .await
        .map_err(|_| "timed out".to_string())?
}

const QUIT_MARK_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);

async fn mark_cancelled(db: &Db, run_ids: &[String]) -> Result<u64, String> {
    let now = chrono::Utc::now().to_rfc3339();
    let mut n = 0;
    for id in run_ids {
        n += sqlx::query(
            "UPDATE runs SET status = 'cancelled', finished_at = COALESCE(finished_at, ?) WHERE id = ? AND status = 'running'",
        )
        .bind(&now)
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();
        sqlx::query(
            "UPDATE conductor_sessions SET status = 'cancelled', finished_at = COALESCE(finished_at, ?) WHERE id = ? AND status = 'running'",
        )
        .bind(&now)
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(n)
}

/// Serializes [`resume_interrupted_runs_inner`] and [`dismiss_interrupted_runs_inner`].
static RECOVERY_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A resume's outcome: a run another path took up meanwhile (already active)
/// is not interrupted any more, not a failure.
pub fn classify(r: Result<(), String>) -> (ResumeOutcome, Option<String>) {
    match r {
        Ok(()) => (ResumeOutcome::Resumed, None),
        Err(e) if crate::commands::runs::is_already_active(&e) => {
            (ResumeOutcome::NotInterrupted, None)
        }
        Err(e) => (ResumeOutcome::Failed, Some(e)),
    }
}

/// Resume `run_id` with `message` if it is still `interrupted` (another path —
/// the composer, a session_send — may have taken it up since it was listed).
async fn resume_if_interrupted(
    app: &AppHandle,
    db: &Db,
    registry: &RunRegistry,
    run_id: &str,
    message: String,
) -> (ResumeOutcome, Option<String>) {
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    if status.as_deref() != Some(INTERRUPTED) {
        return (ResumeOutcome::NotInterrupted, None);
    }
    classify(resume_one(app, db, registry, run_id, message).await)
}

/// Whether `conductor_run_id` has a free worker slot (its live cap, else the
/// persisted one, else the default).
async fn worker_slot_free(db: &Db, conductor: &ConductorState, conductor_run_id: &str) -> bool {
    let max = match conductor.session(conductor_run_id) {
        Some(s) => s.max_workers,
        None => {
            sqlx::query_scalar::<_, i64>("SELECT max_workers FROM conductor_sessions WHERE id = ?")
                .bind(conductor_run_id)
                .fetch_optional(db)
                .await
                .ok()
                .flatten()
                .map(|m| m.max(1) as usize)
                .unwrap_or(crate::conductor::DEFAULT_MAX_WORKERS)
        }
    };
    running_workers(db, conductor_run_id).await.unwrap_or(0) < max
}

/// Tell the desktop (and Remote Control's run list) the interrupted set changed.
pub fn notify_changed(app: &AppHandle) {
    let _ = app.emit(INTERRUPTED_CHANGED_EVENT, ());
    crate::remote::live_lists::emit_runs_changed(app);
}

async fn running_workers(db: &Db, conductor_run_id: &str) -> Result<usize, String> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM runs WHERE conductor_run_id = ? AND role = 'worker' AND status = 'running'",
    )
    .bind(conductor_run_id)
    .fetch_one(db)
    .await
    .map(|n| n.max(0) as usize)
    .map_err(|e| e.to_string())
}

/// Resume one run and send it `message` — the Conductor's follow-up path
/// (`resume_run_with` then `send_user_message_inner`). Counts as user activity.
async fn resume_one(
    app: &AppHandle,
    db: &Db,
    registry: &RunRegistry,
    run_id: &str,
    message: String,
) -> Result<(), String> {
    crate::commands::runs::resume_run_with(
        app.clone(),
        app.state::<Db>(),
        app.state::<RunRegistry>(),
        run_id.to_string(),
        None,
        None,
        true,
    )
    .await?;
    crate::commands::runs::send_user_message_inner(
        app,
        db,
        registry,
        crate::commands::runs::SendUserMessagePayload {
            run_id: run_id.to_string(),
            content: message,
            images: Vec::new(),
            override_budget: false,
            resume_permission_mode: None,
        },
        true,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::SqlitePool;

    fn run(id: &str, resumable: bool, conductor: Option<&str>, workers: &[&str]) -> InterruptedRun {
        InterruptedRun {
            run_id: id.into(),
            project_id: "p1".into(),
            project_name: "P".into(),
            title: None,
            run_type: "session".into(),
            ref_number: None,
            engine: "claude".into(),
            model: None,
            worktree_path: None,
            cwd: "/tmp".into(),
            interrupted_at: None,
            started_at: None,
            resumable,
            role: None,
            conductor_run_id: conductor.map(Into::into),
            worker_ids: workers.iter().map(|w| w.to_string()).collect(),
            git: None,
        }
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn rows() -> Vec<InterruptedRun> {
        vec![
            run("c", true, None, &["w1", "w2", "w3"]),
            run("w1", true, Some("c"), &[]),
            run("w2", false, Some("c"), &[]),
            run("w3", true, Some("c"), &[]),
            run("solo", true, None, &[]),
            run("dead", false, None, &[]),
            run("orphan", true, Some("gone"), &[]),
        ]
    }

    #[test]
    fn a_selected_conductor_brings_its_workers() {
        let plan = plan_resume(&rows(), &ids(&["c", "w1", "solo"]));
        assert_eq!(
            plan.groups,
            vec![
                ResumeGroup {
                    lead: "c".into(),
                    workers: ids(&["w1", "w3"]),
                    workers_not_resumable: ids(&["w2"])
                },
                ResumeGroup {
                    lead: "solo".into(),
                    workers: vec![],
                    workers_not_resumable: vec![]
                },
            ]
        );
        assert!(plan.not_resumable.is_empty());
    }

    #[test]
    fn a_worker_without_its_conductor_resumes_alone() {
        let plan = plan_resume(&rows(), &ids(&["w3", "orphan", "w2"]));
        let leads: Vec<&str> = plan.groups.iter().map(|g| g.lead.as_str()).collect();
        assert_eq!(leads, ["w3", "orphan"]);
        assert!(plan.groups.iter().all(|g| g.workers.is_empty()));
        assert_eq!(plan.not_resumable, ids(&["w2"]));
    }

    #[test]
    fn unknown_and_unresumable_are_reported_once() {
        let plan = plan_resume(&rows(), &ids(&["dead", "gone-run", "dead", "solo", "solo"]));
        assert_eq!(plan.not_resumable, ids(&["dead"]));
        assert_eq!(plan.not_interrupted, ids(&["gone-run"]));
        assert_eq!(plan.groups.len(), 1);
    }

    #[test]
    fn an_unresumable_conductor_lets_its_workers_go_alone() {
        let rows = vec![
            run("c", false, None, &["w1", "w2"]),
            run("w1", true, Some("c"), &[]),
            run("w2", false, Some("c"), &[]),
        ];
        let plan = plan_resume(&rows, &ids(&["c"]));
        assert_eq!(plan.not_resumable, ids(&["c", "w2"]));
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].lead, "w1");
    }

    #[test]
    fn dismissing_a_conductor_dismisses_its_workers() {
        assert_eq!(
            dismiss_targets(&rows(), &ids(&["c", "w1", "nope", "solo"])),
            ids(&["c", "w1", "w2", "w3", "solo"])
        );
        assert_eq!(dismiss_targets(&rows(), &ids(&["w2"])), ids(&["w2"]));
    }

    #[test]
    fn the_conductor_message_lists_worker_outcomes() {
        let r = |id: &str, outcome| ResumeResult {
            run_id: id.into(),
            outcome,
            conductor_run_id: Some("c".into()),
            error: None,
        };
        let msg = conductor_message(&[
            r("w1", ResumeOutcome::Resumed),
            r("w3", ResumeOutcome::Resumed),
            r("w2", ResumeOutcome::NotResumable),
            r("w4", ResumeOutcome::CapReached),
        ]);
        assert!(msg.starts_with(RECOVERY_MESSAGE));
        assert!(msg.contains("Resumed (told to check their state and continue): w1, w3"));
        assert!(msg.contains(
            "Not resumable (no saved session; spawn a new worker if the work is still needed): w2"
        ));
        assert!(msg.contains("worker cap reached"));
        assert!(!msg.contains("Failed"));
        assert_eq!(conductor_message(&[]), RECOVERY_MESSAGE);
    }

    #[test]
    fn the_worker_report_lists_every_worker_and_what_changed() {
        let w = |id: &str, status: &str, finished: Option<&str>| WorkerStatus {
            run_id: id.into(),
            title: Some(format!("t {id}")),
            status: status.into(),
            finished_at: finished.map(Into::into),
        };
        assert_eq!(worker_status_note(&[], Some("2026-12-20T10:00:00Z")), None);
        let note = worker_status_note(
            &[
                w("old", "done", Some("2026-12-20T09:00:00Z")),
                w("late", "done", Some("2026-12-20T11:00:00+01:00")),
                w("after", "failed", Some("2026-12-20T10:30:00Z")),
                w("live", "running", None),
                w("still", "interrupted", Some("2026-12-20T10:00:00Z")),
            ],
            Some("2026-12-20T10:00:00Z"),
        )
        .unwrap();
        assert!(note.contains("- old (t old): done"));
        assert!(note.contains("- still (t still): interrupted"));
        // 11:00+01:00 is 10:00Z: not after the interruption.
        assert!(
            note.contains("Finished or changed since you were interrupted: after, live"),
            "{note}"
        );
        assert!(note.contains("session_list / session_read"));
    }

    #[tokio::test]
    async fn a_resumed_interrupted_conductor_gets_its_workers_status_once() {
        let db = setup().await;
        // A worker finished while the conductor was interrupted (its wake was skipped).
        sqlx::query("UPDATE runs SET status = 'done', finished_at = '2026-01-05' WHERE id = 'w1'")
            .execute(&db)
            .await
            .unwrap();
        // The conductor's own resume failed: nothing recorded, it stays interrupted.
        assert_eq!(take_status_note(&db, "c").await, None);
        // The next resume (recovery or the composer) records it; its next message
        // carries every worker's status from the DB.
        note_resumed_from_interrupted("c", Some("2026-01-02".into()));
        let note = take_status_note(&db, "c").await.expect("a report");
        assert!(note.contains("- w1 (title w1): done"));
        assert!(note.contains("- w2 (title w2): interrupted"));
        assert!(note.contains("- w-done (title w-done): done"));
        assert!(
            note.contains("Finished or changed since you were interrupted: w1\n"),
            "{note}"
        );
        assert_eq!(take_status_note(&db, "c").await, None, "taken once");
        // A run without workers gets no report.
        note_resumed_from_interrupted("solo", None);
        assert_eq!(take_status_note(&db, "solo").await, None);
    }

    #[tokio::test]
    async fn dismiss_waits_for_a_recovery_and_skips_what_it_took_up() {
        let db = setup().await;
        let guard = RECOVERY_LOCK.lock().await;
        let task = tokio::spawn({
            let db = db.clone();
            async move {
                dismiss_interrupted_runs_inner(&db, &ids(&["c"]))
                    .await
                    .unwrap()
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(
            !task.is_finished(),
            "dismiss waits for the recovery in progress"
        );
        // Meanwhile the recovery resumed w1.
        sqlx::query("UPDATE runs SET status = 'running' WHERE id = 'w1'")
            .execute(&db)
            .await
            .unwrap();
        drop(guard);
        assert_eq!(task.await.unwrap(), ids(&["c", "w2"]));
        let w1: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = 'w1'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(w1, "running");
    }

    #[test]
    fn porcelain_counts_changed_and_untracked() {
        assert_eq!(
            parse_dirty(" M a.rs\n?? b.rs\nA  c.rs\n?? d/\n"),
            GitDirty {
                changed: 2,
                untracked: 2
            }
        );
        assert_eq!(
            parse_dirty(""),
            GitDirty {
                changed: 0,
                untracked: 0
            }
        );
    }

    async fn setup() -> Db {
        let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'Proj', '/tmp/p1', 'x')")
            .execute(&pool)
            .await
            .unwrap();
        for (id, status, session, role, parent, finished) in [
            (
                "c",
                "interrupted",
                Some("s-c"),
                Some("conductor"),
                None,
                "2026-01-02",
            ),
            (
                "w1",
                "interrupted",
                Some("s-w1"),
                Some("worker"),
                Some("c"),
                "2026-01-02",
            ),
            (
                "w2",
                "interrupted",
                None,
                Some("worker"),
                Some("c"),
                "2026-01-02",
            ),
            (
                "w-done",
                "done",
                Some("s-done"),
                Some("worker"),
                Some("c"),
                "2026-01-01",
            ),
            ("solo", "interrupted", Some(" "), None, None, "2026-01-03"),
            (
                "other",
                "cancelled",
                Some("s-other"),
                None,
                None,
                "2026-01-01",
            ),
        ] {
            sqlx::query(
                "INSERT INTO runs (id, project_id, type, status, engine, created_at, finished_at, session_id, role, conductor_run_id, title)
                 VALUES (?, 'p1', 'session', ?, 'claude', 'c', ?, ?, ?, ?, ?)",
            )
            .bind(id)
            .bind(status)
            .bind(finished)
            .bind(session)
            .bind(role)
            .bind(parent)
            .bind(format!("title {id}"))
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query("INSERT INTO conductor_sessions (id, project_id, status, created_at) VALUES ('c', 'p1', 'interrupted', 'c')")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    #[tokio::test]
    async fn a_clean_quit_cancels_only_the_live_runs_and_their_sessions() {
        let db = setup().await;
        for (id, status) in [("live", "running"), ("other-build", "running")] {
            sqlx::query("INSERT INTO runs (id, project_id, type, status, engine, created_at) VALUES (?, 'p1', 'session', ?, 'claude', 'c')")
                .bind(id)
                .bind(status)
                .execute(&db)
                .await
                .unwrap();
            sqlx::query("INSERT INTO conductor_sessions (id, project_id, status, created_at) VALUES (?, 'p1', 'running', 'c')")
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        let n = mark_quit_cancelled(&db, &ids(&["live", "solo"]))
            .await
            .unwrap();
        assert_eq!(n, 1, "an interrupted run named by mistake is left alone");
        let status = |table: &'static str, id: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, String>(&format!("SELECT status FROM {table} WHERE id = ?"))
                    .bind(id)
                    .fetch_one(&db)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(status("runs", "live").await, "cancelled");
        assert_eq!(status("conductor_sessions", "live").await, "cancelled");
        assert_eq!(
            status("runs", "other-build").await,
            "running",
            "not this app's live run"
        );
        assert_eq!(status("runs", "solo").await, "interrupted");
        // The next launch then has nothing of this session to call interrupted.
        let left: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM runs WHERE id = 'live' AND status = 'running'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn a_run_taken_up_elsewhere_is_not_a_failure() {
        assert_eq!(classify(Ok(())), (ResumeOutcome::Resumed, None));
        assert_eq!(
            classify(Err(format!(
                "{} (resume under way)",
                crate::commands::runs::RUN_ALREADY_ACTIVE
            ))),
            (ResumeOutcome::NotInterrupted, None)
        );
        assert_eq!(
            classify(Err("boom".into())),
            (ResumeOutcome::Failed, Some("boom".into()))
        );
    }

    #[tokio::test]
    async fn the_wake_path_sees_an_interrupted_conductor() {
        let db = setup().await;
        assert!(crate::conductor::tools::conductor_is_interrupted(&db, "c").await);
        sqlx::query("UPDATE runs SET status = 'running' WHERE id = 'c'")
            .execute(&db)
            .await
            .unwrap();
        assert!(!crate::conductor::tools::conductor_is_interrupted(&db, "c").await);
        assert!(!crate::conductor::tools::conductor_is_interrupted(&db, "missing").await);
    }

    #[tokio::test]
    async fn a_worker_resumed_alone_respects_its_conductors_cap() {
        let db = setup().await;
        let cst = ConductorState::new();
        sqlx::query("UPDATE conductor_sessions SET max_workers = 1 WHERE id = 'c'")
            .execute(&db)
            .await
            .unwrap();
        assert!(
            worker_slot_free(&db, &cst, "c").await,
            "no worker running yet"
        );
        sqlx::query("UPDATE runs SET status = 'running' WHERE id = 'w-done'")
            .execute(&db)
            .await
            .unwrap();
        assert!(
            !worker_slot_free(&db, &cst, "c").await,
            "the one slot is taken"
        );
        // No session row: the default cap applies.
        assert!(worker_slot_free(&db, &cst, "unknown").await);
    }

    #[tokio::test]
    async fn lists_interrupted_runs_with_their_workers() {
        let db = setup().await;
        let rows = interrupted_rows(&db).await.unwrap();
        let got: Vec<(&str, bool, Vec<String>)> = rows
            .iter()
            .map(|r| (r.run_id.as_str(), r.resumable, r.worker_ids.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("solo", false, vec![]),
                ("c", true, ids(&["w1", "w2"])),
                ("w1", true, vec![]),
                ("w2", false, vec![]),
            ]
        );
        assert_eq!(rows[1].project_name, "Proj");
        assert_eq!(rows[1].title.as_deref(), Some("title c"));
        assert_eq!(rows[2].conductor_run_id.as_deref(), Some("c"));
    }

    #[tokio::test]
    async fn dismiss_cancels_the_conductor_its_workers_and_its_session() {
        let db = setup().await;
        let dismissed = dismiss_interrupted_runs_inner(&db, &ids(&["c", "other"]))
            .await
            .unwrap();
        assert_eq!(dismissed, ids(&["c", "w1", "w2"]));
        let statuses: Vec<(String, String)> =
            sqlx::query_as("SELECT id, status FROM runs ORDER BY id")
                .fetch_all(&db)
                .await
                .unwrap();
        let get = |id: &str| statuses.iter().find(|(i, _)| i == id).unwrap().1.clone();
        assert_eq!(
            (get("c"), get("w1"), get("w2")),
            ("cancelled".into(), "cancelled".into(), "cancelled".into())
        );
        assert_eq!(get("solo"), "interrupted");
        assert_eq!(get("w-done"), "done");
        let session: String =
            sqlx::query_scalar("SELECT status FROM conductor_sessions WHERE id = 'c'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(session, "cancelled");
        let finished: Option<String> =
            sqlx::query_scalar("SELECT finished_at FROM runs WHERE id = 'c'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(
            finished.as_deref(),
            Some("2026-01-02"),
            "dismiss keeps when it stopped"
        );
    }
}
