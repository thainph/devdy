//! Remote Control PR inbox: the PRs waiting for the user's review (the desktop
//! PR Inbox) and starting / repeating a review from the phone.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_PR`](crate::remote::protocol::FEATURE_PR) — the gate lives in
//! [`crate::remote::handler::handle`]. The list is the Host's inbox cache
//! (`crate::pr_inbox`), and the review actions take the same steps as the
//! desktop's Review / Re-review buttons (`views/PrInboxView.vue`).
//!
//! The phone names a PR by its `owner/repo#number` key only. Project, repo and
//! account are looked up in the cache, so a Controller can only review a PR the
//! inbox actually lists, as the account that was asked to review it.
//!
//! Failures only ever put a short code on the wire; every outcome is audited
//! exactly once.

use crate::commands::github::PrInboxItem;
use crate::pr_inbox::{self, CachedPrInbox};
use crate::remote::audit;
use crate::remote::command::RejectReason;
use crate::remote::focus::error_code;
use crate::remote::handler::{
    accept, command_ack, command_ack_for, reject, send_payload, HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, GithubAccountWire, PrInboxInfo, StreamPayload};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Listener, Manager};

/// A cached inbox older than this is re-fetched when the phone opens it (the
/// desktop's `CACHE_FRESH_MS`).
const STALE_AFTER: Duration = Duration::from_secs(60);
/// How long the live inbox waits for a burst of updates to settle.
const LIVE_DEBOUNCE: Duration = Duration::from_millis(300);
/// The background check intervals the desktop offers (`PR_POLL_MINUTES_OPTIONS`).
pub const POLL_MINUTES_CHOICES: [u64; 5] = [0, 2, 5, 15, 30];
/// The longest custom prompt a Controller may save.
pub const MAX_PROMPT_CHARS: usize = 20_000;

// ---- Wire shape ----------------------------------------------------------------

/// One cached PR as the phone sees it (no account / repo ids).
pub fn to_wire(item: &PrInboxItem) -> PrInboxInfo {
    PrInboxInfo {
        key: pr_inbox::pr_key(item),
        owner: item.owner.clone(),
        repo: item.repo.clone(),
        number: item.number,
        title: item.title.clone(),
        html_url: item.html_url.clone(),
        author_login: item.author_login.clone(),
        author_avatar_url: item.author_avatar_url.clone(),
        author_is_bot: item.author_is_bot,
        draft: item.draft,
        labels: item.labels.clone(),
        updated_at: item.updated_at.clone(),
        mapped: item.mapped,
        project_id: item.project_id.clone(),
        project_name: item.project_name.clone(),
        account_label: item.account_label.clone(),
        existing_run_id: item.existing_run_id.clone(),
        existing_run_status: item.existing_run_status.clone(),
        updated_since_review: item.updated_since_review,
        review_decision: item.stats.review_decision.clone(),
        ci_state: item.stats.ci_state.clone(),
        additions: item.stats.additions.map(|v| v as i64),
        deletions: item.stats.deletions.map(|v| v as i64),
        requested_reviewers: Some(
            item.requested_reviewers
                .iter()
                .map(|r| crate::remote::protocol::RequestedReviewerWire {
                    login_or_slug: r.login_or_slug.clone(),
                    kind: r.kind.clone(),
                    avatar_url: r.avatar_url.clone(),
                })
                .collect(),
        ),
        reviewer_accounts: Some(
            item.reviewer_accounts
                .iter()
                .map(|a| crate::remote::protocol::ReviewerAccountWire {
                    account_label: a.account_label.clone(),
                })
                .collect(),
        ),
        reviewed_elsewhere_by: item.stats.reviewed_elsewhere_by.clone(),
    }
}

/// What the `pr_inbox` frame carries besides the cache: the configured
/// accounts and the background check interval.
#[derive(Default)]
pub struct InboxExtras {
    pub accounts: Vec<GithubAccountWire>,
    pub poll_minutes: Option<u64>,
}

/// The `pr_inbox` frame for `cached` (None before the first fetch).
pub fn inbox_payload(
    cached: Option<CachedPrInbox>,
    refreshing: bool,
    error: Option<String>,
    extras: InboxExtras,
) -> StreamPayload {
    let (items, reviewed_elsewhere, failed_accounts, fetched_at) = match cached {
        Some(c) => {
            // Reviewed with another of the user's accounts: never in `items`
            // (the phone hides them); their own list lets the web desktop
            // layout show them on request, as the desktop inbox does.
            let (elsewhere, items): (Vec<_>, Vec<_>) = c
                .result
                .items
                .iter()
                .partition(|i| i.stats.reviewed_elsewhere_by.is_some());
            (
                items.into_iter().map(to_wire).collect(),
                elsewhere.into_iter().map(to_wire).collect(),
                c.result
                    .errors
                    .iter()
                    .map(|e| e.account_label.clone())
                    .collect(),
                Some(c.fetched_at),
            )
        }
        None => (Vec::new(), Vec::new(), Vec::new(), None),
    };
    StreamPayload::PrInbox {
        items,
        fetched_at,
        refreshing,
        failed_accounts,
        error,
        reviewed_elsewhere,
        accounts: extras.accounts,
        poll_minutes: extras.poll_minutes,
    }
}

