//! "My PRs": the open PRs the user authored, with who approved, asked for
//! changes or commented.
//!
//! `fetch` reads them from GitHub for every account, `classify` turns each into
//! a [`MyPrItem`], `notify` reports new responses. The last result is cached in
//! memory and broadcast ([`UPDATED_EVENT`]); the PR Inbox poller
//! (`pr_inbox::start`) refreshes it on the same interval as the inbox.

mod classify;
mod fetch;
mod notify;
mod types;

pub use types::*;

use crate::db::Db;
use fetch::AccountFetch;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};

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
    let since = |called| cached_at().filter(|at| *at >= called).and_then(|_| cached());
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
    let known = st.cache.lock().ok().and_then(|c| c.as_ref().map(|c| c.by_account.clone())).unwrap_or_default();
    let fetched = fetch::fetch_all(db, &known).await?;

    let list = CachedMyPrs {
        items: merge(&fetched),
        errors: fetched
            .iter()
            .filter_map(|f| {
                Some(MyPrsError { account_label: f.account_label.clone(), message: f.error.clone()? })
            })
            .collect(),
        fetched_at: chrono::Utc::now().to_rfc3339(),
    };
    let by_account = fetched
        .iter()
        .map(|f| (f.account_id.clone(), f.prs.iter().flatten().chain(&f.kept).cloned().collect()))
        .collect();
    if let Ok(mut cache) = st.cache.lock() {
        *cache = Some(Cached { list: list.clone(), by_account, at: Instant::now() });
    }
    let _ = app.emit(UPDATED_EVENT, &list);

    let seen: Vec<notify::Fetched> = fetched
        .iter()
        .map(|f| notify::Fetched { account: &f.account_id, prs: f.prs.as_deref(), partial: f.error.is_some() })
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

#[tauri::command]
pub fn get_cached_my_prs() -> Option<CachedMyPrs> {
    cached()
}

#[tauri::command]
pub async fn refresh_my_prs(app: AppHandle, db: State<'_, Db>) -> Result<CachedMyPrs, String> {
    refresh(&app, db.inner(), false).await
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

    #[test]
    fn a_shared_pr_is_listed_once_as_just_fetched() {
        let now = [fetched("a", None, &[(1, "1"), (3, "3")]), fetched("b", Some(&[(1, "5"), (2, "9")]), &[])];
        let got: Vec<_> = merge(&now).into_iter().map(|i| (i.number, i.updated_at)).collect();
        assert_eq!(got, [(2, "9".to_string()), (1, "5".to_string()), (3, "3".to_string())]);
    }

    #[tokio::test]
    async fn a_refresh_during_another_shares_its_result() {
        use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
        for (first_ok, fetches) in [(true, 1), (false, 2)] {
            let lock = tokio::sync::Mutex::new(());
            let (count, cache) = (AtomicU32::new(0), Mutex::new(None::<(Instant, u32)>));
            let since = |called| cache.lock().unwrap().filter(|(at, _)| *at >= called).map(|(_, n)| n);
            let fetch = || async {
                let n = count.fetch_add(1, SeqCst) + 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
                if n == 1 && !first_ok {
                    return Err("boom");
                }
                *cache.lock().unwrap() = Some((Instant::now(), n));
                Ok(n)
            };
            let (a, b) =
                tokio::join!(single_flight(&lock, since, fetch()), single_flight(&lock, since, fetch()));
            assert_eq!(count.load(SeqCst), fetches);
            assert_eq!((a, b), (if first_ok { Ok(1) } else { Err("boom") }, Ok(fetches)));
            // Asked for later: fetched again.
            assert_eq!(single_flight(&lock, since, fetch()).await, Ok(fetches + 1));
        }
    }
}
