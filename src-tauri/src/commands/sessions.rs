//! Mirroring externally-created Claude sessions into Devdy.
//!
//! Devdy spawns the Claude Agent SDK, which reads/writes its conversation
//! transcripts to the SAME store the `claude` CLI / VS Code extension use:
//! `~/.claude/projects/<encoded-cwd>/<session-id>.jsonl`. That's why sessions
//! started in Devdy show up in the CLI. This module does the reverse: it
//! discovers the transcripts living there for a project's working dir and mirrors
//! each as a Devdy `session` run — automatically, via `reconcile_claude_sessions`
//! (on project open) and the live `session_watcher` — so the user can read their
//! history and continue them via the normal resume path (`resume_run`). There is
//! no manual import step; the Codex counterpart works the same way.
//!
//! The transcript's `user` / `assistant` entries already carry the
//! `{ type, message }` shape Devdy's stream-json renderer expects, so mirroring
//! is mostly: filter to those lines, re-emit them into a `.devdy/runs/<id>.log`,
//! and create a run row pointing at the captured `session_id`.

use crate::db::Db;
use crate::runs::sidecar::insert_usage_from_result;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use tauri::State;
use uuid::Uuid;

/// Encode an absolute path the way Claude Code names its per-project session
/// directory: every non-alphanumeric character becomes `-`
/// (e.g. `/Users/x/Tools/devdy` → `-Users-x-Tools-devdy`).
pub(crate) fn encode_project_dir(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub(crate) fn claude_sessions_dir(project_path: &str) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let dir = Path::new(&home)
        .join(".claude")
        .join("projects")
        .join(encode_project_dir(project_path));
    dir.is_dir().then_some(dir)
}

/// All existing transcript dirs for a project's cwd: the global `~/.claude`
/// store plus every managed multi-account config dir (AC-011). External Claude
/// sessions may live under any account profile, so mirroring must scan them all.
pub(crate) async fn claude_sessions_dirs(
    db: &sqlx::SqlitePool,
    project_path: &str,
) -> Vec<PathBuf> {
    let encoded = encode_project_dir(project_path);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = claude_sessions_dir(project_path) {
        dirs.push(dir);
    }
    for cfg in crate::commands::claude_accounts::account_config_dirs(db).await {
        let dir = Path::new(&cfg).join("projects").join(&encoded);
        if dir.is_dir() {
            dirs.push(dir);
        }
    }
    dirs
}

/// Accumulated token usage parsed out of a transcript's assistant turns.
#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub(crate) struct UsageTotals {
    pub input: i64,
    pub output: i64,
    pub cache_creation: i64,
    pub cache_read: i64,
}

/// A whole transcript parsed in one pass (tests compare syncs against it).
#[cfg(test)]
pub(crate) struct ParsedTranscript {
    /// Devdy stream-json log: one `{ type, message }` line per user/assistant
    /// turn (sidechains skipped), which `parseStreamLog` renders directly.
    pub log: String,
    /// Resolved display title (ai-title, else first user message).
    pub title: String,
    pub model: Option<String>,
    /// Number of assistant turns — also the multiplier for usage.
    pub turn_count: i64,
    pub usage: UsageTotals,
}

/// What a transcript conversion carries from one line to the next. Every line
/// converts on its own (its log output depends only on the line); only these
/// summaries accumulate, so a sync can resume at any line boundary from a saved
/// copy and land exactly where a parse from byte 0 would.
#[derive(Default, Clone, PartialEq, Eq, Debug)]
pub(crate) struct ParseState {
    /// Claude `ai-title` (the latest one wins).
    pub title: Option<String>,
    pub first_message: Option<String>,
    pub model: Option<String>,
    pub turn_count: i64,
    pub usage: UsageTotals,
    pub cwd_matches: bool,
    /// Whether any log line has been written.
    pub logged: bool,
}

impl ParseState {
    /// Resolved display title (ai-title, else first user message).
    fn title(&self) -> String {
        match self.title.as_deref().filter(|t| !t.trim().is_empty()) {
            Some(t) => truncate(t, TITLE_MAX_CHARS),
            None => title_from_first_message(self.first_message.as_deref()),
        }
    }

    /// Token counts or the model differ (what the usage ledger is built from).
    fn usage_differs(&self, other: &ParseState) -> bool {
        self.usage != other.usage
            || self.turn_count != other.turn_count
            || self.model != other.model
    }
}

/// How one engine's transcript lines convert into Devdy stream-json.
#[derive(Clone, Copy)]
pub(crate) struct TranscriptFormat {
    /// Convert one parsed transcript line: update `state` and append zero or
    /// more newline-terminated log lines to `out` (see [`emit_log_line`]).
    pub convert: fn(&mut ParseState, &Value, &str, &mut Vec<u8>),
    /// A conversation must contain at least one assistant turn to be mirrored.
    pub require_turns: bool,
}

pub(crate) const CLAUDE_FORMAT: TranscriptFormat = TranscriptFormat {
    convert: convert_claude_line,
    require_turns: true,
};

impl TranscriptFormat {
    /// A conversation worth mirroring: matching cwd, some logged content and —
    /// for Claude — at least one assistant turn. Monotone: once true, appending
    /// lines keeps it true, which is what lets a sync append from a valid state.
    fn is_valid(&self, s: &ParseState) -> bool {
        s.cwd_matches && s.logged && (!self.require_turns || s.turn_count > 0)
    }
}

/// Append one stream-json log line.
pub(crate) fn emit_log_line(state: &mut ParseState, out: &mut Vec<u8>, v: &Value) {
    if serde_json::to_writer(&mut *out, v).is_ok() {
        out.push(b'\n');
        state.logged = true;
    }
}

/// Top-level transcript fields the run viewer reads, kept next to `type` and
/// `message`: when it was written, who wrote it (`origin.kind`: a background
/// task's notification is a `user` record too) and whether it is a compaction
/// summary. The rest (`toolUseResult`, ids, …) would nearly double the log.
const KEPT_FIELDS: [&str; 3] = ["timestamp", "origin", "isCompactSummary"];

/// Claude line converter: transcript `user` / `assistant` entries already carry
/// the `{ type, message }` shape, so this mostly filters.
fn convert_claude_line(st: &mut ParseState, v: &Value, project_path: &str, out: &mut Vec<u8>) {
    if !st.cwd_matches {
        if let Some(c) = v.get("cwd").and_then(|x| x.as_str()) {
            st.cwd_matches = crate::worktrees::cwd_in_project(project_path, c);
        }
    }
    match v.get("type").and_then(|x| x.as_str()).unwrap_or("") {
        "ai-title" => {
            if let Some(s) = v.get("aiTitle").and_then(|x| x.as_str()) {
                st.title = Some(s.to_string());
            }
        }
        t @ ("user" | "assistant") => {
            if v.get("isSidechain").and_then(|x| x.as_bool()) == Some(true) {
                return;
            }
            let Some(msg) = v.get("message") else { return };
            // Drop local-command noise: the `<local-command-caveat>` meta line
            // and the `<command-name>…</command-name>` wrapper Claude Code
            // writes for a bare slash command (e.g. `/usage`). On their own
            // these form a transcript with no real conversation, which must
            // not be mirrored as a phantom "session".
            if t == "user" {
                if v.get("isMeta").and_then(|x| x.as_bool()) == Some(true) {
                    return;
                }
                if let Some(tx) = message_text(msg) {
                    let head = tx.trim_start();
                    if head.starts_with("<command-name>")
                        || head.starts_with("<command-message>")
                        || head.starts_with("<local-command-")
                    {
                        return;
                    }
                }
            }
            if t == "user" && st.first_message.is_none() {
                if let Some(tx) = message_text(msg) {
                    if !tx.trim().is_empty() {
                        st.first_message = Some(tx);
                    }
                }
            }
            if t == "assistant" {
                st.turn_count += 1;
                if st.model.is_none() {
                    if let Some(m) = msg.get("model").and_then(|x| x.as_str()) {
                        st.model = Some(m.to_string());
                    }
                }
                if let Some(u) = msg.get("usage") {
                    let g = |k: &str| u.get(k).and_then(|x| x.as_i64()).unwrap_or(0);
                    st.usage.input += g("input_tokens");
                    st.usage.output += g("output_tokens");
                    st.usage.cache_creation += g("cache_creation_input_tokens");
                    st.usage.cache_read += g("cache_read_input_tokens");
                }
            }
            let mut line = serde_json::json!({ "type": t, "message": msg });
            for key in KEPT_FIELDS {
                if let Some(x) = v.get(key).filter(|x| !x.is_null()) {
                    line[key] = x.clone();
                }
            }
            emit_log_line(st, out, &line);
        }
        _ => {}
    }
}

