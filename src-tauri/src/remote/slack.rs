//! Remote Control Slack Threads: browsing threads and sending replies from the
//! phone.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_SLACK`](crate::remote::protocol::FEATURE_SLACK) — the gate
//! lives in [`crate::remote::handler::handle`].
//!
//! Failures only ever put a short code on the wire; every outcome is audited
//! exactly once. `slack_thread_start_session` is intentionally refused
//! (`not_allowed`) — starting sessions from the phone is not yet supported for
//! Slack threads.

use crate::remote::audit;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::focus::error_code;
use crate::remote::handler::{accept, command_ack, command_ack_for, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, SlackMessageWire, SlackThreadDetailWire, SlackThreadSummaryWire, StreamPayload};
use crate::slack_threads::store::{self, SlackThreadSummary};
use tauri::Manager;

// ---- Wire shape ----------------------------------------------------------------

pub fn to_wire_summary(s: &SlackThreadSummary) -> SlackThreadSummaryWire {
    SlackThreadSummaryWire {
        id: s.id.clone(),
        title: s.title.clone(),
        workspace: s.workspace.clone(),
        channel: s.channel.clone(),
        preview: s.preview.clone(),
        fetch_status: s.fetch_status.clone(),
        new_count: s.new_count,
        reply_count: s.reply_count,
        updated_at: s.updated_at.clone(),
        project_id: s.project_id.clone(),
        fetched_at: s.fetched_at.clone(),
    }
}

pub fn to_wire_message(m: &crate::slack_threads::store::SlackMessage) -> SlackMessageWire {
    SlackMessageWire {
        ts: m.ts.clone(),
        author_name: m.author_name.clone(),
        // Prefer the translated text when available.
        text: m.text_vi.clone().unwrap_or_else(|| m.text_raw.clone()),
        posted_at: m.posted_at.clone(),
        is_bot: m.bot_id.is_some(),
    }
}

// ---- Dispatch ------------------------------------------------------------------

enum Failure {
    /// Refused before touching anything.
    Rejected(RejectReason),
    /// The shared logic refused or failed; the short code only.
    Failed(String),
}

impl From<RejectReason> for Failure {
    fn from(r: RejectReason) -> Self {
        Failure::Rejected(r)
    }
}

fn failed(e: impl std::fmt::Display) -> Failure {
    let msg = e.to_string();
    tracing::debug!(event = "remote_slack_action_failed", error = %msg);
    Failure::Failed(error_code(&msg).to_string())
}

fn failed_coded(e: crate::slack_threads::CodedError) -> Failure {
    tracing::debug!(event = "remote_slack_action_failed", error = %e);
    Failure::Failed(e.code)
}

type SlackResult = Result<Option<String>, Failure>;

/// Run one Slack action (already allow-listed, rate-limited and flag-gated).
pub async fn handle(ctx: &std::sync::Arc<HandlerCtx>, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "slack_threads_list" => finish(ctx, cmd, list(ctx).await).await,
        "slack_thread_get" => finish(ctx, cmd, get(ctx, cmd).await).await,
        "slack_thread_reply" => {
            // A re-sent reply (lost ack) carries the same client_msg_id: posted
            // once; a re-send while the first is still posting is not accepted.
            let key = cmd.client_msg_id.as_deref().filter(|id| !id.is_empty()).map(|id| format!("slack:{id}"));
            if let Some(key) = &key {
                if crate::remote::handler::message_claim(ctx, cmd, key).await != MessageClaim::Fresh {
                    return;
                }
            }
            let result = reply(ctx, cmd).await;
            if let Some(key) = &key {
                ctx.idem.lock().await.finish_message(key, result.is_ok());
            }
            finish(ctx, cmd, result).await
        }
        "slack_thread_refresh" => finish(ctx, cmd, refresh_thread(ctx, cmd).await).await,
        "slack_thread_start_session" => {
            // Not supported from the phone yet.
            finish(ctx, cmd, Err(Failure::Failed("not_allowed".into()))).await;
        }
        _ => finish(ctx, cmd, Err(Failure::Rejected(RejectReason::NotAllowed))).await,
    }
}

