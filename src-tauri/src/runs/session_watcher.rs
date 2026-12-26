//! Live mirroring of the shared Claude/Codex transcript stores into Devdy.
//!
//! Both engines persist conversations to a store their CLIs / VS Code extensions
//! also write — Claude at `~/.claude/projects/<encoded-cwd>/<session-id>.jsonl`,
//! Codex at `~/.codex/sessions/<date>/rollout-<ts>-<thread-id>.jsonl` (and
//! each managed account's `<CODEX_HOME>/sessions`). This
//! watcher tails both so anything done OUTSIDE Devdy (a new session, or more
//! turns added to one Devdy started) shows up without a manual refresh.
//!
//! On a debounced change it maps the file back to a project and upserts the
//! session into Devdy's run/log/usage model (converting only what was appended),
//! then — when the run's log or usage actually changed — emits
//! `sessions:changed` so the UI refetches the run list and reloads the open
//! run. Live runs are left untouched: Devdy's own running sessions write to these stores too (so they
//! fire constantly), and are skipped by one cheap query before any file or
//! project work.

use crate::commands::codex_sessions::{
    codex_account_for_rollout, rollout_meta_cached, tail_rate_limits, thread_id_from_rollout_name,
    upsert_codex_session_file, RateLimitTail,
};
use crate::commands::sessions::{
    blocking, encode_project_dir, upsert_claude_session_file, SyncOutcome,
};
use sqlx::{Pool, Sqlite};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// Coalesce the burst of events the engines emit while appending to a transcript.
const DEBOUNCE: Duration = Duration::from_millis(400);

/// Fewest seconds between two passes over the same transcript while a Devdy
/// window has focus. A pass converts what was appended and updates the run's
/// log, and an external session appends every few hundred ms; changes inside
/// the window fold into one trailing pass, so the final state is still mirrored.
const MIN_RESYNC: Duration = Duration::from_millis(2500);

/// [`MIN_RESYNC`] while no Devdy window has focus: nobody is watching the run
/// list, so batch harder. Coming back into focus picks up the latest state on
/// the next pass (and opening a run syncs it first, see `get_run_log`).
const MIN_RESYNC_UNFOCUSED: Duration = Duration::from_secs(10);

/// Whether a Devdy window has focus, fed by the window `Focused` events.
static APP_FOCUSED: AtomicBool = AtomicBool::new(true);

/// Record a window focus change. With several windows, focus moving between
/// them reports the old window's `false` before the new one's `true`.
pub fn set_app_focused(focused: bool) {
    APP_FOCUSED.store(focused, Ordering::Relaxed);
}

fn min_resync() -> Duration {
    if APP_FOCUSED.load(Ordering::Relaxed) {
        MIN_RESYNC
    } else {
        MIN_RESYNC_UNFOCUSED
    }
}

