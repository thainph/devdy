//! Reduced scans of a run log: tool, Bash, tool-result and user records (with a small scan cache).

use super::*;

/// Records the "files changed" list needs, reduced to the fields it reads.
#[derive(Debug, Serialize)]
pub struct RunToolRecords {
    pub records: Vec<String>,
    pub revision: RunLogRevision,
}

/// `input` keys that can name a file. Mirrors `FILE_PATH_KEYS` plus the payload
/// keys `toolFileTargets()` inspects in `src/lib/toolFiles.ts`.
pub(super) const TOOL_INPUT_KEEP_KEYS: [&str; 6] = [
    "file_path",
    "notebook_path",
    "path",
    "changes",
    "input",
    "patch",
];

/// Scan a whole log for the tool calls that touched files, WITHOUT sending the
/// log to the frontend.
///
/// This backs the "files changed" button, which needs a count over the entire run
/// — the run viewer now only loads a window, so deriving it from what's on screen
/// would under-report. Rather than reimplementing the (engine-specific) path
/// extraction in Rust and risking it drifting from the TypeScript, this returns
/// the matching records in their original shape and lets the existing
/// `writeActionOf` / `fileTargets` logic run on them unchanged.
///
/// Safe to do generically because the log is already normalised: Codex's
/// `fileChange` / `apply_patch` items are rewritten into Claude-shaped
/// `tool_use` blocks by the Codex sidecar before they are ever written
/// (`sidecar-codex/index.mjs`), so both engines look identical here.
///
/// Each record is PRUNED to the fields the caller actually reads. That matters:
/// a `Write` tool_use carries the entire file body in `input.content`, and a
/// `tool_result` carries whole file reads — keeping those would rebuild the very
/// payload this is meant to avoid. Only `is_error` is kept from results.
#[tauri::command]
pub async fn get_run_tool_records(
    db: State<'_, Db>,
    run_id: String,
) -> Result<RunToolRecords, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Same reasoning as `get_run_user_records`: blocking scan off the async
    // workers, unchanged logs served from cache.
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(key) = ScanKey::of(&revision) else {
            return Ok(RunToolRecords {
                records: Vec::new(),
                revision,
            });
        };
        let records = cached_scan(&TOOL_SCAN_CACHE, key, scan_tool_records)?;
        Ok(RunToolRecords {
            records: (*records).clone(),
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// ── Whole-log scan cache ─────────────────────────────────────────────────────
//
// `get_run_tool_records` / `get_run_user_records` each scan the entire log
// (8–29MB in practice) and RunView calls both on every run switch. Results are
// cached per file, valid only while the file's `(size, mtime_ns)` — the same
// fingerprint `build_revision` reports — is unchanged, so a growing or rewritten
// log always misses. Bounded LRU so switching through many runs can't grow it.

/// How many runs' scan results each cache keeps.
pub(super) const SCAN_CACHE_CAP: usize = 16;

/// The file a scan was computed from, plus the stat it is valid for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScanKey {
    pub(super) path: String,
    pub(super) size: u64,
    pub(super) mtime_ns: i64,
}

impl ScanKey {
    pub(super) fn of(rev: &RunLogRevision) -> Option<Self> {
        rev.path.as_ref().map(|p| ScanKey {
            path: p.clone(),
            size: rev.size,
            mtime_ns: rev.mtime_ns,
        })
    }
}

/// Tiny LRU: front = least recently used. At 16 entries a linear scan beats any
/// map, and one entry per path means a stale result is replaced, not duplicated.
pub(super) struct ScanCache<T> {
    pub(super) cap: usize,
    pub(super) entries: std::collections::VecDeque<(ScanKey, Arc<T>)>,
}

impl<T> ScanCache<T> {
    pub(super) const fn new(cap: usize) -> Self {
        Self {
            cap,
            entries: std::collections::VecDeque::new(),
        }
    }

    /// Hit only when path AND stat match. A same-path entry with a stale stat is
    /// dropped on the spot.
    pub(super) fn get(&mut self, key: &ScanKey) -> Option<Arc<T>> {
        let idx = self.entries.iter().position(|(k, _)| k.path == key.path)?;
        let (k, v) = self.entries.remove(idx)?;
        if k != *key {
            return None;
        }
        let hit = v.clone();
        self.entries.push_back((k, v));
        Some(hit)
    }

    pub(super) fn insert(&mut self, key: ScanKey, value: Arc<T>) {
        self.entries.retain(|(k, _)| k.path != key.path);
        self.entries.push_back((key, value));
        while self.entries.len() > self.cap {
            self.entries.pop_front();
        }
    }
}

pub(super) static TOOL_SCAN_CACHE: std::sync::Mutex<ScanCache<Vec<String>>> =
    std::sync::Mutex::new(ScanCache::new(SCAN_CACHE_CAP));
pub(super) static USER_SCAN_CACHE: std::sync::Mutex<ScanCache<Vec<UserRecord>>> =
    std::sync::Mutex::new(ScanCache::new(SCAN_CACHE_CAP));

/// Serve `key` from `cache`, or run `scan` and remember the result. The lock is
/// NOT held across the scan, so two runs can be scanned concurrently (a
/// duplicate scan of the same file is harmless — last insert wins).
pub(super) fn cached_scan<T>(
    cache: &std::sync::Mutex<ScanCache<T>>,
    key: ScanKey,
    scan: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<Arc<T>, String> {
    if let Some(hit) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(hit);
    }
    let value = Arc::new(scan(Path::new(&key.path))?);
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, value.clone());
    Ok(value)
}

