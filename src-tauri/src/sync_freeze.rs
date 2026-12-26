//! Device sync freeze: while a device sync applies, undoes or recovers its history, every Devdy
//! write to synced data waits, so nothing can interleave with it (SQLite, Keychain and file parts
//! alike).
//!
//! - The sync takes the freeze EXCLUSIVELY ([`exclusive`]): it first claims it (new writers then
//!   wait), then waits for the writers already running to finish — a command in flight delays the
//!   sync's start, never the other way round.
//! - Every write entry point takes the SHARED side ([`shared`]) for its whole duration (commands,
//!   Remote Control routes, broker, workers). It waits while frozen, at most [`SHARED_WAIT`], then
//!   fails with [`ERR_SYNC_IN_PROGRESS`]. Background workers use [`shared_wait`] (no bound).
//! - Holders are identified by their tokio task (the thread, outside a task, e.g. in `block_on`):
//!   the shared side is re-entrant (a gated fn calling another gated fn in the same task never
//!   waits), and the sync's own task passes every gate (it calls the gated `*_inner` fns while
//!   holding the freeze — no deadlock). Work a gated fn hands to ANOTHER task is not covered.
//!
//! Async-safe: the state lock is a short-lived std mutex never held across an `.await`; waiting
//! is on a [`Notify`].

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;
use tokio::time::Instant;

/// A gated write waited [`SHARED_WAIT`] for a device sync to finish.
pub const ERR_SYNC_IN_PROGRESS: &str = "sync_in_progress";
/// `{ "frozen": bool }`, emitted when a freeze starts / ends (the UI shows an overlay).
pub const FREEZE_EVENT: &str = "device-sync-freeze";
/// How long a gated write waits for a sync.
pub const SHARED_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Holder {
    Task(tokio::task::Id),
    Thread(std::thread::ThreadId),
}

fn me() -> Holder {
    tokio::task::try_id()
        .map(Holder::Task)
        .unwrap_or_else(|| Holder::Thread(std::thread::current().id()))
}

#[derive(Default)]
struct State {
    /// The sync holding the freeze (claimed: new shared holders wait).
    owner: Option<Holder>,
    /// Shared holders and how many nested holds each has.
    shared: HashMap<Holder, usize>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
static CHANGED: Notify = Notify::const_new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a device sync holds the freeze now.
pub fn is_frozen() -> bool {
    state().owner.is_some() || STUCK_FLAGS.load(Ordering::SeqCst) > 0
}

/// A held shared side; released on drop.
#[must_use = "the freeze is only held while the guard lives"]
pub struct Shared {
    /// `None`: the sync's own task (nothing counted).
    holder: Option<Holder>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        let Some(h) = self.holder else { return };
        let mut s = state();
        if let Some(n) = s.shared.get_mut(&h) {
            *n -= 1;
            if *n == 0 {
                s.shared.remove(&h);
            }
        }
        drop(s);
        CHANGED.notify_waiters();
    }
}

/// The shared side for a write: waits while a sync holds the freeze, at most [`SHARED_WAIT`].
pub async fn shared() -> Result<Shared, String> {
    acquire(Some(SHARED_WAIT)).await
}

/// [`shared`] without a time limit, for background workers (a sync always ends).
pub async fn shared_wait() -> Shared {
    acquire(None).await.expect("no limit, no timeout")
}

async fn acquire(limit: Option<Duration>) -> Result<Shared, String> {
    let h = me();
    let deadline = limit.map(|d| Instant::now() + d);
    loop {
        // Registered before checking, so a release between the check and the wait is not lost.
        let notified = CHANGED.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let mut s = state();
            if s.owner == Some(h) {
                return Ok(Shared { holder: None });
            }
            if let Some(n) = s.shared.get_mut(&h) {
                *n += 1;
                return Ok(Shared { holder: Some(h) });
            }
            if s.owner.is_none() {
                s.shared.insert(h, 1);
                return Ok(Shared { holder: Some(h) });
            }
        }
        match deadline {
            Some(d) => {
                if tokio::time::timeout_at(d, notified).await.is_err() {
                    return Err(ERR_SYNC_IN_PROGRESS.to_string());
                }
            }
            None => notified.await,
        }
    }
}

/// The held freeze of a device sync; released (and the UI told) on drop.
#[must_use = "the freeze is only held while the guard lives"]
pub struct Exclusive {
    app: Option<AppHandle>,
}

impl Drop for Exclusive {
    fn drop(&mut self) {
        state().owner = None;
        CHANGED.notify_waiters();
        if let Some(app) = &self.app {
            let _ = app.emit(FREEZE_EVENT, serde_json::json!({ "frozen": false }));
        }
    }
}

