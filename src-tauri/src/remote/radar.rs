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

/// Load the saved radar settings from the global `settings` table.
/// Returns `None` when nothing has been saved yet or the value is not an object.
async fn load_radar_settings(db: &crate::db::Db) -> Option<serde_json::Value> {
    let row: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(crate::commands::radar::SETTINGS_KEY)
        .fetch_optional(db)
        .await
        .ok()?;
    row.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .filter(|v| v.is_object())
}

/// Split the flat settings object into the two sub-payloads the phone needs:
/// `done_rules` (stages, testers, hidden, hideUnassigned) and `thresholds`
/// (dueSoonDays, staleDays, milestoneLagPct — taken from the `thresholds`
/// sub-object or from the top level, whichever has the key).
pub(crate) fn split_settings(
    settings: Option<serde_json::Value>,
) -> (Option<serde_json::Value>, Option<serde_json::Value>) {
    let obj = match settings {
        Some(serde_json::Value::Object(m)) => m,
        _ => return (None, None),
    };

    let mut dr = serde_json::Map::new();
    for key in ["stages", "testers", "hidden", "hideUnassigned"] {
        if let Some(v) = obj.get(key) {
            dr.insert(key.to_string(), v.clone());
        }
    }

    // thresholds sub-object first, then fall back to top-level keys.
    let mut th = serde_json::Map::new();
    if let Some(serde_json::Value::Object(sub)) = obj.get("thresholds") {
        for (k, v) in sub {
            th.insert(k.clone(), v.clone());
        }
    }
    for key in ["dueSoonDays", "staleDays", "milestoneLagPct"] {
        if th.contains_key(key) {
            continue;
        }
        if let Some(v) = obj.get(key) {
            th.insert(key.to_string(), v.clone());
        }
    }

    let done_rules = if dr.is_empty() { None } else { Some(serde_json::Value::Object(dr)) };
    let thresholds = if th.is_empty() { None } else { Some(serde_json::Value::Object(th)) };
    (done_rules, thresholds)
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

    // Load the desktop's done rules and thresholds so the phone classifies identically.
    let settings = load_radar_settings(&ctx.db).await;
    let (done_rules, thresholds) = split_settings(settings);

    // Convert to wire format.
    let items: Vec<crate::remote::protocol::RadarSnapshotWire> = snapshots
        .into_iter()
        .map(|s| crate::remote::protocol::RadarSnapshotWire {
            project_id: s.project_id,
            board: s.board,
            saved_at: s.saved_at,
        })
        .collect();

    send_payload(ctx, StreamPayload::Radar { snapshots: items, done_rules, thresholds }).await;
    accept(ctx, &cmd.action, None, None).await;
    command_ack(ctx, cmd, true, None).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn json(s: &str) -> serde_json::Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn split_settings_extracts_done_rules_and_thresholds() {
        let (dr, th) = split_settings(Some(json(
            r#"{"stages":{"done":"done"},"testers":["qa"],"hidden":["bot"],
                "hideUnassigned":true,"thresholds":{"dueSoonDays":3,"staleDays":5,"milestoneLagPct":20}}"#,
        )));
        let dr = dr.unwrap();
        let th = th.unwrap();
        assert_eq!(dr["stages"]["done"], "done");
        assert_eq!(dr["testers"][0], "qa");
        assert_eq!(dr["hidden"][0], "bot");
        assert_eq!(dr["hideUnassigned"], true);
        assert!(!dr.as_object().unwrap().contains_key("thresholds"));
        assert_eq!(th["dueSoonDays"], 3);
        assert_eq!(th["staleDays"], 5);
        assert_eq!(th["milestoneLagPct"], 20);
        assert!(!th.as_object().unwrap().contains_key("stages"));
    }

    #[test]
    fn split_settings_handles_top_level_threshold_keys() {
        let (_, th) = split_settings(Some(json(
            r#"{"dueSoonDays":7,"staleDays":10,"milestoneLagPct":15}"#,
        )));
        let th = th.unwrap();
        assert_eq!(th["dueSoonDays"], 7);
        assert_eq!(th["staleDays"], 10);
        assert_eq!(th["milestoneLagPct"], 15);
    }

    #[test]
    fn split_settings_returns_none_for_empty_or_missing() {
        assert_eq!(split_settings(None), (None, None));
        assert_eq!(split_settings(Some(serde_json::Value::Object(Default::default()))), (None, None));
        assert_eq!(split_settings(Some(json(r#"{"unrelated":"value"}"#))), (None, None));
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
