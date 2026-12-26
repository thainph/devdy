//! Remote Control: every user prompt of a run (`run_prompt_index`).
//!
//! The desktop's Messages panel lists the WHOLE session's prompts, scanned from
//! the run log (`get_run_user_records` + the stream parser), not only those of
//! the loaded window. This serves the same list to a Controller: each prompt's
//! byte offset in the log (a record boundary, usable as a history `from`
//! cursor), its text cut to a label, its timestamp and how many images went
//! with it. Which records count follows the desktop's parser
//! (`applyStreamEvent` in `src/lib/streamEvents.ts`): tool results, compaction
//! summaries, injected (`isSynthetic` / `isMeta` / `[session] `) messages,
//! local slash-command wrappers and IDE-context-only messages are not prompts.
//!
//! The scan streams the log off the async workers and is cached per log
//! (`log_id` + how far it read), so a growing log is only read from where the
//! last scan stopped. Read-only, and gated like `request_history` (gate 0's run
//! scope). Advertised as
//! [`FEATURE_PROMPT_INDEX`](crate::remote::protocol::FEATURE_PROMPT_INDEX).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use crate::remote::command::RejectReason;
use crate::remote::handler::{
    accept, command_ack, reject, resolve_run_log, send_payload, HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, PromptIndexEntry, StreamPayload, PROMPT_INDEX_TEXT_MAX};

/// Most prompts one index carries (the newest win, flagged `truncated`).
pub const MAX_PROMPTS: usize = 5000;
/// Runs whose scan is kept.
const CACHE_CAP: usize = 16;

/// The fixed prelude Claude prepends to a post-compaction summary.
const COMPACT_PRELUDE: &str = "This session is being continued from a previous conversation";
const SESSION_NUDGE_PREFIX: &str = "[session] ";

/// One prompt found in a record.
#[derive(Debug, PartialEq)]
struct Prompt {
    text: String,
    images: u32,
}

/// `text` without the first `<open>…</close>` span (the parser's
/// non-global `replace`).
fn strip_first(text: &str, open: &str, close: &str) -> String {
    let Some(a) = text.find(open) else {
        return text.to_string();
    };
    let Some(rel) = text[a + open.len()..].find(close) else {
        return text.to_string();
    };
    let b = a + open.len() + rel + close.len();
    format!("{}{}", &text[..a], &text[b..])
}

/// A local slash command's wrapper (`handleCommandMessage`): `None` when the
/// text has none of its tags, else what is left once they are lifted out.
fn command_rest(text: &str) -> Option<String> {
    if !text.contains("<command-name>")
        && !text.contains("<local-command-stdout>")
        && !text.contains("<local-command-caveat>")
    {
        return None;
    }
    let mut t = strip_first(text, "<local-command-caveat>", "</local-command-caveat>");
    t = strip_first(&t, "<command-name>", "</command-name>");
    t = strip_first(&t, "<command-message>", "</command-message>");
    t = strip_first(&t, "<command-args>", "</command-args>");
    t = strip_first(&t, "<local-command-stdout>", "</local-command-stdout>");
    Some(t.trim().to_string())
}

