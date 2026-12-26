//! Remote Control GitHub Mentions: browsing the user's GitHub mentions and
//! starting a "Check with AI" session for one.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_MENTIONS`](crate::remote::protocol::FEATURE_MENTIONS) — the
//! gate lives in [`crate::remote::handler::handle`]. The list is the Host's
//! mention cache (`crate::github_mentions`), and `mention_check_start` takes
//! the same steps as the desktop's "Check with AI" button.
//!
//! With [`FEATURE_MENTION_ACTIONS`](crate::remote::protocol::FEATURE_MENTION_ACTIONS)
//! the desktop card menu's other actions follow — mark read, move to another
//! tab (or back to auto-sorting), mute the thread / repo — plus the muted list
//! and unmuting from Filter & display. Each calls the desktop's own command.
//!
//! The phone names a mention by its `key` only. Project, repo and account are
//! looked up in the cache, so a Controller can only act on what the cache
//! actually lists.

use crate::github_mentions::{self, MentionItem};
use crate::remote::audit;
use crate::remote::command::RejectReason;
use crate::remote::focus::error_code;
use crate::remote::handler::{
    accept, command_ack, command_ack_for, command_ack_item, reject, send_payload, HandlerCtx,
};
use crate::remote::pr::{parse_prompt_choice, prompt_payload, saved_prompt_exists, PromptChoice};
use crate::remote::protocol::{
    AccountErrorWire, CmdPayload, MentionMuteWire, MentionWire, StreamPayload,
};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Listener, Manager};

/// How long the live listener waits for a burst to settle.
const LIVE_DEBOUNCE: Duration = Duration::from_millis(300);

/// A mention refresh started from a Controller is running (one at a time,
/// whichever session or request asked).
static REFRESHING: AtomicBool = AtomicBool::new(false);

