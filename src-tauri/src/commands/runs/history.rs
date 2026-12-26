//! Run log reading: full log, revision/paging, attach, and appending local log lines.

use super::*;

#[derive(Debug, Serialize)]
pub struct RunLog {
    pub content: String,
}

#[tauri::command]
pub async fn get_run_log(db: State<'_, Db>, run_id: String) -> Result<RunLog, String> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT r.project_id, r.output_path, r.engine, r.session_id, r.transcript_path,
                p.name as project_name, p.path as project_path, COALESCE(r.worktree_path, p.path) as run_cwd
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(&run_id)
    .fetch_one(db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let project_id: String = row.get("project_id");
    let output_path: Option<String> = row.get("output_path");
    let engine: Option<String> = row.get("engine");
    let session_id: Option<String> = row.get("session_id");
    let transcript_path: Option<String> = row.get("transcript_path");
    let project_name: String = row.get("project_name");
    let project_path: String = row.get("project_path");
    let run_cwd: String = row.get("run_cwd");

    // Conventional log file written by start_run / resume_run drain task.
    // Prefer this over output_path because output_path may still point to the
    // input markdown when an earlier UPDATE silently failed or hasn't run yet.
    let conv_path = Path::new(&project_path)
        .join(".devdy")
        .join("runs")
        .join(format!("{}.log", run_id));

    // Both engines persist conversations to a shared transcript store the CLI /
    // VS Code extension also write. Run the same upsert core the watcher uses so
    // that, if the session was continued outside Devdy, the log AND usage are
    // refreshed (and the synced-size marker advanced) before we read. The core
    // skips live runs and no-ops when nothing changed.
    match (engine.as_deref(), session_id.as_deref()) {
        (Some("claude"), Some(sid)) => {
            let _ = crate::commands::sessions::upsert_claude_session(
                db.inner(),
                &project_id,
                &project_name,
                &project_path,
                &run_cwd,
                sid,
                false,
            )
            .await;
        }
        (Some("codex"), Some(sid)) => {
            // Prefer the cached rollout path; only walk the stores if it's gone
            // (refreshing which account stores there are first).
            if transcript_path
                .as_deref()
                .is_none_or(|p| !Path::new(p).is_file())
            {
                crate::commands::codex_sessions::codex_sessions_roots(db.inner()).await;
            }
            let file = transcript_path
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .or_else(|| crate::commands::codex_sessions::codex_session_file(sid));
            if let Some(file) = file {
                let _ = crate::commands::codex_sessions::upsert_codex_session_file(
                    db.inner(),
                    &project_id,
                    &project_name,
                    &project_path,
                    sid,
                    &file,
                    false,
                )
                .await;
            }
        }
        _ => {}
    }

    // Whole-file reads (logs reach tens of MB) — keep them off the async workers.
    tokio::task::spawn_blocking(move || {
        // Lossy: a log cut by a power loss may end mid-character; its torn
        // last line is skipped by the per-line parser like any non-JSON line.
        if let Ok(content) = crate::durable::read_lossy(&conv_path) {
            if !content.trim().is_empty() {
                return RunLog { content };
            }
        }
        let content = output_path
            .and_then(|p| crate::durable::read_lossy(Path::new(&p)).ok())
            .unwrap_or_default();
        RunLog { content }
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Debug, Serialize)]
pub struct RunLogPath {
    /// Absolute path of the log file backing the run, or `None` when no log file
    /// exists on disk yet (so the UI can disable the copy / view actions).
    pub path: Option<String>,
}

/// Resolve the absolute path of the log file backing a run/session, using the
/// same priority `get_run_log` reads its content from:
///   1. the conventional `.devdy/runs/<id>.log` written by start_run/resume_run,
///   2. the shared Claude/Codex transcript (`transcript_path`) for mirrored
///      sessions — falling back to the conventional session-store location when
///      the cached path is missing,
///   3. the recorded `output_path`.
/// Unlike `get_run_log` this returns the path (not the content) so the frontend
/// can copy it to the clipboard or open it in the file viewer.
#[tauri::command]
pub async fn get_run_log_path(db: State<'_, Db>, run_id: String) -> Result<RunLogPath, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    Ok(RunLogPath {
        path: resolve_log_source(&row, &run_id).map(|(_, p)| p.to_string_lossy().into_owned()),
    })
}

// ── Log revision + paged reads ───────────────────────────────────────────────
//
// `get_run_log` returns the ENTIRE log as one JSON string. Real logs reach ~29MB
// here, and the frontend re-requested one on every window focus — read, JSON
// encode, IPC, JSON decode, full re-parse, every time. The two commands below
// replace that: `get_run_log_revision` is a cheap fingerprint so an unchanged log
// is never re-read, and `get_run_log_page` reads a bounded window of records
// instead of the whole file.

/// Which of the three candidate files is actually backing a run right now.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum LogSource {
    /// `.devdy/runs/<id>.log`, written by the run's own drain task.
    Conventional,
    /// Shared Claude/Codex transcript — also written by the CLI / IDE extension.
    Transcript,
    /// The `output_path` recorded on the run row.
    Output,
}

/// Cheap fingerprint of the file(s) backing a run's log.
///
/// Deliberately does NOT run the session upsert that `get_run_log` does: the
/// point is to answer "did anything change?" without paying for a sync. Instead
/// the SOURCE transcript is stat'd directly, so a session continued outside Devdy
/// (Claude CLI, the IDE extension) still shows up as a changed fingerprint and
/// the caller then goes through the full `get_run_log` path, upsert included.
/// Stat'ing only the conventional log would have missed exactly that case.
#[derive(Debug, Serialize)]
pub struct RunLogRevision {
    pub source: Option<LogSource>,
    pub path: Option<String>,
    pub size: u64,
    /// Nanoseconds since the epoch. Seconds resolution is not enough — a
    /// streaming run rewrites its log many times within one second.
    pub mtime_ns: i64,
    /// Set only for mirrored sessions: the upstream transcript's own stat, so a
    /// change made outside Devdy invalidates the fingerprint too.
    pub transcript_size: Option<u64>,
    pub transcript_mtime_ns: Option<i64>,
    /// Identity of the file at `path` (its inode on unix): a fresh run start
    /// replaces its log with a new file (temp + rename), so a reader holding
    /// byte offsets into the old one can tell they no longer apply.
    pub file_id: Option<u64>,
}

