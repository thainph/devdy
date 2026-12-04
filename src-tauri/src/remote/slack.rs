//! Remote Control Slack Threads: browsing threads, replying, and the thread
//! actions of the desktop window (rename, project, retranslate, add by link,
//! start a session from a thread) from the phone.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_SLACK`](crate::remote::protocol::FEATURE_SLACK) — the gate
//! lives in [`crate::remote::handler::handle`].
//!
//! Failures only ever put a short code on the wire; every outcome is audited
//! exactly once. What reaches the phone is message text, names, public avatar
//! URLs and file metadata — never file bytes, local paths or tokens.

use crate::remote::audit;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::focus::error_code;
use crate::remote::handler::{
    accept, command_ack, command_ack_for, command_ack_item, message_claim_as, reject, send_payload, ClaimResult,
    HandlerCtx,
};
use crate::remote::protocol::{
    CmdPayload, SlackFileWire, SlackMessageWire, SlackParticipantWire, SlackThreadDetailWire,
    SlackThreadSummaryWire, SlackUserWire, StreamPayload,
};
use crate::slack_threads::store::{self, SlackThreadSummary, SlackThreadView, ThreadActivity};
use std::collections::HashMap;
use tauri::Manager;

/// The longest request a phone may type when starting a session from a thread.
pub const MAX_START_PROMPT_CHARS: usize = 8000;

// ---- Wire shape ----------------------------------------------------------------

pub fn to_wire_summary(s: &SlackThreadSummary) -> SlackThreadSummaryWire {
    SlackThreadSummaryWire {
        id: s.id.clone(),
        title: s.title.clone(),
        workspace: s.workspace.clone().or_else(|| s.workspace_domain.clone()),
        channel: s.channel.clone(),
        preview: s.preview.clone(),
        fetch_status: s.fetch_status.clone(),
        new_count: s.new_count,
        reply_count: s.reply_count,
        updated_at: s.updated_at.clone(),
        project_id: s.project_id.clone(),
        fetched_at: s.fetched_at.clone(),
        title_custom: s.title_custom,
        thread_url: store::public_https_url(s.thread_url.clone()),
        last_reply_at: s.last_reply_at.clone(),
        participants: Vec::new(),
        participant_count: 0,
        last_author: None,
        last_text: None,
        last_by_me: None,
    }
}

/// A list row with who is talking and who spoke last.
pub fn to_wire_summary_with(s: &SlackThreadSummary, a: Option<&ThreadActivity>) -> SlackThreadSummaryWire {
    let mut w = to_wire_summary(s);
    if let Some(a) = a {
        w.participants = a
            .participants
            .iter()
            .map(|p| SlackParticipantWire {
                user_id: p.user_id.clone(),
                name: p.name.clone(),
                avatar_url: p.avatar_url.clone(),
                is_bot: p.is_bot,
            })
            .collect();
        w.participant_count = a.participant_count;
        w.last_author = a.last_author.clone();
        w.last_text = a.last_text.clone();
        w.last_by_me = a.last_by_me;
    }
    w
}

pub fn to_wire_message(m: &crate::slack_threads::store::SlackMessage) -> SlackMessageWire {
    let translated = m.text_vi.as_deref().filter(|vi| !vi.trim().is_empty() && *vi != m.text_raw);
    SlackMessageWire {
        ts: m.ts.clone(),
        author_name: m.author_name.clone(),
        // Prefer the translated text when available.
        text: translated.map(str::to_string).unwrap_or_else(|| m.text_raw.clone()),
        posted_at: m.posted_at.clone(),
        is_bot: m.bot_id.is_some(),
        user_id: m.user_id.clone(),
        avatar_url: m.avatar_url.clone(),
        text_original: translated.map(|_| m.text_raw.clone()),
        subtype: m.subtype.clone(),
        edited: m.edited_ts.is_some(),
        files: Vec::new(),
    }
}

/// The whole thread for the phone: messages with their files, the users and
/// channels its mentions name, and who "you" are.
pub fn to_wire_detail(view: &SlackThreadView, self_user_id: Option<String>) -> SlackThreadDetailWire {
    let files: HashMap<&str, &store::SlackFile> = view.files.iter().map(|f| (f.id.as_str(), f)).collect();
    let messages = view
        .messages
        .iter()
        .map(|m| {
            let mut w = to_wire_message(m);
            w.files = m
                .file_ids
                .iter()
                .filter_map(|id| files.get(id.as_str()))
                .map(|f| SlackFileWire {
                    name: f.name.clone(),
                    size: f.size,
                    mimetype: f.mime.clone(),
                    permalink: store::public_https_url(f.permalink.clone()),
                })
                .collect();
            w
        })
        .collect();
    SlackThreadDetailWire {
        summary: to_wire_summary(&view.summary),
        messages,
        users: view
            .users
            .iter()
            .map(|(id, u)| {
                (
                    id.clone(),
                    SlackUserWire {
                        name: u.display_name.clone(),
                        real_name: u.real_name.clone().filter(|r| *r != u.display_name),
                        avatar_url: u.avatar_url.clone(),
                        is_bot: u.is_bot,
                    },
                )
            })
            .collect(),
        channels: view.channels.clone(),
        self_user_id,
    }
}

