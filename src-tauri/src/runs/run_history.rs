//! `list_run_history`: the Dashboard's History — every session that ran, in
//! every project, latest activity first, one page at a time (the list loads
//! older pages as it scrolls). A conductor's workers are left out: their
//! conductor stands for them and reports how many it has.
//!
//! "Unread" is the persisted read state the Remote Control Inbox already uses
//! (`runs.seen_at`, set by `mark_run_seen`, cleared by `mark_run_unread`): a run
//! whose last turn finished after the user last saw it.
//!
//! Each row also carries what the row shows besides its name: the Claude
//! account it runs on (the run's own, else its project's, else the default
//! one) and, for an issue / PR run, the repo it is about.

use crate::db::Db;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use tauri::{AppHandle, State};

/// Rows per page when the caller does not say.
const DEFAULT_LIMIT: u32 = 40;
const MAX_LIMIT: u32 = 200;

const ACTIVITY: &str = "COALESCE(r.last_activity_at, r.finished_at, r.started_at, r.created_at)";
const UNREAD: &str = "(r.status != 'running' AND r.finished_at IS NOT NULL \
     AND (r.seen_at IS NULL OR r.seen_at < r.finished_at))";

/// Select columns `account_name`, `repo_provider`, `repo_path` for a run `r`
/// of project `p`, with [`REPO_JOIN`] joined. The account is the one the run
/// last ran on, else the default one its next turn uses (Claude runs only);
/// the repo is set for an issue / PR run. Shared with `list_active_runs`.
pub(crate) const ACCOUNT_AND_REPO: &str = "CASE WHEN r.engine = 'claude' THEN COALESCE( \
        (SELECT label FROM claude_accounts WHERE id = r.claude_account_id), \
        (SELECT label FROM claude_accounts WHERE is_default = 1 LIMIT 1)) END AS account_name, \
    rp.provider AS repo_provider, \
    CASE WHEN rp.provider = 'gitlab' THEN rp.gitlab_project_path \
         WHEN rp.github_owner IS NOT NULL AND rp.github_repo IS NOT NULL \
         THEN rp.github_owner || '/' || rp.github_repo END AS repo_path";
pub(crate) const REPO_JOIN: &str =
    "LEFT JOIN repos rp ON rp.id = r.repo_id AND r.type != 'session'";

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRun {
    pub run_id: String,
    pub project_id: String,
    pub project_name: String,
    /// `session` | `analyze_issue` | `review_pr` | …
    pub run_type: String,
    pub ref_number: Option<i64>,
    pub title: Option<String>,
    /// Issue / PR title, when the run is about one.
    pub ref_title: Option<String>,
    pub status: String,
    pub engine: String,
    pub role: Option<String>,
    /// Workers this run spawned (a conductor), 0 otherwise.
    pub worker_count: i64,
    pub pinned: bool,
    /// Skipped by "Clear all".
    pub protected: bool,
    pub unread: bool,
    /// Label of the Claude account (Claude runs only; None when there is none).
    pub account_name: Option<String>,
    /// `github` | `gitlab` for an issue / PR run with a repo, else None.
    pub repo_provider: Option<String>,
    /// `owner/repo` (GitHub) or the project path (GitLab).
    pub repo_path: Option<String>,
    /// RFC3339-ish, as stored; the sort key (with `run_id` as tie-break).
    pub last_activity_at: String,
}

