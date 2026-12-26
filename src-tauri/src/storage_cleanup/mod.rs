//! Settings → Storage: what Devdy keeps on disk, by group, and the cleanups the user can run.
//!
//! Cleanable groups: run logs (the maintenance selection, run now), the old `sync-backup`
//! folders, Devdy's own daily logs, database backups (`data.db.bak-*`), `legacy-backups/`,
//! and abandoned worktrees (build artifacts, or the whole folder when git proves nothing is
//! lost). View only: the CLI transcripts in the account homes, the engines and tools.
//!
//! Safety: every deletion goes through [`scope::Scope::check`] (inside a DB-known project's
//! `.devdy/` or the app data dir, never a symlink, never the account homes / engines / CLI
//! stores) and is recomputed at click time, not taken from the last scan. Symlinks are never
//! followed when sizing or deleting. Only counts and byte totals are logged.

pub mod app_logs;
pub mod scope;
pub mod worktrees;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::db::Db;
use crate::maintenance;
use scope::Scope;
use worktrees::GitState;

/// A run log with no run row is cleaned (manually too) only once it is this old: the dev and
/// release builds share `<project>/.devdy/runs` but not their databases, so a young log
/// without a row may well be the other build's live session.
const ORPHAN_AGE: Duration = maintenance::ORPHAN_MIN_AGE;
/// Entries of the old `sync-backup` folders are deleted by the daily maintenance once their
/// mtime is this old.
pub(crate) const SYNC_BACKUP_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
const SYNC_BACKUP_DIR: &str = "sync-backup";
const LEGACY_BACKUPS_DIR: &str = "legacy-backups";
const DB_BACKUP_PREFIX: &str = "data.db.bak-";

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub bytes: u64,
    pub files: u64,
}

impl Usage {
    fn add(&mut self, o: Usage) {
        self.bytes += o.bytes;
        self.files += o.files;
    }
}

/// Regular files under `p` (or `p` itself), never following a symlink.
pub fn tree_usage(p: &Path) -> Usage {
    let mut u = Usage::default();
    for e in walkdir::WalkDir::new(p)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if e.file_type().is_file() {
            if let Ok(m) = e.metadata() {
                u.bytes += m.len();
                u.files += 1;
            }
        }
    }
    u
}

/// Delete one checked target (folder or file); what was actually freed.
fn remove_checked(scope: &Scope, path: &Path) -> Usage {
    let Ok(canon) = scope.check(path) else {
        return Usage::default();
    };
    let before = tree_usage(&canon);
    let is_dir = std::fs::symlink_metadata(&canon)
        .map(|m| m.is_dir())
        .unwrap_or(false);
    // `remove_dir_all` removes symlinks inside the tree, never what they point at.
    let _ = if is_dir {
        std::fs::remove_dir_all(&canon)
    } else {
        std::fs::remove_file(&canon)
    };
    let after = tree_usage(&canon);
    Usage {
        bytes: before.bytes.saturating_sub(after.bytes),
        files: before.files.saturating_sub(after.files),
    }
}

// ---- Report -------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRunLogs {
    pub project_id: String,
    pub project_name: String,
    pub total: Usage,
    /// What "Clean" would delete now (orphans + logs past the retention).
    pub cleanable: Usage,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFolder {
    pub project_id: String,
    pub project_name: String,
    pub usage: Usage,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbandonedWorktree {
    pub project_id: String,
    pub project_name: String,
    pub path: String,
    pub name: String,
    pub usage: Usage,
    /// `target/`, `node_modules/`, `dist/` inside it that git confirms are build output.
    pub artifacts: Usage,
    /// Artifact-named folders left out because that could not be confirmed.
    pub artifacts_skipped: u32,
    pub git: GitState,
    /// Why "delete entirely" is not offered (`uncommitted_changes` | `unique_commits` |
    /// `cannot_verify`); `None` = it can be.
    pub delete_blocker: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub total: Usage,
    pub cleanable: Usage,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageReport {
    pub run_logs: Vec<ProjectRunLogs>,
    /// Retention in days in effect (0 = off).
    pub retention_days: u64,
    pub sync_backups: Vec<ProjectFolder>,
    pub worktrees: Vec<AbandonedWorktree>,
    pub app_logs: Group,
    pub db_backups: Group,
    pub legacy_backups: Group,
    pub claude_transcripts: Usage,
    pub codex_accounts: Usage,
    pub engines: Usage,
    pub tools: Usage,
}

struct Project {
    id: String,
    name: String,
    path: PathBuf,
}

async fn projects(db: &Db) -> Result<Vec<Project>, String> {
    let rows = sqlx::query("SELECT id, name, path FROM projects ORDER BY name")
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|r| Project {
            id: r.get("id"),
            name: r.get("name"),
            path: PathBuf::from(r.get::<String, _>("path")),
        })
        .collect())
}