/// Take the freeze for a device sync (apply / undo / recovery): claim it, then wait for the
/// writes already running (at most `limit`, else `busy` and nothing held).
pub async fn exclusive(app: Option<&AppHandle>, limit: Duration) -> Result<Exclusive, String> {
    let h = me();
    let deadline = Instant::now() + limit;
    // 1. Claim it: from now on new shared holders wait.
    loop {
        let notified = CHANGED.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let mut s = state();
            if s.owner.is_none() {
                s.owner = Some(h);
                break;
            }
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            return Err("busy".to_string());
        }
    }
    let guard = Exclusive { app: app.cloned() };
    if let Some(app) = app {
        let _ = app.emit(FREEZE_EVENT, serde_json::json!({ "frozen": true }));
    }
    // 2. Let the writes in flight finish.
    loop {
        let notified = CHANGED.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if state().shared.keys().all(|k| *k == h) {
            return Ok(guard);
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            // Dropping the guard releases the claim.
            return Err("busy".to_string());
        }
    }
}

// ---- Cross-process: the sidecar-mcp server writes the database directly -------------------

/// Settings key set while a device sync holds the freeze, for the processes that write the
/// database themselves (sidecar-mcp): each of their writes reads it inside its own
/// `BEGIN IMMEDIATE` and is refused while it is set. Not a portable setting (never synced).
pub const PROCESS_FLAG_KEY: &str = "device_sync_frozen";

/// Backoff between attempts to clear the flag before the in-process freeze is released.
const CLEAR_BACKOFF_MS: [u64; 5] = [50, 100, 200, 400, 800];
/// Then, in the background, until it works.
const CLEAR_RETRY_EVERY: Duration = Duration::from_secs(2);

/// Flags whose clear failed and is being retried in the background: the other processes are
/// still refused, so the freeze is reported as on ([`is_frozen`], the UI event) until it works.
static STUCK_FLAGS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The flag one freeze set: its value is this freeze's own token, and clearing deletes only that
/// value — an old clear (late retry, cancelled sync) can never remove a newer sync's flag.
#[must_use = "the flag is cleared when this goes"]
pub struct ProcessFlag {
    db: Option<crate::db::Db>,
    token: String,
}

/// Set the flag. Call it only while holding [`exclusive`]: writing it takes the database's write
/// lock, so a sidecar write already in its transaction (files included) finishes before it
/// commits, and none starts after. Uses `db` (the app's main pool), never an item transaction.
pub async fn set_process_flag(db: &crate::db::Db) -> Result<ProcessFlag, String> {
    let token = serde_json::json!({
        "pid": std::process::id(),
        "started_at": chrono::Utc::now().to_rfc3339(),
        "token": uuid::Uuid::new_v4().to_string(),
    })
    .to_string();
    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(PROCESS_FLAG_KEY)
        .bind(&token)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(ProcessFlag {
        db: Some(db.clone()),
        token,
    })
}

/// Remove the flag, whoever set it — only at startup (one a crash left behind; nothing can hold
/// a freeze yet).
pub async fn clear_process_flag(db: &crate::db::Db) {
    if let Err(e) = sqlx::query("DELETE FROM settings WHERE key = ?")
        .bind(PROCESS_FLAG_KEY)
        .execute(db)
        .await
    {
        tracing::warn!(event = "device_sync_flag_clear_failed", error = %e);
    }
}

/// Delete the flag if it still is `token`'s.
async fn clear_own(db: &crate::db::Db, token: &str) -> Result<(), String> {
    sqlx::query("DELETE FROM settings WHERE key = ? AND value = ?")
        .bind(PROCESS_FLAG_KEY)
        .bind(token)
        .execute(db)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn emit_frozen(app: Option<&AppHandle>, frozen: bool) {
    if let Some(app) = app {
        let _ = app.emit(FREEZE_EVENT, serde_json::json!({ "frozen": frozen }));
    }
}

impl ProcessFlag {
    /// Clear it, retrying with backoff. Still failing: keep retrying in the background (logged;
    /// the freeze stays reported as on until it works). Returns whether it is cleared now.
    pub async fn clear(mut self, app: Option<&AppHandle>) -> bool {
        let Some(db) = self.db.take() else {
            return true;
        };
        let token = std::mem::take(&mut self.token);
        let mut last = String::new();
        for (i, ms) in std::iter::once(0).chain(CLEAR_BACKOFF_MS).enumerate() {
            if i > 0 {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            match clear_own(&db, &token).await {
                Ok(()) => return true,
                Err(e) => last = e,
            }
        }
        tracing::warn!(event = "device_sync_flag_clear_failed", error = %last, retrying = true);
        STUCK_FLAGS.fetch_add(1, Ordering::SeqCst);
        let app = app.cloned();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(CLEAR_RETRY_EVERY).await;
                match clear_own(&db, &token).await {
                    Ok(()) => break,
                    Err(e) => {
                        tracing::warn!(event = "device_sync_flag_clear_failed", error = %e, retrying = true)
                    }
                }
            }
            tracing::info!(event = "device_sync_flag_cleared_late");
            STUCK_FLAGS.fetch_sub(1, Ordering::SeqCst);
            if !is_frozen() {
                emit_frozen(app.as_ref(), false);
            }
        });
        false
    }
}

