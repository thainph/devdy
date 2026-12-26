//! Remote Control: the full output of one tool call (`run_tool_result`).
//!
//! The desktop's Bash panel shows "full output" for a result cut short in the
//! transcript by reading it back from the run log (`get_run_tool_result`).
//! This serves the same read to a Controller: the run's log is scanned for the
//! `tool_result` of `item_id` (the tool use id) and sent as a
//! [`StreamPayload::ToolResult`], capped at [`MAX_TOOL_RESULT_BYTES`]. It is
//! read-only and carries only what the transcript already shows in part.
//!
//! Advertised as [`FEATURE_TOOL_RESULT`](crate::remote::protocol::FEATURE_TOOL_RESULT).

use crate::remote::command::RejectReason;
use crate::remote::handler::{
    accept, command_ack, reject, resolve_run_log, send_payload, HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, StreamPayload};

/// Most of one tool result a Controller gets (the head and tail are kept).
pub const MAX_TOOL_RESULT_BYTES: usize = 1024 * 1024;

/// `text` cut to `max` bytes on a char boundary, keeping its head and tail.
pub fn cap(text: String, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let half = max / 2;
    let mut head = half;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - half;
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    let omitted = tail - head;
    (
        format!(
            "{}\n… {omitted} bytes omitted …\n{}",
            &text[..head],
            &text[tail..]
        ),
        true,
    )
}

pub async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "run_tool_result";
    let (Some(run_id), Some(tool_id)) = (
        cmd.run_id.as_deref().filter(|r| !r.trim().is_empty()),
        cmd.item_id.as_deref().filter(|r| !r.trim().is_empty()),
    ) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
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
    let id = tool_id.to_string();
    let found =
        tokio::task::spawn_blocking(move || crate::commands::runs::scan_tool_result(&path, &id))
            .await
            .unwrap_or_else(|_| Err("failed".into()));
    let (text, error, truncated) = match found {
        Ok(text) => {
            let (text, cut) = cap(text, MAX_TOOL_RESULT_BYTES);
            (Some(text), None, cut)
        }
        // The detail (paths, IO errors) stays on the Host.
        Err(e) => (
            None,
            Some(
                if e.contains("not found") {
                    "not_found"
                } else {
                    "failed"
                }
                .to_string(),
            ),
            false,
        ),
    };
    send_payload(
        ctx,
        StreamPayload::ToolResult {
            run_id: run_id.to_string(),
            tool_use_id: tool_id.to_string(),
            text,
            truncated,
            error,
        },
    )
    .await;
    accept(ctx, action, Some(run_id), None).await;
    command_ack(ctx, cmd, true, None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_big_result_keeps_its_head_and_tail() {
        assert_eq!(cap("short".into(), 10), ("short".into(), false));
        let (s, cut) = cap(format!("{}{}", "a".repeat(50), "b".repeat(50)), 20);
        assert!(cut);
        assert!(s.starts_with("aaaaaaaaaa\n"));
        assert!(s.ends_with("\nbbbbbbbbbb"));
        assert!(s.contains("80 bytes omitted"));
        // Never splits a character.
        let (s, _) = cap("é".repeat(40), 9);
        assert!(s.starts_with("éé\n"));
    }

    #[test]
    fn the_frame_names_the_tool_and_carries_no_path() {
        let v = serde_json::to_value(StreamPayload::ToolResult {
            run_id: "r".into(),
            tool_use_id: "tu-1".into(),
            text: Some("out".into()),
            truncated: false,
            error: None,
        })
        .unwrap();
        assert_eq!(v["kind"], "tool_result");
        assert_eq!(v["tool_use_id"], "tu-1");
        assert_eq!(v["text"], "out");
        assert!(v.get("error").is_none());
    }
}