/// The whole-file half of `get_run_tool_records`.
pub(super) fn scan_tool_records(path: &Path) -> Result<Vec<String>, String> {
    use std::io::{BufRead, BufReader};

    let file = fs::File::open(path).map_err(|e| format!("open log: {}", e))?;
    // Large enough that a multi-MB record (a pasted image) doesn't thrash, but
    // the reader still streams — the file is never held in memory as a whole.
    let reader = BufReader::with_capacity(256 * 1024, file);
    let mut records: Vec<String> = Vec::new();

    for line in reader.lines() {
        let Ok(line) = line else { continue };
        if let Some(reduced) = reduce_tool_record(&line) {
            records.push(reduced);
        }
    }
    Ok(records)
}

/// Prune one log line to the tool_use / tool_result fields the "files changed"
/// view reads, or `None` when it carries no tool blocks.
pub(super) fn reduce_tool_record(line: &str) -> Option<String> {
    use serde_json::{json, Value};

    // Cheap substring reject before paying for a JSON parse. The vast
    // majority of records are assistant text and never match.
    if !line.contains("tool_use") && !line.contains("tool_result") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let content = v
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_array())?;

    let mut kept: Vec<Value> = Vec::new();
    for block in content {
        let btype = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match (ty, btype) {
            ("assistant", "tool_use") => {
                let mut input = serde_json::Map::new();
                if let Some(obj) = block.get("input").and_then(|i| i.as_object()) {
                    for k in TOOL_INPUT_KEEP_KEYS {
                        if let Some(v) = obj.get(k) {
                            input.insert(k.to_string(), v.clone());
                        }
                    }
                }
                kept.push(json!({
                    "type": "tool_use",
                    "id": block.get("id").cloned().unwrap_or(Value::Null),
                    "name": block.get("name").cloned().unwrap_or(Value::Null),
                    "input": Value::Object(input),
                }));
            }
            ("user", "tool_result") => {
                kept.push(json!({
                    "type": "tool_result",
                    "tool_use_id": block.get("tool_use_id").cloned().unwrap_or(Value::Null),
                    "is_error": block.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false),
                    // Deliberately empty: only `is_error` is read, and real
                    // contents are whole file reads.
                    "content": "",
                }));
            }
            _ => {}
        }
    }
    if kept.is_empty() {
        return None;
    }
    Some(json!({ "type": ty, "message": { "content": kept } }).to_string())
}

// ── Bash command history ─────────────────────────────────────────────────────

/// Tool names the Bash-history panel reads: the command itself and Claude's
/// `BashOutput` polls of a background one (Codex `commandExecution` items are
/// already rewritten to `Bash` by its sidecar).
pub(super) const BASH_TOOL_NAMES: [&str; 2] = ["Bash", "BashOutput"];

/// `input` keys the Bash-history panel reads.
pub(super) const BASH_INPUT_KEEP_KEYS: [&str; 5] = [
    "command",
    "description",
    "run_in_background",
    "bash_id",
    "shell_id",
];

