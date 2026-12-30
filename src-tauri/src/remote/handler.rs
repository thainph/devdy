//! Command orchestration: turn a decrypted Controller command into a call to
//! the existing internal run logic, enforcing every security rule and auditing
//! the outcome (FR-007/008/009, BR-008/009/011/016/017).
//!
//! The PURE rules live in [`crate::remote::command`] (allow-list, decision map,
//! idempotency, rate limit) and are unit-tested there. This module wires them
//! to real I/O:
//!   - allow-list gate (AC-12)
//!   - rate-limit 30/min (AC-18)
//!   - `respond_permission`: explicit-scope decisions + idempotency (AC-10/AC-17)
//!   - `start_run`: permission mode FORCED to default (AC-11)
//!   - `cancel_run`, `send_chat_message`, `request_history`
//!
//! Every path (accepted or rejected) writes exactly one audit row (AC-14).

use crate::db::Db;
use crate::remote::agent::{now_unix, IdleClock, IDLE_TTL_SECS};
use crate::remote::audit;
use crate::remote::command::{
    data_action_permitted, focus_action_permitted, handoff_action_permitted, is_allowed_action,
    is_conductor_action, is_data_action, is_file_ops_action, is_focus_action, is_handoff_action,
    is_mention_action, is_pr_action, is_process_action, is_push_action, is_radar_action,
    is_run_action, is_slack_action, map_remote_decision, mention_action_permitted,
    pr_action_permitted, process_action_permitted, push_action_permitted, radar_action_permitted,
    run_action_permitted, slack_action_permitted, CommandRateLimiter, IdempotencyGuard,
    MessageClaim, RejectReason,
};
use crate::remote::forwarder::{
    replay_history, replay_history_page, run_log_path, send_engine_model_options, send_plan_usage,
    send_project_file_list, send_project_list, send_run_list, send_saved_prompt_list,
    send_slash_command_list, SeqCounter,
};
use crate::remote::outbound::OutboundTx;
use crate::remote::protocol::{
    CmdPayload, Envelope, FrameType, ImageAttachmentWire, StreamPayload,
};
use crate::remote::{FocusRun, RunSubscriptions};
use crate::runs::{BrokerApprovals, RunRegistry};
use remote_e2e::Session;
use serde::Serialize;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex as TokioMutex;

/// Payload for the `run:permission_resolved:<run_id>` Tauri event (FIX-B). Lets
/// the desktop UI drop a prompt from its queue when a remote Controller answered.
#[derive(Debug, Clone, Serialize)]
struct PermissionResolved {
    request_id: String,
    /// `allow` / `deny` when the Controller chose Always: the desktop stores
    /// the standing per-project choice exactly as its own Always buttons do.
    #[serde(skip_serializing_if = "Option::is_none")]
    remember: Option<&'static str>,
    /// The request's tool, so the desktop can store that choice even when its
    /// own copy of the prompt is gone (never queued, or already dropped).
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_name: Option<String>,
}

/// Whether an Always answer for `tool` can become a standing per-tool choice on
/// the desktop. Mirrors `liveRuns.ts`: MCP (server-wide), AskUserQuestion and
/// ExitPlanMode always reach the user; a broker prompt is once-only.
pub(crate) fn remember_applies(tool: &str, once_only: bool) -> bool {
    !once_only && !matches!(tool, "MCP" | "AskUserQuestion" | "ExitPlanMode")
}

/// Whether an Always answer must be refused: a broker prompt, or a pending
/// request (`(tool, once_only)`) whose tool Always does not apply to. An
/// unknown request is left to `respond_permission_inner` to settle.
fn remember_refused(broker: bool, pending: Option<(&str, bool)>) -> bool {
    broker || pending.is_some_and(|(tool, once_only)| !remember_applies(tool, once_only))
}

/// Everything a handler needs to execute a command and reply on the room.
pub struct HandlerCtx {
    pub app: AppHandle,
    pub db: Db,
    pub registry: RunRegistry,
    pub broker_approvals: BrokerApprovals,
    pub session: Arc<Session>,
    pub room_id: String,
    /// The run the session link was minted for. Always subscribed, and the only
    /// run a legacy (non-`multi_run`) Controller may touch.
    pub initial_run_id: String,
    /// Whether the Controller can drive runs beyond `initial_run_id`
    /// ([`FEATURE_MULTI_RUN`]).
    pub multi_run: bool,
    /// Runs whose live transcript is being streamed. Shared with the forwarder.
    pub subscriptions: RunSubscriptions,
    /// The run the Controller is currently viewing; surfaced to the desktop UI
    /// so it can show WHERE the phone is.
    pub focus_run_id: FocusRun,
    /// Outbound channel to the relay (for notices / history replay).
    pub out: OutboundTx,
    pub seq: Arc<SeqCounter>,
    /// Per-Controller state, shared across commands within a room.
    pub rate: Arc<TokioMutex<CommandRateLimiter>>,
    pub idem: Arc<TokioMutex<IdempotencyGuard>>,
    /// Sliding idle deadline (Unix secs). Bumped on each accepted command.
    pub idle: IdleClock,
    /// The Controller manages todos / notes / project switches ([`FEATURE_DATA`]).
    ///
    /// [`FEATURE_DATA`]: crate::remote::protocol::FEATURE_DATA
    pub data: bool,
    /// The Controller edits the Focus settings ([`FEATURE_FOCUS`]).
    ///
    /// [`FEATURE_FOCUS`]: crate::remote::protocol::FEATURE_FOCUS
    pub focus: bool,
    /// The Controller manages Web Push ([`FEATURE_PUSH`]).
    ///
    /// [`FEATURE_PUSH`]: crate::remote::protocol::FEATURE_PUSH
    pub push: bool,
    /// The Controller browses the PR inbox and starts reviews ([`FEATURE_PR`]).
    ///
    /// [`FEATURE_PR`]: crate::remote::protocol::FEATURE_PR
    pub pr: bool,
    /// The Controller may rename, pin, delete, rerun or mark-unread runs
    /// ([`FEATURE_RUN_ACTIONS`]).
    ///
    /// [`FEATURE_RUN_ACTIONS`]: crate::remote::protocol::FEATURE_RUN_ACTIONS
    pub run_actions: bool,
    /// The Controller can create a cross-engine handoff run ([`FEATURE_HANDOFF`]).
    ///
    /// [`FEATURE_HANDOFF`]: crate::remote::protocol::FEATURE_HANDOFF
    pub handoff: bool,
    /// The Controller can read Delivery Radar snapshots ([`FEATURE_RADAR`]).
    ///
    /// [`FEATURE_RADAR`]: crate::remote::protocol::FEATURE_RADAR
    pub radar: bool,
    /// The Controller browses GitHub mentions and starts sessions
    /// ([`FEATURE_MENTIONS`]).
    ///
    /// [`FEATURE_MENTIONS`]: crate::remote::protocol::FEATURE_MENTIONS
    pub mentions: bool,
    /// The Controller browses and replies to Slack threads ([`FEATURE_SLACK`]).
    ///
    /// [`FEATURE_SLACK`]: crate::remote::protocol::FEATURE_SLACK
    pub slack: bool,
    /// The Controller wants Slack changes pushed live
    /// ([`FEATURE_SLACK_LIVE`]; only with `slack`).
    ///
    /// [`FEATURE_SLACK_LIVE`]: crate::remote::protocol::FEATURE_SLACK_LIVE
    pub slack_live: bool,
    /// What this Controller looks at in Slack (list query, open thread), so a
    /// live push re-sends what it shows ([`crate::remote::slack`]).
    pub slack_view: std::sync::Mutex<crate::remote::slack::SlackView>,
    /// The Controller lists and stops background processes ([`FEATURE_PROCESSES`]).
    ///
    /// [`FEATURE_PROCESSES`]: crate::remote::protocol::FEATURE_PROCESSES
    pub processes: bool,
    /// Tags the push subscriptions this session makes, so ending or kicking
    /// it drops them ([`crate::remote::push::session_tag`]).
    pub push_session_tag: String,
    /// The live todo list of a `data` + `focus` session; dropped (unlisten
    /// + abort) with the context ([`crate::remote::focus::start_live_todos`]).
    pub live_todos: std::sync::OnceLock<crate::remote::focus::LiveTodos>,
    /// Re-pushes the run / project lists when the desktop changes them; dropped
    /// with the context ([`crate::remote::live_lists::start_live_lists`]).
    pub live_lists: std::sync::OnceLock<crate::remote::live_lists::LiveLists>,
    /// Re-pushes the PR inbox after every fetch; dropped with the context
    /// ([`crate::remote::pr::start_live_pr_inbox`]).
    pub live_pr: std::sync::OnceLock<crate::remote::pr::LivePrInbox>,
    /// Re-pushes the My PRs list after every fetch; lazily started on the
    /// first `my_prs_list` / `my_prs_refresh` call, dropped with the context
    /// ([`crate::remote::pr::LiveMyPrs`]).
    pub live_my_prs: std::sync::OnceLock<crate::remote::pr::LiveMyPrs>,
    /// Re-pushes the worker lists of the conductors this Controller listed;
    /// started on the first list, dropped with the context
    /// ([`crate::remote::conductor_workers::LiveConductorWorkers`]).
    pub live_conductor: std::sync::OnceLock<crate::remote::conductor_workers::LiveConductorWorkers>,
    /// Re-pushes GitHub mentions after every fetch; dropped with the context
    /// ([`crate::remote::mentions::start_live_mentions`]).
    pub live_mentions: std::sync::OnceLock<crate::remote::mentions::LiveMentions>,
    /// Re-pushes the Slack list / open thread / job progress; dropped with the
    /// context ([`crate::remote::slack::start_live_slack`]).
    pub live_slack: std::sync::OnceLock<crate::remote::slack::LiveSlack>,
}

