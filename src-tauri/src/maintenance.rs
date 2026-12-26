//! Background maintenance: a few minutes after startup, then every 24 h, off the startup path.
//!
//! - Run logs (`<project>/.devdy/runs/{run_id}.log`) are never removed with their run otherwise:
//!   a log whose run no longer exists (no row in `runs`) is deleted once it is older than
//!   [`ORPHAN_MIN_AGE`]; the logs of runs that ended longer ago than the retention (setting
//!   [`RETENTION_SETTING`], days; absent = [`DEFAULT_RETENTION_DAYS`], `0` = off) are deleted,
//!   except pinned / protected runs.
//! - The database file is compacted (`VACUUM`) once its free pages pass [`VACUUM_FREE_BYTES`].
//! - Devdy's daily app logs past the cap are trimmed (files from before the appender had one).
//! - Abandoned worktrees (`<project>/.devdy/worktrees/*` unknown to the DB and to git) are only
//!   counted and logged — never deleted here (Settings → Storage lets the user do that).
//!
//! Only files named `<uuid>.log` directly in the `runs` folder of a project the database knows
//! are ever considered; a log a run row points at (`output_path`) or whose run is still running
//! is never deleted, and every candidate must also be older than the cutoff by its own mtime (a
//! log being written is touched all the time).

use crate::db::Db;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// First pass after startup (not on the startup path).
const FIRST_DELAY: Duration = Duration::from_secs(5 * 60);
/// Then once a day while the app runs.
const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// A log without a run row is deleted only once it is at least this old.
pub(crate) const ORPHAN_MIN_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Settings key (days, integer): delete the logs of runs that ended longer ago than that.
pub(crate) const RETENTION_SETTING: &str = "run_log_retention_days";
/// Retention when the setting was never set (new installs and existing users alike).
pub(crate) const DEFAULT_RETENTION_DAYS: u64 = 30;
/// `VACUUM` once the free pages of the database file pass this many bytes.
const VACUUM_FREE_BYTES: i64 = 20 * 1024 * 1024;

/// Start the maintenance loop (call once at startup).
pub fn start(db: Db, app_data_dir: PathBuf) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_DELAY).await;
        loop {
            run_once(&db, &app_data_dir).await;
            tokio::time::sleep(INTERVAL).await;
        }
    });
}

async fn run_once(db: &Db, app_data_dir: &Path) {
    match sweep_run_logs(db).await {
        Ok(s) if s.files > 0 => tracing::info!(
            event = "run_logs_swept",
            orphan_files = s.orphan_files,
            expired_files = s.files - s.orphan_files,
            files = s.files,
            bytes = s.bytes,
            "deleted old run logs"
        ),
        Ok(_) => {}
        Err(e) => {
            tracing::warn!(event = "run_logs_sweep_failed", error = %e, "run log sweep failed")
        }
    }
    if let Err(e) = vacuum_if_fragmented(db).await {
        tracing::warn!(event = "db_vacuum_failed", error = %e, "database vacuum failed");
    }
    crate::storage_cleanup::maintenance_pass(db, app_data_dir).await;
}

// ---- Run logs -----------------------------------------------------------------------------

/// A `<uuid>.log` file found in a project's runs folder.
#[derive(Debug, Clone)]
pub(crate) struct LogFile {
    pub path: PathBuf,
    pub run_id: String,
    pub size: u64,
    pub modified: SystemTime,
}

/// What the database says about a run that has a row.
#[derive(Debug, Clone, Default)]
pub(crate) struct RunInfo {
    /// Still running (or not started yet): its log is never deleted.
    pub active: bool,
    /// Pinned / protected by the user: kept by the retention.
    pub keep: bool,
    /// When it ended (`finished_at`); `None`: unknown, kept by the retention.
    pub finished: Option<SystemTime>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    /// No run row for it.
    Orphan,
    /// Its run ended longer ago than the retention.
    Expired,
}