/// Bytes of a command's output kept from each end; the middle of anything
/// longer is replaced by a marker. A build log can run to megabytes, and the
/// panel is a history, not a log viewer.
pub(super) const BASH_OUTPUT_KEEP: usize = 16 * 1024;

/// Scan a whole log for the shell commands the agent ran and their output,
/// WITHOUT sending the log to the frontend. Backs the Bash-history panel for a
/// persisted run (a live one reads its in-memory entries instead).
///
/// Same shape as `get_run_tool_records` — Claude-shaped records the frontend
/// feeds through its own parser — but restricted to `Bash` / `BashOutput`, and
/// the tool_result keeps its text (capped, see `cap_middle`) plus each record's
/// `timestamp` so the panel can show start time and duration.
#[tauri::command]
pub async fn get_run_bash_records(
    db: State<'_, Db>,
    run_id: String,
) -> Result<RunUserRecords, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(key) = ScanKey::of(&revision) else {
            return Ok(RunUserRecords {
                records: Vec::new(),
                revision,
            });
        };
        let records = cached_scan(&BASH_SCAN_CACHE, key, scan_bash_records)?;
        Ok(RunUserRecords {
            records: (*records).clone(),
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(super) static BASH_SCAN_CACHE: std::sync::Mutex<ScanCache<Vec<UserRecord>>> =
    std::sync::Mutex::new(ScanCache::new(SCAN_CACHE_CAP));

pub(super) fn scan_bash_records(path: &Path) -> Result<Vec<UserRecord>, String> {
    use std::io::{BufRead, BufReader};
    let file = fs::File::open(path).map_err(|e| format!("open log: {}", e))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut bash_ids = std::collections::HashSet::new();
    let mut records = Vec::new();
    let mut raw = Vec::new();
    let mut offset = 0u64;
    loop {
        raw.clear();
        let n = reader
            .read_until(b'\n', &mut raw)
            .map_err(|e| format!("read log: {}", e))?;
        if n == 0 {
            break;
        }
        let start = offset;
        offset += n as u64;
        if let Some(json) = reduce_bash_record(&String::from_utf8_lossy(&raw), &mut bash_ids) {
            records.push(UserRecord {
                offset: start,
                json,
            });
        }
    }
    Ok(records)
}

#[tauri::command]
pub async fn get_run_tool_result(
    db: State<'_, Db>,
    run_id: String,
    tool_use_id: String,
) -> Result<String, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let path = revision.path.ok_or("run log not found")?;
        scan_tool_result(Path::new(&path), &tool_use_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Where a tool result was last found: `(log path, tool_use_id, line offset)`,
/// most recent last. Re-opening the same result seeks straight to its line
/// (verified on read, so a rewritten log just falls back to the scan).
pub(super) static TOOL_RESULT_OFFSETS: std::sync::Mutex<
    std::collections::VecDeque<(String, String, u64)>,
> = std::sync::Mutex::new(std::collections::VecDeque::new());
pub(super) const TOOL_RESULT_OFFSETS_CAP: usize = 64;

pub(crate) fn scan_tool_result(path: &Path, tool_use_id: &str) -> Result<String, String> {
    use std::io::{BufRead, BufReader, Seek, SeekFrom};
    let key = path.to_string_lossy().into_owned();
    let remembered = TOOL_RESULT_OFFSETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(p, id, _)| *p == key && id == tool_use_id)
        .map(|(_, _, off)| *off);
    let file = fs::File::open(path).map_err(|e| format!("open log: {}", e))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut raw = Vec::new();

    if let Some(off) = remembered {
        let hit = reader.seek(SeekFrom::Start(off)).is_ok()
            && reader.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0);
        if hit {
            if let Some(text) = tool_result_in_line(&String::from_utf8_lossy(&raw), tool_use_id) {
                return Ok(text);
            }
        }
        reader
            .seek(SeekFrom::Start(0))
            .map_err(|e| format!("read log: {}", e))?;
    }

    // The id appears verbatim in its record unless JSON had to escape it; only
    // ids made of plain characters can be matched on the raw text.
    let plain_id = !tool_use_id.is_empty()
        && tool_use_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':'));
    let mut offset = 0u64;
    loop {
        raw.clear();
        let n = reader
            .read_until(b'\n', &mut raw)
            .map_err(|e| format!("read log: {}", e))?;
        if n == 0 {
            break;
        }
        let start = offset;
        offset += n as u64;
        let line = String::from_utf8_lossy(&raw);
        if !line.contains("tool_result") || (plain_id && !line.contains(tool_use_id)) {
            continue;
        }
        if let Some(text) = tool_result_in_line(&line, tool_use_id) {
            let mut memo = TOOL_RESULT_OFFSETS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            memo.retain(|(p, id, _)| !(*p == key && id == tool_use_id));
            memo.push_back((key, tool_use_id.to_string(), start));
            while memo.len() > TOOL_RESULT_OFFSETS_CAP {
                memo.pop_front();
            }
            return Ok(text);
        }
    }
    Err("tool result not found".to_string())
}

