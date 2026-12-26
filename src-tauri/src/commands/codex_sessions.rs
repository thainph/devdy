//! Mirroring Codex sessions into Devdy — the Codex counterpart of [`sessions`].
//!
//! `codex app-server` (spawned by Devdy), the `codex` CLI, and the Codex VS Code
//! extension all persist conversations to the SAME rollout store under
//! `~/.codex/sessions/<YYYY>/<MM>/<DD>/rollout-<ts>-<thread-id>.jsonl`. Resuming a
//! thread (including across processes) APPENDS to the same file — verified — so a
//! rollout maps 1:1 to a Devdy run via the thread id Devdy stores as `session_id`.
//!
//! Unlike Claude (whose transcript already uses Devdy's `{type,message}` shape and
//! whose dir name IS the project), Codex needs:
//!   1. a translator from its rollout vocabulary into Devdy stream-json, and
//!   2. reading each file's `session_meta.cwd` to map it to a project (the tree is
//!      organized by date, not project).
//!
//! Everything after parsing reuses the engine-agnostic core in [`sessions`].

#[cfg(test)]
use super::sessions::ParsedTranscript;
use super::sessions::{
    emit_log_line, upsert_session_run_core, ParseState, SyncOutcome, TranscriptFormat, UsageTotals,
};
use crate::db::Db;
use chrono::TimeZone;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use tauri::State;

/// `~/.codex/sessions`, the rollout store of the global (legacy) Codex login.
pub(crate) fn codex_sessions_root() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let dir = Path::new(&home).join(".codex").join("sessions");
    dir.is_dir().then_some(dir)
}

/// The rollout store of one `CODEX_HOME` (`None` = the global `~/.codex`),
/// whether or not it exists yet.
pub(crate) fn sessions_root_of(codex_home: Option<&Path>) -> Option<PathBuf> {
    match codex_home {
        Some(home) => Some(home.join("sessions")),
        None => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".codex").join("sessions")),
    }
}

/// `(account id, <CODEX_HOME>/sessions)` of every managed Codex account, as of
/// the last [`codex_sessions_roots`] call — for the sync lookups below.
static ACCOUNT_ROOTS: LazyLock<Mutex<Vec<(String, PathBuf)>>> = LazyLock::new(Mutex::default);

/// Every rollout store Devdy reads: the global `~/.codex/sessions` (account
/// `None`) and each managed account's own (`Some(id)`), existing ones only.
/// Also refreshes the account list the sync lookups use.
pub(crate) async fn codex_sessions_roots(db: &sqlx::SqlitePool) -> Vec<(Option<String>, PathBuf)> {
    let accounts: Vec<(String, PathBuf)> = sqlx::query_as::<_, (String, String)>(
        "SELECT id, codex_home FROM codex_accounts ORDER BY created_at",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default()
    .into_iter()
    .filter(|(_, home)| !home.trim().is_empty())
    .map(|(id, home)| (id, PathBuf::from(home).join("sessions")))
    .collect();
    *ACCOUNT_ROOTS.lock().unwrap_or_else(|e| e.into_inner()) = accounts.clone();
    roots_with(codex_sessions_root(), accounts)
}

fn roots_with(
    global: Option<PathBuf>,
    accounts: Vec<(String, PathBuf)>,
) -> Vec<(Option<String>, PathBuf)> {
    global
        .map(|g| (None, g))
        .into_iter()
        .chain(accounts.into_iter().map(|(id, root)| (Some(id), root)))
        .filter(|(_, root)| root.is_dir())
        .collect()
}

/// [`codex_sessions_roots`] without the DB: the global store plus the account
/// stores known from its last call.
pub(crate) fn known_codex_sessions_roots() -> Vec<PathBuf> {
    let accounts = ACCOUNT_ROOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    roots_with(codex_sessions_root(), accounts)
        .into_iter()
        .map(|(_, root)| root)
        .collect()
}

/// The managed account whose rollout store holds `file` (`None`: the global
/// `~/.codex`, or no account matches).
pub(crate) fn codex_account_for_rollout(file: &Path) -> Option<String> {
    ACCOUNT_ROOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(_, root)| file.starts_with(root))
        .map(|(id, _)| id.clone())
}

/// Read just the first line of a rollout to get `(cwd, thread_id)` without
/// parsing the whole conversation — used to map a file to a project.
///
/// Returns `None` for subagent/forked rollouts. Codex's multi-agent mode
/// (`multi_agent_version: v2`, triggered e.g. by slash commands) spawns child
/// threads that each write their OWN rollout file with the SAME `cwd` as the
/// parent. Since Devdy maps a rollout to a project purely by `cwd`, importing
/// these forks would surface one conversation as several duplicate sessions
/// after a restart. Devdy only ever spawns top-level threads (`thread/start`,
/// `thread_source: "user"`), so skipping subagent/fork rollouts is safe.
pub(crate) fn rollout_meta(file: &Path) -> Option<(String, String)> {
    let v = read_session_meta(file)?;
    let p = v.get("payload")?;
    // Skip subagent spawns / forks — they belong to their parent thread, not a
    // standalone session.
    if p.get("thread_source").and_then(|x| x.as_str()) == Some("subagent")
        || p.get("parent_thread_id").is_some()
        || p.get("forked_from_id").is_some()
    {
        return None;
    }
    let cwd = p.get("cwd").and_then(|x| x.as_str())?.to_string();
    let id = p.get("id").and_then(|x| x.as_str())?.to_string();
    Some((cwd, id))
}

