//! Remote Control cross-engine handoff: `handoff_run`.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_HANDOFF`](crate::remote::protocol::FEATURE_HANDOFF).
//!
//! Desktop parity (`RunView.doHandoff`): the transcript comes from the whole
//! run log here on the Host — a Controller may only hold a page of it (history
//! paging) — `create_handoff_run_inner` writes it next to the new run, and the
//! new run is started on the target engine with the seed message telling it to
//! read that file. Like the desktop, which disables the switch while a run is
//! running, a running run is refused rather than cancelled.

use std::io::BufRead;

use serde_json::Value;

use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack_for, reject, resolve_run_log, HandlerCtx};
use crate::remote::protocol::CmdPayload;

/// Dispatch the single handoff action.
pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "handoff_run" => handle_handoff_run(ctx, cmd).await,
        _ => reject(ctx, &cmd.action, cmd.run_id.as_deref(), RejectReason::NotAllowed).await,
    }
}

/// The seed when the Controller sent none (an older one).
const DEFAULT_SEED: &str = "Continue the unfinished work from the previous session (engine: {engine}).\n\n\
The full prior context/conversation is saved in this file:\n{path}\n\n\
Read that file first to understand the situation, then continue from exactly where it left off. \
Do not repeat work that is already done.";

/// A log line longer than this is not parsed for the transcript (an inline
/// image or a huge tool result; the transcript keeps only text heads anyway).
const MAX_TRANSCRIPT_LINE: usize = 2 * 1024 * 1024;

async fn refuse(ctx: &HandlerCtx, cmd: &CmdPayload, run_id: Option<&str>, reason: RejectReason) {
    reject(ctx, "handoff_run", run_id, reason).await;
    command_ack_for(ctx, cmd, false, Some(reason.as_str()), None).await;
}