/// The text without its `<ide_xxx>…</ide_xxx>` blocks (`parseIdeContext`).
fn strip_ide(text: &str) -> String {
    if !text.contains("<ide_") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("<ide_") {
        let after = &rest[i + 1..];
        let name_len = after
            .bytes()
            .take_while(|b| b.is_ascii_lowercase() || *b == b'_')
            .count();
        let tag = &after[..name_len];
        let closed = after[name_len..].starts_with('>') && name_len > "ide_".len();
        let close = format!("</{tag}>");
        let body_from = i + 1 + name_len + 1;
        match (closed, rest.get(body_from..).and_then(|b| b.find(&close))) {
            (true, Some(rel)) => {
                out.push_str(&rest[..i]);
                rest = &rest[body_from + rel + close.len()..];
            }
            _ => {
                out.push_str(&rest[..i + 1]);
                rest = &rest[i + 1..];
            }
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// The CLI's "background task finished" wake-up (`isTaskNotification`): by its
/// `origin`, else (logs mirrored without it) by its text.
pub(crate) fn is_task_notification(origin_kind: Option<&str>, text: &str) -> bool {
    const CLOSE: &str = "</task-notification>";
    if let Some(kind) = origin_kind {
        return kind == "task-notification";
    }
    text.strip_prefix("<task-notification>")
        .is_some_and(|r| r.trim_start().starts_with("<task-id>"))
        && (text.ends_with(CLOSE) || !text.contains(CLOSE))
}

/// A message the harness injected rather than the user typed
/// (`classifyInjected`).
fn injected(v: &Value, text: &str) -> bool {
    if text.starts_with(SESSION_NUDGE_PREFIX) {
        return true;
    }
    if is_task_notification(v.pointer("/origin/kind").and_then(Value::as_str), text) {
        return true;
    }
    let flag = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
    if !flag("isSynthetic") && !flag("isMeta") {
        return false;
    }
    !(text.contains("<command-name>") || text.contains("<local-command-"))
}

/// An image block the parser turns into an attachment (`parseImageBlock`).
fn is_image(b: &Value) -> bool {
    if let Some(src) = b.get("source").filter(|s| s.is_object()) {
        if src.get("data").is_some_and(Value::is_string)
            && src.get("media_type").is_some_and(Value::is_string)
        {
            return true;
        }
    }
    b.get("image_url")
        .and_then(Value::as_str)
        .is_some_and(|u| u.starts_with("data:") && u.contains(";base64,"))
}

/// `blockText` far enough to test the compaction prelude.
fn block_text_head(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|b| match b.get("text") {
                Some(t) => t.as_str().unwrap_or("").to_string(),
                None => "{".to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The prompt a `type: "user"` record shows as a user bubble, if any.
fn prompt_of(v: &Value) -> Option<Prompt> {
    if v.get("type").and_then(Value::as_str) != Some("user") {
        return None;
    }
    let content = v
        .get("message")
        .and_then(|m| m.get("content"))
        .unwrap_or(&Value::Null);
    if v.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
        || block_text_head(content)
            .trim_start()
            .starts_with(COMPACT_PRELUDE)
    {
        return None;
    }
    let (mut text, images) = match content {
        Value::String(s) => (s.trim().to_string(), 0u32),
        Value::Array(blocks) => {
            let mut text = String::new();
            let mut images = 0u32;
            for b in blocks {
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let t = b.get("text").and_then(Value::as_str).unwrap_or("").trim();
                        if !t.is_empty() {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str(t);
                        }
                    }
                    Some("image") if is_image(b) => images += 1,
                    // tool_result: the SDK's echo of a tool's output.
                    _ => {}
                }
            }
            (text, images)
        }
        _ => return None,
    };
    if !text.is_empty() {
        if injected(v, &text) {
            return None;
        }
        if let Some(rest) = command_rest(&text) {
            text = rest;
        }
    }
    let text = strip_ide(&text);
    if text.is_empty() && images == 0 {
        return None;
    }
    Some(Prompt { text, images })
}

/// The jump-list text: whitespace collapsed, cut to [`PROMPT_INDEX_TEXT_MAX`]
/// characters (the Controller adds the `…`).
fn label(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(PROMPT_INDEX_TEXT_MAX)
        .collect()
}

/// The record's `timestamp` as epoch ms (`recordTs`).
fn record_ts(v: &Value) -> Option<i64> {
    match v.get("timestamp")? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64),
        Value::String(s) => chrono::DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.timestamp_millis()),
        _ => None,
    }
}