/// `rollout_meta` answers by path. A rollout's first line never changes once
/// written, so a found `(cwd, id)` stays valid; a `None` (subagent/fork, or a
/// first line not fully written yet) is re-read once the file's size changes.
static ROLLOUT_META: LazyLock<Mutex<HashMap<PathBuf, MetaEntry>>> = LazyLock::new(Mutex::default);

/// File size when read, and what `rollout_meta` found.
type MetaEntry = (u64, Option<(String, String)>);

/// Bound on remembered rollouts (paths, not contents); past it the caches are
/// reset, which only costs one more read of each file.
const MAX_CACHED_ROLLOUTS: usize = 20_000;

/// [`rollout_meta`], remembered per file (see [`ROLLOUT_META`]): the History
/// reconcile on every run view otherwise re-opens every rollout in the store.
pub(crate) fn rollout_meta_cached(file: &Path) -> Option<(String, String)> {
    let len = fs::metadata(file).ok()?.len();
    {
        let cache = ROLLOUT_META.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((seen_len, meta)) = cache.get(file) {
            if meta.is_some() || *seen_len == len {
                return meta.clone();
            }
        }
    }
    let meta = rollout_meta(file);
    let mut cache = ROLLOUT_META.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= MAX_CACHED_ROLLOUTS {
        cache.clear();
    }
    cache.insert(file.to_path_buf(), (len, meta.clone()));
    meta
}

/// The rollout's first line when it is a `session_meta` record. Only that line
/// is needed, so stream it rather than reading the whole (possibly large) file.
fn read_session_meta(file: &Path) -> Option<Value> {
    let reader = BufReader::new(fs::File::open(file).ok()?);
    let first = reader
        .lines()
        .map_while(Result::ok)
        .find(|l| !l.trim().is_empty())?;
    let v: Value = serde_json::from_str(&first).ok()?;
    (v.get("type").and_then(|x| x.as_str()) == Some("session_meta")).then_some(v)
}

/// Every rollout belonging to a thread under `root`: its own rollout plus the
/// subagent/fork rollouts spawned from it, transitively (a subagent can spawn
/// its own). Used when a session is deleted so no child rollout is left behind.
pub(crate) fn codex_thread_files(root: &Path, session_id: &str) -> Vec<PathBuf> {
    let suffix = format!("-{}.jsonl", session_id);
    let mut owned = Vec::new();
    // (file, own id, parent id) for every child rollout.
    let mut children: Vec<(PathBuf, String, String)> = Vec::new();
    for file in all_rollout_files(root) {
        if file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(&suffix))
        {
            owned.push(file);
            continue;
        }
        let Some(p) = read_session_meta(&file).and_then(|v| v.get("payload").cloned()) else {
            continue;
        };
        let parent = p
            .get("parent_thread_id")
            .or_else(|| p.get("forked_from_id"))
            .and_then(|x| x.as_str());
        let id = p.get("id").and_then(|x| x.as_str());
        if let (Some(parent), Some(id)) = (parent, id) {
            children.push((file, id.to_string(), parent.to_string()));
        }
    }

    let mut ids = std::collections::HashSet::from([session_id.to_string()]);
    loop {
        let before = children.len();
        let (hit, rest): (Vec<_>, Vec<_>) = children
            .into_iter()
            .partition(|(_, _, parent)| ids.contains(parent));
        children = rest;
        for (file, id, _) in hit {
            ids.insert(id);
            owned.push(file);
        }
        if children.len() == before {
            break;
        }
    }
    owned
}

/// Walk the date-organized rollout tree and return every `rollout-*.jsonl` path.
fn all_rollout_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl")
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("rollout-"))
            {
                out.push(path);
            }
        }
    }
    out
}

/// Rollout path by thread id, as of the last tree walk in [`codex_session_file`].
static ROLLOUT_PATHS: LazyLock<Mutex<HashMap<String, PathBuf>>> = LazyLock::new(Mutex::default);

/// Locate the rollout file for a thread id in any known rollout store (see
/// [`known_codex_sessions_roots`]). The id is the filename suffix
/// (`rollout-<ts>-<id>.jsonl`), so match on that rather than reading every file.
/// A walk of the stores records every rollout's path, so later lookups (each
/// run open / resume) skip it while the file is still there.
pub(crate) fn codex_session_file(session_id: &str) -> Option<PathBuf> {
    codex_session_file_in(&known_codex_sessions_roots(), session_id)
}