/// Every path the database ties to a live checkout: active worktree rows, projects, and the
/// working folder of a running session (canonical when they exist).
async fn known_paths(db: &Db) -> Result<HashSet<PathBuf>, String> {
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT path FROM worktrees WHERE removed_at IS NULL
         UNION SELECT path FROM projects
         UNION SELECT worktree_path FROM runs WHERE status = 'running' AND worktree_path IS NOT NULL",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| worktrees::canon_or_self(Path::new(p)))
        .collect())
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

fn make_scope(projects: &[Project], app_data: &Path) -> Scope {
    let paths: Vec<PathBuf> = projects.iter().map(|p| p.path.clone()).collect();
    Scope::new(&paths, Some(app_data), home().as_deref())
}

/// Abandoned worktree folders of one project (canonical). A project git can't list is
/// skipped: nothing is called abandoned without git's word.
async fn abandoned_of(project: &Path, known: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let p = project.to_path_buf();
    let dirs = tokio::task::spawn_blocking(move || worktrees::list_dirs(&p))
        .await
        .unwrap_or_default();
    if dirs.is_empty() {
        return Vec::new();
    }
    let Some(registered) = worktrees::registered(project).await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in worktrees::abandoned(&dirs, known, &registered) {
        // Its own `.git` still leads to the project's repository: a live worktree that git
        // listed under another spelling (case / Unicode form). In doubt, not flagged.
        if !worktrees::is_live_worktree(project, d).await {
            out.push(d.clone());
        }
    }
    out
}

/// Entries directly in a `sync-backup` folder whose own mtime is older than `max_age`. Pure.
pub(crate) fn old_entries(
    entries: &[(PathBuf, std::time::SystemTime)],
    now: std::time::SystemTime,
    max_age: Duration,
) -> Vec<PathBuf> {
    entries
        .iter()
        .filter(|(_, m)| now.duration_since(*m).is_ok_and(|d| d >= max_age))
        .map(|(p, _)| p.clone())
        .collect()
}

/// Entries of `<project>/.devdy/sync-backup` (lstat: a symlink is listed as itself and then
/// refused by the scope check, never followed) with their mtime.
fn sync_backup_entries(dir: &Path) -> Vec<(PathBuf, std::time::SystemTime)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| {
            let m = std::fs::symlink_metadata(e.path()).ok()?;
            Some((e.path(), m.modified().ok()?))
        })
        .collect()
}

/// Delete the sync-backup entries older than `max_age` in every project (blocking).
fn sweep_sync_backups(scope: &Scope, projects: &[PathBuf], max_age: Duration) -> Usage {
    let now = std::time::SystemTime::now();
    let mut freed = Usage::default();
    for p in projects {
        let dir = p.join(".devdy").join(SYNC_BACKUP_DIR);
        // The folder itself must be a real directory inside the project's .devdy.
        if scope.check(&dir).is_err() {
            continue;
        }
        for e in old_entries(&sync_backup_entries(&dir), now, max_age) {
            freed.add(remove_checked(scope, &e));
        }
    }
    freed
}

fn db_backup_files(app_data: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(app_data) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(DB_BACKUP_PREFIX))
                && std::fs::symlink_metadata(e.path())
                    .map(|m| m.is_file())
                    .unwrap_or(false)
        })
        .map(|e| e.path())
        .collect()
}