/// The text of `tool_use_id`'s result when `line` is the user record carrying it.
pub(super) fn tool_result_in_line(line: &str, tool_use_id: &str) -> Option<String> {
    let v = serde_json::from_str::<serde_json::Value>(line.trim_end()).ok()?;
    if v.get("type").and_then(|v| v.as_str()) != Some("user") {
        return None;
    }
    v.pointer("/message/content")?
        .as_array()?
        .iter()
        .find(|block| {
            block.get("type").and_then(|v| v.as_str()) == Some("tool_result")
                && block.get("tool_use_id").and_then(|v| v.as_str()) == Some(tool_use_id)
        })
        .map(|block| tool_result_text(block.get("content")))
}

/// Keep the first and last `keep` bytes of `s` (on char boundaries), with a
/// "… N bytes omitted …" line in between when anything was cut.
pub(super) fn cap_middle(s: &str, keep: usize) -> String {
    if s.len() <= keep * 2 {
        return s.to_string();
    }
    let mut head = keep;
    while !s.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = s.len() - keep;
    while !s.is_char_boundary(tail) {
        tail += 1;
    }
    format!(
        "{}\n… {} bytes omitted …\n{}",
        &s[..head],
        tail - head,
        &s[tail..]
    )
}

/// A tool_result's `content` as plain text: a string as is, a block array as
/// its text blocks joined by newlines.
pub(super) fn tool_result_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Prune one log line to its Bash / BashOutput tool_use blocks and the
/// tool_results answering them (tracked through `bash_ids`, since a result
/// doesn't name its tool), or `None` when it has neither.
pub(super) fn reduce_bash_record(
    line: &str,
    bash_ids: &mut std::collections::HashSet<String>,
) -> Option<String> {
    use serde_json::{json, Value};

    let has_use = line.contains("\"Bash");
    let has_result = !bash_ids.is_empty() && line.contains("tool_result");
    if !has_use && !has_result {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let content = v
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_array())?;

    let mut kept: Vec<Value> = Vec::new();
    for block in content {
        let btype = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match (ty, btype) {
            ("assistant", "tool_use") => {
                let name = block.get("name").and_then(|n| n.as_str()).unwrap_or("");
                if !BASH_TOOL_NAMES.contains(&name) {
                    continue;
                }
                let id = block.get("id").and_then(|i| i.as_str()).unwrap_or("");
                if !id.is_empty() {
                    bash_ids.insert(id.to_string());
                }
                let mut input = serde_json::Map::new();
                if let Some(obj) = block.get("input").and_then(|i| i.as_object()) {
                    for k in BASH_INPUT_KEEP_KEYS {
                        if let Some(v) = obj.get(k) {
                            input.insert(k.to_string(), v.clone());
                        }
                    }
                }
                kept.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": Value::Object(input),
                }));
            }
            ("user", "tool_result") => {
                let id = block
                    .get("tool_use_id")
                    .and_then(|i| i.as_str())
                    .unwrap_or("");
                if !bash_ids.contains(id) {
                    continue;
                }
                kept.push(json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "is_error": block.get("is_error").and_then(|e| e.as_bool()).unwrap_or(false),
                    "content": cap_middle(&tool_result_text(block.get("content")), BASH_OUTPUT_KEEP),
                    "truncated": tool_result_text(block.get("content")).len() > BASH_OUTPUT_KEEP * 2,
                    "exit_code": block.get("exit_code"),
                }));
            }
            _ => {}
        }
    }
    if kept.is_empty() {
        return None;
    }
    let mut out = json!({ "type": ty, "message": { "content": kept } });
    if let Some(ts) = v.get("timestamp") {
        out["timestamp"] = ts.clone();
    }
    Some(out.to_string())
}

