//! Remote Control device sync (host feature
//! [`FEATURE_DEVICE_SYNC`](crate::remote::protocol::FEATURE_DEVICE_SYNC)): a browser driving
//! this Host can make it pull the latest data from another of the owner's online Devdy
//! desktops — list the devices, analyze, review conflicts, apply, discard — through the same
//! core as the desktop's Sync dialog (`crate::device_sync::commands`).
//!
//! Deliberately narrower than the desktop:
//! - only the categories in [`WEB_CATEGORIES`]; anything else ticked is refused on the Host
//!   with `desktop_only` (settings, MCP servers, VPS servers, accounts and secret notes decide
//!   what the Host executes or carry secrets). A plan is re-checked right before it applies,
//!   so a plan the desktop analysed with more categories cannot be applied from here;
//! - only a remembered key: the wire has no password field (an unknown field is refused as
//!   `malformed`), and a device without a remembered key gets `password_required`;
//! - a plan that still needs a project decision (ambiguous / name conflict / duplicate) is
//!   refused with `project_match_required`: matching stays on the desktop, as do the undo
//!   history and the account re-logins.
//!
//! The analysis and the apply take long (a pull, the write freeze), so they are acked at once
//! and answered later: [`StreamPayload::DeviceSyncProgress`] frames while they run, then one
//! [`StreamPayload::DeviceSyncResult`]. Errors are short codes only ([`wire_error`]); keys never
//! leave the Host (devices carry a `has_saved_key` boolean).

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::device_sync::apply::SyncReport;
use crate::device_sync::bundle::SyncCategories;
use crate::device_sync::commands as core;
use crate::device_sync::plan::{self, Plan, Side};
use crate::device_sync::project_match::MatchOutcome;
use crate::device_sync::transport::{self, Progress};
use crate::remote::audit;
use crate::remote::command::RejectReason;
use crate::remote::handler::{
    accept, command_ack, message_claim, reject, send_payload, HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, StreamPayload};

/// The actions, all under [`FEATURE_DEVICE_SYNC`](crate::remote::protocol::FEATURE_DEVICE_SYNC).
pub const ACTIONS: [&str; 4] = [
    "device_sync_devices",
    "device_sync_analyze",
    "device_sync_apply",
    "device_sync_discard",
];

pub fn is_action(action: &str) -> bool {
    ACTIONS.contains(&action)
}

/// Whether a session may run `action`: a sync changes Host-wide data, so only for a
/// `multi_run` Controller with the data screens.
pub fn permitted(action: &str, data: bool, multi_run: bool) -> bool {
    !is_action(action) || (data && multi_run)
}

/// The categories a browser may pull (UI keys, see `Category::key`).
pub const WEB_CATEGORIES: [&str; 5] = ["todos", "notes", "slackThreads", "skillsRules", "projects"];

/// The categories only the desktop may pull.
pub const DESKTOP_ONLY_CATEGORIES: [&str; 5] = [
    "secretNotes",
    "settings",
    "mcpServers",
    "vpsServers",
    "accounts",
];

/// Code of a category (or plan) only the desktop may sync.
pub const ERR_DESKTOP_ONLY: &str = "desktop_only";
/// Code of a plan that still needs a project decision (made on the desktop).
pub const ERR_PROJECT_MATCH_REQUIRED: &str = "project_match_required";
/// Code of any failure that is not one of the known short codes.
pub const ERR_SYNC_FAILED: &str = "sync_failed";

