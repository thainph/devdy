//! Devdy Browser lifecycle (plan §4.1): one Chrome process per app, driven by a
//! single actor task so launch / adopt / stop / restart / reset never race.
//!
//! - Executable: detected (Chrome → Beta/Canary → Edge → Brave → Chromium →
//!   newest playwright Chrome for Testing), pinned on first successful launch,
//!   never switched silently.
//! - Profile: `<app data>/browser/profile-<family>` (0700).
//! - Discovery: `<profile>/DevToolsActivePort` + `GET /json/version`.
//! - Adopt before launch (Devdy crashed / keep-on-quit), verified by command line.
//! - Headed launch through `open -g -n -a <bundle> --args …` (no activation);
//!   headless spawned in its own process group. Chrome is never Devdy's child;
//!   it is registered with the `ProcTracker` by pid.
//! - Exit detection: the manager's own CDP connection closing + a 5 s
//!   `kill(pid, 0)` poll.
//! - Graceful close: close run-owned tabs (keeping one blank), `Browser.close`,
//!   then SIGTERM, then SIGKILL.

use super::ownership::{now_ms, OwnershipRegistry};
use super::scope::Ownership;
use crate::db::Db;
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

pub const STATUS_EVENT: &str = "browser:status";
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_WAIT: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Per-tab wait when closing tabs (all closed concurrently; ownership is
/// released whether or not Chrome answered in time).
const TAB_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// How long each step of a graceful close may take.
#[derive(Debug, Clone, Copy)]
struct CloseTimings {
    browser_close: Duration,
    exit_wait: Duration,
    term_wait: Duration,
}

const CLOSE_NORMAL: CloseTimings = CloseTimings {
    browser_close: CALL_TIMEOUT,
    exit_wait: CLOSE_WAIT,
    term_wait: CLOSE_WAIT,
};
/// App quit: everything (tabs 1 s, `Browser.close` 1 s, exit 2 s, SIGTERM
/// 1.5 s, SIGKILL) fits the quit budget in `browser::shutdown_on_quit`.
const CLOSE_QUIT: CloseTimings = CloseTimings {
    browser_close: Duration::from_secs(1),
    exit_wait: Duration::from_secs(2),
    term_wait: Duration::from_millis(1500),
};

// ---- public types ------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserState {
    Stopped,
    Starting,
    Running,
    Stopping,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserExecutable {
    pub family: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoredTab {
    pub target_id: String,
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTabs {
    pub run_id: String,
    pub tabs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserStatus {
    pub state: BrowserState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable: Option<BrowserExecutable>,
    pub headless: bool,
    pub restored_tabs: Vec<RestoredTab>,
    pub runs: Vec<RunTabs>,
}

/// Chrome's own CDP endpoint (loopback, random port).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromeEndpoint {
    pub port: u16,
    /// `/devtools/browser/<guid>`
    pub ws_path: String,
}

// ---- pure helpers ------------------------------------------------------------

/// `(family, app bundle name, executable name)` in detection order.
const FAMILIES: &[(&str, &str, &str)] = &[
    ("chrome", "Google Chrome.app", "Google Chrome"),
    (
        "chrome-beta",
        "Google Chrome Beta.app",
        "Google Chrome Beta",
    ),
    (
        "chrome-canary",
        "Google Chrome Canary.app",
        "Google Chrome Canary",
    ),
    ("edge", "Microsoft Edge.app", "Microsoft Edge"),
    ("brave", "Brave Browser.app", "Brave Browser"),
    ("chromium", "Chromium.app", "Chromium"),
];
const CFT_APP: &str = "Google Chrome for Testing.app";
const CFT_EXE: &str = "Google Chrome for Testing";

/// Installed Chromium-family browsers, in preference order. `root` is the
/// filesystem root (`/` in production, a fake tree in tests), `home` the home dir.
pub fn detect_executables(root: &Path, home: &Path) -> Vec<BrowserExecutable> {
    let mut out = Vec::new();
    for (family, app, exe) in FAMILIES {
        for base in [root.join("Applications"), home.join("Applications")] {
            let p = base.join(app).join("Contents/MacOS").join(exe);
            if p.is_file() {
                out.push(BrowserExecutable {
                    family: family.to_string(),
                    path: p.to_string_lossy().into_owned(),
                    version: None,
                });
                break;
            }
        }
    }
    if let Some(p) = newest_cft(&home.join("Library/Caches/ms-playwright")) {
        out.push(BrowserExecutable {
            family: "chrome-for-testing".into(),
            path: p.to_string_lossy().into_owned(),
            version: None,
        });
    }
    out
}

/// Newest `chromium-<N>/chrome-mac*/Google Chrome for Testing.app` executable.
fn newest_cft(cache: &Path) -> Option<PathBuf> {
    let mut best: Option<(u64, PathBuf)> = None;
    for e in std::fs::read_dir(cache).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(n) = name
            .strip_prefix("chromium-")
            .and_then(|n| n.parse::<u64>().ok())
        else {
            continue;
        };
        let Ok(subs) = std::fs::read_dir(e.path()) else {
            continue;
        };
        for s in subs.flatten() {
            if !s.file_name().to_string_lossy().starts_with("chrome-mac") {
                continue;
            }
            let exe = s.path().join(CFT_APP).join("Contents/MacOS").join(CFT_EXE);
            if exe.is_file() && best.as_ref().is_none_or(|(b, _)| n > *b) {
                best = Some((n, exe));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Family of an arbitrary executable path (user-picked).
pub fn family_for_path(path: &str) -> String {
    if path.contains(CFT_EXE) {
        return "chrome-for-testing".into();
    }
    for (family, _, exe) in FAMILIES {
        if Path::new(path).file_name().is_some_and(|f| f == *exe) {
            return family.to_string();
        }
    }
    "chromium".into()
}

/// The `.app` bundle an executable lives in (nearest ancestor).
pub fn app_bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|a| a.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
}

pub fn profile_dir(app_data: &Path, family: &str) -> PathBuf {
    app_data.join("browser").join(format!("profile-{family}"))
}

pub fn launch_flags(profile: &Path, headless: bool) -> Vec<String> {
    let mut v = vec![
        format!("--user-data-dir={}", profile.display()),
        "--remote-debugging-port=0".into(),
        "--remote-debugging-address=127.0.0.1".into(),
        "--restore-last-session".into(),
        "--use-mock-keychain".into(),
        "--password-store=basic".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-background-timer-throttling".into(),
        "--disable-renderer-backgrounding".into(),
        "--disable-backgrounding-occluded-windows".into(),
        "--disable-features=DialMediaRouteProvider,ChromeWhatsNewUI".into(),
    ];
    if headless {
        v.push("--headless=new".into());
    }
    v
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevToolsActivePort {
    pub port: u16,
    pub ws_path: String,
    /// Browser ws GUID: unique per Chrome process.
    pub instance: String,
}

/// Parse `DevToolsActivePort`: line 1 port, line 2 `/devtools/browser/<guid>`.
pub fn parse_devtools_active_port(text: &str) -> Option<DevToolsActivePort> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let port: u16 = lines.next()?.parse().ok()?;
    if port == 0 {
        return None;
    }
    let ws_path = lines.next()?.to_string();
    let instance = ws_path.strip_prefix("/devtools/browser/")?;
    if instance.is_empty() || instance.contains('/') {
        return None;
    }
    Some(DevToolsActivePort {
        port,
        instance: instance.to_string(),
        ws_path,
    })
}

/// Whether a `ps` command line is the main browser process of `profile`
/// (helpers carry `--type=`).
pub fn is_browser_process_for(command: &str, profile: &Path) -> bool {
    let flag = format!("--user-data-dir={}", profile.display());
    command.split(" --").any(|part| {
        let part = if part.starts_with("--") {
            part.to_string()
        } else {
            format!("--{part}")
        };
        part.trim_end() == flag
    }) && !command.contains(" --type=")
}

pub fn find_browser_pid(rows: &[crate::procs::ps::PsRow], profile: &Path) -> Option<u32> {
    rows.iter()
        .filter(|r| !r.is_zombie())
        .find(|r| is_browser_process_for(&r.command, profile))
        .map(|r| r.pid)
}

/// Pids in `lsof -F p` output (`p<pid>` lines).
pub fn parse_lsof_pids(text: &str) -> Vec<u32> {
    text.lines()
        .filter_map(|l| l.strip_prefix('p')?.trim().parse().ok())
        .collect()
}

/// Who listens on the `DevToolsActivePort` port.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Listeners {
    /// Not looked up (no discovery file, or the port didn't answer).
    #[default]
    Unknown,
    /// `lsof` could not tell (spawn error, timeout, non-zero exit).
    Failed,
    /// The listening pids (`lsof` succeeded).
    Pids(Vec<u32>),
}

/// Whether the answering port is served by our verified Chrome `pid`. When
/// `lsof` failed, fall back to the earlier check: the pid is our profile's
/// main Chrome (ps) and the discovery port answered `/json/version`.
pub fn served_by(listeners: &Listeners, pid: u32, probe_ok: bool) -> bool {
    match listeners {
        Listeners::Pids(pids) => pids.contains(&pid),
        Listeners::Failed => probe_ok,
        Listeners::Unknown => false,
    }
}

/// Pids listening on loopback TCP `port`.
async fn listener_pids(port: u16) -> Listeners {
    let out = tokio::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", &format!("-iTCP:{port}"), "-sTCP:LISTEN", "-Fp"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(Duration::from_secs(3), out).await {
        Ok(Ok(o)) if o.status.success() => {
            Listeners::Pids(parse_lsof_pids(&String::from_utf8_lossy(&o.stdout)))
        }
        _ => {
            tracing::warn!(event = "browser_lsof_failed", port);
            Listeners::Failed
        }
    }
}

/// One step of getting rid of a live profile Chrome Devdy couldn't adopt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvictStep {
    /// `Browser.close` over its own CDP port (only when that port is its).
    CdpClose,
    Term,
    Kill,
}

/// Steps for evicting `pid`: nothing unless it is still our profile's main
/// Chrome (pid reuse), a graceful CDP close first when its port answers.
pub fn evict_plan(still_ours: bool, port_is_its: bool) -> Vec<EvictStep> {
    if !still_ours {
        return Vec::new();
    }
    let mut steps = Vec::new();
    if port_is_its {
        steps.push(EvictStep::CdpClose);
    }
    steps.extend([EvictStep::Term, EvictStep::Kill]);
    steps
}

/// Pid in a `SingletonLock` symlink target (`<host>-<pid>`).
pub fn parse_singleton_lock(target: &str) -> Option<u32> {
    target.rsplit('-').next()?.parse().ok()
}

#[derive(Debug, Clone, Default)]
pub struct AdoptInput {
    pub dtap: Option<DevToolsActivePort>,
    /// `/json/version` on the dtap port answered.
    pub probe_ok: bool,
    /// Main browser process of our profile, from `ps`.
    pub verified_pid: Option<u32>,
    /// `SingletonLock` pid, if any, and whether it's alive with our profile.
    pub lock_pid: Option<u32>,
    pub lock_pid_is_ours: bool,
    /// Listeners of the `DevToolsActivePort` port. Adoption needs our verified
    /// Chrome among them, so a stale file whose port now belongs to another
    /// process is never trusted (see [`served_by`] for an `lsof` failure).
    pub listeners: Listeners,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdoptDecision {
    Adopt {
        pid: u32,
    },
    /// A Chrome on our profile lives but doesn't answer yet: wait, never delete
    /// its discovery files.
    Busy {
        pid: u32,
    },
    /// Launch; `clean` = remove stale discovery/lock files first.
    Launch {
        clean: bool,
    },
}

pub fn decide_adopt(i: &AdoptInput) -> AdoptDecision {
    if let (Some(_), true, Some(pid)) = (&i.dtap, i.probe_ok, i.verified_pid) {
        if served_by(&i.listeners, pid, i.probe_ok) {
            return AdoptDecision::Adopt { pid };
        }
    }
    if let Some(pid) = i.verified_pid {
        return AdoptDecision::Busy { pid };
    }
    if let (Some(pid), true) = (i.lock_pid, i.lock_pid_is_ours) {
        return AdoptDecision::Busy { pid };
    }
    AdoptDecision::Launch {
        clean: i.dtap.is_some() || i.lock_pid.is_some(),
    }
}

/// The executable to use: the pinned one (must exist — never switch silently),
/// else the first detected one (to be pinned on success).
pub fn resolve_executable(
    pinned_path: &str,
    pinned_family: &str,
    detected: &[BrowserExecutable],
    exists: impl Fn(&Path) -> bool,
) -> Result<(BrowserExecutable, bool), String> {
    let pinned_path = pinned_path.trim();
    if !pinned_path.is_empty() {
        if !exists(Path::new(pinned_path)) {
            return Err(format!("pinned browser not found: {pinned_path}"));
        }
        let family = if pinned_family.trim().is_empty() {
            family_for_path(pinned_path)
        } else {
            pinned_family.trim().to_string()
        };
        return Ok((
            BrowserExecutable {
                family,
                path: pinned_path.to_string(),
                version: None,
            },
            false,
        ));
    }
    detected
        .first()
        .cloned()
        .map(|e| (e, true))
        .ok_or_else(|| "no Chromium-based browser found".to_string())
}

/// Whether closing `closing` would leave no page: then a blank tab is opened
/// first so Chrome (and its session restore) keeps a window.
pub fn needs_blank_tab(pages: &[String], closing: &[String]) -> bool {
    !closing.is_empty() && pages.iter().all(|p| closing.contains(p))
}

// ---- runtime -----------------------------------------------------------------

#[derive(Debug, Clone)]
struct TargetInfo {
    kind: String,
    title: String,
    url: String,
}

struct Core {
    state: BrowserState,
    reason: Option<String>,
    pid: Option<u32>,
    executable: Option<BrowserExecutable>,
    endpoint: Option<ChromeEndpoint>,
    profile: Option<PathBuf>,
    generation: u64,
    headless: bool,
    control: Option<Control>,
    proc_guard: Option<crate::procs::ProcGuard>,
}

pub struct Shared {
    core: Mutex<Core>,
    pub ownership: Arc<Mutex<OwnershipRegistry>>,
    targets: Mutex<HashMap<String, TargetInfo>>,
    restored: Mutex<HashSet<String>>,
    last_emitted: Mutex<Option<BrowserStatus>>,
    last_conn_change: Mutex<Instant>,
    /// Profile of a launch / adopt in progress (its pid isn't recorded yet).
    launching: Mutex<Option<PathBuf>>,
    emitter: Option<tauri::AppHandle>,
    app_data: PathBuf,
    db: Option<Db>,
}

enum Cmd {
    Ensure(oneshot::Sender<Result<ChromeEndpoint, String>>),
    Stop(oneshot::Sender<Result<(), String>>),
    Restart(Option<bool>, oneshot::Sender<Result<(), String>>),
    ResetProfile(oneshot::Sender<Result<(), String>>),
    SetExecutable(String, oneshot::Sender<Result<(), String>>),
    Quit(bool, oneshot::Sender<()>),
    ControlClosed(u64),
    Tick(u64),
}

#[derive(Clone)]
pub struct Manager {
    tx: mpsc::UnboundedSender<Cmd>,
    pub shared: Arc<Shared>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub async fn get_setting(db: &Db, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
}

impl Manager {
    /// Start the actor. Nothing is launched until something asks for Chrome.
    pub fn start(app_data: PathBuf, db: Option<Db>, emitter: Option<tauri::AppHandle>) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let ownership = Arc::new(Mutex::new(OwnershipRegistry::new(Some(
            app_data.join("browser").join("ownership.json"),
        ))));
        let shared = Arc::new(Shared {
            core: Mutex::new(Core {
                state: BrowserState::Stopped,
                reason: None,
                pid: None,
                executable: None,
                endpoint: None,
                profile: None,
                generation: 0,
                headless: false,
                control: None,
                proc_guard: None,
            }),
            ownership,
            targets: Mutex::new(HashMap::new()),
            restored: Mutex::new(HashSet::new()),
            last_emitted: Mutex::new(None),
            last_conn_change: Mutex::new(Instant::now()),
            launching: Mutex::new(None),
            emitter,
            app_data,
            db,
        });
        let m = Manager { tx, shared };
        let actor = m.clone();
        tauri::async_runtime::spawn(async move { actor.run(rx).await });
        let ticker = m.tx.clone();
        tauri::async_runtime::spawn(async move {
            let mut n = 0u64;
            loop {
                tokio::time::sleep(TICK).await;
                n += 1;
                if ticker.send(Cmd::Tick(n)).is_err() {
                    break;
                }
            }
        });
        m
    }

    async fn ask<T>(&self, f: impl FnOnce(oneshot::Sender<T>) -> Cmd) -> Result<T, String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(f(tx))
            .map_err(|_| "browser manager stopped".to_string())?;
        rx.await.map_err(|_| "browser manager stopped".to_string())
    }

    /// Chrome running (lazy launch / adopt) → its endpoint.
    pub async fn ensure(&self) -> Result<ChromeEndpoint, String> {
        self.ask(Cmd::Ensure).await?
    }
    pub async fn stop(&self) -> Result<(), String> {
        self.ask(Cmd::Stop).await?
    }
    pub async fn restart(&self, headless: Option<bool>) -> Result<(), String> {
        self.ask(|tx| Cmd::Restart(headless, tx)).await?
    }
    pub async fn reset_profile(&self) -> Result<(), String> {
        self.ask(Cmd::ResetProfile).await?
    }
    pub async fn set_executable(&self, path: String) -> Result<(), String> {
        self.ask(|tx| Cmd::SetExecutable(path, tx)).await?
    }
    /// App quit: graceful close, or (keep) just detach.
    pub async fn quit(&self, keep: bool) {
        let _ = self.ask(|tx| Cmd::Quit(keep, tx)).await;
    }

    pub fn note_connection_change(&self) {
        *lock(&self.shared.last_conn_change) = Instant::now();
    }

    pub fn status(&self) -> BrowserStatus {
        self.shared.status()
    }

    pub fn pid(&self) -> Option<u32> {
        lock(&self.shared.core).pid
    }

    /// The pid to signal when the quit budget ran out: the recorded one, or —
    /// while a launch is still in progress — our profile's main process from
    /// `ps`. Blocking.
    pub fn pid_for_quit(&self) -> Option<u32> {
        if let Some(pid) = self.pid() {
            return Some(pid);
        }
        let profile = lock(&self.shared.launching).clone()?;
        find_browser_pid(&crate::procs::ps::snapshot()?, &profile)
    }

    /// Close every tab of the given runs and forget their ownership.
    pub async fn close_run_tabs(&self, run_ids: &[String]) {
        let ids: Vec<String> = {
            let mut own = lock(&self.shared.ownership);
            let ids = run_ids.iter().flat_map(|r| own.forget_run(r)).collect();
            own.save_if_dirty();
            ids
        };
        self.shared.close_targets(ids, TAB_CLOSE_TIMEOUT).await;
        self.shared.emit_if_changed();
    }

    pub async fn close_restored_tabs(&self) {
        let ids: Vec<String> = lock(&self.shared.restored).drain().collect();
        self.shared.close_targets(ids, TAB_CLOSE_TIMEOUT).await;
        self.shared.emit_if_changed();
    }

    /// Bring the browser (or one tab) to front — explicit user actions only.
    pub async fn activate(&self, target: Option<String>) -> Result<(), String> {
        let (control, pid, headless) = {
            let c = lock(&self.shared.core);
            (c.control.clone(), c.pid, c.headless)
        };
        if let (Some(control), Some(t)) = (control, target) {
            control
                .call("Target.activateTarget", json!({ "targetId": t }))
                .await?;
        }
        if !headless {
            if let Some(pid) = pid {
                activate_app(pid);
            }
        }
        Ok(())
    }

    // ---- actor --------------------------------------------------------------

    async fn run(self, mut rx: mpsc::UnboundedReceiver<Cmd>) {
        while let Some(cmd) = rx.recv().await {
            match cmd {
                Cmd::Ensure(reply) => {
                    let r = self.do_ensure().await;
                    let _ = reply.send(r);
                }
                Cmd::Stop(reply) => {
                    let r = self.stop_any(CLOSE_NORMAL).await;
                    let _ = reply.send(r);
                }
                Cmd::Restart(headless, reply) => {
                    if let (Some(h), Some(db)) = (headless, &self.shared.db) {
                        let _ = crate::commands::settings::set_setting(
                            db,
                            "browser_headless",
                            if h { "true" } else { "false" },
                        )
                        .await;
                    }
                    let r = match self.stop_any(CLOSE_NORMAL).await {
                        Ok(()) => self.do_ensure().await.map(|_| ()),
                        Err(e) => Err(e),
                    };
                    let _ = reply.send(r);
                }
                Cmd::ResetProfile(reply) => {
                    let r = match self.stop_any(CLOSE_NORMAL).await {
                        Ok(()) => self.reset_profile_dir().await,
                        Err(e) => Err(e),
                    };
                    let _ = reply.send(r);
                }
                Cmd::SetExecutable(path, reply) => {
                    let r = self.do_set_executable(&path).await;
                    let _ = reply.send(r);
                }
                Cmd::Quit(keep, reply) => {
                    if keep {
                        self.detach_for_quit();
                    } else {
                        self.graceful_close(CLOSE_QUIT).await;
                    }
                    let _ = reply.send(());
                }
                Cmd::ControlClosed(generation) => self.on_control_closed(generation).await,
                Cmd::Tick(n) => self.on_tick(n).await,
            }
        }
    }

    fn set_state(&self, state: BrowserState, reason: Option<String>) {
        {
            let mut c = lock(&self.shared.core);
            c.state = state;
            c.reason = reason;
        }
        self.shared.emit_if_changed();
    }

    async fn do_ensure(&self) -> Result<ChromeEndpoint, String> {
        {
            let c = lock(&self.shared.core);
            if c.state == BrowserState::Running {
                if let Some(ep) = &c.endpoint {
                    return Ok(ep.clone());
                }
            }
        }
        self.set_state(BrowserState::Starting, None);
        let r = self.launch_or_adopt().await;
        *lock(&self.shared.launching) = None;
        match r {
            Ok(ep) => {
                self.set_state(BrowserState::Running, None);
                Ok(ep)
            }
            Err(e) => {
                tracing::warn!(event = "browser_start_failed", reason = %e);
                self.set_state(BrowserState::Unavailable, Some(e.clone()));
                Err(e)
            }
        }
    }

    async fn settings(&self) -> (String, String, bool) {
        let Some(db) = &self.shared.db else {
            return (String::new(), String::new(), false);
        };
        let exe = get_setting(db, "browser_executable")
            .await
            .unwrap_or_default();
        let fam = get_setting(db, "browser_family").await.unwrap_or_default();
        let headless = get_setting(db, "browser_headless").await.as_deref() == Some("true");
        (exe, fam, headless)
    }

    async fn launch_or_adopt(&self) -> Result<ChromeEndpoint, String> {
        let (pinned, family, headless) = self.settings().await;
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
        let detected = if pinned.trim().is_empty() {
            detect_executables(Path::new("/"), &home)
        } else {
            Vec::new()
        };
        let (mut exe, needs_pin) = resolve_executable(&pinned, &family, &detected, Path::is_file)?;
        let profile = profile_dir(&self.shared.app_data, &exe.family);
        std::fs::create_dir_all(&profile).map_err(|e| format!("cannot create profile dir: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&profile, std::fs::Permissions::from_mode(0o700));
        }

        *lock(&self.shared.launching) = Some(profile.clone());
        let input = adopt_input(&profile).await;
        let (dtap, pid, version) = match decide_adopt(&input) {
            AdoptDecision::Adopt { pid } => {
                let dtap = input.dtap.clone().expect("adopt has dtap");
                let version = probe(dtap.port).await.ok();
                tracing::info!(event = "browser_adopted", pid);
                (dtap, Some(pid), version)
            }
            AdoptDecision::Busy { pid } => {
                tracing::info!(event = "browser_profile_busy", pid);
                match wait_for_discovery(&profile, Some(pid)).await {
                    Ok((dtap, version)) => (dtap, Some(pid), Some(version)),
                    Err(_) => {
                        // Our profile's Chrome lives but never became
                        // adoptable: close it (CDP, then signals) and launch
                        // instead of staying unavailable.
                        tracing::warn!(event = "browser_profile_busy_timeout", pid);
                        evict(pid, &profile, CLOSE_NORMAL).await?;
                        launch_fresh(&exe, &profile, headless, true).await?
                    }
                }
            }
            AdoptDecision::Launch { clean } => {
                launch_fresh(&exe, &profile, headless, clean).await?
            }
        };
        exe.version = version
            .as_ref()
            .and_then(|v| v.get("Browser"))
            .and_then(Value::as_str)
            .map(str::to_string);

        if needs_pin {
            if let Some(db) = &self.shared.db {
                let _ = crate::commands::settings::set_setting(db, "browser_executable", &exe.path)
                    .await;
                let _ =
                    crate::commands::settings::set_setting(db, "browser_family", &exe.family).await;
            }
        }

        let endpoint = ChromeEndpoint {
            port: dtap.port,
            ws_path: dtap.ws_path.clone(),
        };
        let generation = {
            let mut c = lock(&self.shared.core);
            c.generation += 1;
            c.generation
        };
        let control = Control::connect(
            &format!("ws://127.0.0.1:{}{}", dtap.port, dtap.ws_path),
            self.shared.clone(),
            generation,
            self.tx.clone(),
        )
        .await?;
        let _ = control
            .call("Target.setDiscoverTargets", json!({ "discover": true }))
            .await;
        let infos = list_targets(&control).await.unwrap_or_default();
        {
            let targets = &mut *lock(&self.shared.targets);
            let alive = replace_targets(targets, &infos);
            let mut own = lock(&self.shared.ownership);
            own.attach_instance(&dtap.instance, generation);
            own.retain_existing(&alive);
            own.save_if_dirty();
            let restored: HashSet<String> = targets
                .iter()
                .filter(|(id, t)| t.kind == "page" && !own.is_owned(id))
                .map(|(id, _)| id.clone())
                .collect();
            *lock(&self.shared.restored) = restored;
        }
        let guard = pid.and_then(|p| {
            crate::procs::track(
                crate::procs::ProcSpec::new(crate::procs::ProcKind::Browser, "Devdy Browser")
                    .no_group(),
                Some(p),
            )
        });
        {
            let mut c = lock(&self.shared.core);
            c.pid = pid;
            c.executable = Some(exe);
            c.endpoint = Some(endpoint.clone());
            c.profile = Some(profile);
            c.headless = headless;
            c.control = Some(control);
            c.proc_guard = guard;
        }
        self.note_connection_change();
        Ok(endpoint)
    }

    /// Chrome is gone: one path for launched and adopted processes.
    fn mark_exited(&self) {
        {
            let mut c = lock(&self.shared.core);
            c.pid = None;
            c.endpoint = None;
            c.control = None;
            c.proc_guard = None;
            c.state = BrowserState::Stopped;
            c.reason = None;
        }
        lock(&self.shared.targets).clear();
        lock(&self.shared.restored).clear();
        {
            let mut own = lock(&self.shared.ownership);
            own.detach_instance();
            own.save_if_dirty();
        }
        tracing::info!(event = "browser_stopped");
        self.shared.emit_if_changed();
    }

    /// Stop / Restart / Reset: the adopted Chrome gracefully, or else a live
    /// Chrome on our profile that was never adopted (e.g. it didn't answer).
    async fn stop_any(&self, timings: CloseTimings) -> Result<(), String> {
        if lock(&self.shared.core).state == BrowserState::Running {
            self.graceful_close(timings).await;
            return Ok(());
        }
        if let Some(family) = self.current_family().await {
            let profile = profile_dir(&self.shared.app_data, &family);
            let rows = tokio::task::spawn_blocking(crate::procs::ps::snapshot)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            if let Some(pid) = find_browser_pid(&rows, &profile) {
                tracing::info!(event = "browser_evict_unadopted", pid);
                evict(pid, &profile, timings).await?;
            }
        }
        if lock(&self.shared.core).state == BrowserState::Unavailable {
            self.set_state(BrowserState::Stopped, None);
        }
        Ok(())
    }

    async fn graceful_close(&self, timings: CloseTimings) {
        let (control, pid, running) = {
            let c = lock(&self.shared.core);
            (c.control.clone(), c.pid, c.state == BrowserState::Running)
        };
        if !running {
            return;
        }
        self.set_state(BrowserState::Stopping, None);
        let owned: Vec<String> = lock(&self.shared.ownership).all_owned();
        self.shared.close_targets(owned, TAB_CLOSE_TIMEOUT).await;
        if let Some(c) = &control {
            let _ = tokio::time::timeout(timings.browser_close, c.call("Browser.close", json!({})))
                .await;
        }
        if let Some(pid) = pid {
            if !wait_dead(pid, timings.exit_wait).await {
                signal(pid, libc_sig::TERM);
                if !wait_dead(pid, timings.term_wait).await {
                    signal(pid, libc_sig::KILL);
                    wait_dead(pid, Duration::from_secs(2)).await;
                }
            }
        }
        self.mark_exited();
    }

    /// keep-on-quit: leave Chrome running, persist ownership for re-adoption.
    fn detach_for_quit(&self) {
        lock(&self.shared.ownership).save_if_dirty();
        let mut c = lock(&self.shared.core);
        c.control = None;
        // Keep it out of "released" bookkeeping noise: the entry becomes an
        // orphan of this session and is forgotten by the next startup sweep.
        if let Some(g) = c.proc_guard.take() {
            std::mem::forget(g);
        }
    }

    async fn on_control_closed(&self, generation: u64) {
        let (same, pid) = {
            let c = lock(&self.shared.core);
            (
                c.generation == generation && c.state == BrowserState::Running,
                c.pid,
            )
        };
        if !same {
            return;
        }
        if let Some(p) = pid {
            if !wait_dead(p, Duration::from_secs(1)).await {
                // Still alive (connection hiccup): reconnect on the next tick;
                // the liveness poll decides.
                lock(&self.shared.core).control = None;
                return;
            }
        }
        self.mark_exited();
    }

    async fn on_tick(&self, n: u64) {
        let (running, pid, has_control) = {
            let c = lock(&self.shared.core);
            (c.state == BrowserState::Running, c.pid, c.control.is_some())
        };
        if running {
            if let Some(pid) = pid {
                if !alive(pid) {
                    self.mark_exited();
                    return;
                }
            }
            if !has_control {
                // Reconnect a dropped manager connection.
                let ep = lock(&self.shared.core).endpoint.clone();
                let generation = lock(&self.shared.core).generation;
                if let Some(ep) = ep {
                    if let Ok(c) = Control::connect(
                        &format!("ws://127.0.0.1:{}{}", ep.port, ep.ws_path),
                        self.shared.clone(),
                        generation,
                        self.tx.clone(),
                    )
                    .await
                    {
                        let _ = c
                            .call("Target.setDiscoverTargets", json!({ "discover": true }))
                            .await;
                        // Events were missed while disconnected: re-list.
                        if let Some(infos) = list_targets(&c).await {
                            let alive = replace_targets(&mut lock(&self.shared.targets), &infos);
                            lock(&self.shared.restored).retain(|id| alive.contains(id));
                            let mut own = lock(&self.shared.ownership);
                            own.retain_existing(&alive);
                            own.save_if_dirty();
                        }
                        lock(&self.shared.core).control = Some(c);
                    }
                }
            }
        }
        if !running {
            self.refresh_idle_status().await;
        }
        lock(&self.shared.ownership).save_if_dirty();
        if running && n.is_multiple_of(6) {
            self.housekeeping().await;
        }
        self.shared.emit_if_changed();
    }

    /// While Chrome isn't running, show the pinned executable and the headless
    /// setting in the status (they only apply at the next launch).
    async fn refresh_idle_status(&self) {
        if self.shared.db.is_none() {
            return;
        }
        let (pinned, family, headless) = self.settings().await;
        let mut c = lock(&self.shared.core);
        if matches!(
            c.state,
            BrowserState::Running | BrowserState::Starting | BrowserState::Stopping
        ) {
            return;
        }
        c.headless = headless;
        c.executable = (!pinned.trim().is_empty()).then(|| BrowserExecutable {
            family: if family.trim().is_empty() {
                family_for_path(&pinned)
            } else {
                family
            },
            path: pinned,
            version: None,
        });
    }

    /// Tab GC + idle close (every ~30 s).
    async fn housekeeping(&self) {
        let Some(db) = self.shared.db.clone() else {
            return;
        };
        let close_after: u64 = get_setting(&db, "browser_close_tabs_after_minutes")
            .await
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(1440);
        let stale = lock(&self.shared.ownership).gc_candidates(now_ms(), close_after * 60_000);
        if !stale.is_empty() {
            tracing::info!(event = "browser_tab_gc", tabs = stale.len());
            self.shared.close_targets(stale, TAB_CLOSE_TIMEOUT).await;
        }
        let idle_min: u64 = get_setting(&db, "browser_idle_close_minutes")
            .await
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        let conns = lock(&self.shared.ownership).total_connections();
        let idle_for = lock(&self.shared.last_conn_change).elapsed();
        if idle_min > 0 && conns == 0 && idle_for >= Duration::from_secs(idle_min * 60) {
            tracing::info!(event = "browser_idle_close");
            self.graceful_close(CLOSE_NORMAL).await;
        }
    }

    async fn current_family(&self) -> Option<String> {
        if let Some(e) = &lock(&self.shared.core).executable {
            return Some(e.family.clone());
        }
        let (pinned, family, _) = self.settings().await;
        if !family.trim().is_empty() {
            return Some(family);
        }
        if !pinned.trim().is_empty() {
            return Some(family_for_path(&pinned));
        }
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
        detect_executables(Path::new("/"), &home)
            .first()
            .map(|e| e.family.clone())
    }

    async fn reset_profile_dir(&self) -> Result<(), String> {
        let Some(family) = self.current_family().await else {
            return Ok(());
        };
        let dir = profile_dir(&self.shared.app_data, &family);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| format!("cannot delete profile: {e}"))?;
        }
        tracing::info!(event = "browser_profile_reset", family = %family);
        Ok(())
    }

    async fn do_set_executable(&self, path: &str) -> Result<(), String> {
        let p = Path::new(path.trim());
        if !p.is_file() {
            return Err(format!("not an executable file: {}", p.display()));
        }
        let family = family_for_path(&p.to_string_lossy());
        let current = lock(&self.shared.core).executable.clone();
        if current
            .as_ref()
            .is_some_and(|c| c.path != p.to_string_lossy())
        {
            self.graceful_close(CLOSE_NORMAL).await;
        }
        if let Some(db) = &self.shared.db {
            crate::commands::settings::set_setting(db, "browser_executable", &p.to_string_lossy())
                .await?;
            crate::commands::settings::set_setting(db, "browser_family", &family).await?;
        }
        if lock(&self.shared.core).state == BrowserState::Unavailable {
            self.set_state(BrowserState::Stopped, None);
        }
        Ok(())
    }
}

impl Shared {
    pub fn status(&self) -> BrowserStatus {
        let c = lock(&self.core);
        let targets = lock(&self.targets);
        let mut restored_tabs: Vec<RestoredTab> = lock(&self.restored)
            .iter()
            .filter_map(|id| {
                targets.get(id).map(|t| RestoredTab {
                    target_id: id.clone(),
                    title: t.title.clone(),
                    url: t.url.clone(),
                })
            })
            .collect();
        restored_tabs.sort_by(|a, b| a.target_id.cmp(&b.target_id));
        let runs = lock(&self.ownership)
            .run_counts()
            .into_iter()
            .map(|(run_id, tabs)| RunTabs { run_id, tabs })
            .collect();
        BrowserStatus {
            state: c.state,
            reason: c.reason.clone(),
            pid: c.pid,
            executable: c.executable.clone(),
            headless: c.headless,
            restored_tabs,
            runs,
        }
    }

    pub fn emit_if_changed(&self) {
        let s = self.status();
        {
            let mut last = lock(&self.last_emitted);
            if last.as_ref() == Some(&s) {
                return;
            }
            *last = Some(s.clone());
        }
        if let Some(app) = &self.emitter {
            use tauri::Emitter;
            let _ = app.emit(STATUS_EVENT, s);
        }
    }

    /// Close tabs concurrently, each waited on for at most `per_tab`.
    async fn close_targets(&self, ids: Vec<String>, per_tab: Duration) {
        if ids.is_empty() {
            return;
        }
        let control = lock(&self.core).control.clone();
        let Some(control) = control else {
            let mut own = lock(&self.ownership);
            for id in &ids {
                own.release(id);
            }
            return;
        };
        let pages: Vec<String> = lock(&self.targets)
            .iter()
            .filter(|(_, t)| t.kind == "page")
            .map(|(id, _)| id.clone())
            .collect();
        if needs_blank_tab(&pages, &ids) {
            let create = control.call(
                "Target.createTarget",
                json!({ "url": "about:blank", "background": true }),
            );
            let _ = tokio::time::timeout(per_tab, create).await;
        }
        futures_util::future::join_all(ids.iter().map(|id| {
            let call = control.call("Target.closeTarget", json!({ "targetId": id }));
            tokio::time::timeout(per_tab, call)
        }))
        .await;
        let mut own = lock(&self.ownership);
        let mut restored = lock(&self.restored);
        for id in &ids {
            own.release(id);
            restored.remove(id);
        }
        own.save_if_dirty();
    }
}

/// `Target.getTargets` on the manager's connection (None on failure).
async fn list_targets(control: &Control) -> Option<Vec<Value>> {
    control
        .call("Target.getTargets", json!({}))
        .await
        .ok()?
        .get("targetInfos")?
        .as_array()
        .cloned()
}

/// Replace the target map with a fresh listing; returns the live target ids.
fn replace_targets(targets: &mut HashMap<String, TargetInfo>, infos: &[Value]) -> HashSet<String> {
    targets.clear();
    for t in infos {
        if let Some((id, info)) = target_info(t) {
            targets.insert(id, info);
        }
    }
    targets.keys().cloned().collect()
}

fn target_info(t: &Value) -> Option<(String, TargetInfo)> {
    let id = t.get("targetId")?.as_str()?.to_string();
    Some((
        id,
        TargetInfo {
            kind: t
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            title: t
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            url: t
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        },
    ))
}

// ---- manager CDP connection ---------------------------------------------------

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

#[derive(Clone)]
pub struct Control {
    tx: mpsc::UnboundedSender<String>,
    pending: Pending,
    next: Arc<AtomicU64>,
}

impl Control {
    async fn connect(
        url: &str,
        shared: Arc<Shared>,
        generation: u64,
        actor: mpsc::UnboundedSender<Cmd>,
    ) -> Result<Control, String> {
        let (ws, _) = tokio::time::timeout(CALL_TIMEOUT, tokio_tungstenite::connect_async(url))
            .await
            .map_err(|_| "browser connection timed out".to_string())?
            .map_err(|_| "cannot connect to the browser".to_string())?;
        let (mut sink, mut stream) = ws.split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let pending: Pending = Default::default();
        tauri::async_runtime::spawn(async move {
            while let Some(text) = rx.recv().await {
                if sink
                    .send(tokio_tungstenite::tungstenite::Message::Text(text))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            let _ = sink.close().await;
        });
        let p2 = pending.clone();
        tauri::async_runtime::spawn(async move {
            use tokio_tungstenite::tungstenite::Message;
            while let Some(msg) = stream.next().await {
                let text = match msg {
                    Ok(Message::Text(t)) => t,
                    Ok(Message::Close(_)) | Err(_) => break,
                    Ok(_) => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if let Some(id) = v.get("id").and_then(Value::as_u64) {
                    if let Some(tx) = lock(&p2).remove(&id) {
                        let r = match v.get("error") {
                            Some(e) => Err(e
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("cdp error")
                                .to_string()),
                            None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                        };
                        let _ = tx.send(r);
                    }
                    continue;
                }
                let params = v.get("params");
                match v.get("method").and_then(Value::as_str) {
                    Some("Target.targetCreated") | Some("Target.targetInfoChanged") => {
                        if let Some((id, info)) = params
                            .and_then(|p| p.get("targetInfo"))
                            .and_then(target_info)
                        {
                            lock(&shared.targets).insert(id, info);
                        }
                    }
                    Some("Target.targetDestroyed") => {
                        if let Some(id) = params
                            .and_then(|p| p.get("targetId"))
                            .and_then(Value::as_str)
                        {
                            lock(&shared.targets).remove(id);
                            lock(&shared.restored).remove(id);
                            lock(&shared.ownership).release(id);
                            shared.emit_if_changed();
                        }
                    }
                    _ => {}
                }
            }
            lock(&p2).clear();
            let _ = actor.send(Cmd::ControlClosed(generation));
        });
        Ok(Control {
            tx,
            pending,
            next: Arc::new(AtomicU64::new(1)),
        })
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(id, tx);
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        if self.tx.send(msg).is_err() {
            lock(&self.pending).remove(&id);
            return Err("browser connection closed".into());
        }
        match tokio::time::timeout(CALL_TIMEOUT, rx).await {
            Ok(Ok(r)) => r,
            _ => {
                lock(&self.pending).remove(&id);
                Err(format!("{method} timed out"))
            }
        }
    }
}

// ---- process helpers ----------------------------------------------------------

mod libc_sig {
    #[cfg(unix)]
    pub const TERM: i32 = libc::SIGTERM;
    #[cfg(unix)]
    pub const KILL: i32 = libc::SIGKILL;
    #[cfg(not(unix))]
    pub const TERM: i32 = 15;
    #[cfg(not(unix))]
    pub const KILL: i32 = 9;
}

pub fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn signal(pid: u32, sig: i32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, sig);
    }
    #[cfg(not(unix))]
    let _ = (pid, sig);
}

/// Wait until `pid` is gone; `true` if it exited within `wait`.
async fn wait_dead(pid: u32, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if !alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// SIGTERM → SIGKILL after `wait`, blocking (quit fallback when the actor is
/// stuck).
pub fn terminate_blocking(pid: u32, wait: Duration) {
    if !alive(pid) {
        return;
    }
    signal(pid, libc_sig::TERM);
    let deadline = Instant::now() + wait;
    while alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(150));
    }
    if alive(pid) {
        signal(pid, libc_sig::KILL);
    }
}