/// The configured GitHub accounts, oldest first (the desktop's colour order):
/// the label, and whether the account can fetch (a validated login and a
/// stored token — only whether one exists is asked of the keychain).
pub async fn github_accounts(db: &crate::db::Db) -> Vec<GithubAccountWire> {
    let rows: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT id, label, username FROM github_accounts ORDER BY created_at, id")
            .fetch_all(db)
            .await
            .unwrap_or_default();
    rows.into_iter()
        .map(|(id, label, username)| GithubAccountWire {
            usable: username.is_some_and(|u| !u.trim().is_empty())
                && crate::secrets::has_account_pat(&id),
            label,
        })
        .collect()
}

async fn send_inbox(ctx: &HandlerCtx, refreshing: bool, error: Option<&str>) {
    let extras = InboxExtras {
        accounts: github_accounts(&ctx.db).await,
        poll_minutes: Some(pr_inbox::poll_minutes(&ctx.db).await),
    };
    let payload = inbox_payload(
        pr_inbox::get_cached_pr_inbox(),
        refreshing,
        error.map(str::to_string),
        extras,
    );
    send_payload(ctx, payload).await;
}

/// Whether the phone should get a fresh fetch behind the cached list.
pub fn needs_refresh(force: bool, age: Option<Duration>) -> bool {
    force || age.is_none_or(|a| a > STALE_AFTER)
}

// ---- Live inbox ----------------------------------------------------------------

/// The inbox-update listener of one session and the task that turns it into
/// pushes. Dropped with the session's [`HandlerCtx`].
pub struct LivePrInbox {
    app: AppHandle,
    listener: tauri::EventId,
    task: tokio::task::AbortHandle,
}

impl Drop for LivePrInbox {
    fn drop(&mut self) {
        self.app.unlisten(self.listener);
        self.task.abort();
    }
}

/// Push the inbox to a `pr` session after every fetch (poller, desktop, phone)
/// and every review linked to a PR. The task only holds a weak reference: the
/// listener goes away with the session.
pub fn start_live_pr_inbox(ctx: &Arc<HandlerCtx>) {
    if !ctx.pr {
        return;
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let listener = ctx.app.listen_any(pr_inbox::UPDATED_EVENT, move |_| {
        // Full means a push is already due.
        let _ = tx.try_send(());
    });
    let weak = Arc::downgrade(ctx);
    let task = tokio::spawn(async move {
        while rx.recv().await.is_some() {
            tokio::time::sleep(LIVE_DEBOUNCE).await;
            while rx.try_recv().is_ok() {}
            let Some(ctx) = weak.upgrade() else { break };
            // An update means a fetch just ended (or a review was linked).
            send_inbox(&ctx, false, None).await;
        }
    });
    let _ = ctx.live_pr.set(LivePrInbox {
        app: ctx.app.clone(),
        listener,
        task: task.abort_handle(),
    });
}

// ---- Dispatch ------------------------------------------------------------------

enum Failure {
    /// Refused before touching anything (bad input, unknown PR).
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
    tracing::debug!(event = "remote_pr_action_failed", error = %e);
    Failure::Failed(error_code(&e).to_string())
}

/// What an action answers with: the review run it started / resumed / found.
type PrResult = Result<Option<String>, Failure>;

/// Run one PR action (already allow-listed, rate-limited and flag-gated).
///
/// The review actions fetch from GitHub and launch a session, which takes
/// seconds: they run on their own task so the room keeps reading frames, and
/// ack when done.
pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "my_prs_list" => finish(ctx, cmd, list_my_prs(ctx, false).await).await,
        "my_prs_refresh" => finish(ctx, cmd, list_my_prs(ctx, true).await).await,
        "pr_inbox_list" => finish(ctx, cmd, list(ctx, false).await).await,
        "pr_inbox_refresh" => finish(ctx, cmd, list(ctx, true).await).await,
        "pr_inbox_set_poll" => finish(ctx, cmd, set_poll(ctx, cmd).await).await,
        "pr_prompt_get" => finish(ctx, cmd, prompt_get(ctx, cmd).await).await,
        "pr_prompt_set" => finish(ctx, cmd, prompt_set(ctx, cmd).await).await,
        "pr_review_start" | "pr_review_again" => {
            let ctx = ctx.clone();
            let cmd = cmd.clone();
            tokio::spawn(async move {
                let result = if cmd.action == "pr_review_start" {
                    start_review(&ctx, &cmd).await
                } else {
                    review_again(&ctx, &cmd).await
                };
                finish(&ctx, &cmd, result).await;
            });
        }
        _ => finish(ctx, cmd, Err(Failure::Rejected(RejectReason::NotAllowed))).await,
    }
}