/// Daily app logs "Clean" deletes: all but the newest (the one being written).
fn app_logs_to_clean(dir: &Path) -> Vec<(PathBuf, u64)> {
    let files = app_logs::list(dir);
    let names: Vec<String> = files.iter().map(|(_, n, _)| n.clone()).collect();
    let gone: HashSet<String> = app_logs::beyond_cap(&names, 1).into_iter().collect();
    files
        .into_iter()
        .filter(|(_, n, _)| gone.contains(n))
        .map(|(p, _, s)| (p, s))
        .collect()
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

/// Measure everything (slow on big worktrees: call off the UI thread, it is async).
pub async fn scan(db: &Db, app_data: &Path) -> Result<StorageReport, String> {
    let projects = projects(db).await?;
    let retention = maintenance::read_retention(db).await?;
    let known = known_paths(db).await?;

    let mut run_logs = Vec::new();
    let mut sync_backups = Vec::new();
    let mut abandoned = Vec::new();
    for p in &projects {
        let devdy = p.path.join(".devdy");
        let runs_dir = devdy.join("runs");
        let total = blocking(move || tree_usage(&runs_dir)).await?;
        let plan = maintenance::plan_run_logs(db, &p.path, ORPHAN_AGE, retention).await?;
        let cleanable = Usage {
            bytes: plan.iter().map(|(_, s, _)| s).sum(),
            files: plan.len() as u64,
        };
        if total.files > 0 {
            run_logs.push(ProjectRunLogs {
                project_id: p.id.clone(),
                project_name: p.name.clone(),
                total,
                cleanable,
            });
        }
        let sb = devdy.join(SYNC_BACKUP_DIR);
        let is_dir = std::fs::symlink_metadata(&sb)
            .map(|m| m.is_dir())
            .unwrap_or(false);
        if is_dir {
            let usage = blocking(move || tree_usage(&sb)).await?;
            sync_backups.push(ProjectFolder {
                project_id: p.id.clone(),
                project_name: p.name.clone(),
                usage,
            });
        }
        for dir in abandoned_of(&p.path, &known).await {
            let (found, skipped) = worktrees::artifacts(&p.path, &dir).await;
            let d = dir.clone();
            let (usage, artifacts) = blocking(move || {
                let mut a = Usage::default();
                for x in &found {
                    a.add(tree_usage(x));
                }
                (tree_usage(&d), a)
            })
            .await?;
            let git = worktrees::inspect(&p.path, &dir).await;
            abandoned.push(AbandonedWorktree {
                project_id: p.id.clone(),
                project_name: p.name.clone(),
                name: dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                path: dir.display().to_string(),
                usage,
                artifacts,
                artifacts_skipped: skipped as u32,
                delete_blocker: worktrees::delete_blocker(&git).map(str::to_string),
                git,
            });
        }
    }

    let app = app_data.to_path_buf();
    let home = home();
    let rest = blocking(move || {
        let logs_dir = app.join("logs");
        let mut app_logs = Group {
            total: tree_usage(&logs_dir),
            ..Default::default()
        };
        for (_, s) in app_logs_to_clean(&logs_dir) {
            app_logs.cleanable.add(Usage { bytes: s, files: 1 });
        }
        let mut db_backups = Group::default();
        for f in db_backup_files(&app) {
            db_backups.total.add(tree_usage(&f));
        }
        db_backups.cleanable = db_backups.total;
        let legacy = tree_usage(&app.join(LEGACY_BACKUPS_DIR));
        let mut claude = Usage::default();
        if let Ok(rd) = std::fs::read_dir(app.join("claude-accounts")) {
            for e in rd.flatten() {
                claude.add(tree_usage(&e.path().join("projects")));
            }
        }
        let engines = home
            .map(|h| tree_usage(&crate::engines::engines_root_in(&h)))
            .unwrap_or_default();
        (
            app_logs,
            db_backups,
            Group {
                total: legacy,
                cleanable: legacy,
            },
            claude,
            tree_usage(&app.join("codex-accounts")),
            engines,
            tree_usage(&app.join("tools")),
        )
    })
    .await?;

    Ok(StorageReport {
        run_logs,
        retention_days: retention.map(|d| d.as_secs() / 86_400).unwrap_or(0),
        sync_backups,
        worktrees: abandoned,
        app_logs: rest.0,
        db_backups: rest.1,
        legacy_backups: rest.2,
        claude_transcripts: rest.3,
        codex_accounts: rest.4,
        engines: rest.5,
        tools: rest.6,
    })
}

// ---- Cleanup ------------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CleanTarget {
    /// One project's logs (`projectId`), or every project's.
    RunLogs {
        #[serde(rename = "projectId", default)]
        project_id: Option<String>,
    },
    SyncBackup,
    AppLogs,
    DbBackups,
    LegacyBackups,
    WorktreeArtifacts {
        path: String,
    },
    WorktreeDelete {
        path: String,
    },
}