/// [`codex_session_file`] over the given rollout stores only.
pub(crate) fn codex_session_file_in(roots: &[PathBuf], session_id: &str) -> Option<PathBuf> {
    let cached = ROLLOUT_PATHS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(session_id)
        .cloned();
    if let Some(path) = cached.filter(|p| p.is_file() && roots.iter().any(|r| p.starts_with(r))) {
        return Some(path);
    }
    if roots.is_empty() {
        return None;
    }
    let suffix = format!("-{}.jsonl", session_id);
    let files: Vec<PathBuf> = roots.iter().flat_map(|r| all_rollout_files(r)).collect();
    {
        let mut paths = ROLLOUT_PATHS.lock().unwrap_or_else(|e| e.into_inner());
        paths.clear();
        if files.len() <= MAX_CACHED_ROLLOUTS {
            for file in &files {
                if let Some(id) = thread_id_from_rollout_name(file) {
                    paths.insert(id, file.clone());
                }
            }
        }
    }
    files.into_iter().find(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(&suffix))
    })
}

/// Map a Codex `function_call` to a Devdy tool_use `(name, input)`. Shell execs
/// render as `Bash`; everything else (MCP tools, etc.) keeps its own name.
fn map_function_call(name: &str, args: &Value) -> (String, Value) {
    match name {
        "exec_command" | "shell" | "local_shell" => {
            let command = args
                .get("cmd")
                .or_else(|| args.get("command"))
                .cloned()
                .unwrap_or_else(|| args.clone());
            (
                "Bash".to_string(),
                serde_json::json!({ "command": command }),
            )
        }
        "apply_patch" | "edit" | "edit_file" => ("Edit".to_string(), args.clone()),
        other => (other.to_string(), args.clone()),
    }
}

/// Translate a Codex rollout into a Devdy [`ParsedTranscript`].
#[cfg(test)]
pub(crate) fn parse_codex_rollout(file: &Path, project_path: &str) -> Option<ParsedTranscript> {
    super::sessions::parse_with(file, project_path, CODEX_FORMAT)
}

pub(crate) const CODEX_FORMAT: TranscriptFormat = TranscriptFormat {
    convert: convert_codex_line,
    require_turns: false,
};

/// Codex line converter (see [`TranscriptFormat`]).
///
/// Text turns come from the clean `event_msg` user/agent messages; tool calls
/// from `response_item` `function_call`/`function_call_output`. Codex `reasoning`
/// is encrypted (no plaintext) so it is omitted. Token usage is the last
/// cumulative `token_count` (mapped like the live sidecar's `mapCodexUsage`).
fn convert_codex_line(st: &mut ParseState, v: &Value, project_path: &str, out: &mut Vec<u8>) {
    let payload = v.get("payload");
    // Capture cwd (project match) and a model id wherever they first appear.
    if let Some(p) = payload {
        if !st.cwd_matches {
            if let Some(c) = p.get("cwd").and_then(|x| x.as_str()) {
                st.cwd_matches = crate::worktrees::cwd_in_project(project_path, c);
            }
        }
        if st.model.is_none() {
            if let Some(m) = p.get("model").and_then(|x| x.as_str()) {
                st.model = Some(m.to_string());
            }
        }
    }

    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        "event_msg" => {
            let Some(p) = payload else { return };
            match p.get("type").and_then(|x| x.as_str()).unwrap_or("") {
                "user_message" => {
                    if let Some(text) = p.get("message").and_then(|x| x.as_str()) {
                        // Drop a one-time <session-framing> seed Devdy prepended
                        // on resume — it is system framing, not the user's words.
                        let text = crate::conductor::strip_session_framing(text).trim();
                        if !text.is_empty() {
                            if st.first_message.is_none() {
                                st.first_message = Some(text.to_string());
                            }
                            emit_log_line(
                                st,
                                out,
                                &serde_json::json!({
                                    "type": "user",
                                    "message": { "role": "user", "content": text },
                                }),
                            );
                        }
                    }
                }
                "agent_message" => {
                    if let Some(text) = p.get("message").and_then(|x| x.as_str()) {
                        let text = text.trim();
                        if !text.is_empty() {
                            st.turn_count += 1;
                            emit_log_line(
                                st,
                                out,
                                &serde_json::json!({
                                    "type": "assistant",
                                    "message": { "role": "assistant",
                                        "content": [{ "type": "text", "text": text }] },
                                }),
                            );
                        }
                    }
                }
                "token_count" => {
                    // Cumulative session total; the last one wins.
                    if let Some(info) = p.get("info") {
                        let tot = info.get("total_token_usage").unwrap_or(info);
                        let g = |k: &str| tot.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
                        let cached = g("cached_input_tokens");
                        let input_total = g("input_tokens");
                        st.usage = UsageTotals {
                            input: (input_total - cached).max(0),
                            output: g("output_tokens") + g("reasoning_output_tokens"),
                            cache_creation: 0,
                            cache_read: cached,
                        };
                    }
                }
                _ => {}
            }
        }
        "response_item" => {
            let Some(p) = payload else { return };
            match p.get("type").and_then(|x| x.as_str()).unwrap_or("") {
                "function_call" => {
                    let name = p.get("name").and_then(|x| x.as_str()).unwrap_or("tool");
                    let call_id = p.get("call_id").and_then(|x| x.as_str()).unwrap_or("");
                    // `arguments` is a JSON-encoded string.
                    let args: Value = p
                        .get("arguments")
                        .and_then(|x| x.as_str())
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or(Value::Null);
                    let (tool_name, input) = map_function_call(name, &args);
                    emit_log_line(
                        st,
                        out,
                        &serde_json::json!({
                            "type": "assistant",
                            "message": { "role": "assistant", "content": [
                                { "type": "tool_use", "id": call_id, "name": tool_name, "input": input }
                            ] },
                        }),
                    );
                }
                "function_call_output" => {
                    let call_id = p.get("call_id").and_then(|x| x.as_str()).unwrap_or("");
                    let output = p
                        .get("output")
                        .and_then(|x| x.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            p.get("output").map(|v| v.to_string()).unwrap_or_default()
                        });
                    // Best-effort error flag from the shell exit footer.
                    let is_error = output.contains("exited with code")
                        && !output.contains("exited with code 0");
                    emit_log_line(
                        st,
                        out,
                        &serde_json::json!({
                            "type": "user",
                            "message": { "role": "user", "content": [
                                { "type": "tool_result", "tool_use_id": call_id,
                                  "content": output, "is_error": is_error }
                            ] },
                        }),
                    );
                }
                // message (duplicates event_msg text) and reasoning (encrypted)
                // are intentionally skipped.
                _ => {}
            }
        }
        _ => {}
    }
}