/// Codes that go to the browser as they are; anything else becomes [`ERR_SYNC_FAILED`].
const WIRE_CODES: [&str; 26] = [
    transport::ERR_WRONG_PASSWORD,
    transport::ERR_DEVICE_OFFLINE,
    transport::ERR_RATE_LIMITED,
    transport::ERR_BAD_REQUEST,
    transport::ERR_CHECKSUM,
    transport::ERR_TIMEOUT,
    transport::ERR_DISCONNECTED,
    transport::ERR_PROTOCOL,
    transport::ERR_SOURCE_FAILED,
    transport::ERR_TOO_LARGE,
    transport::ERR_BUNDLE_CORRUPT,
    transport::ERR_BUNDLE_VERSION,
    transport::ERR_RELAY_UNREACHABLE,
    transport::ERR_RELAY_AUTH,
    transport::ERR_RELAY_UNSUPPORTED,
    "relay_not_configured",
    "busy",
    core::ERR_SAVED_KEY_REJECTED,
    core::ERR_PASSWORD_REQUIRED,
    core::ERR_PLAN_EXPIRED,
    crate::sync_freeze::ERR_SYNC_IN_PROGRESS,
    ERR_DESKTOP_ONLY,
    ERR_PROJECT_MATCH_REQUIRED,
    ERR_SYNC_FAILED,
    "malformed",
    "not_found",
];

/// The short code a failure goes to the browser as: never raw text (paths, SQL, provider
/// messages stay in the Host's log).
pub fn wire_error(error: &str) -> &'static str {
    let e = error.trim();
    WIRE_CODES
        .iter()
        .copied()
        .find(|c| *c == e)
        .unwrap_or(ERR_SYNC_FAILED)
}

/// What a device sync command carries in its `sync` object. No password field: a remote pull
/// only ever uses the key this Host remembers.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncCmdWire {
    #[serde(default)]
    pub device_id: Option<String>,
    /// The source's name as the device list shows it (display only).
    #[serde(default)]
    pub alias: Option<String>,
    /// Ticked category keys (see [`WEB_CATEGORIES`]).
    #[serde(default)]
    pub categories: Option<Vec<String>>,
    #[serde(default)]
    pub plan_id: Option<String>,
    /// Conflict id → `a` (the other machine's copy) / `b` (this machine's).
    #[serde(default)]
    pub choices: Option<HashMap<String, Side>>,
}

/// One online device as the browser sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSyncDeviceWire {
    pub device_id: String,
    pub alias: String,
    pub app_version: String,
    /// This Host remembers that device's key: a pull from it can start here.
    pub has_saved_key: bool,
}

const MAX_ID: usize = 128;
const MAX_ALIAS: usize = 64;
const MAX_CHOICES: usize = 10_000;
const MAX_CONFLICT_ID: usize = 1024;

/// An id from the browser: 1..=128 characters of `[A-Za-z0-9_-]`.
fn valid_id(raw: Option<&str>) -> Result<String, RejectReason> {
    let s = raw.map(str::trim).unwrap_or_default();
    if s.is_empty()
        || s.len() > MAX_ID
        || !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(RejectReason::Malformed);
    }
    Ok(s.to_string())
}

/// The `sync` object of a command, or `malformed` (absent, not an object, unknown field —
/// a `password` included).
pub fn parse_wire(raw: Option<&serde_json::Value>) -> Result<SyncCmdWire, RejectReason> {
    let v = raw.ok_or(RejectReason::Malformed)?;
    serde_json::from_value(v.clone()).map_err(|_| RejectReason::Malformed)
}

/// Why a category list is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryRefusal {
    /// Empty, unknown key, or not a list.
    Malformed,
    /// A desktop-only category is ticked.
    DesktopOnly,
}

/// The categories a browser ticked, as the pull takes them: only [`WEB_CATEGORIES`];
/// any [`DESKTOP_ONLY_CATEGORIES`] → `DesktopOnly`, an unknown key or none → `Malformed`.
pub fn web_categories(keys: &[String]) -> Result<SyncCategories, CategoryRefusal> {
    if keys.is_empty() {
        return Err(CategoryRefusal::Malformed);
    }
    let mut c = SyncCategories::default();
    for k in keys {
        let k = k.as_str();
        if DESKTOP_ONLY_CATEGORIES.contains(&k) {
            return Err(CategoryRefusal::DesktopOnly);
        }
        if !WEB_CATEGORIES.contains(&k) {
            return Err(CategoryRefusal::Malformed);
        }
        match k {
            "todos" => c.todos = true,
            "notes" => c.notes = true,
            "slackThreads" => c.slack_threads = true,
            "skillsRules" => c.skills_rules = true,
            "projects" => c.projects = true,
            _ => return Err(CategoryRefusal::Malformed),
        }
    }
    Ok(c)
}