/// What a session started from a thread is asked: the phone's request, then the
/// thread reference the AI resolves through the devdy MCP tools (the desktop's
/// `linkReference('slack', …)`).
pub fn start_prompt(request: &str, thread_id: &str, title: &str) -> String {
    let title = title.trim();
    let reference = if title.is_empty() {
        format!("[Slack] (id: {thread_id})")
    } else {
        format!("[Slack] {title} (id: {thread_id})")
    };
    let request = request.trim();
    if request.is_empty() {
        reference
    } else {
        format!("{request}\n\n{reference}")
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
        "slack_thread_retranslate" => finish(ctx, cmd, retranslate(ctx, cmd).await).await,
        "slack_thread_rename" => finish(ctx, cmd, rename(ctx, cmd).await).await,
        "slack_thread_set_project" => finish(ctx, cmd, set_project(ctx, cmd).await).await,
        "slack_thread_add" => {
            // A re-sent add (lost ack) is answered as a duplicate, not re-run.
            let key = claim_key(cmd, "slack-add");
            if let Some(key) = &key {
                if message_claim_as(ctx, cmd, key, ClaimResult::Item).await != MessageClaim::Fresh {
                    return;
                }
            }
            let result = add(ctx, cmd).await;
            if let Some(key) = &key {
                ctx.idem.lock().await.finish_message_with(key, result.as_ref().ok().map(String::as_str));
            }
            match result {
                Ok(id) => {
                    accept(ctx, "slack_thread_add", None, None).await;
                    command_ack_item(ctx, cmd, Some(id)).await;
                    let _ = list(ctx).await;
                }
                Err(e) => finish(ctx, cmd, Err(e)).await,
            }
        }
        "slack_thread_start_session" => {
            // Two taps (or a re-send after a lost ack) start one session.
            let key = claim_key(cmd, "slack-start");
            if let Some(key) = &key {
                if message_claim_as(ctx, cmd, key, ClaimResult::Run).await != MessageClaim::Fresh {
                    return;
                }
            }
            let result = start_session(ctx, cmd).await;
            if let Some(key) = &key {
                let mut idem = ctx.idem.lock().await;
                match &result {
                    Ok(Some(run_id)) => idem.finish_message_with(key, Some(run_id)),
                    Ok(None) => idem.finish_message(key, true),
                    Err(_) => idem.finish_message(key, false),
                }
            }
            finish(ctx, cmd, result).await
        }
        _ => finish(ctx, cmd, Err(Failure::Rejected(RejectReason::NotAllowed))).await,
    }
}

fn claim_key(cmd: &CmdPayload, prefix: &str) -> Option<String> {
    cmd.client_msg_id.as_deref().filter(|id| !id.is_empty()).map(|id| format!("{prefix}:{id}"))
}

fn item_id(cmd: &CmdPayload) -> Result<&str, Failure> {
    Ok(cmd.item_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or(RejectReason::Malformed)?)
}

fn slack_state(ctx: &HandlerCtx) -> Result<tauri::State<'_, crate::slack_threads::SlackThreadsState>, Failure> {
    ctx.app
        .try_state::<crate::slack_threads::SlackThreadsState>()
        .ok_or_else(|| Failure::Failed("not_configured".into()))
}

