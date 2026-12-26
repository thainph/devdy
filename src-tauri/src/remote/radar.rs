//! Remote Control Delivery Radar: `radar_list`, `radar_refresh`,
//! `radar_settings_set`.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_RADAR`](crate::remote::protocol::FEATURE_RADAR).
//!
//! The Controller requests the saved board snapshots for a list of project ids
//! (or all radar-covered projects when none are given). The Host queries the
//! `radar_snapshots` table and returns the boards as a `StreamPayload::Radar`
//! frame. `radar_refresh` fetches the boards from GitHub first, as the desktop
//! radar's Refresh does (`commands::radar::refresh_projects`: the projects' own
//! accounts, through the Host — no token leaves it). One refresh runs at a
//! time Host-wide and another starts at most every [`REFRESH_MIN_INTERVAL`];
//! a refresh asked for meanwhile gets the saved boards. Per-project failures
//! cross as short codes ([`error_code`]), never the error text. `radar_settings_set`
//! saves the radar settings the desktop keeps (thresholds, done-status rules,
//! testers, hidden members) and tells the desktop windows.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::Emitter;

use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, RadarBoardWire, StreamPayload};

/// The desktop windows' event for settings saved elsewhere (stores/deliveryRadar).
pub const SETTINGS_CHANGED_EVENT: &str = "radar:settings-changed";

/// Dispatch radar actions.
pub(crate) async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "radar_list" => handle_radar_list(ctx, cmd).await,
        "radar_refresh" => handle_radar_refresh(ctx, cmd).await,
        "radar_settings_set" => handle_radar_settings_set(ctx, cmd).await,
        _ => {
            reject(
                ctx,
                &cmd.action,
                cmd.run_id.as_deref(),
                RejectReason::NotAllowed,
            )
            .await
        }
    }
}

/// Shortest gap between two GitHub refreshes started from Remote Control.
pub const REFRESH_MIN_INTERVAL: Duration = Duration::from_secs(30);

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

    let done_rules = if dr.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(dr))
    };
    let thresholds = if th.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(th))
    };
    (done_rules, thresholds)
}

/// Whether a board's `field_mappings` JSON maps the Deadline field.
fn deadline_mapped(field_mappings: Option<&str>) -> bool {
    field_mappings
        .and_then(|m| serde_json::from_str::<serde_json::Value>(m).ok())
        .and_then(|v| {
            v.get("deadlineFieldId")
                .and_then(|d| d.as_str())
                .map(|d| !d.trim().is_empty())
        })
        .unwrap_or(false)
}

/// The projects with a linked GitHub Project board (what the desktop radar
/// lists), with whether their Deadline field is mapped.
async fn board_projects(db: &crate::db::Db) -> Result<Vec<RadarBoardWire>, String> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT p.id, b.field_mappings FROM projects p \
         JOIN github_boards b ON b.id = p.github_board_id \
         WHERE COALESCE(b.url, '') <> ''",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(project_id, m)| RadarBoardWire {
            deadline_mapped: deadline_mapped(m.as_deref()),
            project_id,
        })
        .collect())
}

/// The `radar` frame for `project_ids`: their saved boards, the settings and
/// the board projects (plus `errors` after a refresh).
async fn radar_payload(
    db: &crate::db::Db,
    project_ids: &[String],
    errors: Option<BTreeMap<String, String>>,
) -> Result<StreamPayload, String> {
    let snapshots = crate::commands::radar::load_snapshots(db, project_ids).await?;
    // Load the desktop's done rules and thresholds so the phone classifies identically.
    let (done_rules, thresholds) = split_settings(load_radar_settings(db).await);
    let boards = match board_projects(db).await {
        Ok(b) => Some(b),
        Err(e) => {
            tracing::warn!(event = "remote_radar_boards_failed", error = %e);
            None
        }
    };
    let items = snapshots
        .into_iter()
        .map(|s| crate::remote::protocol::RadarSnapshotWire {
            project_id: s.project_id,
            board: s.board,
            saved_at: s.saved_at,
        })
        .collect();
    Ok(StreamPayload::Radar {
        snapshots: items,
        done_rules,
        thresholds,
        boards,
        errors,
    })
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
            reject(ctx, &cmd.action, None, RejectReason::ActionFailed).await;
            command_ack(ctx, cmd, false, Some("db_error")).await;
            return;
        }
    };
    let project_ids = scope_projects(covered, cmd.project_ids.as_deref());

    let payload = match radar_payload(&ctx.db, &project_ids, None).await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(event = "remote_radar_load_failed", error = %e);
            reject(ctx, &cmd.action, None, RejectReason::ActionFailed).await;
            command_ack(ctx, cmd, false, Some("db_error")).await;
            return;
        }
    };
    send_payload(ctx, payload).await;
    accept(ctx, &cmd.action, None, None).await;
    command_ack(ctx, cmd, true, None).await;
}

