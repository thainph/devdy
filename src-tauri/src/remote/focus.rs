//! Remote Control Focus actions — the Focus settings (working hours &
//! reminders), and the todo AI of the web Todos pane (🚀 Start with AI, ✨
//! Suggest in "+ Todo"; host feature `focus_ai`) — plus the live todo list.
//!
//! Only reached for a Controller that advertised both
//! [`FEATURE_DATA`](crate::remote::protocol::FEATURE_DATA) and
//! [`FEATURE_FOCUS`](crate::remote::protocol::FEATURE_FOCUS) — the gate lives
//! in [`crate::remote::handler::handle`]. Every action calls the same shared
//! function the desktop uses (`focus::settings`), so both surfaces validate
//! identically and the phone gets the desktop's JSON.
//!
//! Failures only ever put a short code on the wire ([`error_code`]); every
//! outcome is audited exactly once.
//!
//! The AI actions were dropped with the phone's Focus tab (a product call, not
//! a safety one) and come back for the web desktop layout, narrower: Start with
//! AI never makes a worktree, needs a Controller that browses every run
//! (`multi_run`) and is deduplicated by `client_msg_id` (a re-send after a lost
//! ack does not open a second session); Suggest answers later with a
//! `focus_ai_result` carrying the suggestion or a short code, and a Controller
//! can only cancel its own requests (namespaced ids). Neither sends the source
//! content, the prompt or the engine's raw answer.

use crate::commands::focus_ai::{self, FocusAiState};
use crate::focus::settings::{self as focus_settings, FocusSettings};
use crate::remote::audit;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::data::{self, optional_id, source_url, valid_id, MAX_TODO_TEXT};
use crate::remote::handler::{
    accept, command_ack, command_ack_for, message_claim_as, reject, send_payload, ClaimResult,
    HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, StreamPayload};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Listener, Manager};

/// Longest error code put on the wire.
const MAX_CODE_LEN: usize = 40;
/// How long the live todo list waits for a burst of `focus:changed` to settle.
const LIVE_DEBOUNCE: Duration = Duration::from_millis(1_200);

// ---- Pure validation ---------------------------------------------------------

/// The short code a failure is reported with: the desktop error's prefix
/// before `:` when it is a `snake_case` word, `cancelled` / `timeout`, else
/// `failed`. The rest of the text may quote user data or a provider's answer
/// and never leaves the Host.
pub fn error_code(e: &str) -> &str {
    let e = e.trim();
    if matches!(e, "cancelled" | "timeout") {
        return e;
    }
    let is_code = |s: &str| {
        !s.is_empty()
            && s.len() <= MAX_CODE_LEN
            && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
    };
    match e.split_once(':') {
        Some((prefix, _)) if is_code(prefix) => prefix,
        _ => "failed",
    }
}

/// Settings that no longer exist (the global AI defaults and the dropped
/// Calendar capacity replaced them; calibration is always on). An older
/// Controller still sends them, so they are ignored on the wire, not refused.
pub const RETIRED_SETTINGS: [&str; 5] = [
    "ai_engine",
    "ai_model",
    "calendar_account_id",
    "calendar_ids",
    "calibration_enabled",
];

/// `current` with the keys of a `focus_settings_set` laid over it, so a phone
/// that does not know a setting leaves it as it is; the [`RETIRED_SETTINGS`]
/// are skipped. Any other unknown key or a wrongly typed
/// value is malformed; the value rules (`FocusSettings::validated`) are checked
/// by the caller.
pub fn merge_settings(
    current: &FocusSettings,
    wire: Option<&Value>,
) -> Result<FocusSettings, RejectReason> {
    let patch = wire
        .and_then(Value::as_object)
        .ok_or(RejectReason::Malformed)?;
    let Ok(Value::Object(mut merged)) = serde_json::to_value(current) else {
        return Err(RejectReason::Malformed);
    };
    for (key, val) in patch {
        if RETIRED_SETTINGS.contains(&key.as_str()) {
            continue;
        }
        if !merged.contains_key(key) {
            return Err(RejectReason::Malformed);
        }
        merged.insert(key.clone(), val.clone());
    }
    serde_json::from_value(Value::Object(merged)).map_err(|_| RejectReason::Malformed)
}