impl Drop for ProcessFlag {
    /// Only when the sync's future itself is dropped mid-way (cancelled): `frozen` clears it on
    /// every other path before releasing the freeze. The clear is conditional on this token, so
    /// running after a newer sync set its own flag is harmless.
    fn drop(&mut self) {
        if let Some(db) = self.db.take() {
            let token = std::mem::take(&mut self.token);
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move {
                    if let Err(e) = clear_own(&db, &token).await {
                        tracing::warn!(event = "device_sync_flag_clear_failed", error = %e);
                    }
                });
            }
        }
    }
}

/// Run a device sync operation under the freeze: in-process writers wait ([`exclusive`]) and
/// the other processes are refused (the flag), for exactly the duration of `op`. `op` runs in
/// this task, so it passes the in-process gates itself. The flag is cleared BEFORE the
/// in-process freeze is released — also when `op` panics (the panic is resumed after).
pub async fn frozen<T>(
    app: Option<&AppHandle>,
    db: &crate::db::Db,
    limit: Duration,
    op: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    use futures_util::FutureExt;
    let freeze = exclusive(app, limit).await?;
    let flag = set_process_flag(db).await?;
    let out = std::panic::AssertUnwindSafe(op).catch_unwind().await;
    let cleared = flag.clear(app).await;
    drop(freeze);
    if !cleared {
        // The other processes are still refused: keep the UI's banner up until it clears.
        emit_frozen(app, true);
    }
    match out {
        Ok(r) => r,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Whether a device sync holds the freeze (for a window opened during one).
#[tauri::command]
pub fn device_sync_frozen() -> bool {
    is_frozen()
}

/// Tests that take the process-wide freeze run one at a time.
#[cfg(test)]
pub(crate) static TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use super::TEST_SERIAL as SERIAL;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_write_waits_for_the_sync_and_then_goes_through() {
        let _serial = SERIAL.lock().await;
        let sync = exclusive(None, Duration::from_secs(5)).await.unwrap();
        assert!(is_frozen());
        let done = Arc::new(AtomicBool::new(false));
        let d = done.clone();
        let write = tokio::spawn(async move {
            let _g = shared().await.unwrap();
            d.store(true, Ordering::SeqCst);
        });
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !done.load(Ordering::SeqCst),
            "the write must wait while the sync runs"
        );
        drop(sync);
        write.await.unwrap();
        assert!(done.load(Ordering::SeqCst));
        assert!(!is_frozen());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_running_write_delays_the_sync_start() {
        let _serial = SERIAL.lock().await;
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
        let write = tokio::spawn(async move {
            let _g = shared().await.unwrap();
            started_tx.send(()).unwrap();
            let _ = rx.await;
            tokio::time::sleep(Duration::from_millis(150)).await;
        });
        started_rx.await.unwrap();
        let t0 = Instant::now();
        tx.send(()).unwrap();
        let sync = exclusive(None, Duration::from_secs(5)).await.unwrap();
        assert!(
            t0.elapsed() >= Duration::from_millis(140),
            "the sync waited for the write"
        );
        write.await.unwrap();
        drop(sync);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_sync_passes_its_own_gates_and_writers_are_reentrant() {
        let _serial = SERIAL.lock().await;
        let sync = exclusive(None, Duration::from_secs(5)).await.unwrap();
        // The sync's task calling a gated inner fn: no deadlock.
        let inner = tokio::time::timeout(Duration::from_secs(1), shared()).await;
        assert!(matches!(inner, Ok(Ok(_))));
        drop(sync);
        // Nested shared holds in one task while a sync claims the freeze: the inner one passes.
        let outer = shared().await.unwrap();
        let claimer =
            tokio::spawn(async { exclusive(None, Duration::from_secs(5)).await.map(drop) });
        tokio::time::sleep(Duration::from_millis(50)).await;
        let nested = tokio::time::timeout(Duration::from_secs(1), shared()).await;
        assert!(matches!(nested, Ok(Ok(_))), "re-entrant");
        drop(nested);
        drop(outer);
        claimer.await.unwrap().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_write_gives_up_after_its_limit() {
        let _serial = SERIAL.lock().await;
        let sync = exclusive(None, Duration::from_secs(5)).await.unwrap();
        let r = tokio::spawn(async { acquire(Some(Duration::from_millis(100))).await.map(drop) })
            .await
            .unwrap();
        assert_eq!(r, Err(ERR_SYNC_IN_PROGRESS.to_string()));
        drop(sync);
    }
}