impl CleanTarget {
    fn label(&self) -> &'static str {
        match self {
            CleanTarget::RunLogs { .. } => "run_logs",
            CleanTarget::SyncBackup => "sync_backup",
            CleanTarget::AppLogs => "app_logs",
            CleanTarget::DbBackups => "db_backups",
            CleanTarget::LegacyBackups => "legacy_backups",
            CleanTarget::WorktreeArtifacts { .. } => "worktree_artifacts",
            CleanTarget::WorktreeDelete { .. } => "worktree_delete",
        }
    }
}

/// The abandoned worktree `path` names, re-detected now: (its project, canonical folder).
async fn find_abandoned(
    db: &Db,
    projects: &[Project],
    path: &str,
) -> Result<(PathBuf, PathBuf), String> {
    let wanted = worktrees::canon_or_self(Path::new(path));
    let known = known_paths(db).await?;
    for p in projects {
        if !wanted.starts_with(worktrees::canon_or_self(&p.path.join(".devdy"))) {
            continue;
        }
        if abandoned_of(&p.path, &known).await.contains(&wanted) {
            return Ok((p.path.clone(), wanted));
        }
    }
    Err("not_abandoned".into())
}

/// Run one cleanup; what was freed. Everything is recomputed here.
pub async fn clean(db: &Db, app_data: &Path, target: CleanTarget) -> Result<Usage, String> {
    let projects = projects(db).await?;
    let scope = make_scope(&projects, app_data);
    let label = target.label();
    let freed = match target {
        CleanTarget::RunLogs { project_id } => {
            let retention = maintenance::read_retention(db).await?;
            let mut freed = Usage::default();
            for p in projects
                .iter()
                .filter(|p| project_id.as_ref().is_none_or(|id| *id == p.id))
            {
                let plan = maintenance::plan_run_logs(db, &p.path, ORPHAN_AGE, retention).await?;
                // Only logs still inside the project's .devdy.
                let plan: Vec<_> = plan
                    .into_iter()
                    .filter(|(path, _, _)| scope.check(path).is_ok())
                    .collect();
                let s = blocking(move || maintenance::delete_logs(plan)).await?;
                freed.add(Usage {
                    bytes: s.bytes,
                    files: s.files,
                });
            }
            freed
        }
        CleanTarget::SyncBackup => {
            let dirs: Vec<PathBuf> = projects
                .iter()
                .map(|p| p.path.join(".devdy").join(SYNC_BACKUP_DIR))
                .collect();
            blocking(move || {
                let mut f = Usage::default();
                for d in dirs {
                    f.add(remove_checked(&scope, &d));
                }
                f
            })
            .await?
        }
        CleanTarget::AppLogs => {
            let dir = app_data.join("logs");
            blocking(move || {
                let mut f = Usage::default();
                for (p, _) in app_logs_to_clean(&dir) {
                    f.add(remove_checked(&scope, &p));
                }
                f
            })
            .await?
        }
        CleanTarget::DbBackups => {
            let app = app_data.to_path_buf();
            blocking(move || {
                let mut f = Usage::default();
                for p in db_backup_files(&app) {
                    f.add(remove_checked(&scope, &p));
                }
                f
            })
            .await?
        }
        CleanTarget::LegacyBackups => {
            let dir = app_data.join(LEGACY_BACKUPS_DIR);
            blocking(move || remove_checked(&scope, &dir)).await?
        }
        CleanTarget::WorktreeArtifacts { path } => {
            let (project, dir) = find_abandoned(db, &projects, &path).await?;
            scope.check(&dir).map_err(|e| e.code().to_string())?;
            let (found, skipped) = worktrees::artifacts(&project, &dir).await;
            if skipped > 0 {
                tracing::info!(
                    event = "storage_artifacts_skipped",
                    folders = skipped,
                    "artifact-named folders kept (not confirmed as build output)"
                );
            }
            blocking(move || {
                let mut f = Usage::default();
                for a in found {
                    f.add(remove_checked(&scope, &a));
                }
                f
            })
            .await?
        }
        CleanTarget::WorktreeDelete { path } => {
            let (project, dir) = find_abandoned(db, &projects, &path).await?;
            scope.check(&dir).map_err(|e| e.code().to_string())?;
            let git = worktrees::inspect(&project, &dir).await;
            if let Some(reason) = worktrees::delete_blocker(&git) {
                return Err(reason.to_string());
            }
            let d = dir.clone();
            let freed = blocking(move || remove_checked(&scope, &d)).await?;
            worktrees::prune(&project).await;
            freed
        }
    };
    tracing::info!(
        event = "storage_cleaned",
        target = label,
        files = freed.files,
        bytes = freed.bytes,
        "storage cleanup"
    );
    Ok(freed)
}

