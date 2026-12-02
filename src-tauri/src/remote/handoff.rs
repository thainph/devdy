//! Remote Control cross-engine handoff: `handoff_run`.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_HANDOFF`](crate::remote::protocol::FEATURE_HANDOFF).
//!
//! The Controller sends the current run id and the target engine; the Host calls
//! `create_handoff_run_inner` (the same logic as the desktop composer), subscribes
//! the new run to this session, and acks with the new run id. The Controller then
//! navigates to the new run and starts it with the seed prompt.

use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack_for, reject, HandlerCtx};
use crate::remote::protocol::CmdPayload;

/// Dispatch the single handoff action.
pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "handoff_run" => handle_handoff_run(ctx, cmd).await,
        _ => reject(ctx, &cmd.action, cmd.run_id.as_deref(), RejectReason::NotAllowed).await,
    }
}

/// `handoff_run` — create the cross-engine handoff run and return its id.
///
/// Required cmd fields:
/// - `run_id`: the source run to hand off from
/// - `engine`: the target engine ("claude" or "codex")
/// - `text`: the transcript text the new run reads as context (may be empty)
async fn handle_handoff_run(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "handoff_run";

    let Some(run_id) = &cmd.run_id else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack_for(ctx, cmd, false, Some("malformed"), None).await;
        return;
    };

    let Some(engine) = cmd.engine.as_deref().filter(|e| !e.is_empty()) else {
        reject(ctx, action, Some(run_id), RejectReason::Malformed).await;
        command_ack_for(ctx, cmd, false, Some("malformed"), None).await;
        return;
    };

    if engine != "claude" && engine != "codex" {
        reject(ctx, action, Some(run_id), RejectReason::Malformed).await;
        command_ack_for(ctx, cmd, false, Some("malformed"), None).await;
        return;
    }

    let transcript = cmd.text.clone().unwrap_or_default();

    let result = crate::commands::runs::create_handoff_run_inner(
        &ctx.db,
        run_id.clone(),
        engine.to_string(),
        transcript,
    )
    .await;

    match result {
        Ok(res) => {
            let new_run_id = res.run.id.clone();
            // Subscribe the Controller to the new run so it appears and can be opened.
            ctx.subscriptions.lock().await.insert(new_run_id.clone());

            // Send the updated run list so the new run appears in the browser.
            crate::remote::forwarder::send_run_list(
                &ctx.db,
                &ctx.session,
                &ctx.room_id,
                &ctx.out,
                &ctx.seq,
                None,
            )
            .await;

            accept(ctx, action, Some(run_id), Some(&new_run_id)).await;
            command_ack_for(ctx, cmd, true, None, Some(new_run_id)).await;
        }
        Err(e) => {
            tracing::warn!(event = "remote_handoff_failed", run_id = %run_id, error = %e);
            reject(ctx, action, Some(run_id), RejectReason::Malformed).await;
            command_ack_for(ctx, cmd, false, Some("handoff_failed"), None).await;
        }
    }
}