/// The identity of the file at `path` (see `RunLogRevision::file_id`).
pub(super) fn file_id(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).ok().map(|m| m.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// `(size, mtime_ns)` for a file, or `None` when it doesn't exist.
pub(super) fn stat_file(path: &Path) -> Option<(u64, i64)> {
    let md = fs::metadata(path).ok()?;
    if !md.is_file() {
        return None;
    }
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    Some((md.len(), mtime))
}

/// Row fields every log-resolving command needs.
pub(super) struct RunLogRow {
    pub(super) output_path: Option<String>,
    pub(super) engine: Option<String>,
    pub(super) session_id: Option<String>,
    pub(super) transcript_path: Option<String>,
    pub(super) project_path: String,
    pub(super) run_cwd: String,
}

pub(super) async fn fetch_run_log_row(db: &Db, run_id: &str) -> Result<RunLogRow, String> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT r.output_path, r.engine, r.session_id, r.transcript_path, p.path as project_path,
                COALESCE(r.worktree_path, p.path) as run_cwd
         FROM runs r JOIN projects p ON p.id = r.project_id
         WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(RunLogRow {
        output_path: row.get("output_path"),
        engine: row.get("engine"),
        session_id: row.get("session_id"),
        transcript_path: row.get("transcript_path"),
        project_path: row.get("project_path"),
        run_cwd: row.get("run_cwd"),
    })
}

/// The transcript this run mirrors, when it has one.
pub(super) fn resolve_transcript(row: &RunLogRow) -> Option<PathBuf> {
    row.transcript_path
        .as_ref()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(
            || match (row.engine.as_deref(), row.session_id.as_deref()) {
                (Some("claude"), Some(sid)) => {
                    crate::commands::sessions::claude_sessions_dir(&row.run_cwd)
                        .map(|d| d.join(format!("{}.jsonl", sid)))
                        .filter(|p| p.is_file())
                }
                (Some("codex"), Some(sid)) => {
                    crate::commands::codex_sessions::codex_session_file(sid)
                }
                _ => None,
            },
        )
}

/// Pick the file a read should come from, in the same priority order
/// `get_run_log` uses. Unlike the old `get_run_log_path`, emptiness is checked
/// with `metadata().len()` instead of reading the whole file in — that check
/// alone used to pull ~29MB off disk just to decide which path to use.
pub(super) fn resolve_log_source(row: &RunLogRow, run_id: &str) -> Option<(LogSource, PathBuf)> {
    let conv = Path::new(&row.project_path)
        .join(".devdy")
        .join("runs")
        .join(format!("{}.log", run_id));
    if fs::metadata(&conv)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
    {
        return Some((LogSource::Conventional, conv));
    }
    if let Some(t) = resolve_transcript(row) {
        return Some((LogSource::Transcript, t));
    }
    row.output_path
        .as_ref()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .map(|p| (LogSource::Output, p))
}

pub(super) fn build_revision(row: &RunLogRow, run_id: &str) -> RunLogRevision {
    let resolved = resolve_log_source(row, run_id);
    let (source, path, size, mtime_ns) = match &resolved {
        Some((src, p)) => {
            let (size, mtime) = stat_file(p).unwrap_or((0, 0));
            (
                Some(*src),
                Some(p.to_string_lossy().into_owned()),
                size,
                mtime,
            )
        }
        None => (None, None, 0, 0),
    };
    // Always stat the upstream transcript, even when the conventional log won
    // the resolution: it is the file that can change behind our back.
    let (transcript_size, transcript_mtime_ns) = match resolve_transcript(row) {
        Some(t) => match stat_file(&t) {
            Some((s, m)) => (Some(s), Some(m)),
            None => (None, None),
        },
        None => (None, None),
    };
    let file_id = resolved.as_ref().and_then(|(_, p)| file_id(p));
    RunLogRevision {
        source,
        path,
        size,
        mtime_ns,
        transcript_size,
        transcript_mtime_ns,
        file_id,
    }
}

#[tauri::command]
pub async fn get_run_log_revision(
    db: State<'_, Db>,
    run_id: String,
) -> Result<RunLogRevision, String> {
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Stats (and a possible transcript lookup) are blocking file I/O.
    tokio::task::spawn_blocking(move || build_revision(&row, &run_id))
        .await
        .map_err(|e| e.to_string())
}

/// One window of log records, newest-last.
#[derive(Debug, Serialize)]
pub struct RunLogPage {
    /// Complete lines, oldest first. Never a partial record.
    pub records: Vec<String>,
    /// Byte offset the first returned record starts at. Pass it back as `before`
    /// to fetch the window immediately older than this one.
    pub cursor: u64,
    /// True when there is older content before `cursor`.
    pub has_more: bool,
    /// The run's `system` init line, when the window doesn't already start at the
    /// top of the file. The parser needs it for the model id (which drives the
    /// context-window limit) — that line lives at the very start of the log and
    /// would otherwise be invisible to a tail window.
    pub preamble: Option<String>,
    pub revision: RunLogRevision,
}

/// How far into the file to look for the `system` init line.
pub(super) const PREAMBLE_SCAN_BYTES: u64 = 256 * 1024;

/// Find the run's `system` init record near the start of the file.
pub(crate) fn read_preamble(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = fs::File::open(path).ok()?;
    let mut buf = vec![0u8; PREAMBLE_SCAN_BYTES as usize];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    let text = String::from_utf8_lossy(&buf);
    let mut first_json: Option<String> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.starts_with("[stderr]") || line.starts_with("[log:") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if ty == "system" {
            return Some(line.to_string());
        }
        if first_json.is_none() {
            first_json = Some(line.to_string());
        }
    }
    // No system line in the scanned prefix — the first JSON record at least keeps
    // the parser's "this really is a stream log" check satisfied.
    first_json
}