/// One pruned `type: "user"` record plus the byte offset it starts at, so the
/// viewer can jump straight to it with a forward read instead of paging back.
#[derive(Debug, Clone, Serialize)]
pub struct UserRecord {
    pub offset: u64,
    pub json: String,
}

/// The `type: "user"` records of a run, pruned to just what the turn navigator
/// needs. One per record, in chronological order.
#[derive(Debug, Serialize)]
pub struct RunUserRecords {
    pub records: Vec<UserRecord>,
    pub revision: RunLogRevision,
}

/// Longest user-text kept per block. A preview only ever shows the first ~160
/// chars (see `turnLabel`), so anything beyond a small bound is dead weight.
pub(super) const USER_TEXT_MAX: usize = 4000;

pub(super) fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// Prune a `type: "user"` record down to what the frontend turn navigator reads.
///
/// Keeps every top-level field (so `isCompactSummary` and friends still drive the
/// SAME frontend detection) but strips the message content to text + image
/// placeholders: `tool_result` blocks (the SDK's echo of tool output — often
/// whole file reads) are dropped, and an image block's multi-MB base64 payload is
/// replaced with a stub so an image-only turn still registers without shipping
/// the bytes. Returns the record re-serialised as one JSON line.
pub(super) fn prune_user_record(mut v: serde_json::Value) -> String {
    use serde_json::{json, Value};
    if let Some(msg) = v.get_mut("message").and_then(|m| m.as_object_mut()) {
        if let Some(content) = msg.remove("content") {
            let pruned = match content {
                Value::String(s) => Value::String(truncate_chars(&s, USER_TEXT_MAX)),
                Value::Array(blocks) => {
                    let mut kept: Vec<Value> = Vec::new();
                    for block in &blocks {
                        match block.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                            "text" => {
                                let text = block.get("text").and_then(|t| t.as_str()).unwrap_or("");
                                kept.push(json!({
                                    "type": "text",
                                    "text": truncate_chars(text, USER_TEXT_MAX),
                                }));
                            }
                            "image" => {
                                let media = block
                                    .get("source")
                                    .and_then(|s| s.get("media_type"))
                                    .and_then(|m| m.as_str())
                                    .unwrap_or("image/png");
                                kept.push(json!({
                                    "type": "image",
                                    "source": { "type": "base64", "media_type": media, "data": "x" },
                                }));
                            }
                            // tool_result and anything else carry no user text.
                            _ => {}
                        }
                    }
                    Value::Array(kept)
                }
                other => other,
            };
            msg.insert("content".to_string(), pruned);
        }
    }
    v.to_string()
}