// ---- Live todo list ------------------------------------------------------------

/// The `focus:changed` listener of one session and the task that turns it into
/// pushes. Dropped with the session's [`HandlerCtx`].
pub struct LiveTodos {
    app: AppHandle,
    listener: tauri::EventId,
    task: tokio::task::AbortHandle,
}

impl Drop for LiveTodos {
    fn drop(&mut self) {
        self.app.unlisten(self.listener);
        self.task.abort();
    }
}

/// Push a fresh `todo_list` to a `data` + `focus` session whenever a todo
/// changes anywhere (desktop, MCP, sync), coalescing bursts. The task only
/// holds a weak reference: the listener goes away with the session.
pub fn start_live_todos(ctx: &Arc<HandlerCtx>) {
    if !(ctx.data && ctx.focus) {
        return;
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let listener = ctx.app.listen_any(crate::focus::CHANGED_EVENT, move |_| {
        // Full means a push is already due.
        let _ = tx.try_send(());
    });
    let weak = Arc::downgrade(ctx);
    let task = tokio::spawn(async move {
        while rx.recv().await.is_some() {
            tokio::time::sleep(LIVE_DEBOUNCE).await;
            while rx.try_recv().is_ok() {}
            let Some(ctx) = weak.upgrade() else { break };
            data::push_todos(&ctx).await;
        }
    });
    let _ = ctx.live_todos.set(LiveTodos {
        app: ctx.app.clone(),
        listener,
        task: task.abort_handle(),
    });
}

// ---- Dispatch ----------------------------------------------------------------

enum Failure {
    /// Refused before touching anything (bad input, unknown item).
    Rejected(RejectReason),
    /// The shared logic refused or failed: the short code only.
    Failed(String),
}

impl From<RejectReason> for Failure {
    fn from(r: RejectReason) -> Self {
        Failure::Rejected(r)
    }
}

/// Log the full error locally, keep only its code.
fn failed(e: String) -> Failure {
    tracing::debug!(event = "remote_focus_action_failed", error = %e);
    Failure::Failed(error_code(&e).to_string())
}

type FocusResult = Result<(), Failure>;

/// The id a Controller's AI request runs under in [`FocusAiState`]:
/// namespaced, so a Controller can only ever cancel its own requests.
fn engine_request_id(request_id: &str) -> String {
    format!("remote:{request_id}")
}

/// Run one Focus action (already allow-listed, rate-limited and flag-gated).
pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    if action == "todo_start_ai" {
        // Acks with the new run, deduplicated by `client_msg_id`.
        return start_ai(ctx, cmd).await;
    }
    let result = match action {
        "focus_settings_get" => settings_get(ctx).await,
        "focus_settings_set" => settings_set(ctx, cmd).await,
        "focus_ai_suggest" => ai_suggest(ctx, cmd).await,
        "focus_ai_cancel" => ai_cancel(ctx, cmd).await,
        _ => Err(Failure::Rejected(RejectReason::NotAllowed)),
    };
    finish(ctx, cmd, result.map(|()| None)).await;
}

/// Audit once and ack; `Ok(Some(run))` names the run an action created.
async fn finish(ctx: &HandlerCtx, cmd: &CmdPayload, result: Result<Option<String>, Failure>) {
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
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                None,
                action,
                audit::RESULT_REJECTED,
                Some(&code),
            )
            .await;
            command_ack(ctx, cmd, false, Some(&code)).await;
        }
    }
}

fn ai_state(ctx: &HandlerCtx) -> Result<FocusAiState, Failure> {
    ctx.app
        .try_state::<FocusAiState>()
        .map(|s| s.inner().clone())
        .ok_or_else(|| failed("no Focus AI state".into()))
}

/// The validated input of a `focus_ai_suggest`.
#[derive(Debug, PartialEq)]
pub struct SuggestInput {
    pub request_id: String,
    pub source_url: String,
    pub project_id: Option<String>,
    pub title: Option<String>,
}

