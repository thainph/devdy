//! The desktop's session menu and Dashboard History for Remote Control (host
//! feature [`crate::remote::protocol::FEATURE_RUN_MENU`]): the run actions the
//! older run-action set lacks (protect, refetch the issue / PR, read the log),
//! the History list (paged, searchable, unread-only), mark all read / its Undo,
//! and the session rail's "Clear all".
//!
//! Every action is a [`crate::remote::command::RUN_MENU_ACTIONS`] entry: the
//! client's `run_actions` flag and `multi_run` gate them (a legacy single-run
//! link must not list or clear every run). Each one reuses the desktop
//! command's own logic, so both sides keep the same rules (a protected run is
//! never cleared, the History query is the desktop's).

use crate::remote::command::RejectReason;
use crate::remote::handler::{
    accept, command_ack, command_ack_count, reject, send_payload, HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, RunMetricsInfo, RunNowInfo, RunNowTool, StreamPayload};
use crate::runs::RunRegistry;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Most bytes of a log `run_log_read` sends (the end of the file).
pub const LOG_READ_MAX: u64 = 256 * 1024;
/// Longest History search a Controller may send.
const MAX_QUERY: usize = 200;
/// Most runs one `runs_mark_unread` may name.
const MAX_RUN_IDS: usize = 1000;

/// The issue / PR page on GitHub or GitLab for an issue / PR run whose repo is
/// known, else None — the desktop's `historyWebUrl` (GitLab assumes gitlab.com).
pub fn run_web_url(
    run_type: &str,
    provider: Option<&str>,
    repo_path: Option<&str>,
    ref_number: Option<i64>,
) -> Option<String> {
    if run_type == "session" {
        return None;
    }
    let path = repo_path.map(str::trim).filter(|p| !p.is_empty())?;
    let n = ref_number?;
    let issue = run_type == "analyze_issue";
    Some(if provider == Some("gitlab") {
        format!(
            "https://gitlab.com/{path}/-/{}/{n}",
            if issue { "issues" } else { "merge_requests" }
        )
    } else {
        format!(
            "https://github.com/{path}/{}/{n}",
            if issue { "issues" } else { "pull" }
        )
    })
}

/// Events per minute over every live run, summed bucket by bucket (series
/// aligned on their newest minute): the Dashboard's activity chart.
pub async fn live_activity(registry: &RunRegistry) -> Vec<u32> {
    let now = chrono::Utc::now();
    let ids: Vec<String> = registry.lock().await.keys().cloned().collect();
    sum_series(
        ids.iter()
            .filter_map(|id| crate::runs::runtime::get(id))
            .map(|a| a.events_per_minute(now)),
    )
}

/// What each live run is doing now, from the in-memory run activity: the
/// desktop Dashboard's "now" line (current or last tool) and its quiet clock.
pub async fn live_now(registry: &RunRegistry) -> Vec<RunNowInfo> {
    let mut ids: Vec<String> = registry.lock().await.keys().cloned().collect();
    ids.sort();
    ids.into_iter()
        .filter_map(|id| crate::runs::runtime::get(&id).map(|a| run_now(id, &a)))
        .collect()
}

fn run_now(run_id: String, a: &crate::runs::runtime::RunActivity) -> RunNowInfo {
    let tool = |t: &crate::runs::runtime::OpenTool| RunNowTool {
        name: t.name.clone(),
        summary: t.summary.clone(),
        started_at: t.started_at.to_rfc3339(),
    };
    RunNowInfo {
        run_id,
        current_tool: a.current_tool().map(tool),
        last_tool: a.last_tool().map(tool),
        last_event_at: a.last_event_at.map(|t| t.to_rfc3339()),
    }
}