// ---- Daily maintenance --------------------------------------------------------------------

/// Part of the daily maintenance: trim app logs past the cap, delete `sync-backup` entries
/// older than [`SYNC_BACKUP_MAX_AGE`], report abandoned worktrees (counts and bytes only,
/// never deleted).
pub async fn maintenance_pass(db: &Db, app_data: &Path) {
    let Ok(projects) = projects(db).await else {
        return;
    };
    let scope = make_scope(&projects, app_data);
    let sb_scope = scope.clone();
    let logs_dir = app_data.join("logs");
    let trimmed = blocking(move || {
        let files = app_logs::list(&logs_dir);
        let names: Vec<String> = files.iter().map(|(_, n, _)| n.clone()).collect();
        let gone: HashSet<String> = app_logs::beyond_cap(&names, app_logs::MAX_FILES)
            .into_iter()
            .collect();
        let mut f = Usage::default();
        for (p, n, _) in files {
            if gone.contains(&n) {
                f.add(remove_checked(&scope, &p));
            }
        }
        f
    })
    .await
    .unwrap_or_default();
    if trimmed.files > 0 {
        tracing::info!(
            event = "app_logs_trimmed",
            files = trimmed.files,
            bytes = trimmed.bytes,
            "deleted app logs past the cap"
        );
    }
    let project_paths: Vec<PathBuf> = projects.iter().map(|p| p.path.clone()).collect();
    let swept =
        blocking(move || sweep_sync_backups(&sb_scope, &project_paths, SYNC_BACKUP_MAX_AGE))
            .await
            .unwrap_or_default();
    if swept.files > 0 || swept.bytes > 0 {
        tracing::info!(
            event = "sync_backups_swept",
            files = swept.files,
            bytes = swept.bytes,
            "deleted old sync-backup entries"
        );
    }
    let Ok(known) = known_paths(db).await else {
        return;
    };
    let mut found = Usage::default();
    let mut count = 0u64;
    for p in &projects {
        for dir in abandoned_of(&p.path, &known).await {
            count += 1;
            found.add(blocking(move || tree_usage(&dir)).await.unwrap_or_default());
        }
    }
    if count > 0 {
        tracing::info!(
            event = "abandoned_worktrees",
            worktrees = count,
            files = found.files,
            bytes = found.bytes,
            "abandoned worktrees found (not deleted; see Settings → Storage)"
        );
    }
}