/// Whether `c` ticks only categories a browser may pull.
pub fn web_allowed(c: &SyncCategories) -> bool {
    !(c.secret_notes || c.settings || c.mcp_servers || c.vps_servers || c.accounts)
}

/// A source project the user must still match by hand (the desktop's "unresolved").
pub fn needs_project_choice(outcome: &MatchOutcome) -> bool {
    matches!(
        outcome,
        MatchOutcome::Ambiguous { .. }
            | MatchOutcome::NameConflict { .. }
            | MatchOutcome::Duplicate { .. }
    )
}

/// Why a plan cannot be applied from a browser, if it cannot.
fn plan_refusal(p: &Plan) -> Option<&'static str> {
    if !web_allowed(&p.ticked) || !web_allowed(&p.cats) {
        return Some(ERR_DESKTOP_ONLY);
    }
    if p
        .projects
        .views()
        .iter()
        .any(|v| needs_project_choice(&v.outcome))
    {
        return Some(ERR_PROJECT_MATCH_REQUIRED);
    }
    None
}

/// Report line params holding free text (provider / OS / SQL messages): emptied before the
/// report goes to the browser, which shows "details on the desktop app" instead.
const FREE_TEXT_PARAMS: [&str; 3] = ["error", "message", "detail"];

/// The report as the browser gets it: counts and warning codes as they are, free-text params
/// emptied (the desktop's undo history keeps the full report).
pub fn web_report(mut report: SyncReport) -> SyncReport {
    for w in &mut report.warnings {
        for k in FREE_TEXT_PARAMS {
            if let Some(v) = w.params.get_mut(k) {
                v.clear();
            }
        }
    }
    report
}

/// The browser's choices, bounded.
fn valid_choices(raw: Option<HashMap<String, Side>>) -> Result<HashMap<String, Side>, RejectReason> {
    let choices = raw.unwrap_or_default();
    if choices.len() > MAX_CHOICES
        || choices
            .keys()
            .any(|k| k.is_empty() || k.len() > MAX_CONFLICT_ID)
    {
        return Err(RejectReason::Malformed);
    }
    Ok(choices)
}

// ---- Dispatch ----------------------------------------------------------------

/// Run one device sync action (already allow-listed, rate-limited and flag-gated). Not under
/// the shared write freeze: applying takes the exclusive one itself.
pub(crate) async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    if !permitted(action, ctx.data, ctx.multi_run) {
        return refuse(ctx, cmd, RejectReason::NotAllowed, None).await;
    }
    let wire = match parse_wire(cmd.sync.as_ref()) {
        Ok(w) => w,
        Err(reason) => return refuse(ctx, cmd, reason, None).await,
    };
    match action {
        "device_sync_devices" => devices(ctx, cmd).await,
        "device_sync_analyze" => analyze(ctx, cmd, wire).await,
        "device_sync_apply" => apply(ctx, cmd, wire).await,
        "device_sync_discard" => match valid_id(wire.plan_id.as_deref()) {
            Ok(id) => {
                core::discard(&id);
                done(ctx, cmd).await;
            }
            Err(reason) => refuse(ctx, cmd, reason, None).await,
        },
        _ => refuse(ctx, cmd, RejectReason::NotAllowed, None).await,
    }
}