/// Mentions whose "Check with AI" session is being started right now.
static CHECK_STARTS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Holds a one-at-a-time slot (`REFRESHING`, or a key in `CHECK_STARTS`);
/// gives it back when dropped, whatever the outcome.
enum Slot {
    Refresh(&'static AtomicBool),
    Check(&'static Mutex<BTreeSet<String>>, String),
}

impl Drop for Slot {
    fn drop(&mut self) {
        match self {
            Slot::Refresh(flag) => flag.store(false, Ordering::Release),
            Slot::Check(keys, key) => {
                keys.lock().unwrap_or_else(|p| p.into_inner()).remove(key);
            }
        }
    }
}

/// Take the refresh slot, or None when a refresh is already running.
fn begin_refresh(flag: &'static AtomicBool) -> Option<Slot> {
    flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .ok()
        .map(|_| Slot::Refresh(flag))
}

/// Take `key`'s check-start slot, or None when a start for it is running.
fn begin_check(keys: &'static Mutex<BTreeSet<String>>, key: &str) -> Option<Slot> {
    keys.lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(key.to_string())
        .then(|| Slot::Check(keys, key.to_string()))
}
/// A cached mention list older than this triggers a background refresh.
const STALE_AFTER: Duration = Duration::from_secs(60);

// ---- Wire shape ----------------------------------------------------------------

/// One cached mention as the phone sees it (no account / repo ids).
pub fn to_wire(item: &MentionItem) -> MentionWire {
    MentionWire {
        key: item.key.clone(),
        account_label: item.account_label.clone(),
        account_login: item.account_login.clone(),
        kind: item.kind.clone(),
        owner: item.owner.clone(),
        repo: item.repo.clone(),
        number: item.number,
        title: item.title.clone(),
        html_url: item.html_url.clone(),
        updated_at: item.updated_at.clone(),
        category: item.category.clone(),
        answered: item.answered,
        project_id: item.project_id.clone(),
        project_name: item.project_name.clone(),
        existing_run_id: item.existing_run_id.clone(),
        existing_run_status: item.existing_run_status.clone(),
        snippet: item.trigger.as_ref().map(|t| t.body.clone()),
        author_login: item.trigger.as_ref().map(|t| t.author_login.clone()),
        state: item.state.clone(),
        trigger_url: item.trigger.as_ref().map(|t| t.html_url.clone()),
        unread: Some(item.unread),
        triage_pending: Some(item.triage_pending),
        summary: item.summary.clone(),
        category_source: Some(item.category_source.clone()),
        category_reason: item.category_reason.clone(),
        newer_comments: Some(item.newer_comments),
        reason: Some(item.reason.clone()),
        trigger_avatar_url: item
            .trigger
            .as_ref()
            .map(|t| t.author_avatar_url.clone())
            .filter(|u| !u.is_empty()),
        mentioned_at: item.trigger.as_ref().map(|t| t.created_at.clone()),
        answered_at: item.answered_at.clone(),
    }
}

/// Why an account's fetch failed, as a short code: the error text itself may
/// quote a provider answer, so it never leaves the Host.
pub fn account_error_code(message: &str) -> &'static str {
    let m = message.to_ascii_lowercase();
    if m.contains("rate limit") || m.contains("429") {
        "rate_limited"
    } else if m.contains("401")
        || m.contains("bad credentials")
        || m.contains("no token")
        || m.contains("keychain")
    {
        "auth"
    } else if m.contains("403") {
        "forbidden"
    } else if m.contains("timed out") || m.contains("timeout") {
        "timeout"
    } else if m.contains("error sending request") || m.contains("connect") || m.contains("dns") {
        "network"
    } else {
        "failed"
    }
}

/// What the `mentions` frame carries besides the cache: the lookback window
/// and whether AI sorting is on.
#[derive(Default)]
pub struct MentionExtras {
    pub lookback_days: Option<i64>,
    pub ai_triage: Option<bool>,
}

/// Build the `Mentions` stream payload from the cache (or a pre-first-fetch
/// empty state).
pub fn mentions_payload(
    cached: Option<github_mentions::CachedMentions>,
    refreshing: bool,
    error: Option<String>,
    extras: MentionExtras,
) -> StreamPayload {
    let (items, failed_accounts, account_errors, fetched_at) = match cached {
        Some(c) => (
            c.result.items.iter().map(to_wire).collect(),
            c.result
                .errors
                .iter()
                .map(|e| e.account_label.clone())
                .collect(),
            c.result
                .errors
                .iter()
                .map(|e| AccountErrorWire {
                    account_label: e.account_label.clone(),
                    code: account_error_code(&e.message).to_string(),
                })
                .collect(),
            Some(c.fetched_at),
        ),
        None => (Vec::new(), Vec::new(), Vec::new(), None),
    };
    StreamPayload::Mentions {
        items,
        fetched_at,
        refreshing,
        failed_accounts,
        error,
        account_errors,
        lookback_days: extras.lookback_days,
        ai_triage: extras.ai_triage,
    }
}

async fn send_mentions(ctx: &HandlerCtx, refreshing: bool, error: Option<&str>) {
    let db = || ctx.app.state::<crate::db::Db>();
    let extras = MentionExtras {
        lookback_days: github_mentions::get_github_mentions_lookback_days(db())
            .await
            .ok(),
        ai_triage: github_mentions::get_github_mentions_ai_triage(db())
            .await
            .ok(),
    };
    let payload = mentions_payload(
        github_mentions::get_cached_github_mentions(),
        refreshing,
        error.map(str::to_string),
        extras,
    );
    send_payload(ctx, payload).await;
}

// ---- Live mentions -------------------------------------------------------------

/// The mention-update listener of one session and the debounced push task.
/// Dropped with the session's [`HandlerCtx`].
pub struct LiveMentions {
    app: AppHandle,
    listener: tauri::EventId,
    task: tokio::task::AbortHandle,
}

impl Drop for LiveMentions {
    fn drop(&mut self) {
        self.app.unlisten(self.listener);
        self.task.abort();
    }
}

/// Push the mention list to a `mentions` session after every fetch.
/// The task only holds a weak reference: the listener goes away with the session.
pub fn start_live_mentions(ctx: &Arc<HandlerCtx>) {
    if !ctx.mentions {
        return;
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let listener = ctx
        .app
        .listen_any(github_mentions::UPDATED_EVENT, move |_| {
            // Full means a push is already due; dropping extras is fine.
            let _ = tx.try_send(());
        });
    let weak = Arc::downgrade(ctx);
    let task = tokio::spawn(async move {
        while rx.recv().await.is_some() {
            tokio::time::sleep(LIVE_DEBOUNCE).await;
            while rx.try_recv().is_ok() {}
            let Some(ctx) = weak.upgrade() else { break };
            send_mentions(&ctx, false, None).await;
        }
    });
    let _ = ctx.live_mentions.set(LiveMentions {
        app: ctx.app.clone(),
        listener,
        task: task.abort_handle(),
    });
}

// ---- Dispatch ------------------------------------------------------------------

enum Failure {
    /// Refused before touching anything (bad input, item not in cache).
    Rejected(RejectReason),
    /// The shared logic refused or failed; the short code only.
    Failed(String),
}

impl From<RejectReason> for Failure {
    fn from(r: RejectReason) -> Self {
        Failure::Rejected(r)
    }
}

/// What an accepted item action records in the audit log's `reason`: the
/// mention key (or muted `owner/repo`) it changed — the table has no item
/// column, and run-less actions leave `run_id` empty.
fn item_audit_reason(item_id: &str) -> String {
    format!("item:{item_id}")
}

/// Log the full error locally, keep only its code on the wire.
fn failed(e: String) -> Failure {
    tracing::debug!(event = "remote_mention_action_failed", error = %e);
    Failure::Failed(error_code(&e).to_string())
}

/// What a successful action answers with: the run it started / found, or the
/// mention (or muted entry) it changed — named in the accepted ack.
enum Done {
    Run(Option<String>),
    Item(String),
}

type MentionResult = Result<Done, Failure>;

/// Run one mention action (already allow-listed, rate-limited and flag-gated).
///
/// Long-running actions (check_start) run on their own task so the room keeps
/// reading frames, and ack when done.
pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "mentions_list" => finish(ctx, cmd, list(ctx, false).await).await,
        "mentions_refresh" => finish(ctx, cmd, list(ctx, true).await).await,
        "mention_check_start" => {
            let ctx = ctx.clone();
            let cmd = cmd.clone();
            tokio::spawn(async move {
                let result = check_start(&ctx, &cmd).await;
                finish(&ctx, &cmd, result).await;
            });
        }
        "mention_dismiss" => finish(ctx, cmd, dismiss(ctx, cmd).await).await,
        // Mark read talks to GitHub: its own task, like a check start.
        "mention_mark_read" => {
            let ctx = ctx.clone();
            let cmd = cmd.clone();
            tokio::spawn(async move {
                let result = mark_read(&ctx, &cmd).await;
                finish(&ctx, &cmd, result).await;
            });
        }
        "mention_set_category" => finish(ctx, cmd, set_category(ctx, cmd).await).await,
        "mention_mute" => finish(ctx, cmd, mute(ctx, cmd).await).await,
        "mention_unmute" => finish(ctx, cmd, unmute(ctx, cmd).await).await,
        "mention_mutes_list" => {
            send_mutes(ctx).await;
            finish(ctx, cmd, Ok(Done::Run(None))).await
        }
        "mentions_set_lookback" => finish(ctx, cmd, set_lookback(ctx, cmd).await).await,
        "mentions_set_ai_triage" => finish(ctx, cmd, set_ai_triage(ctx, cmd).await).await,
        "mention_prompt_get" => finish(ctx, cmd, send_prompt(ctx).await).await,
        "mention_prompt_set" => finish(ctx, cmd, prompt_set(ctx, cmd).await).await,
        _ => finish(ctx, cmd, Err(Failure::Rejected(RejectReason::NotAllowed))).await,
    }
}