impl HandlerCtx {
    /// Slide the idle window forward (only on an accepted inbound command, never
    /// on forwarded output). Also refreshes the persisted session credential so
    /// a reconnect within the idle window skips the OTP.
    fn slide_idle(&self) {
        let deadline = now_unix() + IDLE_TTL_SECS;
        // Persisting hits the Keychain, so only write when the deadline moved
        // meaningfully.
        let prev = self.idle.load(Ordering::SeqCst);
        self.idle.store(deadline, Ordering::SeqCst);
        if deadline.saturating_sub(prev) < 60 {
            return;
        }
        // The Keychain is blocking I/O: keep it off the async workers.
        let run_id = self.initial_run_id.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Some(mut cred) = crate::secrets::get_remote_session() {
                // The credential is per SESSION, keyed by the link's run.
                if cred.run_id == run_id {
                    cred.idle_expires_at = deadline;
                    let _ = crate::secrets::set_remote_session(&cred);
                }
            }
        });
    }

    /// `None` for a multi-run Controller (list every run), otherwise the single
    /// run a legacy Controller is allowed to see.
    pub(crate) fn list_filter(&self) -> Option<&str> {
        if self.multi_run {
            None
        } else {
            Some(&self.initial_run_id)
        }
    }

    /// The run a run-scoped read applies to: what the command named, else the
    /// run the Controller is currently viewing, else the linked run.
    pub(super) async fn target_run(&self, cmd: &CmdPayload) -> String {
        if let Some(rid) = cmd.run_id.clone().filter(|r| !r.trim().is_empty()) {
            return rid;
        }
        if let Some(focus) = self.focus_run_id.lock().await.clone() {
            return focus;
        }
        self.initial_run_id.clone()
    }

    /// Whether this session may act on `run_id` at all.
    pub(super) async fn may_touch(&self, run_id: &str) -> bool {
        if self.multi_run {
            // Device approval is the trust boundary (SRS BR-005 v1.1): any run
            // the Host actually has is fair game.
            return run_exists(&self.db, run_id).await;
        }
        run_id == self.initial_run_id
    }
}