fn activate_app(pid: u32) {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
        if let Some(app) =
            NSRunningApplication::runningApplicationWithProcessIdentifier(pid as libc::pid_t)
        {
            #[allow(deprecated)]
            let _ = app.activateWithOptions(
                NSApplicationActivationOptions::ActivateAllWindows
                    | NSApplicationActivationOptions::ActivateIgnoringOtherApps,
            );
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = pid;
}

fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap_or_default()
}

/// `GET http://127.0.0.1:<port>/json/version`.
pub async fn probe(port: u16) -> Result<Value, String> {
    let r = http_client()
        .get(format!("http://127.0.0.1:{port}/json/version"))
        .send()
        .await
        .map_err(|_| "browser not reachable".to_string())?;
    if !r.status().is_success() {
        return Err("browser not reachable".into());
    }
    r.json::<Value>()
        .await
        .map_err(|_| "bad browser version reply".to_string())
}

fn read_dtap(profile: &Path) -> Option<DevToolsActivePort> {
    parse_devtools_active_port(&std::fs::read_to_string(profile.join("DevToolsActivePort")).ok()?)
}

async fn adopt_input(profile: &Path) -> AdoptInput {
    let dtap = read_dtap(profile);
    let probe_ok = match &dtap {
        Some(d) => probe(d.port).await.is_ok(),
        None => false,
    };
    let listeners = match (&dtap, probe_ok) {
        (Some(d), true) => listener_pids(d.port).await,
        _ => Listeners::Unknown,
    };
    let rows = tokio::task::spawn_blocking(crate::procs::ps::snapshot)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let verified_pid = find_browser_pid(&rows, profile);
    let lock_pid = std::fs::read_link(profile.join("SingletonLock"))
        .ok()
        .and_then(|t| parse_singleton_lock(&t.to_string_lossy()));
    let lock_pid_is_ours = lock_pid.is_some_and(|p| {
        rows.iter()
            .any(|r| r.pid == p && !r.is_zombie() && is_browser_process_for(&r.command, profile))
    });
    AdoptInput {
        dtap,
        probe_ok,
        verified_pid,
        lock_pid,
        lock_pid_is_ours,
        listeners,
    }
}