/// Walk backwards from `before`, collecting whole records.
///
/// Returns `(records oldest-first, byte offset the first record starts at)`.
///
/// `max_bytes` is a soft cap, not a window size: a single record can legitimately
/// exceed it (a user turn carrying a pasted image is raw base64 and routinely
/// runs to megabytes), so the walk always yields at least one complete record
/// before the cap can stop it. Reading a fixed number of trailing bytes would
/// have sliced such a record in half.
pub(super) fn read_records_backwards(
    path: &Path,
    before: u64,
    max_records: usize,
    max_bytes: u64,
) -> std::io::Result<(Vec<String>, u64)> {
    use std::io::{Read, Seek, SeekFrom};

    let mut f = fs::File::open(path)?;
    let len = f.metadata()?.len();
    let end = before.min(len);
    if end == 0 || max_records == 0 {
        return Ok((Vec::new(), 0));
    }

    const CHUNK: u64 = 64 * 1024;
    let mut region_start = end;
    // Chunks newest-first, joined once at the end: prepending each chunk to one
    // buffer (and recounting it) would copy a multi-MB record quadratically.
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    let mut region_len: u64 = 0;
    let mut newlines: usize = 0;
    // The region always ends at `end`, so its last byte is fixed by the first chunk.
    let mut trailing: usize = 0;

    loop {
        let next_start = region_start.saturating_sub(CHUNK);
        let read_len = (region_start - next_start) as usize;
        if read_len == 0 {
            break;
        }
        let mut chunk = vec![0u8; read_len];
        f.seek(SeekFrom::Start(next_start))?;
        f.read_exact(&mut chunk)?;
        if chunks.is_empty() {
            trailing = usize::from(chunk.last().is_some_and(|b| *b != b'\n'));
        }
        newlines += chunk.iter().filter(|b| **b == b'\n').count();
        region_len += read_len as u64;
        chunks.push(chunk);
        region_start = next_start;

        if region_start == 0 {
            break;
        }

        // How many WHOLE records the region currently holds. Every '\n'
        // terminates one, but while the region starts mid-file the first of them
        // closes a record whose head we never read — that one gets discarded, so
        // it must not be counted. Bytes after the final '\n' are a whole record
        // too (the file's last line, when it isn't newline-terminated).
        let complete = newlines.saturating_sub(1) + trailing;

        if complete >= max_records {
            break;
        }
        // Soft byte cap — only allowed to stop the walk once at least one whole
        // record is in hand. Without that condition a record longer than the cap
        // would end the walk with nothing to return, and paging could never get
        // past it.
        if region_len >= max_bytes && complete >= 1 {
            break;
        }
    }
    chunks.reverse();
    let buf = chunks.concat();

    // Record starts within `buf`. When the region begins mid-file, byte 0 is the
    // tail of a record whose head we never read — skip it.
    let mut starts: Vec<usize> = Vec::new();
    if region_start == 0 {
        starts.push(0);
    }
    for (i, b) in buf.iter().enumerate() {
        if *b == b'\n' {
            starts.push(i + 1);
        }
    }

    let mut segs: Vec<(usize, usize)> = Vec::new();
    for (i, s) in starts.iter().enumerate() {
        // Each record ends just before the next record's start (i.e. at its
        // newline); the final one runs to the end of the region.
        let e = starts.get(i + 1).map(|n| n - 1).unwrap_or(buf.len());
        if e > *s {
            segs.push((*s, e));
        }
    }
    if segs.is_empty() {
        return Ok((Vec::new(), region_start));
    }
    let take_from = segs.len().saturating_sub(max_records);
    let kept = &segs[take_from..];
    let cursor = region_start + kept[0].0 as u64;
    let records = kept
        .iter()
        .map(|(s, e)| {
            String::from_utf8_lossy(&buf[*s..*e])
                .trim_end_matches('\r')
                .to_string()
        })
        .collect();
    Ok((records, cursor))
}

/// Forward sibling of `read_records_backwards`: whole records starting AT `after`
/// (a record boundary — a cursor from a previous read) reading toward EOF.
/// Returns the records and the byte offset just past the last one, which the
/// next forward read resumes from.
pub(super) fn read_records_forward(
    path: &Path,
    after: u64,
    until: Option<u64>,
    max_records: usize,
    max_bytes: u64,
) -> std::io::Result<(Vec<String>, u64)> {
    use std::io::{Read, Seek, SeekFrom};

    let mut f = fs::File::open(path)?;
    // `until` cuts the file short: what follows is read as if not there yet.
    let file_len = f.metadata()?.len();
    let len = until.map_or(file_len, |u| u.min(file_len));
    let start = after.min(len);
    if start >= len || max_records == 0 {
        return Ok((Vec::new(), len));
    }
    f.seek(SeekFrom::Start(start))?;
    let mut f = f.take(len - start);

    const CHUNK: usize = 64 * 1024;
    let mut chunk = vec![0u8; CHUNK];
    let mut buf: Vec<u8> = Vec::new();
    let mut records: Vec<String> = Vec::new();
    // Bytes of COMPLETE records consumed (newline included), so the cursor lands
    // on the next record's first byte.
    let mut consumed: u64 = 0;
    let mut done = false;

    while !done {
        let n = f.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            consumed += line.len() as u64;
            let s = String::from_utf8_lossy(&line[..line.len() - 1])
                .trim_end_matches('\r')
                .to_string();
            if !s.is_empty() {
                records.push(s);
            }
            if records.len() >= max_records || (consumed >= max_bytes && !records.is_empty()) {
                done = true;
                break;
            }
        }
    }
    // The file's final record isn't newline-terminated — include it if there's
    // still room (and we didn't already stop on a limit).
    if !done && records.len() < max_records && !buf.is_empty() {
        let s = String::from_utf8_lossy(&buf)
            .trim_end_matches('\r')
            .to_string();
        if !s.is_empty() {
            consumed += buf.len() as u64;
            records.push(s);
        }
    }

    Ok((records, start + consumed))
}