async fn finish(ctx: &HandlerCtx, cmd: &CmdPayload, result: PrResult) {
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

/// Send the cached inbox at once; fetch behind it when asked to or when it is
/// missing / older than a minute (the fetch's result is pushed live).
async fn list(ctx: &Arc<HandlerCtx>, force: bool) -> PrResult {
    let refresh = needs_refresh(force, pr_inbox::cache_age());
    if refresh {
        let app = ctx.app.clone();
        let db = ctx.db.clone();
        let weak = Arc::downgrade(ctx);
        tokio::spawn(async move {
            if let Err(e) = pr_inbox::refresh(&app, &db, false).await {
                tracing::debug!(event = "remote_pr_inbox_refresh_failed", error = %e);
                if let Some(ctx) = weak.upgrade() {
                    send_inbox(&ctx, false, Some("refresh_failed")).await;
                }
            }
        });
    }
    send_inbox(ctx, refresh || pr_inbox::is_refreshing(), None).await;
    Ok(None)
}

// ---- Settings ([`FEATURE_INBOX_SETTINGS`](crate::remote::protocol::FEATURE_INBOX_SETTINGS)) ----

/// `pr_inbox_set_poll`'s interval: one the desktop offers.
fn parse_poll(cmd: &CmdPayload) -> Result<u64, RejectReason> {
    cmd.minutes
        .filter(|m| POLL_MINUTES_CHOICES.contains(m))
        .ok_or(RejectReason::Malformed)
}

/// Desktop Filter & display → Background check. The poller wakes on the new
/// interval; the inbox frame carrying it follows.
async fn set_poll(ctx: &HandlerCtx, cmd: &CmdPayload) -> PrResult {
    let minutes = parse_poll(cmd)?;
    pr_inbox::set_pr_inbox_poll_minutes(ctx.app.state::<crate::db::Db>(), minutes)
        .await
        .map_err(failed)?;
    send_inbox(ctx, pr_inbox::is_refreshing(), None).await;
    Ok(None)
}

/// `pr_prompt_*`'s prompt: `review` | `rereview`.
fn parse_prompt_kind(
    cmd: &CmdPayload,
) -> Result<(&'static str, pr_inbox::PromptKind), RejectReason> {
    match cmd.prompt_kind.as_deref().map(str::trim) {
        Some("review") => Ok(("review", pr_inbox::PromptKind::Review)),
        Some("rereview") => Ok(("rereview", pr_inbox::PromptKind::Rereview)),
        _ => Err(RejectReason::Malformed),
    }
}

/// What a prompt editor saves: a saved prompt's id, or the custom text
/// (blank = back to the default), as the desktop's PromptConfigModal does.
#[derive(Debug, PartialEq)]
pub enum PromptChoice {
    Saved(String),
    Text(String),
}

/// A `*_prompt_set`'s choice: a non-blank `saved_prompt_id`, else `text`
/// (required, at most [`MAX_PROMPT_CHARS`]).
pub fn parse_prompt_choice(cmd: &CmdPayload) -> Result<PromptChoice, RejectReason> {
    if let Some(id) = cmd
        .saved_prompt_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        if id.len() > crate::remote::data::MAX_ID_LEN {
            return Err(RejectReason::Malformed);
        }
        return Ok(PromptChoice::Saved(id.to_string()));
    }
    match cmd.text.as_deref() {
        Some(text) if text.chars().count() <= MAX_PROMPT_CHARS => {
            Ok(PromptChoice::Text(text.to_string()))
        }
        _ => Err(RejectReason::Malformed),
    }
}

/// Whether the prompt library (Settings → Prompt Templates) holds `id`.
pub async fn saved_prompt_exists(db: &crate::db::Db, id: &str) -> bool {
    let library: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'saved_prompts'")
            .fetch_optional(db)
            .await
            .ok()
            .flatten();
    crate::remote::forwarder::parse_saved_prompts(&library.unwrap_or_default())
        .iter()
        .any(|p| p.id == id)
}

/// The `inbox_prompt` frame for an editor.
pub fn prompt_payload(prompt_kind: &str, config: pr_inbox::PrPromptConfig) -> StreamPayload {
    StreamPayload::InboxPrompt {
        prompt_kind: prompt_kind.to_string(),
        saved_prompt_id: config.saved_prompt_id,
        prompt: config.prompt,
    }
}

async fn send_prompt(ctx: &HandlerCtx, name: &'static str, kind: pr_inbox::PromptKind) -> PrResult {
    let config = pr_inbox::get_pr_inbox_prompt_config(ctx.app.state::<crate::db::Db>(), kind)
        .await
        .map_err(failed)?;
    send_payload(ctx, prompt_payload(name, config)).await;
    Ok(None)
}

/// The review prompt as the desktop's editor shows it.
async fn prompt_get(ctx: &HandlerCtx, cmd: &CmdPayload) -> PrResult {
    let (name, kind) = parse_prompt_kind(cmd)?;
    send_prompt(ctx, name, kind).await
}

/// Save a review prompt like the desktop's editor: link a saved prompt (only
/// one the library holds), or unlink and store the custom text. The saved
/// state is pushed back.
async fn prompt_set(ctx: &HandlerCtx, cmd: &CmdPayload) -> PrResult {
    let (name, kind) = parse_prompt_kind(cmd)?;
    let choice = parse_prompt_choice(cmd)?;
    let db = || ctx.app.state::<crate::db::Db>();
    match choice {
        PromptChoice::Saved(id) => {
            if !saved_prompt_exists(&ctx.db, &id).await {
                return Err(RejectReason::NotFound.into());
            }
            pr_inbox::set_pr_inbox_prompt_id(db(), kind, Some(id))
                .await
                .map_err(failed)?;
        }
        PromptChoice::Text(text) => {
            pr_inbox::set_pr_inbox_prompt_id(db(), kind, None)
                .await
                .map_err(failed)?;
            pr_inbox::set_pr_inbox_prompt(db(), kind, text)
                .await
                .map_err(failed)?;
        }
    }
    send_prompt(ctx, name, kind).await
}