/// Which logs to delete (index into `files`, why). Pure: everything comes in as arguments.
/// - `referenced`: log paths a run row points at (`output_path`) — never deleted;
/// - orphan (no row in `runs`): file older than `orphan_age`;
/// - `retention` (`None`: off): an ended, not kept run whose end AND file are older than it.
pub(crate) fn select_logs(
    files: &[LogFile],
    runs: &HashMap<String, RunInfo>,
    referenced: &HashSet<PathBuf>,
    now: SystemTime,
    orphan_age: Duration,
    retention: Option<Duration>,
) -> Vec<(usize, Reason)> {
    let older_than = |t: SystemTime, age: Duration| now.duration_since(t).is_ok_and(|d| d >= age);
    let mut out = Vec::new();
    for (i, f) in files.iter().enumerate() {
        if !is_run_log_name(&f.path) || referenced.contains(&f.path) {
            continue;
        }
        match runs.get(&f.run_id) {
            None => {
                if older_than(f.modified, orphan_age) {
                    out.push((i, Reason::Orphan));
                }
            }
            Some(run) => {
                let Some(keep_for) = retention else { continue };
                if run.active || run.keep {
                    continue;
                }
                if run.finished.is_some_and(|t| older_than(t, keep_for))
                    && older_than(f.modified, keep_for)
                {
                    out.push((i, Reason::Expired));
                }
            }
        }
    }
    out
}

/// `<uuid>.log` (hyphenated, as run ids are made): the only files a sweep may delete.
pub(crate) fn run_id_of(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".log")?;
    (stem.len() == 36 && uuid::Uuid::parse_str(stem).is_ok()).then(|| stem.to_ascii_lowercase())
}

fn is_run_log_name(path: &Path) -> bool {
    run_id_of(path).is_some()
}

/// Parse the retention setting (days): absent or not a number → [`DEFAULT_RETENTION_DAYS`];
/// `0` → `None` (off).
pub(crate) fn retention_of(value: Option<&str>) -> Option<Duration> {
    let days: u64 = value
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_RETENTION_DAYS);
    (days > 0).then(|| Duration::from_secs(days.saturating_mul(24 * 60 * 60)))
}

/// The retention in effect (setting or default).
pub(crate) async fn read_retention(db: &Db) -> Result<Option<Duration>, String> {
    let value: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(RETENTION_SETTING)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(retention_of(value.as_deref()))
}

#[derive(Debug, Default)]
pub(crate) struct Swept {
    pub files: u64,
    pub orphan_files: u64,
    pub bytes: u64,
}

pub(crate) fn list_logs(runs_dir: &Path) -> Vec<LogFile> {
    let Ok(entries) = std::fs::read_dir(runs_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        let path = e.path();
        let Some(run_id) = run_id_of(&path) else {
            continue;
        };
        // Regular files only (never follow a symlink out of the folder).
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        out.push(LogFile {
            path,
            run_id,
            size: meta.len(),
            modified,
        });
    }
    out
}

fn parse_time(s: &str) -> Option<SystemTime> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(SystemTime::from)
}

async fn sweep_run_logs(db: &Db) -> Result<Swept, String> {
    let retention = read_retention(db).await?;
    let projects: Vec<String> = sqlx::query_scalar("SELECT path FROM projects")
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    let mut swept = Swept::default();
    for project in projects {
        let picked = plan_run_logs(db, Path::new(&project), ORPHAN_MIN_AGE, retention).await?;
        if picked.is_empty() {
            continue;
        }
        let done = tokio::task::spawn_blocking(move || delete_logs(picked))
            .await
            .map_err(|e| e.to_string())?;
        swept.files += done.files;
        swept.orphan_files += done.orphan_files;
        swept.bytes += done.bytes;
    }
    Ok(swept)
}

/// The logs of one project the sweep would delete: (path, size, why). Never a log a run row
/// points at or whose run is still going (see [`select_logs`]).
pub(crate) async fn plan_run_logs(
    db: &Db,
    project: &Path,
    orphan_age: Duration,
    retention: Option<Duration>,
) -> Result<Vec<(PathBuf, u64, Reason)>, String> {
    let runs_dir = project.join(".devdy").join("runs");
    let files = tokio::task::spawn_blocking(move || list_logs(&runs_dir))
        .await
        .map_err(|e| e.to_string())?;
    if files.is_empty() {
        return Ok(Vec::new());
    }
    // Read the runs AFTER listing the files: a run created meanwhile has its row here, so its
    // brand-new log is never taken for an orphan (it is also far younger than the cutoff).
    let (runs, referenced) = load_runs(db).await?;
    let chosen = select_logs(
        &files,
        &runs,
        &referenced,
        SystemTime::now(),
        orphan_age,
        retention,
    );
    Ok(chosen
        .into_iter()
        .map(|(i, r)| (files[i].path.clone(), files[i].size, r))
        .collect())
}