/// Each live run's CPU / RAM and context use, as the desktop Dashboard shows
/// them ([`crate::remote::protocol::FEATURE_RUN_METRICS`]). `usage` is the
/// per-run process totals of the Host's existing process sampling (no `ps`
/// here); the context limit is the desktop's: the stream's model with the
/// run's effective (pinned / Settings) `[1m]` variant, or the user's override.
pub async fn live_metrics(
    registry: &RunRegistry,
    db: &crate::db::Db,
    usage: &std::collections::HashMap<String, (f64, u64)>,
) -> Vec<RunMetricsInfo> {
    let mut ids: Vec<String> = registry.lock().await.keys().cloned().collect();
    if ids.is_empty() {
        return vec![];
    }
    ids.sort();
    let selected = selected_models(db, &ids).await;
    let override_limit = sqlx::query_scalar::<_, String>(
        "SELECT value FROM settings WHERE key = 'context_limit_override'",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .and_then(|v| crate::runs::context_limit::parse_override(&v));
    ids.into_iter()
        .map(|id| {
            let a = crate::runs::runtime::get(&id).unwrap_or_default();
            let model = selected.get(&id).map(String::as_str);
            let res = usage.get(&id).copied();
            run_metrics(id, &a, model, res, override_limit)
        })
        .collect()
}

/// Each run's model for its context limit (may carry `[1m]`): a running run's
/// is the one it spawned with (`runs.model`); an idle one's is what its next
/// spawn uses — its pin when it belongs to the run's engine, else the
/// Settings model of that engine.
async fn selected_models(
    db: &crate::db::Db,
    ids: &[String],
) -> std::collections::HashMap<String, String> {
    let marks = vec!["?"; ids.len()].join(",");
    let sql =
        format!("SELECT id, engine, status, model, model_pin FROM runs WHERE id IN ({marks})");
    let mut q = sqlx::query_as::<_, (String, String, String, Option<String>, Option<String>)>(&sql);
    for id in ids {
        q = q.bind(id);
    }
    let rows = q.fetch_all(db).await.unwrap_or_default();
    let setting = |key: &'static str| async move {
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(db)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let (claude_model, codex_model) = (setting("claude_model").await, setting("codex_model").await);
    rows.into_iter()
        .filter_map(|(id, engine, status, model, pin)| {
            let selected = if status == "running" {
                model
            } else {
                let default = if engine == "codex" {
                    codex_model.clone()
                } else {
                    claude_model.clone()
                };
                crate::commands::runs::resolve_model_for_engine(&engine, pin, default)
            };
            selected.map(|m| (id, m))
        })
        .collect()
}

fn run_metrics(
    run_id: String,
    a: &crate::runs::runtime::RunActivity,
    selected_model: Option<&str>,
    usage: Option<(f64, u64)>,
    override_limit: Option<u64>,
) -> RunMetricsInfo {
    use crate::runs::context_limit::{merge_context_model, resolve_context_limit};
    let (cpu, rss_kb) = usage.unwrap_or((0.0, 0));
    let model = merge_context_model(a.model.as_deref(), selected_model);
    RunMetricsInfo {
        run_id,
        cpu: crate::runs::runtime_snapshot::round1(cpu),
        rss_bytes: rss_kb.saturating_mul(1024),
        context_used: a.context_tokens,
        context_limit: Some(resolve_context_limit(model.as_deref(), override_limit)),
    }
}

fn sum_series(series: impl Iterator<Item = Vec<u32>>) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for s in series {
        if s.len() > out.len() {
            let mut grown = vec![0; s.len() - out.len()];
            grown.extend_from_slice(&out);
            out = grown;
        }
        let off = out.len() - s.len();
        for (i, v) in s.into_iter().enumerate() {
            out[off + i] = out[off + i].saturating_add(v);
        }
    }
    out
}

pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    if !ctx.multi_run {
        return refuse(ctx, cmd, RejectReason::NotAllowed).await;
    }
    match action {
        "run_set_protected" => handle_set_protected(ctx, cmd).await,
        "run_refetch" => handle_refetch(ctx, cmd).await,
        "run_log_read" => handle_log_read(ctx, cmd).await,
        "run_history_list" => handle_history_list(ctx, cmd).await,
        "runs_mark_all_seen" => handle_mark_all_seen(ctx, cmd).await,
        "runs_mark_unread" => handle_mark_unread(ctx, cmd).await,
        "runs_clear_all" => handle_clear_all(ctx, cmd).await,
        _ => refuse(ctx, cmd, RejectReason::NotAllowed).await,
    }
}

async fn refuse(ctx: &HandlerCtx, cmd: &CmdPayload, reason: RejectReason) {
    reject(ctx, &cmd.action, cmd.run_id.as_deref(), reason).await;
    command_ack(ctx, cmd, false, Some(reason.as_str())).await;
}

/// Refuse with a stable code; the raw error only goes to the debug log.
async fn failed(ctx: &HandlerCtx, cmd: &CmdPayload, detail: &str) {
    tracing::debug!(event = "remote_run_menu_failed", action = %cmd.action, detail = %detail);
    refuse(ctx, cmd, RejectReason::ActionFailed).await;
}

async fn done(ctx: &HandlerCtx, cmd: &CmdPayload) {
    accept(ctx, &cmd.action, cmd.run_id.as_deref(), None).await;
    command_ack(ctx, cmd, true, None).await;
}

