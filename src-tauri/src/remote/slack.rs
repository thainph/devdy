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
//! URLs and file metadata — never local paths or tokens. The only file bytes
//! are a downloaded image's (`slack_file_get`, [`FEATURE_SLACK_FILES`]): read
//! from the Host's own copy, size-limited and checked to be an image, so the
//! Slack token and the file's private URL stay on the Host.
//!
//! With [`FEATURE_SLACK_LIVE`] the list, the open thread and job progress are
//! pushed as the desktop window's events fire ([`start_live_slack`]).
//!
//! [`FEATURE_SLACK_FILES`]: crate::remote::protocol::FEATURE_SLACK_FILES
//! [`FEATURE_SLACK_LIVE`]: crate::remote::protocol::FEATURE_SLACK_LIVE

use crate::remote::audit;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::focus::error_code;
use crate::remote::handler::{
    accept, command_ack, command_ack_for, command_ack_item, message_claim_as, reject, send_payload,
    ClaimResult, HandlerCtx,
};
use crate::remote::protocol::{
    CmdPayload, SlackCustomerWire, SlackFileWire, SlackMessageWire, SlackParticipantWire,
    SlackProgressWire, SlackReactionWire, SlackThreadDetailWire, SlackThreadSummaryWire,
    SlackUserWire, StreamPayload,
};
use crate::slack_threads::provider::Provider;
use crate::slack_threads::store::{self, SlackThreadSummary, SlackThreadView, ThreadActivity};
use crate::slack_threads::{provider_label, SlackThreadsState};
use base64::Engine as _;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Listener, Manager};

/// The longest request a phone may type when starting a session from a thread.
pub const MAX_START_PROMPT_CHARS: usize = 8000;
/// Longest search a Controller may send with `slack_threads_list`.
pub const MAX_QUERY_CHARS: usize = 200;
/// A job error's English detail is cut to this many characters.
const MAX_ERROR_DETAIL_CHARS: usize = 500;
/// A legacy snapshot's markdown is cut to this many characters.
const MAX_LEGACY_CHARS: usize = 256 * 1024;
/// Largest image `slack_file_get` hands over (the file viewer's limit).
pub const MAX_IMAGE_BYTES: u64 = crate::remote::files::IMAGE_MAX;
/// Reply translations one Controller may have in flight at once.
const MAX_TRANSLATIONS_IN_FLIGHT: usize = 2;
/// How long the live listener lets a burst of changes settle.
const LIVE_DEBOUNCE: Duration = Duration::from_millis(300);

/// What one Controller looks at in Slack, so a live push re-sends what it
/// shows: the list (with its search) once asked for, and the open thread.
#[derive(Debug, Default)]
pub struct SlackView {
    listed: bool,
    query: Option<String>,
    open_id: Option<String>,
    translating: usize,
}

fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => s[..i].to_string(),
        None => s.to_string(),
    }
}

// ---- Wire shape ----------------------------------------------------------------

pub fn to_wire_summary(s: &SlackThreadSummary) -> SlackThreadSummaryWire {
    SlackThreadSummaryWire {
        id: s.id.clone(),
        provider: Some(s.provider),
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
        workspace_domain: s.workspace_domain.clone(),
        team_id: s.team_id.clone(),
        fetch_error_code: s.fetch_error_code.clone(),
        fetch_error: s
            .fetch_error
            .as_deref()
            .map(|e| cut(e, MAX_ERROR_DETAIL_CHARS)),
        warnings: s.warnings.clone(),
        legacy: s.legacy,
        linked_run_count: s.linked_run_count,
        untranslated_count: s.untranslated_count,
    }
}

/// A list row with who is talking and who spoke last.
pub fn to_wire_summary_with(
    s: &SlackThreadSummary,
    a: Option<&ThreadActivity>,
) -> SlackThreadSummaryWire {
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
    let translated = m
        .text_vi
        .as_deref()
        .filter(|vi| !vi.trim().is_empty() && *vi != m.text_raw);
    SlackMessageWire {
        ts: m.ts.clone(),
        author_name: m.author_name.clone(),
        // Prefer the translated text when available.
        text: translated
            .map(str::to_string)
            .unwrap_or_else(|| m.text_raw.clone()),
        posted_at: m.posted_at.clone(),
        is_bot: m.bot_id.is_some(),
        user_id: m.user_id.clone(),
        avatar_url: m.avatar_url.clone(),
        text_original: translated.map(|_| m.text_raw.clone()),
        subtype: m.subtype.clone(),
        edited: m.edited_ts.is_some(),
        files: Vec::new(),
        translate_status: Some(m.translate_status.clone()).filter(|s| !s.is_empty()),
        translate_error: m
            .translate_error
            .as_deref()
            .map(|e| cut(e, MAX_ERROR_DETAIL_CHARS)),
        reactions: m
            .reactions
            .iter()
            .map(|r| SlackReactionWire {
                name: r.name.clone(),
                count: r.count,
            })
            .collect(),
    }
}