/// A fetch error as the Controller may see it: a short code, never the text
/// (it can quote URLs, account names or response bodies).
pub(crate) fn error_code(e: &str) -> &'static str {
    let e = e.to_ascii_lowercase();
    if e.contains("rate limit") || e.contains("secondary rate") {
        "rate_limited"
    } else if e.contains("401")
        || e.contains("403")
        || e.contains("bad credentials")
        || e.contains("unauthorized")
        || e.contains("forbidden")
        || e.contains("account")
        || e.contains("token")
    {
        "auth"
    } else if e.contains("404")
        || e.contains("not found")
        || e.contains("no board")
        || e.contains("no repo")
    {
        "not_found"
    } else if e.contains("timed out")
        || e.contains("timeout")
        || e.contains("connect")
        || e.contains("network")
    {
        "network"
    } else {
        "failed"
    }
}

/// The Host-wide refresh gate: at most one in flight, and starts spaced by
/// [`REFRESH_MIN_INTERVAL`].
#[derive(Debug, Default)]
pub(crate) struct RefreshGate {
    running: bool,
    last_start: Option<Instant>,
}

impl RefreshGate {
    /// Take the gate at `now`; `false` = a refresh is running or just ran.
    pub(crate) fn try_start(&mut self, now: Instant) -> bool {
        if self.running
            || self
                .last_start
                .is_some_and(|t| now.duration_since(t) < REFRESH_MIN_INTERVAL)
        {
            return false;
        }
        self.running = true;
        self.last_start = Some(now);
        true
    }

    pub(crate) fn finish(&mut self) {
        self.running = false;
    }
}

fn refresh_gate() -> &'static Mutex<RefreshGate> {
    static GATE: std::sync::OnceLock<Mutex<RefreshGate>> = std::sync::OnceLock::new();
    GATE.get_or_init(Default::default)
}

/// Releases the gate however the refresh task ends (a panic included).
struct GateRelease;

impl Drop for GateRelease {
    fn drop(&mut self) {
        if let Ok(mut g) = refresh_gate().lock() {
            g.finish();
        }
    }
}

/// `radar_refresh` — fetch the scoped boards from GitHub (the desktop's
/// Refresh), then send them like `radar_list`, with each failure's code.
/// Acked at once; the frame follows when the fetch ends (it can outlast the
/// ack wait). While another refresh runs, or right after one, the saved
/// boards are sent instead.
async fn handle_radar_refresh(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    let covered = match crate::commands::radar::radar_project_ids(&ctx.db).await {
        Ok(ids) => ids,
        Err(e) => {
            tracing::warn!(event = "remote_radar_refresh_failed", error = %e);
            reject(ctx, &cmd.action, None, RejectReason::ActionFailed).await;
            command_ack(ctx, cmd, false, Some("db_error")).await;
            return;
        }
    };
    let project_ids = scope_projects(covered, cmd.project_ids.as_deref());
    let started = refresh_gate()
        .lock()
        .map(|mut g| g.try_start(Instant::now()))
        .unwrap_or(false);
    accept(ctx, &cmd.action, None, (!started).then_some("coalesced")).await;
    command_ack(ctx, cmd, true, None).await;
    if !started {
        match radar_payload(&ctx.db, &project_ids, None).await {
            Ok(p) => send_payload(ctx, p).await,
            Err(e) => tracing::warn!(event = "remote_radar_load_failed", error = %e),
        }
        return;
    }

    let ctx = ctx.clone();
    tokio::spawn(async move {
        let release = GateRelease;
        let errors: BTreeMap<String, String> = crate::commands::radar::refresh_projects(
            &ctx.db,
            project_ids.clone(),
        )
        .await
        .into_iter()
        .map(|(id, e)| {
            tracing::debug!(event = "remote_radar_fetch_failed", project_id = %id, error = %e);
            (id, error_code(&e).to_string())
        })
        .collect();
        drop(release);
        match radar_payload(&ctx.db, &project_ids, Some(errors)).await {
            Ok(p) => send_payload(&ctx, p).await,
            Err(e) => tracing::warn!(event = "remote_radar_load_failed", error = %e),
        }
    });
}