/// The run the command names (Gate 0 already proved it exists).
fn run_id(cmd: &CmdPayload) -> Option<&str> {
    cmd.run_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// A History search: trimmed, blank = none, too long = malformed.
fn search_query(raw: Option<&str>) -> Result<Option<&str>, RejectReason> {
    match raw.map(str::trim).filter(|q| !q.is_empty()) {
        Some(q) if q.chars().count() > MAX_QUERY => Err(RejectReason::Malformed),
        q => Ok(q),
    }
}

async fn handle_set_protected(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let (Some(id), Some(on)) = (run_id(cmd), cmd.enabled) else {
        return refuse(ctx, cmd, RejectReason::Malformed).await;
    };
    let result = sqlx::query("UPDATE runs SET protected = ? WHERE id = ?")
        .bind(i64::from(on))
        .bind(id)
        .execute(&ctx.db)
        .await;
    match result {
        Ok(r) if r.rows_affected() == 0 => refuse(ctx, cmd, RejectReason::NotFound).await,
        Ok(_) => {
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            done(ctx, cmd).await;
        }
        Err(e) => failed(ctx, cmd, &e.to_string()).await,
    }
}

/// "Refetch issue / PR": the desktop's `refetch_run` (the input markdown is
/// rewritten in place, the result and session are kept).
async fn handle_refetch(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let Some(id) = run_id(cmd) else {
        return refuse(ctx, cmd, RejectReason::Malformed).await;
    };
    if ctx.registry.lock().await.contains_key(id) {
        return refuse(ctx, cmd, RejectReason::RunActive).await;
    }
    match crate::commands::github::refetch_run_inner(&ctx.db, id.to_string()).await {
        Ok(_) => {
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            done(ctx, cmd).await;
        }
        Err(e) => failed(ctx, cmd, &e).await,
    }
}

/// Whether `id` is safe as a file name (run ids are UUIDs).
fn safe_file_stem(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `<project>/.devdy/runs/<id>.log`, when it is a regular file there: neither
/// `.devdy`, `runs` nor the log is a symlink, and its real path lies under the
/// canonical project's own `.devdy/runs` (not wherever a link points).
fn own_log_file(project_path: &Path, id: &str) -> Option<PathBuf> {
    if !safe_file_stem(id) {
        return None;
    }
    let project = project_path.canonicalize().ok()?;
    let devdy = project.join(".devdy");
    let dir = devdy.join("runs");
    let path = dir.join(format!("{id}.log"));
    for p in [&devdy, &dir] {
        if !std::fs::symlink_metadata(p).ok()?.is_dir() {
            return None;
        }
    }
    if !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    path.canonicalize().ok()?.starts_with(&dir).then_some(path)
}

/// The end of `path`: at most `max` bytes, cut to whole lines when cut at all.
fn read_tail(path: &Path, max: u64) -> std::io::Result<(String, u64, bool)> {
    let mut f = std::fs::File::open(path)?;
    let size = f.metadata()?.len();
    let truncated = size > max;
    if truncated {
        f.seek(SeekFrom::Start(size - max))?;
    }
    let mut buf = Vec::with_capacity(size.min(max) as usize);
    f.take(max).read_to_end(&mut buf)?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        if let Some(nl) = text.find('\n') {
            text.drain(..=nl);
        }
    }
    Ok((text, size, truncated))
}

/// A path as the Controller may see it: the home directory shown as `~`.
fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy().into_owned();
    match std::env::var("HOME").ok().filter(|h| !h.is_empty()) {
        Some(home) if s.starts_with(&home) => format!("~{}", &s[home.len()..]),
        _ => s,
    }
}

/// "Copy log path" / "View log file": the run's own log, project-scoped and
/// size-limited (its end).
async fn handle_log_read(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let Some(id) = run_id(cmd) else {
        return refuse(ctx, cmd, RejectReason::Malformed).await;
    };
    let project_path: Option<String> = sqlx::query_scalar(
        "SELECT p.path FROM runs r JOIN projects p ON p.id = r.project_id WHERE r.id = ?",
    )
    .bind(id)
    .fetch_optional(&ctx.db)
    .await
    .ok()
    .flatten();
    let Some(project_path) = project_path else {
        return refuse(ctx, cmd, RejectReason::NotFound).await;
    };
    // Path checks and the read touch the disk: off the async workers.
    let run = id.to_string();
    let read =
        tokio::task::spawn_blocking(move || match own_log_file(Path::new(&project_path), &run) {
            Some(p) => read_tail(&p, LOG_READ_MAX)
                .map(|(text, size, truncated)| (Some(display_path(&p)), text, size, truncated)),
            // No log yet: the Controller says so ("no log file yet").
            None => Ok((None, String::new(), 0, false)),
        })
        .await;
    let (path, text, size, truncated) = match read {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => return failed(ctx, cmd, &e.to_string()).await,
        Err(e) => return failed(ctx, cmd, &e.to_string()).await,
    };
    send_payload(
        ctx,
        StreamPayload::RunLog {
            command_id: cmd.command_id.clone(),
            run_id: id.to_string(),
            path,
            text,
            size,
            truncated,
        },
    )
    .await;
    done(ctx, cmd).await;
}