/// The prompts of `[from, to)` (both record boundaries), streamed.
fn scan_range(path: &Path, from: u64, to: u64) -> std::io::Result<Vec<PromptIndexEntry>> {
    use std::io::{BufRead, Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut reader = std::io::BufReader::with_capacity(256 * 1024, f).take(to.saturating_sub(from));
    let mut out = Vec::new();
    let mut raw: Vec<u8> = Vec::new();
    let mut offset = from;
    loop {
        raw.clear();
        let n = reader.read_until(b'\n', &mut raw)?;
        if n == 0 {
            break;
        }
        let start = offset;
        offset += n as u64;
        // Cheap reject before paying for a JSON parse.
        if !raw.windows(6).any(|w| w == b"\"user\"") {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        if let Some(p) = prompt_of(&v) {
            out.push(PromptIndexEntry {
                offset: start,
                text: label(&p.text),
                ts: record_ts(&v),
                images: p.images,
            });
        }
    }
    Ok(out)
}

/// A scan, valid for the log `log_id` up to `scanned`.
struct Scan {
    log_id: String,
    scanned: u64,
    prompts: Arc<Vec<PromptIndexEntry>>,
}

static CACHE: std::sync::Mutex<Vec<(PathBuf, Scan)>> = std::sync::Mutex::new(Vec::new());

/// What one index answers.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct PromptIndex {
    pub prompts: Vec<PromptIndexEntry>,
    pub log_id: String,
    pub end: u64,
    pub truncated: bool,
}

/// Every prompt of the log at `path` (its complete records). A cached scan of
/// the same log is extended from where it stopped; a replaced log is scanned
/// again from the top. A missing log has no prompts.
pub(crate) fn build_index(path: &Path) -> std::io::Result<PromptIndex> {
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PromptIndex::default()),
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    let eof = crate::remote::forwarder::complete_len(&mut f, len)?;
    let log_id = crate::remote::forwarder::history_log_id(&mut f, eof)?;
    drop(f);

    let cached = {
        let cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .iter()
            .find(|(p, s)| p == path && s.log_id == log_id && s.scanned <= eof)
            .map(|(_, s)| (s.scanned, s.prompts.clone()))
    };
    let prompts: Arc<Vec<PromptIndexEntry>> = match cached {
        Some((scanned, prompts)) if scanned == eof => prompts,
        Some((scanned, prompts)) => {
            let mut all = (*prompts).clone();
            all.extend(scan_range(path, scanned, eof)?);
            Arc::new(all)
        }
        None => Arc::new(scan_range(path, 0, eof)?),
    };
    {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|(p, _)| p != path);
        cache.push((
            path.to_path_buf(),
            Scan {
                log_id: log_id.clone(),
                scanned: eof,
                prompts: prompts.clone(),
            },
        ));
        if cache.len() > CACHE_CAP {
            let extra = cache.len() - CACHE_CAP;
            cache.drain(..extra);
        }
    }
    let skip = prompts.len().saturating_sub(MAX_PROMPTS);
    Ok(PromptIndex {
        prompts: prompts[skip..].to_vec(),
        log_id,
        end: eof,
        truncated: skip > 0,
    })
}