/// Launch Chrome on `profile` and wait for its discovery file.
async fn launch_fresh(
    exe: &BrowserExecutable,
    profile: &Path,
    headless: bool,
    clean: bool,
) -> Result<(DevToolsActivePort, Option<u32>, Option<Value>), String> {
    if clean {
        remove_stale_files(profile);
    }
    let _ = std::fs::remove_file(profile.join("DevToolsActivePort"));
    spawn_chrome(exe, profile, headless)?;
    let (dtap, version) = wait_for_discovery(profile, None).await?;
    let pid = find_pid_with_retry(profile).await;
    tracing::info!(event = "browser_launched", family = %exe.family, headless);
    Ok((dtap, pid, Some(version)))
}

/// `Browser.close` on a Chrome's own CDP endpoint (best effort, bounded).
async fn cdp_browser_close(port: u16, ws_path: &str, wait: Duration) {
    use tokio_tungstenite::tungstenite::Message;
    let url = format!("ws://127.0.0.1:{port}{ws_path}");
    let _ = tokio::time::timeout(wait, async {
        let (mut ws, _) = tokio_tungstenite::connect_async(&url).await.ok()?;
        let close = json!({ "id": 1, "method": "Browser.close" }).to_string();
        ws.send(Message::Text(close)).await.ok()?;
        let _ = ws.next().await;
        Some(())
    })
    .await;
}

