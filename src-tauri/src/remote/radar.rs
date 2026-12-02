//! Remote Control Delivery Radar: `radar_list`.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_RADAR`](crate::remote::protocol::FEATURE_RADAR).
//!
//! The Controller requests the saved board snapshots for a list of project ids
//! (or all radar-covered projects when none are given). The Host queries the
//! `radar_snapshots` table and returns the boards as a `StreamPayload::Radar`
//! frame. This is read-only: snapshots are written by the desktop radar window.

use crate::remote::command::RejectReason;
use crate::remote::handler::{command_ack, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, StreamPayload};

/// Dispatch radar actions.
pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "radar_list" => handle_radar_list(ctx, cmd).await,
        _ => reject(ctx, &cmd.action, cmd.run_id.as_deref(), RejectReason::NotAllowed).await,
    }
}

/// `radar_list` — send saved radar snapshots to the Controller.
///
/// The optional `project_ids` field (a JSON array on `cmd.project_ids`) scopes
/// the response. When absent or empty every radar-covered project is included.
async fn handle_radar_list(ctx: &HandlerCtx, cmd: &CmdPayload) {
    // Resolve the project ids to fetch.
    let project_ids: Vec<String> = match &cmd.project_ids {
        Some(ids) if !ids.is_empty() => ids.clone(),
        _ => match crate::commands::radar::radar_project_ids(&ctx.db).await {
            Ok(ids) => ids,
            Err(e) => {
                tracing::warn!(event = "remote_radar_list_failed", error = %e);
                command_ack(ctx, cmd, false, Some("db_error")).await;
                return;
            }
        },
    };

    let snapshots = match crate::commands::radar::load_snapshots(&ctx.db, &project_ids).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(event = "remote_radar_load_failed", error = %e);
            command_ack(ctx, cmd, false, Some("db_error")).await;
            return;
        }
    };

    // Convert to wire format.
    let items: Vec<crate::remote::protocol::RadarSnapshotWire> = snapshots
        .into_iter()
        .map(|s| crate::remote::protocol::RadarSnapshotWire {
            project_id: s.project_id,
            board: s.board,
            saved_at: s.saved_at,
        })
        .collect();

    send_payload(ctx, StreamPayload::Radar { snapshots: items }).await;
    command_ack(ctx, cmd, true, None).await;
}