async fn finish(ctx: &HandlerCtx, cmd: &CmdPayload, result: MentionResult) {
    let action = cmd.action.as_str();
    match result {
        Ok(Done::Run(run_id)) => {
            accept(ctx, action, run_id.as_deref(), None).await;
            command_ack_for(ctx, cmd, true, None, run_id).await;
        }
        Ok(Done::Item(item_id)) => {
            accept(ctx, action, None, Some(&item_audit_reason(&item_id))).await;
            command_ack_item(ctx, cmd, Some(item_id)).await;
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

/// Send the cached mention list immediately. `mentions_refresh` (`force`)
/// fetches behind it; a plain list only when the cache is stale. Either way at
/// most one fetch runs at a time — a list never fans out refreshes (the result
/// is pushed live by `start_live_mentions`).
async fn list(ctx: &Arc<HandlerCtx>, force: bool) -> MentionResult {
    let wanted = force || github_mentions::cache_age().is_none_or(|a| a > STALE_AFTER);
    let slot = if wanted {
        begin_refresh(&REFRESHING)
    } else {
        None
    };
    let refreshing = slot.is_some() || REFRESHING.load(Ordering::Acquire);
    if let Some(slot) = slot {
        let app = ctx.app.clone();
        let db = ctx.db.clone();
        let weak = Arc::downgrade(ctx);
        tokio::spawn(async move {
            let _slot = slot;
            if let Err(e) = github_mentions::refresh(&app, &db).await {
                tracing::debug!(event = "remote_mentions_refresh_failed", error = %e);
                if let Some(ctx) = weak.upgrade() {
                    send_mentions(&ctx, false, Some("refresh_failed")).await;
                }
            }
        });
    }
    send_mentions(ctx, refreshing, None).await;
    Ok(Done::Run(None))
}

/// The cached mention item named by `cmd.item_id`.
fn cached_mention(cmd: &CmdPayload) -> Result<MentionItem, Failure> {
    let key = cmd
        .item_id
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .ok_or(RejectReason::Malformed)?;
    github_mentions::cached_items()
        .into_iter()
        .find(|i| i.key == key)
        .ok_or(RejectReason::NotFound.into())
}

/// Desktop "Check with AI": fetch the issue/PR into a run, start a conductor
/// session for it, and link the run to the mention.
async fn check_start(ctx: &HandlerCtx, cmd: &CmdPayload) -> MentionResult {
    let key = cached_mention(cmd)?.key;
    // Two taps (or two devices) must not start two sessions: one start per
    // mention at a time, and the second is told to retry, not given a run.
    let Some(_slot) = begin_check(&CHECK_STARTS, &key) else {
        return Err(Failure::Rejected(RejectReason::InFlight));
    };
    // Re-read under the claim: a session linked meanwhile (here, on the
    // desktop or by a conductor) is opened, never started again — the desktop
    // opens any linked session.
    let item = cached_mention(cmd)?;
    if let Some(run_id) = item.existing_run_id.clone().filter(|id| !id.is_empty()) {
        return Ok(Done::Run(Some(run_id)));
    }
    // As on the desktop, only an issue or a PR can be checked.
    if item.kind != "PullRequest" && item.kind != "Issue" {
        return Err(Failure::Failed("unavailable".into()));
    }
    let (Some(project_id), Some(repo_id)) = (item.project_id.clone(), item.repo_id.clone()) else {
        return Err(Failure::Failed("not_mapped".into()));
    };
    let number = item
        .number
        .ok_or_else(|| Failure::Failed("no_number".into()))?;
    let title = Some(github_mentions::check_title(&item));

    let run_id = if item.kind == "PullRequest" {
        let run = crate::commands::github::fetch_pr(
            ctx.app.state::<crate::db::Db>(),
            project_id,
            repo_id,
            number,
            None,
            Some(true),
            title,
            Some(item.account_id.clone()),
        )
        .await
        .map_err(failed)?;
        run.id
    } else {
        // An Issue (a Discussion was refused above).
        let run = crate::commands::github::fetch_issue(
            ctx.app.state::<crate::db::Db>(),
            project_id,
            repo_id,
            number,
            Some(item.account_id.clone()),
        )
        .await
        .map_err(failed)?;
        run.id
    };

    // The desktop's goal: the configured "Check with AI" prompt with the
    // mention appended (an empty goal would run the plain issue / PR task).
    // Default worker cap; global default permission mode.
    let goal = github_mentions::check_goal(
        &github_mentions::check_prompt(&ctx.db)
            .await
            .map_err(failed)?,
        &item,
    );
    crate::conductor::commands::start_conductor(
        ctx.app.clone(),
        ctx.app.state::<crate::db::Db>(),
        ctx.app.state::<crate::runs::RunRegistry>(),
        ctx.app.state::<crate::conductor::ConductorState>(),
        run_id.clone(),
        Some(goal),
        None,
        None,
        None,
        None,
    )
    .await
    .map_err(failed)?;

    github_mentions::link_run(&ctx.app, &ctx.db, item.key.clone(), run_id.clone())
        .await
        .map_err(failed)?;
    crate::remote::live_lists::emit_runs_changed(&ctx.app);
    Ok(Done::Run(Some(run_id)))
}

/// Dismiss a mention from the cache (mirrors the desktop dismiss button).
async fn dismiss(ctx: &HandlerCtx, cmd: &CmdPayload) -> MentionResult {
    let key = cmd
        .item_id
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .ok_or(RejectReason::Malformed)?;
    crate::github_mentions::dismiss_github_mention(
        ctx.app.clone(),
        ctx.app.state::<crate::db::Db>(),
        key.to_string(),
    )
    .await
    .map_err(failed)?;
    Ok(Done::Item(key.to_string()))
}

// ---- Card menu actions ([`FEATURE_MENTION_ACTIONS`]) ------------------------

/// `mention_set_category`'s target: a tab, or None (`auto`) to let Devdy sort
/// the mention again. Anything else is malformed.
fn parse_category(cmd: &CmdPayload) -> Result<Option<String>, RejectReason> {
    match cmd.category.as_deref().map(str::trim) {
        Some("auto") => Ok(None),
        Some(c @ ("reply" | "fyi" | "done")) => Ok(Some(c.to_string())),
        _ => Err(RejectReason::Malformed),
    }
}

/// `mention_mute` / `mention_unmute`'s scope: `thread` or `repo`.
fn parse_scope(cmd: &CmdPayload) -> Result<String, RejectReason> {
    match cmd.scope.as_deref().map(str::trim) {
        Some(s @ ("thread" | "repo")) => Ok(s.to_string()),
        _ => Err(RejectReason::Malformed),
    }
}

/// The muted list as the Controller sees it (scope, target, label, date).
pub fn mutes_payload(mutes: Vec<github_mentions::MentionMute>) -> StreamPayload {
    StreamPayload::MentionMutes {
        mutes: mutes
            .into_iter()
            .map(|m| MentionMuteWire {
                scope: m.scope,
                target: m.target,
                label: m.label,
                muted_at: m.muted_at,
            })
            .collect(),
    }
}

async fn muted_list(ctx: &HandlerCtx) -> Vec<github_mentions::MentionMute> {
    github_mentions::list_github_mention_mutes(ctx.app.state::<crate::db::Db>())
        .await
        .unwrap_or_default()
}

async fn send_mutes(ctx: &HandlerCtx) {
    send_payload(ctx, mutes_payload(muted_list(ctx).await)).await;
}

/// Desktop "Mark as read": clears the unread dot on GitHub and in the cache
/// (the cache patch is pushed live).
async fn mark_read(ctx: &HandlerCtx, cmd: &CmdPayload) -> MentionResult {
    let item = cached_mention(cmd)?;
    github_mentions::mark_github_mention_read(ctx.app.clone(), item.key.clone())
        .await
        .map_err(failed)?;
    Ok(Done::Item(item.key))
}

/// Desktop "Move to …" / "Sort automatically".
async fn set_category(ctx: &HandlerCtx, cmd: &CmdPayload) -> MentionResult {
    let category = parse_category(cmd)?;
    let item = cached_mention(cmd)?;
    github_mentions::set_github_mention_category(
        ctx.app.clone(),
        ctx.app.state::<crate::db::Db>(),
        item.key.clone(),
        category,
    )
    .await
    .map_err(failed)?;
    Ok(Done::Item(item.key))
}

/// Desktop "Not interested in this thread" / "… anything from owner/repo".
/// The Host drops it from the cache (pushed live) and the new muted list
/// follows.
async fn mute(ctx: &HandlerCtx, cmd: &CmdPayload) -> MentionResult {
    let scope = parse_scope(cmd)?;
    let item = cached_mention(cmd)?;
    github_mentions::mute_github_mention(
        ctx.app.clone(),
        ctx.app.state::<crate::db::Db>(),
        item.key.clone(),
        scope,
    )
    .await
    .map_err(failed)?;
    send_mutes(ctx).await;
    Ok(Done::Item(item.key))
}

/// Unmute from Filter & display: only an entry the muted list holds, then a
/// fetch so the thread / repo comes back (as the desktop does).
async fn unmute(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) -> MentionResult {
    let scope = parse_scope(cmd)?;
    let target = cmd
        .item_id
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or(RejectReason::Malformed)?;
    if !is_muted(&muted_list(ctx).await, &scope, target) {
        return Err(RejectReason::NotFound.into());
    }
    github_mentions::unmute_github_mention(
        ctx.app.state::<crate::db::Db>(),
        scope,
        target.to_string(),
    )
    .await
    .map_err(failed)?;
    send_mutes(ctx).await;
    list(ctx, true).await?;
    Ok(Done::Item(target.to_string()))
}

// ---- Settings ([`FEATURE_INBOX_SETTINGS`](crate::remote::protocol::FEATURE_INBOX_SETTINGS)) ----

/// `mentions_set_lookback`'s window: one the desktop offers.
fn parse_lookback(cmd: &CmdPayload) -> Result<i64, RejectReason> {
    cmd.days
        .filter(|d| github_mentions::LOOKBACK_CHOICES.contains(d))
        .ok_or(RejectReason::Malformed)
}

/// Desktop Filter & display → Look back. The Host forgets what it read with
/// the old window, so a fetch follows (its result is pushed live).
async fn set_lookback(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) -> MentionResult {
    let days = parse_lookback(cmd)?;
    github_mentions::set_github_mentions_lookback_days(ctx.app.state::<crate::db::Db>(), days)
        .await
        .map_err(failed)?;
    list(ctx, true).await
}

/// Desktop Filter & display → AI sorting (on: sorts the current list now).
async fn set_ai_triage(ctx: &HandlerCtx, cmd: &CmdPayload) -> MentionResult {
    let enabled = cmd.enabled.ok_or(RejectReason::Malformed)?;
    github_mentions::set_github_mentions_ai_triage(
        ctx.app.clone(),
        ctx.app.state::<crate::db::Db>(),
        enabled,
    )
    .await
    .map_err(failed)?;
    send_mentions(ctx, REFRESHING.load(Ordering::Acquire), None).await;
    Ok(Done::Run(None))
}

/// The "Check with AI" prompt as the desktop's editor shows it.
async fn send_prompt(ctx: &HandlerCtx) -> MentionResult {
    let config =
        github_mentions::get_github_mentions_prompt_config(ctx.app.state::<crate::db::Db>())
            .await
            .map_err(failed)?;
    send_payload(ctx, prompt_payload("check", config)).await;
    Ok(Done::Run(None))
}

/// Save the "Check with AI" prompt like the desktop's editor (a saved prompt
/// the library holds, or the custom text); the saved state is pushed back.
async fn prompt_set(ctx: &HandlerCtx, cmd: &CmdPayload) -> MentionResult {
    let db = || ctx.app.state::<crate::db::Db>();
    match parse_prompt_choice(cmd)? {
        PromptChoice::Saved(id) => {
            if !saved_prompt_exists(&ctx.db, &id).await {
                return Err(RejectReason::NotFound.into());
            }
            github_mentions::set_github_mentions_prompt_id(db(), Some(id))
                .await
                .map_err(failed)?;
        }
        PromptChoice::Text(text) => {
            github_mentions::set_github_mentions_prompt_id(db(), None)
                .await
                .map_err(failed)?;
            github_mentions::set_github_mentions_prompt(db(), text)
                .await
                .map_err(failed)?;
        }
    }
    send_prompt(ctx).await
}

/// Whether `scope` / `target` is on the muted list.
fn is_muted(mutes: &[github_mentions::MentionMute], scope: &str, target: &str) -> bool {
    mutes.iter().any(|m| m.scope == scope && m.target == target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cmd(v: serde_json::Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    fn mute_entry(scope: &str, target: &str) -> github_mentions::MentionMute {
        github_mentions::MentionMute {
            scope: scope.into(),
            target: target.into(),
            label: "acme/web#7 Fix login".into(),
            muted_at: "2026-12-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn category_is_a_tab_or_auto() {
        let c = |v| {
            parse_category(&cmd(
                json!({ "action": "mention_set_category", "category": v }),
            ))
        };
        assert_eq!(c(json!("reply")).ok(), Some(Some("reply".to_string())));
        assert_eq!(c(json!("fyi")).ok(), Some(Some("fyi".to_string())));
        assert_eq!(c(json!("done")).ok(), Some(Some("done".to_string())));
        assert_eq!(
            c(json!("auto")).ok(),
            Some(None),
            "auto lets Devdy sort it again"
        );
        for bad in [json!("Reply"), json!("later"), json!(""), json!(null)] {
            assert!(
                matches!(c(bad.clone()), Err(RejectReason::Malformed)),
                "{bad} is malformed"
            );
        }
        assert!(parse_category(&cmd(json!({ "action": "mention_set_category" }))).is_err());
    }

    #[test]
    fn scope_is_thread_or_repo() {
        let s = |v| parse_scope(&cmd(json!({ "action": "mention_mute", "scope": v })));
        assert_eq!(s(json!("thread")).ok().as_deref(), Some("thread"));
        assert_eq!(s(json!("repo")).ok().as_deref(), Some("repo"));
        for bad in [json!("org"), json!("all"), json!(""), json!(null)] {
            assert!(
                matches!(s(bad.clone()), Err(RejectReason::Malformed)),
                "{bad} is malformed"
            );
        }
    }

    #[test]
    fn unmute_only_touches_a_listed_entry() {
        let list = vec![
            mute_entry("thread", "acc:123"),
            mute_entry("repo", "acme/web"),
        ];
        assert!(is_muted(&list, "thread", "acc:123"));
        assert!(is_muted(&list, "repo", "acme/web"));
        assert!(
            !is_muted(&list, "repo", "acc:123"),
            "the scope must match too"
        );
        assert!(!is_muted(&list, "thread", "acc:999"));
    }

    #[test]
    fn accepted_item_actions_audit_their_key() {
        assert_eq!(item_audit_reason("acc:123"), "item:acc:123");
        assert_eq!(item_audit_reason("acme/web"), "item:acme/web");
    }

    #[test]
    fn mutes_payload_shape() {
        let v = serde_json::to_value(mutes_payload(vec![mute_entry("repo", "acme/web")])).unwrap();
        assert_eq!(
            v,
            json!({
                "kind": "mention_mutes",
                "mutes": [{
                    "scope": "repo",
                    "target": "acme/web",
                    "label": "acme/web#7 Fix login",
                    "muted_at": "2026-12-01T00:00:00Z"
                }]
            })
        );
        let empty = serde_json::to_value(mutes_payload(Vec::new())).unwrap();
        assert_eq!(empty, json!({ "kind": "mention_mutes", "mutes": [] }));
    }

    #[test]
    fn lookback_is_a_window_the_desktop_offers() {
        let l = |v| {
            parse_lookback(&cmd(
                json!({ "action": "mentions_set_lookback", "days": v }),
            ))
        };
        for ok in [1, 3, 7, 14, 30] {
            assert_eq!(l(json!(ok)).ok(), Some(ok));
        }
        for bad in [json!(0), json!(2), json!(-3), json!(365), json!(null)] {
            assert!(l(bad.clone()).is_err(), "{bad} is malformed");
        }
    }

    #[test]
    fn account_errors_leave_as_codes_only() {
        assert_eq!(
            account_error_code("GitHub API error: 401 Unauthorized: Bad credentials"),
            "auth"
        );
        assert_eq!(
            account_error_code("API rate limit exceeded for user"),
            "rate_limited"
        );
        assert_eq!(
            account_error_code("403 Forbidden: Resource not accessible"),
            "forbidden"
        );
        assert_eq!(account_error_code("operation timed out"), "timeout");
        assert_eq!(
            account_error_code(
                "error sending request for url (https://api.github.com/notifications)"
            ),
            "network"
        );
        assert_eq!(account_error_code("something else"), "failed");
        let cached = github_mentions::CachedMentions {
            result: github_mentions::MentionsResult {
                items: Vec::new(),
                errors: vec![github_mentions::MentionAccountError {
                    account_id: "acc-2".into(),
                    account_label: "personal".into(),
                    message: "401 Bad credentials ghp_secret".into(),
                }],
            },
            fetched_at: "2026-12-01T00:00:00Z".into(),
        };
        let extras = MentionExtras {
            lookback_days: Some(7),
            ai_triage: Some(false),
        };
        let v = serde_json::to_value(mentions_payload(Some(cached), false, None, extras)).unwrap();
        assert_eq!(
            v["account_errors"],
            json!([{ "account_label": "personal", "code": "auth" }])
        );
        assert_eq!(v["lookback_days"], 7);
        assert_eq!(v["ai_triage"], false);
        assert!(!v.to_string().contains("ghp_secret") && !v.to_string().contains("acc-2"));
    }

    #[test]
    fn one_refresh_at_a_time() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let first = begin_refresh(&FLAG).expect("first refresh runs");
        assert!(
            begin_refresh(&FLAG).is_none(),
            "a second one does not fan out"
        );
        drop(first);
        assert!(begin_refresh(&FLAG).is_some(), "free again once it ended");
    }

    #[test]
    fn one_check_start_per_mention() {
        static KEYS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        let a = begin_check(&KEYS, "o/r#1").expect("first start");
        assert!(
            begin_check(&KEYS, "o/r#1").is_none(),
            "a concurrent start is refused"
        );
        let b = begin_check(&KEYS, "o/r#2");
        assert!(b.is_some(), "other mentions are independent");
        drop(a);
        assert!(
            begin_check(&KEYS, "o/r#1").is_some(),
            "released when the start ends"
        );
    }

    #[test]
    fn mention_wire_payload_shape() {
        let p = mentions_payload(None, false, None, MentionExtras::default());
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["kind"], "mentions");
        assert_eq!(v["refreshing"], false);
        assert!(v["items"].is_array());
    }

    #[test]
    fn mention_wire_payload_refreshing() {
        let p = mentions_payload(None, true, None, MentionExtras::default());
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["refreshing"], true);
        // No fetched_at before the first fetch.
        assert!(v.get("fetched_at").is_none());
    }

    #[test]
    fn mention_wire_strips_private_fields() {
        let item = MentionWire {
            key: "k".into(),
            account_label: "GitHub".into(),
            account_login: "user".into(),
            kind: "PullRequest".into(),
            owner: "owner".into(),
            repo: "repo".into(),
            number: Some(1),
            title: "Title".into(),
            html_url: "https://github.com".into(),
            updated_at: "2024-01-01T00:00:00Z".into(),
            category: "reply".into(),
            answered: false,
            project_id: None,
            project_name: None,
            existing_run_id: None,
            existing_run_status: None,
            snippet: None,
            author_login: None,
            state: "open".into(),
            unread: None,
            triage_pending: None,
            summary: None,
            category_source: None,
            category_reason: None,
            newer_comments: None,
            reason: None,
            trigger_url: None,
            trigger_avatar_url: None,
            mentioned_at: None,
            answered_at: None,
        };
        let v = serde_json::to_value(&item).unwrap();
        // No account_id or repo_id on the wire (the phone names by key only).
        assert!(v.get("account_id").is_none());
        assert!(v.get("repo_id").is_none());
        assert_eq!(v["key"], "k");
        assert_eq!(v["kind"], "PullRequest");
    }
}