/// The PR a review action names, from the inbox cache.
fn cached_pr(cmd: &CmdPayload) -> Result<(String, PrInboxItem), Failure> {
    let key = cmd
        .item_id
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .ok_or(RejectReason::Malformed)?;
    let item = pr_inbox::cached_item(key).ok_or(RejectReason::NotFound)?;
    Ok((pr_inbox::pr_key(&item), item))
}

/// PRs a review is being started for — one start per PR at a time, whichever
/// phone asked.
fn in_flight() -> &'static Mutex<HashSet<String>> {
    static S: std::sync::OnceLock<Mutex<HashSet<String>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

/// Holds a PR's slot in [`in_flight`] until dropped.
struct Claim(String);

impl Claim {
    fn take(key: &str) -> Result<Claim, Failure> {
        let mut set = in_flight()
            .lock()
            .map_err(|_| Failure::Failed("failed".into()))?;
        if !set.insert(key.to_string()) {
            return Err(Failure::Failed("busy".into()));
        }
        Ok(Claim(key.to_string()))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Ok(mut set) = in_flight().lock() {
            set.remove(&self.0);
        }
    }
}

async fn run_status(ctx: &HandlerCtx, run_id: &str) -> Result<Option<String>, Failure> {
    sqlx::query_scalar::<_, String>("SELECT status FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(&ctx.db)
        .await
        .map_err(|e| failed(e.to_string()))
}

/// The session title the desktop gives an inbox review: `PR #N · @author · title`.
pub fn review_title(item: &PrInboxItem) -> String {
    let author = (!item.author_login.is_empty()).then(|| format!("@{}", item.author_login));
    [
        Some(format!("PR #{}", item.number)),
        author,
        Some(item.title.trim().to_string()),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

/// Desktop "Review": fetch the PR into a review run and launch it as a
/// session with the default review prompt. A PR that already has its review
/// run answers with that run instead of starting a second one.
async fn start_review(ctx: &HandlerCtx, cmd: &CmdPayload) -> PrResult {
    let (key, item) = cached_pr(cmd)?;
    let (Some(project_id), Some(repo_id)) = (item.project_id.clone(), item.repo_id.clone()) else {
        return Err(Failure::Failed("not_mapped".into()));
    };
    if !item.mapped {
        return Err(Failure::Failed("not_mapped".into()));
    }
    if let Some(run_id) = item.existing_run_id.clone() {
        if run_status(ctx, &run_id).await?.is_some() {
            return Ok(Some(run_id));
        }
    }
    let _claim = Claim::take(&key)?;

    let run = crate::commands::github::fetch_pr(
        ctx.app.state::<crate::db::Db>(),
        project_id,
        repo_id,
        item.number,
        None,
        // Review even when no linked issue can be resolved.
        Some(true),
        Some(review_title(&item)),
        // As the account that was asked to review, not the project default.
        Some(item.account_id.clone()),
    )
    .await
    .map_err(failed)?;
    // Empty goal: the default review prompt; default worker cap; the global
    // default permission mode (start_run_inner's fallback).
    crate::conductor::commands::start_conductor(
        ctx.app.clone(),
        ctx.app.state::<crate::db::Db>(),
        ctx.app.state::<crate::runs::RunRegistry>(),
        ctx.app.state::<crate::conductor::ConductorState>(),
        run.id.clone(),
        Some(String::new()),
        None,
        None,
        None,
        None,
    )
    .await
    .map_err(failed)?;
    pr_inbox::link_run(&ctx.app, &key, &run.id);
    crate::remote::live_lists::emit_runs_changed(&ctx.app);
    Ok(Some(run.id))
}

/// Desktop "Re-review": re-fetch the review run's task file (latest diff,
/// comments, reviews), resume its session and send the re-review prompt.
async fn review_again(ctx: &HandlerCtx, cmd: &CmdPayload) -> PrResult {
    let (key, item) = cached_pr(cmd)?;
    let Some(run_id) = item.existing_run_id.clone() else {
        return Err(Failure::Failed("not_reviewed".into()));
    };
    match run_status(ctx, &run_id).await?.as_deref() {
        None => return Err(RejectReason::NotFound.into()),
        Some("running" | "fetched") => return Err(Failure::Failed("busy".into())),
        Some(_) => {}
    }
    let _claim = Claim::take(&key)?;

    let prompt = pr_inbox::rereview_prompt(&ctx.db).await.map_err(failed)?;
    crate::commands::github::refetch_run(ctx.app.state::<crate::db::Db>(), run_id.clone())
        .await
        .map_err(failed)?;
    crate::commands::runs::resume_run(
        ctx.app.clone(),
        ctx.app.state::<crate::db::Db>(),
        ctx.app.state::<crate::runs::RunRegistry>(),
        run_id.clone(),
        None,
        Some(false),
    )
    .await
    .map_err(failed)?;
    let payload = crate::commands::runs::SendUserMessagePayload {
        run_id: run_id.clone(),
        content: prompt,
        images: Vec::new(),
        override_budget: false,
        resume_permission_mode: None,
    };
    crate::remote::handler::send_delivered(
        crate::commands::runs::send_user_message_inner(
            &ctx.app,
            &ctx.db,
            &ctx.registry,
            payload,
            true,
        )
        .await,
    )
    .map_err(failed)?;
    pr_inbox::link_run(&ctx.app, &key, &run_id);
    crate::remote::live_lists::emit_runs_changed(&ctx.app);
    Ok(Some(run_id))
}

// ---- My PRs ------------------------------------------------------------------

/// Soft-target for the serialized `my_prs` items list. This is a best-effort
/// size hint, NOT a hard limit — the relay's hard limit is 32 MiB. If stripping
/// all threads still leaves the payload above this target, the function returns
/// all items unchanged (no panic, no PR loss).
const MY_PRS_PAYLOAD_WARN_BYTES: usize = 512 * 1024;

/// Strip threads from the oldest items until the items JSON is at or below the
/// soft target, then return whatever we have. Items are newest-first (sorted by
/// `updated_at` desc) so we strip from the end (oldest first).
///
/// This is a best-effort trim: if even with all threads cleared the payload
/// still exceeds `MY_PRS_PAYLOAD_WARN_BYTES`, all items are returned as-is
/// (no panic; the relay's real 32 MiB hard limit is what prevents disconnects).
fn cap_my_prs_items(mut items: Vec<crate::my_prs::MyPrItem>) -> Vec<crate::my_prs::MyPrItem> {
    if serde_json::to_vec(&items).map(|v| v.len()).unwrap_or(0) <= MY_PRS_PAYLOAD_WARN_BYTES {
        return items;
    }
    for i in (0..items.len()).rev() {
        items[i].threads.clear();
        items[i].change_requests.clear();
        if serde_json::to_vec(&items).map(|v| v.len()).unwrap_or(0) <= MY_PRS_PAYLOAD_WARN_BYTES {
            return items;
        }
    }
    // All threads cleared but still over soft target — return as-is.
    // The relay's hard limit (32 MiB) is what actually prevents disconnects.
    items
}

/// The `my_prs` frame for the web. Provider error messages are stripped; only
/// account labels are sent.
pub fn my_prs_payload(
    cached: Option<crate::my_prs::CachedMyPrs>,
    refreshing: bool,
    error: Option<String>,
) -> StreamPayload {
    let (items, failed_accounts, fetched_at) = match cached {
        Some(c) => (
            cap_my_prs_items(c.items),
            c.errors.iter().map(|e| e.account_label.clone()).collect(),
            Some(c.fetched_at),
        ),
        None => (Vec::new(), Vec::new(), None),
    };
    StreamPayload::MyPrs {
        items,
        fetched_at,
        refreshing,
        failed_accounts,
        error,
    }
}

async fn send_my_prs(ctx: &HandlerCtx, refreshing: bool, error: Option<&str>) {
    let payload = my_prs_payload(
        crate::my_prs::cached(),
        refreshing,
        error.map(str::to_string),
    );
    send_payload(ctx, payload).await;
}

/// The my-prs-update listener of one session and the task that turns it into
/// pushes. Dropped with the session's [`HandlerCtx`].
pub struct LiveMyPrs {
    app: AppHandle,
    listener: tauri::EventId,
    task: tokio::task::AbortHandle,
}

impl Drop for LiveMyPrs {
    fn drop(&mut self) {
        self.app.unlisten(self.listener);
        self.task.abort();
    }
}

/// Build the listener that re-pushes My PRs after every fetch.
fn make_live_my_prs(ctx: &Arc<HandlerCtx>) -> LiveMyPrs {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let listener = ctx.app.listen_any(crate::my_prs::UPDATED_EVENT, move |_| {
        let _ = tx.try_send(());
    });
    let weak = Arc::downgrade(ctx);
    let task = tokio::spawn(async move {
        while rx.recv().await.is_some() {
            tokio::time::sleep(LIVE_DEBOUNCE).await;
            while rx.try_recv().is_ok() {}
            let Some(ctx) = weak.upgrade() else { break };
            send_my_prs(&ctx, false, None).await;
        }
    });
    LiveMyPrs {
        app: ctx.app.clone(),
        listener,
        task: task.abort_handle(),
    }
}

/// Start the live-push listener the first time `my_prs_list` or
/// `my_prs_refresh` is dispatched. No-op on every subsequent call (OnceLock).
/// Never called at session open: a client that never asks for My PRs never
/// receives `my_prs` frames.
fn ensure_live_my_prs(ctx: &Arc<HandlerCtx>) {
    ctx.live_my_prs.get_or_init(|| make_live_my_prs(ctx));
}

/// Send the cached My PRs list at once; fetch behind it when asked to or when
/// it is missing / stale (the fetch result is pushed live after `ensure_live_my_prs`).
async fn list_my_prs(ctx: &Arc<HandlerCtx>, force: bool) -> PrResult {
    // Activate the live listener exactly once per session, only when this
    // action is first dispatched — old clients that never send my_prs_list
    // receive no my_prs frames and no decode errors.
    ensure_live_my_prs(ctx);
    let refresh = needs_refresh(force, crate::my_prs::cache_age());
    if refresh {
        let app = ctx.app.clone();
        let db = ctx.db.clone();
        let weak = Arc::downgrade(ctx);
        tokio::spawn(async move {
            if let Err(e) = crate::my_prs::refresh(&app, &db, false).await {
                tracing::debug!(event = "remote_my_prs_refresh_failed", error = %e);
                if let Some(ctx) = weak.upgrade() {
                    send_my_prs(&ctx, false, Some("refresh_failed")).await;
                }
            }
        });
    }
    send_my_prs(ctx, refresh || crate::my_prs::is_refreshing(), None).await;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::github::{PrInboxAccountError, PrInboxResult};
    use serde_json::json;

    fn item() -> PrInboxItem {
        PrInboxItem {
            account_id: "acc-1".into(),
            account_label: "work".into(),
            owner: "Acme".into(),
            repo: "Web".into(),
            number: 42,
            title: "  Fix login ".into(),
            html_url: "https://github.com/Acme/Web/pull/42".into(),
            author_login: "octo".into(),
            author_avatar_url: None,
            author_is_bot: false,
            draft: false,
            labels: vec!["bug".into()],
            updated_at: "2026-11-16T00:00:00Z".into(),
            mapped: true,
            project_id: Some("p1".into()),
            repo_id: Some("r1".into()),
            project_name: Some("Web".into()),
            existing_run_id: None,
            existing_run_status: None,
            reviewer_accounts: Vec::new(),
            requested_reviewers: Vec::new(),
            updated_since_review: false,
            stats: Default::default(),
        }
    }

    #[test]
    fn wire_item_leaves_out_ids_the_phone_does_not_need() {
        let v = serde_json::to_value(to_wire(&item())).unwrap();
        assert_eq!(v["key"], "acme/web#42");
        assert_eq!(v["owner"], "Acme");
        assert_eq!(v["account_label"], "work");
        assert_eq!(v["project_id"], "p1");
        // account_id and repo_id are internal; reviewer_accounts/requested_reviewers
        // are now sent as G12 wire fields (always present, possibly empty arrays).
        for hidden in ["account_id", "repo_id"] {
            assert!(v.get(hidden).is_none(), "{hidden} must stay on the Host");
        }
        assert!(
            v["reviewer_accounts"].is_array(),
            "reviewer_accounts sent as G12 field"
        );
        assert!(
            v["requested_reviewers"].is_array(),
            "requested_reviewers sent as G12 field"
        );
        assert!(v.get("existing_run_id").is_none(), "None is left out");
    }

    #[test]
    fn inbox_payload_shapes() {
        let v =
            serde_json::to_value(inbox_payload(None, true, None, InboxExtras::default())).unwrap();
        assert_eq!(
            v,
            json!({ "kind": "pr_inbox", "items": [], "refreshing": true })
        );

        let cached = CachedPrInbox {
            result: PrInboxResult {
                items: vec![item()],
                errors: vec![PrInboxAccountError {
                    account_id: "acc-2".into(),
                    account_label: "personal".into(),
                    message: "401 Bad credentials".into(),
                }],
                fetched_accounts: vec!["acc-1".into()],
            },
            fetched_at: "2026-11-16T01:00:00Z".into(),
        };
        let extras = InboxExtras {
            accounts: vec![GithubAccountWire {
                label: "work".into(),
                usable: true,
            }],
            poll_minutes: Some(5),
        };
        let v = serde_json::to_value(inbox_payload(
            Some(cached),
            false,
            Some("refresh_failed".into()),
            extras,
        ))
        .unwrap();
        assert_eq!(v["accounts"], json!([{ "label": "work", "usable": true }]));
        assert_eq!(v["poll_minutes"], 5);
        assert_eq!(v["items"][0]["number"], 42);
        assert!(v.get("reviewed_elsewhere").is_none(), "absent when empty");
        assert_eq!(v["fetched_at"], "2026-11-16T01:00:00Z");
        assert_eq!(v["failed_accounts"], json!(["personal"]));
        assert_eq!(v["error"], "refresh_failed");
        // A fetch error's text (it may quote a token or a provider answer) never leaves.
        assert!(!v.to_string().contains("Bad credentials"));
    }

    #[test]
    fn reviewed_elsewhere_prs_get_their_own_list() {
        let mut elsewhere = item();
        elsewhere.number = 43;
        elsewhere.stats.reviewed_elsewhere_by = Some("personal".into());
        let cached = CachedPrInbox {
            result: PrInboxResult {
                items: vec![item(), elsewhere],
                errors: Vec::new(),
                fetched_accounts: Vec::new(),
            },
            fetched_at: "2026-11-16T01:00:00Z".into(),
        };
        let v = serde_json::to_value(inbox_payload(
            Some(cached),
            false,
            None,
            InboxExtras::default(),
        ))
        .unwrap();
        // The phone's list is unchanged: only the PR still waiting on this account.
        assert_eq!(v["items"].as_array().unwrap().len(), 1);
        assert_eq!(v["items"][0]["number"], 42);
        assert_eq!(v["reviewed_elsewhere"].as_array().unwrap().len(), 1);
        assert_eq!(v["reviewed_elsewhere"][0]["number"], 43);
        assert_eq!(
            v["reviewed_elsewhere"][0]["reviewed_elsewhere_by"],
            "personal"
        );
        for hidden in ["account_id", "repo_id"] {
            assert!(
                v["reviewed_elsewhere"][0].get(hidden).is_none(),
                "{hidden} must stay on the Host"
            );
        }
    }

    #[test]
    fn refresh_when_asked_missing_or_stale() {
        assert!(needs_refresh(true, Some(Duration::from_secs(1))));
        assert!(needs_refresh(false, None));
        assert!(needs_refresh(false, Some(Duration::from_secs(61))));
        assert!(!needs_refresh(false, Some(Duration::from_secs(30))));
    }

    #[test]
    fn review_title_matches_the_desktop() {
        assert_eq!(review_title(&item()), "PR #42 · @octo · Fix login");
        let mut anon = item();
        anon.author_login = String::new();
        anon.title = " ".into();
        assert_eq!(review_title(&anon), "PR #42");
    }

    fn cmd(v: serde_json::Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn poll_interval_is_one_the_desktop_offers() {
        let p = |v| parse_poll(&cmd(json!({ "action": "pr_inbox_set_poll", "minutes": v })));
        for ok in [0, 2, 5, 15, 30] {
            assert_eq!(p(json!(ok)).ok(), Some(ok));
        }
        for bad in [json!(1), json!(60), json!(null)] {
            assert!(p(bad.clone()).is_err(), "{bad} is malformed");
        }
    }

    #[test]
    fn prompt_kind_is_review_or_rereview() {
        let k = |v| {
            parse_prompt_kind(&cmd(json!({ "action": "pr_prompt_get", "prompt_kind": v })))
                .map(|(n, _)| n)
        };
        assert_eq!(k(json!("review")).ok(), Some("review"));
        assert_eq!(k(json!("rereview")).ok(), Some("rereview"));
        for bad in [json!("check"), json!("Review"), json!(""), json!(null)] {
            assert!(k(bad.clone()).is_err(), "{bad} is malformed");
        }
    }

    #[test]
    fn prompt_choice_is_a_saved_id_or_bounded_text() {
        let c = |v| parse_prompt_choice(&cmd(v));
        assert_eq!(
            c(json!({ "action": "pr_prompt_set", "saved_prompt_id": " p1 " })).ok(),
            Some(PromptChoice::Saved("p1".into()))
        );
        // A blank id means the custom text; blank text resets to the default.
        assert_eq!(
            c(json!({ "action": "pr_prompt_set", "saved_prompt_id": " ", "text": "Review it" }))
                .ok(),
            Some(PromptChoice::Text("Review it".into()))
        );
        assert_eq!(
            c(json!({ "action": "pr_prompt_set", "text": "" })).ok(),
            Some(PromptChoice::Text(String::new()))
        );
        assert!(
            c(json!({ "action": "pr_prompt_set" })).is_err(),
            "nothing to save"
        );
        let long = "x".repeat(MAX_PROMPT_CHARS + 1);
        assert!(
            c(json!({ "action": "pr_prompt_set", "text": long })).is_err(),
            "too long"
        );
        let long_id = "x".repeat(crate::remote::data::MAX_ID_LEN + 1);
        assert!(c(json!({ "action": "pr_prompt_set", "saved_prompt_id": long_id })).is_err());
    }

    #[test]
    fn prompt_payload_shape() {
        let v = serde_json::to_value(prompt_payload(
            "rereview",
            pr_inbox::PrPromptConfig {
                saved_prompt_id: None,
                prompt: "Again".into(),
            },
        ))
        .unwrap();
        assert_eq!(
            v,
            json!({ "kind": "inbox_prompt", "prompt_kind": "rereview", "prompt": "Again" })
        );
    }

    #[test]
    fn one_start_per_pr_at_a_time() {
        let first = Claim::take("acme/web#7").ok().expect("free");
        assert!(matches!(Claim::take("acme/web#7"), Err(Failure::Failed(c)) if c == "busy"));
        assert!(
            Claim::take("acme/web#8").is_ok(),
            "another PR is independent"
        );
        drop(first);
        assert!(Claim::take("acme/web#7").is_ok(), "released on drop");
    }

    // ---- My PRs ----

    fn my_pr_item() -> crate::my_prs::MyPrItem {
        crate::my_prs::MyPrItem {
            key: "acme/web#1".into(),
            owner: "Acme".into(),
            repo: "web".into(),
            number: 1,
            title: "Fix bug".into(),
            html_url: "https://github.com/Acme/web/pull/1".into(),
            draft: false,
            created_at: Some("2026-11-01T00:00:00Z".into()),
            updated_at: "2026-11-16T00:00:00Z".into(),
            account_label: "work".into(),
            account_id: None,
            project_name: None,
            group: crate::my_prs::MyPrGroup::Waiting,
            review_decision: None,
            ci_state: None,
            conflict: false,
            reviewers: Vec::new(),
            threads: Vec::new(),
            unresolved_count: 0,
            bot_comment_count: 0,
            last_activity: None,
            head_ref: None,
            review_state: crate::my_prs::MyPrReviewStatus::Waiting,
            change_requests: Vec::new(),
            project_id: None,
            session: None,
        }
    }

    #[test]
    fn my_prs_payload_empty_before_first_fetch() {
        let v = serde_json::to_value(my_prs_payload(None, true, None)).unwrap();
        assert_eq!(v["kind"], "my_prs");
        assert_eq!(v["items"], json!([]));
        assert_eq!(v["refreshing"], true);
        // Absent fields omitted.
        assert!(v.get("fetched_at").is_none());
        assert!(v.get("failed_accounts").is_none());
        assert!(v.get("error").is_none());
    }

    #[test]
    fn my_prs_payload_full_shape() {
        let cached = crate::my_prs::CachedMyPrs {
            items: vec![my_pr_item()],
            errors: vec![crate::my_prs::MyPrsError {
                account_label: "personal".into(),
                message: "401 Bad credentials — secret token here".into(),
            }],
            fetched_at: "2026-11-16T01:00:00Z".into(),
        };
        let v = serde_json::to_value(my_prs_payload(
            Some(cached),
            false,
            Some("refresh_failed".into()),
        ))
        .unwrap();
        assert_eq!(v["kind"], "my_prs");
        assert_eq!(v["items"][0]["key"], "acme/web#1");
        assert_eq!(v["items"][0]["number"], 1);
        assert_eq!(v["items"][0]["account_label"], "work");
        assert_eq!(v["fetched_at"], "2026-11-16T01:00:00Z");
        assert_eq!(v["failed_accounts"], json!(["personal"]));
        assert_eq!(v["error"], "refresh_failed");
        assert!(!v["refreshing"].as_bool().unwrap_or(true));
        // Provider error text must never leave the Host.
        assert!(
            !v.to_string().contains("Bad credentials"),
            "provider error text must not leak"
        );
        assert!(
            !v.to_string().contains("secret token"),
            "secret text must not leak"
        );
    }

    #[test]
    fn my_prs_payload_caps_at_size_limit() {
        use crate::my_prs::{MyPrThread, MAX_BODY_CHARS};
        let body = "x".repeat(MAX_BODY_CHARS);
        // Build an item with many threads so it is large.
        let item_with_threads = {
            let mut item = my_pr_item();
            item.threads = (0..crate::my_prs::MAX_THREADS)
                .map(|i| MyPrThread {
                    author: format!("user{i}"),
                    is_bot: false,
                    path: None,
                    line: None,
                    body: body.clone(),
                    created_at: "2026-11-01T00:00:00Z".into(),
                    url: None,
                })
                .collect();
            item
        };
        // Fill with many copies so the payload is definitely over the cap.
        let count = (MY_PRS_PAYLOAD_WARN_BYTES / (MAX_BODY_CHARS * crate::my_prs::MAX_THREADS)) + 2;
        let items: Vec<_> = (0..count).map(|_| item_with_threads.clone()).collect();
        let capped = cap_my_prs_items(items);
        let bytes = serde_json::to_vec(&capped).unwrap().len();
        assert!(
            bytes <= MY_PRS_PAYLOAD_WARN_BYTES,
            "capped items must fit: {bytes} > {MY_PRS_PAYLOAD_WARN_BYTES}"
        );
        // Threads are stripped on overflow.
        assert!(
            capped.iter().any(|i| i.threads.is_empty()),
            "some threads should be stripped"
        );
    }

    /// Even after clearing every thread the payload may still exceed the soft
    /// target (e.g. many PRs with long titles). The function must not panic and
    /// must preserve every PR — cap is best-effort, not a hard constraint.
    #[test]
    fn cap_items_no_panic_when_still_over_target_after_stripping_all_threads() {
        // 200 items, each with a 3 KB title and no threads.
        // 200 × ~3 KB ≈ 600 KB, comfortably above MY_PRS_PAYLOAD_WARN_BYTES.
        let big_title = "A".repeat(3_000);
        let count = 200usize;
        let items: Vec<_> = (0..count)
            .map(|_| {
                let mut item = my_pr_item();
                item.title = big_title.clone();
                item.threads = Vec::new();
                item
            })
            .collect();
        let raw_bytes = serde_json::to_vec(&items).unwrap().len();
        assert!(
            raw_bytes > MY_PRS_PAYLOAD_WARN_BYTES,
            "pre-condition: items must already exceed the soft target ({raw_bytes} bytes)"
        );
        // cap_my_prs_items finds nothing to strip (no threads) but must still
        // return all items without panicking.
        let capped = cap_my_prs_items(items);
        assert_eq!(
            capped.len(),
            count,
            "no PRs lost: soft-target cap never drops items"
        );
    }

    #[test]
    fn my_prs_actions_in_allow_list_and_pr_gated() {
        use crate::remote::command::{
            is_allowed_action, is_pr_action, is_read_only_action, pr_action_permitted,
        };
        for a in ["my_prs_list", "my_prs_refresh"] {
            assert!(is_allowed_action(a), "{a} must be allow-listed");
            assert!(is_pr_action(a), "{a} must be a PR action");
            assert!(!pr_action_permitted(a, false), "{a} needs the pr flag");
            assert!(pr_action_permitted(a, true));
        }
        // my_prs_list is a read; my_prs_refresh is a command.
        assert!(
            is_read_only_action("my_prs_list"),
            "my_prs_list only reads the cache"
        );
        assert!(
            !is_read_only_action("my_prs_refresh"),
            "my_prs_refresh triggers a fetch"
        );
    }
}