/// Convert the transcript bytes `[from, upto)` of `file`, updating `state` and
/// writing log lines to `out`. Returns the offset consumed up to: the end of the
/// last complete line. A trailing segment with no newline yet is taken only when
/// it already parses as a whole JSON object (a line still being written never
/// does), so resuming from the returned offset never converts a line twice.
/// Blocking — call it off the async runtime.
pub(crate) fn convert_range(
    file: &Path,
    from: u64,
    upto: u64,
    project_path: &str,
    format: TranscriptFormat,
    state: &mut ParseState,
    out: &mut dyn std::io::Write,
) -> std::io::Result<u64> {
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

    let mut f = fs::File::open(file)?;
    if upto <= from {
        return Ok(from);
    }
    f.seek(SeekFrom::Start(from))?;
    let mut reader = BufReader::new(f.take(upto - from));
    let mut offset = from;
    let mut line = Vec::new();
    let mut converted = Vec::new();
    loop {
        line.clear();
        let n = reader.read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        let complete = line.last() == Some(&b'\n');
        let parsed = std::str::from_utf8(&line)
            .ok()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| serde_json::from_str::<Value>(s).ok());
        if !complete && !parsed.as_ref().is_some_and(Value::is_object) {
            break;
        }
        offset += n as u64;
        if let Some(v) = parsed {
            converted.clear();
            (format.convert)(state, &v, project_path, &mut converted);
            out.write_all(&converted)?;
        }
        if !complete {
            break;
        }
    }
    Ok(offset)
}

/// Parse a whole transcript in one pass. Returns `None` when the file holds no
/// conversation for `project_path` (e.g. an encoded-dir hash collision).
#[cfg(test)]
pub(crate) fn parse_with(
    file: &Path,
    project_path: &str,
    format: TranscriptFormat,
) -> Option<ParsedTranscript> {
    let len = fs::metadata(file).ok()?.len();
    let mut state = ParseState::default();
    let mut log = Vec::new();
    convert_range(file, 0, len, project_path, format, &mut state, &mut log).ok()?;
    if !format.is_valid(&state) {
        return None;
    }
    Some(ParsedTranscript {
        log: String::from_utf8(log).ok()?,
        title: state.title(),
        model: state.model,
        turn_count: state.turn_count,
        usage: state.usage,
    })
}

/// Parse a native Claude transcript into the shape the live session-sync needs.
/// Returns `None` when the file holds no
/// conversation for `project_path` (e.g. an encoded-dir hash collision).
///
/// The SDK / `claude` CLI / VS Code extension all write the SAME transcript, so
/// this is the single reader Devdy uses to mirror externally-created or
/// externally-continued sessions back into its own run/log/usage model.
#[cfg(test)]
pub(crate) fn parse_transcript(file: &Path, project_path: &str) -> Option<ParsedTranscript> {
    parse_with(file, project_path, CLAUDE_FORMAT)
}

/// Resolve a run title from the first user message: trimmed, truncated, with a
/// generic fallback. Shared with the Codex parser.
pub(crate) fn title_from_first_message(first: Option<&str>) -> String {
    let t = truncate(first.unwrap_or("").trim(), TITLE_MAX_CHARS);
    if t.is_empty() {
        "Imported session".to_string()
    } else {
        t
    }
}

/// Pull the first text block (or plain-string content) out of a transcript
/// message. Returns None for messages with no human-readable text (e.g. a
/// user turn carrying only a `tool_result`).
fn message_text(msg: &Value) -> Option<String> {
    let content = msg.get("content")?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = content.as_array() {
        for b in arr {
            if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                    return Some(t.to_string());
                }
            }
        }
    }
    None
}

/// How much of the first message a stored run title keeps. Long enough that a
/// two-sentence prompt still reads as a sentence in the History list.
pub(crate) const TITLE_MAX_CHARS: usize = 200;

/// Collapse a prompt into a single line and cut it to `max` characters. The cut
/// falls back to the last word boundary so a title never ends mid-word.
pub(crate) fn truncate(s: &str, max: usize) -> String {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let head: String = s.chars().take(max).collect();
    // Keep the whole window unless a word boundary sits reasonably close to the
    // end; cutting back further than that loses more than it gains.
    let cut = head
        .rfind(char::is_whitespace)
        .filter(|i| head[..*i].chars().count() * 4 >= max * 3)
        .map(|i| head[..i].to_string())
        .unwrap_or(head);
    format!("{}…", cut.trim_end())
}

/// A transcript mtime as RFC3339, falling back to now when it is unknown.
fn rfc3339_or_now(mtime: Option<std::time::SystemTime>) -> String {
    mtime
        .map(|t| chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339())
        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339())
}

/// Run blocking file work (whole-transcript reads, log rewrites) on the blocking
/// pool instead of an async worker thread. With many live runs the watcher fires
/// constantly, and a multi-MB parse on a worker stalls every other task on it.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

/// What a transcript's metadata says right now: its size (how far a sync may
/// read), mtime and identity (inode), so a replaced file is never resumed.
struct FileStamp {
    len: u64,
    mtime: Option<std::time::SystemTime>,
    file_id: Option<u64>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let m = fs::metadata(path).ok()?;
    #[cfg(unix)]
    let file_id = Some(std::os::unix::fs::MetadataExt::ino(&m));
    #[cfg(not(unix))]
    let file_id = None;
    Some(FileStamp {
        len: m.len(),
        mtime: m.modified().ok(),
        file_id,
    })
}

/// Where the last sync of a run left off, so the next one converts only the
/// bytes appended since. Kept in memory: after a restart (or anything that
/// doesn't line up — see [`plan_sync`]) the next change does one full rebuild.
#[derive(Clone)]
struct SyncCursor {
    file: PathBuf,
    file_id: Option<u64>,
    /// Transcript bytes converted so far (always a line boundary).
    offset: u64,
    /// Size of the run log right after the sync wrote it. Anything else on disk
    /// means something else (a resumed run's drain) wrote to it since.
    log_len: u64,
    state: ParseState,
}

static CURSORS: LazyLock<Mutex<HashMap<String, SyncCursor>>> = LazyLock::new(Mutex::default);

/// Bound on remembered cursors; past it the map is reset, which only costs one
/// full rebuild of each session that changes afterwards.
const MAX_CURSORS: usize = 2048;

fn take_cursor(run_id: &str) -> Option<SyncCursor> {
    CURSORS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(run_id)
}

fn put_cursor(run_id: &str, cursor: SyncCursor) {
    let mut map = CURSORS.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_CURSORS {
        map.clear();
    }
    map.insert(run_id.to_string(), cursor);
}

/// Serializes syncs of one run: the watcher and `get_run_log` may both sync the
/// same session at once, and two appends from the same cursor would duplicate.
static SYNC_LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Mutex::default);

async fn lock_run(run_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    let lock = {
        let mut map = SYNC_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_CURSORS {
            map.retain(|_, l| Arc::strong_count(l) > 1);
        }
        map.entry(run_id.to_string()).or_default().clone()
    };
    lock.lock_owned().await
}