/// Most entries kept per list / map of the settings.
const MAX_SETTING_ENTRIES: usize = 500;
/// Longest login / status name kept.
const MAX_NAME_CHARS: usize = 100;
/// The stages a board status can be put in (lib/deliveryRadar `RADAR_STAGES`).
const STAGES: [&str; 3] = ["dev", "qa", "done"];

fn clean_name(v: &serde_json::Value) -> Option<String> {
    let s = v.as_str()?.trim();
    (!s.is_empty() && s.chars().count() <= MAX_NAME_CHARS).then(|| s.to_lowercase())
}

fn clean_days(v: Option<&serde_json::Value>, max: f64) -> Option<serde_json::Value> {
    let n = v?.as_f64()?;
    (n.is_finite() && (0.0..=max).contains(&n)).then(|| serde_json::json!(n.round() as i64))
}

/// The radar settings as the desktop store mirrors them
/// (`{thresholds, stages, testers, hidden, hideUnassigned}`), from what a
/// Controller sent: unknown keys dropped, names lowercased, sizes bounded.
/// `None` when it is not an object.
pub(crate) fn normalize_settings(raw: &serde_json::Value) -> Option<serde_json::Value> {
    let obj = raw.as_object()?;
    let mut thresholds = serde_json::Map::new();
    if let Some(t) = obj.get("thresholds").and_then(|t| t.as_object()) {
        for (key, max) in [
            ("dueSoonDays", 365.0),
            ("staleDays", 365.0),
            ("milestoneLagPct", 100.0),
        ] {
            if let Some(v) = clean_days(t.get(key), max) {
                thresholds.insert(key.into(), v);
            }
        }
    }
    let mut stages = serde_json::Map::new();
    if let Some(m) = obj.get("stages").and_then(|m| m.as_object()) {
        for (name, stage) in m.iter().take(MAX_SETTING_ENTRIES) {
            let (Some(name), Some(stage)) = (clean_name(&serde_json::json!(name)), stage.as_str())
            else {
                continue;
            };
            if STAGES.contains(&stage) {
                stages.insert(name, serde_json::json!(stage));
            }
        }
    }
    let logins = |key: &str| -> Vec<String> {
        let mut out: Vec<String> = obj
            .get(key)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .take(MAX_SETTING_ENTRIES)
                    .filter_map(clean_name)
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        out.dedup();
        out
    };
    Some(serde_json::json!({
        "thresholds": thresholds,
        "stages": stages,
        "testers": logins("testers"),
        "hidden": logins("hidden"),
        "hideUnassigned": obj.get("hideUnassigned").and_then(|v| v.as_bool()).unwrap_or(false),
    }))
}