/// The whole thread for the phone: messages with their files, the users and
/// channels its mentions name, and who "you" are.
pub fn to_wire_detail(
    view: &SlackThreadView,
    self_user_id: Option<String>,
) -> SlackThreadDetailWire {
    let files: HashMap<&str, &store::SlackFile> =
        view.files.iter().map(|f| (f.id.as_str(), f)).collect();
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
                    id: Some(f.id.clone()),
                    title: f.title.clone(),
                    filetype: f.filetype.clone(),
                    download_status: Some(f.download_status.clone()),
                    is_image: f.is_image
                        && image_mime_allowed(f.mime.as_deref())
                        && f.size as u64 <= MAX_IMAGE_BYTES,
                    width: f.width,
                    height: f.height,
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
        legacy_content: if view.summary.legacy && view.messages.is_empty() {
            view.legacy_content
                .as_deref()
                .map(|c| cut(c, MAX_LEGACY_CHARS))
        } else {
            None
        },
    }
}

/// The image types `slack_file_get` hands over: raster formats a browser
/// shows in an `<img>` (no SVG, which can carry script).
fn image_mime_allowed(mime: Option<&str>) -> bool {
    matches!(
        mime,
        Some("image/png" | "image/jpeg" | "image/jpg" | "image/gif" | "image/webp")
    )
}

/// The image type of `bytes` from their magic number, if one we hand over.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// `rel` (a `slack_files.file_path`, relative to the app data dir) as a path
/// inside `app_data`, or None when it would leave it.
pub fn file_inside(app_data: &Path, rel: &str) -> Option<std::path::PathBuf> {
    use std::path::Component;
    let rel_path = Path::new(rel);
    if rel.is_empty()
        || !rel_path
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let root = app_data.canonicalize().ok()?;
    let full = app_data.join(rel_path).canonicalize().ok()?;
    full.starts_with(&root).then_some(full)
}

/// What a session started from a thread is asked: the phone's request, then the
/// thread reference the AI resolves through the devdy MCP tools (the desktop's
/// `linkReference('slack', …)`).
pub fn start_prompt(request: &str, provider: Provider, thread_id: &str, title: &str) -> String {
    let title = title.trim();
    let service = provider_label(provider);
    let reference = if title.is_empty() {
        format!("[{service}] (id: {thread_id})")
    } else {
        format!("[{service}] {title} (id: {thread_id})")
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
        "slack_threads_list" => finish(ctx, cmd, list_cmd(ctx, cmd).await).await,
        "slack_thread_get" => finish(ctx, cmd, get(ctx, cmd).await).await,
        "slack_thread_delete" => finish(ctx, cmd, delete(ctx, cmd).await).await,
        "slack_reply_translate" => finish(ctx, cmd, translate_reply(ctx, cmd).await).await,
        "slack_customers_list" => finish(ctx, cmd, customers(ctx).await).await,
        "slack_customer_mark" => finish(ctx, cmd, customer_mark(ctx, cmd, true).await).await,
        "slack_customer_unmark" => finish(ctx, cmd, customer_mark(ctx, cmd, false).await).await,
        "slack_token_status" => {
            let result = match slack_state(ctx) {
                Ok(state) => token_status(&state).await,
                Err(e) => Err(e),
            };
            let result = match result {
                Ok(payload) => {
                    send_payload(ctx, payload).await;
                    Ok(None)
                }
                Err(e) => Err(e),
            };
            finish(ctx, cmd, result).await
        }
        "slack_file_get" => finish(ctx, cmd, file_get(ctx, cmd).await).await,
        "slack_thread_reply" => {
            // A re-sent reply (lost ack) carries the same client_msg_id: posted
            // once; a re-send while the first is still posting is not accepted.
            let key = cmd
                .client_msg_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(|id| format!("slack:{id}"));
            if let Some(key) = &key {
                if crate::remote::handler::message_claim(ctx, cmd, key).await != MessageClaim::Fresh
                {
                    return;
                }
            }
            let result = match slack_state(ctx) {
                Ok(state) => reply(&state, cmd).await,
                Err(e) => Err(e),
            };
            if let Some(key) = &key {
                ctx.idem.lock().await.finish_message(key, result.is_ok());
            }
            finish(ctx, cmd, result).await
        }
        "slack_thread_refresh" => finish(ctx, cmd, refresh_thread(ctx, cmd).await).await,
        "slack_thread_retranslate" => finish(ctx, cmd, retranslate(ctx, cmd).await).await,
        "slack_translate_thread" => finish(ctx, cmd, translate_thread(ctx, cmd).await).await,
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
            let result = match slack_state(ctx) {
                Ok(state) => add(&state, cmd).await,
                Err(e) => Err(e),
            };
            if let Some(key) = &key {
                ctx.idem
                    .lock()
                    .await
                    .finish_message_with(key, result.as_ref().ok().map(String::as_str));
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
    cmd.client_msg_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| format!("{prefix}:{id}"))
}

fn item_id(cmd: &CmdPayload) -> Result<&str, Failure> {
    Ok(cmd
        .item_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(RejectReason::Malformed)?)
}

fn slack_state(ctx: &HandlerCtx) -> Result<tauri::State<'_, SlackThreadsState>, Failure> {
    ctx.app
        .try_state::<SlackThreadsState>()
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

/// `slack_threads_list`: the list, filtered by `query` (the desktop's search:
/// titles, channels, workspaces and message text). Live pushes keep using it.
async fn list_cmd(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let query = cmd
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty());
    if query.is_some_and(|q| q.chars().count() > MAX_QUERY_CHARS) {
        return Err(RejectReason::Malformed.into());
    }
    if let Ok(mut view) = ctx.slack_view.lock() {
        view.listed = true;
        view.query = query.map(str::to_string);
    }
    list(ctx).await
}