/// Acked at once; the list (or a code) follows as a `device_sync_devices` frame.
async fn devices(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    done(ctx, cmd).await;
    let weak = Arc::downgrade(ctx);
    let db = ctx.db.clone();
    tokio::spawn(async move {
        let last = core::last_sync(&db).await;
        let listed = core::list_devices(&db).await;
        let saved = core::saved_key_ids().await;
        let Some(ctx) = weak.upgrade() else { return };
        let payload = match listed {
            Ok(list) => StreamPayload::DeviceSyncDevices {
                ok: true,
                devices: list
                    .into_iter()
                    .map(|d| DeviceSyncDeviceWire {
                        has_saved_key: saved.contains(&d.device_id),
                        device_id: d.device_id,
                        alias: d.alias,
                        app_version: d.app_version,
                    })
                    .collect(),
                last,
                error: None,
            },
            Err(e) => {
                tracing::debug!(event = "remote_device_sync_list_failed", error = %e);
                StreamPayload::DeviceSyncDevices {
                    ok: false,
                    devices: Vec::new(),
                    last,
                    error: Some(wire_error(&e).to_string()),
                }
            }
        };
        send_payload(&ctx, payload).await;
    });
}

async fn analyze(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload, wire: SyncCmdWire) {
    let request_id = match valid_id(cmd.request_id.as_deref()) {
        Ok(r) => r,
        Err(reason) => return refuse(ctx, cmd, reason, None).await,
    };
    let device_id = match valid_id(wire.device_id.as_deref()) {
        Ok(d) => d,
        Err(reason) => return refuse(ctx, cmd, reason, None).await,
    };
    let categories = match web_categories(wire.categories.as_deref().unwrap_or_default()) {
        Ok(c) => c,
        Err(CategoryRefusal::Malformed) => {
            return refuse(ctx, cmd, RejectReason::Malformed, None).await
        }
        Err(CategoryRefusal::DesktopOnly) => {
            return refuse(ctx, cmd, RejectReason::NotAllowed, Some(ERR_DESKTOP_ONLY)).await
        }
    };
    let alias = wire
        .alias
        .map(|a| a.trim().chars().take(MAX_ALIAS).collect::<String>());
    // Only a remembered key: without one the desktop must sync once first.
    if !core::saved_key_ids().await.contains(&device_id) {
        return refuse(
            ctx,
            cmd,
            RejectReason::ActionFailed,
            Some(core::ERR_PASSWORD_REQUIRED),
        )
        .await;
    }
    done(ctx, cmd).await;
    let weak = Arc::downgrade(ctx);
    let (app, db, room) = (ctx.app.clone(), ctx.db.clone(), ctx.room_id.clone());
    tokio::spawn(async move {
        let (emit, forwarder) = progress_forwarder(weak.clone(), request_id.clone());
        let out = core::analyze(
            &app,
            &db,
            &device_id,
            &categories,
            None,
            true,
            alias,
            &emit,
        )
        .await;
        drop(emit);
        let _ = forwarder.await;
        let out = out.and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string()));
        finish(&db, &room, "device_sync_analyze", out.as_ref().err()).await;
        let Some(ctx) = weak.upgrade() else { return };
        send_payload(&ctx, result("analyze", request_id, out, true)).await;
    });
}

