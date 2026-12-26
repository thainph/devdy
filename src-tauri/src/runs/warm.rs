//! Warm sidecars: a run's process tree kept alive for a short while after its
//! turn ended, so a follow-up turn skips the cold start (Node + SDK load, CLI /
//! app-server boot, transcript reload, every MCP server's handshake).
//!
//! The turn itself ends exactly as before — `run:done`, final status, usage,
//! conductor wake — and the run leaves the [`RunRegistry`](super::RunRegistry):
//! nothing treats a warm run as live. Only the process stays: its drain keeps
//! the [`RunHandles`] and parks here. A resume whose effective config is
//! identical to the one the process was spawned with ([`WarmKey`]) borrows the
//! handles back ([`borrow`]) and registers them as a new turn; anything else
//! releases it and starts cold, as before. Releasing closes the sidecar's stdin
//! — the same graceful end a finished turn used to get — and the drain then
//! finishes silently: process exit is no longer a turn event.
//!
//! Released on: idle timeout ([`IDLE_TIMEOUT`]), eviction past [`MAX_WARM`]
//! (oldest first), a config mismatch on resume, cancel / delete of the run, an
//! account or MCP change ([`release_all`]), macOS memory pressure
//! ([`release_for_pressure`]: warn keeps only the newest, critical none — polled
//! while the pool is non-empty), and app quit ([`kill_all`]).
//!
//! Engine leases: a process keeps the engine versions it runs on
//! (`crate::engines::EngineLease`) pinned against GC until it has really
//! exited. The spawner hands them over with [`set_spawn_leases`]; the drain
//! takes them ([`take_spawn_leases`]) and holds them for the whole process
//! life, across warm turns, dropping them only after `child.wait()` (or the
//! kill) — releasing or evicting a parked entry only signals the drain. The
//! pool entry holds a clone too ([`ParkInfo::leases`]).

use super::RunHandles;
use crate::engines::EngineLease;
use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// How long a finished turn's process waits for a follow-up.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(180);
/// Warm processes kept at once (each is a Node sidecar + CLI + MCP servers).
pub const MAX_WARM: usize = 4;

/// Everything a run's process was configured with that a follow-up must match
/// to reuse it: engine, model, permission mode, account, cwd, binaries, MCP
/// servers, framing / system prompt, broker-wired env, the rule / skill /
/// settings files the CLI loaded… One entry per input, compared as a whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WarmKey(BTreeMap<&'static str, String>);

impl WarmKey {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.0.insert(name, value.into());
        self
    }

    pub fn with_opt(self, name: &'static str, value: Option<&str>) -> Self {
        // Distinct from any Some(..) value, including Some("").
        let v = value.map_or_else(|| "\u{0}none".to_string(), |s| format!("={s}"));
        self.with(name, v)
    }

    /// The inputs that differ (for a log line), or empty when equal.
    pub fn diff(&self, other: &WarmKey) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = self
            .0
            .iter()
            .filter(|(k, v)| other.0.get(*k) != Some(v))
            .map(|(k, _)| *k)
            .collect();
        names.extend(other.0.keys().filter(|k| !self.0.contains_key(*k)));
        names
    }
}

/// Whether a parked process may serve a follow-up: same config, same session.
pub fn reusable(
    parked: &WarmKey,
    parked_session: Option<&str>,
    wanted: &WarmKey,
    wanted_session: Option<&str>,
) -> bool {
    parked_session.is_some() && parked_session == wanted_session && parked == wanted
}

// ---- spawn keys -------------------------------------------------------------

/// The key each spawn was configured with, by generation, until its drain
/// takes it. A spawn without one (translation, probes…) never parks.
static SPAWN_KEYS: LazyLock<StdMutex<HashMap<u64, WarmKey>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

pub fn set_spawn_key(generation: u64, key: WarmKey) {
    lock(&SPAWN_KEYS).insert(generation, key);
}

pub fn take_spawn_key(generation: u64) -> Option<WarmKey> {
    lock(&SPAWN_KEYS).remove(&generation)
}