/// Codex upsert when the rollout path is already known (the watcher has it) —
/// avoids re-walking the whole `~/.codex/sessions` tree to locate the file.
pub(crate) async fn upsert_codex_session_file(
    db: &sqlx::SqlitePool,
    project_id: &str,
    project_name: &str,
    project_path: &str,
    session_id: &str,
    file: &Path,
    defer_when_busy: bool,
) -> Result<SyncOutcome, String> {
    upsert_session_run_core(
        db,
        project_id,
        project_name,
        project_path,
        session_id,
        "codex",
        file,
        CODEX_FORMAT,
        defer_when_busy,
    )
    .await
}

/// Reconcile every Codex rollout whose `cwd` matches a project into Devdy runs.
/// Scans the rollout tree once, reading only each file's first line to match the
/// project, then upserts the matching threads. Returns how many runs changed.
#[tauri::command]
pub async fn reconcile_codex_sessions(
    db: State<'_, Db>,
    project_id: String,
) -> Result<i64, String> {
    use sqlx::Row;

    let row = sqlx::query("SELECT name, path FROM projects WHERE id = ?")
        .bind(&project_id)
        .fetch_one(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    let project_name: String = row.get("name");
    let project_path: String = row.get("path");

    // The global store and every managed account's own.
    let roots = codex_sessions_roots(db.inner()).await;
    if roots.is_empty() {
        return Ok(0);
    }

    // The tree walk + first-line reads are blocking I/O; do them off the runtime.
    let matching = {
        let (dirs, project_path) = (
            roots.iter().map(|(_, r)| r.clone()).collect::<Vec<_>>(),
            project_path.clone(),
        );
        super::sessions::blocking(move || {
            dirs.iter()
                .flat_map(|root| all_rollout_files(root))
                .filter_map(|file| {
                    let (cwd, thread_id) = rollout_meta_cached(&file)?;
                    (cwd == project_path).then_some((file, thread_id))
                })
                .collect::<Vec<_>>()
        })
        .await?
    };

    let mut changed = 0i64;
    for (file, thread_id) in matching {
        match upsert_codex_session_file(
            db.inner(),
            &project_id,
            &project_name,
            &project_path,
            &thread_id,
            &file,
            true,
        )
        .await
        {
            Ok(SyncOutcome::Imported(_)) | Ok(SyncOutcome::Updated(_)) => changed += 1,
            _ => {}
        }
    }

    // Populate each store's plan-usage snapshot (the global one, or its
    // account's) from its newest rollout so the budget badge / settings panel
    // show a % even before the first live run.
    for (account_id, root) in roots {
        if let Ok(Some(rl)) =
            super::sessions::blocking(move || latest_codex_rate_limits_any(&root)).await
        {
            let key = super::codex_accounts::codex_plan_usage_key(account_id.as_deref());
            persist_codex_plan_usage_at(db.inner(), &key, &rl).await;
        }
    }
    Ok(changed)
}

// ── Codex plan-usage (rate-limit) capture ─────────────────────────────────
//
// Codex exposes the account's plan rate-limits (the "% used" behind `/status`)
// via the app-server `account/rateLimits/read` RPC and writes the same data into
// each rollout's `token_count` events. Both shapes are normalized here into the
// SAME `plan_usage` snapshot the Claude path stores, under the settings key
// `plan_usage_codex`, so the badge / settings / budget logic are shared.

/// One RateLimitWindow field, tolerating both the app-server camelCase
/// (`usedPercent`, `windowDurationMins`, `resetsAt`) and the rollout snake_case
/// (`used_percent`, `window_minutes`, `resets_at`).
fn cx_num(w: &Value, camel: &str, snake: &str) -> Option<f64> {
    w.get(camel)
        .and_then(|v| v.as_f64())
        .or_else(|| w.get(snake).and_then(|v| v.as_f64()))
}

/// Build a normalized plan-usage window `{ utilization, resets_at, status, status_at }`
/// from a codex RateLimitWindow, converting the unix-seconds reset to RFC3339.
fn cx_window(w: &Value) -> Value {
    let util = cx_num(w, "usedPercent", "used_percent");
    let resets_at = cx_num(w, "resetsAt", "resets_at")
        .and_then(|ts| chrono::Utc.timestamp_opt(ts as i64, 0).single())
        .map(|dt| dt.to_rfc3339());
    serde_json::json!({
        "utilization": util,
        "resets_at": resets_at,
        "status": null,
        "status_at": null,
    })
}

/// Convert a codex RateLimitSnapshot (`{ primary, secondary, planType, ... }`)
/// into the shared plan-usage snapshot. Windows are routed by their duration:
/// ≤ 1 day → the rolling 5h window, else the weekly window (codex reports them
/// as `primary`/`secondary` in no fixed order). Returns `None` when neither
/// window carries a usable `%`.
pub(crate) fn codex_rate_limits_to_snapshot(rl: &Value) -> Option<Value> {
    // Accept either the bare snapshot or the `{ rateLimits: {...} }` wrapper.
    let rl = rl.get("rateLimits").unwrap_or(rl);
    let mut five_hour = serde_json::json!({ "utilization": null, "resets_at": null, "status": null, "status_at": null });
    let mut seven_day = five_hour.clone();
    let mut have = false;

    for key in ["primary", "secondary"] {
        let Some(w) = rl.get(key).filter(|v| v.is_object()) else {
            continue;
        };
        if cx_num(w, "usedPercent", "used_percent").is_none() {
            continue;
        }
        let mins = cx_num(w, "windowDurationMins", "window_minutes").unwrap_or(0.0);
        if mins > 0.0 && mins <= 1440.0 {
            five_hour = cx_window(w);
        } else {
            seven_day = cx_window(w);
        }
        have = true;
    }
    if !have {
        return None;
    }

    let plan_type = rl
        .get("planType")
        .or_else(|| rl.get("plan_type"))
        .and_then(|v| v.as_str());
    Some(serde_json::json!({
        "captured_at": chrono::Utc::now().to_rfc3339(),
        "subscription_type": plan_type,
        "rate_limits_available": true,
        "windows": {
            "five_hour": five_hour,
            "seven_day": seven_day,
            "seven_day_opus": { "utilization": null, "resets_at": null, "status": null, "status_at": null },
            "seven_day_sonnet": { "utilization": null, "resets_at": null, "status": null, "status_at": null },
        },
    }))
}

/// The `rate_limits` object of one rollout line, when it is a `token_count`
/// event carrying them. A substring check gates the JSON parse, so the bulk of a
/// rollout (messages, tool output) is skipped without parsing.
fn rate_limits_from_line(line: &str) -> Option<Value> {
    let line = line.trim();
    if line.is_empty() || !line.contains("rate_limits") {
        return None;
    }
    let v = serde_json::from_str::<Value>(line).ok()?;
    let p = v.get("payload").unwrap_or(&v);
    if p.get("type").and_then(|t| t.as_str()) != Some("token_count") {
        return None;
    }
    p.get("rate_limits").filter(|x| x.is_object()).cloned()
}

/// Scan a rollout for the LAST `token_count` event that carries `rate_limits`.
pub(crate) fn latest_codex_rate_limits(file: &Path) -> Option<Value> {
    let f = fs::File::open(file).ok()?;
    let mut latest: Option<Value> = None;
    for line in BufReader::new(f).lines() {
        let Ok(line) = line else { break };
        if let Some(rl) = rate_limits_from_line(&line) {
            latest = Some(rl);
        }
    }
    latest
}

/// Per-rollout read position for [`tail_rate_limits`].
#[derive(Default)]
pub(crate) struct RateLimitTail {
    /// Bytes already consumed — always the end of a complete line.
    offset: u64,
    /// Identity (inode) of the file `offset` belongs to, so a rollout that was
    /// replaced under the same path is re-read from the start.
    file_id: Option<u64>,
}

/// Incremental [`latest_codex_rate_limits`]: read only the lines appended since
/// the previous call for this `state` and return the newest `rate_limits` among
/// them (`None` when nothing new carries any). Live Codex runs append to their
/// rollout constantly and the watcher fires on each burst, so re-reading a
/// multi-MB file every time is not an option. A trailing line still being
/// written is left for the next call; a shrunk or replaced file restarts at 0.
/// Blocking — call it off the async runtime.
pub(crate) fn tail_rate_limits(state: &mut RateLimitTail, file: &Path) -> Option<Value> {
    use std::io::{Read, Seek, SeekFrom};

    let mut f = fs::File::open(file).ok()?;
    let meta = f.metadata().ok()?;
    #[cfg(unix)]
    let file_id = Some(std::os::unix::fs::MetadataExt::ino(&meta));
    #[cfg(not(unix))]
    let file_id = None;
    let len = meta.len();
    if len < state.offset || file_id != state.file_id {
        state.offset = 0;
        state.file_id = file_id;
    }
    if len == state.offset {
        return None;
    }
    f.seek(SeekFrom::Start(state.offset)).ok()?;

    let mut reader = BufReader::new(f.take(len - state.offset));
    let mut latest: Option<Value> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        let Ok(n) = reader.read_until(b'\n', &mut line) else {
            break;
        };
        // EOF, or a partial line the writer hasn't finished: stop before it.
        if n == 0 || line.last() != Some(&b'\n') {
            break;
        }
        state.offset += n as u64;
        if let Some(rl) = std::str::from_utf8(&line)
            .ok()
            .and_then(rate_limits_from_line)
        {
            latest = Some(rl);
        }
    }
    latest
}