/// A unique temp path next to `path`. A full log rewrite is staged there and
/// renamed over the log (same dir, so the rename is atomic): a concurrent
/// `get_run_log_page` sees the old or the new log, never half of one.
fn staged_path(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("log");
    path.with_file_name(format!(".{}.{}.tmp", name, Uuid::new_v4().simple()))
}

/// Write `tmp` through `fill`, flushed to disk. The caller removes `tmp` on
/// error.
fn stage<T>(
    tmp: &Path,
    fill: impl FnOnce(&mut dyn std::io::Write) -> std::io::Result<T>,
) -> std::io::Result<T> {
    if let Some(dir) = tmp.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut w = std::io::BufWriter::new(fs::File::create(tmp)?);
    let v = fill(&mut w)?;
    let f = w.into_inner().map_err(|e| e.into_error())?;
    f.sync_all()?;
    Ok(v)
}

/// The converted result of one sync pass, not yet applied to the run log.
enum SyncPlan {
    /// Append `bytes` to the log (the transcript only grew).
    Append {
        bytes: Vec<u8>,
        prev_log_len: u64,
        prev_state: ParseState,
    },
    /// Replace the whole log with the staged temp file.
    Rebuild { tmp: PathBuf },
}

/// A pass that found new transcript content to mirror.
struct SyncPass {
    plan: SyncPlan,
    state: ParseState,
    /// Transcript offset converted up to.
    offset: u64,
    stamp: FileStamp,
}

/// Convert what's new in `file` for the run whose log is `log_path`. Appends
/// from `cursor` when it still lines up with the transcript, the stored offset
/// and the log on disk; otherwise rebuilds the whole log into a temp file.
/// Returns `None` when there is nothing new (or no conversation to mirror).
/// Blocking.
fn plan_sync(
    run_id: &str,
    file: &Path,
    log_path: &Path,
    project_path: &str,
    format: TranscriptFormat,
    synced_size: Option<i64>,
) -> std::io::Result<Option<SyncPass>> {
    let Some(stamp) = file_stamp(file) else {
        return Ok(None);
    };
    let resumable = take_cursor(run_id).filter(|c| {
        c.file == file
            && c.file_id == stamp.file_id
            && synced_size == Some(c.offset as i64)
            && stamp.len >= c.offset
            && fs::metadata(log_path).ok().map(|m| m.len()) == Some(c.log_len)
    });
    if let Some(c) = resumable {
        let mut state = c.state.clone();
        let mut bytes = Vec::new();
        let read = convert_range(
            file,
            c.offset,
            stamp.len,
            project_path,
            format,
            &mut state,
            &mut bytes,
        );
        if !read.as_ref().is_ok_and(|o| *o > c.offset) {
            // Nothing new but a partial line (or a failed read): keep the
            // cursor where it was.
            put_cursor(run_id, c);
            return read.map(|_| None);
        }
        let offset = read?;
        return Ok(Some(SyncPass {
            plan: SyncPlan::Append {
                bytes,
                prev_log_len: c.log_len,
                prev_state: c.state,
            },
            state,
            offset,
            stamp,
        }));
    }
    let tmp = staged_path(log_path);
    let mut state = ParseState::default();
    let staged = stage(&tmp, |w| {
        convert_range(file, 0, stamp.len, project_path, format, &mut state, w)
    });
    let offset = match staged {
        Ok(o) if format.is_valid(&state) => o,
        other => {
            let _ = fs::remove_file(&tmp);
            return other.map(|_| None);
        }
    };
    Ok(Some(SyncPass {
        plan: SyncPlan::Rebuild { tmp },
        state,
        offset,
        stamp,
    }))
}

/// What applying a [`SyncPass`] changed.
struct Applied {
    log_changed: bool,
    usage_changed: bool,
}

