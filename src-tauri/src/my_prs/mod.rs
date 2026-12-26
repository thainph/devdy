//! "My PRs": the open PRs the user authored, with who approved, asked for
//! changes or commented.
//!
//! `fetch` reads them from GitHub for every account, `classify` turns each into
//! a [`MyPrItem`], `notify` reports new responses. The last result is cached in
//! memory and broadcast ([`UPDATED_EVENT`]); the PR Inbox poller
//! (`pr_inbox::start`) refreshes it on the same interval as the inbox.

mod classify;
mod fetch;
pub mod links;
mod notify;
mod types;

pub use types::*;

use crate::db::Db;
use crate::runs::RunRegistry;
use fetch::AccountFetch;
use links::PrRef;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};

/// Broadcast to every window with a [`CachedMyPrs`] after each fetch.
pub const UPDATED_EVENT: &str = "my-prs-updated";

struct Cached {
    list: CachedMyPrs,
    /// Each account's PRs as last read.
    by_account: fetch::Known,
    at: Instant,
}

#[derive(Default)]
struct MyPrsState {
    cache: Mutex<Option<Cached>>,
    /// Held for the whole fetch: one refresh at a time.
    refresh_lock: tokio::sync::Mutex<()>,
}

fn state() -> &'static MyPrsState {
    static S: OnceLock<MyPrsState> = OnceLock::new();
    S.get_or_init(MyPrsState::default)
}

/// The last fetched list; None before the first fetch.
pub fn cached() -> Option<CachedMyPrs> {
    state().cache.lock().ok()?.as_ref().map(|c| c.list.clone())
}

fn cached_at() -> Option<Instant> {
    state().cache.lock().ok()?.as_ref().map(|c| c.at)
}

pub fn is_refreshing() -> bool {
    state().refresh_lock.try_lock().is_err()
}

pub fn cache_age() -> Option<Duration> {
    cached_at().map(|at| at.elapsed())
}

/// Fetch the list, refresh the cache and broadcast it. `notify` shows a native
/// notification for new responses (the poller only); a refresh the user asked
/// for records them as seen — the list is on their screen.
///
/// Single flight: a call made while another fetch runs waits for it and
/// returns its result instead of fetching again.
pub async fn refresh(app: &AppHandle, db: &Db, notify: bool) -> Result<CachedMyPrs, String> {
    let since = |called| {
        cached_at()
            .filter(|at| *at >= called)
            .and_then(|_| cached())
    };
    single_flight(&state().refresh_lock, since, fetch_now(app, db, notify)).await
}

/// Run `fetch` unless another call holds `lock`: then wait for it and return
/// what it got (`cached_since` this call began), fetching only if it failed.
async fn single_flight<T, E>(
    lock: &tokio::sync::Mutex<()>,
    cached_since: impl Fn(Instant) -> Option<T>,
    fetch: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let called = Instant::now();
    let _guard = match lock.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            let guard = lock.lock().await;
            if let Some(list) = cached_since(called) {
                return Ok(list);
            }
            guard
        }
    };
    fetch.await
}