/// Get rid of a live profile Chrome Devdy didn't adopt (see [`evict_plan`]).
/// Errors only when it is still alive afterwards.
async fn evict(pid: u32, profile: &Path, timings: CloseTimings) -> Result<(), String> {
    let rows = tokio::task::spawn_blocking(crate::procs::ps::snapshot)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let still_ours = rows
        .iter()
        .any(|r| r.pid == pid && !r.is_zombie() && is_browser_process_for(&r.command, profile));
    let dtap = read_dtap(profile);
    let mut port_is_its = false;
    if let (true, Some(d)) = (still_ours, &dtap) {
        let probe_ok = probe(d.port).await.is_ok();
        port_is_its = probe_ok && served_by(&listener_pids(d.port).await, pid, probe_ok);
    }
    for step in evict_plan(still_ours, port_is_its) {
        let gone = match (step, &dtap) {
            (EvictStep::CdpClose, Some(d)) => {
                cdp_browser_close(d.port, &d.ws_path, timings.browser_close).await;
                wait_dead(pid, timings.exit_wait).await
            }
            (EvictStep::CdpClose, None) => false,
            (EvictStep::Term, _) => {
                signal(pid, libc_sig::TERM);
                wait_dead(pid, timings.term_wait).await
            }
            (EvictStep::Kill, _) => {
                signal(pid, libc_sig::KILL);
                wait_dead(pid, Duration::from_secs(2)).await
            }
        };
        if gone {
            return Ok(());
        }
    }
    if still_ours && alive(pid) {
        return Err(format!("browser profile is in use by process {pid}"));
    }
    Ok(())
}