/// Read a bounded window of a run's log instead of the whole file.
///
/// `before = None` means "the newest records". To page backwards, pass the
/// previous response's `cursor`.
///
/// Note this does NOT run the session upsert `get_run_log` does. Callers page
/// through a log they already decided to read; the decision of whether upstream
/// needs re-syncing belongs to the revision check.
#[tauri::command]
pub async fn get_run_log_page(
    db: State<'_, Db>,
    run_id: String,
    before: Option<u64>,
    limit: Option<usize>,
) -> Result<RunLogPage, String> {
    const DEFAULT_LIMIT: usize = 80;
    const MAX_LIMIT: usize = 500;
    const MAX_BYTES: u64 = 4 * 1024 * 1024;

    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Blocking file reads: off the async workers (like `get_run_tool_records`).
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(path) = revision.path.as_ref().map(PathBuf::from) else {
            return Ok(RunLogPage {
                records: Vec::new(),
                cursor: 0,
                has_more: false,
                preamble: None,
                revision,
            });
        };

        let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let before = before.unwrap_or(revision.size);
        let (records, cursor) = read_records_backwards(&path, before, limit, MAX_BYTES)
            .map_err(|e| format!("read log: {}", e))?;
        let has_more = cursor > 0;
        let preamble = if has_more { read_preamble(&path) } else { None };

        Ok(RunLogPage {
            records,
            cursor,
            has_more,
            preamble,
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// One window of log records reading FORWARD from `after` (a cursor from an
/// earlier read), newest last. With `until`, only records ending by that byte
/// offset are read (a live viewer catching up to an `attach_run_log` point),
/// and `has_more` says whether any remain before it. Backs appending as the reader scrolls down past
/// the loaded window and the "jump to an old prompt" path, which loads a fresh
/// window starting at the prompt's byte offset instead of paging from the tail.
#[tauri::command]
pub async fn get_run_log_forward(
    db: State<'_, Db>,
    run_id: String,
    after: u64,
    until: Option<u64>,
    limit: Option<usize>,
) -> Result<RunLogPage, String> {
    const DEFAULT_LIMIT: usize = 120;
    const MAX_LIMIT: usize = 500;
    const MAX_BYTES: u64 = 4 * 1024 * 1024;

    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    // Blocking file reads: off the async workers (like `get_run_tool_records`).
    tokio::task::spawn_blocking(move || {
        let revision = build_revision(&row, &run_id);
        let Some(path) = revision.path.as_ref().map(PathBuf::from) else {
            return Ok(RunLogPage {
                records: Vec::new(),
                cursor: after,
                has_more: false,
                preamble: None,
                revision,
            });
        };

        let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        let (records, cursor) = read_records_forward(&path, after, until, limit, MAX_BYTES)
            .map_err(|e| format!("read log: {}", e))?;
        // `cursor` is the offset past the last record; anything beyond it is older
        // content still on disk. The preamble (model id) is only needed by a tail
        // window that can't see the top of the file — a forward window above it will
        // already carry `system.init`, and a mid-file jump is seeded by the caller.
        let has_more = cursor < until.map_or(revision.size, |u| u.min(revision.size));

        Ok(RunLogPage {
            records,
            cursor,
            has_more,
            preamble: None,
            revision,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Where a viewer of a run picks up its transcript (see `attach_run_log`).
#[derive(Debug, Serialize)]
pub struct RunAttach {
    /// False when the run isn't live (finished, or never started): read it from
    /// disk; no live event will follow.
    pub live: bool,
    /// Live only: every `run:events` / `run:output` of the run stamped `seq` or
    /// lower is covered by the log up to `end`; apply only what comes later.
    pub seq: Option<u64>,
    pub end: Option<u64>,
    /// Live only: the newest records of the run's own log before `end`.
    pub page: Option<RunLogPage>,
}

impl RunAttach {
    pub(super) fn not_live() -> Self {
        RunAttach {
            live: false,
            seq: None,
            end: None,
            page: None,
        }
    }
}

/// How long to wait on a drain's answer to a sync before checking the run is
/// still the same live turn.
pub(super) const ATTACH_SYNC_SLICE: std::time::Duration = std::time::Duration::from_secs(2);
/// Slices a live, unchanged turn may take to answer. The drain answers between
/// two lines, and handling one may wait on the DB (up to its 5s busy timeout).
pub(super) const ATTACH_SYNC_SLICES: u32 = 4;

/// Sync with a live run's drain (see `runs::RunCtl::Sync`). None only when the
/// run isn't live: not registered, or its drain is gone (control channel
/// closed). A drain that is live but slow to answer is an error — the caller
/// may try again — never "not live". So is a log that can't be written, once
/// a second sync failed too.
pub(super) async fn sync_live_run(
    registry: &RunRegistry,
    run_id: &str,
    slice: std::time::Duration,
) -> Result<Option<crate::runs::SyncPoint>, String> {
    let mut write_failed = false;
    let mut slices = 0;
    // Each ask follows a turn that ended or was replaced, or a failed write:
    // bounded so a run flapping between turns can't keep this going.
    for _ in 0..8 {
        // Looked up per ask: a resume that took over meanwhile has its own drain.
        let Some((generation, ctl)) = registry
            .lock()
            .await
            .get(run_id)
            .map(|h| (h.generation, h.ctl.clone()))
        else {
            return Ok(None);
        };
        let (reply, mut answer) = tokio::sync::oneshot::channel();
        if ctl.is_none_or(|ctl| ctl.send(crate::runs::RunCtl::Sync(reply)).is_err()) {
            return Ok(None);
        }
        loop {
            match tokio::time::timeout(slice, &mut answer).await {
                Ok(Ok(Ok(point))) => return Ok(Some(point)),
                Ok(Ok(Err(e))) if write_failed => return Err(e),
                Ok(Ok(Err(_))) => {
                    write_failed = true;
                    break;
                }
                // Dropped unanswered: that drain is gone. Look again.
                Ok(Err(_)) => break,
                Err(_) => {
                    let same =
                        registry.lock().await.get(run_id).map(|h| h.generation) == Some(generation);
                    if !same {
                        break;
                    }
                    slices += 1;
                    if slices >= ATTACH_SYNC_SLICES {
                        return Err("run is busy; try again".to_string());
                    }
                }
            }
        }
    }
    Err("run is busy; try again".to_string())
}

/// A tail page of a log file read before `end`.
pub(super) fn log_page_before(
    path: &Path,
    end: u64,
    limit: usize,
    revision: RunLogRevision,
) -> Result<RunLogPage, String> {
    const MAX_BYTES: u64 = 4 * 1024 * 1024;
    let (records, cursor) = read_records_backwards(path, end, limit, MAX_BYTES)
        .map_err(|e| format!("read log: {}", e))?;
    let has_more = cursor > 0;
    let preamble = if has_more { read_preamble(path) } else { None };
    Ok(RunLogPage {
        records,
        cursor,
        has_more,
        preamble,
        revision,
    })
}

/// Start following a run that is on screen: makes the drain emit what it holds
/// and persist its log, then returns the newest records of that log up to the
/// sync point. A viewer listens to the run's events first, then calls this,
/// shows the page and applies only the events stamped after `seq`.
///
/// Reads the run's own log (the one its drain writes), never the shared
/// transcript a finished run may fall back to: the offsets must be the drain's.
#[tauri::command]
pub async fn attach_run_log(
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    limit: Option<usize>,
) -> Result<RunAttach, String> {
    const DEFAULT_LIMIT: usize = 80;
    const MAX_LIMIT: usize = 500;
    let Some(point) = sync_live_run(registry.inner(), &run_id, ATTACH_SYNC_SLICE).await? else {
        return Ok(RunAttach::not_live());
    };
    let row = fetch_run_log_row(db.inner(), &run_id).await?;
    let limit = limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let page = tokio::task::spawn_blocking(move || {
        let mut revision = build_revision(&row, &run_id);
        if let Some((size, mtime)) = stat_file(&point.path) {
            revision.source = Some(LogSource::Conventional);
            revision.path = Some(point.path.to_string_lossy().into_owned());
            revision.size = size;
            revision.mtime_ns = mtime;
            revision.file_id = file_id(&point.path);
        }
        log_page_before(&point.path, point.end, limit, revision)
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(RunAttach {
        live: true,
        seq: Some(point.seq),
        end: Some(point.end),
        page: Some(page),
    })
}

/// Mask credentials an error message may carry (a failed clone or push echoes
/// its remote URL): the password of URL userinfo (and a token-looking user
/// alone, as in `https://<token>@host`), `x-access-token:` / `oauth2:` style
/// prefixes, secret query parameters, bearer tokens, and GitHub / GitLab /
/// Slack / Anthropic / AWS key strings. Plain usernames (`ssh://git@host`),
/// paths and ordinary words are left alone.
pub(super) fn scrub_credentials(text: &str) -> String {
    use regex::{Captures, Regex};
    use std::sync::LazyLock;
    static URL_USER_PASS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)([^/\s@:]+):[^/\s@]+@").expect("valid regex")
    });
    static URL_USER_ONLY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)([^/\s@:]+)@").expect("valid regex")
    });
    static PREFIXED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(x-access-token|oauth2|gitlab-ci-token|x-token-auth):[^@\s/]+@")
            .expect("valid regex")
    });
    static QUERY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)([?&](?:access_token|refresh_token|token|password|passwd|secret|api_key|apikey|key)=)[^&\s#]+")
            .expect("valid regex")
    });
    static BEARER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(bearer)\s+[A-Za-z0-9._~+/=-]{16,}").expect("valid regex")
    });
    static TOKEN_WORD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(token)\s+([A-Za-z0-9_.-]{20,})").expect("valid regex")
    });
    static KEYS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\b(?:gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|glpat-[A-Za-z0-9_-]{16,}",
            r"|xox[abposr]-[A-Za-z0-9-]{10,}|sk-ant-[A-Za-z0-9_-]{16,}|(?:AKIA|ASIA)[0-9A-Z]{16})\b",
        ))
        .expect("valid regex")
    });
    // The user part is a credential too when it looks like a token
    // (`https://<token>@host`, `https://<token>:x-oauth-basic@host`).
    let token_like = |user: &str| {
        user.len() >= 20
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    let out = URL_USER_PASS.replace_all(text, |c: &Captures| {
        let user = if token_like(&c[2]) { "***" } else { &c[2] };
        format!("{}{}:***@", &c[1], user)
    });
    let out = URL_USER_ONLY.replace_all(&out, |c: &Captures| {
        if token_like(&c[2]) {
            format!("{}***@", &c[1])
        } else {
            c[0].to_string()
        }
    });
    let out = PREFIXED.replace_all(&out, "${1}:***@");
    let out = QUERY.replace_all(&out, "${1}***");
    let out = BEARER.replace_all(&out, "${1} ***");
    // `token <word>` only when the word mixes letters and digits like a key
    // does (dots and dashes allowed: JWTs, prefixed keys).
    let out = TOKEN_WORD.replace_all(&out, |c: &Captures| {
        // Sentence punctuation after it is not part of it.
        let w = c[2].trim_end_matches(['.', '-']);
        if w.len() >= 20
            && w.bytes().any(|b| b.is_ascii_digit())
            && w.bytes().any(|b| b.is_ascii_alphabetic())
        {
            format!("{} ***{}", &c[1], &c[2][w.len()..])
        } else {
            c[0].to_string()
        }
    });
    KEYS.replace_all(&out, "***").into_owned()
}