/// Scan a whole log for the user's own prompts, WITHOUT sending the log to the
/// frontend. Backs the turn navigator, which must reflect every prompt in the
/// session — the run viewer only loads a tail window, so deriving the list from
/// what's on screen under-reports (a single turn spans many tool records).
///
/// Returns the pruned `type: "user"` records in their original shape so the
/// existing `parseStreamLogWindow` logic runs on them unchanged (compaction
/// summaries, slash-command messages and tool_result-only echoes are filtered
/// there, exactly as in the main view) — no risk of a Rust reimplementation
/// drifting from the TypeScript.
#[tauri::command]
pub async fn get_run_user_records(
    db: State<'_, Db>,
    run_id: String,
) -> Result<RunUserRecords, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Stat + whole-file scan are blocking and the log can be tens of MB — keep
    // them off the async workers. RunView fires this on every run switch, so an
    // unchanged log is served from `USER_SCAN_CACHE` instead of re-parsed.
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(key) = ScanKey::of(&revision) else {
            return Ok(RunUserRecords {
                records: Vec::new(),
                revision,
            });
        };
        let records = cached_scan(&USER_SCAN_CACHE, key, scan_user_records)?;
        Ok(RunUserRecords {
            records: (*records).clone(),
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The whole-file half of `get_run_user_records`.
pub(super) fn scan_user_records(path: &Path) -> Result<Vec<UserRecord>, String> {
    use serde_json::Value;
    use std::io::{BufRead, BufReader};

    let file = fs::File::open(path).map_err(|e| format!("open log: {}", e))?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut records: Vec<UserRecord> = Vec::new();

    // Track the byte offset of each line start — `read_until` keeps the raw bytes
    // (newline included) so the running total matches what the forward reader
    // seeks to.
    let mut offset: u64 = 0;
    let mut raw: Vec<u8> = Vec::new();
    loop {
        raw.clear();
        let n = reader
            .read_until(b'\n', &mut raw)
            .map_err(|e| format!("read log: {}", e))?;
        if n == 0 {
            break;
        }
        let start = offset;
        offset += n as u64;

        let line = String::from_utf8_lossy(&raw[..n]);
        let line = line.trim_end_matches('\n').trim_end_matches('\r');
        // Cheap substring reject before paying for a JSON parse.
        if !line.contains("\"user\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("user") {
            continue;
        }
        records.push(UserRecord {
            offset: start,
            json: prune_user_record(v),
        });
    }

    Ok(records)
}

#[cfg(test)]
mod tool_record_tests {
    use super::*;
    use serde_json::json;

    /// The real reducer `get_run_tool_records` runs per line.
    fn reduce(line: &str) -> Option<String> {
        reduce_tool_record(line)
    }

    fn key(path: &str, size: u64, mtime_ns: i64) -> ScanKey {
        ScanKey {
            path: path.to_string(),
            size,
            mtime_ns,
        }
    }

    #[test]
    fn scan_cache_hits_only_on_identical_stat() {
        let mut c: ScanCache<u32> = ScanCache::new(4);
        c.insert(key("/a.log", 10, 1), Arc::new(1));
        assert_eq!(c.get(&key("/a.log", 10, 1)).as_deref(), Some(&1));
        // Grown or touched file → miss, and the stale entry is dropped.
        assert!(c.get(&key("/a.log", 11, 1)).is_none());
        assert!(c.get(&key("/a.log", 10, 1)).is_none());
        c.insert(key("/a.log", 10, 1), Arc::new(1));
        assert!(c.get(&key("/a.log", 10, 2)).is_none());
        assert!(c.get(&key("/b.log", 10, 1)).is_none());
    }

    #[test]
    fn scan_cache_replaces_same_path_instead_of_duplicating() {
        let mut c: ScanCache<u32> = ScanCache::new(4);
        c.insert(key("/a.log", 10, 1), Arc::new(1));
        c.insert(key("/a.log", 20, 2), Arc::new(2));
        assert_eq!(c.entries.len(), 1);
        assert_eq!(c.get(&key("/a.log", 20, 2)).as_deref(), Some(&2));
    }

    #[test]
    fn scan_cache_evicts_least_recently_used() {
        let mut c: ScanCache<u32> = ScanCache::new(2);
        c.insert(key("/a.log", 1, 1), Arc::new(1));
        c.insert(key("/b.log", 1, 1), Arc::new(2));
        // Touch /a so /b becomes the LRU entry.
        assert!(c.get(&key("/a.log", 1, 1)).is_some());
        c.insert(key("/c.log", 1, 1), Arc::new(3));
        assert_eq!(c.entries.len(), 2);
        assert!(c.get(&key("/b.log", 1, 1)).is_none());
        assert!(c.get(&key("/a.log", 1, 1)).is_some());
        assert!(c.get(&key("/c.log", 1, 1)).is_some());
    }

    #[test]
    fn cached_scan_runs_the_scan_once_per_stat() {
        let cache: std::sync::Mutex<ScanCache<u32>> = std::sync::Mutex::new(ScanCache::new(4));
        let calls = std::cell::Cell::new(0);
        let scan = |_: &Path| {
            calls.set(calls.get() + 1);
            Ok(7)
        };
        assert_eq!(*cached_scan(&cache, key("/x.log", 5, 5), scan).unwrap(), 7);
        assert_eq!(*cached_scan(&cache, key("/x.log", 5, 5), scan).unwrap(), 7);
        assert_eq!(calls.get(), 1);
        cached_scan(&cache, key("/x.log", 6, 5), scan).unwrap();
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn drops_the_file_body_but_keeps_the_path() {
        let body = "x".repeat(100_000);
        let line = json!({
            "type": "assistant",
            "message": { "content": [{
                "type": "tool_use", "id": "t1", "name": "Write",
                "input": { "file_path": "/proj/a.ts", "content": body }
            }]}
        })
        .to_string();
        let out = reduce(&line).unwrap();
        assert!(out.contains("/proj/a.ts"));
        assert!(out.contains("\"name\":\"Write\""));
        // The 100KB payload must not survive.
        assert!(out.len() < 500, "reduced record still huge: {}", out.len());
    }

    #[test]
    fn keeps_the_codex_patch_text_which_names_the_files() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [{
                "type": "tool_use", "id": "t2", "name": "Edit",
                "input": { "input": "*** Update File: src/main.rs\n-a\n+b\n" }
            }]}
        })
        .to_string();
        let out = reduce(&line).unwrap();
        assert!(out.contains("*** Update File: src/main.rs"));
    }

    #[test]
    fn keeps_codex_changes_payload() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [{
                "type": "tool_use", "id": "t3", "name": "Edit",
                "input": { "changes": [{ "path": "src/lib.rs", "kind": "update" }], "unified_diff": "noise" }
            }]}
        })
        .to_string();
        let out = reduce(&line).unwrap();
        assert!(out.contains("src/lib.rs"));
        assert!(!out.contains("noise"));
    }

    #[test]
    fn tool_result_keeps_only_the_error_flag() {
        let line = json!({
            "type": "user",
            "message": { "content": [{
                "type": "tool_result", "tool_use_id": "t1",
                "is_error": true, "content": "y".repeat(50_000)
            }]}
        })
        .to_string();
        let out = reduce(&line).unwrap();
        assert!(out.contains("\"is_error\":true"));
        assert!(out.contains("\"tool_use_id\":\"t1\""));
        assert!(out.len() < 300);
    }

    #[test]
    fn ignores_records_with_no_tool_blocks() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [{ "type": "text", "text": "just talking about tool_use" }]}
        })
        .to_string();
        assert!(reduce(&line).is_none());
    }

    #[test]
    fn ignores_plain_assistant_text() {
        let line = json!({
            "type": "assistant",
            "message": { "content": [{ "type": "text", "text": "hello" }]}
        })
        .to_string();
        assert!(reduce(&line).is_none());
    }
}

