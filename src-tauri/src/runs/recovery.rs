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

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::Row;
use tauri::{AppHandle, Emitter, Manager};

use crate::conductor::ConductorState;
use crate::db::Db;
use crate::runs::RunRegistry;

/// Desktop event after a resume / dismiss changed the interrupted set.
pub const INTERRUPTED_CHANGED_EVENT: &str = "runs:interrupted_changed";

/// Engine-facing follow-up sent to every resumed run (English on purpose: it
/// goes to the model, not the user).
pub const RECOVERY_MESSAGE: &str = "Your previous session was interrupted by an unexpected shutdown \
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
    let by_id: HashMap<&str, &InterruptedRun> = rows.iter().map(|r| (r.run_id.as_str(), r)).collect();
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
        if row.conductor_run_id.as_deref().is_some_and(|c| carriers.contains(c)) {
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
        plan.groups.push(ResumeGroup { lead: id.to_string(), workers, workers_not_resumable });
    }
    plan
}

/// The runs a dismiss of `selected` marks: each selected interrupted run, plus
/// the interrupted workers of a selected conductor. Deduplicated, in order.
pub fn dismiss_targets(rows: &[InterruptedRun], selected: &[String]) -> Vec<String> {
    let by_id: HashMap<&str, &InterruptedRun> = rows.iter().map(|r| (r.run_id.as_str(), r)).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in selected {
        let Some(row) = by_id.get(id.as_str()) else { continue };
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
        results.iter().filter(|r| r.outcome == outcome).map(|r| r.run_id.as_str()).collect()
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
    let mut msg = format!("{RECOVERY_MESSAGE}\n\nYour workers were interrupted by the same shutdown.");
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
    msg.push_str("\nUse session_list / session_read to check on them before continuing.");
    msg
}

/// Parse `git status --porcelain` into counts.
fn parse_dirty(porcelain: &str) -> GitDirty {
    let mut dirty = GitDirty { changed: 0, untracked: 0 };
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
                crate::remote::forwarder::git_probe(&cwd, &["status", "--porcelain"], GIT_DIRTY_TIMEOUT).await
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
            children.entry(c.clone()).or_default().push(r.run_id.clone());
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
pub async fn dismiss_interrupted_runs_inner(db: &Db, run_ids: &[String]) -> Result<Vec<String>, String> {
    let rows = interrupted_rows(db).await?;
    let targets = dismiss_targets(&rows, run_ids);
    let mut dismissed = Vec::new();
    for id in targets {
        let n = sqlx::query("UPDATE runs SET status = 'cancelled' WHERE id = ? AND status = 'interrupted'")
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
    let rows = interrupted_rows(db).await?;
    let plan = plan_resume(&rows, run_ids);
    let mut report = ResumeReport::default();
    let result = |run_id: &str, outcome, conductor_run_id: Option<&str>, error: Option<String>| ResumeResult {
        run_id: run_id.to_string(),
        outcome,
        conductor_run_id: conductor_run_id.map(str::to_string),
        error,
    };
    for id in &plan.not_interrupted {
        report.results.push(result(id, ResumeOutcome::NotInterrupted, None, None));
    }
    for id in &plan.not_resumable {
        report.results.push(result(id, ResumeOutcome::NotResumable, None, None));
    }

    for group in plan.groups {
        let lead = group.lead.as_str();
        if group.workers.is_empty() && group.workers_not_resumable.is_empty() {
            let r = resume_one(app, db, registry, lead, RECOVERY_MESSAGE.to_string()).await;
            report.results.push(match r {
                Ok(()) => result(lead, ResumeOutcome::Resumed, None, None),
                Err(e) => result(lead, ResumeOutcome::Failed, None, Some(e)),
            });
            continue;
        }
        // Register the conductor's session (and token) before its workers run,
        // so their turns end into a live conductor.
        let launch = match crate::conductor::commands::ensure_conductor_launch(db, conductor, lead).await {
            Ok(Some(launch)) => launch,
            Ok(None) => {
                report
                    .results
                    .push(result(lead, ResumeOutcome::Failed, None, Some("not a conductor".to_string())));
                continue;
            }
            Err(e) => {
                report.results.push(result(lead, ResumeOutcome::Failed, None, Some(e)));
                continue;
            }
        };
        let mut worker_results = Vec::new();
        for w in &group.workers {
            let _start_guard = conductor.lock_worker_start().await;
            let running = running_workers(db, lead).await.unwrap_or(0);
            let r = if running >= launch.max_workers {
                result(w, ResumeOutcome::CapReached, Some(lead), None)
            } else {
                match resume_one(app, db, registry, w, RECOVERY_MESSAGE.to_string()).await {
                    Ok(()) => result(w, ResumeOutcome::Resumed, Some(lead), None),
                    Err(e) => result(w, ResumeOutcome::Failed, Some(lead), Some(e)),
                }
            };
            worker_results.push(r);
        }
        for w in &group.workers_not_resumable {
            worker_results.push(result(w, ResumeOutcome::NotResumable, Some(lead), None));
        }
        let msg = conductor_message(&worker_results);
        let r = resume_one(app, db, registry, lead, msg).await;
        report.results.push(match r {
            Ok(()) => result(lead, ResumeOutcome::Resumed, None, None),
            Err(e) => result(lead, ResumeOutcome::Failed, None, Some(e)),
        });
        report.results.extend(worker_results);
    }
    notify_changed(app);
    Ok(report)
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
async fn resume_one(app: &AppHandle, db: &Db, registry: &RunRegistry, run_id: &str, message: String) -> Result<(), String> {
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
                ResumeGroup { lead: "c".into(), workers: ids(&["w1", "w3"]), workers_not_resumable: ids(&["w2"]) },
                ResumeGroup { lead: "solo".into(), workers: vec![], workers_not_resumable: vec![] },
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
        let rows = vec![run("c", false, None, &["w1", "w2"]), run("w1", true, Some("c"), &[]), run("w2", false, Some("c"), &[])];
        let plan = plan_resume(&rows, &ids(&["c"]));
        assert_eq!(plan.not_resumable, ids(&["c", "w2"]));
        assert_eq!(plan.groups.len(), 1);
        assert_eq!(plan.groups[0].lead, "w1");
    }

    #[test]
    fn dismissing_a_conductor_dismisses_its_workers() {
        assert_eq!(dismiss_targets(&rows(), &ids(&["c", "w1", "nope", "solo"])), ids(&["c", "w1", "w2", "w3", "solo"]));
        assert_eq!(dismiss_targets(&rows(), &ids(&["w2"])), ids(&["w2"]));
    }

    #[test]
    fn the_conductor_message_lists_worker_outcomes() {
        let r = |id: &str, outcome| ResumeResult { run_id: id.into(), outcome, conductor_run_id: Some("c".into()), error: None };
        let msg = conductor_message(&[
            r("w1", ResumeOutcome::Resumed),
            r("w3", ResumeOutcome::Resumed),
            r("w2", ResumeOutcome::NotResumable),
            r("w4", ResumeOutcome::CapReached),
        ]);
        assert!(msg.starts_with(RECOVERY_MESSAGE));
        assert!(msg.contains("Resumed (told to check their state and continue): w1, w3"));
        assert!(msg.contains("Not resumable (no saved session; spawn a new worker if the work is still needed): w2"));
        assert!(msg.contains("worker cap reached"));
        assert!(!msg.contains("Failed"));
        assert_eq!(conductor_message(&[]), RECOVERY_MESSAGE);
    }

    #[test]
    fn porcelain_counts_changed_and_untracked() {
        assert_eq!(parse_dirty(" M a.rs\n?? b.rs\nA  c.rs\n?? d/\n"), GitDirty { changed: 2, untracked: 2 });
        assert_eq!(parse_dirty(""), GitDirty { changed: 0, untracked: 0 });
    }

    async fn setup() -> Db {
        let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'Proj', '/tmp/p1', 'x')")
            .execute(&pool)
            .await
            .unwrap();
        for (id, status, session, role, parent, finished) in [
            ("c", "interrupted", Some("s-c"), Some("conductor"), None, "2026-01-02"),
            ("w1", "interrupted", Some("s-w1"), Some("worker"), Some("c"), "2026-01-02"),
            ("w2", "interrupted", None, Some("worker"), Some("c"), "2026-01-02"),
            ("w-done", "done", Some("s-done"), Some("worker"), Some("c"), "2026-01-01"),
            ("solo", "interrupted", Some(" "), None, None, "2026-01-03"),
            ("other", "cancelled", Some("s-other"), None, None, "2026-01-01"),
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
    async fn lists_interrupted_runs_with_their_workers() {
        let db = setup().await;
        let rows = interrupted_rows(&db).await.unwrap();
        let got: Vec<(&str, bool, Vec<String>)> =
            rows.iter().map(|r| (r.run_id.as_str(), r.resumable, r.worker_ids.clone())).collect();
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
        let dismissed = dismiss_interrupted_runs_inner(&db, &ids(&["c", "other"])).await.unwrap();
        assert_eq!(dismissed, ids(&["c", "w1", "w2"]));
        let statuses: Vec<(String, String)> =
            sqlx::query_as("SELECT id, status FROM runs ORDER BY id").fetch_all(&db).await.unwrap();
        let get = |id: &str| statuses.iter().find(|(i, _)| i == id).unwrap().1.clone();
        assert_eq!((get("c"), get("w1"), get("w2")), ("cancelled".into(), "cancelled".into(), "cancelled".into()));
        assert_eq!(get("solo"), "interrupted");
        assert_eq!(get("w-done"), "done");
        let session: String = sqlx::query_scalar("SELECT status FROM conductor_sessions WHERE id = 'c'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(session, "cancelled");
        let finished: Option<String> = sqlx::query_scalar("SELECT finished_at FROM runs WHERE id = 'c'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(finished.as_deref(), Some("2026-01-02"), "dismiss keeps when it stopped");
    }
}