/// Start watching the Claude and Codex transcript stores for changes. Spawns a
/// background thread that owns the OS watcher and a batching loop; returns
/// immediately. A failure to set up the watcher is logged and otherwise ignored
/// (the on-focus / project-open reconcile paths still keep Devdy in sync).
pub fn start(db: Pool<Sqlite>, app: AppHandle) {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let home = PathBuf::from(home);

    // The setup reads the DB (account config dirs, Codex homes): done on the
    // watcher's own thread, so app setup never blocks on it.
    std::thread::spawn(move || {
        use notify::{RecursiveMode, Watcher};

        let mut roots = vec![
            home.join(".claude").join("projects"),
            home.join(".codex").join("sessions"),
        ];
        // Also watch every managed Claude account's transcript store, so external
        // CLI/VS Code sessions run under a multi-account profile mirror in live too
        // (AC-011). Accounts added later are still picked up by the on-open reconcile.
        for cfg in tauri::async_runtime::block_on(
            crate::commands::claude_accounts::account_config_dirs(&db),
        ) {
            roots.push(PathBuf::from(cfg).join("projects"));
        }
        // Managed Codex accounts' rollout stores (their own CODEX_HOME) are
        // watched separately and follow account creates / deletes
        // ([`refresh_codex_watch`]). This also primes the account list
        // `codex_account_for_rollout` reads.
        let codex_homes = tauri::async_runtime::block_on(async {
            crate::commands::codex_sessions::codex_sessions_roots(&db).await;
            crate::commands::codex_accounts::account_codex_homes(&db).await
        });

        let (tx, rx) = std::sync::mpsc::channel();
        let rescan = tx.clone();
        let mut watcher = match notify::recommended_watcher(move |res| {
            let _ = tx.send(res);
        }) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("[session_watcher] failed to create watcher: {e}");
                return;
            }
        };
        for root in &roots {
            if root.is_dir() {
                if let Err(e) = watcher.watch(root, RecursiveMode::Recursive) {
                    eprintln!("[session_watcher] failed to watch {}: {e}", root.display());
                }
            }
        }

        // Kept alive (and reachable for account changes) in CODEX_WATCH.
        {
            let mut st = codex_watch().lock().unwrap_or_else(|e| e.into_inner());
            st.watcher = Some(watcher);
            st.rescan = Some(rescan);
        }
        apply_codex_watches(desired_codex_watches(&codex_homes));
        let in_flight: InFlight = Arc::default();

        loop {
            // Block until something changes, then drain a short debounce window
            // so a flurry of line-appends becomes one reconcile per file.
            let first = match rx.recv() {
                Ok(ev) => ev,
                Err(_) => break, // sender dropped — app shutting down
            };
            let mut files: HashSet<PathBuf> = HashSet::new();
            let mut new_store = new_codex_store(&first);
            collect(first, &mut files);
            let deadline = std::time::Instant::now() + DEBOUNCE;
            while let Ok(ev) =
                rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            {
                new_store |= new_codex_store(&ev);
                collect(ev, &mut files);
            }
            // An account's `sessions/` just appeared: watch it recursively now.
            if new_store {
                refresh_codex_watch(db.clone());
            }

            for path in files {
                // At most one pass per file at a time (and per MIN_RESYNC): a
                // change landing while a pass runs only marks it dirty, and that
                // pass reruns once.
                {
                    let mut map = in_flight.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(dirty) = map.get_mut(&path) {
                        *dirty = true;
                        continue;
                    }
                    map.insert(path.clone(), false);
                }
                let db = db.clone();
                let app = app.clone();
                let in_flight = in_flight.clone();
                tauri::async_runtime::spawn(async move {
                    let mut guard = ReleaseOnPanic {
                        in_flight: &in_flight,
                        path: &path,
                        armed: true,
                    };
                    loop {
                        let started = std::time::Instant::now();
                        handle_change(&db, &app, &path).await;
                        // Keep the path claimed for the rest of the resync
                        // window: changes meanwhile only mark it dirty
                        // (trailing pass).
                        tokio::time::sleep(min_resync().saturating_sub(started.elapsed())).await;
                        if !take_rerun(&in_flight, &path) {
                            break;
                        }
                    }
                    guard.armed = false;
                });
            }
        }
    });
}

/// The OS watcher and the managed Codex account paths it watches: an
/// account's `sessions/` (recursive), or — until that exists — its home
/// (non-recursive, to notice `sessions/` appearing).
#[derive(Default)]
struct CodexWatch {
    watcher: Option<notify::RecommendedWatcher>,
    watched: Vec<(PathBuf, bool)>,
    /// Feeds synthetic events into the watcher loop (see [`apply_codex_watches`]).
    rescan: Option<std::sync::mpsc::Sender<notify::Result<notify::Event>>>,
}

fn codex_watch() -> &'static Mutex<CodexWatch> {
    static WATCH: OnceLock<Mutex<CodexWatch>> = OnceLock::new();
    WATCH.get_or_init(Mutex::default)
}

/// What to watch for these account homes: `(path, recursive)`.
fn desired_codex_watches(homes: &[PathBuf]) -> Vec<(PathBuf, bool)> {
    homes
        .iter()
        .filter_map(|home| {
            let sessions = home.join("sessions");
            if sessions.is_dir() {
                Some((sessions, true))
            } else if home.is_dir() {
                Some((home.clone(), false))
            } else {
                None
            }
        })
        .collect()
}