/// Tell the desktop window a thread changed (as its own commands do).
fn emit_changed(ctx: &HandlerCtx, id: &str) {
    if let Ok(state) = slack_state(ctx) {
        state.ctx().emit_changed(id, "updated");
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
    let threads = store::list(&ctx.db, None, None).await.map_err(failed_coded)?;
    // Rows without activity still list (the phone falls back to `preview`).
    let activity = store::activity(&ctx.db).await.unwrap_or_default();
    let threads = threads.iter().map(|s| to_wire_summary_with(s, activity.get(&s.id))).collect();
    send_payload(ctx, StreamPayload::SlackThreadList { threads }).await;
    Ok(None)
}

/// Send the full detail for one Slack thread, then mark it seen (as opening it
/// on the desktop does). The detail still carries the pre-open `new_count`, so
/// the phone can draw its "New" divider.
async fn get(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    let app_data = ctx.app.path().app_data_dir().map_err(failed)?;
    let view = store::get_view(&ctx.db, &app_data, id).await;
    let thread = match view {
        Ok(v) => {
            let me = store::self_user_id(&ctx.db, v.summary.team_id.as_deref()).await;
            Some(to_wire_detail(&v, me))
        }
        Err(e) if e.code == "not_found" => None,
        Err(e) => return Err(failed_coded(e)),
    };
    let unseen = thread.as_ref().is_some_and(|t| t.summary.new_count > 0);
    send_payload(ctx, StreamPayload::SlackThreadDetail { thread }).await;
    if unseen && store::mark_seen(&ctx.db, id).await.is_ok() {
        emit_changed(ctx, id);
    }
    Ok(None)
}

/// Post a reply to a Slack thread.
async fn reply(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    let text = cmd.text.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or(RejectReason::Malformed)?;
    slack_state(ctx)?.post_reply(id, text).await.map_err(failed_coded)?;
    Ok(None)
}

/// Re-fetch a Slack thread from Slack.
async fn refresh_thread(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    slack_state(ctx)?.refresh(id).await.map_err(failed_coded)?;
    Ok(None)
}

/// Re-translate every message of a thread (and refresh it from Slack).
async fn retranslate(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    slack_state(ctx)?.retranslate(id).await.map_err(failed_coded)?;
    Ok(None)
}

/// Rename a thread in Devdy only (Slack is untouched).
async fn rename(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    let title = cmd.title.as_deref().ok_or(RejectReason::Malformed)?;
    store::rename(&ctx.db, id, title).await.map_err(failed_coded)?;
    emit_changed(ctx, id);
    list(ctx).await
}

/// Assign a thread to a project; an absent or empty `project_id` clears it.
async fn set_project(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    store::set_project(&ctx.db, id, cmd.project_id.as_deref()).await.map_err(failed_coded)?;
    emit_changed(ctx, id);
    list(ctx).await
}

/// Add (or re-import) a thread by its Slack link; answers with the thread id.
async fn add(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<String, Failure> {
    let url = cmd.text.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or(RejectReason::Malformed)?;
    let project = cmd.project_id.as_deref().map(str::trim).filter(|p| !p.is_empty());
    let added = slack_state(ctx)?.add_thread(url, project, None, false).await.map_err(failed_coded)?;
    Ok(added.id)
}

/// Desktop "New session from thread": a fresh session in the chosen project
/// (the thread's when none is given), asked the phone's request with the
/// thread reference appended, and linked to the thread. Answers with the run.
///
/// With `draft` (host feature `linked_sessions`) the session is created and
/// linked but not started — the desktop's own flow: the Controller opens it
/// with the thread reference in its composer, and the user sends it.
async fn start_session(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    // Only a multi-run Controller can open a run other than its linked one.
    if !ctx.multi_run {
        return Err(RejectReason::NotAllowed.into());
    }
    let id = item_id(cmd)?;
    let request = cmd.text.as_deref().unwrap_or("");
    if request.chars().count() > MAX_START_PROMPT_CHARS {
        return Err(Failure::Failed("prompt_too_long".into()));
    }
    let summary = store::get_summary(&ctx.db, id).await.map_err(failed_coded)?;
    let project_id = cmd
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| summary.project_id.clone())
        .ok_or_else(|| Failure::Failed("need_project".into()))?;
    store::check_project(&ctx.db, &project_id).await.map_err(failed_coded)?;

    let engine = crate::remote::command::engine_hint(cmd.engine.as_deref())?;
    if cmd.draft == Some(true) {
        let target = crate::remote::links::LinkTarget::Slack;
        let run_id = crate::remote::links::create_linked_draft(ctx, target, id, &project_id, engine)
            .await
            .map_err(Failure::Failed)?;
        return Ok(Some(run_id));
    }
    let run_id = crate::remote::handler::create_session_run_for_remote(&ctx.db, &project_id, engine.clone())
        .await
        .map_err(failed)?;
    let payload = crate::commands::runs::StartRunPayload {
        run_id: run_id.clone(),
        engine_override: engine,
        permission_mode_override: cmd.permission_mode.clone().filter(|s| !s.trim().is_empty()),
        prompt_override: Some(start_prompt(request, id, &summary.title)),
        model_override: cmd.model.clone().filter(|s| !s.trim().is_empty()),
        images: Vec::new(),
        override_budget: false,
        append_system_prompt: None,
        conductor_token: None,
    };
    // Stream the new run to this Controller from its first event.
    ctx.subscriptions.lock().await.insert(run_id.clone());
    if let Err(e) =
        crate::commands::runs::start_run_inner(ctx.app.clone(), ctx.db.clone(), ctx.registry.clone(), payload).await
    {
        // Don't leave an empty session behind for a launch that never ran.
        ctx.subscriptions.lock().await.remove(&run_id);
        let _ = sqlx::query("DELETE FROM runs WHERE id = ? AND status = 'fetched'")
            .bind(&run_id)
            .execute(&ctx.db)
            .await;
        return Err(failed(e));
    }
    // The session is running: a failed link only loses the thread chip.
    match crate::slack_threads::run_links::link(&ctx.db, id, &run_id, "created_from_thread").await {
        Ok(_) => emit_changed(ctx, id),
        Err(e) => tracing::debug!(event = "remote_slack_link_failed", error = %e),
    }
    crate::remote::live_lists::emit_runs_changed(&ctx.app);
    Ok(Some(run_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::command::{is_allowed_action, is_read_only_action, slack_action_permitted};
    use crate::slack_threads::store::{SlackFile, SlackMessage, SlackUser, ThreadParticipant};
    use std::collections::BTreeMap;

    fn message(text_raw: &str, text_vi: Option<&str>) -> SlackMessage {
        SlackMessage {
            ts: "1700000000.000100".into(),
            seq: 1,
            user_id: Some("U1".into()),
            bot_id: None,
            author_name: "Alice".into(),
            avatar_path: Some("/local/cache/a.png".into()),
            avatar_url: Some("https://avatars.example.test/a.png".into()),
            subtype: None,
            text_raw: text_raw.into(),
            text_vi: text_vi.map(str::to_string),
            translate_status: "done".into(),
            translate_error: None,
            edited_ts: None,
            posted_at: "2026-12-01T00:00:00Z".into(),
            reactions: vec![],
            file_ids: vec![],
        }
    }

    fn summary() -> SlackThreadSummary {
        SlackThreadSummary {
            id: "t1".into(),
            title: "My thread".into(),
            title_custom: false,
            project_id: None,
            position: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
            updated_at: "2026-12-01T00:00:00Z".into(),
            workspace: Some("Acme".into()),
            workspace_domain: Some("acme.slack.com".into()),
            team_id: Some("T1".into()),
            channel: Some("general".into()),
            channel_id: Some("C1".into()),
            thread_url: Some("https://acme.slack.com/archives/C1/p1700000000000100".into()),
            thread_ts: Some("1700000000.000100".into()),
            fetch_status: "ready".into(),
            fetch_error_code: None,
            fetch_error: None,
            fetched_at: None,
            reply_count: 1,
            last_reply_ts: None,
            last_reply_at: None,
            new_count: 0,
            warnings: vec![],
            legacy: false,
            file_count: 1,
            preview: "Hello".into(),
            linked_run_count: 0,
        }
    }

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
    fn translated_message_carries_its_original() {
        let w = to_wire_message(&message("Konnichiwa", Some("Xin chào")));
        assert_eq!(w.text, "Xin chào");
        assert_eq!(w.text_original.as_deref(), Some("Konnichiwa"));
        assert_eq!(w.user_id.as_deref(), Some("U1"));
        assert_eq!(w.avatar_url.as_deref(), Some("https://avatars.example.test/a.png"));
    }

    #[test]
    fn untranslated_message_has_no_original() {
        for vi in [None, Some("same"), Some("  ")] {
            let w = to_wire_message(&message("same", vi));
            assert_eq!(w.text, "same");
            assert!(w.text_original.is_none());
        }
    }

    #[test]
    fn message_wire_never_carries_local_paths() {
        let v = serde_json::to_value(to_wire_message(&message("hi", None))).unwrap();
        let s = v.to_string();
        assert!(!s.contains("/local/cache"));
        // Older-Controller shape still there; new empty fields absent.
        assert_eq!(v["author_name"], "Alice");
        assert!(v.get("files").is_none());
        assert!(v.get("edited").is_none());
        assert!(v.get("text_original").is_none());
    }

    #[test]
    fn detail_carries_file_metadata_users_and_self() {
        let mut m = message("see file", None);
        m.file_ids = vec!["f1".into(), "missing".into()];
        m.edited_ts = Some("1700000001.000000".into());
        m.subtype = Some("tombstone".into());
        let file = SlackFile {
            id: "f1".into(),
            slack_file_id: Some("F1".into()),
            message_ts: Some(m.ts.clone()),
            name: "shot.png".into(),
            title: None,
            mime: Some("image/png".into()),
            filetype: Some("png".into()),
            size: 2048,
            file_path: Some("/local/files/shot.png".into()),
            download_status: "done".into(),
            download_error: None,
            width: None,
            height: None,
            permalink: Some("https://acme.slack.com/files/U1/F1/shot.png".into()),
            is_image: true,
        };
        let mut users = BTreeMap::new();
        users.insert(
            "U1".to_string(),
            SlackUser {
                user_id: "U1".into(),
                display_name: "Alice".into(),
                real_name: Some("Alice Example".into()),
                avatar_path: Some("/local/a.png".into()),
                avatar_url: Some("https://avatars.example.test/a.png".into()),
                is_bot: false,
            },
        );
        let mut channels = BTreeMap::new();
        channels.insert("C1".to_string(), "general".to_string());
        let view = SlackThreadView {
            summary: summary(),
            messages: vec![m],
            users,
            channels,
            files: vec![file],
            legacy_content: None,
        };
        let w = to_wire_detail(&view, Some("U1".into()));
        let msg = &w.messages[0];
        assert_eq!(msg.files.len(), 1);
        assert_eq!(msg.files[0].name, "shot.png");
        assert_eq!(msg.files[0].size, 2048);
        assert_eq!(msg.files[0].mimetype.as_deref(), Some("image/png"));
        assert!(msg.edited);
        assert_eq!(msg.subtype.as_deref(), Some("tombstone"));
        assert_eq!(w.users["U1"].name, "Alice");
        assert_eq!(w.users["U1"].real_name.as_deref(), Some("Alice Example"));
        assert_eq!(w.channels["C1"], "general");
        assert_eq!(w.self_user_id.as_deref(), Some("U1"));
        let s = serde_json::to_string(&w).unwrap();
        assert!(!s.contains("/local/"), "no local path reaches the phone: {s}");
        // The summary is still flattened for older Controllers.
        let v = serde_json::to_value(&w).unwrap();
        assert_eq!(v["id"], "t1");
        assert_eq!(v["workspace"], "Acme");
    }

    #[test]
    fn summary_wire_is_backward_compatible() {
        let v = serde_json::to_value(to_wire_summary(&summary())).unwrap();
        assert_eq!(v["id"], "t1");
        assert_eq!(v["new_count"], 0);
        // None / empty fields are absent.
        for absent in ["project_id", "fetched_at", "participants", "participant_count", "last_author", "last_by_me", "title_custom"] {
            assert!(v.get(absent).is_none(), "{absent} should be absent");
        }
        assert_eq!(v["thread_url"], "https://acme.slack.com/archives/C1/p1700000000000100");
    }

    #[test]
    fn summary_wire_with_activity() {
        let a = ThreadActivity {
            participants: vec![ThreadParticipant {
                user_id: Some("U2".into()),
                name: "Bob".into(),
                avatar_url: None,
                is_bot: false,
            }],
            participant_count: 4,
            last_author: Some("Bob".into()),
            last_text: Some("ok".into()),
            last_by_me: Some(false),
        };
        let v = serde_json::to_value(to_wire_summary_with(&summary(), Some(&a))).unwrap();
        assert_eq!(v["participants"][0]["name"], "Bob");
        assert_eq!(v["participant_count"], 4);
        assert_eq!(v["last_author"], "Bob");
        assert_eq!(v["last_text"], "ok");
        assert_eq!(v["last_by_me"], false);
    }

    #[test]
    fn start_prompt_appends_the_thread_reference() {
        assert_eq!(start_prompt("  Fix it ", "t1", "Login error"), "Fix it\n\n[Slack] Login error (id: t1)");
        assert_eq!(start_prompt("", "t1", "Login error"), "[Slack] Login error (id: t1)");
        assert_eq!(start_prompt("Go", "t1", " "), "Go\n\n[Slack] (id: t1)");
    }

    #[test]
    fn new_actions_are_allowed_slack_gated_and_on_the_command_budget() {
        for a in ["slack_thread_rename", "slack_thread_set_project", "slack_thread_retranslate", "slack_thread_add", "slack_thread_start_session"] {
            assert!(is_allowed_action(a), "{a}");
            assert!(!slack_action_permitted(a, false), "{a} needs the flag");
            assert!(slack_action_permitted(a, true), "{a}");
            assert!(!is_read_only_action(a), "{a} is mutating");
        }
    }
}