async fn handle_history_list(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let query = match search_query(cmd.query.as_deref()) {
        Ok(q) => q,
        Err(r) => return refuse(ctx, cmd, r).await,
    };
    let before = cmd.before_at.as_deref().zip(cmd.before_id.as_deref());
    match crate::runs::run_history::list_run_history_inner(
        &ctx.db,
        query,
        cmd.unread_only.unwrap_or(false),
        before,
        cmd.limit.unwrap_or(0),
    )
    .await
    {
        Ok(rows) => {
            send_payload(
                ctx,
                StreamPayload::RunHistoryPage {
                    command_id: cmd.command_id.clone(),
                    rows,
                },
            )
            .await;
            done(ctx, cmd).await;
        }
        Err(e) => failed(ctx, cmd, &e).await,
    }
}

async fn handle_mark_all_seen(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let query = match search_query(cmd.query.as_deref()) {
        Ok(q) => q,
        Err(r) => return refuse(ctx, cmd, r).await,
    };
    match crate::runs::run_history::mark_all_runs_seen_inner(&ctx.db, query).await {
        Ok(run_ids) => {
            if !run_ids.is_empty() {
                crate::remote::live_lists::emit_runs_changed(&ctx.app);
            }
            send_payload(
                ctx,
                StreamPayload::RunsMarkedSeen {
                    command_id: cmd.command_id.clone(),
                    run_ids,
                },
            )
            .await;
            done(ctx, cmd).await;
        }
        Err(e) => failed(ctx, cmd, &e).await,
    }
}

/// Undo of mark-all-read: these runs read as unread again.
async fn handle_mark_unread(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let ids: Vec<String> = cmd
        .run_ids
        .iter()
        .flatten()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if ids.is_empty() || ids.len() > MAX_RUN_IDS {
        return refuse(ctx, cmd, RejectReason::Malformed).await;
    }
    match crate::runs::run_history::mark_runs_unread_inner(&ctx.db, &ids).await {
        Ok(n) => {
            if n > 0 {
                crate::remote::live_lists::emit_runs_changed(&ctx.app);
            }
            done(ctx, cmd).await;
        }
        Err(e) => failed(ctx, cmd, &e).await,
    }
}