/// Validate a `focus_ai_suggest`: a request id, a source link (the same
/// normalisation `todo_add` applies), an optional project and draft title.
pub fn suggest_input(cmd: &CmdPayload) -> Result<SuggestInput, RejectReason> {
    let request_id = valid_id(cmd.request_id.as_deref())?;
    let source_url = source_url(cmd.source_url.as_deref())?.ok_or(RejectReason::Malformed)?;
    let project_id = optional_id(cmd.project_id.as_deref())?;
    let title = cmd
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty());
    if title.is_some_and(|t| t.chars().count() > MAX_TODO_TEXT) {
        return Err(RejectReason::Malformed);
    }
    Ok(SuggestInput {
        request_id,
        source_url,
        project_id,
        title: title.map(str::to_string),
    })
}

/// Validate, spawn and ack; the answer follows as a `focus_ai_result`.
async fn ai_suggest(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) -> FocusResult {
    let input = suggest_input(cmd)?;
    if let Some(pid) = input.project_id.as_deref() {
        if !data::exists(&ctx.db, "projects", pid).await {
            return Err(RejectReason::NotFound.into());
        }
    }
    let state = ai_state(ctx)?;
    let weak = Arc::downgrade(ctx);
    let (app, db) = (ctx.app.clone(), ctx.db.clone());
    tokio::spawn(async move {
        let SuggestInput {
            request_id,
            source_url,
            project_id,
            title,
        } = input;
        let rid = Some(engine_request_id(&request_id));
        let out =
            focus_ai::suggest_inner(&app, &db, &state, source_url, project_id, title, rid).await;
        // The session ended meanwhile: nobody to tell.
        let Some(ctx) = weak.upgrade() else { return };
        send_payload(&ctx, suggest_result(request_id, out)).await;
    });
    Ok(())
}

/// The `focus_ai_result` of a suggestion: the suggestion, or a short code only.
pub fn suggest_result(
    request_id: String,
    out: Result<crate::focus::ai::Suggestion, String>,
) -> StreamPayload {
    let out = out.and_then(|s| serde_json::to_value(s).map_err(|e| e.to_string()));
    match out {
        Ok(result) => StreamPayload::FocusAiResult {
            request_id,
            ai_kind: "suggest".into(),
            ok: true,
            result: Some(result),
            error: None,
        },
        Err(e) => {
            tracing::debug!(event = "remote_focus_ai_failed", ai_kind = "suggest", error = %e);
            StreamPayload::FocusAiResult {
                request_id,
                ai_kind: "suggest".into(),
                ok: false,
                result: None,
                error: Some(error_code(&e).to_string()),
            }
        }
    }
}

/// Accepted even when nothing runs under that id (any more).
async fn ai_cancel(ctx: &HandlerCtx, cmd: &CmdPayload) -> FocusResult {
    let request_id = valid_id(cmd.request_id.as_deref())?;
    let state = ai_state(ctx)?;
    state.cancel(&engine_request_id(&request_id)).await;
    Ok(())
}

/// 🚀 Start with AI: a session in the todo's project working on it (no
/// worktree), acked with the run. Like a `start_run` that creates a session,
/// only for a Controller that can navigate to a run other than its linked one.
async fn start_ai(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    let key = cmd
        .client_msg_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| format!("todo_start_ai:{id}"));
    if let Some(key) = &key {
        if message_claim_as(ctx, cmd, key, ClaimResult::Run).await != MessageClaim::Fresh {
            return;
        }
    }
    let result = start_ai_run(ctx, cmd).await;
    if let Some(key) = &key {
        let mut idem = ctx.idem.lock().await;
        match &result {
            Ok(run_id) => idem.finish_message_with(key, Some(run_id)),
            Err(_) => idem.finish_message(key, false),
        }
    }
    let pushed = result.is_ok();
    finish(ctx, cmd, result.map(Some)).await;
    // The todo is now being worked on (status, linked session).
    if pushed {
        data::push_todos(ctx).await;
    }
}