/// The engine leases each spawn runs on, by generation, until its drain takes
/// them. Set right before the spawn (never for a borrowed warm process: no
/// drain would take them).
static SPAWN_LEASES: LazyLock<StdMutex<HashMap<u64, Vec<EngineLease>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

pub fn set_spawn_leases(generation: u64, leases: Vec<EngineLease>) {
    if !leases.is_empty() {
        lock(&SPAWN_LEASES).insert(generation, leases);
    }
}

/// Taken once by the drain, which holds them until its process is gone.
pub fn take_spawn_leases(generation: u64) -> Vec<EngineLease> {
    lock(&SPAWN_LEASES).remove(&generation).unwrap_or_default()
}

// ---- the pool ---------------------------------------------------------------

/// Sent to a parked drain.
pub enum Ctl {
    /// Hand the handles over for a new turn.
    Lend(oneshot::Sender<Lent>),
    /// Close stdin and let the process end; reports on the sender (if any) once
    /// it is gone.
    Release(Option<oneshot::Sender<()>>),
}

/// A parked process's handles, lent to the resume that reuses it. `go` tells the
/// drain the new turn's generation once the handles are registered, or `None`
/// when that failed (the process was then killed).
pub struct Lent {
    pub handles: RunHandles,
    pub go: oneshot::Sender<Option<u64>>,
}

/// What the drain parks with.
pub struct ParkInfo {
    pub key: WarmKey,
    pub session_id: Option<String>,
    pub pgid: Option<u32>,
    pub ctl: mpsc::UnboundedSender<Ctl>,
    /// Engine versions the parked process runs on. A clone of what its drain
    /// holds: the drain's copy is the one that outlives a release, until the
    /// process has exited.
    pub leases: Vec<EngineLease>,
}

struct Parked {
    info: ParkInfo,
    token: u64,
    since: Instant,
}

#[derive(Default)]
struct Pool {
    entries: HashMap<String, Parked>,
    next_token: u64,
}

impl Pool {
    /// Park `run_id`; returns its token and the entries evicted to stay within
    /// `cap` (oldest first) — plus a previous entry of the same run, if any.
    fn park(
        &mut self,
        run_id: &str,
        info: ParkInfo,
        now: Instant,
        cap: usize,
    ) -> (u64, Vec<Parked>) {
        let mut out = Vec::new();
        if let Some(old) = self.entries.remove(run_id) {
            out.push(old);
        }
        while self.entries.len() >= cap.max(1) {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, p)| p.since)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            out.extend(self.entries.remove(&oldest));
        }
        self.next_token += 1;
        let token = self.next_token;
        self.entries.insert(
            run_id.to_string(),
            Parked {
                info,
                token,
                since: now,
            },
        );
        (token, out)
    }

    /// Remove the entries memory pressure `level` lets go of, oldest first.
    fn take_for_pressure(&mut self, level: crate::runs::mem_pressure::Pressure) -> Vec<Parked> {
        let n = crate::runs::mem_pressure::warm_release_count(level, self.entries.len());
        let mut by_age: Vec<(Instant, String)> = self
            .entries
            .iter()
            .map(|(id, p)| (p.since, id.clone()))
            .collect();
        by_age.sort();
        by_age
            .into_iter()
            .take(n)
            .filter_map(|(_, id)| self.entries.remove(&id))
            .collect()
    }

    /// Remove `run_id`'s entry only while it is still the one parked as `token`.
    fn unpark(&mut self, run_id: &str, token: u64) -> Option<Parked> {
        if self.entries.get(run_id).is_some_and(|p| p.token == token) {
            self.entries.remove(run_id)
        } else {
            None
        }
    }
}

static POOL: LazyLock<StdMutex<Pool>> = LazyLock::new(|| StdMutex::new(Pool::default()));