async fn fetch_now(app: &AppHandle, db: &Db, notify: bool) -> Result<CachedMyPrs, String> {
    let st = state();
    // Same format as GitHub's times: the notifier compares them.
    let began = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let known = st
        .cache
        .lock()
        .ok()
        .and_then(|c| c.as_ref().map(|c| c.by_account.clone()))
        .unwrap_or_default();
    let fetched = fetch::fetch_all(db, &known).await?;

    let list = CachedMyPrs {
        items: merge(&fetched),
        errors: fetched
            .iter()
            .filter_map(|f| {
                Some(MyPrsError {
                    account_label: f.account_label.clone(),
                    message: f.error.clone()?,
                })
            })
            .collect(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
    };
    let by_account = fetched
        .iter()
        .map(|f| {
            (
                f.account_id.clone(),
                f.prs.iter().flatten().chain(&f.kept).cloned().collect(),
            )
        })
        .collect();
    if let Ok(mut cache) = st.cache.lock() {
        *cache = Some(Cached {
            list: list.clone(),
            by_account,
            at: Instant::now(),
        });
    }
    links::link_branches(db, &list.items).await;
    let list = with_sessions(app, db, list).await;
    let _ = app.emit(UPDATED_EVENT, &list);

    let seen: Vec<notify::Fetched> = fetched
        .iter()
        .map(|f| notify::Fetched {
            account: &f.account_id,
            prs: f.prs.as_deref(),
            partial: f.error.is_some(),
        })
        .collect();
    match notify::take_new(db, &seen, &began).await {
        Ok(events) if notify => notify::show(app, db, events).await,
        Ok(_) => {}
        Err(e) => tracing::warn!(event = "my_prs_seen_failed", error = %e),
    }
    Ok(list)
}

/// All accounts' PRs, newest first, each once: as just read when any account
/// (the same GitHub user may be linked twice) could.
fn merge(fetched: &[AccountFetch]) -> Vec<MyPrItem> {
    let mut keys = HashSet::new();
    let mut items: Vec<MyPrItem> = fetched
        .iter()
        .flat_map(|f| f.prs.iter().flatten())
        .chain(fetched.iter().flat_map(|f| &f.kept))
        .filter(|p| keys.insert(p.item.key.as_str()))
        .map(|p| p.item.clone())
        .collect();
    items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    items
}

/// `list` with each PR's linked session (live status). The cache itself never
/// holds sessions: they change with every run.
async fn with_sessions(app: &AppHandle, db: &Db, mut list: CachedMyPrs) -> CachedMyPrs {
    if let Some(registry) = app.try_state::<RunRegistry>() {
        links::attach_sessions(db, registry.inner(), &mut list.items).await;
    }
    list
}

#[tauri::command]
pub async fn get_cached_my_prs(
    app: AppHandle,
    db: State<'_, Db>,
) -> Result<Option<CachedMyPrs>, String> {
    Ok(match cached() {
        Some(list) => Some(with_sessions(&app, db.inner(), list).await),
        None => None,
    })
}

#[tauri::command]
pub async fn refresh_my_prs(app: AppHandle, db: State<'_, Db>) -> Result<CachedMyPrs, String> {
    let list = refresh(&app, db.inner(), false).await?;
    Ok(with_sessions(&app, db.inner(), list).await)
}

/// Every session linked to the PR, most relevant first (live status).
#[tauri::command]
pub async fn my_pr_sessions(
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    owner: String,
    repo: String,
    number: u64,
) -> Result<Vec<MyPrSession>, String> {
    let list = links::sessions(db.inner(), &PrRef::new(&owner, &repo, number)).await?;
    Ok(links::with_live_status(registry.inner(), list).await)
}

/// Link a session to the PR by hand; it becomes the PR's session.
#[tauri::command]
pub async fn my_pr_link_session(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    owner: String,
    repo: String,
    number: u64,
) -> Result<(), String> {
    links::link_manual(db.inner(), &run_id, &PrRef::new(&owner, &repo, number)).await?;
    announce(&app, db.inner()).await;
    Ok(())
}

#[tauri::command]
pub async fn my_pr_unlink_session(
    app: AppHandle,
    db: State<'_, Db>,
    run_id: String,
    owner: String,
    repo: String,
    number: u64,
) -> Result<(), String> {
    links::unlink(db.inner(), &run_id, &PrRef::new(&owner, &repo, number)).await?;
    announce(&app, db.inner()).await;
    Ok(())
}

/// The session "Address feedback" went to.
#[derive(Debug, serde::Serialize)]
pub struct AddressedFeedback {
    pub run_id: String,
    pub project_id: String,
    /// False: a new session was started for it.
    pub resumed: bool,
}

/// Error of [`my_pr_address_feedback`] while another call handles the same PR
/// (another window clicked too): the UI shows nothing.
pub const ADDRESS_BUSY: &str = "my_pr_busy";

/// PRs whose "Address feedback" is under way in this process.
fn addressing() -> &'static Mutex<HashSet<String>> {
    static S: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Holds a PR in [`addressing`] until dropped.
struct AddressGuard(String);

impl AddressGuard {
    fn take(key: &str) -> Option<AddressGuard> {
        let mut set = addressing().lock().ok()?;
        set.insert(key.to_string())
            .then(|| AddressGuard(key.to_string()))
    }
}

impl Drop for AddressGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = addressing().lock() {
            set.remove(&self.0);
        }
    }
}