/// Locate a run's persisted log via its project path (INT-004). `None` when the
/// run (or its project) is unknown.
pub(super) async fn resolve_run_log(db: &Db, run_id: &str) -> Option<std::path::PathBuf> {
    let project_path: Option<String> = sqlx::query_scalar(
        "SELECT p.path FROM runs r JOIN projects p ON p.id = r.project_id WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    Some(run_log_path(&project_path?, run_id))
}

/// Whether `run_id` names a real run on this Host.
async fn run_exists(db: &Db, run_id: &str) -> bool {
    sqlx::query("SELECT 1 FROM runs WHERE id = ? LIMIT 1")
        .bind(run_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .is_some()
}

/// Send a plaintext-kind notice (sealed) back to the Controller.
async fn notice(ctx: &HandlerCtx, run_id: Option<String>, text: &str) {
    let payload = StreamPayload::Notice {
        run_id,
        text: text.to_string(),
    };
    if let Ok(json) = serde_json::to_vec(&payload) {
        let cipher = ctx.session.seal(&json);
        let env = Envelope::data(FrameType::Stream, &ctx.room_id, cipher, ctx.seq.next());
        let _ = ctx.out.send(env);
    }
}

pub(super) async fn send_payload(ctx: &HandlerCtx, payload: StreamPayload) {
    if let Ok(json) = serde_json::to_vec(&payload) {
        let cipher = ctx.session.seal(&json);
        let env = Envelope::data(FrameType::Stream, &ctx.room_id, cipher, ctx.seq.next());
        let _ = ctx.out.send(env);
    }
}

pub(super) async fn command_ack(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    accepted: bool,
    reason: Option<&str>,
) {
    command_ack_for(ctx, cmd, accepted, reason, None).await;
}

/// [`command_ack`] that also names the run the command created.
pub(super) async fn command_ack_for(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    accepted: bool,
    reason: Option<&str>,
    run_id: Option<String>,
) {
    send_command_ack(ctx, cmd, accepted, reason, run_id, None, None).await;
}

/// An accepted ack naming the todo / note a data action created.
pub(super) async fn command_ack_item(ctx: &HandlerCtx, cmd: &CmdPayload, item_id: Option<String>) {
    send_command_ack(ctx, cmd, true, None, None, item_id, None).await;
}

/// An accepted ack saying how many things the command changed.
pub(super) async fn command_ack_count(ctx: &HandlerCtx, cmd: &CmdPayload, count: u64) {
    send_command_ack(ctx, cmd, true, None, None, None, Some(count)).await;
}

async fn send_command_ack(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    accepted: bool,
    reason: Option<&str>,
    run_id: Option<String>,
    item_id: Option<String>,
    count: Option<u64>,
) {
    let Some(command_id) = cmd.command_id.clone() else {
        return;
    };
    send_payload(
        ctx,
        StreamPayload::CommandAck {
            command_id,
            action: cmd.action.clone(),
            accepted,
            reason: reason.map(str::to_string),
            run_id,
            item_id,
            count,
        },
    )
    .await;
}

async fn permission_resolved(
    ctx: &HandlerCtx,
    run_id: String,
    request_id: String,
    accepted: bool,
    reason: Option<&str>,
) {
    permission_resolved_full(ctx, run_id, request_id, accepted, reason, None).await;
}

async fn permission_resolved_full(
    ctx: &HandlerCtx,
    run_id: String,
    request_id: String,
    accepted: bool,
    reason: Option<&str>,
    remembered: Option<bool>,
) {
    send_payload(
        ctx,
        StreamPayload::PermissionResolved {
            run_id,
            request_id,
            accepted,
            reason: reason.map(str::to_string),
            remembered,
        },
    )
    .await;
}

/// Audit a rejection with a machine-readable reason (AC-14) and notify the
/// Controller so it can surface the refusal.
pub(super) async fn reject(
    ctx: &HandlerCtx,
    action: &str,
    run_id: Option<&str>,
    reason: RejectReason,
) {
    audit::audit(
        &ctx.db,
        None,
        Some(&ctx.room_id),
        run_id,
        action,
        audit::RESULT_REJECTED,
        Some(reason.as_str()),
    )
    .await;
    notice(
        ctx,
        run_id.map(str::to_string),
        &format!("command rejected: {}", reason.as_str()),
    )
    .await;
}

/// Handle one decrypted Controller command end to end.
///
/// Order of checks is security-first: authenticated (implicit — the OTP gate
/// built this ctx) → wrong-run → rate limit → allow-list → per-action
/// validation → execute. A failure at any gate audits and returns without
/// touching run state. Reaching this function means the session is authenticated
/// (the OTP gate is what mints the [`HandlerCtx`]). The context is shared so a
/// Focus AI request can answer after its ack, if the session is still there.
pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: CmdPayload) {
    let action = cmd.action.as_str();
    let run_id = cmd.run_id.clone();

    // Any frame from a phone proves it is alive: "on screen" stays fresh.
    if ctx.push {
        use tauri::Manager;
        if let Some(state) = ctx.app.try_state::<crate::remote::RemoteState>() {
            state.push.touch();
        }
    }

    // Gate 0: run scope. A multi-run Controller may act on any run this Host
    // actually has (device approval is the trust boundary, SRS BR-005 v1.1); a
    // legacy one is still pinned to the run its link was minted for. Either way
    // a run_id the Host does not know is refused rather than passed downstream.
    if let Some(rid) = run_id.as_deref() {
        if !ctx.may_touch(rid).await {
            reject(ctx, action, run_id.as_deref(), RejectReason::WrongRun).await;
            command_ack(ctx, &cmd, false, Some(RejectReason::WrongRun.as_str())).await;
            return;
        }
    }

    // Gate 1: rate limit per Controller (BR-017/AC-18). Mutating commands keep
    // the 30/min cap; read-only browsing draws on its own budget so navigating
    // the run list can never starve the budget that guards execution.
    {
        let mut rl = ctx.rate.lock().await;
        if !rl.allow(action, Instant::now()) {
            drop(rl);
            reject(ctx, action, run_id.as_deref(), RejectReason::RateLimited).await;
            return;
        }
    }

    // Gate 2: allow-list (FR-009/AC-12). Anything else → reject + audit, and
    // a failed ack so a newer phone asking for an action this Host does not
    // know gives up at once instead of waiting out its timeout.
    if !is_allowed_action(action) {
        reject(ctx, action, run_id.as_deref(), RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3: data actions only for a Controller that negotiated them.
    if !data_action_permitted(action, ctx.data) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3: project administration and the app settings need the data
    // screens and a Controller that browses every run.
    if !crate::remote::command::project_admin_action_permitted(action, ctx.data, ctx.multi_run)
        || !crate::remote::app_settings::permitted(action, ctx.data, ctx.multi_run)
        || !crate::remote::library::permitted(action, ctx.data, ctx.multi_run)
        || !crate::remote::mcp_admin::permitted(action, ctx.data, ctx.multi_run)
        // File-tree mutations: data + multi_run (same gate as project admin).
        || (is_file_ops_action(action) && (!ctx.data || !ctx.multi_run))
        // Settings mirror: data + multi_run (host-wide, not run-scoped).
        || !crate::remote::settings_mirror::permitted(action, ctx.data, ctx.multi_run)
        // Device sync: data + multi_run (Host-wide data).
        || !crate::remote::device_sync::permitted(action, ctx.data, ctx.multi_run)
    {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3a: Focus actions only for a Controller that negotiated both data
    // and the board.
    if !focus_action_permitted(action, ctx.data && ctx.focus) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3b: push actions only for a Controller that negotiated them.
    if !push_action_permitted(action, ctx.push) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3c: PR inbox actions only for a Controller that negotiated them.
    if !pr_action_permitted(action, ctx.pr) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3d: run lifecycle actions only for a Controller that negotiated them.
    if !run_action_permitted(action, ctx.run_actions) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3d': the session menu / History actions under the same flag.
    if !crate::remote::command::run_menu_action_permitted(action, ctx.run_actions) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3d'': Fetch Issue / PR under the same flag.
    if !crate::remote::command::run_fetch_action_permitted(action, ctx.run_actions) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3d (recovery): power-loss recovery under the same flag.
    if !crate::remote::command::recovery_action_permitted(action, ctx.run_actions) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3g: GitHub mention actions only for a Controller that negotiated them.
    if !mention_action_permitted(action, ctx.mentions) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3e: handoff only for a Controller that negotiated it.
    if !handoff_action_permitted(action, ctx.handoff) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3f: radar only for a Controller that negotiated it.
    if !radar_action_permitted(action, ctx.radar) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3h: Slack thread actions only for a Controller that negotiated them.
    if !slack_action_permitted(action, ctx.slack) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // Gate 3i: process actions only for a Controller that negotiated them.
    if !process_action_permitted(action, ctx.processes) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, &cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }

    // An accepted inbound command slides the idle window forward (never output).
    // A visibility report is the app switching in or out, not user activity.
    if action != "push_visibility" {
        ctx.slide_idle();
    }

    // Routes that write synced data (notes / todos, project config, Focus, radar boards, the
    // library, app settings, MCP, links) hold the device sync freeze for their whole handling:
    // while a sync applies, they wait (bounded), then are refused with `sync_in_progress`.
    let writes_synced = is_data_action(action)
        || crate::remote::command::is_project_admin_action(action)
        || is_focus_action(action)
        || is_radar_action(action)
        || crate::remote::library::is_action(action)
        || crate::remote::app_settings::is_action(action)
        || crate::remote::mcp_admin::is_action(action)
        || crate::remote::command::is_link_action(action)
        || crate::remote::settings_mirror::is_action(action);
    let _sync = if writes_synced {
        match crate::sync_freeze::shared().await {
            Ok(g) => Some(g),
            Err(e) => {
                command_ack(ctx, &cmd, false, Some(&e)).await;
                return;
            }
        }
    } else {
        None
    };

    // Device sync is NOT under the shared freeze above: applying takes the exclusive one
    // itself (holding a shared guard here would wait on ourselves).
    if crate::remote::device_sync::is_action(action) {
        crate::remote::device_sync::handle(ctx, &cmd).await;
        return;
    }
    if is_data_action(action) {
        crate::remote::data::handle(ctx, &cmd).await;
        return;
    }
    if crate::remote::command::is_project_admin_action(action) {
        crate::remote::projects_admin::handle(ctx, &cmd).await;
        return;
    }
    if is_focus_action(action) {
        crate::remote::focus::handle(ctx, &cmd).await;
        return;
    }
    if is_handoff_action(action) {
        crate::remote::handoff::handle(ctx, &cmd).await;
        return;
    }
    if is_radar_action(action) {
        crate::remote::radar::handle(ctx, &cmd).await;
        return;
    }
    if is_push_action(action) {
        crate::remote::push::actions::handle(ctx, &cmd).await;
        return;
    }
    if is_pr_action(action) {
        crate::remote::pr::handle(ctx, &cmd).await;
        return;
    }
    if is_conductor_action(action) {
        crate::remote::conductor_workers::handle(ctx, &cmd).await;
        return;
    }
    if is_run_action(action) {
        handle_run_action(ctx, &cmd).await;
        return;
    }
    if crate::remote::command::is_run_menu_action(action) {
        crate::remote::run_menu::handle(ctx, &cmd).await;
        return;
    }
    if crate::remote::command::is_run_fetch_action(action) {
        crate::remote::run_fetch::handle(ctx, &cmd).await;
        return;
    }
    if crate::remote::command::is_recovery_action(action) {
        crate::remote::recovery::handle(ctx, &cmd).await;
        return;
    }
    if is_mention_action(action) {
        crate::remote::mentions::handle(ctx, &cmd).await;
        return;
    }
    if is_slack_action(action) {
        crate::remote::slack::handle(ctx, &cmd).await;
        return;
    }
    if is_process_action(action) {
        crate::remote::processes::handle(ctx, &cmd).await;
        return;
    }
    if crate::remote::library::is_action(action) {
        crate::remote::library::handle(ctx, &cmd).await;
        return;
    }
    if crate::remote::app_settings::is_action(action) {
        crate::remote::app_settings::handle(ctx, &cmd).await;
        return;
    }
    if crate::remote::mcp_admin::is_action(action) {
        crate::remote::mcp_admin::handle(ctx, &cmd).await;
        return;
    }
    if crate::remote::settings_mirror::is_action(action) {
        crate::remote::settings_mirror::handle(ctx, &cmd).await;
        return;
    }
    if action == "engines.status" {
        handle_engines_status(ctx, &cmd).await;
        return;
    }
    // Gated per target (`link_kind`) inside, once the payload is parsed.
    if crate::remote::command::is_link_action(action) {
        crate::remote::links::handle(ctx, &cmd).await;
        return;
    }
    if is_file_ops_action(action) {
        crate::remote::file_ops::handle(ctx, &cmd).await;
        return;
    }

    match action {
        "respond_permission" => handle_respond_permission(ctx, &cmd).await,
        "start_run" | "send_chat_message" => handle_turn(ctx, &cmd).await,
        "cancel_run" => handle_cancel_run(ctx, &cmd).await,
        "set_run_meta" => handle_set_run_meta(ctx, &cmd).await,
        "set_run_model_pin" => handle_set_run_model_pin(ctx, &cmd).await,
        "set_run_engine" => handle_set_run_engine(ctx, &cmd).await,
        "request_history" => handle_request_history(ctx, &cmd).await,
        "list_runs" => handle_list_runs(ctx).await,
        "list_projects" => handle_list_projects(ctx).await,
        "list_slash_commands" => handle_list_slash_commands(ctx).await,
        "list_engine_models" => handle_list_engine_models(ctx).await,
        "list_plan_usage" => handle_list_plan_usage(ctx, &cmd).await,
        "list_saved_prompts" => handle_list_saved_prompts(ctx).await,
        "list_project_files" => handle_list_project_files(ctx, &cmd).await,
        "open_run" => handle_open_run(ctx, &cmd).await,
        "close_run" => handle_close_run(ctx, &cmd).await,
        "list_pending" => handle_list_pending(ctx, &cmd).await,
        "run_seen" => handle_run_seen(ctx, &cmd).await,
        "prewarm_run" | "release_prewarm" => handle_prewarm(ctx, &cmd).await,
        "read_project_file" => crate::remote::files::handle(ctx, &cmd).await,
        "run_upload_file" => crate::remote::uploads::handle(ctx, &cmd).await,
        "run_tool_result" => crate::remote::tool_result::handle(ctx, &cmd).await,
        "run_prompt_index" => crate::remote::prompt_index::handle(ctx, &cmd).await,
        // Unreachable: allow-list already gated. Defensive audit.
        _ => reject(ctx, action, run_id.as_deref(), RejectReason::NotAllowed).await,
    }
}

/// Record an accepted command (AC-14). Accepted read-only actions
/// ([`crate::remote::command::READ_ONLY_ACTIONS`]: browsing lists, reading
/// files…) are not recorded — they change nothing and would flood the table on
/// every screen the phone opens. Rejections are always recorded by [`reject`].
pub(super) async fn accept(
    ctx: &HandlerCtx,
    action: &str,
    run_id: Option<&str>,
    reason: Option<&str>,
) {
    if !should_audit_accepted(action) {
        return;
    }
    audit::audit(
        &ctx.db,
        None,
        Some(&ctx.room_id),
        run_id,
        action,
        audit::RESULT_ACCEPTED,
        reason,
    )
    .await;
}

/// Whether an accepted `action` gets an audit row: everything except the
/// read-only actions.
fn should_audit_accepted(action: &str) -> bool {
    !crate::remote::command::is_read_only_action(action)
}

/// Media types the engines accept as image blocks. Anything else (a .zip, a
/// .pdf …) would break the turn and land in the run log as a bogus image.
const IMAGE_MEDIA_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// Whether every wire attachment carries a supported image media type.
fn attachments_are_images(attachments: &Option<Vec<ImageAttachmentWire>>) -> bool {
    attachments.as_deref().unwrap_or(&[]).iter().all(|a| {
        let mime = a.mime.trim();
        IMAGE_MEDIA_TYPES
            .iter()
            .any(|t| mime.eq_ignore_ascii_case(t))
    })
}

/// Convert wire image attachments (base64) into the internal [`ImageAttachment`].
fn convert_attachments(
    attachments: &Option<Vec<ImageAttachmentWire>>,
) -> Vec<crate::commands::runs::ImageAttachment> {
    attachments
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|a| crate::commands::runs::ImageAttachment {
            media_type: a.mime.clone(),
            data: a.data_base64.clone(),
        })
        .collect()
}

/// Append @mention file paths to the prompt text as backticked tokens (simple
/// inlining — the model sees the referenced paths). Returns the combined text.
fn inline_mentions(text: Option<&str>, mentions: &Option<Vec<String>>) -> Option<String> {
    let base = text.unwrap_or("").to_string();
    let Some(paths) = mentions.as_ref().filter(|p| !p.is_empty()) else {
        return text.map(str::to_string);
    };
    let refs = paths
        .iter()
        .map(|p| format!("`{p}`"))
        .collect::<Vec<_>>()
        .join(" ");
    let combined = if base.trim().is_empty() {
        format!("Referenced files: {refs}")
    } else {
        format!("{base}\n\nReferenced files: {refs}")
    };
    Some(combined)
}

async fn handle_respond_permission(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "respond_permission";
    let (Some(run_id), Some(request_id)) = (cmd.run_id.clone(), cmd.request_id.clone()) else {
        reject(ctx, action, cmd.run_id.as_deref(), RejectReason::Malformed).await;
        return;
    };
    let decision = cmd.decision.as_deref().unwrap_or("");

    // BR-016/SEC-011/AC-17: the scope must be explicit (once / always); map to
    // the internal allow/deny + remember flag, reject anything else.
    let (internal, remember) = match map_remote_decision(decision) {
        Ok(d) => d,
        Err(reason) => {
            reject(ctx, action, Some(&run_id), reason).await;
            return;
        }
    };

    // A broker prompt (a credential use: gh / ssh / aws …) is once-only — on
    // the phone exactly as on the desktop there is no standing Always for it.
    // Likewise bare MCP, AskUserQuestion and ExitPlanMode always reach the
    // user: the engine must not be told to remember (codex `acceptForSession`).
    if remember {
        let broker = ctx.broker_approvals.lock().await.contains_key(&request_id);
        let pending = crate::runs::permission::peek_pending(&run_id, &request_id);
        let pending = pending
            .as_ref()
            .map(|p| (p.event.tool_name.as_str(), p.event.once_only));
        if remember_refused(broker, pending) {
            reject(ctx, action, Some(&run_id), RejectReason::RememberNotAllowed).await;
            permission_resolved(
                ctx,
                run_id,
                request_id,
                false,
                Some(RejectReason::RememberNotAllowed.as_str()),
            )
            .await;
            return;
        }
    }

    // BR-009/AC-10: idempotent by request_id. A duplicate (already answered by
    // the Owner at the Host, or a re-sent frame) is dropped, not re-applied.
    {
        let mut idem = ctx.idem.lock().await;
        if !idem.claim(&request_id) {
            drop(idem);
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                Some(&run_id),
                action,
                audit::RESULT_REJECTED,
                Some(RejectReason::Duplicate.as_str()),
            )
            .await;
            permission_resolved(
                ctx,
                run_id.clone(),
                request_id,
                false,
                Some("already_handled"),
            )
            .await;
            notice(ctx, Some(run_id), "already handled").await;
            return;
        }
    }

    let payload = crate::commands::runs::RespondPermissionPayload {
        run_id: run_id.clone(),
        request_id: request_id.clone(),
        decision: internal.to_string(),
        reason: None,
        // AskUserQuestion answers ride alongside an allow_once decision.
        answers: cmd.answers.clone(),
        response: None,
        // Always from the phone is the desktop's Always: the engine may cache
        // the approval for the session (codex `acceptForSession`).
        remember,
    };
    match crate::commands::runs::respond_permission_inner(
        &ctx.registry,
        &ctx.broker_approvals,
        payload,
    )
    .await
    {
        Ok(request) => {
            // The audit row names the scope, so a standing grant made from a
            // phone is traceable (remote_audit is remote-only by definition).
            let scope = remember.then_some(if internal == "allow" {
                "allow_always"
            } else {
                "deny_always"
            });
            accept(ctx, action, Some(&run_id), scope).await;
            // An Always is kept by the desktop UI (per-project standing choice);
            // say whether it could be — it needs a tool it applies to and the
            // main window to store it.
            let remembered = remember.then(|| {
                use tauri::Manager;
                remember_applies(&request.tool_name, request.once_only)
                    && ctx.app.get_webview_window("main").is_some()
            });
            permission_resolved_full(
                ctx,
                run_id.clone(),
                request_id.clone(),
                true,
                None,
                remembered,
            )
            .await;
            // Tell the local desktop UI the request is resolved so it drops the
            // still-pending prompt from its permissionQueue (FIX-B). Emitted only
            // on success; the frontend filters by request_id so it is idempotent.
            let event = format!("run:permission_resolved:{run_id}");
            let _ = ctx.app.emit(
                &event,
                PermissionResolved {
                    request_id: request_id.clone(),
                    remember: remember.then_some(internal),
                    tool_name: remember.then(|| request.tool_name.clone()),
                },
            );
        }
        Err(e) if e == crate::commands::runs::PERMISSION_ALREADY_HANDLED => {
            // Answered (or withdrawn) elsewhere first — typically on the desktop.
            // Nothing reached the sidecar; keep the claim so a re-send is a dup.
            reject(ctx, action, Some(&run_id), RejectReason::Duplicate).await;
            permission_resolved(ctx, run_id, request_id, false, Some("already_handled")).await;
        }
        Err(e) => {
            // Delivery did not reach a resolver, so this request has not been
            // handled. Roll the idempotency claim back and allow a retry.
            ctx.idem.lock().await.release(&request_id);
            // Execution failed (run not active etc). Audit as rejected with a
            // generic reason — NEVER echo secret/plaintext into the reason.
            tracing::debug!(event = "remote_respond_permission_failed", error = %e);
            reject(ctx, action, Some(&run_id), RejectReason::Malformed).await;
            permission_resolved(ctx, run_id, request_id, false, Some("delivery_failed")).await;
        }
    }
}

/// A turn (`start_run` / `send_chat_message`). A Controller's offline outbox
/// tags each queued message with a stable `client_msg_id` and re-sends it when an
/// ack is lost: a message already delivered is acknowledged again without being
/// re-applied. The claim is rolled back when delivery fails, so a retry runs.
async fn handle_turn(ctx: &HandlerCtx, cmd: &CmdPayload) {
    // Only real images reach the engine (checked before the message is claimed,
    // so nothing is created or delivered for a refused turn).
    if !attachments_are_images(&cmd.attachments) {
        reject(
            ctx,
            &cmd.action,
            cmd.run_id.as_deref(),
            RejectReason::Malformed,
        )
        .await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    }
    let key = cmd
        .client_msg_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| format!("msg:{id}"));
    if let Some(key) = &key {
        match message_claim(ctx, cmd, key).await {
            MessageClaim::Fresh => {}
            _ => return,
        }
    }
    let delivered = if cmd.action == "start_run" {
        handle_start_run(ctx, cmd).await
    } else {
        handle_send_chat(ctx, cmd).await
    };
    if let Some(key) = &key {
        ctx.idem.lock().await.finish_message(key, delivered);
    }
}