/// `handoff_run` — `run_id` (source), `engine` (target: "claude" | "codex"),
/// optional `model`, and `text`: the seed message in the Controller's language
/// with `{path}` where the context file goes. Acks with the new run's id.
async fn handle_handoff_run(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "handoff_run";
    let Some(run_id) = cmd.run_id.as_deref().filter(|r| !r.is_empty()) else {
        return refuse(ctx, cmd, None, RejectReason::Malformed).await;
    };
    let Some(engine) = cmd.engine.as_deref().filter(|e| *e == "claude" || *e == "codex") else {
        return refuse(ctx, cmd, Some(run_id), RejectReason::Malformed).await;
    };
    let source: Option<(String, String)> = sqlx::query_as("SELECT status, engine FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(&ctx.db)
        .await
        .ok()
        .flatten();
    let Some((status, source_engine)) = source else {
        return refuse(ctx, cmd, Some(run_id), RejectReason::NotFound).await;
    };
    let live = ctx.registry.lock().await.contains_key(run_id);
    if status == "running" || live {
        return refuse(ctx, cmd, Some(run_id), RejectReason::RunActive).await;
    }

    let transcript = match resolve_run_log(&ctx.db, run_id).await {
        Some(path) => tokio::task::spawn_blocking(move || transcript_from_log(&path)).await.unwrap_or_default(),
        None => String::new(),
    };
    let res = match crate::commands::runs::create_handoff_run_inner(
        &ctx.db,
        run_id.to_string(),
        engine.to_string(),
        transcript,
    )
    .await
    {
        Ok(res) => res,
        Err(e) => {
            tracing::debug!(event = "remote_handoff_failed", error = %e);
            return refuse(ctx, cmd, Some(run_id), RejectReason::ActionFailed).await;
        }
    };
    let new_run_id = res.run.id.clone();
    crate::remote::live_lists::emit_runs_changed(&ctx.app);

    let seed = cmd
        .text
        .as_deref()
        .filter(|s| s.contains("{path}"))
        .unwrap_or(DEFAULT_SEED)
        .replace("{engine}", &source_engine)
        .replace("{path}", &res.context_path);
    let payload = crate::commands::runs::StartRunPayload {
        run_id: new_run_id.clone(),
        engine_override: Some(engine.to_string()),
        permission_mode_override: cmd.permission_mode.clone().filter(|s| !s.trim().is_empty()),
        prompt_override: Some(seed),
        model_override: cmd.model.clone().filter(|s| !s.trim().is_empty()),
        images: Vec::new(),
        override_budget: false,
        append_system_prompt: None,
        conductor_token: None,
    };
    if let Err(e) =
        crate::commands::runs::start_run_inner(ctx.app.clone(), ctx.db.clone(), ctx.registry.clone(), payload).await
    {
        // The handed-off run stays (fetched), as on the desktop when its launch fails.
        tracing::debug!(event = "remote_handoff_start_failed", error = %e);
        return refuse(ctx, cmd, Some(run_id), RejectReason::ActionFailed).await;
    }
    accept(ctx, action, Some(run_id), None).await;
    command_ack_for(ctx, cmd, true, None, Some(new_run_id)).await;
}

/// The run's conversation as plain text, from its stream-json log — the Host
/// side of the desktop's `entriesToPlainText` (what its handoff writes).
pub(crate) fn transcript_from_log(path: &std::path::Path) -> String {
    let Ok(file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut parts: Vec<String> = Vec::new();
    for line in std::io::BufReader::new(file).split(b'\n').map_while(Result::ok) {
        if line.len() > MAX_TRANSCRIPT_LINE {
            continue;
        }
        if let Ok(v) = serde_json::from_slice::<Value>(&line) {
            transcript_record(&v, &mut parts);
        }
    }
    parts.join("\n\n")
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `first 6 lines` + "…" — how the desktop shows a tool result.
fn result_head(content: &Value) -> String {
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks.iter().map(|b| str_of(b, "text")).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    };
    let lines: Vec<&str> = text.split('\n').collect();
    let head = lines.iter().take(6).copied().collect::<Vec<_>>().join("\n");
    if lines.len() > 6 {
        format!("{head}\n  …")
    } else {
        head
    }
}

fn transcript_record(v: &Value, parts: &mut Vec<String>) {
    let kind = str_of(v, "type");
    match kind {
        "system" if str_of(v, "subtype") == "init" => {
            let model = str_of(v, "model");
            parts.push(if model.is_empty() {
                "▸ session started".to_string()
            } else {
                format!("▸ session started ({model})")
            });
        }
        "system" if str_of(v, "subtype") == "compact_boundary" => parts.push("— context compacted —".to_string()),
        "assistant" => {
            let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) else {
                return;
            };
            for b in blocks {
                match str_of(b, "type") {
                    "text" if !str_of(b, "text").trim().is_empty() => parts.push(str_of(b, "text").to_string()),
                    "thinking" if !str_of(b, "thinking").trim().is_empty() => {
                        parts.push(format!("(thinking) {}", str_of(b, "thinking")))
                    }
                    "tool_use" => {
                        let input = b.get("input").map(|i| match i {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        });
                        let input = input.unwrap_or_else(|| "{}".to_string());
                        let input = if input.chars().count() > 200 {
                            format!("{}…", input.chars().take(200).collect::<String>())
                        } else {
                            input
                        };
                        parts.push(format!("◆ {}({input})", str_of(b, "name")));
                    }
                    _ => {}
                }
            }
        }
        // A user turn (the first prompt line may carry no `type`).
        "user" | "" => {
            let Some(content) = v.pointer("/message/content") else {
                return;
            };
            match content {
                Value::String(s) if !s.trim().is_empty() => parts.push(format!("> {s}")),
                Value::Array(blocks) => {
                    for b in blocks {
                        match str_of(b, "type") {
                            "text" if !str_of(b, "text").trim().is_empty() => {
                                parts.push(format!("> {}", str_of(b, "text")))
                            }
                            "tool_result" => {
                                let mark = if b.get("is_error").and_then(Value::as_bool) == Some(true) { '✗' } else { '→' };
                                parts.push(format!("  {mark} {}", result_head(b.get("content").unwrap_or(&Value::Null))));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        "result" => {
            let mut meta: Vec<String> = Vec::new();
            if let Some(ms) = v.get("duration_ms").and_then(Value::as_f64).filter(|m| *m > 0.0) {
                meta.push(format!("{:.1}s", ms / 1000.0));
            }
            if let Some(n) = v.get("num_turns").and_then(Value::as_u64).filter(|n| *n > 0) {
                meta.push(format!("{n} turns"));
            }
            if let Some(c) = v.get("total_cost_usd").and_then(Value::as_f64).filter(|c| *c > 0.0) {
                meta.push(format!("${c:.4}"));
            }
            let head = if v.get("is_error").and_then(Value::as_bool) == Some(true) { "✗ failed" } else { "✓ done" };
            parts.push(if meta.is_empty() { head.to_string() } else { format!("{head} — {}", meta.join(" · ")) });
            if !str_of(v, "result").trim().is_empty() {
                parts.push(str_of(v, "result").to_string());
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("devdy-handoff-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn transcript_follows_the_desktop_plain_text() {
        let dir = temp_dir("plain");
        let path = dir.join("run.log");
        let lines = [
            r#"{"message":{"content":"Fix the bug"}}"#,
            r#"{"type":"system","subtype":"init","model":"claude-x"}"#,
            r#"{"type":"system","subtype":"thinking_tokens","estimated_tokens":5}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"Looking."},{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"a\nb\nc\nd\ne\nf\ng"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","is_error":true,"content":[{"type":"text","text":"boom"}]}]}}"#,
            r#"{"type":"result","is_error":false,"duration_ms":1500,"num_turns":2,"total_cost_usd":0.01,"result":"Fixed."}"#,
            "not json",
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert_eq!(
            transcript_from_log(&path),
            [
                "> Fix the bug",
                "▸ session started (claude-x)",
                "(thinking) hmm",
                "Looking.",
                r#"◆ Bash({"command":"ls"})"#,
                "  → a\nb\nc\nd\ne\nf\n  …",
                "  ✗ boom",
                "✓ done — 1.5s · 2 turns · $0.0100",
                "Fixed.",
            ]
            .join("\n\n")
        );
    }

    #[test]
    fn long_tool_input_is_cut_and_missing_log_is_empty() {
        let dir = temp_dir("cut");
        let path = dir.join("run.log");
        let big = "x".repeat(500);
        std::fs::write(
            &path,
            format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"Write","input":"{big}"}}]}}}}"#),
        )
        .unwrap();
        let t = transcript_from_log(&path);
        assert!(t.starts_with("◆ Write(xxx"));
        assert!(t.ends_with("…)"));
        assert_eq!(t.chars().count(), "◆ Write(".chars().count() + 200 + "…)".chars().count());
        assert_eq!(transcript_from_log(&dir.join("none.log")), "");
    }
}