/// Move the live watcher to `desired` (no-op before [`start`] made one).
///
/// A store moving from its home's non-recursive watch to a recursive watch of
/// `sessions/` may already hold rollouts written before the new watch was in
/// place (during the debounce, or before a refresh got there): those are fed
/// to the loop as changes, so they are mirrored like any other.
fn apply_codex_watches(desired: Vec<(PathBuf, bool)>) {
    use notify::{RecursiveMode, Watcher};
    let mut st = codex_watch().lock().unwrap_or_else(|e| e.into_inner());
    let CodexWatch {
        watcher,
        watched,
        rescan,
    } = &mut *st;
    let Some(w) = watcher.as_mut() else { return };
    for old in watched.iter().filter(|o| !desired.contains(o)) {
        let _ = w.unwatch(&old.0);
    }
    for new in desired.iter().filter(|n| !watched.contains(n)) {
        let mode = if new.1 {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        if let Err(e) = w.watch(&new.0, mode) {
            eprintln!("[session_watcher] failed to watch {}: {e}", new.0.display());
        }
    }
    let promoted = promoted_stores(watched, &desired);
    *watched = desired;
    if let Some(tx) = rescan.as_ref() {
        for store in promoted {
            let files = existing_rollouts(&store);
            if !files.is_empty() {
                let mut event = notify::Event::new(notify::EventKind::Any);
                event.paths = files;
                let _ = tx.send(Ok(event));
            }
        }
    }
}

/// `sessions/` stores watched recursively in `desired` whose home was watched
/// non-recursively before (the store appeared since).
fn promoted_stores(watched: &[(PathBuf, bool)], desired: &[(PathBuf, bool)]) -> Vec<PathBuf> {
    desired
        .iter()
        .filter(|(store, rec)| {
            *rec && !watched.contains(&(store.clone(), true))
                && store
                    .parent()
                    .is_some_and(|home| watched.contains(&(home.to_path_buf(), false)))
        })
        .map(|(store, _)| store.clone())
        .collect()
}

/// Every `rollout-*.jsonl` under a `sessions/` store (any depth).
fn existing_rollouts(store: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![store.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file()
                && path.extension().is_some_and(|e| e == "jsonl")
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("rollout-"))
            {
                out.push(path);
            }
        }
    }
    out
}

/// Whether `event` shows a `sessions/` dir appearing in an account home
/// watched non-recursively.
fn new_codex_store(event: &notify::Result<notify::Event>) -> bool {
    let Ok(event) = event else { return false };
    let st = codex_watch().lock().unwrap_or_else(|e| e.into_inner());
    event.paths.iter().any(|p| is_new_store(p, &st.watched))
}

fn is_new_store(path: &Path, watched: &[(PathBuf, bool)]) -> bool {
    path.file_name().is_some_and(|n| n == "sessions")
        && path.is_dir()
        && path
            .parent()
            .is_some_and(|home| watched.iter().any(|(p, rec)| !rec && p == home))
}

/// Re-read the Codex accounts and follow them: refreshes the account roots
/// `codex_account_for_rollout` uses and the watched stores. Call after an
/// account is created, deleted or imported. Returns at once.
pub fn refresh_codex_watch(db: Pool<Sqlite>) {
    tauri::async_runtime::spawn(async move {
        crate::commands::codex_sessions::codex_sessions_roots(&db).await;
        let homes = crate::commands::codex_accounts::account_codex_homes(&db).await;
        apply_codex_watches(desired_codex_watches(&homes));
    });
}

/// Paths with a pass in flight → whether another change arrived during it.
type InFlight = Arc<Mutex<HashMap<PathBuf, bool>>>;

/// End of a pass over `path`: if a change arrived meanwhile, clear the flag and
/// return true (run again); otherwise release the path.
fn take_rerun(in_flight: &InFlight, path: &Path) -> bool {
    let mut map = in_flight.lock().unwrap_or_else(|e| e.into_inner());
    match map.get_mut(path) {
        Some(dirty) if *dirty => {
            *dirty = false;
            true
        }
        _ => {
            map.remove(path);
            false
        }
    }
}

/// Releases `path` if its pass panics, so later changes aren't parked behind a
/// dead pass forever. Disarmed on normal exit, where `take_rerun` released it.
struct ReleaseOnPanic<'a> {
    in_flight: &'a InFlight,
    path: &'a Path,
    armed: bool,
}

impl Drop for ReleaseOnPanic<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(self.path);
        }
    }
}

/// Collect touched `*.jsonl` transcript paths from a watcher event.
fn collect(res: notify::Result<notify::Event>, out: &mut HashSet<PathBuf>) {
    let Ok(event) = res else { return };
    for path in event.paths {
        if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.insert(path);
        }
    }
}