/// Claim a `client_msg_id` (`key`). Anything but `Fresh` is answered here: a
/// delivered one is acked again as a duplicate (accepted, not re-applied); one
/// still in flight is not accepted, with a retryable code the Controller keeps
/// the message for.
pub(super) async fn message_claim(ctx: &HandlerCtx, cmd: &CmdPayload, key: &str) -> MessageClaim {
    message_claim_as(ctx, cmd, key, ClaimResult::None).await
}

/// Where a duplicate's ack carries the id the first delivery created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClaimResult {
    None,
    Run,
    Item,
}

/// [`message_claim`] for a command whose ack names what it created: a
/// duplicate is acked with the stored id (see
/// [`crate::remote::command::IdempotencyGuard::finish_message_with`]).
pub(super) async fn message_claim_as(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    key: &str,
    slot: ClaimResult,
) -> MessageClaim {
    let (claim, stored) = {
        let mut idem = ctx.idem.lock().await;
        let claim = idem.begin_message(key);
        (claim, idem.delivered_result(key))
    };
    match claim {
        MessageClaim::Fresh => {}
        MessageClaim::Delivered => {
            let duplicate = Some(RejectReason::Duplicate.as_str());
            let (run_id, item_id) = match slot {
                ClaimResult::None => (None, None),
                ClaimResult::Run => (stored, None),
                ClaimResult::Item => (None, stored),
            };
            send_command_ack(ctx, cmd, true, duplicate, run_id, item_id, None).await
        }
        MessageClaim::InFlight => {
            command_ack(ctx, cmd, false, Some(RejectReason::InFlight.as_str())).await
        }
    }
    claim
}

/// The user chose to go on past the budget guardrail for this turn.
fn override_budget(cmd: &CmdPayload) -> bool {
    cmd.override_budget == Some(true)
}

/// Why a turn the run commands refused is rejected: the budget guardrail gets
/// its own code (the Controller can offer "continue anyway") — also when it
/// refused the resume a message that raced its turn's end needed. That race
/// itself, unresolved in time (`TURN_ENDED` alone), is `in_flight`: the message
/// was not delivered, and the Controller keeps it and sends it again shortly.
/// Anything else stays `malformed`, its detail in the Host's log only.
pub(crate) fn turn_failure_reason(error: &str) -> RejectReason {
    if error.contains("BUDGET_EXCEEDED") {
        RejectReason::OverBudget
    } else if error == crate::commands::runs::TURN_ENDED {
        RejectReason::InFlight
    } else if error.starts_with("TURN_ENDED") {
        RejectReason::ActionFailed
    } else if let Some(code) = engine_code_from_error(error) {
        RejectReason::Engine(code)
    } else {
        RejectReason::Malformed
    }
}

/// Extract the stable `engine_*` code from a JSON engine-error string, or
/// `None` if the string is not an engine error. The raw `message` is never
/// forwarded to the Controller (spec §6.3: "errors go out as short codes").
fn engine_code_from_error(error: &str) -> Option<&'static str> {
    let v: serde_json::Value = serde_json::from_str(error).ok()?;
    let code = v.get("code")?.as_str()?;
    Some(match code {
        "engine_missing" => "engine_missing",
        "engine_broken" => "engine_broken",
        "engine_installing" => "engine_installing",
        "engine_outdated" => "engine_outdated",
        "engine_unsupported_platform" => "engine_unsupported_platform",
        c if c.starts_with("engine_") => "action_failed",
        _ => return None,
    })
}

/// A send's outcome as the Controller should see it: a message still queued
/// for a session that isn't reading its input yet is delivered (in order) —
/// acked as such, or a resend with the same `client_msg_id` would deliver it
/// twice.
pub(crate) fn send_delivered(result: Result<(), String>) -> Result<(), String> {
    match result {
        Err(e) if e.starts_with("INPUT_QUEUED") => Ok(()),
        other => other,
    }
}