/// Escape `%`, `_` and `\` for a `LIKE … ESCAPE '\'` pattern.
fn like_pattern(q: &str) -> String {
    let mut out = String::with_capacity(q.len() + 2);
    out.push('%');
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// One page of History. `before` is the last row of the previous page
/// (`last_activity_at`, `run_id`); None starts from the newest.
pub async fn list_run_history_inner(
    db: &Db,
    query: Option<&str>,
    unread_only: bool,
    before: Option<(&str, &str)>,
    limit: u32,
) -> Result<Vec<HistoryRun>, String> {
    let limit = if limit == 0 {
        DEFAULT_LIMIT
    } else {
        limit.min(MAX_LIMIT)
    };
    let query = query.map(str::trim).filter(|q| !q.is_empty());
    let mut sql = format!(
        "SELECT r.id, r.project_id, p.name AS project_name, r.type, r.ref_number, r.title, r.ref_title, \
                r.status, r.engine, r.role, r.pinned, r.protected, {ACTIVITY} AS activity, {UNREAD} AS unread, \
                (SELECT COUNT(*) FROM runs w WHERE w.conductor_run_id = r.id) AS worker_count, \
                {ACCOUNT_AND_REPO} \
         FROM runs r JOIN projects p ON p.id = r.project_id {REPO_JOIN} \
         WHERE r.conductor_run_id IS NULL AND r.status != 'fetched'"
    );
    if query.is_some() {
        sql.push_str(" AND (r.title LIKE ? ESCAPE '\\' OR r.ref_title LIKE ? ESCAPE '\\')");
    }
    if unread_only {
        sql.push_str(&format!(" AND {UNREAD}"));
    }
    if before.is_some() {
        sql.push_str(&format!(
            " AND ({ACTIVITY} < ? OR ({ACTIVITY} = ? AND r.id < ?))"
        ));
    }
    sql.push_str(&format!(" ORDER BY activity DESC, r.id DESC LIMIT {limit}"));

    let mut q = sqlx::query(&sql);
    if let Some(text) = query {
        let pat = like_pattern(text);
        q = q.bind(pat.clone()).bind(pat);
    }
    if let Some((at, id)) = before {
        q = q
            .bind(at.to_string())
            .bind(at.to_string())
            .bind(id.to_string());
    }
    let rows = q.fetch_all(db).await.map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .map(|row| HistoryRun {
            run_id: row.get("id"),
            project_id: row.get("project_id"),
            project_name: row.get("project_name"),
            run_type: row.get("type"),
            ref_number: row.get("ref_number"),
            title: row
                .get::<Option<String>, _>("title")
                .filter(|s| !s.trim().is_empty()),
            ref_title: row
                .get::<Option<String>, _>("ref_title")
                .filter(|s| !s.is_empty()),
            status: row.get("status"),
            engine: row.get("engine"),
            role: row.get("role"),
            worker_count: row.get("worker_count"),
            pinned: row.get::<i64, _>("pinned") != 0,
            protected: row.get::<i64, _>("protected") != 0,
            unread: row.get::<i64, _>("unread") != 0,
            account_name: row.get("account_name"),
            repo_path: row
                .get::<Option<String>, _>("repo_path")
                .filter(|s| !s.trim().is_empty()),
            repo_provider: row.get("repo_provider"),
            last_activity_at: row.get("activity"),
        })
        .collect())
}