async fn apply(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload, wire: SyncCmdWire) {
    let request_id = match valid_id(cmd.request_id.as_deref()) {
        Ok(r) => r,
        Err(reason) => return refuse(ctx, cmd, reason, None).await,
    };
    let plan_id = match valid_id(wire.plan_id.as_deref()) {
        Ok(p) => p,
        Err(reason) => return refuse(ctx, cmd, reason, None).await,
    };
    let choices = match valid_choices(wire.choices) {
        Ok(c) => c,
        Err(reason) => return refuse(ctx, cmd, reason, None).await,
    };
    // Checked again right before applying (the plan may change meanwhile on the desktop).
    match plan::peek_plan(&plan_id, plan_refusal) {
        None => {
            return refuse(
                ctx,
                cmd,
                RejectReason::NotFound,
                Some(core::ERR_PLAN_EXPIRED),
            )
            .await
        }
        Some(Some(code)) => return refuse(ctx, cmd, RejectReason::NotAllowed, Some(code)).await,
        Some(None) => {}
    }
    // One apply per `client_msg_id`: a re-send is acked as a duplicate, never applied twice.
    let key = cmd.client_msg_id.clone();
    if let Some(k) = key.as_deref() {
        if message_claim(ctx, cmd, k).await != crate::remote::command::MessageClaim::Fresh {
            return;
        }
    }
    done(ctx, cmd).await;
    if let Some(k) = key.as_deref() {
        ctx.idem.lock().await.finish_message(k, true);
    }
    let weak = Arc::downgrade(ctx);
    let (app, db, room) = (ctx.app.clone(), ctx.db.clone(), ctx.room_id.clone());
    tokio::spawn(async move {
        let (emit, forwarder) = progress_forwarder(weak.clone(), request_id.clone());
        let check = |p: &Plan| plan_refusal(p).map_or(Ok(()), |c| Err(c.to_string()));
        let out = core::apply(&app, &db, plan_id, choices, &check, &emit).await;
        drop(emit);
        let _ = forwarder.await;
        let out = out.and_then(|r| serde_json::to_value(web_report(r)).map_err(|e| e.to_string()));
        finish(&db, &room, "device_sync_apply", out.as_ref().err()).await;
        let Some(ctx) = weak.upgrade() else { return };
        send_payload(&ctx, result("apply", request_id, out, false)).await;
    });
}

/// An emitter that forwards progress to the browser as `device_sync_progress` frames (bursts
/// coalesced to the latest), and the task doing it: drop the emitter, then await the task, so
/// every progress frame goes out before the result.
fn progress_forwarder(
    weak: std::sync::Weak<HandlerCtx>,
    request_id: String,
) -> (
    impl Fn(Progress) + Send + Sync,
    tokio::task::JoinHandle<()>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Progress>();
    let task = tokio::spawn(async move {
        while let Some(mut p) = rx.recv().await {
            while let Ok(next) = rx.try_recv() {
                p = next;
            }
            let Some(ctx) = weak.upgrade() else { continue };
            send_payload(&ctx, progress_frame(&request_id, p)).await;
        }
    });
    let emit = move |p: Progress| {
        let _ = tx.send(p);
    };
    (emit, task)
}

fn progress_frame(request_id: &str, p: Progress) -> StreamPayload {
    let phase = serde_json::to_value(p.phase)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    StreamPayload::DeviceSyncProgress {
        request_id: request_id.to_string(),
        phase,
        received: p.received,
        total: p.total,
    }
}

/// The `device_sync_result` of an analysis (`plan`) or an apply (`report`); a failure carries
/// a short code only.
pub fn result(
    op: &str,
    request_id: String,
    out: Result<serde_json::Value, String>,
    is_plan: bool,
) -> StreamPayload {
    match out {
        Ok(v) => StreamPayload::DeviceSyncResult {
            request_id,
            op: op.to_string(),
            ok: true,
            plan: is_plan.then(|| v.clone()),
            report: (!is_plan).then_some(v),
            error: None,
        },
        Err(e) => StreamPayload::DeviceSyncResult {
            request_id,
            op: op.to_string(),
            ok: false,
            plan: None,
            report: None,
            error: Some(wire_error(&e).to_string()),
        },
    }
}

/// Audit how a started analysis / apply ended (its start was audited as accepted).
async fn finish(db: &crate::db::Db, room: &str, action: &str, error: Option<&String>) {
    let (result, reason) = match error {
        None => (audit::RESULT_ACCEPTED, Some("completed")),
        Some(e) => {
            tracing::warn!(event = "remote_device_sync_failed", action = %action, error = %e);
            (audit::RESULT_REJECTED, Some(wire_error(e)))
        }
    };
    audit::audit(db, None, Some(room), None, action, result, reason).await;
}

async fn done(ctx: &HandlerCtx, cmd: &CmdPayload) {
    accept(ctx, &cmd.action, None, None).await;
    command_ack(ctx, cmd, true, None).await;
}