/// Returns whether the turn was delivered (accepted), for `client_msg_id` dedupe.
async fn handle_start_run(ctx: &HandlerCtx, cmd: &CmdPayload) -> bool {
    use sqlx::Row;
    use tauri::Manager;
    let action = "start_run";

    // Resolve the run to start. Two shapes: an existing run_id, or a
    // project_id+text (create a session run first, mirroring the local UI). Only
    // the single bound run may be started (wrong-run gate already covers a
    // mismatching run_id; here we only accept the bound run or a fresh session).
    let mut created = false;
    let run_id = match (cmd.run_id.clone(), cmd.project_id.clone()) {
        (Some(run_id), _) => run_id,
        (None, Some(project_id)) => {
            // A brand-new session needs a first message, and only a multi-run
            // Controller can navigate to a run other than its linked one.
            let has_input = inline_mentions(cmd.text.as_deref(), &cmd.mentions)
                .is_some_and(|t| !t.trim().is_empty())
                || cmd.attachments.as_ref().is_some_and(|a| !a.is_empty());
            if !ctx.multi_run || !has_input {
                let reason = if ctx.multi_run {
                    RejectReason::Malformed
                } else {
                    RejectReason::NotAllowed
                };
                reject(ctx, action, None, reason).await;
                command_ack(ctx, cmd, false, Some(reason.as_str())).await;
                return false;
            }
            match create_session_run_for_remote(&ctx.db, &project_id).await {
                Ok(id) => {
                    created = true;
                    // Stream the new run to this Controller from its first event.
                    ctx.subscriptions.lock().await.insert(id.clone());
                    *ctx.focus_run_id.lock().await = Some(id.clone());
                    id
                }
                Err(e) => {
                    tracing::debug!(event = "remote_start_run_session_create_failed", error = %e);
                    reject(ctx, action, None, RejectReason::Malformed).await;
                    command_ack(ctx, cmd, false, Some("malformed")).await;
                    return false;
                }
            }
        }
        (None, None) => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some("malformed")).await;
            return false;
        }
    };

    // The permission mode hint is honored (desktop parity); engine, model and
    // account follow Settings (and the run's model pin), so an older
    // controller's engine/model hints are ignored. An omitted/blank permission
    // mode leaves the override as None so `start_run_inner` falls back to the
    // settings default. Mirror the mode into the shared meta store both ways.
    let permission_mode = cmd.permission_mode.clone().filter(|s| !s.trim().is_empty());
    publish_run_meta(ctx, &run_id, permission_mode.clone());

    // Continue-vs-fresh decision — mirrors the desktop `submitFollowUp`: an
    // existing session that already captured a conversation (`session_id`) must be
    // RESUMED (`claude|codex --resume`) and then fed the message. Starting it fresh
    // spawns a NEW conversation that gets mirrored as a brand-new session on the
    // desktop (the reported bug). Only a fetched issue/PR first run, or a brand-new
    // session with no captured conversation yet, starts fresh.
    let meta =
        sqlx::query("SELECT status, type AS run_type, session_id, engine FROM runs WHERE id = ?")
            .bind(&run_id)
            .fetch_optional(&ctx.db)
            .await
            .ok()
            .flatten();
    let (status, _run_type, existing_session, run_engine) = match &meta {
        Some(r) => (
            r.get::<String, _>("status"),
            r.get::<String, _>("run_type"),
            r.get::<Option<String>, _>("session_id")
                .filter(|s| !s.trim().is_empty()),
            r.get::<String, _>("engine"),
        ),
        None => (String::new(), String::new(), None, String::new()),
    };
    let is_running = status == "running";
    // Resume any idle Claude/Codex run that ALREADY captured a session — do NOT
    // additionally require run_type == "session". The desktop follow-up
    // (submitFollowUp → resume_run) resumes purely by session_id + engine,
    // regardless of run type; gating the remote path on run_type made a conversed
    // issue/PR run (type "analyze_issue", etc.) fresh-start on every remote turn,
    // spawning a brand-new session (the reported bug). A run with no captured
    // conversation yet (a freshly fetched issue/PR) has existing_session=None, so
    // it still correctly starts fresh.
    let resumable = !is_running
        && existing_session.is_some()
        && (run_engine == "claude" || run_engine == "codex");

    if resumable || is_running {
        // A resume/follow-up needs message content; a fresh start can rely on the
        // cached issue/PR input instead.
        let content = inline_mentions(cmd.text.as_deref(), &cmd.mentions).unwrap_or_default();
        let images = convert_attachments(&cmd.attachments);
        if content.trim().is_empty() && images.is_empty() {
            reject(ctx, action, Some(&run_id), RejectReason::Malformed).await;
            return false;
        }
        // Reattach the idle session first (desktop resume→send); a live run skips
        // straight to injecting the message.
        if resumable {
            let db_state = ctx.app.state::<crate::db::Db>();
            let reg_state = ctx.app.state::<crate::runs::RunRegistry>();
            if let Err(e) = crate::commands::runs::resume_run(
                ctx.app.clone(),
                db_state,
                reg_state,
                run_id.clone(),
                permission_mode.clone(),
                Some(override_budget(cmd)),
            )
            .await
            {
                tracing::debug!(event = "remote_resume_run_failed", error = %e);
                let reason = turn_failure_reason(&e);
                reject(ctx, action, Some(&run_id), reason).await;
                if reason == RejectReason::OverBudget {
                    command_ack(ctx, cmd, false, Some(reason.as_str())).await;
                }
                return false;
            }
        }
        let payload = crate::commands::runs::SendUserMessagePayload {
            run_id: run_id.clone(),
            content,
            images,
            override_budget: override_budget(cmd),
            resume_permission_mode: permission_mode.clone(),
        };
        return match send_delivered(
            crate::commands::runs::send_user_message_inner(
                &ctx.app,
                &ctx.db,
                &ctx.registry,
                payload,
                true,
            )
            .await,
        ) {
            Ok(()) => {
                crate::remote::live_lists::emit_runs_changed(&ctx.app);
                accept(ctx, action, Some(&run_id), None).await;
                command_ack(ctx, cmd, true, None).await;
                true
            }
            Err(e) => {
                tracing::debug!(event = "remote_start_run_send_failed", error = %e);
                let reason = turn_failure_reason(&e);
                reject(ctx, action, Some(&run_id), reason).await;
                command_ack(ctx, cmd, false, Some(reason.as_str())).await;
                false
            }
        };
    }

    // Fresh launch: fetched issue/PR first run, or a brand-new session.
    let payload = crate::commands::runs::StartRunPayload {
        run_id: run_id.clone(),
        permission_mode_override: permission_mode,
        prompt_override: inline_mentions(cmd.text.as_deref(), &cmd.mentions),
        images: convert_attachments(&cmd.attachments),
        override_budget: override_budget(cmd),
        append_system_prompt: None,
        conductor_token: None,
    };
    match crate::commands::runs::start_run_inner(
        ctx.app.clone(),
        ctx.db.clone(),
        ctx.registry.clone(),
        payload,
    )
    .await
    {
        Ok(()) => {
            accept(ctx, action, Some(&run_id), None).await;
            command_ack_for(ctx, cmd, true, None, created.then(|| run_id.clone())).await;
            true
        }
        Err(e) => {
            tracing::debug!(event = "remote_start_run_failed", error = %e);
            if created {
                // Don't leave an empty session behind for a launch that never ran.
                ctx.subscriptions.lock().await.remove(&run_id);
                let _ = sqlx::query("DELETE FROM runs WHERE id = ? AND status = 'fetched'")
                    .bind(&run_id)
                    .execute(&ctx.db)
                    .await;
            }
            let reason = turn_failure_reason(&e);
            reject(ctx, action, Some(&run_id), reason).await;
            command_ack(ctx, cmd, false, Some(reason.as_str())).await;
            false
        }
    }
}

/// Fan a controller's permission-mode change out to the shared meta store →
/// desktop composer + controller (via [`crate::remote::apply_run_meta`]).
fn publish_run_meta(ctx: &HandlerCtx, run_id: &str, permission_mode: Option<String>) {
    use tauri::Manager;
    let (Some(store), Some(bus)) = (
        ctx.app.try_state::<crate::remote::RunMetaStore>(),
        ctx.app.try_state::<crate::remote::RemoteBus>(),
    ) else {
        return;
    };
    crate::remote::apply_run_meta(&ctx.app, &store, &bus, run_id, permission_mode);
}

/// Handle a controller `set_run_meta`: mirror its permission-mode change onto
/// the desktop composer + the shared store (no run (re)start). An older
/// controller's `engine` / `model` / `claude_account_id` are ignored — it
/// echoes the effective model with every permission change, which must not
/// pin it; only `set_run_model_pin` pins. The wrong-run gate in [`handle`]
/// already ensured `run_id` is one the Controller may touch.
async fn handle_set_run_meta(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "set_run_meta";
    let Some(run_id) = cmd.run_id.clone() else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        return;
    };
    // `Some("")` clears the per-run override; non-blank sets it; None/whitespace = no-op.
    if cmd
        .permission_mode
        .as_deref()
        .is_some_and(|m| m.is_empty() || !m.trim().is_empty())
    {
        publish_run_meta(ctx, &run_id, cmd.permission_mode.clone());
    }
    accept(ctx, action, Some(&run_id), None).await;
}

/// Handle a controller `set_run_model_pin` (`run_id`, `model`; blank /
/// "default" / absent unpins). Applies from the run's next spawn.
async fn handle_set_run_model_pin(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "set_run_model_pin";
    let Some(run_id) = cmd.run_id.clone() else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    if pin_model(ctx, cmd, action, &run_id).await {
        accept(ctx, action, Some(&run_id), None).await;
        command_ack(ctx, cmd, true, None).await;
    }
}

/// Store `cmd.model` as the run's pin and tell both surfaces. False (refused,
/// audited and acked) when it is not a model id ([`crate::remote::is_model_id`])
/// or belongs to another engine.
async fn pin_model(ctx: &HandlerCtx, cmd: &CmdPayload, action: &str, run_id: &str) -> bool {
    let pin = if cmd
        .model
        .as_deref()
        .is_some_and(|m| !crate::remote::is_model_id(m.trim()))
    {
        Err("not a model id".to_string())
    } else {
        crate::commands::runs::set_run_model_pin_inner(&ctx.db, run_id, cmd.model.clone()).await
    };
    match pin {
        Ok(pin) => {
            crate::remote::publish_model_pin(&ctx.app, &ctx.db, run_id, pin).await;
            true
        }
        Err(e) => {
            tracing::debug!(event = "remote_model_pin_rejected", error = %e);
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                Some(run_id),
                action,
                audit::RESULT_REJECTED,
                Some("model_rejected"),
            )
            .await;
            command_ack(ctx, cmd, false, Some("model_rejected")).await;
            false
        }
    }
}