#[tauri::command]
pub async fn list_run_history(
    db: State<'_, Db>,
    query: Option<String>,
    unread_only: Option<bool>,
    before_at: Option<String>,
    before_id: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<HistoryRun>, String> {
    let before = before_at.as_deref().zip(before_id.as_deref());
    list_run_history_inner(
        db.inner(),
        query.as_deref(),
        unread_only.unwrap_or(false),
        before,
        limit.unwrap_or(DEFAULT_LIMIT),
    )
    .await
}

/// Mark a finished run unread again (the Dashboard's "Mark as unread"): its
/// result shows as new here and on the Remote Control Inbox until it is seen.
pub async fn mark_run_unread_inner(db: &Db, run_id: &str) -> Result<bool, String> {
    let done = sqlx::query("UPDATE runs SET seen_at = NULL WHERE id = ? AND finished_at IS NOT NULL AND seen_at IS NOT NULL")
        .bind(run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(done.rows_affected() > 0)
}

#[tauri::command]
pub async fn mark_run_unread(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
) -> Result<(), String> {
    if mark_run_unread_inner(db.inner(), &run_id).await? {
        crate::remote::live_lists::emit_runs_changed(&app);
    }
    Ok(())
}

/// The History rows a name search keeps: `WHERE` clause + its `LIKE` pattern.
fn search_filter(query: Option<&str>) -> Option<String> {
    query
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(like_pattern)
}

/// Mark every unread History run as seen (the Dashboard's "Mark all as read"),
/// or only those matching the name search when there is one. Workers stay as
/// they are (History leaves them out). Returns the runs it changed, so the
/// caller can undo with [`mark_runs_unread_inner`].
pub async fn mark_all_runs_seen_inner(db: &Db, query: Option<&str>) -> Result<Vec<String>, String> {
    let pat = search_filter(query);
    let mut sql = format!(
        "UPDATE runs AS r SET seen_at = ? \
         WHERE r.conductor_run_id IS NULL AND r.status != 'fetched' AND {UNREAD}"
    );
    if pat.is_some() {
        sql.push_str(" AND (r.title LIKE ? ESCAPE '\\' OR r.ref_title LIKE ? ESCAPE '\\')");
    }
    sql.push_str(" RETURNING id");
    let mut q = sqlx::query_scalar::<_, String>(&sql).bind(chrono::Utc::now().to_rfc3339());
    if let Some(p) = pat {
        q = q.bind(p.clone()).bind(p);
    }
    q.fetch_all(db).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn mark_all_runs_seen(
    app: AppHandle,
    db: State<'_, Db>,
    query: Option<String>,
) -> Result<Vec<String>, String> {
    let ids = mark_all_runs_seen_inner(db.inner(), query.as_deref()).await?;
    if !ids.is_empty() {
        crate::remote::live_lists::emit_runs_changed(&app);
    }
    Ok(ids)
}

/// Undo of "Mark all as read": these runs read as unread again.
pub async fn mark_runs_unread_inner(db: &Db, run_ids: &[String]) -> Result<u64, String> {
    let mut changed = 0;
    for id in run_ids {
        changed += u64::from(mark_run_unread_inner(db, id).await?);
    }
    Ok(changed)
}

#[tauri::command]
pub async fn mark_runs_unread(
    app: AppHandle,
    db: State<'_, Db>,
    run_ids: Vec<String>,
) -> Result<(), String> {
    if mark_runs_unread_inner(db.inner(), &run_ids).await? > 0 {
        crate::remote::live_lists::emit_runs_changed(&app);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slack_threads::tests::memory_db;

    async fn insert(
        db: &Db,
        id: &str,
        project: &str,
        status: &str,
        activity: &str,
        finished: Option<&str>,
        seen: Option<&str>,
    ) {
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, status, engine, created_at, started_at, finished_at, last_activity_at, seen_at, title) \
             VALUES (?, ?, 'session', ?, 'claude', '2026-11-01T00:00:00+00:00', '2026-11-01T00:00:01+00:00', ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(project)
        .bind(status)
        .bind(finished)
        .bind(activity)
        .bind(seen)
        .bind(format!("Run {id}"))
        .execute(db)
        .await
        .unwrap();
    }

    fn ids(rows: &[HistoryRun]) -> Vec<&str> {
        rows.iter().map(|r| r.run_id.as_str()).collect()
    }

    #[tokio::test]
    async fn lists_every_project_latest_first_and_pages() {
        let db = memory_db().await;
        insert(
            &db,
            "a",
            "p1",
            "done",
            "2026-11-10T01:00:00+00:00",
            Some("2026-11-10T01:00:00+00:00"),
            Some("2026-11-10T02:00:00+00:00"),
        )
        .await;
        insert(
            &db,
            "b",
            "p2",
            "done",
            "2026-11-12T01:00:00+00:00",
            Some("2026-11-12T01:00:00+00:00"),
            None,
        )
        .await;
        insert(
            &db,
            "c",
            "p1",
            "running",
            "2026-11-13T01:00:00+00:00",
            None,
            None,
        )
        .await;
        insert(
            &db,
            "d",
            "p2",
            "failed",
            "2026-11-11T01:00:00+00:00",
            Some("2026-11-11T01:00:00+00:00"),
            Some("2026-11-10T00:00:00+00:00"),
        )
        .await;
        // A worker and a never-started fetched run stay out.
        insert(
            &db,
            "w",
            "p1",
            "done",
            "2026-11-14T01:00:00+00:00",
            Some("2026-11-14T01:00:00+00:00"),
            None,
        )
        .await;
        sqlx::query("UPDATE runs SET conductor_run_id = 'c' WHERE id = 'w'")
            .execute(&db)
            .await
            .unwrap();
        insert(
            &db,
            "f",
            "p1",
            "fetched",
            "2026-11-15T01:00:00+00:00",
            None,
            None,
        )
        .await;

        let all = list_run_history_inner(&db, None, false, None, 0)
            .await
            .unwrap();
        assert_eq!(ids(&all), ["c", "b", "d", "a"]);
        assert_eq!(all[0].worker_count, 1);
        assert_eq!(all[1].project_name, "proj2");
        // Unread: finished after it was last seen (or never seen); a running run never is.
        let unread: Vec<bool> = all.iter().map(|r| r.unread).collect();
        assert_eq!(unread, [false, true, true, false]);

        let first = list_run_history_inner(&db, None, false, None, 2)
            .await
            .unwrap();
        assert_eq!(ids(&first), ["c", "b"]);
        let last = first.last().unwrap();
        let next = list_run_history_inner(
            &db,
            None,
            false,
            Some((&last.last_activity_at, &last.run_id)),
            2,
        )
        .await
        .unwrap();
        assert_eq!(ids(&next), ["d", "a"]);

        let only_unread = list_run_history_inner(&db, None, true, None, 0)
            .await
            .unwrap();
        assert_eq!(ids(&only_unread), ["b", "d"]);

        // "Mark as unread" brings a seen run back; a running one has nothing to clear.
        assert!(mark_run_unread_inner(&db, "a").await.unwrap());
        assert!(!mark_run_unread_inner(&db, "c").await.unwrap());
        let again = list_run_history_inner(&db, None, true, None, 0)
            .await
            .unwrap();
        assert_eq!(ids(&again), ["b", "d", "a"]);
    }

    #[tokio::test]
    async fn carries_account_and_repo() {
        let db = memory_db().await;
        insert(
            &db,
            "s",
            "p1",
            "done",
            "2026-11-10T01:00:00+00:00",
            Some("2026-11-10T01:00:00+00:00"),
            None,
        )
        .await;
        insert(
            &db,
            "pr",
            "p1",
            "done",
            "2026-11-11T01:00:00+00:00",
            Some("2026-11-11T01:00:00+00:00"),
            None,
        )
        .await;
        insert(
            &db,
            "cx",
            "p2",
            "done",
            "2026-11-12T01:00:00+00:00",
            Some("2026-11-12T01:00:00+00:00"),
            None,
        )
        .await;
        for q in [
            "INSERT INTO claude_accounts (id, label, config_dir, is_default, created_at) VALUES \
             ('acc1', 'Work', '/tmp/a1', 1, '2026-01-01'), ('acc2', 'Personal', '/tmp/a2', 0, '2026-01-01')",
            "INSERT INTO repos (id, project_id, name, path, github_owner, github_repo, created_at) \
             VALUES ('r1', 'p1', 'api', '/tmp/api', 'malme', 'lunchbox-api', '2026-01-01')",
            "UPDATE runs SET type = 'review_pr', ref_number = 412, repo_id = 'r1', claude_account_id = 'acc2' WHERE id = 'pr'",
            "UPDATE runs SET engine = 'codex' WHERE id = 'cx'",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        let all = list_run_history_inner(&db, None, false, None, 0)
            .await
            .unwrap();
        let by = |id: &str| all.iter().find(|r| r.run_id == id).unwrap().clone();
        assert_eq!(
            by("s").account_name.as_deref(),
            Some("Work"),
            "the default account"
        );
        assert_eq!(by("s").repo_path, None);
        assert_eq!(by("pr").account_name.as_deref(), Some("Personal"));
        assert_eq!(by("pr").repo_path.as_deref(), Some("malme/lunchbox-api"));
        assert_eq!(by("pr").repo_provider.as_deref(), Some("github"));
        assert_eq!(by("cx").account_name, None, "Codex has no Claude account");
    }

    #[tokio::test]
    async fn searches_by_name() {
        let db = memory_db().await;
        insert(
            &db,
            "x",
            "p1",
            "done",
            "2026-11-10T01:00:00+00:00",
            Some("2026-11-10T01:00:00+00:00"),
            None,
        )
        .await;
        insert(
            &db,
            "y",
            "p1",
            "done",
            "2026-11-11T01:00:00+00:00",
            Some("2026-11-11T01:00:00+00:00"),
            None,
        )
        .await;
        sqlx::query("UPDATE runs SET title = 'Fix 100% CPU' WHERE id = 'x'")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE runs SET title = NULL, ref_title = 'Broker policy' WHERE id = 'y'")
            .execute(&db)
            .await
            .unwrap();

        let hit = list_run_history_inner(&db, Some("100%"), false, None, 0)
            .await
            .unwrap();
        assert_eq!(ids(&hit), ["x"]);
        let by_ref = list_run_history_inner(&db, Some("broker"), false, None, 0)
            .await
            .unwrap();
        assert_eq!(ids(&by_ref), ["y"]);
        assert_eq!(by_ref[0].title, None);
        assert!(
            list_run_history_inner(&db, Some("  "), false, None, 0)
                .await
                .unwrap()
                .len()
                == 2
        );
    }

    #[tokio::test]
    async fn marks_all_read_and_undoes() {
        let db = memory_db().await;
        insert(
            &db,
            "a",
            "p1",
            "done",
            "2026-11-10T01:00:00+00:00",
            Some("2026-11-10T01:00:00+00:00"),
            None,
        )
        .await;
        insert(
            &db,
            "b",
            "p2",
            "failed",
            "2026-11-11T01:00:00+00:00",
            Some("2026-11-11T01:00:00+00:00"),
            Some("2026-11-10T00:00:00+00:00"),
        )
        .await;
        insert(
            &db,
            "c",
            "p1",
            "running",
            "2026-11-12T01:00:00+00:00",
            None,
            None,
        )
        .await;
        insert(
            &db,
            "s",
            "p1",
            "done",
            "2026-11-09T01:00:00+00:00",
            Some("2026-11-09T01:00:00+00:00"),
            Some("2026-11-09T02:00:00+00:00"),
        )
        .await;
        insert(
            &db,
            "w",
            "p1",
            "done",
            "2026-11-13T01:00:00+00:00",
            Some("2026-11-13T01:00:00+00:00"),
            None,
        )
        .await;
        sqlx::query("UPDATE runs SET conductor_run_id = 'c' WHERE id = 'w'")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE runs SET title = 'Deploy relay' WHERE id = 'b'")
            .execute(&db)
            .await
            .unwrap();

        // A search narrows it to the matching runs.
        assert_eq!(
            mark_all_runs_seen_inner(&db, Some("relay")).await.unwrap(),
            ["b"]
        );
        let unread = list_run_history_inner(&db, None, true, None, 0)
            .await
            .unwrap();
        assert_eq!(ids(&unread), ["a"]);

        // No search: the rest; running, already-seen and worker runs are left alone.
        let mut done = mark_all_runs_seen_inner(&db, None).await.unwrap();
        done.sort();
        assert_eq!(done, ["a"]);
        assert!(list_run_history_inner(&db, None, true, None, 0)
            .await
            .unwrap()
            .is_empty());
        let worker_unread: i64 =
            sqlx::query_scalar(&format!("SELECT {UNREAD} FROM runs r WHERE id = 'w'"))
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(worker_unread, 1);

        // Undo brings back exactly those.
        assert_eq!(
            mark_runs_unread_inner(&db, &["a".into(), "b".into()])
                .await
                .unwrap(),
            2
        );
        let back = list_run_history_inner(&db, None, true, None, 0)
            .await
            .unwrap();
        assert_eq!(ids(&back), ["b", "a"]);
    }
}