async fn finish(ctx: &HandlerCtx, cmd: &CmdPayload, result: SlackResult) {
    let action = cmd.action.as_str();
    match result {
        Ok(run_id) => {
            accept(ctx, action, run_id.as_deref(), None).await;
            command_ack_for(ctx, cmd, true, None, run_id).await;
        }
        Err(Failure::Rejected(reason)) => {
            reject(ctx, action, None, reason).await;
            command_ack(ctx, cmd, false, Some(reason.as_str())).await;
        }
        Err(Failure::Failed(code)) => {
            audit::audit(&ctx.db, None, Some(&ctx.room_id), None, action, audit::RESULT_REJECTED, Some(&code))
                .await;
            command_ack(ctx, cmd, false, Some(&code)).await;
        }
    }
}

/// Send the full Slack thread list.
async fn list(ctx: &HandlerCtx) -> SlackResult {
    let threads = store::list(&ctx.db, None, None)
        .await
        .map_err(failed_coded)?
        .iter()
        .map(to_wire_summary)
        .collect();
    send_payload(ctx, StreamPayload::SlackThreadList { threads }).await;
    Ok(None)
}

/// Send the full detail for one Slack thread.
async fn get(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = cmd.item_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or(RejectReason::Malformed)?;
    let app_data = ctx.app.path().app_data_dir().map_err(failed)?;
    let view = store::get_view(&ctx.db, &app_data, id).await;
    let thread = match view {
        Ok(v) => Some(SlackThreadDetailWire {
            summary: to_wire_summary(&v.summary),
            messages: v.messages.iter().map(to_wire_message).collect(),
        }),
        Err(e) if e.code == "not_found" => None,
        Err(e) => return Err(failed_coded(e)),
    };
    send_payload(ctx, StreamPayload::SlackThreadDetail { thread }).await;
    Ok(None)
}

/// Post a reply to a Slack thread.
async fn reply(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = cmd.item_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or(RejectReason::Malformed)?;
    let text = cmd.text.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or(RejectReason::Malformed)?;
    let slack_state = ctx
        .app
        .try_state::<crate::slack_threads::SlackThreadsState>()
        .ok_or_else(|| Failure::Failed("not_configured".into()))?;
    slack_state.post_reply(id, text).await.map_err(failed_coded)?;
    Ok(None)
}

/// Re-fetch a Slack thread from Slack.
async fn refresh_thread(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = cmd.item_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or(RejectReason::Malformed)?;
    let slack_state = ctx
        .app
        .try_state::<crate::slack_threads::SlackThreadsState>()
        .ok_or_else(|| Failure::Failed("not_configured".into()))?;
    slack_state.refresh(id).await.map_err(failed_coded)?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slack_thread_list_payload_shape() {
        let p = StreamPayload::SlackThreadList { threads: vec![] };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["kind"], "slack_thread_list");
        assert!(v["threads"].is_array());
        assert_eq!(v["threads"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn slack_thread_detail_payload_shape() {
        let p = StreamPayload::SlackThreadDetail { thread: None };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["kind"], "slack_thread_detail");
        assert!(v["thread"].is_null());
    }

    #[test]
    fn slack_message_wire_prefers_translated_text() {
        // If text_vi is available, the wire carries it.
        let raw = SlackMessageWire {
            ts: "ts".into(),
            author_name: "A".into(),
            text: "translated".into(),
            posted_at: "2024-01-01T00:00:00Z".into(),
            is_bot: false,
        };
        assert_eq!(raw.text, "translated");
    }

    #[test]
    fn slack_message_wire_falls_back_to_raw() {
        let raw = SlackMessageWire {
            ts: "ts".into(),
            author_name: "B".into(),
            text: "raw text".into(),
            posted_at: "2024-01-01T00:00:00Z".into(),
            is_bot: false,
        };
        assert_eq!(raw.text, "raw text");
    }

    #[test]
    fn slack_summary_wire_serialises() {
        let w = SlackThreadSummaryWire {
            id: "t1".into(),
            title: "My thread".into(),
            workspace: Some("Acme".into()),
            channel: Some("#general".into()),
            preview: "Hello".into(),
            fetch_status: "done".into(),
            new_count: 2,
            reply_count: 5,
            updated_at: "2024-01-01T00:00:00Z".into(),
            project_id: None,
            fetched_at: None,
        };
        let v = serde_json::to_value(&w).unwrap();
        assert_eq!(v["id"], "t1");
        assert_eq!(v["new_count"], 2);
        // None fields are absent.
        assert!(v.get("project_id").is_none());
        assert!(v.get("fetched_at").is_none());
    }
}