pub async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "run_prompt_index";
    let Some(run_id) = cmd.run_id.as_deref().filter(|r| !r.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    // Gate 0 already holds a single-run Controller to its run; checked again
    // here so this read never depends on the dispatcher's order.
    if !ctx.may_touch(run_id).await {
        reject(ctx, action, Some(run_id), RejectReason::NotFound).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
        return;
    }
    let Some(path) = resolve_run_log(&ctx.db, run_id).await else {
        reject(ctx, action, Some(run_id), RejectReason::NotFound).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
        return;
    };
    let built = tokio::task::spawn_blocking(move || build_index(&path)).await;
    let Ok(Ok(index)) = built else {
        // The detail (paths, IO errors) stays on the Host.
        tracing::debug!(event = "remote_prompt_index_failed");
        reject(ctx, action, Some(run_id), RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some("failed")).await;
        return;
    };
    let count = index.prompts.len();
    send_payload(
        ctx,
        StreamPayload::PromptIndex {
            run_id: run_id.to_string(),
            prompts: index.prompts,
            log_id: index.log_id,
            end: index.end,
            truncated: index.truncated,
        },
    )
    .await;
    accept(ctx, action, Some(run_id), Some(&format!("prompts={count}"))).await;
    command_ack(ctx, cmd, true, None).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn p(v: Value) -> Option<Prompt> {
        prompt_of(&v)
    }
    fn text(t: &str) -> Option<String> {
        p(json!({"type":"user","message":{"role":"user","content":t}})).map(|x| x.text)
    }

    #[test]
    fn typed_prompts_count_and_tool_results_do_not() {
        assert_eq!(text("  Fix the bug  "), Some("Fix the bug".into()));
        assert_eq!(text("   "), None);
        let tool = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]}});
        assert_eq!(p(tool), None);
        let mixed = json!({"type":"user","message":{"content":[
            {"type":"text","text":"first"},{"type":"tool_result","tool_use_id":"t","content":"x"},{"type":"text","text":" second "}]}});
        assert_eq!(
            p(mixed),
            Some(Prompt {
                text: "first\nsecond".into(),
                images: 0
            })
        );
        // Not a user record at all.
        assert_eq!(
            p(json!({"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}})),
            None
        );
    }

    #[test]
    fn images_count_and_an_images_only_prompt_is_kept() {
        let img = json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAAA"}});
        let only = json!({"type":"user","message":{"content":[img.clone(), img.clone()]}});
        assert_eq!(
            p(only),
            Some(Prompt {
                text: String::new(),
                images: 2
            })
        );
        let with =
            json!({"type":"user","message":{"content":[{"type":"text","text":"look"}, img]}});
        assert_eq!(
            p(with),
            Some(Prompt {
                text: "look".into(),
                images: 1
            })
        );
        // A malformed image block is no attachment.
        let bad = json!({"type":"user","message":{"content":[{"type":"image","source":{}}]}});
        assert_eq!(p(bad), None);
    }

    #[test]
    fn injected_compaction_and_command_messages_are_not_prompts() {
        assert_eq!(
            p(json!({"type":"user","isCompactSummary":true,"message":{"content":"Summary"}})),
            None
        );
        assert_eq!(
            text("This session is being continued from a previous conversation that ran out"),
            None
        );
        assert_eq!(
            p(
                json!({"type":"user","isMeta":true,"message":{"content":"Base directory for this skill: /x"}})
            ),
            None
        );
        assert_eq!(
            p(
                json!({"type":"user","isSynthetic":true,"message":{"content":[{"type":"text","text":"loaded"}]}})
            ),
            None
        );
        assert_eq!(text("[session] worker finished"), None);
        let note = "<task-notification>\n<task-id>b1</task-id>\n<summary>Done</summary>\n</task-notification>";
        assert_eq!(text(note), None);
        assert_eq!(
            p(
                json!({"type":"user","origin":{"kind":"task-notification"},"message":{"content":"any"}})
            ),
            None
        );
        // Quoted by the user, or typed by them as far as the CLI knows.
        assert!(text(&format!("why this?\n{note}")).is_some());
        assert!(text(&format!("{note}\nwhy this?")).is_some());
        assert!(
            p(json!({"type":"user","origin":{"kind":"human"},"message":{"content":note}}))
                .is_some()
        );
        assert_eq!(text("<command-name>/compact</command-name><command-message>compact</command-message><command-args></command-args>"), None);
        assert_eq!(
            text("<local-command-stdout>done</local-command-stdout>"),
            None
        );
        assert_eq!(
            text("<local-command-caveat>Caveat: ignore</local-command-caveat>"),
            None
        );
        // A meta message that is a command wrapper is handled as a command.
        assert_eq!(
            p(json!({"type":"user","isMeta":true,"message":{"content":"<command-name>/review</command-name> and more"}})).map(|x| x.text),
            Some("and more".into())
        );
    }

    #[test]
    fn ide_context_is_lifted_out() {
        assert_eq!(
            text("<ide_opened_file>The user opened the file a.ts in the IDE.</ide_opened_file>"),
            None
        );
        assert_eq!(
            text("<ide_selection>lines 1 to 2 from a.ts: x</ide_selection>\nExplain this"),
            Some("Explain this".into())
        );
        // An unclosed tag stays text.
        assert_eq!(
            text("see <ide_foo> here"),
            Some("see <ide_foo> here".into())
        );
    }

    #[test]
    fn labels_collapse_whitespace_and_cap() {
        assert_eq!(label("a\n\n  b\tc"), "a b c");
        let long = "é".repeat(400);
        assert_eq!(label(&long).chars().count(), PROMPT_INDEX_TEXT_MAX);
    }

    #[test]
    fn timestamps_parse() {
        assert_eq!(
            record_ts(&json!({"timestamp":"2026-06-01T10:00:00.000Z"})),
            Some(1_780_308_000_000)
        );
        assert_eq!(record_ts(&json!({"timestamp": 42})), Some(42));
        assert_eq!(record_ts(&json!({})), None);
    }

    fn temp_log(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "devdy-prompt-index-{tag}-{}.log",
            uuid::Uuid::new_v4().simple()
        ))
    }

    fn line(v: Value) -> String {
        format!("{v}\n")
    }

    #[test]
    fn the_index_names_each_prompt_by_its_record_offset_and_extends_incrementally() {
        let path = temp_log("grow");
        let recs = [
            line(json!({"type":"system","subtype":"init","model":"m"})),
            line(
                json!({"type":"user","message":{"content":"one"},"timestamp":"2026-06-01T10:00:00Z"}),
            ),
            line(
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{}}]}}),
            ),
            line(
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"\"user\""}]}}),
            ),
            line(
                json!({"type":"user","message":{"content":[{"type":"image","source":{"media_type":"image/png","data":"AA"}}]}}),
            ),
        ];
        std::fs::write(&path, recs.concat()).unwrap();
        let off = |i: usize| recs[..i].iter().map(String::len).sum::<usize>() as u64;
        let idx = build_index(&path).unwrap();
        assert_eq!(idx.end, off(5));
        assert_eq!(idx.prompts.len(), 2);
        assert_eq!(
            idx.prompts[0],
            PromptIndexEntry {
                offset: off(1),
                text: "one".into(),
                ts: Some(1_780_308_000_000),
                images: 0
            }
        );
        assert_eq!(
            idx.prompts[1],
            PromptIndexEntry {
                offset: off(4),
                text: String::new(),
                ts: None,
                images: 1
            }
        );

        // A record still being written (no newline) is not read yet.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(br#"{"type":"user","message":{"content":"two"}}"#)
            .unwrap();
        assert_eq!(build_index(&path).unwrap().prompts.len(), 2);
        f.write_all(b"\n").unwrap();
        let idx = build_index(&path).unwrap();
        assert_eq!(idx.prompts.len(), 3);
        assert_eq!(idx.prompts[2].offset, off(5));
        assert_eq!(idx.prompts[2].text, "two");

        // A replaced log (another first record) is scanned from the top.
        std::fs::write(
            &path,
            line(json!({"type":"user","message":{"content":"fresh"}})),
        )
        .unwrap();
        let idx = build_index(&path).unwrap();
        assert_eq!(
            idx.prompts
                .iter()
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>(),
            ["fresh"]
        );
        assert_eq!(idx.prompts[0].offset, 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_missing_log_has_no_prompts() {
        assert_eq!(
            build_index(&temp_log("missing")).unwrap(),
            PromptIndex::default()
        );
    }

    #[test]
    fn the_frame_carries_offsets_and_no_path() {
        let v = serde_json::to_value(StreamPayload::PromptIndex {
            run_id: "r".into(),
            prompts: vec![PromptIndexEntry {
                offset: 7,
                text: "hi".into(),
                ts: None,
                images: 0,
            }],
            log_id: "abc".into(),
            end: 99,
            truncated: false,
        })
        .unwrap();
        assert_eq!(v["kind"], "prompt_index");
        assert_eq!(v["prompts"][0], json!({"offset":7,"text":"hi"}));
        assert!(v.get("truncated").is_none());
    }
}