/// Audited as `reason`, acked with `code` (default: the reason's own code).
async fn refuse(ctx: &HandlerCtx, cmd: &CmdPayload, reason: RejectReason, code: Option<&str>) {
    reject(ctx, &cmd.action, None, reason).await;
    command_ack(ctx, cmd, false, Some(code.unwrap_or(reason.as_str()))).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn keys(k: &[&str]) -> Vec<String> {
        k.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_web_categories_pass_the_host_guard() {
        let c = web_categories(&keys(&WEB_CATEGORIES)).unwrap();
        assert!(c.todos && c.notes && c.slack_threads && c.skills_rules && c.projects);
        assert!(web_allowed(&c));
        assert!(!c.settings && !c.accounts && !c.secret_notes && !c.mcp_servers && !c.vps_servers);
        for k in DESKTOP_ONLY_CATEGORIES {
            assert_eq!(
                web_categories(&keys(&["todos", k])).map(|_| ()),
                Err(CategoryRefusal::DesktopOnly),
                "{k}"
            );
        }
        assert_eq!(
            web_categories(&[]).map(|_| ()),
            Err(CategoryRefusal::Malformed)
        );
        assert_eq!(
            web_categories(&keys(&["todos", "everything"])).map(|_| ()),
            Err(CategoryRefusal::Malformed)
        );
        // Every category the desktop knows is either web or desktop-only.
        for c in crate::device_sync::items::Category::ALL {
            let k = c.key();
            assert!(
                WEB_CATEGORIES.contains(&k) ^ DESKTOP_ONLY_CATEGORIES.contains(&k),
                "{k}"
            );
        }
    }

    #[test]
    fn a_plan_with_desktop_only_categories_is_not_web_allowed() {
        for f in [
            |c: &mut SyncCategories| c.settings = true,
            |c: &mut SyncCategories| c.mcp_servers = true,
            |c: &mut SyncCategories| c.vps_servers = true,
            |c: &mut SyncCategories| c.accounts = true,
            |c: &mut SyncCategories| c.secret_notes = true,
        ] {
            let mut c = SyncCategories {
                todos: true,
                ..Default::default()
            };
            f(&mut c);
            assert!(!web_allowed(&c));
        }
    }

    #[test]
    fn unresolved_project_matches_block_a_web_apply() {
        assert!(needs_project_choice(&MatchOutcome::Ambiguous {
            candidates: vec!["a".into()]
        }));
        assert!(needs_project_choice(&MatchOutcome::NameConflict {
            candidate: "a".into()
        }));
        assert!(needs_project_choice(&MatchOutcome::Duplicate {
            candidate: "a".into()
        }));
        assert!(!needs_project_choice(&MatchOutcome::Mapped { id: "a".into() }));
        assert!(!needs_project_choice(&MatchOutcome::Repo { id: "a".into() }));
        assert!(!needs_project_choice(&MatchOutcome::Skipped));
    }

    #[test]
    fn the_wire_takes_no_password_and_parses_choices() {
        let w = parse_wire(Some(&json!({
            "device_id": "dev-b", "alias": "mac", "categories": ["todos"],
        })))
        .unwrap();
        assert_eq!(w.device_id.as_deref(), Some("dev-b"));
        assert_eq!(w.categories.unwrap(), vec!["todos".to_string()]);
        // A password (or any unknown field) is refused, never read.
        for extra in ["password", "remember", "psk"] {
            assert_eq!(
                parse_wire(Some(&json!({ "device_id": "dev-b", extra: "x" }))).map(|_| ()),
                Err(RejectReason::Malformed),
                "{extra}"
            );
        }
        assert_eq!(parse_wire(None).map(|_| ()), Err(RejectReason::Malformed));
        let w = parse_wire(Some(&json!({
            "plan_id": "p1", "choices": { "todos/x": "a", "notes/y": "b" },
        })))
        .unwrap();
        let c = valid_choices(w.choices).unwrap();
        assert_eq!(c.get("todos/x"), Some(&Side::A));
        assert_eq!(c.get("notes/y"), Some(&Side::B));
        assert_eq!(
            parse_wire(Some(&json!({ "choices": { "todos/x": "c" } }))).map(|_| ()),
            Err(RejectReason::Malformed)
        );
        // The whole command parses with a `sync` object.
        let cmd: CmdPayload = serde_json::from_value(json!({
            "action": "device_sync_analyze", "request_id": "r1",
            "sync": { "device_id": "dev-b", "categories": ["notes"] },
        }))
        .unwrap();
        assert!(parse_wire(cmd.sync.as_ref()).is_ok());
    }

    #[test]
    fn ids_are_validated() {
        assert_eq!(valid_id(Some("dev-B_1")), Ok("dev-B_1".into()));
        for bad in ["", "  ", "a b", "../x", "x;y"] {
            assert_eq!(valid_id(Some(bad)), Err(RejectReason::Malformed), "{bad}");
        }
        assert_eq!(valid_id(None), Err(RejectReason::Malformed));
        assert_eq!(
            valid_id(Some(&"x".repeat(MAX_ID + 1))),
            Err(RejectReason::Malformed)
        );
    }

    #[test]
    fn errors_go_out_as_short_codes_only() {
        assert_eq!(wire_error("device_offline"), "device_offline");
        assert_eq!(wire_error("saved_password_rejected"), "saved_password_rejected");
        assert_eq!(wire_error("password_required"), "password_required");
        assert_eq!(wire_error("busy"), "busy");
        assert_eq!(wire_error("keychain: denied for /Users/x"), ERR_SYNC_FAILED);
        assert_eq!(
            wire_error("error returned from database: no such table"),
            ERR_SYNC_FAILED
        );
        let StreamPayload::DeviceSyncResult { error, plan, .. } =
            result("analyze", "r1".into(), Err("raw text /tmp/x".into()), true)
        else {
            panic!()
        };
        assert_eq!(error.as_deref(), Some(ERR_SYNC_FAILED));
        assert!(plan.is_none());
        let StreamPayload::DeviceSyncResult {
            ok, report, plan, ..
        } = result("apply", "r1".into(), Ok(json!({ "counts": {} })), false)
        else {
            panic!()
        };
        assert!(ok && plan.is_none() && report.is_some());
    }

    #[test]
    fn report_warnings_lose_their_free_text() {
        use crate::device_sync::bundle::SyncWarning;
        let mut r = SyncReport::default();
        r.warnings.push(SyncWarning::new(
            "item_failed",
            &[("section", "notes"), ("name", "n1"), ("error", "sqlite: /Users/x/db locked")],
        ));
        r.warnings.push(SyncWarning::other("keychain: secret xyz"));
        r.warnings.push(SyncWarning::new(
            "project_folder_missing",
            &[("project", "p"), ("path", "/work/p")],
        ));
        let w = web_report(r).warnings;
        assert_eq!(w[0].params["error"], "");
        assert_eq!(w[0].params["name"], "n1");
        assert_eq!(w[1].params["message"], "");
        assert_eq!(w[2].params["path"], "/work/p");
    }

    #[test]
    fn device_sync_needs_multi_run_and_data() {
        for a in ACTIONS {
            assert!(!permitted(a, true, false), "{a}");
            assert!(!permitted(a, false, true), "{a}");
            assert!(permitted(a, true, true), "{a}");
        }
        assert!(permitted("list_runs", false, false));
    }

    #[test]
    fn devices_carry_only_a_saved_key_flag() {
        let v = serde_json::to_value(StreamPayload::DeviceSyncDevices {
            ok: true,
            devices: vec![DeviceSyncDeviceWire {
                device_id: "dev-b".into(),
                alias: "mac".into(),
                app_version: "1.0".into(),
                has_saved_key: true,
            }],
            last: None,
            error: None,
        })
        .unwrap();
        assert_eq!(v["kind"], "device_sync_devices");
        assert_eq!(v["devices"][0]["has_saved_key"], true);
        let keys: Vec<&String> = v["devices"][0].as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 4);
    }
}