/// A transcript line for something only the UI knew about (a failed
/// permission answer, a send that failed), as `(record, line)`: the record for
/// the log, and the line as shown live — one line, credentials masked, so both
/// read the same. `error` reads back as an error entry, like the drain's
/// `[stderr]` lines; other levels as a diagnostic `[log:<level>]`.
pub(super) fn local_log_record(level: &str, text: &str) -> Result<(String, String), String> {
    let line = scrub_credentials(&text.replace("\r\n", " ").replace(['\n', '\r'], " "));
    let record = match level {
        "error" => format!("[stderr] {}\n", line),
        "warn" | "info" | "debug" => format!("[log:{}] {}\n", level, line),
        _ => return Err(format!("unknown log level: {}", level)),
    };
    Ok((record, line))
}

/// Write `record` to `run_id`'s log (`log_path`): while the run is live, into
/// its drain's pending tail — then `on_live` runs with that tail still locked,
/// so a live emit is stamped on the same side of a drain sync as the line —
/// else onto the end of the file. Returns whether the run was live.
///
/// Under the handover gate: a turn registers (`register_spawned`) and ends
/// (unregister + the drain's last flush) under it, so the run can't go live or
/// finish while this decides, and a line for an idle run never lands under a
/// turn's flusher (whose base is read once it is registered).
pub(super) async fn append_log_record(
    registry: &RunRegistry,
    run_id: &str,
    log_path: &Path,
    record: &str,
    on_live: impl FnOnce(),
) -> Result<bool, String> {
    let _gate = crate::runs::handover_gate(run_id).await;
    let live = registry.lock().await.get(run_id).map(|h| h.log_buf.clone());
    if let Some(buf) = live {
        let mut buf = buf.lock().await;
        buf.push_str(record);
        on_live();
        return Ok(true);
    }
    let (path, record) = (log_path.to_path_buf(), record.to_string());
    tokio::task::spawn_blocking(move || append_record_to_file(&path, &record))
        .await
        .map_err(|e| e.to_string())??;
    Ok(false)
}

/// The run's own log (`.devdy/runs/<id>.log` in its project).
pub(super) fn conventional_log_path(row: &RunLogRow, run_id: &str) -> PathBuf {
    Path::new(&row.project_path)
        .join(".devdy")
        .join("runs")
        .join(format!("{}.log", run_id))
}

/// Append one record to a log file, on a line of its own.
pub(super) fn append_record_to_file(path: &Path, record: &str) -> Result<(), String> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    // A log cut mid-line (its writer was killed) must not swallow the record.
    let lead = if size > 0 && !crate::runs::sidecar::ends_with_newline(path) {
        "\n"
    } else {
        ""
    };
    f.write_all(format!("{lead}{record}").as_bytes())
        .map_err(|e| e.to_string())?;
    // A one-off record of a stopped run: no later flush would fsync it.
    let _ = f.sync_data();
    Ok(())
}

/// What `append_run_log_line` did with the line.
#[derive(Debug, Serialize)]
pub struct AppendedLine {
    /// The run is live: the line went out as a stamped `run:output` too, so
    /// its viewers show it from there. Otherwise nothing streams it: a viewer
    /// shows `line` itself.
    pub live: bool,
    /// The line as logged (one line, credentials masked).
    pub line: String,
}

/// Record in the run's log a line the UI produced on its own (a failed
/// permission answer, a send that failed), so a later reader — the transcript
/// reopened, a resume — has it too. `level` is `error`, `warn`, `info` or
/// `debug`.
#[tauri::command]
pub async fn append_run_log_line(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    run_id: String,
    level: String,
    text: String,
) -> Result<AppendedLine, String> {
    use tauri::Emitter;
    let (record, line) = local_log_record(&level, &text)?;
    let path = conventional_log_path(&fetch_run_log_row(db.inner(), &run_id).await?, &run_id);
    let live = append_log_record(registry.inner(), &run_id, &path, &record, || {
        let _ = app.emit(
            &format!("run:output:{}", run_id),
            serde_json::json!({
                "run_id": run_id, "line": line, "is_stderr": level == "error", "level": level,
                "seq": crate::runs::next_emit_seq(),
            }),
        );
    })
    .await?;
    Ok(AppendedLine { live, line })
}

#[cfg(test)]
mod log_page_tests {
    use super::*;
    use std::io::Write;

    fn temp_log(name: &str, content: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "devdy_logpage_{}_{}_{}.log",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut f = fs::File::create(&p).unwrap();
        f.write_all(content.as_bytes()).unwrap();
        p
    }

    /// Enough lines to force the backward walk across several 64KB chunks.
    fn numbered(n: usize, pad: usize) -> String {
        (0..n)
            .map(|i| format!("{}{}\n", i, "x".repeat(pad)))
            .collect()
    }