/// Send the Slack thread list (with the Controller's current search).
async fn list(ctx: &HandlerCtx) -> SlackResult {
    let query = ctx.slack_view.lock().ok().and_then(|v| v.query.clone());
    let threads = store::list(&ctx.db, None, query.as_deref())
        .await
        .map_err(failed_coded)?;
    // Rows without activity still list (the phone falls back to `preview`).
    let activity = store::activity(&ctx.db).await.unwrap_or_default();
    let threads = threads
        .iter()
        .map(|s| to_wire_summary_with(s, activity.get(&s.id)))
        .collect();
    send_payload(ctx, StreamPayload::SlackThreadList { threads, query }).await;
    Ok(None)
}

/// Send the full detail for one Slack thread, then mark it seen (as opening it
/// on the desktop does). The detail still carries the pre-open `new_count`, so
/// the phone can draw its "New" divider.
async fn get(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    if let Ok(mut view) = ctx.slack_view.lock() {
        view.open_id = Some(id.to_string());
    }
    send_detail(ctx, id, true).await
}

/// Push one thread's detail (None when it is gone); `mark_seen` marks it seen
/// afterwards when it had unseen messages.
async fn send_detail(ctx: &HandlerCtx, id: &str, mark_seen: bool) -> SlackResult {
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
    let unseen = mark_seen && thread.as_ref().is_some_and(|t| t.summary.new_count > 0);
    send_payload(ctx, StreamPayload::SlackThreadDetail { thread }).await;
    if unseen && store::mark_seen(&ctx.db, id).await.is_ok() {
        emit_changed(ctx, id);
    }
    Ok(None)
}

/// Post a reply to a Slack thread.
async fn reply(state: &SlackThreadsState, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    let text = cmd
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(RejectReason::Malformed)?;
    state.post_reply(id, text).await.map_err(failed_coded)?;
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
    slack_state(ctx)?
        .retranslate(id)
        .await
        .map_err(failed_coded)?;
    Ok(None)
}

/// Translate a thread's untranslated messages without fetching it again.
async fn translate_thread(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    slack_state(ctx)?
        .translate(id)
        .await
        .map_err(failed_coded)?;
    Ok(None)
}

/// Rename a thread in Devdy only (Slack is untouched).
async fn rename(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    let title = cmd.title.as_deref().ok_or(RejectReason::Malformed)?;
    store::rename(&ctx.db, id, title)
        .await
        .map_err(failed_coded)?;
    emit_changed(ctx, id);
    list(ctx).await
}

/// Assign a thread to a project; an absent or empty `project_id` clears it.
async fn set_project(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    store::set_project(&ctx.db, id, cmd.project_id.as_deref())
        .await
        .map_err(failed_coded)?;
    emit_changed(ctx, id);
    list(ctx).await
}

/// Add (or re-import) a thread by its Slack link; answers with the thread id.
async fn add(state: &SlackThreadsState, cmd: &CmdPayload) -> Result<String, Failure> {
    let url = cmd
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(RejectReason::Malformed)?;
    let project = cmd
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let added = state
        .add_thread(url, project, None, false)
        .await
        .map_err(failed_coded)?;
    Ok(added.id)
}

/// Delete a thread (its messages, files and folder), as the desktop's
/// Delete; the list is pushed again.
async fn delete(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    store::get_summary(&ctx.db, id)
        .await
        .map_err(failed_coded)?;
    slack_state(ctx)?
        .delete(&[id.to_string()])
        .await
        .map_err(failed_coded)?;
    if let Ok(mut view) = ctx.slack_view.lock() {
        if view.open_id.as_deref() == Some(id) {
            view.open_id = None;
        }
    }
    // A live Controller hears it from the `deleted` event as well.
    if !ctx.slack_live {
        send_payload(
            ctx,
            StreamPayload::SlackThreadRemoved { id: id.to_string() },
        )
        .await;
    }
    list(ctx).await
}

/// Translate a reply draft into English, as the desktop composer does (the
/// popover's warm translate sidecar). A model turn can take a while, so it
/// runs on its own task: the command is acked once queued and the result is
/// pushed as a [`StreamPayload::SlackReplyTranslation`] for `client_msg_id`.
async fn translate_reply(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) -> SlackResult {
    let key = cmd
        .client_msg_id
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty() && k.len() <= 128);
    let key = key.ok_or(RejectReason::Malformed)?.to_string();
    let text = cmd
        .text
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or(RejectReason::Malformed)?;
    if text.chars().count() > crate::slack_threads::MAX_REPLY_CHARS {
        return Err(Failure::Failed("reply_too_long".into()));
    }
    {
        let mut view = ctx
            .slack_view
            .lock()
            .map_err(|_| Failure::Failed("failed".into()))?;
        if view.translating >= MAX_TRANSLATIONS_IN_FLIGHT {
            return Err(Failure::Failed("busy".into()));
        }
        view.translating += 1;
    }
    let text = text.to_string();
    let weak = Arc::downgrade(ctx);
    let app = ctx.app.clone();
    // Gives the slot back however the task ends (a panic or a cancel included).
    let slot_ctx = weak.clone();
    let slot = OnDrop(Some(move || {
        if let Some(ctx) = slot_ctx.upgrade() {
            if let Ok(mut view) = ctx.slack_view.lock() {
                view.translating = view.translating.saturating_sub(1);
            }
        }
    }));
    tokio::spawn(async move {
        let db = app.state::<crate::db::Db>();
        let state = app.state::<crate::commands::translate::TranslateState>();
        let result =
            crate::commands::slack_threads::translate_reply(&app, &db, &state, &text).await;
        drop(slot);
        let Some(ctx) = weak.upgrade() else { return };
        let (text, error_code) = match result {
            Ok(t) => (Some(t), None),
            Err(e) => {
                tracing::debug!(event = "remote_slack_translate_failed", error = %e);
                (None, Some(e.code))
            }
        };
        send_payload(
            &ctx,
            StreamPayload::SlackReplyTranslation {
                client_msg_id: key,
                text,
                error_code,
            },
        )
        .await;
    });
    Ok(None)
}