/// Handle a controller `set_run_engine` (`run_id`, `engine`; blank / absent =
/// Settings default). Only allowed while the run is 'fetched' with no
/// session_id. Acks `engine_locked` / `invalid_engine` on refusal.
async fn handle_set_run_engine(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "set_run_engine";
    let Some(run_id) = cmd.run_id.clone() else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    match crate::commands::runs::set_run_engine_inner(&ctx.db, &run_id, cmd.engine.clone()).await {
        Ok(pin) => {
            crate::remote::publish_model_pin(&ctx.app, &ctx.db, &run_id, pin).await;
            accept(ctx, action, Some(&run_id), None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            let code = e.as_str();
            tracing::debug!(event = "remote_set_engine_rejected", run_id = %run_id, error = %e);
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                Some(&run_id),
                action,
                audit::RESULT_REJECTED,
                Some(code),
            )
            .await;
            command_ack(ctx, cmd, false, Some(code)).await;
        }
    }
}

async fn handle_cancel_run(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "cancel_run";
    let Some(run_id) = cmd.run_id.clone() else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        return;
    };
    match crate::commands::runs::cancel_run_inner(&ctx.registry, &ctx.db, &run_id, true).await {
        Ok(()) => accept(ctx, action, Some(&run_id), None).await,
        Err(e) => {
            tracing::debug!(event = "remote_cancel_run_failed", error = %e);
            reject(ctx, action, Some(&run_id), RejectReason::Malformed).await;
        }
    }
}

/// Returns whether the message was delivered (accepted), for `client_msg_id` dedupe.
async fn handle_send_chat(ctx: &HandlerCtx, cmd: &CmdPayload) -> bool {
    let action = "send_chat_message";
    let Some(run_id) = cmd.run_id.clone() else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        return false;
    };
    // A turn must carry text/mentions or at least one attachment.
    let content = inline_mentions(cmd.text.as_deref(), &cmd.mentions).unwrap_or_default();
    let images = convert_attachments(&cmd.attachments);
    if content.trim().is_empty() && images.is_empty() {
        reject(ctx, action, Some(&run_id), RejectReason::Malformed).await;
        return false;
    }
    let payload = crate::commands::runs::SendUserMessagePayload {
        run_id: run_id.clone(),
        content,
        images,
        override_budget: override_budget(cmd),
        resume_permission_mode: None,
    };
    match send_delivered(
        crate::commands::runs::send_user_message_inner(
            &ctx.app,
            &ctx.db,
            &ctx.registry,
            payload,
            true,
        )
        .await,
    ) {
        Ok(()) => {
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            accept(ctx, action, Some(&run_id), None).await;
            command_ack(ctx, cmd, true, None).await;
            true
        }
        Err(e) => {
            tracing::debug!(event = "remote_send_chat_failed", error = %e);
            let reason = turn_failure_reason(&e);
            reject(ctx, action, Some(&run_id), reason).await;
            command_ack(ctx, cmd, false, Some(reason.as_str())).await;
            false
        }
    }
}

async fn handle_request_history(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "request_history";
    let Some(run_id) = cmd.run_id.clone() else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        return;
    };
    let Some(path) = resolve_run_log(&ctx.db, &run_id).await else {
        reject(ctx, action, Some(&run_id), RejectReason::Malformed).await;
        return;
    };
    let sent = replay_for(ctx, cmd, &run_id, &path).await;
    accept(
        ctx,
        action,
        Some(&run_id),
        Some(&format!("replayed={sent}")),
    )
    .await;
}

/// Replay `run_id`'s log: the page `cmd.history` asks for, else the full tail
/// an older Controller expects.
async fn replay_for(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    run_id: &str,
    path: &std::path::Path,
) -> usize {
    match cmd.history.clone() {
        Some(q) => {
            replay_history_page(
                &ctx.session,
                &ctx.room_id,
                run_id,
                path,
                q,
                &ctx.out,
                &ctx.seq,
            )
            .await
        }
        None => replay_history(&ctx.session, &ctx.room_id, run_id, path, &ctx.out, &ctx.seq).await,
    }
}

/// Send the Controller the run list: every run for a multi-run Controller, the
/// single linked run for a legacy one.
async fn handle_list_runs(ctx: &HandlerCtx) {
    let action = "list_runs";
    send_run_list(
        &ctx.db,
        &ctx.registry,
        &ctx.session,
        &ctx.room_id,
        &ctx.out,
        &ctx.seq,
        ctx.list_filter(),
    )
    .await;
    // The run list's warning dots: every active notice this Controller may see.
    send_active_attention(ctx, ctx.list_filter()).await;
    accept(ctx, action, None, None).await;
}

/// Re-send the liveness notices active right now (the Controller clears its
/// copy when it asks, so one that cleared while it was away is gone).
async fn send_active_attention(ctx: &HandlerCtx, run_id: Option<&str>) {
    use tauri::Manager;
    let Some(bus) = ctx.app.try_state::<crate::remote::RemoteBus>() else {
        return;
    };
    for ev in bus.active_attention(run_id) {
        send_payload(ctx, crate::remote::forwarder::to_payload(ev)).await;
    }
}

/// Re-send every permission prompt still open on this Host as ordinary
/// `permission_request` frames. Live prompts that fired while the phone was
/// locked went nowhere; this is how its Inbox catches up. The command ack goes
/// out after the frames (same ordered channel), so the Controller can drop any
/// prompt it holds that was not re-sent.
async fn handle_list_pending(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "list_pending";
    let only = ctx.list_filter();
    for p in crate::runs::permission::all_pending() {
        let ev = p.event;
        if only.is_some_and(|rid| rid != ev.run_id) {
            continue;
        }
        let conductor_run_id =
            crate::remote::conductor_workers::worker_parent(&ctx.db, &ev.run_id).await;
        send_payload(
            ctx,
            StreamPayload::PermissionRequest {
                run_id: ev.run_id,
                request_id: ev.request_id,
                tool: ev.tool_name,
                input: ev.tool_input,
                cwd: ev.cwd,
                once_only: ev.once_only,
                conductor_run_id,
            },
        )
        .await;
    }
    accept(ctx, action, None, None).await;
    command_ack(ctx, cmd, true, None).await;
}

/// Open a run: start streaming its transcript and push everything the composer
/// needs for it (history, meta, usage, project files) in one round trip.
///
/// This is the navigation primitive the run browser is built on. It only changes
/// what THIS session streams — never run state — which is why it draws on the
/// read-only rate budget.
async fn handle_open_run(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "open_run";
    let Some(run_id) = cmd.run_id.clone().filter(|r| !r.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        return;
    };
    if !ctx.multi_run {
        // A legacy Controller renders one run; letting it switch would strand it.
        reject(ctx, action, Some(&run_id), RejectReason::NotAllowed).await;
        return;
    }
    // Gate 0 already proved the run exists and is in scope.
    ctx.subscriptions.lock().await.insert(run_id.clone());
    *ctx.focus_run_id.lock().await = Some(run_id.clone());
    accept(ctx, action, Some(&run_id), None).await;
    // Opening a finished run reads its result, wherever it is opened.
    mark_seen(ctx, &run_id).await;

    // Replay first so the live stream that follows lands on top of real context.
    if let Some(path) = resolve_run_log(&ctx.db, &run_id).await {
        replay_for(ctx, cmd, &run_id, &path).await;
    }
    send_run_meta_for(ctx, &run_id).await;
    // The Controller dropped this run's notices when it asked: re-send the live ones.
    send_active_attention(ctx, Some(&run_id)).await;
    send_plan_usage(
        &ctx.db,
        &ctx.session,
        &ctx.room_id,
        &ctx.out,
        &ctx.seq,
        &run_id,
    )
    .await;
    send_project_file_list(
        &ctx.db,
        &ctx.session,
        &ctx.room_id,
        &ctx.out,
        &ctx.seq,
        &run_id,
    )
    .await;
}

/// Stamp `run_id` seen; every device's run list follows (its unread dot clears).
async fn mark_seen(ctx: &HandlerCtx, run_id: &str) {
    match crate::commands::runs::mark_run_seen_inner(&ctx.db, run_id).await {
        Ok(true) => crate::remote::live_lists::emit_runs_changed(&ctx.app),
        Ok(false) => {}
        Err(e) => tracing::debug!(event = "remote_run_seen_failed", error = %e),
    }
}

/// The Controller showed a run's result (it finished while on screen there).
async fn handle_run_seen(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "run_seen";
    let Some(run_id) = cmd.run_id.clone().filter(|r| !r.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        return;
    };
    // Gate 0 already proved the run exists and is in scope.
    mark_seen(ctx, &run_id).await;
    accept(ctx, action, Some(&run_id), None).await;
}

/// `prewarm_run` / `release_prewarm` ([`crate::remote::protocol::FEATURE_PREWARM`]):
/// the composer's prewarm while a follow-up is typed, exactly as the desktop
/// asks for it (`commands::runs::prewarm_run`), with the mode the turn will
/// resume with. Gate 0 already proved the run exists and is in scope. Always
/// accepted unless malformed: whether a process was started is the Host's
/// call and nothing the Controller acts on (a skip is not a failure).
async fn handle_prewarm(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    let Some(run_id) = cmd.run_id.clone().filter(|r| !r.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    if action == "release_prewarm" {
        crate::runs::warm::release_prewarmed(&run_id);
    } else {
        let mode = cmd.permission_mode.clone().filter(|s| !s.trim().is_empty());
        // Ran off the handler: the resolution and spawn take a moment, and the
        // ack doesn't wait for them.
        let app = ctx.app.clone();
        let id = run_id.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(e) = crate::commands::runs::prewarm_run_inner(&app, &id, mode).await {
                tracing::debug!(event = "remote_prewarm_failed", error = %e);
            }
        });
    }
    accept(ctx, action, Some(&run_id), None).await;
    command_ack(ctx, cmd, true, None).await;
}

/// Close a run: stop streaming its transcript to save the phone's bandwidth.
/// Permission requests and status changes still arrive (that is the point of the
/// run browser), so closing a run never hides something that needs an answer.
async fn handle_close_run(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "close_run";
    let Some(run_id) = cmd.run_id.clone().filter(|r| !r.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        return;
    };
    if !ctx.multi_run {
        reject(ctx, action, Some(&run_id), RejectReason::NotAllowed).await;
        return;
    }
    ctx.subscriptions.lock().await.remove(&run_id);
    {
        let mut focus = ctx.focus_run_id.lock().await;
        if focus.as_deref() == Some(run_id.as_str()) {
            *focus = None;
        }
    }
    accept(ctx, action, Some(&run_id), None).await;
}