/// What the linked session (if any) allows.
#[derive(Debug, Clone, PartialEq)]
struct LinkedRun {
    run_id: String,
    project_id: String,
    /// Effective status (live wins).
    status: String,
    /// The engine's session id was captured (a resume needs it).
    has_session_id: bool,
    /// Its working directory still exists (a worktree may be gone).
    cwd_exists: bool,
}

#[derive(Debug, PartialEq)]
enum FeedbackPlan {
    /// Running: the user opens it instead.
    Busy,
    /// Never started: its first turn takes the feedback.
    StartLinked,
    Resume,
    /// No session that can take it: a new `pr_fix` run.
    NewRun,
}

fn feedback_plan(linked: Option<&LinkedRun>) -> FeedbackPlan {
    match linked {
        None => FeedbackPlan::NewRun,
        Some(r) if r.status == "running" => FeedbackPlan::Busy,
        Some(r) if !r.cwd_exists => FeedbackPlan::NewRun,
        Some(r) if r.status == "fetched" => FeedbackPlan::StartLinked,
        Some(r) if !r.has_session_id => FeedbackPlan::NewRun,
        Some(_) => FeedbackPlan::Resume,
    }
}

/// A resume refused for good (no session id, worktree gone): a new run
/// takes the feedback instead.
fn unresumable(error: &str) -> bool {
    error.starts_with("worktree_gone") || error.starts_with("This run has no captured session id")
}