/// Runs its closure once when dropped: how a reply translation gives back
/// its [`SlackView::translating`] slot whether its task ends, panics or is
/// cancelled.
struct OnDrop<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Push the customer keys (team + user ids).
async fn customers(ctx: &HandlerCtx) -> SlackResult {
    let app_data = ctx.app.path().app_data_dir().map_err(failed)?;
    let list = crate::slack_threads::customers::list(&ctx.db, &app_data)
        .await
        .map_err(failed_coded)?;
    let customers = list
        .into_iter()
        .map(|c| SlackCustomerWire {
            team_id: c.team_id,
            user_id: c.user_id,
        })
        .collect();
    send_payload(ctx, StreamPayload::SlackCustomers { customers }).await;
    Ok(None)
}

/// Mark (or unmark) a thread's sender as a customer of its workspace, with
/// the thread's project as the desktop does; the list is pushed again.
async fn customer_mark(ctx: &HandlerCtx, cmd: &CmdPayload, mark: bool) -> SlackResult {
    let id = item_id(cmd)?;
    let user = cmd
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or(RejectReason::Malformed)?;
    let summary = store::get_summary(&ctx.db, id)
        .await
        .map_err(failed_coded)?;
    let team = summary
        .team_id
        .as_deref()
        .ok_or_else(|| Failure::Failed("invalid_user".into()))?;
    let changed = if mark {
        crate::slack_threads::customers::set(
            &ctx.db,
            team,
            user,
            summary.project_id.as_deref(),
            None,
        )
        .await
        .map_err(failed_coded)?;
        true
    } else {
        crate::slack_threads::customers::remove(&ctx.db, team, user)
            .await
            .map_err(failed_coded)?
    };
    if changed {
        crate::commands::slack_threads::customers_changed(&ctx.app);
    }
    customers(ctx).await
}

/// Whether a Slack token and a Discord bot token are set up (the "+ New" dialog's warning). Only the
/// state crosses the wire — never the token or which workspaces have one.
async fn token_status(state: &SlackThreadsState) -> Result<StreamPayload, Failure> {
    let status = state.ctx().token_status().await.map_err(failed_coded)?;
    let discord_token = matches!(state.ctx().discord.token().await, Ok(Some(_)));
    Ok(StreamPayload::SlackTokenStatus {
        state: status.state.to_string(),
        discord_token: Some(discord_token),
    })
}

/// A downloaded image of a thread, from the Host's own copy: an allowed
/// raster type (checked on the bytes too), at most [`MAX_IMAGE_BYTES`], and
/// inside the app data dir.
async fn file_get(ctx: &HandlerCtx, cmd: &CmdPayload) -> SlackResult {
    let id = item_id(cmd)?;
    let row: Option<(Option<String>, Option<String>, String)> =
        sqlx::query_as("SELECT file_path, mime, download_status FROM slack_files WHERE id = ?")
            .bind(id)
            .fetch_optional(&ctx.db)
            .await
            .map_err(failed)?;
    let (rel, mime, status) = row.ok_or_else(|| Failure::Failed("not_found".into()))?;
    if status != "done" {
        return Err(Failure::Failed("not_found".into()));
    }
    if !image_mime_allowed(mime.as_deref()) {
        return Err(Failure::Failed("not_image".into()));
    }
    let app_data = slack_state(ctx)?.ctx().app_data.clone();
    let path = rel
        .as_deref()
        .and_then(|r| file_inside(&app_data, r))
        .ok_or_else(|| Failure::Failed("not_found".into()))?;
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|_| Failure::Failed("not_found".into()))?;
    if !meta.is_file() {
        return Err(Failure::Failed("not_found".into()));
    }
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(Failure::Failed("too_large".into()));
    }
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| Failure::Failed("failed".into()))?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(Failure::Failed("too_large".into()));
    }
    let mime = sniff_image(&bytes).ok_or_else(|| Failure::Failed("not_image".into()))?;
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    send_payload(
        ctx,
        StreamPayload::SlackFileData {
            file_id: id.to_string(),
            mime: mime.to_string(),
            data,
        },
    )
    .await;
    Ok(None)
}

// ---- Live ----------------------------------------------------------------------

/// What a burst of Slack events owes the Controller.
#[derive(Debug, Default)]
struct LiveDue {
    /// Threads that changed; `""` = every thread.
    changed: HashSet<String>,
    removed: HashSet<String>,
    customers: bool,
}

enum LiveEvent {
    Changed { id: String, action: String },
    Customers,
}