/// Push the engine/model/permission-mode/allowed-tools snapshot for one run.
async fn send_run_meta_for(ctx: &HandlerCtx, run_id: &str) {
    use tauri::Manager;
    if let Some(store) = ctx.app.try_state::<crate::remote::RunMetaStore>() {
        crate::remote::forwarder::send_run_meta(
            &ctx.app,
            &ctx.db,
            &store,
            &ctx.session,
            &ctx.room_id,
            &ctx.out,
            &ctx.seq,
            run_id,
        )
        .await;
    }
}

/// Send the Controller the list of projects (kept for parity).
async fn handle_list_projects(ctx: &HandlerCtx) {
    let action = "list_projects";
    send_project_list(
        &ctx.db,
        &ctx.session,
        &ctx.room_id,
        &ctx.out,
        &ctx.seq,
        ctx.data,
    )
    .await;
    accept(ctx, action, None, None).await;
}

/// Send the Controller the slash-command palette.
async fn handle_list_slash_commands(ctx: &HandlerCtx) {
    let action = "list_slash_commands";
    send_slash_command_list(&ctx.session, &ctx.room_id, &ctx.out, &ctx.seq).await;
    accept(ctx, action, None, None).await;
}

/// Send the Controller the saved prompt library.
async fn handle_list_saved_prompts(ctx: &HandlerCtx) {
    let action = "list_saved_prompts";
    send_saved_prompt_list(&ctx.db, &ctx.session, &ctx.room_id, &ctx.out, &ctx.seq).await;
    accept(ctx, action, None, None).await;
}

/// Send the Controller the engine/model selector options.
async fn handle_list_engine_models(ctx: &HandlerCtx) {
    let action = "list_engine_models";
    send_engine_model_options(&ctx.db, &ctx.session, &ctx.room_id, &ctx.out, &ctx.seq).await;
    accept(ctx, action, None, None).await;
}

/// Send the Controller a snapshot of every engine's state + disk usage.
/// `path` is stripped — absolute paths never leave the Host (spec §6.3).
async fn handle_engines_status(ctx: &HandlerCtx, cmd: &CmdPayload) {
    use crate::engines::{self, Engine};
    use crate::remote::protocol::{EngineDiskWire, EngineStatusWire, StreamPayload};
    let action = "engines.status";
    accept(ctx, action, None, None).await;

    let engines: Vec<EngineStatusWire> = Engine::ALL
        .into_iter()
        .map(|e| EngineStatusWire::from(engines::status(e)))
        .collect();

    // Walks every version tree: off the async runtime.
    let disk: Vec<EngineDiskWire> = tokio::task::spawn_blocking(engines::disk_usage)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default()
        .into_iter()
        .map(|u| EngineDiskWire {
            engine: u.engine.as_str().to_string(),
            in_use_bytes: u.in_use_bytes,
            old_bytes: u.old_bytes,
        })
        .collect();

    send_payload(ctx, StreamPayload::EnginesStatus { engines, disk }).await;
    command_ack(ctx, cmd, true, None).await;
}

/// Send the Controller the subscription plan-usage badges (Claude + Codex) for
/// the run it names, or the one it is currently viewing — at once from the
/// stored snapshot, then again after a fresh probe when one is due (or asked
/// for with `refresh`; rate-limited in [`crate::remote::quota`]).
async fn handle_list_plan_usage(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "list_plan_usage";
    let run_id = ctx.target_run(cmd).await;
    let reply = crate::remote::quota::Reply {
        db: ctx.db.clone(),
        session: ctx.session.clone(),
        room_id: ctx.room_id.clone(),
        out: ctx.out.clone(),
        seq: ctx.seq.clone(),
        run_id: run_id.clone(),
    };
    crate::remote::quota::refresh_and_send(&ctx.app, reply, cmd.refresh == Some(true)).await;
    accept(ctx, action, Some(&run_id), None).await;
}

/// Send the Controller a bounded listing of project files for the run it names,
/// or the one it is currently viewing (for `@`-mention completion).
async fn handle_list_project_files(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "list_project_files";
    let run_id = ctx.target_run(cmd).await;
    send_project_file_list(
        &ctx.db,
        &ctx.session,
        &ctx.room_id,
        &ctx.out,
        &ctx.seq,
        &run_id,
    )
    .await;
    accept(ctx, action, Some(&run_id), None).await;
}

/// Create a session run remotely (mirrors `create_session_run`) on the
/// Settings' default engine. Returns the new run id.
pub(super) async fn create_session_run_for_remote(
    db: &Db,
    project_id: &str,
) -> Result<String, String> {
    let engine = crate::commands::settings::resolve_default_engine(db).await;
    let new_id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO runs (id, project_id, type, status, engine, created_at)
         VALUES (?, ?, 'session', 'fetched', ?, ?)",
    )
    .bind(&new_id)
    .bind(project_id)
    .bind(&engine)
    .bind(&now)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(new_id)
}

/// Dispatcher for all [`crate::remote::command::RUN_ACTIONS`]. Already gated
/// by Gate 3d (run_actions flag) and the allow-list; every branch here just
/// parses the payload and calls the matching inner function.
async fn handle_run_action(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    let run_id = match cmd.run_id.as_deref().filter(|s| !s.is_empty()) {
        Some(id) => id,
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return;
        }
    };

    match action {
        "run_rename" => handle_run_rename(ctx, cmd, run_id).await,
        "run_set_pinned" => handle_run_set_pinned(ctx, cmd, run_id).await,
        "run_delete" => handle_run_delete(ctx, cmd, run_id).await,
        "run_rerun" => handle_run_rerun(ctx, cmd, run_id).await,
        "run_mark_unread" => handle_run_mark_unread(ctx, cmd, run_id).await,
        _ => {
            reject(ctx, action, Some(run_id), RejectReason::NotAllowed).await;
        }
    }
}

/// Refuse a run action with a stable code; the raw error only goes to the log.
async fn run_action_failed(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    run_id: &str,
    reason: RejectReason,
    detail: &str,
) {
    tracing::debug!(event = "remote_run_action_failed", action = %cmd.action, reason = reason.as_str(), detail = %detail);
    reject(ctx, cmd.action.as_str(), Some(run_id), reason).await;
    command_ack(ctx, cmd, false, Some(reason.as_str())).await;
}

/// Map a `delete_run_tree` refusal onto a code (its messages are for the desktop).
fn delete_reject_reason(err: &str) -> RejectReason {
    if err.contains("not found") {
        RejectReason::NotFound
    } else if err.contains("still active") || err.contains("still running") {
        RejectReason::RunActive
    } else {
        RejectReason::ActionFailed
    }
}