/// The thread id embedded in a rollout's file name
/// (`rollout-<ts>-<thread-uuid>.jsonl`), without opening the file.
pub(crate) fn thread_id_from_rollout_name(file: &Path) -> Option<String> {
    let stem = file.file_stem()?.to_str()?.strip_prefix("rollout-")?;
    let id = stem.get(stem.len().checked_sub(36)?..)?;
    uuid::Uuid::parse_str(id).ok()?;
    Some(id.to_string())
}

/// Newest rollout across the whole store that has usable rate-limits — used at
/// reconcile time to seed the snapshot regardless of which project it came from.
fn latest_codex_rate_limits_any(root: &Path) -> Option<Value> {
    let mut files = all_rollout_files(root);
    files.sort();
    for file in files.into_iter().rev() {
        if let Some(rl) = latest_codex_rate_limits(&file) {
            if codex_rate_limits_to_snapshot(&rl).is_some() {
                return Some(rl);
            }
        }
    }
    None
}

/// Persist a codex RateLimitSnapshot as the latest state under `key`
/// (`plan_usage_codex`, or an account's `plan_usage_codex:<id>`). No-op
/// (returns false) when the snapshot has no usable window.
pub(crate) async fn persist_codex_plan_usage_at(
    db_pool: &sqlx::SqlitePool,
    key: &str,
    rl: &Value,
) -> bool {
    let Some(snapshot) = codex_rate_limits_to_snapshot(rl) else {
        return false;
    };
    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(key)
        .bind(snapshot.to_string())
        .execute(db_pool)
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(name: &str, content: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "devdy_codex_test_{}_{}.jsonl",
            name,
            std::process::id()
        ));
        let mut f = fs::File::create(&p).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        p
    }

    const ROLLOUT: &str = concat!(
        r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-1","model":"gpt-x"}}"#,
        "\n",
        r#"{"type":"event_msg","payload":{"type":"user_message","message":"Build me a thing"}}"#,
        "\n",
        r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Sure"}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"c1","arguments":"{\"command\":\"ls\"}"}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"file.txt"}}"#,
        "\n",
        r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":20,"output_tokens":30,"reasoning_output_tokens":5}}}}"#,
        "\n",
    );

    #[test]
    fn parse_codex_rollout_translates_turns_tools_usage() {
        let f = temp_file("basic", ROLLOUT);
        let p = parse_codex_rollout(&f, "/proj").expect("should parse");
        assert_eq!(p.turn_count, 1); // one agent_message
        assert_eq!(p.model.as_deref(), Some("gpt-x"));
        assert_eq!(p.usage.input, 80); // 100 input - 20 cached
        assert_eq!(p.usage.cache_read, 20);
        assert_eq!(p.usage.output, 35); // 30 output + 5 reasoning
        assert!(p.title.contains("Build"));
        // user + agent text + tool_use + tool_result = 4 log lines.
        assert_eq!(p.log.lines().count(), 4);
        let _ = fs::remove_file(&f);
    }

    use crate::commands::sessions::test_support::*;

    const CODEX_PARTS: [&str; 3] = [
        concat!(
            r#"{"type":"session_meta","payload":{"cwd":"{CWD}","id":"s1","model":"gpt-x"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"<session-framing>\nseed\n</session-framing>\n\nSửa lỗi"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"reasoning","encrypted_content":"zzz"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c1","arguments":"{\"cmd\":\"ls\"}"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"exited with code 1"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":20,"output_tokens":30,"reasoning_output_tokens":5}}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Xong ✅"}}"#,
            "\n",
        ),
        concat!(
            r#"{"type":"turn_context","payload":{"cwd":"{CWD}","model":"gpt-y"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Thêm test"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":300,"cached_input_tokens":200,"output_tokens":60,"reasoning_output_tokens":0}}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Đã thêm"}}"#,
            "\n",
        ),
        concat!(
            r#"{"type":"session_meta","payload":{"cwd":"{CWD}","id":"s1"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Other"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"input_tokens":5,"output_tokens":5}}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Ok"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"More"}}"#,
            "\n",
        ),
    ];

    #[test]
    fn incremental_conversion_equals_full_parse_codex() {
        let content = CODEX_PARTS[..2].concat().replace("{CWD}", "/proj");
        for chunk in [1, 2, 3, 5, 7, 13, 64, 333, content.len()] {
            assert_incremental_equals_full(&content, "/proj", CODEX_FORMAT, chunk);
        }
        let f = temp_file("incr_full", &content);
        let p = parse_codex_rollout(&f, "/proj").unwrap();
        assert_eq!(p.turn_count, 2);
        // The last cumulative token_count wins.
        assert_eq!(
            p.usage,
            UsageTotals {
                input: 100,
                output: 60,
                cache_creation: 0,
                cache_read: 200
            }
        );
        assert_eq!(p.title, "Sửa lỗi");
        let _ = fs::remove_file(&f);
    }

    #[tokio::test]
    async fn sync_appends_incrementally_and_rebuilds_atomically_codex() {
        assert_sync_lifecycle("codex", CODEX_FORMAT, CODEX_PARTS).await;
    }

    #[test]
    fn parse_codex_rollout_hides_session_framing_seed() {
        let rollout = concat!(
            r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-2"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"<session-framing>\nYou are a normal coding assistant session...\n</session-framing>\n\nFix the login bug"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"Done"}}"#,
            "\n",
        );
        let f = temp_file("framing", rollout);
        let p = parse_codex_rollout(&f, "/proj").expect("should parse");
        assert!(!p.log.contains("session-framing"), "seed leaked: {}", p.log);
        assert!(p.log.contains("Fix the login bug"));
        assert_eq!(p.title, "Fix the login bug");
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn parse_codex_rollout_rejects_wrong_cwd() {
        let f = temp_file("cwd", ROLLOUT);
        assert!(parse_codex_rollout(&f, "/somewhere-else").is_none());
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn codex_rate_limits_routes_windows_by_duration() {
        // app-server camelCase shape: primary is the weekly window (10080 min),
        // secondary is the 5h window (300 min) — routed by duration, not name.
        let rl = serde_json::json!({
            "primary": { "usedPercent": 38.0, "windowDurationMins": 10080, "resetsAt": 1785213453i64 },
            "secondary": { "usedPercent": 12.0, "windowDurationMins": 300, "resetsAt": 1782373251i64 },
            "planType": "team",
        });
        let snap = codex_rate_limits_to_snapshot(&rl).expect("snapshot");
        assert_eq!(snap["subscription_type"], "team");
        assert_eq!(snap["rate_limits_available"], true);
        assert_eq!(snap["windows"]["five_hour"]["utilization"], 12.0);
        assert_eq!(snap["windows"]["seven_day"]["utilization"], 38.0);
        assert_eq!(
            snap["windows"]["seven_day_opus"]["utilization"],
            Value::Null
        );
        // resets_at converted from unix seconds to RFC3339.
        assert!(snap["windows"]["seven_day"]["resets_at"]
            .as_str()
            .unwrap()
            .starts_with("20"));
    }

    #[test]
    fn codex_rate_limits_snake_case_and_null_secondary() {
        // Rollout snake_case shape with only a weekly window populated.
        let rl = serde_json::json!({
            "primary": { "used_percent": 77.0, "window_minutes": 10080, "resets_at": 1776707194i64 },
            "secondary": null,
            "plan_type": "free",
        });
        let snap = codex_rate_limits_to_snapshot(&rl).expect("snapshot");
        assert_eq!(snap["subscription_type"], "free");
        assert_eq!(snap["windows"]["seven_day"]["utilization"], 77.0);
        assert_eq!(snap["windows"]["five_hour"]["utilization"], Value::Null);
    }

    #[test]
    fn codex_rate_limits_empty_returns_none() {
        let rl = serde_json::json!({ "primary": null, "secondary": null, "planType": "pro" });
        assert!(codex_rate_limits_to_snapshot(&rl).is_none());
    }

    fn token_count(pct: f64) -> String {
        format!(
            r#"{{"type":"event_msg","payload":{{"type":"token_count","rate_limits":{{"primary":{{"used_percent":{pct},"window_minutes":300}}}}}}}}"#
        )
    }

    fn pct(rl: &Value) -> f64 {
        rl["primary"]["used_percent"].as_f64().unwrap()
    }

    #[test]
    fn tail_rate_limits_reads_only_appended_lines() {
        let f = temp_file(
            "tail",
            &format!(
                "{}\n{}\n",
                ROLLOUT.lines().next().unwrap(),
                token_count(10.0)
            ),
        );
        let mut st = RateLimitTail::default();
        assert_eq!(pct(&tail_rate_limits(&mut st, &f).unwrap()), 10.0);
        // Nothing appended → nothing new (the caller keeps its last snapshot).
        assert!(tail_rate_limits(&mut st, &f).is_none());

        // Append a non-rate-limit line and two token_counts: the newest wins.
        let mut h = fs::OpenOptions::new().append(true).open(&f).unwrap();
        writeln!(
            h,
            r#"{{"type":"event_msg","payload":{{"type":"agent_message","message":"x"}}}}"#
        )
        .unwrap();
        writeln!(h, "{}", token_count(20.0)).unwrap();
        writeln!(h, "{}", token_count(30.0)).unwrap();
        assert_eq!(pct(&tail_rate_limits(&mut st, &f).unwrap()), 30.0);
        assert_eq!(st.offset, fs::metadata(&f).unwrap().len());
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn tail_rate_limits_waits_for_a_partial_line() {
        let f = temp_file("tail_partial", "");
        let mut st = RateLimitTail::default();
        let line = token_count(42.0);
        let (head, rest) = line.split_at(20);
        let mut h = fs::OpenOptions::new().append(true).open(&f).unwrap();
        write!(h, "{head}").unwrap();
        // Half-written line: not consumed, offset stays put.
        assert!(tail_rate_limits(&mut st, &f).is_none());
        assert_eq!(st.offset, 0);
        writeln!(h, "{rest}").unwrap();
        assert_eq!(pct(&tail_rate_limits(&mut st, &f).unwrap()), 42.0);
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn tail_rate_limits_restarts_on_truncate_and_replace() {
        let f = temp_file(
            "tail_trunc",
            &format!("{}\n{}\n", token_count(10.0), token_count(11.0)),
        );
        let mut st = RateLimitTail::default();
        assert_eq!(pct(&tail_rate_limits(&mut st, &f).unwrap()), 11.0);

        // Truncated to something shorter than the offset → re-read from 0.
        fs::write(&f, format!("{}\n", token_count(5.0))).unwrap();
        assert_eq!(pct(&tail_rate_limits(&mut st, &f).unwrap()), 5.0);

        // Replaced by a new (longer) file under the same path → new inode, from 0.
        let tmp = f.with_extension("new");
        fs::write(
            &tmp,
            format!(
                "{}\n{}\n{}\n",
                token_count(1.0),
                token_count(2.0),
                token_count(7.0)
            ),
        )
        .unwrap();
        fs::rename(&tmp, &f).unwrap();
        assert_eq!(pct(&tail_rate_limits(&mut st, &f).unwrap()), 7.0);
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn thread_id_from_rollout_name_parses_suffix() {
        let p =
            Path::new("/x/rollout-2025-05-07T17-24-21-5973b6c0-94b8-487b-a530-2aeb6098ae0e.jsonl");
        assert_eq!(
            thread_id_from_rollout_name(p).as_deref(),
            Some("5973b6c0-94b8-487b-a530-2aeb6098ae0e")
        );
        assert!(thread_id_from_rollout_name(Path::new("/x/rollout-1-thread-1.jsonl")).is_none());
        assert!(thread_id_from_rollout_name(Path::new("/x/abc.jsonl")).is_none());
    }

    #[test]
    fn rollout_meta_reads_first_line_only() {
        let f = temp_file("meta", ROLLOUT);
        let (cwd, id) = rollout_meta(&f).expect("meta");
        assert_eq!(cwd, "/proj");
        assert_eq!(id, "thread-1");
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn rollout_meta_skips_subagent_and_fork_threads() {
        // A subagent spawn (multi-agent v2) shares the parent's cwd but must not
        // be imported as its own session.
        let subagent = concat!(
            r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-2","thread_source":"subagent","parent_thread_id":"thread-1","forked_from_id":"thread-1"}}"#,
            "\n",
        );
        let f = temp_file("subagent", subagent);
        assert!(rollout_meta(&f).is_none());
        let _ = fs::remove_file(&f);

        // A plain fork (parent_thread_id present, no explicit subagent source).
        let fork = concat!(
            r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-3","parent_thread_id":"thread-1"}}"#,
            "\n",
        );
        let f = temp_file("fork", fork);
        assert!(rollout_meta(&f).is_none());
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn codex_thread_files_collects_subagents_transitively() {
        let root = std::env::temp_dir().join(format!("devdy_codex_thread_{}", std::process::id()));
        let day = root.join("2026").join("10").join("17");
        fs::create_dir_all(&day).unwrap();
        let write = |name: &str, meta: &str| {
            let p = day.join(name);
            fs::write(&p, format!("{meta}\n")).unwrap();
            p
        };
        let main = write(
            "rollout-1-thread-1.jsonl",
            r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-1"}}"#,
        );
        let sub = write(
            "rollout-2-thread-2.jsonl",
            r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-2","thread_source":"subagent","parent_thread_id":"thread-1"}}"#,
        );
        // A subagent of the subagent, and a fork of the main thread.
        let nested = write(
            "rollout-3-thread-3.jsonl",
            r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-3","parent_thread_id":"thread-2"}}"#,
        );
        let fork = write(
            "rollout-4-thread-4.jsonl",
            r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-4","forked_from_id":"thread-1"}}"#,
        );
        let other = write(
            "rollout-5-thread-9.jsonl",
            r#"{"type":"session_meta","payload":{"cwd":"/proj","id":"thread-9"}}"#,
        );

        let mut got = codex_thread_files(&root, "thread-1");
        got.sort();
        let mut want = vec![main, sub, nested, fork];
        want.sort();
        assert_eq!(got, want);
        assert!(!got.contains(&other));
        let _ = fs::remove_dir_all(&root);
    }
}