/// The listeners of one `slack_live` session and the task that pushes.
/// Dropped with the session's [`HandlerCtx`].
pub struct LiveSlack {
    app: tauri::AppHandle,
    listeners: [tauri::EventId; 3],
    task: tokio::task::AbortHandle,
}

impl Drop for LiveSlack {
    fn drop(&mut self) {
        for listener in self.listeners {
            self.app.unlisten(listener);
        }
        self.task.abort();
    }
}

/// The `{ id, action }` of a `slack-threads://changed` event.
fn parse_changed(payload: &str) -> Option<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    let id = v.get("id")?.as_str()?.to_string();
    let action = v
        .get("action")
        .and_then(|a| a.as_str())
        .unwrap_or("updated")
        .to_string();
    Some((id, action))
}

/// A `slack-threads://progress` event as the wire's progress.
pub fn parse_progress(payload: &str) -> Option<SlackProgressWire> {
    let v: serde_json::Value = serde_json::from_str(payload).ok()?;
    Some(SlackProgressWire {
        id: v.get("id")?.as_str()?.to_string(),
        status: v.get("status")?.as_str()?.to_string(),
        phase: v.get("phase")?.as_str()?.to_string(),
        done: v.get("done").and_then(|d| d.as_i64()).unwrap_or(0),
        total: v.get("total").and_then(|t| t.as_i64()),
        error_code: v
            .get("errorCode")
            .and_then(|e| e.as_str())
            .map(str::to_string),
    })
}