async fn handle_run_rename(ctx: &HandlerCtx, cmd: &CmdPayload, run_id: &str) {
    let title: Option<String> = cmd
        .title
        .as_deref()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let result = sqlx::query("UPDATE runs SET title = ? WHERE id = ?")
        .bind(title)
        .bind(run_id)
        .execute(&ctx.db)
        .await;
    match result {
        Ok(r) if r.rows_affected() == 0 => {
            run_action_failed(ctx, cmd, run_id, RejectReason::NotFound, "no such run").await;
        }
        Ok(_) => {
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            accept(ctx, cmd.action.as_str(), Some(run_id), None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            run_action_failed(ctx, cmd, run_id, RejectReason::ActionFailed, &e.to_string()).await
        }
    }
}

async fn handle_run_set_pinned(ctx: &HandlerCtx, cmd: &CmdPayload, run_id: &str) {
    // `enabled` carries the new pinned state (reuses the existing field, same semantics).
    let pinned = cmd.enabled.unwrap_or(false);
    let result = crate::commands::runs::set_run_pinned_db(&ctx.db, run_id, pinned).await;
    match result {
        Ok(0) => {
            run_action_failed(ctx, cmd, run_id, RejectReason::NotFound, "no such run").await;
        }
        Ok(_) => {
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            accept(ctx, cmd.action.as_str(), Some(run_id), None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            run_action_failed(ctx, cmd, run_id, RejectReason::ActionFailed, &e.to_string()).await
        }
    }
}

/// How many runs of `run_id`'s tree (the run and its conductor workers) are
/// protected, or None when the run does not exist.
async fn protected_in_tree(
    db: &sqlx::SqlitePool,
    run_id: &str,
) -> Result<Option<i64>, sqlx::Error> {
    let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(db)
        .await?;
    if exists.is_none() {
        return Ok(None);
    }
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM runs WHERE (id = ? OR conductor_run_id = ?) AND protected != 0",
    )
    .bind(run_id)
    .bind(run_id)
    .fetch_one(db)
    .await
    .map(Some)
}

async fn handle_run_delete(ctx: &HandlerCtx, cmd: &CmdPayload, run_id: &str) {
    // Deleting a session takes its conductor workers with it: refuse when the
    // run or any of them is protected (the desktop's bulk delete keeps those).
    match protected_in_tree(&ctx.db, run_id).await {
        Ok(None) => {
            return run_action_failed(ctx, cmd, run_id, RejectReason::NotFound, "no such run")
                .await;
        }
        Ok(Some(n)) if n > 0 => {
            return run_action_failed(
                ctx,
                cmd,
                run_id,
                RejectReason::Protected,
                "protected run in tree",
            )
            .await;
        }
        Ok(Some(_)) => {}
        Err(e) => {
            return run_action_failed(ctx, cmd, run_id, RejectReason::ActionFailed, &e.to_string())
                .await;
        }
    }
    use tauri::Manager;
    let conductor = ctx.app.try_state::<crate::conductor::ConductorState>();
    match crate::commands::runs::delete_run_tree(
        &ctx.db,
        &ctx.registry,
        conductor.as_ref().map(|c| c.inner()),
        run_id,
    )
    .await
    {
        Ok(outcome) => {
            crate::commands::runs::prune_run_audit(&ctx.db, &outcome.deleted_ids).await;
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            accept(ctx, cmd.action.as_str(), Some(run_id), None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => run_action_failed(ctx, cmd, run_id, delete_reject_reason(&e), &e).await,
    }
}

/// Rerun = what the desktop does: clone the run (`rerun_run`), then start the
/// clone with its defaults. The ack names the new run so the Controller opens it.
async fn handle_run_rerun(ctx: &HandlerCtx, cmd: &CmdPayload, run_id: &str) {
    let new_id = match crate::commands::runs::clone_run_record(&ctx.db, run_id).await {
        Ok(record) => record.id,
        Err(e) => return run_action_failed(ctx, cmd, run_id, RejectReason::ActionFailed, &e).await,
    };
    crate::remote::live_lists::emit_runs_changed(&ctx.app);
    let payload = crate::commands::runs::StartRunPayload {
        run_id: new_id.clone(),
        permission_mode_override: None,
        prompt_override: None,
        images: Vec::new(),
        override_budget: false,
        append_system_prompt: None,
        conductor_token: None,
    };
    if let Err(e) = crate::commands::runs::start_run_inner(
        ctx.app.clone(),
        ctx.db.clone(),
        ctx.registry.clone(),
        payload,
    )
    .await
    {
        // The clone stays (as on the desktop, where it is listed as fetched and
        // can be started again); report the failed start.
        return run_action_failed(ctx, cmd, run_id, RejectReason::ActionFailed, &e).await;
    }
    accept(ctx, cmd.action.as_str(), Some(run_id), None).await;
    command_ack_for(ctx, cmd, true, None, Some(new_id)).await;
}

async fn handle_run_mark_unread(ctx: &HandlerCtx, cmd: &CmdPayload, run_id: &str) {
    match crate::runs::run_history::mark_run_unread_inner(&ctx.db, run_id).await {
        Ok(changed) => {
            if changed {
                crate::remote::live_lists::emit_runs_changed(&ctx.app);
            }
            accept(ctx, cmd.action.as_str(), Some(run_id), None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => run_action_failed(ctx, cmd, run_id, RejectReason::ActionFailed, &e).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_read_only_actions_are_not_audited() {
        for a in crate::remote::command::READ_ONLY_ACTIONS {
            assert!(!should_audit_accepted(a), "{a} is read-only");
        }
        for a in [
            "start_run",
            "send_message",
            "delete_run",
            "respond_permission",
        ] {
            assert!(should_audit_accepted(a), "{a} changes data");
        }
    }

    #[test]
    fn delete_refusals_map_to_codes_not_messages() {
        assert_eq!(
            delete_reject_reason("run not found"),
            RejectReason::NotFound
        );
        assert_eq!(
            delete_reject_reason("Run is still active — cancel it before deleting"),
            RejectReason::RunActive
        );
        assert_eq!(
            delete_reject_reason(
                "A worker of this session is still running — cancel it before deleting"
            ),
            RejectReason::RunActive
        );
        assert_eq!(
            delete_reject_reason("disk I/O error at /Users/x/.devdy"),
            RejectReason::ActionFailed
        );
    }

    #[test]
    fn budget_refusals_get_their_own_code() {
        let over = "BUDGET_EXCEEDED: plan usage at 104% of the 5h limit";
        assert_eq!(turn_failure_reason(over), RejectReason::OverBudget);
        assert_eq!(RejectReason::OverBudget.as_str(), "over_budget");
        assert_eq!(
            turn_failure_reason("empty message"),
            RejectReason::Malformed
        );
        // A message that raced its turn's end: retried by the Controller when it
        // just wasn't resolved in time; a resume refused for the budget is the
        // budget code; any other failed resume is the Host's.
        assert_eq!(
            turn_failure_reason(crate::commands::runs::TURN_ENDED),
            RejectReason::InFlight
        );
        let budget = format!("{} ({over})", crate::commands::runs::TURN_ENDED);
        assert_eq!(turn_failure_reason(&budget), RejectReason::OverBudget);
        let other = format!(
            "{} (This run has no captured session id)",
            crate::commands::runs::TURN_ENDED
        );
        assert_eq!(turn_failure_reason(&other), RejectReason::ActionFailed);
        // Queued for a session not reading yet: delivered, not refused.
        assert_eq!(
            send_delivered(Err(crate::runs::stdin_writer::INPUT_QUEUED.to_string())),
            Ok(())
        );
        assert_eq!(
            send_delivered(Err("run not active".into())),
            Err("run not active".to_string())
        );
        assert_eq!(send_delivered(Ok(())), Ok(()));
    }

    #[test]
    fn engine_errors_map_to_stable_codes_not_messages() {
        let make = |code: &str, engine: &str, msg: &str| {
            serde_json::json!({"code": code, "engine": engine, "message": msg}).to_string()
        };
        // Public engine codes must round-trip exactly.
        for code in [
            "engine_missing",
            "engine_broken",
            "engine_installing",
            "engine_outdated",
            "engine_unsupported_platform",
        ] {
            let err = make(
                code,
                "claude",
                "some internal message that must not leave the host",
            );
            assert_eq!(
                turn_failure_reason(&err),
                RejectReason::Engine(code),
                "code {code} should map to Engine({code})"
            );
            // as_str() must return the code, never the raw message.
            assert_eq!(RejectReason::Engine(code).as_str(), code);
        }
        // Unknown engine_* codes fall back to action_failed (not malformed or the raw message).
        let unknown = make("engine_io", "claude", "disk error");
        assert_eq!(
            turn_failure_reason(&unknown),
            RejectReason::Engine("action_failed")
        );
        // Non-engine JSON does not match.
        let other = serde_json::json!({"code": "some_other_code", "message": "..."}).to_string();
        assert_eq!(turn_failure_reason(&other), RejectReason::Malformed);
        // Plain text does not match.
        assert_eq!(
            turn_failure_reason("plain error message"),
            RejectReason::Malformed
        );
    }

    #[test]
    fn only_an_explicit_true_overrides_the_budget() {
        let parse = |v: serde_json::Value| serde_json::from_value::<CmdPayload>(v).unwrap();
        assert!(override_budget(&parse(
            serde_json::json!({"action": "start_run", "override_budget": true})
        )));
        assert!(!override_budget(&parse(
            serde_json::json!({"action": "start_run", "override_budget": false})
        )));
        assert!(!override_budget(&parse(
            serde_json::json!({"action": "start_run"})
        )));
    }

    #[tokio::test]
    async fn protected_in_tree_counts_protected_workers() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE runs (id TEXT PRIMARY KEY, conductor_run_id TEXT, protected INTEGER NOT NULL DEFAULT 0)")
            .execute(&pool)
            .await
            .unwrap();
        for (id, parent, protected) in [
            ("c", None, 0),
            ("w1", Some("c"), 0),
            ("w2", Some("c"), 1),
            ("solo", None, 0),
        ] {
            sqlx::query("INSERT INTO runs (id, conductor_run_id, protected) VALUES (?, ?, ?)")
                .bind(id)
                .bind(parent)
                .bind(protected)
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(
            protected_in_tree(&pool, "c").await.unwrap(),
            Some(1),
            "a protected worker blocks its session"
        );
        assert_eq!(protected_in_tree(&pool, "solo").await.unwrap(), Some(0));
        assert_eq!(protected_in_tree(&pool, "w1").await.unwrap(), Some(0));
        assert_eq!(protected_in_tree(&pool, "w2").await.unwrap(), Some(1));
        assert_eq!(protected_in_tree(&pool, "nope").await.unwrap(), None);
    }

    #[test]
    fn always_applies_only_to_per_tool_prompts() {
        assert!(remember_applies("Bash", false));
        assert!(remember_applies("mcp__devdy__notes_list", false));
        for tool in ["MCP", "AskUserQuestion", "ExitPlanMode"] {
            assert!(!remember_applies(tool, false), "{tool}");
        }
        assert!(
            !remember_applies("gh", true),
            "broker prompts are once-only"
        );
    }

    #[test]
    fn always_is_refused_where_it_does_not_apply() {
        assert!(!remember_refused(false, Some(("Bash", false))));
        assert!(!remember_refused(
            false,
            Some(("mcp__devdy__notes_list", false))
        ));
        for tool in ["MCP", "AskUserQuestion", "ExitPlanMode"] {
            assert!(remember_refused(false, Some((tool, false))), "{tool}");
        }
        assert!(
            remember_refused(false, Some(("Bash", true))),
            "once-only pending prompt"
        );
        assert!(remember_refused(true, None), "broker prompt");
        assert!(
            !remember_refused(false, None),
            "unknown request is settled downstream"
        );
    }

    #[test]
    fn only_image_attachments_are_accepted() {
        let att = |mime: &str| ImageAttachmentWire {
            name: "f".into(),
            mime: mime.into(),
            data_base64: "AA==".into(),
        };
        assert!(attachments_are_images(&None));
        assert!(attachments_are_images(&Some(vec![])));
        assert!(attachments_are_images(&Some(vec![
            att("image/png"),
            att("image/jpeg"),
            att("IMAGE/GIF"),
            att("image/webp"),
        ])));
        for bad in [
            "application/zip",
            "application/pdf",
            "image/svg+xml",
            "image/heic",
            "",
            "text/plain",
        ] {
            assert!(!attachments_are_images(&Some(vec![att(bad)])), "{bad}");
        }
        assert!(
            !attachments_are_images(&Some(vec![att("image/png"), att("application/pdf")])),
            "one bad attachment refuses the turn"
        );
    }

    #[test]
    fn desktop_resolved_event_names_the_tool_for_always() {
        let v = serde_json::to_value(PermissionResolved {
            request_id: "r1".into(),
            remember: Some("allow"),
            tool_name: Some("Bash".into()),
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "request_id": "r1", "remember": "allow", "tool_name": "Bash" })
        );
        let once = serde_json::to_value(PermissionResolved {
            request_id: "r2".into(),
            remember: None,
            tool_name: None,
        })
        .unwrap();
        assert_eq!(once, serde_json::json!({ "request_id": "r2" }));
    }
}