fn remove_stale_files(profile: &Path) {
    for f in [
        "DevToolsActivePort",
        "SingletonLock",
        "SingletonSocket",
        "SingletonCookie",
    ] {
        let _ = std::fs::remove_file(profile.join(f));
    }
}

/// Wait for `DevToolsActivePort` to answer. With `expect_pid` (a Chrome we
/// didn't launch), the port must be served by that process.
async fn wait_for_discovery(
    profile: &Path,
    expect_pid: Option<u32>,
) -> Result<(DevToolsActivePort, Value), String> {
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    loop {
        if let Some(d) = read_dtap(profile) {
            if let Ok(v) = probe(d.port).await {
                let served = match expect_pid {
                    Some(pid) => served_by(&listener_pids(d.port).await, pid, true),
                    None => true,
                };
                if served {
                    return Ok((d, v));
                }
            }
        }
        if Instant::now() >= deadline {
            return Err("browser did not start in time".into());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn find_pid_with_retry(profile: &Path) -> Option<u32> {
    for _ in 0..20 {
        let rows = tokio::task::spawn_blocking(crate::procs::ps::snapshot)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if let Some(p) = find_browser_pid(&rows, profile) {
            return Some(p);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    None
}

/// Start Chrome without making it Devdy's long-lived child: headed through
/// `open -g -n -a` (no activation), headless in its own process group with a
/// reaper thread.
fn spawn_chrome(exe: &BrowserExecutable, profile: &Path, headless: bool) -> Result<(), String> {
    let flags = launch_flags(profile, headless);
    if !headless {
        if let Some(bundle) = app_bundle(Path::new(&exe.path)) {
            let status = std::process::Command::new("/usr/bin/open")
                .arg("-g")
                .arg("-n")
                .arg("-a")
                .arg(&bundle)
                .arg("--args")
                .args(&flags)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map_err(|e| format!("cannot launch the browser: {e}"))?;
            if !status.success() {
                return Err("cannot launch the browser".into());
            }
            return Ok(());
        }
    }
    let mut cmd = std::process::Command::new(&exe.path);
    cmd.args(&flags)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot launch the browser: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "").unwrap();
    }

    #[test]
    fn detects_executables_in_order_with_a_fake_root() {
        let root =
            std::env::temp_dir().join(format!("devdy-browser-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("Users/me");
        touch(&root.join("Applications/Brave Browser.app/Contents/MacOS/Brave Browser"));
        touch(&home.join("Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
        touch(&root.join("Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"));
        let cache = home.join("Library/Caches/ms-playwright");
        touch(&cache.join("chromium-1200/chrome-mac/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"));
        touch(&cache.join("chromium-1260/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"));
        touch(&cache.join("chromium_headless_shell-1300/x"));

        let found = detect_executables(&root, &home);
        let fams: Vec<&str> = found.iter().map(|e| e.family.as_str()).collect();
        assert_eq!(fams, vec!["chrome", "edge", "brave", "chrome-for-testing"]);
        assert!(found[3].path.contains("chromium-1260"));
        assert!(found[0].path.starts_with(&*home.to_string_lossy()));

        assert!(detect_executables(&root.join("nope"), &root.join("nohome")).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn family_and_bundle_from_path() {
        let p = "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary";
        assert_eq!(family_for_path(p), "chrome-canary");
        assert_eq!(
            app_bundle(Path::new(p)).unwrap(),
            PathBuf::from("/Applications/Google Chrome Canary.app")
        );
        assert_eq!(
            family_for_path(
                "/x/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
            ),
            "chrome-for-testing"
        );
        assert_eq!(family_for_path("/opt/weird/chrome"), "chromium");
        assert_eq!(app_bundle(Path::new("/usr/bin/chromium")), None);
    }

    #[test]
    fn launch_flags_include_the_required_set() {
        let f = launch_flags(Path::new("/A S/profile-chrome"), false);
        for want in [
            "--user-data-dir=/A S/profile-chrome",
            "--remote-debugging-port=0",
            "--remote-debugging-address=127.0.0.1",
            "--restore-last-session",
            "--use-mock-keychain",
            "--password-store=basic",
            "--no-first-run",
            "--no-default-browser-check",
        ] {
            assert!(f.iter().any(|x| x == want), "{want}");
        }
        assert!(!f.iter().any(|x| x.starts_with("--headless")));
        assert!(launch_flags(Path::new("/p"), true)
            .iter()
            .any(|x| x == "--headless=new"));
        assert_eq!(
            profile_dir(Path::new("/data"), "edge"),
            PathBuf::from("/data/browser/profile-edge")
        );
    }

    #[test]
    fn parses_devtools_active_port() {
        let d = parse_devtools_active_port("53123\n/devtools/browser/0f1e-22aa\n").unwrap();
        assert_eq!(d.port, 53123);
        assert_eq!(d.ws_path, "/devtools/browser/0f1e-22aa");
        assert_eq!(d.instance, "0f1e-22aa");
        assert!(parse_devtools_active_port("").is_none());
        assert!(parse_devtools_active_port("0\n/devtools/browser/x").is_none());
        assert!(parse_devtools_active_port("abc\n/devtools/browser/x").is_none());
        assert!(parse_devtools_active_port("123\n").is_none());
        assert!(parse_devtools_active_port("123\n/devtools/page/x").is_none());
    }

    #[test]
    fn recognizes_our_main_browser_process_only() {
        let prof = Path::new(
            "/Users/me/Library/Application Support/vn.papay.devdy/browser/profile-chrome",
        );
        let main = format!(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --user-data-dir={} --remote-debugging-port=0",
            prof.display()
        );
        let helper = format!("{main} --type=renderer");
        let other = main.replace("profile-chrome", "profile-chrome-x");
        assert!(is_browser_process_for(&main, prof));
        assert!(!is_browser_process_for(&helper, prof));
        assert!(!is_browser_process_for(&other, prof));
        assert!(!is_browser_process_for(
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            prof
        ));
        assert_eq!(parse_singleton_lock("my-host.local-4242"), Some(4242));
        assert_eq!(parse_singleton_lock("garbage"), None);
    }

    fn dtap() -> Option<DevToolsActivePort> {
        parse_devtools_active_port("1\n/devtools/browser/g")
    }

    #[test]
    fn adopt_vs_launch_decisions() {
        // Live, answering, verified, serving the port → adopt.
        let i = AdoptInput {
            dtap: dtap(),
            probe_ok: true,
            verified_pid: Some(7),
            listeners: Listeners::Pids(vec![7]),
            ..Default::default()
        };
        assert_eq!(decide_adopt(&i), AdoptDecision::Adopt { pid: 7 });
        // lsof failed: fall back to ps-verified pid + answering port.
        let i = AdoptInput {
            listeners: Listeners::Failed,
            ..i
        };
        assert_eq!(decide_adopt(&i), AdoptDecision::Adopt { pid: 7 });
        // Our Chrome lives but the port is served by someone else (stale file,
        // reused port) or the listener is unknown → never adopt that endpoint.
        for listeners in [
            Listeners::Pids(vec![99]),
            Listeners::Pids(vec![]),
            Listeners::Unknown,
        ] {
            let i = AdoptInput {
                dtap: dtap(),
                probe_ok: true,
                verified_pid: Some(7),
                listeners,
                ..Default::default()
            };
            assert_eq!(decide_adopt(&i), AdoptDecision::Busy { pid: 7 });
        }
        // Something answers on the port but it isn't our profile → launch, clean.
        let i = AdoptInput {
            dtap: dtap(),
            probe_ok: true,
            ..Default::default()
        };
        assert_eq!(decide_adopt(&i), AdoptDecision::Launch { clean: true });
        // Our Chrome lives but doesn't answer → wait, never delete its files.
        let i = AdoptInput {
            dtap: dtap(),
            probe_ok: false,
            verified_pid: Some(7),
            ..Default::default()
        };
        assert_eq!(decide_adopt(&i), AdoptDecision::Busy { pid: 7 });
        let i = AdoptInput {
            lock_pid: Some(9),
            lock_pid_is_ours: true,
            ..Default::default()
        };
        assert_eq!(decide_adopt(&i), AdoptDecision::Busy { pid: 9 });
        // Stale lock (dead / recycled pid) → clean then launch.
        let i = AdoptInput {
            dtap: dtap(),
            lock_pid: Some(9),
            ..Default::default()
        };
        assert_eq!(decide_adopt(&i), AdoptDecision::Launch { clean: true });
        // Fresh profile.
        assert_eq!(
            decide_adopt(&AdoptInput::default()),
            AdoptDecision::Launch { clean: false }
        );
    }

    #[test]
    fn executable_resolution_never_switches_silently() {
        let det = vec![BrowserExecutable {
            family: "edge".into(),
            path: "/e".into(),
            version: None,
        }];
        let (e, pin) = resolve_executable("", "", &det, |_| true).unwrap();
        assert_eq!((e.family.as_str(), pin), ("edge", true));
        let (e, pin) = resolve_executable("/c", "chrome", &det, |_| true).unwrap();
        assert_eq!(
            (e.path.as_str(), e.family.as_str(), pin),
            ("/c", "chrome", false)
        );
        let err = resolve_executable("/gone", "chrome", &det, |_| false).unwrap_err();
        assert!(err.contains("pinned browser not found"));
        assert!(resolve_executable("", "", &[], |_| true).is_err());
    }

    #[test]
    fn listener_check_falls_back_only_when_lsof_failed() {
        assert!(served_by(&Listeners::Pids(vec![3, 7]), 7, true));
        assert!(!served_by(&Listeners::Pids(vec![3]), 7, true));
        assert!(!served_by(&Listeners::Pids(vec![]), 7, true));
        assert!(served_by(&Listeners::Failed, 7, true));
        assert!(!served_by(&Listeners::Failed, 7, false));
        assert!(!served_by(&Listeners::Unknown, 7, true));
    }

    #[test]
    fn eviction_closes_over_cdp_first_and_never_touches_a_reused_pid() {
        use EvictStep::*;
        assert_eq!(evict_plan(true, true), vec![CdpClose, Term, Kill]);
        assert_eq!(evict_plan(true, false), vec![Term, Kill]);
        assert!(evict_plan(false, true).is_empty());
        assert!(evict_plan(false, false).is_empty());
    }

    #[test]
    fn parses_lsof_listener_pids() {
        assert_eq!(parse_lsof_pids("p123\nf45\np77\n"), vec![123, 77]);
        assert!(parse_lsof_pids("").is_empty());
        assert!(parse_lsof_pids("garbage\npabc").is_empty());
    }

    #[test]
    fn a_fresh_target_listing_replaces_the_old_one() {
        let mut targets = HashMap::new();
        replace_targets(&mut targets, &[json!({"targetId":"gone","type":"page"})]);
        let alive = replace_targets(
            &mut targets,
            &[
                json!({"targetId":"a","type":"page","title":"A"}),
                json!({"type":"page"}),
            ],
        );
        assert_eq!(alive, HashSet::from(["a".to_string()]));
        assert_eq!(targets["a"].title, "A");
        assert!(!targets.contains_key("gone"));
    }

    /// A manager whose control connection never answers: closing tabs must
    /// still finish within one per-tab timeout (concurrently) and release them.
    #[tokio::test]
    async fn closing_tabs_is_concurrent_and_bounded() {
        let data = std::env::temp_dir().join(format!("devdy-browser-close-{}", std::process::id()));
        let m = Manager::start(data.clone(), None, None);
        let (tx, _rx) = mpsc::unbounded_channel();
        lock(&m.shared.core).control = Some(Control {
            tx,
            pending: Default::default(),
            next: Arc::new(AtomicU64::new(1)),
        });
        let ids: Vec<String> = (0..8).map(|i| format!("t{i}")).collect();
        {
            let mut own = lock(&m.shared.ownership);
            own.attach_instance("g", 1);
            for id in &ids {
                own.claim(id, "run");
            }
        }
        let started = Instant::now();
        m.shared
            .close_targets(ids, Duration::from_millis(200))
            .await;
        assert!(
            started.elapsed() < Duration::from_millis(1000),
            "{:?}",
            started.elapsed()
        );
        assert!(lock(&m.shared.ownership).all_owned().is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn keeps_a_blank_tab_when_closing_everything() {
        let pages = vec!["a".to_string(), "b".to_string()];
        assert!(needs_blank_tab(&pages, &pages));
        assert!(!needs_blank_tab(&pages, &["a".to_string()]));
        assert!(!needs_blank_tab(&pages, &[]));
    }

    /// Real headless Chrome: launch, discover, adopt-on-second-ensure, graceful
    /// stop. Never run by default (`DEVDY_TEST_CHROME=1 cargo test -- --ignored`);
    /// uses `DEVDY_TEST_CHROME_PATH` or the first detected executable.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn real_chrome_headless_lifecycle() {
        if std::env::var("DEVDY_TEST_CHROME").as_deref() != Ok("1") {
            return;
        }
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
        let exe = std::env::var("DEVDY_TEST_CHROME_PATH")
            .ok()
            .unwrap_or_else(|| {
                detect_executables(Path::new("/"), &home)
                    .first()
                    .expect("a browser")
                    .path
                    .clone()
            });
        crate::commands::settings::set_setting(&db, "browser_executable", &exe)
            .await
            .unwrap();
        crate::commands::settings::set_setting(&db, "browser_headless", "true")
            .await
            .unwrap();
        let data = std::env::temp_dir().join(format!("devdy-browser-it-{}", std::process::id()));
        let m = Manager::start(data.clone(), Some(db), None);
        let ep = m.ensure().await.expect("launch");
        assert!(probe(ep.port).await.is_ok());
        assert_eq!(m.status().state, BrowserState::Running);
        assert_eq!(m.ensure().await.unwrap(), ep);
        let pid = m.pid().expect("pid");
        m.stop().await.unwrap();
        assert!(!alive(pid));
        assert_eq!(m.status().state, BrowserState::Stopped);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn status_serializes_camel_case() {
        let s = BrowserStatus {
            state: BrowserState::Unavailable,
            reason: Some("x".into()),
            pid: None,
            executable: Some(BrowserExecutable {
                family: "chrome-for-testing".into(),
                path: "/p".into(),
                version: None,
            }),
            headless: false,
            restored_tabs: vec![RestoredTab {
                target_id: "t".into(),
                title: "".into(),
                url: "".into(),
            }],
            runs: vec![RunTabs {
                run_id: "r".into(),
                tabs: 2,
            }],
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["state"], "unavailable");
        assert_eq!(v["restoredTabs"][0]["targetId"], "t");
        assert_eq!(v["runs"][0]["runId"], "r");
        assert!(v.get("pid").is_none());
        assert_eq!(v["executable"]["family"], "chrome-for-testing");
    }
}