async fn start_ai_run(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<String, Failure> {
    if !ctx.multi_run {
        return Err(RejectReason::NotAllowed.into());
    }
    let todo_id = valid_id(cmd.item_id.as_deref())?;
    if !data::exists(&ctx.db, "todos", &todo_id).await {
        return Err(RejectReason::NotFound.into());
    }
    let run_id = focus_ai::start_with_ai_inner(&ctx.app, &ctx.db, &ctx.registry, todo_id, false)
        .await
        .map_err(failed)?;
    ctx.subscriptions.lock().await.insert(run_id.clone());
    *ctx.focus_run_id.lock().await = Some(run_id.clone());
    Ok(run_id)
}

async fn send_settings(ctx: &HandlerCtx, settings: &FocusSettings) -> Result<(), Failure> {
    let settings = serde_json::to_value(settings).map_err(|e| failed(e.to_string()))?;
    send_payload(ctx, StreamPayload::FocusSettings { settings }).await;
    Ok(())
}

async fn settings_get(ctx: &HandlerCtx) -> FocusResult {
    let settings = focus_settings::load(&ctx.db).await.map_err(failed)?;
    send_settings(ctx, &settings).await
}

/// Save through the desktop's validation, then push the stored settings.
async fn settings_set(ctx: &HandlerCtx, cmd: &CmdPayload) -> FocusResult {
    let current = focus_settings::load(&ctx.db).await.map_err(failed)?;
    let merged = merge_settings(&current, cmd.settings.as_ref())?;
    let valid = merged.validated().map_err(|e| {
        tracing::debug!(event = "remote_focus_settings_invalid", error = %e);
        Failure::Failed("invalid".into())
    })?;
    let saved = focus_settings::save(&ctx.db, valid).await.map_err(failed)?;
    crate::focus::emit_todos_changed(&ctx.app);
    send_settings(ctx, &saved).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn errors_reach_the_wire_as_a_code_only() {
        for (e, code) in [
            (
                "project_required: pick a project for this todo first",
                "project_required",
            ),
            (
                "calendar_failed: Create event failed: 403 token ya29.SECRET",
                "calendar_failed",
            ),
            ("cancelled", "cancelled"),
            ("timeout", "timeout"),
            (" timeout ", "timeout"),
            // Anything else is opaque.
            ("todo not found: t1", "failed"),
            ("invalid source: empty link", "failed"),
            ("Create event request failed: dns", "failed"),
            ("Busy: x", "failed"),
            ("no-plan: x", "failed"),
            ("secret_token_ghp_abc", "failed"),
            ("", "failed"),
            (": x", "failed"),
        ] {
            assert_eq!(error_code(e), code, "{e}");
        }
        let long = format!("{}: x", "a".repeat(MAX_CODE_LEN + 1));
        assert_eq!(error_code(&long), "failed");
    }

    #[test]
    fn settings_merge_over_the_stored_ones() {
        let current = FocusSettings {
            morning_time: "08:00".into(),
            ..Default::default()
        };
        let s = merge_settings(
            &current,
            Some(
                &json!({ "work_start": "08:30", "work_days": [1, 2, 3], "notify_enabled": false }),
            ),
        )
        .unwrap();
        assert_eq!(s.work_start, "08:30");
        assert_eq!(s.work_days, vec![1, 2, 3]);
        assert!(!s.notify_enabled);
        // What the phone did not send is kept.
        assert_eq!(s.morning_time, "08:00");
        assert_eq!(s.work_end, current.work_end);
        // An older Controller's retired settings are ignored, not refused.
        let s = merge_settings(
            &current,
            Some(&json!({
                "work_start": "08:30",
                "ai_engine": "claude",
                "ai_model": "m",
                "calendar_account_id": null,
                "calendar_ids": ["x"],
                "calibration_enabled": false,
            })),
        )
        .unwrap();
        assert_eq!(
            s,
            FocusSettings {
                work_start: "08:30".into(),
                ..current.clone()
            }
        );

        let bad = |v: Value| merge_settings(&current, Some(&v)).unwrap_err();
        assert_eq!(bad(json!({ "unknown": 1 })), RejectReason::Malformed);
        assert_eq!(
            bad(json!({ "work_days": "weekdays" })),
            RejectReason::Malformed
        );
        assert_eq!(
            bad(json!({ "notify_enabled": "yes" })),
            RejectReason::Malformed
        );
        assert_eq!(bad(json!([1])), RejectReason::Malformed);
        assert_eq!(
            merge_settings(&current, None).unwrap_err(),
            RejectReason::Malformed
        );
        // Value rules are the desktop's: the merge itself accepts this…
        let s = merge_settings(&current, Some(&json!({ "work_end": "07:00" }))).unwrap();
        // …and `validated` (→ `invalid` on the wire) refuses it.
        assert!(s.validated().is_err());
    }

    #[test]
    fn focus_payload_shapes() {
        let v = serde_json::to_value(StreamPayload::FocusSettings {
            settings: serde_json::to_value(FocusSettings::default()).unwrap(),
        })
        .unwrap();
        assert_eq!(v["kind"], "focus_settings");
        assert_eq!(v["settings"]["work_start"], "09:00");
    }

    #[test]
    fn new_inbound_fields_parse() {
        let cmd: CmdPayload = serde_json::from_value(json!({
            "action": "focus_settings_set",
            "settings": { "work_start": "08:00" },
        }))
        .unwrap();
        assert_eq!(cmd.settings, Some(json!({ "work_start": "08:00" })));
        let old: CmdPayload = serde_json::from_value(json!({ "action": "todo_list" })).unwrap();
        assert!(old.settings.is_none());
    }

    fn cmd(v: Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn suggest_input_is_validated() {
        let ok = suggest_input(&cmd(json!({
            "action": "focus_ai_suggest",
            "request_id": "r1",
            "source_url": " https://github.com/o/r/issues/12 ",
            "project_id": "p1",
            "title": "  Fix it ",
        })))
        .unwrap();
        assert_eq!(ok.request_id, "r1");
        assert_eq!(ok.project_id.as_deref(), Some("p1"));
        assert_eq!(ok.title.as_deref(), Some("Fix it"));
        assert!(!ok.source_url.is_empty());
        let blank_title = suggest_input(&cmd(json!({
            "action": "focus_ai_suggest", "request_id": "r1", "source_url": "https://example.com/x", "title": "  ",
        })))
        .unwrap();
        assert_eq!(blank_title.title, None);
        for bad in [
            json!({ "action": "focus_ai_suggest", "source_url": "https://example.com/x" }),
            json!({ "action": "focus_ai_suggest", "request_id": "r1" }),
            json!({ "action": "focus_ai_suggest", "request_id": "r1", "source_url": "  " }),
            json!({ "action": "focus_ai_suggest", "request_id": "r1", "source_url": "https://example.com/x",
                    "title": "x".repeat(MAX_TODO_TEXT + 1) }),
        ] {
            assert_eq!(suggest_input(&cmd(bad)), Err(RejectReason::Malformed));
        }
    }

    #[test]
    fn a_controller_cancels_only_its_own_requests() {
        assert_eq!(engine_request_id("r1"), "remote:r1");
        assert_ne!(engine_request_id("r1"), "r1", "never a desktop request id");
    }

    #[test]
    fn suggest_results_carry_the_suggestion_or_a_code_only() {
        let s = crate::focus::ai::Suggestion {
            title: "Fix login".into(),
            due_date: Some("2026-06-02".into()),
            due_time: None,
            due_evidence: Some("by Tuesday".into()),
            priority: 1,
            estimate_min: 45,
            reason: "blocking".into(),
        };
        let v = serde_json::to_value(suggest_result("r1".into(), Ok(s))).unwrap();
        assert_eq!(v["kind"], "focus_ai_result");
        assert_eq!(v["request_id"], "r1");
        assert_eq!(v["ai_kind"], "suggest");
        assert_eq!(v["ok"], true);
        assert_eq!(v["result"]["title"], "Fix login");
        assert_eq!(v["result"]["estimate_min"], 45);
        assert!(v.get("error").is_none());

        let v = serde_json::to_value(suggest_result(
            "r2".into(),
            Err("engine_failed: provider said token sk-SECRET in https://x".into()),
        ))
        .unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"], "engine_failed");
        assert!(v.get("result").is_none());
        assert!(!v.to_string().contains("SECRET"));
    }
}