/// Apply a pass to the run log and remember the new cursor. Blocking.
fn apply_sync(
    run_id: &str,
    file: &Path,
    log_path: &Path,
    pass: SyncPass,
) -> std::io::Result<Applied> {
    use std::io::Write;
    let SyncPass {
        plan,
        state,
        offset,
        stamp,
    } = pass;
    let (log_len, applied) = match plan {
        SyncPlan::Append {
            bytes,
            prev_log_len,
            prev_state,
        } => {
            if !bytes.is_empty() {
                let mut f = fs::OpenOptions::new().append(true).open(log_path)?;
                f.write_all(&bytes)?;
            }
            (
                prev_log_len + bytes.len() as u64,
                Applied {
                    log_changed: !bytes.is_empty(),
                    usage_changed: state.usage_differs(&prev_state),
                },
            )
        }
        SyncPlan::Rebuild { tmp } => {
            if let Err(e) = fs::rename(&tmp, log_path) {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
            (
                fs::metadata(log_path)?.len(),
                Applied {
                    log_changed: true,
                    usage_changed: true,
                },
            )
        }
    };
    put_cursor(
        run_id,
        SyncCursor {
            file: file.to_path_buf(),
            file_id: stamp.file_id,
            offset,
            log_len,
            state,
        },
    );
    Ok(applied)
}

/// Whether a run may mirror `file`: the transcript recorded on it, or another
/// copy of the session written more recently. The CLI appends to one copy only
/// (the profile it last resumed in), so the newest copy is the live one; an
/// older copy left in another profile is stale and is never mirrored. A run
/// whose record points at a stale copy moves to the live one on its next sync.
fn is_runs_transcript(recorded: Option<&str>, file: &Path) -> bool {
    let Some(own) = recorded.map(Path::new).filter(|p| p.is_file()) else {
        return true;
    };
    // Compare resolved paths: the same file spelled differently (a symlinked
    // profile dir) is the run's own.
    if own == file
        || matches!((fs::canonicalize(own), fs::canonicalize(file)), (Ok(a), Ok(b)) if a == b)
    {
        return true;
    }
    matches!((file_mtime(file), file_mtime(own)), (Some(f), Some(o)) if f > o)
}

/// Result of mirroring one transcript into Devdy's run/log/usage model.
pub(crate) enum SyncOutcome {
    /// A new `session` run row was created for an externally-started session.
    Imported(String),
    /// An existing run's on-disk log (or usage) was refreshed from the transcript.
    Updated(String),
    /// Nothing visible changed — no new conversation content, no conversation
    /// at all, or a live run owns this session, or a brand-new session was
    /// deferred to avoid racing a still-initializing run.
    Skipped,
}

/// Re-derive a run's token-usage ledger from its transcript totals, replacing
/// any existing rows for the run. Idempotent: re-running on a grown transcript
/// always lands on the current total without double-counting. Cost is estimated
/// (the transcript carries no SDK `total_cost_usd`); `created_at` should be the
/// transcript mtime so the row sorts with the session.
///
/// For a run that originated in Devdy this *replaces* the live drain's accurate
/// per-turn cost rows with one estimated lump — the tradeoff for counting turns
/// that were added outside Devdy, whose real cost the transcript never recorded.
async fn sync_run_usage(
    db: &sqlx::SqlitePool,
    run_id: &str,
    project_id: &str,
    project_name: &str,
    engine: &str,
    parsed: &ParseState,
    created_at: &str,
) {
    let total = parsed.usage.input
        + parsed.usage.output
        + parsed.usage.cache_creation
        + parsed.usage.cache_read;
    // Nothing reliable to record. Leave any existing usage rows untouched rather
    // than wiping them for an empty / usage-less rebuild (a transcript can have
    // turns but no token counts) — otherwise a rebuild could strand the run with
    // no usage at all if the synthetic insert is skipped.
    if parsed.turn_count == 0 || total == 0 {
        return;
    }
    // Safe to clear now: the synthetic carries real tokens, so the insert below
    // is guaranteed to succeed (it only skips when total == 0 && cost == 0).
    let _ = sqlx::query("DELETE FROM run_usage WHERE run_id = ?")
        .bind(run_id)
        .execute(db)
        .await;
    // The synthetic lump replaces every earlier turn, so the next live turn
    // can't be differenced against the old baseline.
    crate::runs::model_usage::clear_baseline(db, run_id).await;
    let synthetic = serde_json::json!({
        "type": "result",
        "usage": {
            "input_tokens": parsed.usage.input,
            "output_tokens": parsed.usage.output,
            "cache_creation_input_tokens": parsed.usage.cache_creation,
            "cache_read_input_tokens": parsed.usage.cache_read,
        },
        "num_turns": parsed.turn_count,
    });
    let _ = insert_usage_from_result(
        db,
        run_id,
        project_id,
        project_name,
        engine,
        parsed.model.as_deref(),
        &synthetic,
        created_at,
    )
    .await;
}

/// Mirror a single session transcript into Devdy. Engine-agnostic core shared by
/// Claude (`upsert_claude_session`) and Codex (`codex_sessions`). The caller
/// resolves the engine's transcript `file` (it must exist) and supplies the
/// engine's line `format`. This reconciles the shared transcript store with runs:
/// - existing run for the session → bring its rendered log on disk up to date,
///   converting only what was appended since the last sync when it can;
/// - no run yet → import it as a `session` run (history + token usage);
/// - the session is owned by a *running* Devdy run → leave it to the live
///   stream; and if any run in the project is still `running` we defer importing
///   *new* sessions, since that run may just not have captured its `session_id`
///   yet (avoids creating a duplicate of a live run).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn upsert_session_run_core(
    db: &sqlx::SqlitePool,
    project_id: &str,
    project_name: &str,
    project_path: &str,
    session_id: &str,
    engine: &str,
    file: &Path,
    format: TranscriptFormat,
    // When true (the automatic watcher/reconcile paths), defer importing a
    // brand-new session while any run in the project is still `running`, since
    // that run may simply not have captured its `session_id` yet. `get_run_log`
    // passes false — it always targets an existing run, never a new import.
    defer_when_busy: bool,
) -> Result<SyncOutcome, String> {
    use sqlx::Row;

    let runs_dir = Path::new(project_path).join(".devdy").join("runs");

    // Was this session explicitly deleted? If so, never re-import it from the
    // lingering shared transcript — that's exactly the reappear-after-delete bug
    // the tombstone exists to prevent. A tombstoned session has no run row, so
    // this only ever short-circuits the "new session" import path below.
    let tombstoned: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM deleted_sessions WHERE project_id = ? AND session_id = ?",
    )
    .bind(project_id)
    .bind(session_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    if tombstoned > 0 {
        return Ok(SyncOutcome::Skipped);
    }

    // Existing run for this session?
    if let Some(id) = sqlx::query_scalar::<_, String>(
        "SELECT id FROM runs WHERE project_id = ? AND session_id = ?",
    )
    .bind(project_id)
    .bind(session_id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?
    {
        // One sync of a run at a time; read its marker under the lock.
        let _sync = lock_run(&id).await;
        let Some(row) = sqlx::query(
            "SELECT status, transcript_path, transcript_synced_size, finished_at FROM runs WHERE id = ?",
        )
        .bind(&id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        else {
            return Ok(SyncOutcome::Skipped);
        };
        let status: String = row.get("status");
        let transcript_path: Option<String> = row.get("transcript_path");
        let synced_size: Option<i64> = row.get("transcript_synced_size");
        let finished_at: Option<String> = row.get("finished_at");
        // A live run streams its own updates; never touch its log from here.
        if status == "running" {
            return Ok(SyncOutcome::Skipped);
        }
        // The same session id can have a transcript in several account
        // profiles: a resume under another account mirrors the transcript into
        // that profile and the CLI appends there from then on, leaving the old
        // copy behind. Mirror only the run's own transcript — rebuilding the log
        // from a stale copy wipes every turn after it was left behind.
        if !is_runs_transcript(transcript_path.as_deref(), file) {
            return Ok(SyncOutcome::Skipped);
        }
        let conv_path = runs_dir.join(format!("{}.log", id));
        // Size check and conversion touch the filesystem, so do them off the
        // runtime.
        let pass = {
            let (file, conv_path, project_path, id) = (
                file.to_path_buf(),
                conv_path.clone(),
                project_path.to_string(),
                id.clone(),
            );
            blocking(move || -> Result<Option<SyncPass>, String> {
                let newer = match synced_size {
                    // We know exactly how many bytes we last mirrored. Since
                    // transcripts are append-only, anything else on disk means
                    // new content (or a shorter / replaced file to rebuild from).
                    Some(s) => fs::metadata(&file).is_ok_and(|m| m.len() as i64 != s),
                    // Never mirrored from a transcript before — e.g. a Devdy-native
                    // run whose richer log (result/cost summary, stderr) the drain
                    // wrote directly. Keep the original guard so the engine's own
                    // finishing write doesn't clobber it; a real external edit
                    // advances the transcript past the margin, and from then on we
                    // track size exactly.
                    // The CLI also appends bookkeeping lines (`cost-state`,
                    // `last-prompt`, …) minutes after a turn, e.g. when its
                    // process exits: the conversation itself must be newer,
                    // not just the file.
                    None => match (file_mtime(&file), file_mtime(&conv_path)) {
                        (Some(n), Some(c)) => {
                            let margin = std::time::Duration::from_secs(5);
                            n > c + margin
                                && last_content_time(&file, format).is_none_or(|t| t > c + margin)
                        }
                        (Some(_), None) => true,
                        _ => false,
                    },
                };
                if !newer {
                    return Ok(None);
                }
                plan_sync(&id, &file, &conv_path, &project_path, format, synced_size)
                    .map_err(|e| e.to_string())
            })
            .await??
        };
        let Some(pass) = pass else {
            return Ok(SyncOutcome::Skipped);
        };
        // The run may have been resumed while the transcript was read: its
        // drain now appends to this log, which the sync would clobber or
        // interleave with. (Or deleted meanwhile.)
        let status_now: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
            .bind(&id)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?;
        // A launch under way hasn't written `running` yet (that happens at
        // registration), but its drain is about to append to this log.
        if status_now.as_deref().is_none_or(|s| s == "running") || crate::runs::is_launching(&id) {
            if let SyncPlan::Rebuild { tmp } = &pass.plan {
                let _ = fs::remove_file(tmp);
            }
            return Ok(SyncOutcome::Skipped);
        }
        let mtime = pass.stamp.mtime;
        let offset = pass.offset as i64;
        let state = pass.state.clone();
        let applied = {
            let (file, conv_path, id) = (file.to_path_buf(), conv_path.clone(), id.clone());
            blocking(move || apply_sync(&id, &file, &conv_path, pass).map_err(|e| e.to_string()))
                .await??
        };
        let created_at = rfc3339_or_now(mtime);
        // Re-tally usage from the now-larger transcript so stats track the turns
        // added outside Devdy — only when the totals moved. created_at =
        // transcript mtime.
        if applied.usage_changed {
            sync_run_usage(
                db,
                &id,
                project_id,
                project_name,
                engine,
                &state,
                &created_at,
            )
            .await;
        }
        // Remember where the transcript lives and how far we've mirrored it.
        // The transcript grew, so the session WAS worked on — outside Devdy, in
        // `claude`/`codex` at a terminal. Stamp last_activity_at with the
        // transcript mtime; without it those turns are invisible to the History
        // order and the session stays buried at its original created_at.
        // Only when the transcript was written after Devdy's own last turn ended,
        // though: the tail a Devdy turn flushes right before its sidecar exits is
        // not user activity and must not reorder History.
        let external_work = finished_at
            .as_deref()
            .and_then(|f| chrono::DateTime::parse_from_rfc3339(f).ok())
            .zip(mtime)
            .is_none_or(|(fin, mtime)| {
                mtime > std::time::SystemTime::from(fin) + std::time::Duration::from_secs(5)
            });
        let sql = if external_work {
            "UPDATE runs SET transcript_path = ?, transcript_synced_size = ?, last_activity_at = ? WHERE id = ?"
        } else {
            "UPDATE runs SET transcript_path = ?, transcript_synced_size = ?, \
             last_activity_at = COALESCE(last_activity_at, finished_at, started_at, created_at, ?) WHERE id = ?"
        };
        let _ = sqlx::query(sql)
            .bind(file.to_string_lossy().as_ref())
            .bind(offset)
            .bind(&created_at)
            .bind(&id)
            .execute(db)
            .await;
        return Ok(if applied.log_changed || applied.usage_changed {
            SyncOutcome::Updated(id)
        } else {
            SyncOutcome::Skipped
        });
    }

    // New session. Defer if a run is mid-flight here (its session_id may be
    // pending) so the watcher doesn't import a duplicate of a still-initializing
    // run.
    if defer_when_busy {
        let running: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM runs WHERE project_id = ? AND status = 'running'",
        )
        .bind(project_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
        if running > 0 {
            return Ok(SyncOutcome::Skipped);
        }
    }

    let new_id = Uuid::new_v4().to_string();
    let log_path = runs_dir.join(format!("{}.log", new_id));
    let output_path = log_path.to_string_lossy().to_string();

    // Convert straight into a staged log file (never the whole log in memory).
    let pass = {
        let (file, log_path, project_path, id) = (
            file.to_path_buf(),
            log_path.clone(),
            project_path.to_string(),
            new_id.clone(),
        );
        blocking(move || {
            plan_sync(&id, &file, &log_path, &project_path, format, None).map_err(|e| e.to_string())
        })
        .await??
    };
    let Some(pass) = pass else {
        return Ok(SyncOutcome::Skipped);
    };
    let discard = |pass: &SyncPass| {
        if let SyncPlan::Rebuild { tmp } = &pass.plan {
            let _ = fs::remove_file(tmp);
        }
    };

    // created_at = session mtime so it sorts naturally among runs; mark done so
    // the UI offers resume right away.
    let created_at = rfc3339_or_now(pass.stamp.mtime);
    let finished_at = chrono::Utc::now().to_rfc3339();
    let title = pass.state.title();

    // `OR IGNORE` makes this idempotent against the unique session index: if the
    // watcher and the on-open reconcile race, the loser is silently rejected
    // (rows_affected == 0) and we treat it as a no-op — the winner already
    // imported the session.
    let res = sqlx::query(
        "INSERT OR IGNORE INTO runs (id, project_id, type, status, engine, session_id, output_path, transcript_path, transcript_synced_size, started_at, finished_at, created_at, last_activity_at, title)
         VALUES (?, ?, 'session', 'done', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&new_id)
    .bind(project_id)
    .bind(engine)
    .bind(session_id)
    .bind(&output_path)
    .bind(file.to_string_lossy().as_ref())
    .bind(pass.offset as i64)
    .bind(&created_at)
    .bind(&finished_at)
    .bind(&created_at)
    // last_activity_at = transcript mtime (not `finished_at`, which is merely
    // when Devdy noticed the session): the import must sort where the work
    // actually happened.
    .bind(&created_at)
    .bind(&title)
    .execute(db)
    .await;
    match res {
        Ok(r) if r.rows_affected() > 0 => {}
        other => {
            discard(&pass);
            return other
                .map(|_| SyncOutcome::Skipped)
                .map_err(|e| e.to_string());
        }
    }

    // Persist the converted history where get_run_log / resume_run expect it.
    let state = pass.state.clone();
    {
        let (file, log_path, id) = (file.to_path_buf(), log_path.clone(), new_id.clone());
        blocking(move || apply_sync(&id, &file, &log_path, pass).map_err(|e| e.to_string()))
            .await??;
    }

    // Record the session's accumulated token usage so the imported history shows
    // in stats. Cost is estimated (the transcript has no SDK total_cost_usd).
    sync_run_usage(
        db,
        &new_id,
        project_id,
        project_name,
        engine,
        &state,
        &created_at,
    )
    .await;

    Ok(SyncOutcome::Imported(new_id))
}

fn file_mtime(path: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Most bytes [`last_content_time`] reads back from a transcript's end.
const CONTENT_SCAN_MAX: u64 = 8 * 1024 * 1024;

/// When the transcript's last conversation line (one that `format` turns into
/// log output) was written, from its `timestamp`. Read back from the end, so
/// trailing bookkeeping lines are skipped without reading the whole file.
/// `None` when unknown: no such line near the end, or it carries no timestamp.
fn last_content_time(file: &Path, format: TranscriptFormat) -> Option<std::time::SystemTime> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    let mut window: u64 = 256 * 1024;
    loop {
        let start = len.saturating_sub(window);
        f.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = Vec::with_capacity((len - start) as usize);
        (&mut f).take(len - start).read_to_end(&mut buf).ok()?;
        // A window starting mid-file begins with a partial line: skip it.
        let body = if start == 0 {
            &buf[..]
        } else {
            match buf.iter().position(|&b| b == b'\n') {
                Some(i) => &buf[i + 1..],
                None => &[][..],
            }
        };
        for line in body.split(|&b| b == b'\n').rev() {
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let mut out = Vec::new();
            (format.convert)(&mut ParseState::default(), &v, "", &mut out);
            if out.is_empty() {
                continue;
            }
            let ts = v.get("timestamp").and_then(|t| t.as_str())?;
            let ts = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
            return Some(std::time::SystemTime::from(ts));
        }
        if start == 0 || window >= CONTENT_SCAN_MAX {
            return None;
        }
        window *= 4;
    }
}

/// Claude wrapper around [`upsert_session_run_core`]: resolves the native
/// `<session-id>.jsonl` transcript and uses the Claude parser.
pub(crate) async fn upsert_claude_session(
    db: &sqlx::SqlitePool,
    project_id: &str,
    project_name: &str,
    project_path: &str,
    // The session's working directory (project root or one of its worktrees):
    // Claude files transcripts under it.
    cwd: &str,
    session_id: &str,
    defer_when_busy: bool,
) -> Result<SyncOutcome, String> {
    // Several profiles can hold a copy of the session (see
    // `is_runs_transcript`): try each until one is the run's own.
    for dir in claude_sessions_dirs(db, cwd).await {
        let candidate = dir.join(format!("{}.jsonl", session_id));
        if !candidate.is_file() {
            continue;
        }
        let outcome = upsert_claude_session_file(
            db,
            project_id,
            project_name,
            project_path,
            session_id,
            &candidate,
            defer_when_busy,
        )
        .await?;
        if !matches!(outcome, SyncOutcome::Skipped) {
            return Ok(outcome);
        }
    }
    Ok(SyncOutcome::Skipped)
}

/// Claude upsert when the transcript path is already known (the watcher has it)
/// — skips resolving the account config dirs to locate the file.
pub(crate) async fn upsert_claude_session_file(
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
        "claude",
        file,
        CLAUDE_FORMAT,
        defer_when_busy,
    )
    .await
}

/// Reconcile every Claude session stored for a project's working dir into Devdy
/// runs — importing externally-created ones and refreshing existing ones. Called
/// on project open (and by the live watcher) so the run list mirrors the shared
/// transcript store. Returns the number of runs imported or refreshed.
#[tauri::command]
pub async fn reconcile_claude_sessions(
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

    let dirs = claude_sessions_dirs(db.inner(), &project_path).await;
    if dirs.is_empty() {
        return Ok(0);
    }

    // The directory listing (and a stat per transcript) runs on the blocking
    // pool, not on the async runtime.
    let (transcripts, list_error) =
        tokio::task::spawn_blocking(move || list_claude_transcripts(&dirs))
            .await
            .map_err(|e| e.to_string())?;

    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut changed = 0i64;
    for (path, session_id) in &transcripts {
        let session_id = session_id.as_str();
        // A session can have a copy in several profiles (a resume under
        // another account mirrors it there); only the run's own copy syncs
        // (see `is_runs_transcript`), the others are skipped. Stop at the
        // first copy that changed something.
        if seen.contains(session_id) {
            continue;
        }
        match upsert_claude_session_file(
            db.inner(),
            &project_id,
            &project_name,
            &project_path,
            session_id,
            path,
            true,
        )
        .await
        {
            Ok(SyncOutcome::Imported(_)) | Ok(SyncOutcome::Updated(_)) => {
                changed += 1;
                seen.insert(session_id.to_string());
            }
            _ => {}
        }
    }
    match list_error {
        Some(e) => Err(e),
        None => Ok(changed),
    }
}

/// The `<session id>.jsonl` transcripts (regular files, following symlinks,
/// like `upsert_claude_session`) in `dirs`, in listing order. An unreadable
/// dir is skipped; an entry that fails to read stops the listing there, and
/// its error is returned along with what was listed before it.
fn list_claude_transcripts(dirs: &[PathBuf]) -> (Vec<(PathBuf, String)>, Option<String>) {
    let mut out = Vec::new();
    for dir in dirs {
        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => return (out, Some(e.to_string())),
            };
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if !path.is_file() {
                continue;
            }
            let Some(session_id) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let session_id = session_id.to_string();
            out.push((path, session_id));
        }
    }
    (out, None)
}

