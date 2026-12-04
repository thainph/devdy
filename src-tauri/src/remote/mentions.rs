//! Remote Control GitHub Mentions: browsing the user's GitHub mentions and
//! starting a "Check with AI" session for one.
//!
//! Only reached for a Controller that advertised
//! [`FEATURE_MENTIONS`](crate::remote::protocol::FEATURE_MENTIONS) — the
//! gate lives in [`crate::remote::handler::handle`]. The list is the Host's
//! mention cache (`crate::github_mentions`), and `mention_check_start` takes
//! the same steps as the desktop's "Check with AI" button.
//!
//! The phone names a mention by its `key` only. Project, repo and account are
//! looked up in the cache, so a Controller can only act on what the cache
//! actually lists.

use crate::github_mentions::{self, MentionItem};
use crate::remote::audit;
use crate::remote::command::RejectReason;
use crate::remote::focus::error_code;
use crate::remote::handler::{accept, command_ack, command_ack_for, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, MentionWire, StreamPayload};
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
    flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok().map(|_| Slot::Refresh(flag))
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
    }
}

/// Build the `Mentions` stream payload from the cache (or a pre-first-fetch
/// empty state).
pub fn mentions_payload(
    cached: Option<github_mentions::CachedMentions>,
    refreshing: bool,
    error: Option<String>,
) -> StreamPayload {
    let (items, failed_accounts, fetched_at) = match cached {
        Some(c) => (
            c.result.items.iter().map(to_wire).collect(),
            c.result.errors.iter().map(|e| e.account_label.clone()).collect(),
            Some(c.fetched_at),
        ),
        None => (Vec::new(), Vec::new(), None),
    };
    StreamPayload::Mentions { items, fetched_at, refreshing, failed_accounts, error }
}

async fn send_mentions(ctx: &HandlerCtx, refreshing: bool, error: Option<&str>) {
    let payload = mentions_payload(
        github_mentions::get_cached_github_mentions(),
        refreshing,
        error.map(str::to_string),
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
    let listener = ctx.app.listen_any(github_mentions::UPDATED_EVENT, move |_| {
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

/// Log the full error locally, keep only its code on the wire.
fn failed(e: String) -> Failure {
    tracing::debug!(event = "remote_mention_action_failed", error = %e);
    Failure::Failed(error_code(&e).to_string())
}

type MentionResult = Result<Option<String>, Failure>;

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
        _ => finish(ctx, cmd, Err(Failure::Rejected(RejectReason::NotAllowed))).await,
    }
}

async fn finish(ctx: &HandlerCtx, cmd: &CmdPayload, result: MentionResult) {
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

/// Send the cached mention list immediately. `mentions_refresh` (`force`)
/// fetches behind it; a plain list only when the cache is stale. Either way at
/// most one fetch runs at a time — a list never fans out refreshes (the result
/// is pushed live by `start_live_mentions`).
async fn list(ctx: &Arc<HandlerCtx>, force: bool) -> MentionResult {
    let wanted = force || github_mentions::cache_age().is_none_or(|a| a > STALE_AFTER);
    let slot = if wanted { begin_refresh(&REFRESHING) } else { None };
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
    Ok(None)
}

/// The cached mention item named by `cmd.item_id`.
fn cached_mention(cmd: &CmdPayload) -> Result<MentionItem, Failure> {
    let key = cmd.item_id.as_deref().map(str::trim).filter(|k| !k.is_empty()).ok_or(RejectReason::Malformed)?;
    github_mentions::cached_items().into_iter().find(|i| i.key == key).ok_or(RejectReason::NotFound.into())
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
        return Ok(Some(run_id));
    }
    // As on the desktop, only an issue or a PR can be checked.
    if item.kind != "PullRequest" && item.kind != "Issue" {
        return Err(Failure::Failed("unavailable".into()));
    }
    let (Some(project_id), Some(repo_id)) = (item.project_id.clone(), item.repo_id.clone()) else {
        return Err(Failure::Failed("not_mapped".into()));
    };
    let number = item.number.ok_or_else(|| Failure::Failed("no_number".into()))?;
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
    let goal = github_mentions::check_goal(&github_mentions::check_prompt(&ctx.db).await.map_err(failed)?, &item);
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
        None,
        None,
    )
    .await
    .map_err(failed)?;

    github_mentions::link_run(&ctx.app, &ctx.db, item.key.clone(), run_id.clone())
        .await
        .map_err(failed)?;
    crate::remote::live_lists::emit_runs_changed(&ctx.app);
    Ok(Some(run_id))
}

/// Dismiss a mention from the cache (mirrors the desktop dismiss button).
async fn dismiss(ctx: &HandlerCtx, cmd: &CmdPayload) -> MentionResult {
    let key = cmd.item_id.as_deref().map(str::trim).filter(|k| !k.is_empty()).ok_or(RejectReason::Malformed)?;
    crate::github_mentions::dismiss_github_mention(
        ctx.app.clone(),
        ctx.app.state::<crate::db::Db>(),
        key.to_string(),
    )
    .await
    .map_err(failed)?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_refresh_at_a_time() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let first = begin_refresh(&FLAG).expect("first refresh runs");
        assert!(begin_refresh(&FLAG).is_none(), "a second one does not fan out");
        drop(first);
        assert!(begin_refresh(&FLAG).is_some(), "free again once it ended");
    }

    #[test]
    fn one_check_start_per_mention() {
        static KEYS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        let a = begin_check(&KEYS, "o/r#1").expect("first start");
        assert!(begin_check(&KEYS, "o/r#1").is_none(), "a concurrent start is refused");
        let b = begin_check(&KEYS, "o/r#2");
        assert!(b.is_some(), "other mentions are independent");
        drop(a);
        assert!(begin_check(&KEYS, "o/r#1").is_some(), "released when the start ends");
    }

    #[test]
    fn mention_wire_payload_shape() {
        let p = mentions_payload(None, false, None);
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["kind"], "mentions");
        assert_eq!(v["refreshing"], false);
        assert!(v["items"].is_array());
    }

    #[test]
    fn mention_wire_payload_refreshing() {
        let p = mentions_payload(None, true, None);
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
        };
        let v = serde_json::to_value(&item).unwrap();
        // No account_id or repo_id on the wire (the phone names by key only).
        assert!(v.get("account_id").is_none());
        assert!(v.get("repo_id").is_none());
        assert_eq!(v["key"], "k");
        assert_eq!(v["kind"], "PullRequest");
    }
}