/// Map a changed transcript back to its project and mirror the session in,
/// dispatching on which store the file lives in.
async fn handle_change(db: &Pool<Sqlite>, app: &AppHandle, path: &Path) {
    let is_codex = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("rollout-"));

    if is_codex {
        // Plan rate-limits are per account (not per project): refresh the
        // snapshot of the account whose store holds this rollout (the global one
        // for `~/.codex`) whenever it gains new usage data, so the badge stays
        // current during live runs and from external codex CLI use. Done before
        // the live-run skip below — live runs are the main source.
        if let Some(rl) = tail_codex_rate_limits(path).await {
            let account_id = codex_account_for_rollout(path);
            if crate::commands::codex_accounts::persist_codex_account_plan_usage(
                db,
                account_id.as_deref(),
                &rl,
            )
            .await
            {
                let _ = app.emit(
                    "plan_usage_updated",
                    serde_json::json!({ "provider": "codex", "account_id": account_id }),
                );
                crate::commands::codex_accounts::request_codex_balance_eval(app);
            }
        }
        // The thread id is in the file name; skip a live run's rollout before
        // even opening it.
        if let Some(id) = thread_id_from_rollout_name(path) {
            if owned_by_running_run(db, &id).await {
                return;
            }
        }
        // Codex: the project is recorded as `cwd` inside the rollout. We already
        // hold the file path, so pass it through (no tree walk to locate it).
        let meta = {
            let path = path.to_path_buf();
            blocking(move || rollout_meta_cached(&path)).await
        };
        let Ok(Some((cwd, thread_id))) = meta else {
            return;
        };
        upsert_for_project(
            db,
            app,
            ProjectMatch::Cwd(&cwd),
            &thread_id,
            EngineCall::Codex(path),
        )
        .await;
    } else {
        // Claude: the parent directory name is the encoded project path.
        let Some(dir_name) = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
        else {
            return;
        };
        let Some(session_id) = path.file_stem().and_then(|s| s.to_str()) else {
            return;
        };
        if owned_by_running_run(db, session_id).await {
            return;
        }
        upsert_for_project(
            db,
            app,
            ProjectMatch::EncodedDir(dir_name),
            session_id,
            EngineCall::Claude(path),
        )
        .await;
    }
}

/// Whether a still-running Devdy run owns this session. Such a run streams its
/// own updates and the upsert would skip it anyway — this answers that up front
/// with one query, instead of after the project scan, account-dir lookups and
/// tombstone/run queries the full upsert does on every ~400ms transcript write.
async fn owned_by_running_run(db: &Pool<Sqlite>, session_id: &str) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE session_id = ? AND status = 'running')",
    )
    .bind(session_id)
    .fetch_one(db)
    .await
    .is_ok_and(|n| n > 0)
}

/// Rate-limit read positions per rollout path (see [`tail_rate_limits`]).
static RATE_TAILS: OnceLock<Mutex<HashMap<PathBuf, RateLimitTail>>> = OnceLock::new();

/// Bound on remembered rollouts; past it the map is reset, which only costs one
/// full re-read of each rollout that changes afterwards.
const MAX_RATE_TAILS: usize = 512;

/// Newest rate-limits appended to `path` since its last pass, read on the
/// blocking pool. The entry is taken out of the map for the read (no lock held
/// across I/O); the per-path in-flight guard means no other pass races on it.
async fn tail_codex_rate_limits(path: &Path) -> Option<serde_json::Value> {
    let tails = RATE_TAILS.get_or_init(Mutex::default);
    let mut state = tails
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(path)
        .unwrap_or_default();
    let path = path.to_path_buf();
    let (path, state, rl) = blocking(move || {
        let rl = tail_rate_limits(&mut state, &path);
        (path, state, rl)
    })
    .await
    .ok()?;
    let mut map = tails.lock().unwrap_or_else(|e| e.into_inner());
    if map.len() >= MAX_RATE_TAILS {
        map.clear();
    }
    if path.exists() {
        map.insert(path, state);
    }
    rl
}