/// Delete planned logs (blocking); counts what was actually removed.
pub(crate) fn delete_logs(picked: Vec<(PathBuf, u64, Reason)>) -> Swept {
    let mut s = Swept::default();
    for (path, size, reason) in picked {
        // Re-checked at the last moment: still a regular file, never a symlink.
        let is_file = std::fs::symlink_metadata(&path)
            .map(|m| m.is_file())
            .unwrap_or(false);
        if is_file && std::fs::remove_file(&path).is_ok() {
            s.files += 1;
            s.bytes += size;
            if reason == Reason::Orphan {
                s.orphan_files += 1;
            }
        }
    }
    s
}

/// Every run row (keyed by id, lowercase) and the log paths rows point at.
async fn load_runs(db: &Db) -> Result<(HashMap<String, RunInfo>, HashSet<PathBuf>), String> {
    let rows =
        sqlx::query("SELECT id, status, finished_at, output_path, pinned, protected FROM runs")
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?;
    let mut runs = HashMap::with_capacity(rows.len());
    let mut referenced = HashSet::new();
    for row in rows {
        let id: String = row.get("id");
        let status: String = row.get("status");
        let finished: Option<String> = row.get("finished_at");
        if let Some(p) = row
            .get::<Option<String>, _>("output_path")
            .filter(|p| !p.is_empty())
        {
            referenced.insert(PathBuf::from(p));
        }
        let keep = row.get::<i64, _>("pinned") != 0 || row.get::<i64, _>("protected") != 0;
        let finished = finished.as_deref().and_then(parse_time);
        // Anything but an ended run counts as active (running, queued, fetched…).
        let active = finished.is_none() || status == "running";
        runs.insert(
            id.to_ascii_lowercase(),
            RunInfo {
                active,
                keep,
                finished,
            },
        );
    }
    Ok((runs, referenced))
}

// ---- Database compaction --------------------------------------------------------------------