/// A fresh, empty scratch folder for a test (canonical, so macOS `/var` → `/private/var`).
#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "devdy-storage-cleanup-{name}-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(&d).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizing_never_follows_symlinks() {
        let base = test_dir("usage");
        std::fs::create_dir_all(base.join("in/sub")).unwrap();
        std::fs::create_dir_all(base.join("out")).unwrap();
        std::fs::write(base.join("in/sub/a"), b"12345").unwrap();
        std::fs::write(base.join("out/big"), vec![0u8; 1000]).unwrap();
        std::os::unix::fs::symlink(base.join("out"), base.join("in/link")).unwrap();
        assert_eq!(tree_usage(&base.join("in")), Usage { bytes: 5, files: 1 });
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_checked_refuses_out_of_scope_and_symlinks() {
        let base = test_dir("remove");
        let project = base.join("proj");
        let outside = base.join("outside");
        std::fs::create_dir_all(project.join(".devdy/sync-backup/x")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep"), b"keep").unwrap();
        std::fs::write(project.join(".devdy/sync-backup/x/f"), b"123").unwrap();
        std::os::unix::fs::symlink(&outside, project.join(".devdy/sync-backup/x/link")).unwrap();
        std::os::unix::fs::symlink(&outside, project.join(".devdy/evil")).unwrap();
        let scope = Scope::new(std::slice::from_ref(&project), None, None);
        // Out of scope and a symlink target: nothing happens.
        assert_eq!(remove_checked(&scope, &outside), Usage::default());
        assert_eq!(
            remove_checked(&scope, &project.join(".devdy/evil")),
            Usage::default()
        );
        assert!(outside.join("keep").exists());
        // In scope: the folder goes, the symlink inside it is removed but not followed.
        assert_eq!(
            remove_checked(&scope, &project.join(".devdy/sync-backup")),
            Usage { bytes: 3, files: 1 }
        );
        assert!(!project.join(".devdy/sync-backup").exists());
        assert!(outside.join("keep").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn app_log_clean_keeps_the_newest() {
        let base = test_dir("applogs-clean");
        for d in ["2026-12-24", "2026-12-25", "2026-12-26"] {
            std::fs::write(base.join(format!("devdy.log.{d}")), b"x").unwrap();
        }
        std::fs::write(base.join("other.txt"), b"x").unwrap();
        let mut gone: Vec<String> = app_logs_to_clean(&base)
            .into_iter()
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        gone.sort();
        assert_eq!(gone, vec!["devdy.log.2026-12-24", "devdy.log.2026-12-25"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn clean_targets_parse_from_the_frontend_shape() {
        let t: CleanTarget =
            serde_json::from_str(r#"{"kind":"run_logs","projectId":"p1"}"#).unwrap();
        assert!(matches!(t, CleanTarget::RunLogs { project_id: Some(ref id) } if id == "p1"));
        let t: CleanTarget = serde_json::from_str(r#"{"kind":"run_logs"}"#).unwrap();
        assert!(matches!(t, CleanTarget::RunLogs { project_id: None }));
        let t: CleanTarget =
            serde_json::from_str(r#"{"kind":"worktree_delete","path":"/p/.devdy/worktrees/a"}"#)
                .unwrap();
        assert!(matches!(t, CleanTarget::WorktreeDelete { .. }));
    }

    #[test]
    fn sync_backup_entries_past_thirty_days() {
        let day = Duration::from_secs(86_400);
        let now = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let entries = vec![
            (PathBuf::from("/a"), now - 31 * day),
            (PathBuf::from("/b"), now - 29 * day),
            (PathBuf::from("/c"), now + day),
        ];
        assert_eq!(
            old_entries(&entries, now, SYNC_BACKUP_MAX_AGE),
            vec![PathBuf::from("/a")]
        );
    }

    #[test]
    fn sync_backup_sweep_deletes_old_entries_only_and_never_follows_links() {
        let base = test_dir("sync-sweep");
        let project = base.join("proj");
        let sb = project.join(".devdy").join(SYNC_BACKUP_DIR);
        let outside = base.join("outside");
        std::fs::create_dir_all(sb.join("old/nested")).unwrap();
        std::fs::create_dir_all(sb.join("new")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(sb.join("old/nested/f"), b"12345").unwrap();
        std::fs::write(sb.join("old-file"), b"12").unwrap();
        std::fs::write(sb.join("new/g"), b"1").unwrap();
        std::fs::write(outside.join("keep"), b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, sb.join("link")).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(40 * 86_400);
        for e in ["old", "old-file"] {
            std::fs::File::open(sb.join(e))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        // The link's own mtime can't be set portably; its target is old too.
        std::fs::File::open(&outside)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let scope = Scope::new(std::slice::from_ref(&project), None, None);
        let freed = sweep_sync_backups(&scope, std::slice::from_ref(&project), SYNC_BACKUP_MAX_AGE);
        assert_eq!(freed, Usage { bytes: 7, files: 2 });
        assert!(!sb.join("old").exists());
        assert!(!sb.join("old-file").exists());
        assert!(sb.join("new/g").exists());
        assert!(outside.join("keep").exists());
        // A sync-backup that is itself a symlink out of .devdy is skipped whole.
        std::fs::remove_dir_all(&sb).unwrap();
        std::os::unix::fs::symlink(&outside, &sb).unwrap();
        let freed = sweep_sync_backups(&scope, std::slice::from_ref(&project), Duration::ZERO);
        assert_eq!(freed, Usage::default());
        assert!(outside.join("keep").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