#[cfg(test)]
mod bash_record_tests {
    use super::*;
    use serde_json::{json, Value};
    use std::collections::HashSet;

    fn parse(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn keeps_bash_use_and_its_result_with_timestamps() {
        let mut ids = HashSet::new();
        let use_line = json!({
            "type": "assistant",
            "timestamp": "2026-11-30T10:00:00.000Z",
            "message": { "content": [
                { "type": "text", "text": "running tests" },
                { "type": "tool_use", "id": "t1", "name": "Bash", "input": {
                    "command": "pnpm test", "description": "Run tests", "run_in_background": false, "timeout": 1000
                }},
                { "type": "tool_use", "id": "t2", "name": "Read", "input": { "file_path": "/a" } }
            ]}
        })
        .to_string();
        let out = parse(&reduce_bash_record(&use_line, &mut ids).unwrap());
        assert_eq!(out["timestamp"], "2026-11-30T10:00:00.000Z");
        let blocks = out["message"]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1, "only the Bash block is kept");
        assert_eq!(blocks[0]["input"]["command"], "pnpm test");
        assert_eq!(blocks[0]["input"]["description"], "Run tests");
        assert!(blocks[0]["input"].get("timeout").is_none());

        let result_line = json!({
            "type": "user",
            "timestamp": "2026-11-30T10:00:02.500Z",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "t1", "is_error": true,
                  "content": [{ "type": "text", "text": "Exit code 1" }, { "type": "text", "text": "boom" }] },
                { "type": "tool_result", "tool_use_id": "t2", "content": "file body" }
            ]}
        })
        .to_string();
        let out = parse(&reduce_bash_record(&result_line, &mut ids).unwrap());
        assert_eq!(out["timestamp"], "2026-11-30T10:00:02.500Z");
        let blocks = out["message"]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1, "the Read result is dropped");
        assert_eq!(blocks[0]["tool_use_id"], "t1");
        assert_eq!(blocks[0]["is_error"], true);
        assert_eq!(blocks[0]["content"], "Exit code 1\nboom");
    }

    #[test]
    fn keeps_bash_output_polls_and_ignores_other_tools() {
        let mut ids = HashSet::new();
        let poll = json!({
            "type": "assistant",
            "message": { "content": [
                { "type": "tool_use", "id": "p1", "name": "BashOutput", "input": { "bash_id": "bg1" } }
            ]}
        })
        .to_string();
        let out = parse(&reduce_bash_record(&poll, &mut ids).unwrap());
        assert_eq!(out["message"]["content"][0]["input"]["bash_id"], "bg1");
        assert!(out.get("timestamp").is_none());

        let other = json!({
            "type": "assistant",
            "message": { "content": [{ "type": "tool_use", "id": "x", "name": "Grep", "input": {} }]}
        })
        .to_string();
        assert!(reduce_bash_record(&other, &mut ids).is_none());
        let unrelated_result = json!({
            "type": "user",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "x", "content": "hit" }]}
        })
        .to_string();
        assert!(reduce_bash_record(&unrelated_result, &mut ids).is_none());
    }

    #[test]
    fn scans_offsets_and_full_tool_result() {
        let path = std::env::temp_dir().join(format!("devdy-bash-{}.log", uuid::Uuid::new_v4()));
        let first = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"echo"}}]}}).to_string();
        let output = "é".repeat(BASH_OUTPUT_KEEP * 3);
        let second = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":output,"exit_code":7}]}}).to_string();
        fs::write(&path, format!("{}\n{}\n", first, second)).unwrap();
        let records = scan_bash_records(&path).unwrap();
        assert_eq!(records[0].offset, 0);
        assert_eq!(records[1].offset, (first.len() + 1) as u64);
        let result = parse(&records[1].json);
        assert_eq!(result["message"]["content"][0]["exit_code"], 7);
        assert_eq!(result["message"]["content"][0]["truncated"], true);
        assert_eq!(scan_tool_result(&path, "t1").unwrap(), output);
        assert!(scan_tool_result(&path, "missing").is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn tool_result_lookup_matches_the_exact_id_and_reuses_its_offset() {
        let path = std::env::temp_dir().join(format!("devdy-toolres-{}.log", uuid::Uuid::new_v4()));
        let result = |id: &str, text: &str| {
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":text}]}}).to_string()
        };
        // A prefix id ("t1" in "t10"), a mention in assistant text, a block-array
        // result, a non-UTF-8 line and a CRLF ending must not confuse the lookup.
        let mention = json!({"type":"assistant","message":{"content":[{"type":"text","text":"tool_result t1"}]}}).to_string();
        let blocks = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}]}}).to_string();
        let mut content = format!("{}\n{}\n", result("t10", "ten"), mention).into_bytes();
        content.extend_from_slice(b"\xff\xfe tool_result junk\n");
        content.extend_from_slice(format!("{}\r\n{}\n", result("t1", "one"), blocks).as_bytes());
        fs::write(&path, &content).unwrap();

        assert_eq!(scan_tool_result(&path, "t1").unwrap(), "one");
        assert_eq!(scan_tool_result(&path, "t10").unwrap(), "ten");
        assert_eq!(scan_tool_result(&path, "t2").unwrap(), "a\nb");
        assert!(scan_tool_result(&path, "t3").is_err());
        assert!(scan_tool_result(&path, "").is_err());
        // Served again from the remembered offset.
        assert_eq!(scan_tool_result(&path, "t1").unwrap(), "one");

        // The log is rewritten: the remembered offset no longer holds the
        // record, so the lookup falls back to a scan.
        fs::write(&path, format!("{}\n{}\n", mention, result("t1", "moved"))).unwrap();
        assert_eq!(scan_tool_result(&path, "t1").unwrap(), "moved");
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn caps_long_output_in_the_middle() {
        let s = format!("{}{}{}", "a".repeat(10), "m".repeat(100), "z".repeat(10));
        let capped = cap_middle(&s, 10);
        assert!(capped.starts_with("aaaaaaaaaa\n"));
        assert!(capped.ends_with("\nzzzzzzzzzz"));
        assert!(capped.contains("… 100 bytes omitted …"));
        assert_eq!(cap_middle("short", 10), "short");
        // Never splits a multi-byte char.
        let wide = "é".repeat(50);
        let capped = cap_middle(&wide, 5);
        assert!(capped.contains("bytes omitted"));
    }
}