    /// A fresh start replaces the log (temp + rename): its identity changes;
    /// appending keeps it.
    #[cfg(unix)]
    #[test]
    fn a_replaced_log_has_a_new_identity() {
        let p = temp_log("ident", "a\n");
        let before = file_id(&p).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(b"b\n")
            .unwrap();
        assert_eq!(file_id(&p), Some(before));
        let tmp = p.with_extension("tmp");
        fs::write(&tmp, "fresh\n").unwrap();
        fs::rename(&tmp, &p).unwrap();
        assert_ne!(file_id(&p), Some(before));
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn a_forward_read_stops_at_until() {
        let p = temp_log("until", "a\nb\nc\nd\n");
        // Up to byte 4 ("a\nb\n"): c and d are not there yet.
        let (recs, cursor) = read_records_forward(&p, 0, Some(4), 10, 1 << 20).unwrap();
        assert_eq!((recs, cursor), (vec!["a".to_string(), "b".to_string()], 4));
        let (recs, cursor) = read_records_forward(&p, 4, Some(4), 10, 1 << 20).unwrap();
        assert_eq!((recs.len(), cursor), (0, 4));
        let (recs, cursor) = read_records_forward(&p, 2, Some(100), 1, 1 << 20).unwrap();
        assert_eq!((recs, cursor), (vec!["b".to_string()], 4));
        let (recs, _) = read_records_forward(&p, 4, None, 10, 1 << 20).unwrap();
        assert_eq!(recs, vec!["c".to_string(), "d".to_string()]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn reads_the_newest_records_in_order() {
        let p = temp_log("tail", "a\nb\nc\nd\ne\n");
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 2, 1 << 20).unwrap();
        assert_eq!(recs, vec!["d".to_string(), "e".to_string()]);
        // "d" starts after "a\nb\nc\n" = 6 bytes.
        assert_eq!(cursor, 6);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn paging_backwards_by_cursor_covers_every_record_exactly_once() {
        let p = temp_log("page", "a\nb\nc\nd\ne\n");
        let mut seen: Vec<String> = Vec::new();
        let mut before = u64::MAX;
        loop {
            let (recs, cursor) = read_records_backwards(&p, before, 2, 1 << 20).unwrap();
            if recs.is_empty() {
                break;
            }
            let mut next = recs;
            next.extend(seen);
            seen = next;
            if cursor == 0 {
                break;
            }
            before = cursor;
        }
        assert_eq!(seen, vec!["a", "b", "c", "d", "e"]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn never_returns_a_partial_record() {
        // 5000 lines of ~200 bytes forces many chunk reads; every returned record
        // must still be whole.
        let content = numbered(5000, 200);
        let p = temp_log("partial", &content);
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 80, 1 << 20).unwrap();
        assert_eq!(recs.len(), 80);
        assert_eq!(recs[79], format!("4999{}", "x".repeat(200)));
        assert_eq!(recs[0], format!("4920{}", "x".repeat(200)));
        // The cursor must land exactly on a record boundary.
        assert_eq!(content.as_bytes()[cursor as usize - 1], b'\n');
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn stops_at_start_of_file_without_dropping_the_first_record() {
        let p = temp_log("head", "first\nsecond\n");
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 80, 1 << 20).unwrap();
        assert_eq!(recs, vec!["first".to_string(), "second".to_string()]);
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn returns_a_newest_record_larger_than_the_byte_cap() {
        // A pasted image arrives as one huge base64 record. When it IS the newest
        // record the cap must not stop the walk early, or the caller would get an
        // empty page and paging could never advance past it.
        let big = "z".repeat(300_000);
        let p = temp_log("big_tail", &format!("small\n{}\n", big));
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 2, 64 * 1024).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0], "small");
        assert_eq!(recs[1].len(), big.len());
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn byte_cap_stops_early_rather_than_truncating_a_record() {
        // With a whole record already in hand the cap wins, so the oversized
        // record is left for the next page instead of being cut in half.
        let big = "z".repeat(300_000);
        let p = temp_log("big_mid", &format!("small\n{}\ntail\n", big));
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 2, 64 * 1024).unwrap();
        assert_eq!(recs, vec!["tail".to_string()]);
        assert!(cursor > 0);

        // …and the next page picks the big record up whole.
        let (older, _) = read_records_backwards(&p, cursor, 2, 64 * 1024).unwrap();
        assert_eq!(older.last().unwrap().len(), big.len());
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn a_single_huge_record_is_read_whole() {
        // ~10MB on one line (a pasted image): many 64KB chunks, one record.
        let big = "b".repeat(10 * 1024 * 1024 + 123);
        let p = temp_log("huge_one", &format!("{}\n", big));
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 80, 1 << 20).unwrap();
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].len(), big.len());
        assert_eq!(cursor, 0);

        // Same record between neighbours: under a 1MB cap it is a page of its
        // own; under a larger one it comes with its newer neighbour.
        let p2 = temp_log("huge_mid", &format!("head\n{}\ntail\n", big));
        let (recs, cursor) = read_records_backwards(&p2, u64::MAX, 2, 1 << 20).unwrap();
        assert_eq!(recs, vec!["tail".to_string()]);
        let (recs, cursor_big) = read_records_backwards(&p2, cursor, 2, 1 << 20).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0], "head");
        assert_eq!(recs[1].len(), big.len());
        assert_eq!(cursor_big, 0);
        let (recs, cursor) = read_records_backwards(&p2, u64::MAX, 2, 1 << 25).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].len(), big.len());
        assert_eq!(recs[1], "tail");
        assert_eq!(cursor, 5);
        let (older, cursor) = read_records_backwards(&p2, cursor, 80, 1 << 20).unwrap();
        assert_eq!(older, vec!["head".to_string()]);
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
        let _ = fs::remove_file(&p2);
    }

    #[test]
    fn crlf_records_lose_their_carriage_return() {
        let p = temp_log("crlf", "a\r\nb\r\nc\r\n");
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 2, 1 << 20).unwrap();
        assert_eq!(recs, vec!["b".to_string(), "c".to_string()]);
        assert_eq!(cursor, 3);
        let (older, cursor) = read_records_backwards(&p, cursor, 2, 1 << 20).unwrap();
        assert_eq!(older, vec!["a".to_string()]);
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn newline_on_a_chunk_boundary_and_blank_lines() {
        // The newest record ends exactly where a 64KB chunk starts reading from.
        let first = "f".repeat(64 * 1024 - 1);
        let content = format!("{}\n\n{}\n", "o".repeat(1000), first);
        let p = temp_log("boundary", &content);
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 1, 1 << 20).unwrap();
        assert_eq!(recs, vec![first.clone()]);
        assert_eq!(cursor, 1002);
        // Blank lines are not records.
        let (older, cursor) = read_records_backwards(&p, cursor, 80, 1 << 20).unwrap();
        assert_eq!(older, vec!["o".repeat(1000)]);
        assert_eq!(cursor, 0);
        // `before` mid-file: the record ending at the cut is the newest one.
        let (mid, _) = read_records_backwards(&p, 1001, 80, 1 << 20).unwrap();
        assert_eq!(mid, vec!["o".repeat(1000)]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn handles_a_file_with_no_trailing_newline() {
        let p = temp_log("nonl", "a\nb\nlast-unterminated");
        let (recs, _) = read_records_backwards(&p, u64::MAX, 2, 1 << 20).unwrap();
        assert_eq!(recs, vec!["b".to_string(), "last-unterminated".to_string()]);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn empty_file_yields_nothing() {
        let p = temp_log("empty", "");
        let (recs, cursor) = read_records_backwards(&p, u64::MAX, 80, 1 << 20).unwrap();
        assert!(recs.is_empty());
        assert_eq!(cursor, 0);
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn preamble_finds_the_system_line_past_leading_noise() {
        let p = temp_log(
            "pre",
            "[stderr] starting\n[log:info] warming up\n{\"type\":\"system\",\"model\":\"claude-x\"}\n{\"type\":\"assistant\"}\n",
        );
        let pre = read_preamble(&p).unwrap();
        assert!(pre.contains("\"type\":\"system\""));
        let _ = fs::remove_file(&p);
    }

    #[test]
    fn preamble_falls_back_to_the_first_json_record() {
        let p = temp_log("pre2", "[stderr] noise\n{\"type\":\"assistant\"}\n");
        assert_eq!(read_preamble(&p).unwrap(), "{\"type\":\"assistant\"}");
        let _ = fs::remove_file(&p);
    }
}

#[cfg(test)]
mod attach_tests {
    use super::*;
    use std::time::Duration;

    fn handles(ctl: Option<crate::runs::RunCtlTx>, log_buf: Arc<TokioMutex<String>>) -> RunHandles {
        RunHandles {
            generation: crate::runs::next_generation(),
            proc: None,
            pgid: None,
            child: Command::new("true").kill_on_drop(true).spawn().unwrap(),
            stdin: None,
            session_id: Arc::new(TokioMutex::new(None)),
            log_buf,
            broker_run: None,
            ssh_access: None,
            ctl,
        }
    }

    fn point(seq: u64) -> crate::runs::SyncPoint {
        crate::runs::SyncPoint {
            seq,
            end: 10,
            path: PathBuf::from("/x.log"),
        }
    }

    fn buf() -> Arc<TokioMutex<String>> {
        Arc::new(TokioMutex::new(String::new()))
    }

    #[tokio::test]
    async fn attach_to_a_run_that_is_not_live_reads_from_disk() {
        let registry = crate::runs::new_registry();
        let quick = Duration::from_millis(50);
        assert_eq!(sync_live_run(&registry, "nope", quick).await, Ok(None));

        // Its drain is gone (its control channel is closed).
        let (tx, rx) = crate::runs::control_channel();
        drop(rx);
        registry
            .lock()
            .await
            .insert("gone".into(), handles(Some(tx), buf()));
        assert_eq!(sync_live_run(&registry, "gone", quick).await, Ok(None));
        registry
            .lock()
            .await
            .insert("no-drain".into(), handles(None, buf()));
        assert_eq!(sync_live_run(&registry, "no-drain", quick).await, Ok(None));
    }

    /// A drain that is busy (e.g. on a DB write) is still live: it is waited
    /// for, and one that never answers is an error to retry — never "not live".
    #[tokio::test]
    async fn a_slow_drain_of_a_registered_run_is_waited_for_not_taken_as_finished() {
        let registry = crate::runs::new_registry();
        let slice = Duration::from_millis(40);
        let (tx, mut rx) = crate::runs::control_channel();
        registry
            .lock()
            .await
            .insert("slow".into(), handles(Some(tx), buf()));
        let drain = tokio::spawn(async move {
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else {
                panic!()
            };
            tokio::time::sleep(slice * 3).await;
            reply.send(Ok(point(3))).unwrap();
            rx
        });
        assert_eq!(
            sync_live_run(&registry, "slow", slice).await,
            Ok(Some(point(3)))
        );
        let mut rx = drain.await.unwrap();
        assert!(rx.try_recv().is_err(), "asked once, not again per slice");

        // Never answers: a retryable error once the slices run out.
        let started = std::time::Instant::now();
        assert!(sync_live_run(&registry, "slow", slice).await.is_err());
        assert!(started.elapsed() >= slice * ATTACH_SYNC_SLICES);
        // …unless the turn ends meanwhile: then it is not live.
        let reg2 = registry.clone();
        tokio::spawn(async move {
            tokio::time::sleep(slice * 2).await;
            reg2.lock().await.remove("slow");
        });
        assert_eq!(sync_live_run(&registry, "slow", slice).await, Ok(None));
        drop(rx);
    }

    #[tokio::test]
    async fn attach_gets_the_drains_sync_point_and_retries_a_failed_write_once() {
        let registry = crate::runs::new_registry();
        let (tx, mut rx) = crate::runs::control_channel();
        registry
            .lock()
            .await
            .insert("r".into(), handles(Some(tx), buf()));
        let drain = tokio::spawn(async move {
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else {
                panic!()
            };
            reply.send(Err("log not fully written".into())).unwrap();
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else {
                panic!()
            };
            reply.send(Ok(point(7))).unwrap();
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else {
                panic!()
            };
            reply.send(Err("log not fully written".into())).unwrap();
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else {
                panic!()
            };
            reply.send(Err("log not fully written".into())).unwrap();
        });
        let t = Duration::from_secs(2);
        assert_eq!(sync_live_run(&registry, "r", t).await, Ok(Some(point(7))));
        assert!(sync_live_run(&registry, "r", t).await.is_err());
        drain.await.unwrap();
    }

    /// A warm process's handles carry their control channel into the next
    /// turn: a sync then still reaches the drain that kept it.
    #[tokio::test]
    async fn the_control_channel_follows_the_handles_into_a_warm_turn() {
        let registry = crate::runs::new_registry();
        let (tx, mut rx) = crate::runs::control_channel();
        let first = handles(Some(tx), buf());
        let g1 = first.generation;
        registry.lock().await.insert("w".into(), first);
        let (_, kept) = crate::runs::take_turn(&mut *registry.lock().await, "w", g1);
        let mut kept = kept.expect("kept warm");
        assert_eq!(
            sync_live_run(&registry, "w", Duration::from_millis(20)).await,
            Ok(None),
            "parked"
        );
        kept.generation = crate::runs::next_generation();
        registry.lock().await.insert("w".into(), kept);
        let drain = tokio::spawn(async move {
            let Some(crate::runs::RunCtl::Sync(reply)) = rx.recv().await else {
                panic!()
            };
            reply.send(Ok(point(9))).unwrap();
        });
        assert_eq!(
            sync_live_run(&registry, "w", Duration::from_secs(2)).await,
            Ok(Some(point(9)))
        );
        drain.await.unwrap();
    }

    #[test]
    fn local_lines_are_single_records_the_log_parser_reads_back() {
        let (record, line) = local_log_record("error", "⚠ failed:\nno pipe").unwrap();
        assert_eq!(record, "[stderr] ⚠ failed: no pipe\n");
        assert_eq!(line, "⚠ failed: no pipe");
        assert_eq!(
            local_log_record("warn", "a\r\nb").unwrap().0,
            "[log:warn] a b\n"
        );
        assert!(local_log_record("bogus", "x").is_err());
    }

    #[test]
    fn credentials_never_reach_the_log() {
        let cases = [
            (
                "Error: fatal: could not read from https://alice:s3cr3t@github.com/o/r.git",
                "Error: fatal: could not read from https://alice:***@github.com/o/r.git",
            ),
            (
                "push to https://x-access-token:ghs_abcdefghijklmnopqrstuvwxyz0123@github.com/o/r failed",
                "push to https://x-access-token:***@github.com/o/r failed",
            ),
            ("clone https://ghp0123456789abcdefABCDEF@github.com/o/r", "clone https://***@github.com/o/r"),
            ("remote x-access-token:abcdef0123456789@github.com", "remote x-access-token:***@github.com"),
            ("oauth2:glpat-AbCdEf0123456789xyz@gitlab.com", "oauth2:***@gitlab.com"),
            ("token ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 rejected", "token *** rejected"),
            ("auth token a1B2c3D4e5F6g7H8i9J0k1L2 rejected", "auth token *** rejected"),
            (
                "clone https://0123456789abcdef0123456789abcdef01234567:x-oauth-basic@github.com/o/r failed",
                "clone https://***:***@github.com/o/r failed",
            ),
            ("bad token eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl", "bad token ***"),
            ("token sk-proj-AbCd1234efGh5678ijKl. Retry", "token ***. Retry"),
            ("bad PAT github_pat_11ABCDEFG0123456789_abcdefghij", "bad PAT ***"),
            ("glpat-AbCdEf0123456789xyz expired", "*** expired"),
            ("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.e30.abc", "Authorization: Bearer ***"),
            ("slack xoxb-1234567890-abcdefghij failed", "slack *** failed"),
            ("key sk-ant-api03-AbCdEfGhIjKlMnOp_qr rejected", "key *** rejected"),
            ("aws AKIAIOSFODNN7EXAMPLE denied", "aws *** denied"),
            (
                "GET https://api.x.io/v1?access_token=abc123&page=2&password=hunter2",
                "GET https://api.x.io/v1?access_token=***&page=2&password=***",
            ),
            ("callback ?token=deadbeef#x", "callback ?token=***#x"),
        ];
        for (raw, want) in cases {
            assert_eq!(local_log_record("error", raw).unwrap().1, want, "{raw}");
        }
        // Nothing to mask: unchanged.
        for plain in [
            "Error: Run is already active (see https://example.com/docs)",
            "ssh://git@github.com/o/r.git: Permission denied (publickey)",
            "git@github.com:o/r.git rejected",
            "unexpected token /usr/local/lib/node_modules/some-package-name in JSON",
            "invalid token some-hyphenated-identifier-here",
            "the token counting_function_is_broken failed",
            "Bearer realm=api",
        ] {
            assert_eq!(local_log_record("error", plain).unwrap().1, plain);
        }
    }

    fn temp_log() -> PathBuf {
        std::env::temp_dir()
            .join(format!("devdy-append-{}", Uuid::new_v4().simple()))
            .join(".devdy/runs/r.log")
    }

    /// A live run's line joins the pending tail between the drain's own lines,
    /// so it is persisted in the order it happened; its emit happens with the
    /// tail still locked.
    #[tokio::test]
    async fn a_local_line_of_a_live_run_is_logged_in_order_with_the_drain() {
        let log = temp_log();
        let registry = crate::runs::new_registry();
        let tail = buf();
        registry
            .lock()
            .await
            .insert("r".into(), handles(None, tail.clone()));
        tail.lock().await.push_str("{\"type\":\"assistant\"}\n");
        let (record, _) = local_log_record("error", "⚠ Couldn't send").unwrap();
        let mut emitted = false;
        let live = append_log_record(&registry, "r", &log, &record, || {
            assert!(tail.try_lock().is_err(), "emitted under the tail's lock");
            emitted = true;
        })
        .await
        .unwrap();
        assert!(live && emitted);
        tail.lock().await.push_str("{\"type\":\"result\"}\n");
        assert_eq!(
            *tail.lock().await,
            "{\"type\":\"assistant\"}\n[stderr] ⚠ Couldn't send\n{\"type\":\"result\"}\n"
        );
        // Not written around the drain: the file is the drain's to write.
        assert!(!log.exists());
    }

    /// A run that isn't live gets the line at the end of its own log file,
    /// on a line of its own, without an emit.
    #[tokio::test]
    async fn a_local_line_of_an_idle_run_goes_to_the_end_of_its_log() {
        let log = temp_log();
        let registry = crate::runs::new_registry();
        let live = append_log_record(&registry, "r", &log, "[stderr] first\n", || {
            panic!("no emit")
        })
        .await;
        assert_eq!(live, Ok(false));
        assert_eq!(fs::read_to_string(&log).unwrap(), "[stderr] first\n");
        fs::write(&log, "{\"type\":\"user\"}\n{\"type\":\"assi").unwrap();
        append_log_record(&registry, "r", &log, "[stderr] second\n", || {})
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(&log).unwrap(),
            "{\"type\":\"user\"}\n{\"type\":\"assi\n[stderr] second\n"
        );
        let _ = fs::remove_dir_all(log.parent().unwrap().parent().unwrap().parent().unwrap());
    }

    /// Idle appends racing a launch never make it fail, and each line lands
    /// once: on the file before the turn registers, in its tail after.
    #[tokio::test]
    async fn an_idle_append_never_fails_a_launch_racing_it() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for _ in 0..20 {
            let log = temp_log();
            let registry = crate::runs::new_registry();
            let tail = buf();
            let appends: Vec<_> = (0..4)
                .map(|i| {
                    let (registry, log) = (registry.clone(), log.clone());
                    tokio::spawn(async move {
                        append_log_record(&registry, "r", &log, &format!("[stderr] {i}\n"), || {})
                            .await
                            .unwrap()
                    })
                })
                .collect();
            let claim = crate::runs::claim_run(&registry, "r")
                .await
                .expect("the launch gets its claim");
            let registered = register_spawned(
                &db,
                &registry,
                claim,
                "r",
                handles(None, tail.clone()),
                async { Ok(()) },
            )
            .await
            .expect("the launch succeeds");
            assert!(registered);
            for a in appends {
                a.await.unwrap();
            }
            let on_disk = fs::read_to_string(&log).unwrap_or_default();
            let mut lines: Vec<String> = on_disk
                .lines()
                .chain(tail.lock().await.lines())
                .map(str::to_string)
                .collect();
            lines.sort();
            assert_eq!(
                lines,
                ["[stderr] 0", "[stderr] 1", "[stderr] 2", "[stderr] 3"]
            );
            let _ = fs::remove_dir_all(log.parent().unwrap().parent().unwrap().parent().unwrap());
        }
    }
}