fn lock<T>(m: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Tell removed entries' drains to let their processes go.
fn release_entries(entries: Vec<Parked>) {
    for p in entries {
        let _ = p.info.ctl.send(Ctl::Release(None));
    }
}

/// How long a cold start waits for the warm process it replaces to end, so the
/// two never work on the same session at once.
const RELEASE_WAIT: Duration = Duration::from_secs(5);

/// Park a finished turn's process. Returns the token [`unpark`] needs.
pub fn park(run_id: &str, info: ParkInfo) -> u64 {
    let (token, evicted) = lock(&POOL).park(run_id, info, Instant::now(), MAX_WARM);
    release_entries(evicted);
    watch_pressure();
    token
}

// ---- memory pressure --------------------------------------------------------

/// How often the pool checks memory pressure while it holds anything.
const PRESSURE_POLL: Duration = Duration::from_secs(5);

/// Whether a pressure watcher task is running (one at most).
static WATCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Release parked processes for memory pressure `level`, oldest first (see
/// [`mem_pressure::warm_release_count`]: warn keeps the newest one, critical
/// keeps none). Returns how many were released.
///
/// [`mem_pressure::warm_release_count`]: crate::runs::mem_pressure::warm_release_count
pub fn release_for_pressure(level: crate::runs::mem_pressure::Pressure) -> usize {
    let removed = lock(&POOL).take_for_pressure(level);
    let n = removed.len();
    if n > 0 {
        tracing::info!(
            event = "warm_sidecar_memory_pressure",
            level = level.as_str(),
            released = n,
            kept = count(),
        );
    }
    release_entries(removed);
    n
}

/// Warm processes parked right now.
pub fn count() -> usize {
    lock(&POOL).entries.len()
}

/// Start the pressure watcher unless one runs: it polls only while the pool
/// holds something and stops once it is empty. macOS only (nothing to read
/// elsewhere), and only inside a tokio runtime.
fn watch_pressure() {
    use std::sync::atomic::Ordering;
    if !cfg!(target_os = "macos") {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if WATCHING.swap(true, Ordering::AcqRel) {
        return;
    }
    rt.spawn(async {
        loop {
            tokio::time::sleep(PRESSURE_POLL).await;
            if count() == 0 {
                WATCHING.store(false, Ordering::Release);
                // A park between the check and the store saw WATCHING still set
                // and started nothing: keep watching for it.
                if count() == 0 || WATCHING.swap(true, Ordering::AcqRel) {
                    return;
                }
            }
            let level = crate::runs::mem_pressure::current();
            if level != crate::runs::mem_pressure::Pressure::Normal {
                release_for_pressure(level);
            }
        }
    });
}

/// The drain gives its entry up (idle timeout, process exited). False when it
/// is no longer parked (borrowed or released meanwhile).
pub fn unpark(run_id: &str, token: u64) -> bool {
    let removed = lock(&POOL).unpark(run_id, token);
    removed.is_some()
}

/// Release `run_id`'s warm process, if any.
pub fn release(run_id: &str) -> bool {
    let removed = lock(&POOL).entries.remove(run_id);
    let found = removed.is_some();
    release_entries(removed.into_iter().collect());
    found
}

/// Release the warm processes running on the engine version in `version_dir`
/// (it is about to be uninstalled). Returns how many were released; their
/// leases go once their drains see the processes exit.
pub fn release_using(version_dir: &std::path::Path) -> usize {
    let removed: Vec<Parked> = {
        let mut pool = lock(&POOL);
        let ids: Vec<String> = pool
            .entries
            .iter()
            .filter(|(_, p)| p.info.leases.iter().any(|l| l.root == version_dir))
            .map(|(id, _)| id.clone())
            .collect();
        ids.iter()
            .filter_map(|id| pool.entries.remove(id))
            .collect()
    };
    let n = removed.len();
    release_entries(removed);
    n
}

/// Release every warm process (an account or MCP config changed).
pub fn release_all() {
    let removed: Vec<Parked> = lock(&POOL).entries.drain().map(|(_, p)| p).collect();
    release_entries(removed);
}

/// App quit: kill every warm process group now (no drain will run any more).
pub fn kill_all() {
    let removed: Vec<Parked> = lock(&POOL).entries.drain().map(|(_, p)| p).collect();
    for p in &removed {
        if let Some(pgid) = p.info.pgid {
            crate::runs::sidecar::kill_process_group(pgid);
        }
    }
    release_entries(removed);
}

/// Whether `run_id` has a warm (idle, finished-turn) process.
pub fn is_warm(run_id: &str) -> bool {
    lock(&POOL).entries.contains_key(run_id)
}

/// Borrow `run_id`'s warm process for a new turn when it was spawned with
/// `key` for `session_id`. A parked process that doesn't match is released.
/// None: start cold — never before the process it replaces is gone (or
/// `RELEASE_WAIT` passed), so two processes never work on one session.
///
/// A parked process is not registered with the credential broker (whatever it
/// left running in the background gets no credentials while the run is idle):
/// the borrower registers the lent handles again before the new turn.
pub async fn borrow(run_id: &str, key: &WarmKey, session_id: Option<&str>) -> Option<Lent> {
    let parked = lock(&POOL).entries.remove(run_id)?;
    if !reusable(
        &parked.info.key,
        parked.info.session_id.as_deref(),
        key,
        session_id,
    ) {
        tracing::debug!(
            event = "warm_sidecar_mismatch",
            run_id,
            differs = ?parked.info.key.diff(key),
        );
        let (done_tx, done_rx) = oneshot::channel();
        if parked.info.ctl.send(Ctl::Release(Some(done_tx))).is_ok() {
            drop(parked);
            let _ = tokio::time::timeout(RELEASE_WAIT, done_rx).await;
        }
        return None;
    }
    let Parked { info, .. } = parked;
    let (tx, rx) = oneshot::channel();
    if info.ctl.send(Ctl::Lend(tx)).is_err() {
        return None;
    }
    // Err: the drain let the process go meanwhile (idle timeout, exit). It
    // only drops a queued lend once that process is gone (see `park_warm`);
    // the timeout bounds a drain that never answers.
    let lent = tokio::time::timeout(LEND_WAIT, rx).await.ok()?.ok()?;
    Some(lent)
}

/// How long a borrower waits for a lend: a parked drain answers at once, or
/// after letting its process go (closing stdin, up to the exit grace, reaping).
const LEND_WAIT: Duration = Duration::from_secs(15);

// ---- files the engine loads at session start --------------------------------

/// Entries of a config directory the CLI reads when a session starts (rules,
/// skills, agents, commands, settings, MCP config). Transcripts, caches and logs
/// are left out: they change on every turn.
const CONFIG_ENTRIES: &[&str] = &[
    "settings.json",
    "settings.local.json",
    "CLAUDE.md",
    "AGENTS.md",
    "config.toml",
    "rules",
    "skills",
    "agents",
    "commands",
    "output-styles",
    "prompts",
    "hooks",
    // Installed plugins (which are enabled lives in settings.json). Not the
    // whole dir: it also holds cloned marketplaces and caches.
    "plugins/installed_plugins.json",
    "plugins/known_marketplaces.json",
];
/// Files read from the working directory and every ancestor of it.
const MEMORY_FILES: &[&str] = &[
    "CLAUDE.md",
    "CLAUDE.local.md",
    "AGENTS.md",
    "AGENTS.override.md",
];
const MAX_DEPTH: usize = 5;
const MAX_ENTRIES: usize = 5000;

/// A fingerprint of the instruction / rule / skill / settings files a session
/// picked up at start: `cwd`'s memory files (and its ancestors'), its `.claude`
/// / `.codex` / `.mcp.json`, the given config homes, and the MCP servers of the
/// given `.claude.json` files (see [`claude_json_mcp`]). A changed file means
/// the warm process runs on stale ones, so it is not reused. Blocking I/O.
pub fn context_fingerprint(
    cwd: &std::path::Path,
    config_homes: &[std::path::PathBuf],
    claude_json: &[std::path::PathBuf],
) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut budget = MAX_ENTRIES;
    for dir in cwd.ancestors() {
        for name in MEMORY_FILES {
            stat_into(&dir.join(name), &mut h);
        }
    }
    stat_into(&cwd.join(".mcp.json"), &mut h);
    for home in [cwd.join(".claude"), cwd.join(".codex")]
        .into_iter()
        .chain(config_homes.iter().cloned())
    {
        home.hash(&mut h);
        for entry in CONFIG_ENTRIES {
            walk_into(&home.join(entry), 0, &mut budget, &mut h);
        }
    }
    for path in claude_json {
        path.hash(&mut h);
        claude_json_mcp(path, cwd).hash(&mut h);
    }
    // Too many files to look at: never reuse rather than guess.
    if budget == 0 {
        return format!("unbounded-{}", std::process::id());
    }
    format!("{:016x}", h.finish())
}

/// The MCP servers a Claude `.claude.json` holds for a session in `cwd`: the
/// user-scope `mcpServers` and the local-scope ones under `projects[<dir>]`
/// for `cwd` and its ancestors (`claude mcp add`). Only those sections: the
/// file itself is rewritten on every CLI launch. A file that can't be read
/// or parsed contributes its stat instead, so a change still shows.
fn claude_json_mcp(path: &std::path::Path, cwd: &std::path::Path) -> String {
    let Some(v) = std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    else {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        stat_into(path, &mut h);
        return format!("unreadable:{:016x}", std::hash::Hasher::finish(&h));
    };
    let mut parts = vec![v
        .get("mcpServers")
        .map(|s| s.to_string())
        .unwrap_or_default()];
    if let Some(projects) = v.get("projects").and_then(|p| p.as_object()) {
        for dir in cwd.ancestors() {
            let servers = projects
                .get(dir.to_string_lossy().as_ref())
                .and_then(|p| p.get("mcpServers"));
            parts.push(servers.map(|s| s.to_string()).unwrap_or_default());
        }
    }
    parts.join("\n")
}

fn stat_into(path: &std::path::Path, h: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    path.hash(h);
    match std::fs::metadata(path) {
        Ok(m) => {
            m.len().hash(h);
            m.is_dir().hash(h);
            m.modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .hash(h);
        }
        Err(_) => 0u8.hash(h),
    }
}

fn walk_into(
    path: &std::path::Path,
    depth: usize,
    budget: &mut usize,
    h: &mut impl std::hash::Hasher,
) {
    if *budget == 0 {
        return;
    }
    *budget -= 1;
    stat_into(path, h);
    if depth >= MAX_DEPTH || !path.is_dir() {
        return;
    }
    let Ok(rd) = std::fs::read_dir(path) else {
        return;
    };
    let mut children: Vec<std::path::PathBuf> =
        rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    children.sort();
    for child in children {
        walk_into(&child, depth + 1, budget, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(model: &str) -> WarmKey {
        WarmKey::new()
            .with("engine", "claude")
            .with("model", model)
            .with_opt("framing", None)
    }

    fn info(k: WarmKey) -> (ParkInfo, mpsc::UnboundedReceiver<Ctl>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let info = ParkInfo {
            key: k,
            session_id: Some("s".into()),
            pgid: None,
            ctl: tx,
            leases: Vec::new(),
        };
        (info, rx)
    }

    #[test]
    fn reuse_needs_the_same_config_and_session() {
        let a = key("opus");
        assert!(reusable(&a, Some("s"), &key("opus"), Some("s")));
        assert!(!reusable(&a, Some("s"), &key("sonnet"), Some("s")));
        assert!(!reusable(&a, Some("s"), &a, Some("other")));
        assert!(
            !reusable(&a, None, &a, None),
            "a process without a session is never reused"
        );
        // An unset input is not the same as an empty one, and a missing input
        // is not the same as a present one.
        assert_ne!(
            WarmKey::new().with_opt("x", None),
            WarmKey::new().with_opt("x", Some(""))
        );
        assert_ne!(key("opus"), key("opus").with("extra", ""));
        assert_eq!(key("opus").diff(&key("sonnet")), vec!["model"]);
        assert_eq!(
            key("opus").diff(&key("opus").with("mcp", "{}")),
            vec!["mcp"]
        );
    }

    #[test]
    fn the_pool_evicts_the_oldest_past_its_cap() {
        let mut pool = Pool::default();
        let t0 = Instant::now();
        let mut rxs = Vec::new();
        for (i, run) in ["a", "b", "c"].iter().enumerate() {
            let (inf, rx) = info(key("m"));
            rxs.push(rx);
            let (_, evicted) = pool.park(run, inf, t0 + Duration::from_secs(i as u64), 2);
            if i < 2 {
                assert!(evicted.is_empty());
            } else {
                assert_eq!(evicted.len(), 1, "one over the cap");
                release_entries(evicted);
            }
        }
        assert!(!pool.entries.contains_key("a"), "oldest evicted");
        assert!(pool.entries.contains_key("b") && pool.entries.contains_key("c"));
        assert!(
            matches!(rxs[0].try_recv(), Ok(Ctl::Release(_))),
            "evicted drain told to release"
        );
        assert!(rxs[1].try_recv().is_err());
    }

    #[test]
    fn memory_pressure_releases_oldest_first() {
        use crate::runs::mem_pressure::Pressure;
        let mut pool = Pool::default();
        let t0 = Instant::now();
        for (i, run) in ["a", "b", "c", "d"].iter().enumerate() {
            let (inf, _rx) = info(key("m"));
            pool.park(run, inf, t0 + Duration::from_secs(i as u64), MAX_WARM);
        }
        assert!(pool.take_for_pressure(Pressure::Normal).is_empty());
        let warn: Vec<_> = pool
            .take_for_pressure(Pressure::Warn)
            .into_iter()
            .map(|p| p.since)
            .collect();
        assert_eq!(warn.len(), 3, "warn keeps one");
        assert_eq!(
            pool.entries.keys().collect::<Vec<_>>(),
            vec!["d"],
            "the newest is kept"
        );
        assert!(
            pool.take_for_pressure(Pressure::Warn).is_empty(),
            "warn never drops the last one"
        );
        assert_eq!(pool.take_for_pressure(Pressure::Critical).len(), 1);
        assert!(pool.entries.is_empty());
    }

    #[test]
    fn reparking_a_run_replaces_and_releases_its_old_entry() {
        let mut pool = Pool::default();
        let now = Instant::now();
        let (i1, mut rx1) = info(key("m"));
        let (t1, _) = pool.park("a", i1, now, 4);
        let (i2, _rx2) = info(key("m"));
        let (t2, old) = pool.park("a", i2, now, 4);
        assert_ne!(t1, t2);
        assert_eq!(old.len(), 1);
        release_entries(old);
        assert!(matches!(rx1.try_recv(), Ok(Ctl::Release(_))));
        // A stale token never removes the newer entry.
        assert!(pool.unpark("a", t1).is_none());
        assert!(pool.unpark("a", t2).is_some());
        assert!(pool.entries.is_empty());
    }

    #[tokio::test]
    async fn borrow_releases_a_mismatch_and_lends_a_match() {
        // A mismatch: removed and told to release.
        // The borrower waits for the released process to be gone.
        let (inf, mut rx) = info(key("opus"));
        park("warm-test-mismatch", inf);
        assert!(is_warm("warm-test-mismatch"));
        let drain = tokio::spawn(async move {
            let Some(Ctl::Release(Some(done))) = rx.recv().await else {
                panic!("expected a release")
            };
            done.send(()).unwrap();
        });
        let started = Instant::now();
        assert!(borrow("warm-test-mismatch", &key("sonnet"), Some("s"))
            .await
            .is_none());
        assert!(started.elapsed() < RELEASE_WAIT);
        assert!(!is_warm("warm-test-mismatch"));
        drain.await.unwrap();

        // A drain that already went away: no lend, cold start.
        let (inf, rx) = info(key("opus"));
        park("warm-test-gone", inf);
        drop(rx);
        assert!(borrow("warm-test-gone", &key("opus"), Some("s"))
            .await
            .is_none());

        // Nothing parked.
        assert!(borrow("warm-test-none", &key("opus"), Some("s"))
            .await
            .is_none());

        // Release by id.
        let (inf, mut rx) = info(key("opus"));
        let token = park("warm-test-release", inf);
        assert!(release("warm-test-release"));
        assert!(matches!(rx.try_recv(), Ok(Ctl::Release(_))));
        assert!(!unpark("warm-test-release", token), "already gone");
        assert!(!release("warm-test-release"));
    }

    #[test]
    fn context_fingerprint_follows_rule_skill_and_memory_files() {
        let root = std::env::temp_dir().join(format!("devdy-warm-ctx-{}", uuid::Uuid::new_v4()));
        let cwd = root.join("proj");
        let home = root.join("home");
        std::fs::create_dir_all(cwd.join(".claude/rules")).unwrap();
        std::fs::create_dir_all(home.join("skills/s1")).unwrap();
        std::fs::create_dir_all(home.join("projects")).unwrap();
        let claude_json = root.join(".claude.json");
        let fp = || {
            context_fingerprint(
                &cwd,
                std::slice::from_ref(&home),
                std::slice::from_ref(&claude_json),
            )
        };
        let base = fp();
        assert_eq!(base, fp(), "stable");
        // Transcripts change every turn and are not part of it.
        std::fs::write(home.join("projects/t.jsonl"), "x").unwrap();
        assert_eq!(base, fp());
        std::fs::write(cwd.join(".claude/rules/r.md"), "rule").unwrap();
        let with_rule = fp();
        assert_ne!(base, with_rule);
        std::fs::write(home.join("skills/s1/SKILL.md"), "skill").unwrap();
        let with_skill = fp();
        assert_ne!(with_rule, with_skill);
        std::fs::write(cwd.join("CLAUDE.md"), "memory").unwrap();
        let with_memory = fp();
        assert_ne!(with_skill, with_memory);

        // .claude.json: only its MCP sections count (the CLI rewrites the rest
        // on every launch).
        let cwd_key = cwd.to_string_lossy().into_owned();
        let write_json =
            |v: serde_json::Value| std::fs::write(&claude_json, v.to_string()).unwrap();
        write_json(
            serde_json::json!({ "numStartups": 1, "projects": { cwd_key.clone(): { "history": [] } } }),
        );
        let json_base = fp();
        write_json(
            serde_json::json!({ "numStartups": 2, "projects": { cwd_key.clone(): { "history": ["x"] } } }),
        );
        assert_eq!(json_base, fp(), "launch bookkeeping is ignored");
        write_json(
            serde_json::json!({ "numStartups": 2, "mcpServers": { "u": { "command": "x" } } }),
        );
        let with_user_mcp = fp();
        assert_ne!(json_base, with_user_mcp, "user-scope server");
        write_json(serde_json::json!({
            "mcpServers": { "u": { "command": "x" } },
            "projects": { cwd_key.clone(): { "mcpServers": { "l": { "command": "y" } } } },
        }));
        assert_ne!(with_user_mcp, fp(), "local-scope server for this project");

        // An installed plugin.
        std::fs::create_dir_all(home.join("plugins/cache/big")).unwrap();
        let before_plugin = fp();
        std::fs::write(home.join("plugins/cache/big/blob"), "cache").unwrap();
        assert_eq!(before_plugin, fp(), "plugin caches are ignored");
        std::fs::write(home.join("plugins/installed_plugins.json"), "{}").unwrap();
        assert_ne!(before_plugin, fp());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn a_matching_borrow_gets_the_handles_back() {
        let (inf, mut rx) = info(key("opus"));
        park("warm-test-lend", inf);
        // The parked drain's side: lend its handles, then expect the go.
        let drain = tokio::spawn(async move {
            let Some(Ctl::Lend(reply)) = rx.recv().await else {
                panic!("expected a lend")
            };
            let child = tokio::process::Command::new("true")
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let handles = RunHandles {
                generation: 1,
                pgid: None,
                child,
                stdin: None,
                session_id: std::sync::Arc::new(tokio::sync::Mutex::new(Some("s".into()))),
                log_buf: std::sync::Arc::new(tokio::sync::Mutex::new(String::new())),
                broker_run: None,
                ssh_access: None,
                proc: None,
                ctl: None,
            };
            let (go, go_rx) = oneshot::channel();
            assert!(reply.send(Lent { handles, go }).is_ok());
            go_rx.await.unwrap()
        });
        let lent = borrow("warm-test-lend", &key("opus"), Some("s"))
            .await
            .expect("lent");
        assert!(!is_warm("warm-test-lend"), "no longer parked while lent");
        assert_eq!(lent.handles.generation, 1);
        lent.go.send(Some(42)).unwrap();
        assert_eq!(drain.await.unwrap(), Some(42));
    }

    #[test]
    fn spawn_leases_are_taken_once() {
        set_spawn_leases(u64::MAX - 9, Vec::new());
        assert!(
            take_spawn_leases(u64::MAX - 9).is_empty(),
            "nothing stored for no leases"
        );
        let lease = crate::engines::EngineLease::from_spec(
            crate::engines::Engine::Node,
            crate::engines::manifest::spec(crate::engines::Engine::Node),
            std::path::PathBuf::from("/x"),
            None,
        );
        set_spawn_leases(u64::MAX - 8, vec![lease]);
        assert_eq!(take_spawn_leases(u64::MAX - 8).len(), 1);
        assert!(take_spawn_leases(u64::MAX - 8).is_empty());
    }

    /// A released parked process keeps its leases until the drain lets go of
    /// them, which it does only after the process exited.
    #[tokio::test]
    async fn release_keeps_the_lease_until_the_drain_drops_it() {
        let root = std::env::temp_dir().join(format!("devdy-warm-lease-{}", uuid::Uuid::new_v4()));
        let spec = crate::engines::manifest::spec(crate::engines::Engine::Node);
        let dir =
            crate::engines::version_dir_in(&root, crate::engines::Engine::Node, &spec.version);
        let bin = dir.join(spec.bin_rel());
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let lease = crate::engines::resolve_in(&root, crate::engines::Engine::Node).unwrap();

        // The drain's side: holds `drain_leases`, parks a clone.
        let drain_leases = vec![lease];
        let (tx, mut rx) = mpsc::unbounded_channel();
        let info = ParkInfo {
            key: key("m"),
            session_id: Some("s".into()),
            pgid: None,
            ctl: tx,
            leases: drain_leases.clone(),
        };
        park("warm-test-lease", info);
        assert!(release("warm-test-lease"));
        assert!(matches!(rx.try_recv(), Ok(Ctl::Release(_))));
        assert!(
            crate::engines::lease::is_leased(&dir),
            "still pinned: the process may not have exited"
        );
        let mut child = tokio::process::Command::new("true").spawn().unwrap();
        child.wait().await.unwrap();
        drop(drain_leases);
        assert!(!crate::engines::lease::is_leased(&dir));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn release_using_lets_go_only_of_entries_on_that_version() {
        let lease_at = |root: &str| {
            crate::engines::EngineLease::from_spec(
                crate::engines::Engine::Codex,
                crate::engines::manifest::spec(crate::engines::Engine::Codex),
                std::path::PathBuf::from(root),
                None,
            )
        };
        let (mut on, mut on_rx) = info(key("m"));
        on.leases = vec![lease_at("/engines/codex/9.9.9-test")];
        let (mut off, mut off_rx) = info(key("m"));
        off.leases = vec![lease_at("/engines/codex/1.0.0-test")];
        park("warm-test-using-on", on);
        park("warm-test-using-off", off);
        assert_eq!(
            release_using(std::path::Path::new("/engines/codex/9.9.9-test")),
            1
        );
        assert!(matches!(on_rx.try_recv(), Ok(Ctl::Release(_))));
        assert!(!is_warm("warm-test-using-on"));
        assert!(off_rx.try_recv().is_err() && is_warm("warm-test-using-off"));
        release("warm-test-using-off");
    }

    #[test]
    fn spawn_keys_are_taken_once() {
        set_spawn_key(u64::MAX - 7, key("m"));
        assert_eq!(take_spawn_key(u64::MAX - 7), Some(key("m")));
        assert_eq!(take_spawn_key(u64::MAX - 7), None);
    }
}