/// `VACUUM` when the free pages pass [`VACUUM_FREE_BYTES`], then truncate the WAL it grew.
async fn vacuum_if_fragmented(db: &Db) -> Result<(), String> {
    let free: i64 = sqlx::query_scalar("PRAGMA freelist_count")
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    let page: i64 = sqlx::query_scalar("PRAGMA page_size")
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    let free_bytes = free.saturating_mul(page);
    if free_bytes < VACUUM_FREE_BYTES {
        return Ok(());
    }
    let started = std::time::Instant::now();
    sqlx::query("VACUUM")
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
        .execute(db)
        .await;
    tracing::info!(
        event = "db_vacuumed",
        freed_bytes = free_bytes,
        ms = started.elapsed().as_millis() as u64,
        "database compacted"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    const A: &str = "0b9c5c1e-3f7a-4d2b-9a51-6f1d2c3b4a5e";
    const B: &str = "1c8d6d2f-4a8b-4e3c-8b62-7a2e3d4c5b6f";

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000)
    }

    fn log(id: &str, age: Duration) -> LogFile {
        LogFile {
            path: PathBuf::from(format!("/p/.devdy/runs/{id}.log")),
            run_id: id.to_string(),
            size: 10,
            modified: now() - age,
        }
    }

    fn ended(ago: Duration) -> RunInfo {
        RunInfo {
            active: false,
            keep: false,
            finished: Some(now() - ago),
        }
    }

    fn pick(
        files: &[LogFile],
        runs: &HashMap<String, RunInfo>,
        retention: Option<Duration>,
    ) -> Vec<(usize, Reason)> {
        select_logs(
            files,
            runs,
            &HashSet::new(),
            now(),
            ORPHAN_MIN_AGE,
            retention,
        )
    }

    #[test]
    fn orphans_only_past_the_minimum_age() {
        let files = [log(A, 8 * DAY), log(B, 6 * DAY)];
        assert_eq!(
            pick(&files, &HashMap::new(), None),
            vec![(0, Reason::Orphan)]
        );
    }

    #[test]
    fn a_known_run_is_never_an_orphan() {
        let files = [log(A, 30 * DAY)];
        let runs = HashMap::from([(A.to_string(), ended(30 * DAY))]);
        assert!(pick(&files, &runs, None).is_empty());
    }

    #[test]
    fn referenced_and_non_uuid_files_are_kept() {
        let mut odd = log(A, 30 * DAY);
        odd.path = PathBuf::from("/p/.devdy/runs/notes.log");
        let files = [log(A, 30 * DAY), odd];
        let referenced = HashSet::from([files[0].path.clone()]);
        assert!(select_logs(
            &files,
            &HashMap::new(),
            &referenced,
            now(),
            ORPHAN_MIN_AGE,
            None
        )
        .is_empty());
    }

    #[test]
    fn retention_off_and_only_for_ended_runs() {
        let files = [log(A, 40 * DAY), log(B, 40 * DAY)];
        let mut runs = HashMap::from([
            (A.to_string(), ended(40 * DAY)),
            (B.to_string(), ended(40 * DAY)),
        ]);
        assert!(pick(&files, &runs, None).is_empty());
        runs.get_mut(B).unwrap().active = true;
        assert_eq!(
            pick(&files, &runs, Some(30 * DAY)),
            vec![(0, Reason::Expired)]
        );
    }

    #[test]
    fn retention_keeps_pinned_recent_and_recently_touched() {
        let files = [log(A, 40 * DAY), log(B, 2 * DAY)];
        let mut runs = HashMap::from([
            (A.to_string(), ended(40 * DAY)),
            (B.to_string(), ended(40 * DAY)),
        ]);
        // B's file was written two days ago (a resumed run): kept.
        assert_eq!(
            pick(&files, &runs, Some(30 * DAY)),
            vec![(0, Reason::Expired)]
        );
        runs.get_mut(A).unwrap().keep = true;
        assert!(pick(&files, &runs, Some(30 * DAY)).is_empty());
        // Ended recently / end unknown: kept.
        let runs = HashMap::from([
            (A.to_string(), ended(5 * DAY)),
            (B.to_string(), RunInfo::default()),
        ]);
        assert!(pick(&files, &runs, Some(30 * DAY)).is_empty());
    }

    #[test]
    fn retention_defaults_to_thirty_days_when_never_set() {
        assert_eq!(retention_of(None), Some(30 * DAY));
        assert_eq!(retention_of(Some("")), Some(30 * DAY));
        assert_eq!(retention_of(Some("abc")), Some(30 * DAY));
        // With the default: a run ended 31 days ago goes, 29 days ago stays, pinned stays.
        let files = [log(A, 31 * DAY), log(B, 31 * DAY)];
        let mut runs = HashMap::from([
            (A.to_string(), ended(31 * DAY)),
            (B.to_string(), ended(29 * DAY)),
        ]);
        assert_eq!(
            pick(&files, &runs, retention_of(None)),
            vec![(0, Reason::Expired)]
        );
        runs.get_mut(A).unwrap().keep = true;
        assert!(pick(&files, &runs, retention_of(None)).is_empty());
    }

    #[test]
    fn a_file_from_the_future_is_kept() {
        let mut f = log(A, Duration::ZERO);
        f.modified = now() + DAY;
        assert!(pick(&[f], &HashMap::new(), None).is_empty());
    }

    #[test]
    fn run_ids_and_retention_setting() {
        assert_eq!(
            run_id_of(Path::new(&format!("/x/{A}.log"))).as_deref(),
            Some(A)
        );
        assert_eq!(run_id_of(Path::new(&format!("/x/{A}.input"))), None);
        assert_eq!(
            run_id_of(Path::new("/x/0b9c5c1e3f7a4d2b9a516f1d2c3b4a5e.log")),
            None
        );
        assert_eq!(retention_of(Some("0")), None);
        assert_eq!(retention_of(Some(" 7 ")), Some(7 * DAY));
        assert_eq!(retention_of(Some("90")), Some(90 * DAY));
    }
}