async fn linked_run(
    db: &Db,
    registry: &RunRegistry,
    pr: &PrRef,
) -> Result<Option<LinkedRun>, String> {
    use sqlx::Row;
    let list = links::sessions(db, pr).await?;
    let Some(s) = links::with_live_status(registry, list)
        .await
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let row = sqlx::query(
        "SELECT r.session_id, p.path AS project_path, COALESCE(r.worktree_path, p.path) AS run_cwd
         FROM runs r JOIN projects p ON p.id = r.project_id WHERE r.id = ?",
    )
    .bind(&s.run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    let (project_path, cwd): (String, String) = (row.get("project_path"), row.get("run_cwd"));
    Ok(Some(LinkedRun {
        run_id: s.run_id,
        project_id: s.project_id,
        status: s.status,
        has_session_id: row
            .get::<Option<String>, _>("session_id")
            .is_some_and(|id| !id.is_empty()),
        cwd_exists: cwd == project_path || std::path::Path::new(&cwd).is_dir(),
    }))
}

/// Ask a session to address the PR's review feedback: the linked one (resumed
/// with the feedback as its next message), else — none linked, or it can't be
/// resumed (no session id, worktree gone) — a new `pr_fix` run in the project
/// tracking the repo, with the PR fetched into its task file like a PR review,
/// pinned to the GitHub account the PR was read with and linked as `manual`
/// (which unlinks the old one).
#[tauri::command]
pub async fn my_pr_address_feedback(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    owner: String,
    repo: String,
    number: u64,
) -> Result<AddressedFeedback, String> {
    let pr = PrRef::new(&owner, &repo, number);
    let key = format!("{}/{}#{}", pr.owner, pr.repo, pr.number);
    let _guard = AddressGuard::take(&key).ok_or_else(|| ADDRESS_BUSY.to_string())?;
    let item = cached()
        .and_then(|c| c.items.into_iter().find(|i| i.key == key))
        .ok_or_else(|| format!("{key} is not in the My PRs list — refresh it first"))?;
    let prompt = links::feedback_prompt(&item);
    let (db, registry) = (db.inner(), registry.inner());
    let linked = linked_run(db, registry, &pr).await?;

    let done = match (feedback_plan(linked.as_ref()), linked) {
        (FeedbackPlan::Busy, _) => {
            return Err("The linked session is running — open it instead".to_string())
        }
        (FeedbackPlan::StartLinked, Some(run)) => {
            start(&app, db, registry, &run.run_id, prompt).await?;
            AddressedFeedback {
                run_id: run.run_id,
                project_id: run.project_id,
                resumed: true,
            }
        }
        (FeedbackPlan::Resume, Some(run)) => {
            match resume_with(&app, db, registry, &run.run_id, prompt.clone()).await {
                Ok(()) => AddressedFeedback {
                    run_id: run.run_id,
                    project_id: run.project_id,
                    resumed: true,
                },
                Err(e) if unresumable(&e) => {
                    new_fix_run(&app, db, registry, &item, &pr, prompt).await?
                }
                Err(e) => return Err(e),
            }
        }
        _ => new_fix_run(&app, db, registry, &item, &pr, prompt).await?,
    };
    announce(&app, db).await;
    Ok(done)
}

/// Resume `run_id` and send it `prompt` (the Conductor's follow-up path).
async fn resume_with(
    app: &AppHandle,
    db: &Db,
    registry: &RunRegistry,
    run_id: &str,
    prompt: String,
) -> Result<(), String> {
    crate::commands::runs::resume_run_with(
        app.clone(),
        app.state::<Db>(),
        app.state::<RunRegistry>(),
        run_id.to_string(),
        None,
        None,
        true,
    )
    .await?;
    crate::commands::runs::send_user_message_inner(
        app,
        db,
        registry,
        crate::commands::runs::SendUserMessagePayload {
            run_id: run_id.to_string(),
            content: prompt,
            images: Vec::new(),
            override_budget: false,
            resume_permission_mode: None,
        },
        true,
    )
    .await?;
    crate::remote::live_lists::emit_runs_changed(app);
    Ok(())
}

/// A new `pr_fix` run for the PR, linked as `manual`, started with `prompt`.
async fn new_fix_run(
    app: &AppHandle,
    db: &Db,
    registry: &RunRegistry,
    item: &MyPrItem,
    pr: &PrRef,
    prompt: String,
) -> Result<AddressedFeedback, String> {
    let (project_id, repo_id) = mapped_repo(db, pr)
        .await?
        .ok_or_else(|| format!("No devdy project tracks {}/{}", item.owner, item.repo))?;
    let run = crate::commands::github::fetch_pr_run(
        db,
        crate::commands::github::PR_FIX_RUN,
        project_id.clone(),
        repo_id,
        item.number,
        None,
        Some(true),
        Some(format!("Address feedback · #{}", item.number)),
        item.account_id.clone(),
    )
    .await?;
    links::link_manual(db, &run.id, pr).await?;
    start(app, db, registry, &run.id, prompt).await?;
    Ok(AddressedFeedback {
        run_id: run.id,
        project_id,
        resumed: false,
    })
}

/// Broadcast the cached list with its sessions again, after a link changed
/// (a run created a PR, a session was linked / unlinked / started), so every
/// window's rows follow without waiting for the next poll.
pub async fn announce(app: &AppHandle, db: &Db) {
    if let Some(list) = cached() {
        let list = with_sessions(app, db, list).await;
        let _ = app.emit(UPDATED_EVENT, &list);
    }
}

/// Start a run whose first turn is `prompt` (the shared start path).
async fn start(
    app: &AppHandle,
    db: &Db,
    registry: &RunRegistry,
    run_id: &str,
    prompt: String,
) -> Result<(), String> {
    crate::commands::runs::start_run_inner(
        app.clone(),
        db.clone(),
        registry.clone(),
        crate::commands::runs::StartRunPayload {
            run_id: run_id.to_string(),
            permission_mode_override: None,
            prompt_override: Some(prompt),
            images: Vec::new(),
            override_budget: false,
            append_system_prompt: None,
            conductor_token: None,
        },
    )
    .await
}

/// (project id, repo id) of the first devdy repo tracking the PR's repo.
async fn mapped_repo(db: &Db, pr: &PrRef) -> Result<Option<(String, String)>, String> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT id, project_id FROM repos
         WHERE lower(github_owner) = ? AND lower(github_repo) = ?
         ORDER BY created_at ASC LIMIT 1",
    )
    .bind(&pr.owner)
    .bind(&pr.repo)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(row.map(|r| (r.get("project_id"), r.get("id"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fetched(id: &str, prs: Option<&[(u64, &str)]>, kept: &[(u64, &str)]) -> AccountFetch {
        let parse = |prs: &[(u64, &str)]| {
            prs.iter()
                .map(|(n, updated_at)| {
                    let node = serde_json::json!({
                        "number": n, "updatedAt": updated_at, "repository": { "nameWithOwner": "org/repo" },
                    });
                    classify::parse_pr(&node, &HashSet::new(), "A").unwrap()
                })
                .collect()
        };
        AccountFetch {
            account_id: id.into(),
            account_label: id.to_uppercase(),
            prs: prs.map(parse),
            kept: parse(kept),
            error: None,
        }
    }

    fn linked(status: &str, has_session_id: bool, cwd_exists: bool) -> LinkedRun {
        LinkedRun {
            run_id: "r".into(),
            project_id: "p".into(),
            status: status.into(),
            has_session_id,
            cwd_exists,
        }
    }

    #[test]
    fn feedback_goes_to_a_session_that_can_take_it() {
        use FeedbackPlan::*;
        assert_eq!(feedback_plan(None), NewRun);
        assert_eq!(feedback_plan(Some(&linked("done", true, true))), Resume);
        assert_eq!(feedback_plan(Some(&linked("running", true, true))), Busy);
        assert_eq!(
            feedback_plan(Some(&linked("fetched", false, true))),
            StartLinked
        );
        // Stopped before the engine said hello, or its worktree is gone: a resume
        // would be refused every time.
        assert_eq!(
            feedback_plan(Some(&linked("cancelled", false, true))),
            NewRun
        );
        assert_eq!(feedback_plan(Some(&linked("failed", false, true))), NewRun);
        assert_eq!(feedback_plan(Some(&linked("done", true, false))), NewRun);
        assert_eq!(
            feedback_plan(Some(&linked("fetched", false, false))),
            NewRun
        );
        assert!(unresumable(
            "worktree_gone: this session's worktree no longer exists (/x)"
        ));
        assert!(unresumable(
            "This run has no captured session id — cannot resume"
        ));
        assert!(!unresumable("Budget exceeded"));
    }

    #[test]
    fn one_address_feedback_per_pr_at_a_time() {
        let first = AddressGuard::take("acme/web#1").expect("free");
        assert!(AddressGuard::take("acme/web#1").is_none(), "busy");
        assert!(
            AddressGuard::take("acme/web#2").is_some(),
            "another PR is independent"
        );
        drop(first);
        assert!(
            AddressGuard::take("acme/web#1").is_some(),
            "released on drop"
        );
    }

    #[test]
    fn a_shared_pr_is_listed_once_as_just_fetched() {
        let now = [
            fetched("a", None, &[(1, "1"), (3, "3")]),
            fetched("b", Some(&[(1, "5"), (2, "9")]), &[]),
        ];
        let got: Vec<_> = merge(&now)
            .into_iter()
            .map(|i| (i.number, i.updated_at))
            .collect();
        assert_eq!(
            got,
            [
                (2, "9".to_string()),
                (1, "5".to_string()),
                (3, "3".to_string())
            ]
        );
    }

    #[tokio::test]
    async fn a_refresh_during_another_shares_its_result() {
        use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
        for (first_ok, fetches) in [(true, 1), (false, 2)] {
            let lock = tokio::sync::Mutex::new(());
            let (count, cache) = (AtomicU32::new(0), Mutex::new(None::<(Instant, u32)>));
            let since = |called| {
                cache
                    .lock()
                    .unwrap()
                    .filter(|(at, _)| *at >= called)
                    .map(|(_, n)| n)
            };
            let fetch = || async {
                let n = count.fetch_add(1, SeqCst) + 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
                if n == 1 && !first_ok {
                    return Err("boom");
                }
                *cache.lock().unwrap() = Some((Instant::now(), n));
                Ok(n)
            };
            let (a, b) = tokio::join!(
                single_flight(&lock, since, fetch()),
                single_flight(&lock, since, fetch())
            );
            assert_eq!(count.load(SeqCst), fetches);
            assert_eq!(
                (a, b),
                (if first_ok { Ok(1) } else { Err("boom") }, Ok(fetches))
            );
            // Asked for later: fetched again.
            assert_eq!(single_flight(&lock, since, fetch()).await, Ok(fetches + 1));
        }
    }
}