/// Push the Slack list, the open thread and job progress to a `slack_live`
/// session as they change on the Host — the desktop window's
/// `slack-threads://changed` / `progress` listeners. Nothing is pushed
/// before the Controller first lists threads.
pub fn start_live_slack(ctx: &Arc<HandlerCtx>) {
    if !ctx.slack || !ctx.slack_live {
        return;
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<LiveEvent>();
    let changed_tx = tx.clone();
    let changed = ctx
        .app
        .listen_any(crate::slack_threads::CHANGED_EVENT, move |e| {
            if let Some((id, action)) = parse_changed(e.payload()) {
                let _ = changed_tx.send(LiveEvent::Changed { id, action });
            }
        });
    let customers_tx = tx;
    let customers_listener = ctx.app.listen_any(
        crate::slack_threads::customers::CUSTOMERS_CHANGED_EVENT,
        move |_| {
            let _ = customers_tx.send(LiveEvent::Customers);
        },
    );
    // Progress is already throttled by the job (≤ 4/s per thread): forwarded
    // as it comes, from its own small task so it never waits on a list push.
    let (ptx, mut prx) = tokio::sync::mpsc::unbounded_channel::<SlackProgressWire>();
    let progress = ctx
        .app
        .listen_any(crate::slack_threads::PROGRESS_EVENT, move |e| {
            if let Some(p) = parse_progress(e.payload()) {
                let _ = ptx.send(p);
            }
        });
    let weak = Arc::downgrade(ctx);
    let weak_progress = weak.clone();
    let progress_task = tokio::spawn(async move {
        while let Some(p) = prx.recv().await {
            let Some(ctx) = weak_progress.upgrade() else {
                break;
            };
            if ctx.slack_view.lock().is_ok_and(|v| v.listed) {
                send_payload(&ctx, StreamPayload::SlackThreadProgress { progress: p }).await;
            }
        }
    });
    let task = tokio::spawn(async move {
        while let Some(first) = rx.recv().await {
            tokio::time::sleep(LIVE_DEBOUNCE).await;
            let mut due = LiveDue::default();
            let take = |ev: LiveEvent, due: &mut LiveDue| match ev {
                LiveEvent::Changed { id, action } => {
                    if action == "deleted" {
                        due.removed.insert(id.clone());
                    }
                    due.changed.insert(id);
                }
                LiveEvent::Customers => due.customers = true,
            };
            take(first, &mut due);
            while let Ok(more) = rx.try_recv() {
                take(more, &mut due);
            }
            let Some(ctx) = weak.upgrade() else { break };
            push_due(&ctx, due).await;
        }
        progress_task.abort();
    });
    let _ = ctx.live_slack.set(LiveSlack {
        app: ctx.app.clone(),
        listeners: [changed, customers_listener, progress],
        task: task.abort_handle(),
    });
}

async fn push_due(ctx: &HandlerCtx, due: LiveDue) {
    let (listed, open_id) = match ctx.slack_view.lock() {
        Ok(v) => (v.listed, v.open_id.clone()),
        Err(_) => return,
    };
    if !listed {
        return;
    }
    for id in &due.removed {
        send_payload(ctx, StreamPayload::SlackThreadRemoved { id: id.clone() }).await;
    }
    if due.customers {
        let _ = customers(ctx).await;
    }
    if !due.changed.is_empty() {
        let _ = list(ctx).await;
    }
    if let Some(open) = open_id {
        if due.removed.contains(&open) {
            if let Ok(mut v) = ctx.slack_view.lock() {
                v.open_id = None;
            }
        } else if due.changed.contains(&open) || due.changed.contains("") {
            // Not marked seen here: the Controller re-opens it once on screen.
            let _ = send_detail(ctx, &open, false).await;
        }
    }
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
    let summary = store::get_summary(&ctx.db, id)
        .await
        .map_err(failed_coded)?;
    let project_id = cmd
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| summary.project_id.clone())
        .ok_or_else(|| Failure::Failed("need_project".into()))?;
    store::check_project(&ctx.db, &project_id)
        .await
        .map_err(failed_coded)?;

    if cmd.draft == Some(true) {
        let target = crate::remote::links::LinkTarget::Slack;
        let run_id = crate::remote::links::create_linked_draft(ctx, target, id, &project_id)
            .await
            .map_err(Failure::Failed)?;
        return Ok(Some(run_id));
    }
    let run_id = crate::remote::handler::create_session_run_for_remote(&ctx.db, &project_id)
        .await
        .map_err(failed)?;
    let payload = crate::commands::runs::StartRunPayload {
        run_id: run_id.clone(),
        permission_mode_override: cmd.permission_mode.clone().filter(|s| !s.trim().is_empty()),
        prompt_override: Some(start_prompt(request, summary.provider, id, &summary.title)),
        images: Vec::new(),
        override_budget: false,
        append_system_prompt: None,
        conductor_token: None,
    };
    // Stream the new run to this Controller from its first event.
    ctx.subscriptions.lock().await.insert(run_id.clone());
    if let Err(e) = crate::commands::runs::start_run_inner(
        ctx.app.clone(),
        ctx.db.clone(),
        ctx.registry.clone(),
        payload,
    )
    .await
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

    #[tokio::test]
    async fn a_translation_slot_comes_back_even_when_its_task_panics() {
        let view = Arc::new(std::sync::Mutex::new(SlackView {
            translating: 2,
            ..Default::default()
        }));
        let release = |view: Arc<std::sync::Mutex<SlackView>>| {
            OnDrop(Some(move || {
                let mut v = view.lock().unwrap();
                v.translating = v.translating.saturating_sub(1);
            }))
        };
        let slot = release(view.clone());
        let panicked = tokio::spawn(async move {
            let _slot = slot;
            panic!("translate sidecar crashed");
        })
        .await;
        assert!(panicked.is_err());
        assert_eq!(view.lock().unwrap().translating, 1);
        // A task that finishes normally gives it back once, not twice.
        let slot = release(view.clone());
        tokio::spawn(async move { drop(slot) }).await.unwrap();
        assert_eq!(view.lock().unwrap().translating, 0);
    }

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
            provider: Provider::Slack,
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
            untranslated_count: 0,
        }
    }

    #[test]
    fn slack_thread_list_payload_shape() {
        let p = StreamPayload::SlackThreadList {
            threads: vec![],
            query: None,
        };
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
        assert_eq!(
            w.avatar_url.as_deref(),
            Some("https://avatars.example.test/a.png")
        );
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
        assert!(
            !s.contains("/local/"),
            "no local path reaches the phone: {s}"
        );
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
        for absent in [
            "project_id",
            "fetched_at",
            "participants",
            "participant_count",
            "last_author",
            "last_by_me",
            "title_custom",
        ] {
            assert!(v.get(absent).is_none(), "{absent} should be absent");
        }
        assert_eq!(
            v["thread_url"],
            "https://acme.slack.com/archives/C1/p1700000000000100"
        );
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
        assert_eq!(
            start_prompt("  Fix it ", Provider::Slack, "t1", "Login error"),
            "Fix it\n\n[Slack] Login error (id: t1)"
        );
        assert_eq!(
            start_prompt("", Provider::Slack, "t1", "Login error"),
            "[Slack] Login error (id: t1)"
        );
        assert_eq!(
            start_prompt("Go", Provider::Slack, "t1", " "),
            "Go\n\n[Slack] (id: t1)"
        );
    }

    #[test]
    fn parity_actions_are_allowed_and_slack_gated() {
        for a in [
            "slack_thread_delete",
            "slack_reply_translate",
            "slack_customers_list",
            "slack_customer_mark",
            "slack_customer_unmark",
            "slack_token_status",
            "slack_file_get",
        ] {
            assert!(is_allowed_action(a), "{a}");
            assert!(!slack_action_permitted(a, false), "{a} needs the flag");
            assert!(slack_action_permitted(a, true), "{a}");
        }
        for a in [
            "slack_customers_list",
            "slack_token_status",
            "slack_file_get",
        ] {
            assert!(is_read_only_action(a), "{a} is a read");
        }
        for a in [
            "slack_thread_delete",
            "slack_reply_translate",
            "slack_customer_mark",
            "slack_customer_unmark",
        ] {
            assert!(!is_read_only_action(a), "{a} is mutating");
        }
    }

    #[test]
    fn hello_advertises_the_parity_features() {
        use crate::remote::protocol::{FEATURE_SLACK_FILES, FEATURE_SLACK_PARITY, HOST_FEATURES};
        assert!(HOST_FEATURES.contains(&FEATURE_SLACK_PARITY));
        assert!(HOST_FEATURES.contains(&FEATURE_SLACK_FILES));
    }

    #[test]
    fn summary_wire_carries_status_fields() {
        let mut s = summary();
        s.fetch_status = "error".into();
        s.fetch_error_code = Some("no_token".into());
        s.fetch_error = Some("x".repeat(2000));
        s.warnings = vec!["files_partial".into()];
        s.legacy = true;
        s.linked_run_count = 2;
        let v = serde_json::to_value(to_wire_summary(&s)).unwrap();
        assert_eq!(v["fetch_error_code"], "no_token");
        assert_eq!(
            v["fetch_error"].as_str().unwrap().chars().count(),
            MAX_ERROR_DETAIL_CHARS
        );
        assert_eq!(v["warnings"][0], "files_partial");
        assert_eq!(v["legacy"], true);
        assert_eq!(v["linked_run_count"], 2);
        assert_eq!(v["workspace_domain"], "acme.slack.com");
        assert_eq!(v["team_id"], "T1");
    }

    #[test]
    fn message_wire_carries_translate_status_and_reactions() {
        let mut m = message("hi", None);
        m.translate_status = "error".into();
        m.translate_error = Some("model failed".into());
        m.reactions = vec![crate::slack_threads::store::SlackReaction {
            name: "thumbsup".into(),
            count: 3,
        }];
        let v = serde_json::to_value(to_wire_message(&m)).unwrap();
        assert_eq!(v["translate_status"], "error");
        assert_eq!(v["translate_error"], "model failed");
        assert_eq!(v["reactions"][0]["name"], "thumbsup");
        assert_eq!(v["reactions"][0]["count"], 3);
    }

    #[test]
    fn only_raster_images_under_the_limit_are_offered() {
        assert!(image_mime_allowed(Some("image/png")));
        assert!(image_mime_allowed(Some("image/jpeg")));
        assert!(!image_mime_allowed(Some("image/svg+xml")));
        assert!(!image_mime_allowed(Some("text/html")));
        assert!(!image_mime_allowed(None));
        assert_eq!(
            sniff_image(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0]),
            Some("image/png")
        );
        assert_eq!(sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"<svg xmlns="), None);
        assert_eq!(sniff_image(b"<html>"), None);
    }

    #[test]
    fn file_paths_never_leave_the_app_data_dir() {
        let root = std::env::temp_dir().join(format!("devdy-slack-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("slack-threads/t1")).unwrap();
        std::fs::write(root.join("slack-threads/t1/a.png"), b"x").unwrap();
        let outside = root.with_extension("outside");
        std::fs::write(&outside, b"secret").unwrap();
        assert!(file_inside(&root, "slack-threads/t1/a.png").is_some());
        assert!(file_inside(&root, "slack-threads/../slack-threads/t1/a.png").is_none());
        assert!(file_inside(&root, "../devdy-x.outside").is_none());
        assert!(file_inside(&root, outside.to_str().unwrap()).is_none());
        assert!(file_inside(&root, "").is_none());
        assert!(file_inside(&root, "slack-threads/t1/missing.png").is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, root.join("slack-threads/t1/link.png")).unwrap();
            assert!(
                file_inside(&root, "slack-threads/t1/link.png").is_none(),
                "a symlink out is refused"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_file(&outside);
    }

    #[test]
    fn detail_marks_images_and_legacy_content() {
        let mut m = message("see", None);
        m.file_ids = vec!["f1".into(), "f2".into()];
        let ts = m.ts.clone();
        let img = |id: &str, mime: &str, size: i64| SlackFile {
            id: id.into(),
            slack_file_id: Some("F".into()),
            message_ts: Some(ts.clone()),
            name: format!("{id}.img"),
            title: None,
            mime: Some(mime.into()),
            filetype: None,
            size,
            file_path: Some("/local/x".into()),
            download_status: "done".into(),
            download_error: None,
            width: Some(10),
            height: Some(5),
            permalink: None,
            is_image: true,
        };
        let mut sum = summary();
        sum.legacy = true;
        let view = SlackThreadView {
            summary: sum,
            messages: vec![m],
            users: BTreeMap::new(),
            channels: BTreeMap::new(),
            files: vec![img("f1", "image/png", 10), img("f2", "image/svg+xml", 10)],
            legacy_content: Some("old".into()),
        };
        let w = to_wire_detail(&view, None);
        let files = &w.messages[0].files;
        assert_eq!(files[0].id.as_deref(), Some("f1"));
        assert!(files[0].is_image);
        assert!(!files[1].is_image, "svg is never handed over");
        assert_eq!(files[0].width, Some(10));
        // Messages exist: the legacy markdown is not needed.
        assert!(w.legacy_content.is_none());
        let s = serde_json::to_string(&w).unwrap();
        assert!(!s.contains("/local/"));
    }

    #[test]
    fn live_events_parse() {
        assert_eq!(
            parse_changed(r#"{"id":"t1","action":"deleted"}"#),
            Some(("t1".to_string(), "deleted".to_string()))
        );
        assert!(parse_changed("nope").is_none());
        let p = parse_progress(r#"{"id":"t1","status":"fetching","phase":"files","done":3,"total":8,"errorCode":null,"error":"x"}"#)
            .unwrap();
        assert_eq!(p.phase, "files");
        assert_eq!(p.done, 3);
        assert_eq!(p.total, Some(8));
        let v = serde_json::to_value(StreamPayload::SlackThreadProgress { progress: p }).unwrap();
        assert_eq!(v["kind"], "slack_thread_progress");
        assert!(
            v["progress"].get("error").is_none(),
            "no error detail on the progress frame"
        );
    }

    /// The Slack state behind the handler, with a Discord token but no network.
    async fn discord_state(token: &'static str) -> SlackThreadsState {
        use crate::slack_threads::discord::{api::DiscordHttp, DiscordCtx};
        use crate::slack_threads::tests::{memory_db, offline_state, Tokens};
        let db = memory_db().await;
        let base = offline_state(&db, Path::new("/nonexistent"), &Tokens::default());
        let http = DiscordHttp {
            api_base: "http://127.0.0.1:9/api/v10/".into(),
            ..Default::default()
        };
        let discord = DiscordCtx::new(
            http,
            Arc::new(move || Ok((!token.is_empty()).then(|| token.to_string()))),
        );
        SlackThreadsState::new(base.ctx().clone().with_discord(discord))
    }

    fn command(v: serde_json::Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    #[tokio::test]
    async fn discord_thread_is_added_but_not_replied_to() {
        let state = discord_state("fake-discord-secret").await;
        let url = "https://discord.com/channels/1258291200004194305/1258295394304000000";
        let cmd = command(
            serde_json::json!({ "action": "slack_thread_add", "text": url, "project_id": "p1" }),
        );
        let Ok(id) = add(&state, &cmd).await else {
            panic!("not added")
        };
        let s = store::get_summary(&state.ctx().db, &id).await.unwrap();
        assert_eq!(
            (s.provider, s.fetch_status.as_str()),
            (Provider::Discord, "pending")
        );
        assert_eq!(s.project_id.as_deref(), Some("p1"));
        // The same thread again is the same row.
        assert!(matches!(add(&state, &cmd).await, Ok(again) if again == id));

        let cmd = command(
            serde_json::json!({ "action": "slack_thread_reply", "item_id": id, "text": "hi" }),
        );
        assert!(
            matches!(reply(&state, &cmd).await, Err(Failure::Failed(code)) if code == "reply_unsupported")
        );
        for (url, want) in [
            (
                "https://discord.com/channels/@me/1258295394304000000",
                "dm_unsupported",
            ),
            ("https://discord.com/channels/abc", "invalid_link"),
        ] {
            let cmd = command(serde_json::json!({ "action": "slack_thread_add", "text": url }));
            assert!(matches!(add(&state, &cmd).await, Err(Failure::Failed(code)) if code == want));
        }
    }

    #[tokio::test]
    async fn discord_token_is_only_reported_as_set_or_not() {
        for (token, set) in [("fake-discord-secret", true), ("", false)] {
            let Ok(payload) = token_status(&discord_state(token).await).await else {
                panic!("no status")
            };
            let v = serde_json::to_value(payload).unwrap();
            assert_eq!(
                v,
                serde_json::json!({ "kind": "slack_token_status", "state": "none", "discord_token": set })
            );
        }
    }

    #[test]
    fn discord_threads_are_labelled_on_the_wire() {
        use crate::remote::protocol::{FEATURE_DISCORD_THREADS, HOST_FEATURES};
        assert!(HOST_FEATURES.contains(&FEATURE_DISCORD_THREADS));
        let mut s = summary();
        assert_eq!(
            serde_json::to_value(to_wire_summary(&s)).unwrap()["provider"],
            "slack"
        );
        s.provider = Provider::Discord;
        let v = serde_json::to_value(to_wire_summary(&s)).unwrap();
        assert_eq!(v["provider"], "discord");
        // An older Host does not send it.
        let mut old = v.clone();
        old.as_object_mut().unwrap().remove("provider");
        assert_eq!(
            serde_json::from_value::<SlackThreadSummaryWire>(old)
                .unwrap()
                .provider,
            None
        );
        assert_eq!(
            start_prompt("", Provider::Discord, "t1", "Bug"),
            "[Discord] Bug (id: t1)"
        );
    }

    #[test]
    fn untranslated_count_is_on_the_wire_only_when_there_is_something() {
        use crate::remote::protocol::{FEATURE_SLACK_ACCOUNTS, HOST_FEATURES};
        assert!(HOST_FEATURES.contains(&FEATURE_SLACK_ACCOUNTS));
        let mut s = summary();
        assert!(serde_json::to_value(to_wire_summary(&s))
            .unwrap()
            .get("untranslated_count")
            .is_none());
        s.untranslated_count = 3;
        assert_eq!(
            serde_json::to_value(to_wire_summary(&s)).unwrap()["untranslated_count"],
            3
        );
    }

    #[test]
    fn new_payload_shapes() {
        let v = serde_json::to_value(StreamPayload::SlackReplyTranslation {
            client_msg_id: "m1".into(),
            text: Some("Hello".into()),
            error_code: None,
        })
        .unwrap();
        assert_eq!(v["kind"], "slack_reply_translation");
        assert_eq!(v["client_msg_id"], "m1");
        assert!(v.get("error_code").is_none());
        let v = serde_json::to_value(StreamPayload::SlackTokenStatus {
            state: "none".into(),
            discord_token: Some(true),
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({ "kind": "slack_token_status", "state": "none", "discord_token": true })
        );
        let v = serde_json::to_value(StreamPayload::SlackThreadList {
            threads: vec![],
            query: Some("x".into()),
        })
        .unwrap();
        assert_eq!(v["query"], "x");
    }

    #[test]
    fn new_actions_are_allowed_slack_gated_and_on_the_command_budget() {
        for a in [
            "slack_thread_rename",
            "slack_thread_set_project",
            "slack_thread_retranslate",
            "slack_translate_thread",
            "slack_thread_add",
            "slack_thread_start_session",
        ] {
            assert!(is_allowed_action(a), "{a}");
            assert!(!slack_action_permitted(a, false), "{a} needs the flag");
            assert!(slack_action_permitted(a, true), "{a}");
            assert!(!is_read_only_action(a), "{a} is mutating");
        }
    }
}
