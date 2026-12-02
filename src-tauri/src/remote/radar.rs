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
use crate::remote::handler::{accept, command_ack, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, StreamPayload};

/// Dispatch radar actions.
pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "radar_list" => handle_radar_list(ctx, cmd).await,
        _ => reject(ctx, &cmd.action, cmd.run_id.as_deref(), RejectReason::NotAllowed).await,
    }
}

/// At most this many project ids are honoured from one request.
const MAX_REQUESTED_PROJECTS: usize = 64;

/// The projects to load: radar-covered ones only, narrowed to `requested`
/// (deduplicated, capped) when the Controller named any.
fn scope_projects(covered: Vec<String>, requested: Option<&[String]>) -> Vec<String> {
    match requested.filter(|r| !r.is_empty()) {
        None => covered,
        Some(requested) => {
            let mut out: Vec<String> = Vec::new();
            for id in requested.iter().take(MAX_REQUESTED_PROJECTS) {
                if covered.contains(id) && !out.contains(id) {
                    out.push(id.clone());
                }
            }
            out
        }
    }
}

/// `radar_list` — send saved radar snapshots to the Controller.
///
/// The optional `project_ids` field (a JSON array on `cmd.project_ids`) scopes
/// the response, within the radar-covered projects only; absent or empty
/// means every radar-covered project.
async fn handle_radar_list(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let covered = match crate::commands::radar::radar_project_ids(&ctx.db).await {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!(event = "remote_radar_list_failed", error = %e);
            command_ack(ctx, cmd, false, Some("db_error")).await;
            return;
        }
    };
    let project_ids = scope_projects(covered, cmd.project_ids.as_deref());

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
    accept(ctx, &cmd.action, None, None).await;
    command_ack(ctx, cmd, true, None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn requested_projects_stay_within_the_radar_covered_ones() {
        let covered = ids(&["a", "b", "c"]);
        assert_eq!(scope_projects(covered.clone(), None), covered);
        assert_eq!(scope_projects(covered.clone(), Some(&[])), covered, "empty = all covered");
        assert_eq!(scope_projects(covered.clone(), Some(&ids(&["c", "x", "a", "c"]))), ids(&["c", "a"]));
        assert!(scope_projects(covered, Some(&ids(&["x"]))).is_empty(), "never an uncovered project");
    }

    #[test]
    fn a_huge_request_is_capped() {
        let covered: Vec<String> = (0..200).map(|i| i.to_string()).collect();
        let requested = covered.clone();
        assert_eq!(scope_projects(covered, Some(&requested)).len(), MAX_REQUESTED_PROJECTS);
    }
}