enum ProjectMatch<'a> {
    /// Match a project whose `encode_project_dir(path)` equals this dir name.
    EncodedDir(&'a str),
    /// Match a project whose `path` equals this cwd.
    Cwd(&'a str),
}

/// Each carries the already-known transcript path so the upsert skips locating
/// it (the Codex tree walk / the Claude account-dir lookup).
enum EngineCall<'a> {
    Claude(&'a Path),
    Codex(&'a Path),
}

/// Find the project a transcript belongs to and upsert the session, emitting on
/// a real change.
async fn upsert_for_project(
    db: &Pool<Sqlite>,
    app: &AppHandle,
    matcher: ProjectMatch<'_>,
    session_id: &str,
    engine: EngineCall<'_>,
) {
    use sqlx::Row;

    // A Codex cwd is matched exactly, so let SQLite filter; a Claude encoded dir
    // name can only be compared after encoding each project path.
    let projects = match matcher {
        ProjectMatch::Cwd(cwd) => {
            sqlx::query("SELECT id, name, path FROM projects WHERE path = ?")
                .bind(cwd)
                .fetch_all(db)
                .await
        }
        ProjectMatch::EncodedDir(_) => {
            sqlx::query("SELECT id, name, path FROM projects")
                .fetch_all(db)
                .await
        }
    };
    let Ok(projects) = projects else {
        return;
    };

    for row in projects {
        let path: String = row.get("path");
        let matched = match matcher {
            ProjectMatch::EncodedDir(dir) => encode_project_dir(&path) == dir,
            ProjectMatch::Cwd(cwd) => path == cwd,
        };
        if !matched {
            continue;
        }
        let project_id: String = row.get("id");
        let project_name: String = row.get("name");
        let outcome = match engine {
            EngineCall::Codex(file) => {
                upsert_codex_session_file(
                    db,
                    &project_id,
                    &project_name,
                    &path,
                    session_id,
                    file,
                    true,
                )
                .await
            }
            EngineCall::Claude(file) => {
                upsert_claude_session_file(
                    db,
                    &project_id,
                    &project_name,
                    &path,
                    session_id,
                    file,
                    true,
                )
                .await
            }
        };
        if let Ok(SyncOutcome::Imported(run_id)) | Ok(SyncOutcome::Updated(run_id)) = outcome {
            let payload = serde_json::json!({
                "project_id": project_id,
                "session_id": session_id,
                "run_id": run_id,
            });
            // Engine-neutral name (used for both Claude and Codex).
            let _ = app.emit("sessions:changed", &payload);
        }
        return; // a project is uniquely identified
    }
}

#[cfg(test)]
mod codex_watch_tests {
    use super::*;

    #[test]
    fn account_stores_are_watched_once_their_sessions_dir_exists() {
        let root = std::env::temp_dir().join(format!("devdy-watch-{}", uuid::Uuid::new_v4()));
        let (a, b, gone) = (root.join("a"), root.join("b"), root.join("gone"));
        std::fs::create_dir_all(a.join("sessions")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let desired = desired_codex_watches(&[a.clone(), b.clone(), gone]);
        assert_eq!(
            desired,
            vec![(a.join("sessions"), true), (b.clone(), false)]
        );

        // `sessions/` appearing in a home watched non-recursively is noticed…
        assert!(
            !is_new_store(&b.join("sessions"), &desired),
            "not created yet"
        );
        std::fs::create_dir_all(b.join("sessions")).unwrap();
        assert!(is_new_store(&b.join("sessions"), &desired));
        // …and the next refresh watches it recursively instead of the home.
        assert_eq!(
            desired_codex_watches(&[a.clone(), b.clone()]),
            vec![(a.join("sessions"), true), (b.join("sessions"), true)]
        );
        // Anything else (a file, an already-recursive store) isn't a new store.
        assert!(!is_new_store(&a.join("sessions"), &desired));
        assert!(!is_new_store(&b.join("config.toml"), &desired));
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn rollouts_already_in_a_promoted_store_are_rescanned() {
        let root = std::env::temp_dir().join(format!("devdy-watch-{}", uuid::Uuid::new_v4()));
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(a.join("sessions")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let before = desired_codex_watches(&[a.clone(), b.clone()]);
        // Written during the debounce, before `sessions/` is watched recursively.
        let day = b.join("sessions/2026/12/14");
        std::fs::create_dir_all(&day).unwrap();
        let rollout = day.join("rollout-2026-12-14T10-00-00-abc.jsonl");
        std::fs::write(&rollout, "{}\n").unwrap();
        std::fs::write(day.join("notes.txt"), "x").unwrap();
        let after = desired_codex_watches(&[a.clone(), b.clone()]);

        // Only b's store changed from home (non-recursive) to sessions (recursive).
        assert_eq!(promoted_stores(&before, &after), vec![b.join("sessions")]);
        assert!(
            promoted_stores(&after, &after).is_empty(),
            "nothing promoted twice"
        );
        assert_eq!(existing_rollouts(&b.join("sessions")), vec![rollout]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