/// Shared by the Claude and Codex sync tests.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::io::Write;

    /// A fresh temp dir for one test.
    pub fn temp_dir(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("devdy_sync_{}_{}", tag, Uuid::new_v4().simple()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn append(file: &Path, bytes: &[u8]) {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .unwrap();
        f.write_all(bytes).unwrap();
    }

    /// Whole-file conversion: (log, state, consumed offset).
    pub fn convert_all(
        file: &Path,
        project: &str,
        format: TranscriptFormat,
    ) -> (Vec<u8>, ParseState, u64) {
        let len = fs::metadata(file).unwrap().len();
        let mut st = ParseState::default();
        let mut log = Vec::new();
        let off = convert_range(file, 0, len, project, format, &mut st, &mut log).unwrap();
        (log, st, off)
    }

    /// Grow a transcript in `chunk`-byte steps (splitting lines anywhere),
    /// converting only what's new after each step, and check the result equals
    /// converting the finished file in one pass.
    pub fn assert_incremental_equals_full(
        content: &str,
        project: &str,
        format: TranscriptFormat,
        chunk: usize,
    ) {
        let dir = temp_dir("incr");
        let file = dir.join("t.jsonl");
        fs::write(&file, b"").unwrap();
        let mut st = ParseState::default();
        let mut log = Vec::new();
        let mut off = 0u64;
        for piece in content.as_bytes().chunks(chunk) {
            append(&file, piece);
            let len = fs::metadata(&file).unwrap().len();
            off = convert_range(&file, off, len, project, format, &mut st, &mut log).unwrap();
        }
        let (full_log, full_st, full_off) = convert_all(&file, project, format);
        assert_eq!(
            String::from_utf8(log).unwrap(),
            String::from_utf8(full_log).unwrap(),
            "chunk={chunk}"
        );
        assert_eq!(st, full_st, "chunk={chunk}");
        assert_eq!(off, full_off, "chunk={chunk}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// End-to-end sync of one session through [`upsert_session_run_core`]: an
    /// existing (finished) run is synced, grown, synced again (append), left
    /// alone (no-op), then the transcript is replaced by a shorter one (full
    /// rebuild). After each sync the run log and usage ledger must equal what a
    /// full parse of the transcript gives.
    pub async fn assert_sync_lifecycle(engine: &str, format: TranscriptFormat, parts: [&str; 3]) {
        use sqlx::sqlite::SqlitePoolOptions;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let proj = temp_dir("proj");
        let project = proj.to_string_lossy().to_string();
        // Unique: sync cursors are process-wide and tests run in parallel.
        let run_id = Uuid::new_v4().to_string();
        let fill = |s: &str| s.replace("{CWD}", &project);
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'P', ?, 'x')")
            .bind(&project)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, status, engine, session_id, created_at, finished_at)
             VALUES (?, 'p1', 'session', 'done', ?, 's1', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
        )
        .bind(&run_id)
        .bind(engine)
        .execute(&db)
        .await
        .unwrap();
        let file = proj.join("transcript.jsonl");
        let log_path = proj
            .join(".devdy")
            .join("runs")
            .join(format!("{run_id}.log"));
        let sync =
            || upsert_session_run_core(&db, "p1", "P", &project, "s1", engine, &file, format, true);
        let check = || async {
            let (full_log, st, off) = convert_all(&file, &project, format);
            assert_eq!(
                fs::read(&log_path).unwrap(),
                full_log,
                "log differs from a full rebuild"
            );
            let synced: Option<i64> =
                sqlx::query_scalar("SELECT transcript_synced_size FROM runs WHERE id = ?")
                    .bind(&run_id)
                    .fetch_one(&db)
                    .await
                    .unwrap();
            assert_eq!(synced, Some(off as i64));
            let rows: Vec<(i64, i64, i64, i64, Option<i64>)> = sqlx::query_as(
                "SELECT input_tokens, output_tokens, cache_creation_tokens, cache_read_tokens, num_turns
                 FROM run_usage WHERE run_id = ?",
            )
            .bind(&run_id)
            .fetch_all(&db)
            .await
            .unwrap();
            let u = &st.usage;
            assert_eq!(
                rows,
                vec![(
                    u.input,
                    u.output,
                    u.cache_creation,
                    u.cache_read,
                    Some(st.turn_count)
                )]
            );
        };
        let ino = || fs::metadata(&log_path).map(|m| m.ino()).unwrap();
        let no_tmp = || {
            let stray = fs::read_dir(log_path.parent().unwrap())
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
                .count();
            assert_eq!(stray, 0, "temp file left behind");
        };

        // First sync: no marker yet → full rebuild.
        fs::write(&file, fill(parts[0])).unwrap();
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Updated(_)));
        check().await;
        no_tmp();
        let first_ino = ino();

        // Grown, with the last line still half written: only complete lines are
        // appended, in place (same inode → no rewrite).
        let grown = fill(parts[1]);
        let (head, tail) = grown.split_at(grown.len() - 7);
        append(&file, head.as_bytes());
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Updated(_)));
        check().await;
        assert_eq!(ino(), first_ino, "an append must not rewrite the log");
        // Nothing but the same partial line: no visible change.
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Skipped));
        append(&file, tail.as_bytes());
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Updated(_)));
        check().await;
        assert_eq!(ino(), first_ino);
        // Unchanged transcript: no-op.
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Skipped));

        // Appended lines that convert to nothing: no visible change, marker moves.
        append(&file, b"{\"type\":\"noise\"}\n");
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Skipped));
        check().await;

        // Something else wrote to the log (a resumed run's drain): rebuild.
        append(&log_path, b"{\"type\":\"result\"}\n");
        append(&file, fill(parts[1]).as_bytes());
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Updated(_)));
        check().await;
        assert_ne!(ino(), first_ino, "a foreign log write must force a rebuild");

        // Replaced by a shorter transcript: atomic full rebuild.
        let before = ino();
        let tmp = proj.join("replacement");
        fs::write(&tmp, fill(parts[2])).unwrap();
        fs::rename(&tmp, &file).unwrap();
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Updated(_)));
        check().await;
        assert_ne!(ino(), before, "a rebuild replaces the log by rename");
        no_tmp();
        // Truncated in place (same inode, now shorter than the marker): rebuild.
        let full = fill(parts[2]);
        let cut = full.trim_end_matches('\n').rfind('\n').unwrap() + 1;
        let before = ino();
        fs::write(&file, &full[..cut]).unwrap();
        assert!(matches!(sync().await.unwrap(), SyncOutcome::Updated(_)));
        check().await;
        assert_ne!(ino(), before);
        no_tmp();

        let _ = fs::remove_dir_all(&proj);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(name: &str, content: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "devdy_claude_test_{}_{}.jsonl",
            name,
            std::process::id()
        ));
        let mut f = fs::File::create(&p).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        p
    }

    use super::test_support::*;

    #[test]
    fn last_content_time_skips_trailing_bookkeeping() {
        let p = temp_file(
            "last_content",
            concat!(
                r#"{"type":"user","timestamp":"2026-12-30T08:40:01.000Z","message":{"role":"user","content":"hi"}}"#,
                "\n",
                r#"{"type":"assistant","timestamp":"2026-12-30T08:40:28.512Z","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
                "\n",
                r#"{"type":"last-prompt","lastPrompt":"hi"}"#,
                "\n",
                r#"{"type":"cost-state","costUSD":1}"#,
                "\n",
            ),
        );
        let want = chrono::DateTime::parse_from_rfc3339("2026-12-30T08:40:28.512Z").unwrap();
        assert_eq!(last_content_time(&p, CLAUDE_FORMAT), Some(std::time::SystemTime::from(want)));
        // Only bookkeeping: unknown.
        let q = temp_file("no_content", "{\"type\":\"cost-state\"}\n");
        assert_eq!(last_content_time(&q, CLAUDE_FORMAT), None);
        let _ = fs::remove_file(p);
        let _ = fs::remove_file(q);
    }


    /// A first session chunk, what an external `claude` appends later, and a
    /// different (shorter) transcript that replaces it. `{CWD}` = project.
    const CLAUDE_PARTS: [&str; 3] = [
        concat!(
            r#"{"type":"queue-operation","operation":"enqueue","sessionId":"s"}"#,
            "\n",
            r#"{"type":"user","cwd":"{CWD}","isMeta":true,"message":{"role":"user","content":"<local-command-caveat>x</local-command-caveat>"}}"#,
            "\n",
            r#"{"type":"user","cwd":"{CWD}","message":{"role":"user","content":"Sửa lỗi đăng nhập giúp tôi"}}"#,
            "\n",
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","model":"claude-x","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}],"usage":{"input_tokens":10,"output_tokens":5,"cache_creation_input_tokens":7,"cache_read_input_tokens":2}}}"#,
            "\n",
            r#"{"type":"user","cwd":"{CWD}","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"a.txt"}]}}"#,
            "\r\n",
            "not json at all\n",
            r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"side"}],"usage":{"input_tokens":999}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","model":"claude-y","content":[{"type":"text","text":"Xong ✅"}],"usage":{"input_tokens":3,"output_tokens":4}}}"#,
            "\n",
        ),
        concat!(
            r#"{"type":"ai-title","aiTitle":"Login fix"}"#,
            "\n",
            r#"{"type":"user","cwd":"{CWD}","message":{"role":"user","content":"<command-name>/usage</command-name>"}}"#,
            "\n",
            r#"{"type":"user","cwd":"{CWD}","message":{"role":"user","content":"Thêm test nữa"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","model":"claude-x","content":[{"type":"text","text":"Đã thêm"}],"usage":{"input_tokens":20,"output_tokens":8,"cache_read_input_tokens":40}}}"#,
            "\n",
        ),
        concat!(
            r#"{"type":"user","cwd":"{CWD}","message":{"role":"user","content":"Another"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","model":"claude-z","content":[{"type":"text","text":"One"}],"usage":{"input_tokens":1,"output_tokens":1}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Two"}],"usage":{"input_tokens":2,"output_tokens":2}}}"#,
            "\n",
        ),
    ];

    fn claude_sample() -> String {
        CLAUDE_PARTS[..2].concat().replace("{CWD}", "/proj")
    }

    #[test]
    fn incremental_conversion_equals_full_parse_claude() {
        let content = claude_sample();
        for chunk in [1, 2, 3, 5, 7, 13, 64, 333, content.len()] {
            assert_incremental_equals_full(&content, "/proj", CLAUDE_FORMAT, chunk);
        }
        // And the summary matches the public whole-file parser.
        let dir = temp_dir("claude_full");
        let f = dir.join("t.jsonl");
        fs::write(&f, &content).unwrap();
        let p = parse_transcript(&f, "/proj").unwrap();
        let (log, st, _) = convert_all(&f, "/proj", CLAUDE_FORMAT);
        assert_eq!(p.log.as_bytes(), &log[..]);
        assert_eq!((p.turn_count, &p.usage), (3, &st.usage));
        assert_eq!(
            p.usage,
            UsageTotals {
                input: 33,
                output: 17,
                cache_creation: 7,
                cache_read: 42
            }
        );
        assert_eq!(p.title, "Login fix");
        assert_eq!(p.model.as_deref(), Some("claude-x"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn convert_range_stops_before_a_partial_trailing_line() {
        let dir = temp_dir("partial");
        let f = dir.join("t.jsonl");
        let line1 = r#"{"type":"user","cwd":"/proj","message":{"role":"user","content":"hi"}}"#;
        let line2 = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"yo"}]}}"#;
        fs::write(&f, format!("{line1}\n{}", &line2[..30])).unwrap();
        let (mut st, mut log) = (ParseState::default(), Vec::new());
        let len = fs::metadata(&f).unwrap().len();
        let off = convert_range(&f, 0, len, "/proj", CLAUDE_FORMAT, &mut st, &mut log).unwrap();
        // Only the complete first line is consumed.
        assert_eq!(off, line1.len() as u64 + 1);
        assert_eq!(log.iter().filter(|b| **b == b'\n').count(), 1);
        assert_eq!(st.turn_count, 0);

        // The rest arrives without its newline yet: a whole JSON object, taken.
        let mut h = fs::OpenOptions::new().append(true).open(&f).unwrap();
        std::io::Write::write_all(&mut h, &line2.as_bytes()[30..]).unwrap();
        let len = fs::metadata(&f).unwrap().len();
        let off = convert_range(&f, off, len, "/proj", CLAUDE_FORMAT, &mut st, &mut log).unwrap();
        assert_eq!(off, len);
        assert_eq!(st.turn_count, 1);
        // Its newline lands later: nothing converted twice.
        std::io::Write::write_all(&mut h, b"\n").unwrap();
        let len = fs::metadata(&f).unwrap().len();
        let off = convert_range(&f, off, len, "/proj", CLAUDE_FORMAT, &mut st, &mut log).unwrap();
        assert_eq!(off, len);
        assert_eq!(st.turn_count, 1);
        assert_eq!(log, convert_all(&f, "/proj", CLAUDE_FORMAT).0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sync_appends_incrementally_and_rebuilds_atomically_claude() {
        assert_sync_lifecycle("claude", CLAUDE_FORMAT, CLAUDE_PARTS).await;
    }

    /// A resume under another account leaves the session's old transcript in
    /// the first profile; syncing from it must not rebuild the run's log down
    /// to that stale copy (it wiped every later turn of a conductor).
    #[tokio::test]
    async fn a_stale_copy_in_another_profile_never_rewrites_the_log() {
        use sqlx::sqlite::SqlitePoolOptions;
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let proj = temp_dir("stale-copy");
        let project = proj.to_string_lossy().to_string();
        let run_id = Uuid::new_v4().to_string();
        let fill = |s: &str| s.replace("{CWD}", &project);
        let (old_dir, new_dir) = (proj.join("acct-old"), proj.join("acct-new"));
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir_all(&new_dir).unwrap();
        let (stale, live) = (old_dir.join("s1.jsonl"), new_dir.join("s1.jsonl"));
        fs::write(&stale, fill(CLAUDE_PARTS[0])).unwrap();
        fs::write(
            &live,
            CLAUDE_PARTS.iter().map(|p| fill(p)).collect::<String>(),
        )
        .unwrap();
        // The stale copy was left behind an hour before the live one's last write.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::File::options()
            .append(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'P', ?, 'x')")
            .bind(&project)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, status, engine, session_id, transcript_path, created_at, finished_at)
             VALUES (?, 'p1', 'session', 'done', 'claude', 's1', ?, '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
        )
        .bind(&run_id)
        .bind(live.to_string_lossy().as_ref())
        .execute(&db)
        .await
        .unwrap();
        let log_path = proj
            .join(".devdy")
            .join("runs")
            .join(format!("{run_id}.log"));
        let sync = |f: std::path::PathBuf| {
            let (db, project) = (db.clone(), project.clone());
            async move {
                upsert_claude_session_file(&db, "p1", "P", &project, "s1", &f, true)
                    .await
                    .unwrap()
            }
        };

        assert!(matches!(sync(live.clone()).await, SyncOutcome::Updated(_)));
        let full = fs::read(&log_path).unwrap();
        assert_eq!(full, convert_all(&live, &project, CLAUDE_FORMAT).0);

        // The stale copy is seen (watcher event, reconcile hitting its profile first).
        assert!(matches!(sync(stale.clone()).await, SyncOutcome::Skipped));
        assert_eq!(
            fs::read(&log_path).unwrap(),
            full,
            "stale copy rewrote the log"
        );

        // A run already pointed at the stale copy (by the old bug) moves back to
        // the live one, and its log is rebuilt in full.
        sqlx::query("UPDATE runs SET transcript_path = ?, transcript_synced_size = ? WHERE id = ?")
            .bind(stale.to_string_lossy().as_ref())
            .bind(fs::metadata(&stale).unwrap().len() as i64)
            .bind(&run_id)
            .execute(&db)
            .await
            .unwrap();
        fs::write(&log_path, b"cut\n").unwrap();
        assert!(matches!(sync(stale.clone()).await, SyncOutcome::Skipped));
        assert!(matches!(sync(live.clone()).await, SyncOutcome::Updated(_)));
        assert_eq!(fs::read(&log_path).unwrap(), full);
        let recorded: Option<String> =
            sqlx::query_scalar("SELECT transcript_path FROM runs WHERE id = ?")
                .bind(&run_id)
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(recorded.as_deref(), Some(live.to_string_lossy().as_ref()));

        // No recorded transcript (or it is gone): any copy may sync.
        assert!(is_runs_transcript(None, &stale));
        assert!(is_runs_transcript(
            Some(proj.join("gone.jsonl").to_str().unwrap()),
            &stale
        ));
        let _ = fs::remove_dir_all(&proj);
    }

    #[test]
    fn rebuild_into_an_invalid_conversation_leaves_no_temp_file() {
        let dir = temp_dir("invalid");
        let f = dir.join("t.jsonl");
        fs::write(&f, "{\"type\":\"user\",\"cwd\":\"/other\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n").unwrap();
        let log = dir.join("runs").join("x.log");
        let pass = plan_sync("invalid-run", &f, &log, "/proj", CLAUDE_FORMAT, None).unwrap();
        assert!(pass.is_none());
        let left = fs::read_dir(dir.join("runs"))
            .map(|d| d.count())
            .unwrap_or(0);
        assert_eq!(left, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_transcript_extracts_turns_title_usage() {
        let content = concat!(
            r#"{"type":"user","cwd":"/proj","message":{"role":"user","content":"Hello there"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","model":"claude-x","content":[{"type":"text","text":"Hi"}],"usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":2}}}"#,
            "\n",
        );
        let f = temp_file("basic", content);
        let p = parse_transcript(&f, "/proj").expect("should parse");
        assert_eq!(p.turn_count, 1);
        assert_eq!(p.model.as_deref(), Some("claude-x"));
        assert_eq!(p.usage.input, 10);
        assert_eq!(p.usage.output, 5);
        assert_eq!(p.usage.cache_read, 2);
        assert!(p.title.contains("Hello"));
        assert_eq!(p.log.lines().count(), 2);
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn truncate_collapses_lines_and_cuts_on_a_word_boundary() {
        assert_eq!(truncate("  hai  dòng\nprompt ", 40), "hai dòng prompt");
        // The 40-char window lands inside "handling"; the cut falls back to the
        // space before it rather than leaving a half word.
        let long = "Please refactor the session title logic so it keeps handling long prompts";
        assert_eq!(
            truncate(long, 40),
            "Please refactor the session title logic…"
        );
        // No usable boundary (one long word): keep the full window.
        assert_eq!(truncate(&"a".repeat(50), 10), "aaaaaaaaaa…");
    }

    #[test]
    fn parse_transcript_rejects_wrong_cwd() {
        let content =
            "{\"type\":\"user\",\"cwd\":\"/other\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n";
        let f = temp_file("cwd", content);
        assert!(parse_transcript(&f, "/proj").is_none());
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn mirrored_lines_keep_only_the_fields_the_viewer_reads() {
        let content = concat!(
            r#"{"type":"user","cwd":"/proj","uuid":"u","timestamp":"2026-12-17T06:25:13.149Z","origin":{"kind":"task-notification"},"toolUseResult":{"x":1},"message":{"role":"user","content":"n"}}"#,
            "\n",
            r#"{"type":"user","cwd":"/proj","isCompactSummary":true,"origin":null,"message":{"role":"user","content":"s"}}"#,
            "\n",
            r#"{"type":"assistant","requestId":"r","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}"#,
            "\n",
        );
        let f = temp_file("kept", content);
        let p = parse_transcript(&f, "/proj").unwrap();
        let lines: Vec<Value> = p
            .log
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            lines,
            [
                serde_json::json!({"type":"user","timestamp":"2026-12-17T06:25:13.149Z","origin":{"kind":"task-notification"},"message":{"role":"user","content":"n"}}),
                serde_json::json!({"type":"user","isCompactSummary":true,"message":{"role":"user","content":"s"}}),
                serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}),
            ]
        );
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn parse_transcript_prefers_ai_title_and_skips_sidechain() {
        let content = concat!(
            r#"{"type":"ai-title","aiTitle":"My Title"}"#,
            "\n",
            r#"{"type":"user","cwd":"/proj","isSidechain":true,"message":{"role":"user","content":"sidechain"}}"#,
            "\n",
            r#"{"type":"user","cwd":"/proj","message":{"role":"user","content":"real"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}"#,
            "\n",
        );
        let f = temp_file("title", content);
        let p = parse_transcript(&f, "/proj").unwrap();
        assert_eq!(p.title, "My Title");
        // The sidechain user line is skipped: only the real user + assistant logged.
        assert_eq!(p.log.lines().count(), 2);
        let _ = fs::remove_file(&f);
    }

    #[test]
    fn parse_transcript_ignores_bare_slash_command_session() {
        // Byte-faithful copy of a real `/usage` transcript written by Claude Code
        // 2.1.179 (queue-operation + isMeta caveat + `<command-name>` wrapper +
        // system local_command stdout + last-prompt, NO assistant reply). This is
        // exactly the shape that produced the phantom "session lạ" runs. Must not
        // be mirrored as a session.
        let content = concat!(
            r#"{"type":"queue-operation","operation":"enqueue","sessionId":"s","content":"/usage"}"#,
            "\n",
            r#"{"type":"queue-operation","operation":"dequeue","sessionId":"s"}"#,
            "\n",
            r#"{"isSidechain":false,"type":"user","message":{"role":"user","content":"<local-command-caveat>Caveat: The messages below were generated by the user while running local commands. DO NOT respond to these messages or otherwise consider them in your response unless the user explicitly asks you to.</local-command-caveat>"},"isMeta":true,"cwd":"/proj"}"#,
            "\n",
            r#"{"isSidechain":false,"type":"user","message":{"role":"user","content":"<command-name>/usage</command-name>\n            <command-message>usage</command-message>\n            <command-args></command-args>"},"cwd":"/proj"}"#,
            "\n",
            r#"{"type":"system","subtype":"local_command","content":"<local-command-stdout>...usage...</local-command-stdout>","isMeta":false,"cwd":"/proj"}"#,
            "\n",
            r#"{"type":"last-prompt","sessionId":"s"}"#,
            "\n",
        );
        let f = temp_file("usage", content);
        assert!(parse_transcript(&f, "/proj").is_none());
        let _ = fs::remove_file(&f);
    }
}