/// The session rail's "Clear all": the desktop's `delete_all_runs` (running
/// and protected runs — and the workers of a protected conductor — stay). The
/// ack says how many runs went.
async fn handle_clear_all(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let Some(project_id) = cmd
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return refuse(ctx, cmd, RejectReason::Malformed).await;
    };
    let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM projects WHERE id = ?")
        .bind(project_id)
        .fetch_optional(&ctx.db)
        .await
        .ok()
        .flatten();
    if known.is_none() {
        return refuse(ctx, cmd, RejectReason::NotFound).await;
    }
    match crate::commands::runs::delete_all_runs_inner(&ctx.app, &ctx.db, &ctx.registry, project_id)
        .await
    {
        Ok(n) => {
            accept(ctx, &cmd.action, None, Some(&format!("deleted={n}"))).await;
            command_ack_count(ctx, cmd, u64::from(n)).await;
        }
        Err(e) => failed(ctx, cmd, &e).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh scratch folder under the OS temp dir.
    fn scratch(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("devdy-run-menu-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn context_model_is_the_spawned_one_while_running_else_the_effective_one() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for q in [
            "CREATE TABLE runs (id TEXT PRIMARY KEY, engine TEXT, status TEXT, model TEXT, model_pin TEXT)",
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT)",
            "INSERT INTO settings VALUES ('claude_model', 'claude-sonnet-4-6'), ('codex_model', '')",
            // Running: pin / Settings changed since the spawn — keep the spawned model.
            "INSERT INTO runs VALUES ('live', 'claude', 'running', 'claude-opus-4-8[1m]', 'claude-haiku-4-5')",
            "INSERT INTO runs VALUES ('pinned', 'claude', 'done', 'claude-opus-4-8', 'claude-opus-4-8[1m]')",
            "INSERT INTO runs VALUES ('plain', 'claude', 'done', 'claude-opus-4-8', NULL)",
            "INSERT INTO runs VALUES ('codex', 'codex', 'done', 'gpt-5.5', NULL)",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        let ids: Vec<String> = ["live", "pinned", "plain", "codex"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let got = selected_models(&db, &ids).await;
        assert_eq!(
            got.get("live").map(String::as_str),
            Some("claude-opus-4-8[1m]")
        );
        assert_eq!(
            got.get("pinned").map(String::as_str),
            Some("claude-opus-4-8[1m]")
        );
        assert_eq!(
            got.get("plain").map(String::as_str),
            Some("claude-sonnet-4-6")
        );
        // Empty Settings model: the engine's own default (no entry).
        assert_eq!(got.get("codex"), None);
    }

    #[test]
    fn web_url_matches_the_desktop_history_link() {
        assert_eq!(
            run_web_url("review_pr", Some("github"), Some("o/r"), Some(12)).as_deref(),
            Some("https://github.com/o/r/pull/12")
        );
        assert_eq!(
            run_web_url("analyze_issue", None, Some("o/r"), Some(3)).as_deref(),
            Some("https://github.com/o/r/issues/3")
        );
        assert_eq!(
            run_web_url("review_pr", Some("gitlab"), Some("g/p"), Some(7)).as_deref(),
            Some("https://gitlab.com/g/p/-/merge_requests/7")
        );
        assert_eq!(
            run_web_url("analyze_issue", Some("gitlab"), Some("g/p"), Some(7)).as_deref(),
            Some("https://gitlab.com/g/p/-/issues/7")
        );
        assert_eq!(
            run_web_url("session", Some("github"), Some("o/r"), Some(1)),
            None
        );
        assert_eq!(
            run_web_url("review_pr", Some("github"), None, Some(1)),
            None
        );
        assert_eq!(
            run_web_url("review_pr", Some("github"), Some(" "), Some(1)),
            None
        );
        assert_eq!(
            run_web_url("review_pr", Some("github"), Some("o/r"), None),
            None
        );
    }

    #[test]
    fn run_metrics_are_numbers_with_the_desktop_context_limit() {
        let mut a = crate::runs::runtime::RunActivity::new("claude");
        a.observe(
            &serde_json::json!({"type": "system", "subtype": "init", "model": "claude-opus-4-8"}),
            chrono::Utc::now(),
        );
        a.observe(
            &serde_json::json!({"type": "assistant", "message": {"content": [], "usage": {"input_tokens": 10, "cache_read_input_tokens": 49_990}}}),
            chrono::Utc::now(),
        );
        let m = run_metrics("r".into(), &a, Some("opus[1m]"), Some((12.345, 2048)), None);
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            serde_json::json!({"run_id": "r", "cpu": 12.3, "rss_bytes": 2048 * 1024, "context_used": 50_000, "context_limit": 1_000_000})
        );
        // No process sample, no usage yet, the user's override.
        let m = run_metrics(
            "r2".into(),
            &crate::runs::runtime::RunActivity::new("codex"),
            None,
            None,
            Some(400_000),
        );
        assert_eq!(
            serde_json::to_value(&m).unwrap(),
            serde_json::json!({"run_id": "r2", "cpu": 0.0, "rss_bytes": 0, "context_limit": 400_000})
        );
    }

    #[test]
    fn run_now_carries_the_current_and_last_tool() {
        let mut a = crate::runs::runtime::RunActivity::new("claude");
        let now = chrono::Utc::now();
        let use_bash = serde_json::json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "pnpm test --token=ghp_secretsecretsecretsecret1234"}}
        ]}});
        a.observe(&use_bash, now);
        let v = serde_json::to_value(run_now("r".into(), &a)).unwrap();
        assert_eq!(v["run_id"], "r");
        assert_eq!(v["current_tool"]["name"], "Bash");
        assert!(
            !v["current_tool"]["summary"]
                .as_str()
                .unwrap()
                .contains("ghp_secret"),
            "summaries are sanitized"
        );
        assert!(v["last_event_at"].is_string());

        a.observe(
            &serde_json::json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "ok"}
            ]}}),
            now,
        );
        let v = serde_json::to_value(run_now("r".into(), &a)).unwrap();
        assert!(v.get("current_tool").is_none(), "nothing runs now");
        assert_eq!(v["last_tool"]["name"], "Bash");
    }

    #[test]
    fn activity_sums_series_aligned_on_the_newest_minute() {
        assert_eq!(sum_series(std::iter::empty()), Vec::<u32>::new());
        assert_eq!(
            sum_series(vec![vec![1, 2, 3], vec![10, 20]].into_iter()),
            vec![1, 12, 23]
        );
        assert_eq!(
            sum_series(vec![vec![5], vec![1, 1, 1]].into_iter()),
            vec![1, 1, 6]
        );
    }

    #[test]
    fn search_query_is_trimmed_and_bounded() {
        assert_eq!(search_query(None), Ok(None));
        assert_eq!(search_query(Some("   ")), Ok(None));
        assert_eq!(search_query(Some(" fix ")), Ok(Some("fix")));
        assert_eq!(
            search_query(Some(&"q".repeat(MAX_QUERY + 1))),
            Err(RejectReason::Malformed)
        );
    }

    #[test]
    fn only_safe_run_ids_name_a_log_file() {
        assert!(safe_file_stem("1b4e28ba-2fa1-11d2-883f-0016d3cca427"));
        for bad in ["", "../x", "a/b", "a\\b", "x.log", "..", &"a".repeat(129)] {
            assert!(!safe_file_stem(bad), "{bad}");
        }
    }

    #[test]
    fn log_file_stays_inside_the_project_runs_folder() {
        let tmp = scratch("scope");
        let project = tmp.join("proj");
        let runs = project.join(".devdy").join("runs");
        std::fs::create_dir_all(&runs).unwrap();
        std::fs::write(runs.join("r1.log"), "a\nb\n").unwrap();
        assert!(own_log_file(&project, "r1").is_some());
        assert!(own_log_file(&project, "missing").is_none());
        assert!(own_log_file(&project, "../r1").is_none());
        // A symlink pointing out of the project is not read.
        let outside = tmp.join("secret.txt");
        std::fs::write(&outside, "secret").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, runs.join("r2.log")).unwrap();
            assert!(own_log_file(&project, "r2").is_none());
        }
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_devdy_or_runs_folder_is_not_read() {
        let tmp = scratch("linked");
        // `.devdy` pointing at another folder that has a runs/r1.log.
        let elsewhere = tmp.join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("runs")).unwrap();
        std::fs::write(elsewhere.join("runs/r1.log"), "other\n").unwrap();
        let a = tmp.join("a");
        std::fs::create_dir_all(&a).unwrap();
        std::os::unix::fs::symlink(&elsewhere, a.join(".devdy")).unwrap();
        assert!(own_log_file(&a, "r1").is_none());
        // `runs` itself a link.
        let b = tmp.join("b");
        std::fs::create_dir_all(b.join(".devdy")).unwrap();
        std::os::unix::fs::symlink(elsewhere.join("runs"), b.join(".devdy/runs")).unwrap();
        assert!(own_log_file(&b, "r1").is_none());
        // A project reached through a link is judged by its canonical path.
        let c = tmp.join("c");
        std::fs::create_dir_all(c.join(".devdy/runs")).unwrap();
        std::fs::write(c.join(".devdy/runs/r1.log"), "ok\n").unwrap();
        std::os::unix::fs::symlink(&c, tmp.join("c-link")).unwrap();
        let got = own_log_file(&tmp.join("c-link"), "r1").unwrap();
        assert!(got.starts_with(c.canonicalize().unwrap()));
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn log_tail_keeps_whole_lines_and_reports_the_size() {
        let tmp = scratch("tail");
        let path = tmp.join("x.log");
        std::fs::write(&path, "first line\nsecond\nthird\n").unwrap();
        let (text, size, truncated) = read_tail(&path, 1024).unwrap();
        assert_eq!(
            (text.as_str(), size, truncated),
            ("first line\nsecond\nthird\n", 24, false)
        );
        let (text, size, truncated) = read_tail(&path, 10).unwrap();
        assert_eq!(size, 24);
        assert!(truncated);
        assert_eq!(text, "third\n", "the partial first line is dropped");
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn home_is_shown_as_tilde() {
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                let p = Path::new(&home).join("proj/.devdy/runs/r.log");
                assert_eq!(display_path(&p), "~/proj/.devdy/runs/r.log");
            }
        }
        assert_eq!(display_path(Path::new("/opt/x.log")), "/opt/x.log");
    }
}