/// `radar_settings_set` — save the radar settings (`settings`) where the
/// desktop mirrors its own, and tell its windows to take them.
async fn handle_radar_settings_set(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let Some(settings) = cmd.settings.as_ref().and_then(normalize_settings) else {
        reject(ctx, &cmd.action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    if let Err(e) = crate::commands::radar::save_settings(&ctx.db, &settings).await {
        tracing::warn!(event = "remote_radar_settings_failed", error = %e);
        reject(ctx, &cmd.action, None, RejectReason::ActionFailed).await;
        command_ack(ctx, cmd, false, Some("db_error")).await;
        return;
    }
    let _ = ctx.app.emit(SETTINGS_CHANGED_EVENT, &settings);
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
        assert_eq!(
            split_settings(Some(serde_json::Value::Object(Default::default()))),
            (None, None)
        );
        assert_eq!(
            split_settings(Some(json(r#"{"unrelated":"value"}"#))),
            (None, None)
        );
    }

    #[test]
    fn requested_projects_stay_within_the_radar_covered_ones() {
        let covered = ids(&["a", "b", "c"]);
        assert_eq!(scope_projects(covered.clone(), None), covered);
        assert_eq!(
            scope_projects(covered.clone(), Some(&[])),
            covered,
            "empty = all covered"
        );
        assert_eq!(
            scope_projects(covered.clone(), Some(&ids(&["c", "x", "a", "c"]))),
            ids(&["c", "a"])
        );
        assert!(
            scope_projects(covered, Some(&ids(&["x"]))).is_empty(),
            "never an uncovered project"
        );
    }

    #[test]
    fn deadline_mapping_is_read_from_the_board_fields() {
        assert!(deadline_mapped(Some(r#"{"deadlineFieldId":"F1"}"#)));
        assert!(!deadline_mapped(Some(r#"{"deadlineFieldId":""}"#)));
        assert!(!deadline_mapped(Some(r#"{"deadlineFieldId":null}"#)));
        assert!(!deadline_mapped(Some("not json")));
        assert!(!deadline_mapped(None));
    }

    #[test]
    fn settings_from_a_controller_are_normalized() {
        let v = normalize_settings(&json(
            r#"{"thresholds":{"dueSoonDays":3.4,"staleDays":-1,"milestoneLagPct":250,"x":1},
                "stages":{"In Review":"qa","Done ":"done","Weird":"nope"},
                "testers":["Bob","bob"," ",7],"hidden":["Eve"],"hideUnassigned":true,"token":"x"}"#,
        ))
        .unwrap();
        assert_eq!(v["thresholds"], json(r#"{"dueSoonDays":3}"#));
        assert_eq!(v["stages"], json(r#"{"in review":"qa","done":"done"}"#));
        assert_eq!(v["testers"], json(r#"["bob"]"#));
        assert_eq!(v["hidden"], json(r#"["eve"]"#));
        assert_eq!(v["hideUnassigned"], true);
        assert!(v.get("token").is_none(), "unknown keys never stored");
        assert!(normalize_settings(&json("[]")).is_none());
    }

    #[test]
    fn a_fetch_error_crosses_as_a_code_only() {
        for (e, code) in [
            ("API rate limit exceeded for user acme", "rate_limited"),
            (
                "GitHub returned 401: Bad credentials (token ghp_SECRET)",
                "auth",
            ),
            ("no GitHub account linked to this project", "auth"),
            (
                "HTTP 404 https://api.github.com/orgs/acme/projects/1",
                "not_found",
            ),
            ("error sending request: operation timed out", "network"),
            ("unexpected response body: {\"secret\":1}", "failed"),
        ] {
            assert_eq!(error_code(e), code, "{e}");
        }
    }

    #[test]
    fn refreshes_are_single_flight_and_spaced() {
        let mut g = RefreshGate::default();
        let t0 = Instant::now();
        assert!(g.try_start(t0));
        assert!(!g.try_start(t0), "one at a time");
        g.finish();
        assert!(
            !g.try_start(t0 + Duration::from_secs(5)),
            "too soon after the last one"
        );
        assert!(g.try_start(t0 + REFRESH_MIN_INTERVAL + Duration::from_secs(1)));
        assert!(!g.try_start(t0 + REFRESH_MIN_INTERVAL * 5), "still running");
    }

    #[tokio::test]
    async fn board_projects_lists_linked_boards_only() {
        let db = crate::slack_threads::tests::memory_db().await;
        // The boards' GitHub account is beside the point here.
        sqlx::query("PRAGMA foreign_keys = OFF")
            .execute(&db)
            .await
            .unwrap();
        for (id, url, m) in [
            ("b1", "https://board/1", r#"{"deadlineFieldId":"D"}"#),
            ("b2", "https://board/2", "{}"),
        ] {
            sqlx::query("INSERT INTO github_boards (id, account_id, url, title, field_mappings, created_at) VALUES (?, 'a', ?, 't', ?, 'c')")
                .bind(id)
                .bind(url)
                .bind(m)
                .execute(&db)
                .await
                .unwrap();
        }
        // memory_db has p1 / p2 (no board); a third project stays without one.
        for (id, board) in [("p1", "b1"), ("p2", "b2")] {
            sqlx::query("UPDATE projects SET github_board_id = ? WHERE id = ?")
                .bind(board)
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p3', 'p3', '/tmp/radar-p3', 'c')")
            .execute(&db)
            .await
            .unwrap();
        let mut boards = board_projects(&db).await.unwrap();
        boards.sort_by(|a, b| a.project_id.cmp(&b.project_id));
        assert_eq!(
            boards,
            vec![
                RadarBoardWire {
                    project_id: "p1".into(),
                    deadline_mapped: true
                },
                RadarBoardWire {
                    project_id: "p2".into(),
                    deadline_mapped: false
                },
            ]
        );
    }

    #[test]
    fn a_huge_request_is_capped() {
        let covered: Vec<String> = (0..200).map(|i| i.to_string()).collect();
        let requested = covered.clone();
        assert_eq!(
            scope_projects(covered, Some(&requested)).len(),
            MAX_REQUESTED_PROJECTS
        );
    }
}
