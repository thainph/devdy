//! Agent-SDK sidecar integration.
//!
//! Replaces the direct `claude` subprocess for the Claude engine. We spawn the
//! Node sidecar (`sidecar/index.mjs`), which hosts `@anthropic-ai/claude-agent-sdk`
//! and bridges to us over NDJSON on stdin/stdout:
//!
//! - Raw stream-json SDK messages are emitted verbatim → parsed exactly like the
//!   old CLI output and forwarded, coalesced per ~40ms, as arrays on
//!   `run:events:<run_id>` (see `EventBatch`).
//! - Control messages are namespaced `_devdy_*`:
//!     `_devdy_permission_request` → emitted on `run:permission_request:<run_id>`;
//!         the frontend answers via `respond_permission`, which writes a
//!         `permission_response` line back to the sidecar's stdin.
//!     `_devdy_stderr` / `_devdy_error` → surfaced on `run:output:<run_id>`.
//!     `_devdy_ready` / `_devdy_done` / `_devdy_closed` → lifecycle, swallowed.
//!
//! Engines: the sidecar runs on Devdy's managed node and drives the managed
//! `claude` / `codex` binary (`engines::resolve`, see [`SidecarLaunch`]), never a
//! CLI or node installed on the machine. Auth: that CLI reads the same macOS
//! Keychain login as `claude` — so runs bill against the subscription, no API key.

use crate::engines::{self, Engine, EngineError, EngineLease};
use crate::runs::liveness::{
    Action as LivenessAction, Liveness, SIDECAR_EXIT_GRACE, WATCHDOG_TICK,
};
use crate::runs::permission::PermissionRequestEvent;
use crate::runs::{RunRegistry, TurnEnd};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{ChildStderr, ChildStdout};
use tokio::sync::Mutex as TokioMutex;

const CLAUDE_AUTH_OVERRIDE_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_PROFILE",
];

/// Apply a Devdy-managed Claude profile to a spawned sidecar/CLI.
///
/// We only clear auth override env vars when a managed profile is selected, so
/// legacy installs that intentionally launch Devdy with global env auth keep the
/// old behavior until they opt into Claude accounts.
pub fn apply_claude_config_dir(cmd: &mut tokio::process::Command, config_dir: Option<&str>) {
    let Some(config_dir) = config_dir.map(str::trim).filter(|v| !v.is_empty()) else {
        return;
    };
    for key in CLAUDE_AUTH_OVERRIDE_ENV {
        cmd.env_remove(key);
    }
    cmd.env("CLAUDE_CONFIG_DIR", config_dir);
}

/// Give MCP tool calls a generous ceiling so long-blocking loopback tools aren't
/// aborted by the client's default tool timeout with "The operation timed out."
/// The conductor's `session_wait` streams progress and can block up to its
/// ~10-minute cap; without a high ceiling the client kills the call early and the
/// model never sees the real `waited_ms` (it then misreports the `timeout_ms`
/// ceiling as the elapsed wait). Respects an explicit user-provided value.
pub fn apply_mcp_tool_timeout(cmd: &mut tokio::process::Command) {
    if std::env::var_os("MCP_TOOL_TIMEOUT").is_none() {
        // 15 min — comfortably above session_wait's 10-min cap.
        cmd.env("MCP_TOOL_TIMEOUT", "900000");
    }
}

/// Map a Devdy permission mode onto a permission mode the Agent SDK accepts.
/// Unknown/legacy modes (`auto`, `dontAsk`) fall back to `default`.
pub fn sdk_permission_mode(mode: &str) -> &'static str {
    match mode {
        "acceptEdits" => "acceptEdits",
        "bypassPermissions" => "bypassPermissions",
        "plan" => "plan",
        _ => "default",
    }
}

/// A sidecar launch: the managed `node` that runs it, the managed engine it
/// drives (`claude` / `codex`), and its entry script. Both leases must stay
/// alive for as long as the spawned process runs (see `runs::warm::set_spawn_leases`).
#[derive(Clone)]
pub struct SidecarLaunch {
    pub node: EngineLease,
    pub engine: EngineLease,
    pub script: PathBuf,
}

impl SidecarLaunch {
    /// Absolute path of the managed node, as a string (MCP `command`, warm key).
    pub fn node_bin(&self) -> String {
        self.node.bin.to_string_lossy().into_owned()
    }

    /// Both leases, for the drain to hold until the process is gone.
    pub fn leases(&self) -> Vec<EngineLease> {
        vec![self.node.clone(), self.engine.clone()]
    }

    /// `node <script>` with the user's PATH (never node's dir), `DEVDY_NODE_BIN`
    /// and the engine binary env set.
    pub fn command(&self) -> tokio::process::Command {
        self.command_with_login_path(probe_shell_env().as_deref())
    }

    fn command_with_login_path(&self, login: Option<&str>) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new(&self.node.bin);
        cmd.args(sidecar_node_flags(self.engine.engine.as_str()));
        cmd.arg(&self.script);
        apply_login_path(&mut cmd, login);
        apply_node_env(&mut cmd, &self.node);
        apply_engine_env(&mut cmd, &self.engine);
        inherit_lease_fds(&mut cmd, &[&self.node, &self.engine]);
        cmd
    }
}

/// V8 flags for Devdy's own Node processes, passed as argv — never through
/// `NODE_OPTIONS`, which would reach the user's MCP servers and whatever the
/// agent runs (`npm test`, …).
///
/// A 1 MB semi-space keeps the young generation from growing to V8's default
/// (16 MB semi-spaces): measured on node 26 it trims the Agent SDK sidecar
/// after two turns from 45.7 to 44.3 MB and `sidecar-mcp` after ~70 tool calls
/// from 22.4 to 21.1 MB, with no measurable CPU or latency cost. It did nothing
/// for `sidecar-codex` (with the fixture app server) or `google.mjs` at idle,
/// so they don't get it. `--optimize-for-size` saved about as much but cost
/// startup time (+8 ms) and CPU; no old-space cap (no win at these heap sizes,
/// and a long transcript must not OOM the sidecar).
pub const OWN_NODE_FLAGS: &[&str] = &["--max-semi-space-size=1"];

/// The [`OWN_NODE_FLAGS`] a run sidecar for `engine` ("claude" / "codex") gets.
/// Part of the warm key (see `commands::runs::warm_key_of`).
pub fn sidecar_node_flags(engine: &str) -> &'static [&'static str] {
    if engine == "claude" {
        OWN_NODE_FLAGS
    } else {
        &[]
    }
}

/// A failed engine resolve as the `String` error commands return: the
/// serialized `{ code, engine, message }`, so the desktop UI, Remote Control and
/// the Conductor can key on `code`.
pub fn engine_error(e: EngineError) -> String {
    serde_json::to_string(&e).unwrap_or_else(|_| e.to_string())
}

/// The `{ code, engine, message }` carried by a command error built by
/// [`engine_error`], or the `{ code, message }` of a Codex account error
/// (`codex_not_logged_in`, `codex_account_missing`…), if it is one.
pub fn parse_engine_error(err: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(err).ok()?;
    let code = v.get("code")?.as_str()?;
    ((code.starts_with("engine_") || code.starts_with("codex_")) && v.get("message").is_some()).then_some(v)
}

/// [`engines::resolve`] with the error as [`engine_error`].
pub fn resolve_engine(engine: Engine) -> Result<EngineLease, String> {
    engines::resolve(engine).map_err(engine_error)
}

/// Every process started on the managed node gets its absolute path: the
/// `sidecar-proxy` shims (`#!/bin/sh` wrappers) exec it. Node's own dir is never
/// put on PATH, so `node` / `npm` in the agent's shell stay the user's.
pub fn apply_node_env(cmd: &mut tokio::process::Command, node: &EngineLease) {
    cmd.env("DEVDY_NODE_BIN", &node.bin);
}

/// Env var listing the lease descriptors a spawned process inherited
/// (comma-separated fd numbers), see [`inherit_lease_fds`].
pub const LEASE_FDS_ENV: &str = "DEVDY_ENGINE_LEASE_FDS";

/// Let the process `cmd` spawns hold `leases` too: each lease's `flock`
/// descriptor is duplicated (the copy shares the lock) and kept open across the
/// `exec`, and the numbers go in [`LEASE_FDS_ENV`] so a sidecar can hand them
/// on to the engine it starts (libuv's spawn closes every other descriptor).
/// The lock then lasts until the last holder exits, so the version stays
/// leased against another build's GC / uninstall even if the app is killed
/// while the tree still runs (`engines::lease` module doc). The copies are
/// owned by `cmd` (closed with it); leases without a lock fd are skipped.
pub fn inherit_lease_fds(cmd: &mut tokio::process::Command, leases: &[&EngineLease]) {
    #[cfg(unix)]
    {
        use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
        let fds: Vec<OwnedFd> = leases
            .iter()
            .filter_map(|l| l.lock_fd())
            .filter_map(|fd| {
                // SAFETY: the lease is alive for this call, so `fd` is open.
                let fd = unsafe { BorrowedFd::borrow_raw(fd) };
                fd.try_clone_to_owned()
                    .inspect_err(|e| tracing::warn!(error = %e, "engine lease fd not duplicated"))
                    .ok()
            })
            .collect();
        if fds.is_empty() {
            return;
        }
        let list = fds.iter().map(|f| f.as_raw_fd().to_string()).collect::<Vec<_>>().join(",");
        cmd.env(LEASE_FDS_ENV, list);
        // SAFETY: only `fcntl` runs in the child between fork and exec, which is
        // async-signal-safe; the copies stay open as long as `cmd` holds them.
        unsafe {
            cmd.pre_exec(move || {
                for fd in &fds {
                    if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (cmd, leases);
    }
}

/// Point a sidecar at its managed engine binary: `DEVDY_CLAUDE_PATH` (auto
/// updater off — the version is pinned by the app) or `DEVDY_CODEX_PATH` plus
/// `DEVDY_CODEX_EXTRA_PATH` (the dirs, e.g. `rg`, the Codex sidecar prepends to
/// the `codex app-server` PATH).
pub fn apply_engine_env(cmd: &mut tokio::process::Command, engine: &EngineLease) {
    match engine.engine {
        Engine::Claude => {
            cmd.env("DEVDY_CLAUDE_PATH", &engine.bin);
            cmd.env("DISABLE_AUTOUPDATER", "1");
        }
        Engine::Codex => {
            cmd.env("DEVDY_CODEX_PATH", &engine.bin);
            if let Some(extra) = join_paths(&engine.extra_path) {
                cmd.env("DEVDY_CODEX_EXTRA_PATH", extra);
            }
        }
        Engine::Node => {}
    }
}

/// Prepend a lease's `extra_path` to a command that runs the engine binary
/// directly (e.g. `codex debug models`).
pub fn prepend_extra_path(cmd: &mut tokio::process::Command, engine: &EngineLease) {
    let Some(extra) = join_paths(&engine.extra_path) else {
        return;
    };
    let current = command_path(cmd);
    let joined = if current.is_empty() { extra } else { format!("{extra}:{current}") };
    cmd.env("PATH", joined);
}

fn join_paths(dirs: &[PathBuf]) -> Option<String> {
    (!dirs.is_empty()).then(|| {
        dirs.iter()
            .map(|d| d.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(":")
    })
}

/// The PATH set on `cmd`, else the process PATH.
pub fn command_path(cmd: &tokio::process::Command) -> String {
    cmd.as_std()
        .get_envs()
        .find(|(k, _)| *k == std::ffi::OsStr::new("PATH"))
        .and_then(|(_, v)| v)
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default())
}

/// Resolve the managed node + `engine` and the matching sidecar entry script
/// (`sidecar/index.mjs` for claude, `sidecar-codex/index.mjs` for codex).
///
/// Script order: debug builds only — the `sidecar_override` setting, then
/// `DEVDY_SIDECAR_PATH` / `DEVDY_CODEX_SIDECAR_PATH`; then the bundled
/// `<resource_dir>/<dir>/index.mjs`; then the dev fallback `<crate>/../<dir>`.
pub fn resolve_sidecar(
    app: &AppHandle,
    engine: Engine,
    sidecar_override: &str,
) -> Result<SidecarLaunch, String> {
    let (env_var, rel_dir, label) = match engine {
        Engine::Codex => ("DEVDY_CODEX_SIDECAR_PATH", "sidecar-codex", "Codex"),
        _ => ("DEVDY_SIDECAR_PATH", "sidecar", "Claude"),
    };
    let script = resolve_sidecar_script(app, sidecar_override, env_var, rel_dir, label)?;
    let node = resolve_engine(Engine::Node)?;
    let engine = resolve_engine(engine)?;
    Ok(SidecarLaunch { node, engine, script })
}

/// Best-effort path to the built-in `devdy` MCP server script
/// (`sidecar-mcp/index.mjs`). Mirrors `resolve_sidecar_script` resolution
/// (`DEVDY_MCP_SIDECAR_PATH` env → bundled resource → dev fallback) but never
/// errors: the caller skips injecting the built-in server when the file is
/// absent, so a missing script degrades gracefully instead of failing a run.
pub fn resolve_mcp_sidecar_script(app: &AppHandle) -> PathBuf {
    #[cfg(debug_assertions)]
    if let Ok(p) = std::env::var("DEVDY_MCP_SIDECAR_PATH") {
        return PathBuf::from(p);
    }
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|r| r.join("sidecar-mcp").join("index.mjs"))
        .filter(|p| p.exists());
    bundled.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sidecar-mcp")
            .join("index.mjs")
    })
}

/// Best-effort path to a sibling built-in MCP server script inside the bundled
/// `sidecar-mcp/` directory (e.g. `google.mjs`). Same resolution as
/// [`resolve_mcp_sidecar_script`] (`DEVDY_MCP_SIDECAR_DIR` env → bundled resource
/// → dev fallback); never errors — callers skip injection when the file is
/// absent.
pub fn resolve_mcp_script(app: &AppHandle, filename: &str) -> PathBuf {
    #[cfg(debug_assertions)]
    if let Ok(dir) = std::env::var("DEVDY_MCP_SIDECAR_DIR") {
        return PathBuf::from(dir).join(filename);
    }
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|r| r.join("sidecar-mcp").join(filename))
        .filter(|p| p.exists());
    bundled.unwrap_or_else(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("sidecar-mcp")
            .join(filename)
    })
}

/// Path to Devdy's SQLite store (`<app_data_dir>/data.db`), passed to the
/// built-in MCP server so it can read notes/sessions. Falls back to a bare
/// `data.db` if the app data dir can't be resolved (the MCP tools then error
/// out cleanly rather than the run failing).
pub fn resolve_db_path(app: &AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .map(|d| d.join("data.db"))
        .unwrap_or_else(|_| PathBuf::from("data.db"))
}

/// A custom sidecar script (setting or env) is a developer tool: a release
/// build must not run an arbitrary file on the managed node.
fn sidecar_script_override(setting: &str, env_var: &str) -> Option<PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let setting = setting.trim();
    if !setting.is_empty() {
        return Some(PathBuf::from(setting));
    }
    std::env::var(env_var).ok().filter(|p| !p.is_empty()).map(PathBuf::from)
}

fn resolve_sidecar_script(
    app: &AppHandle,
    sidecar_override: &str,
    env_var: &str,
    rel_dir: &str,
    label: &str,
) -> Result<PathBuf, String> {
    let script = sidecar_script_override(sidecar_override, env_var).unwrap_or_else(|| {
        let bundled = app
            .path()
            .resource_dir()
            .ok()
            .map(|r| r.join(rel_dir).join("index.mjs"))
            .filter(|p| p.exists());
        bundled.unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join(rel_dir)
                .join("index.mjs")
        })
    });

    if !script.exists() {
        return Err(format!(
            "{label} sidecar not found at {}. Ensure the {rel_dir}/ directory is present.",
            script.display()
        ));
    }
    Ok(script)
}

use std::sync::OnceLock;

type ShellEnv = Option<String>;

/// The user's login-shell `PATH`, recovered once and cached.
///
/// GUI-launched apps (and some IDE-spawned dev servers) inherit a minimal PATH
/// that lacks Homebrew/nvm/fnm/volta, so the agent's tools (`git`, `npm`, a
/// user's MCP `npx` server…) can't be found. Only the PATH is taken: Devdy's own
/// processes run on the managed node (`engines::resolve`), never the user's.
static SHELL_ENV: OnceLock<ShellEnv> = OnceLock::new();
static SHELL_PROBE_STATE: std::sync::Mutex<ShellProbeState> =
    std::sync::Mutex::new(ShellProbeState { failed_at: None, retrying: false });
/// Serializes probes, so concurrent callers share one shell.
static SHELL_PROBE_RUN: std::sync::Mutex<()> = std::sync::Mutex::new(());
static NO_SHELL_ENV: ShellEnv = None;

struct ShellProbeState {
    failed_at: Option<std::time::Instant>,
    retrying: bool,
}

/// Clears `retrying` when the retry ends, however it ends.
struct RetryDone;

impl Drop for RetryDone {
    fn drop(&mut self) {
        SHELL_PROBE_STATE.lock().unwrap_or_else(|p| p.into_inner()).retrying = false;
    }
}

/// The login-shell environment. The first probe is waited for (startup's
/// `prewarm_shell_env` usually has it done by then), and so is a due retry
/// after a failure — by the one caller that triggers it, so that start still
/// gets the PATH once the shell answers. Callers meanwhile, and until the retry
/// is due, go without it at once: a broken shell costs one caller per
/// `SHELL_PROBE_RETRY` the timeout, never every caller. Waiting never stalls a
/// tokio worker (see `off_async_worker`).
fn probe_shell_env() -> &'static ShellEnv {
    if let Some(env) = SHELL_ENV.get() {
        return env;
    }
    let failed_at = {
        let mut st = SHELL_PROBE_STATE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(t) = st.failed_at {
            if st.retrying || !shell_probe_due(Some(t), std::time::Instant::now()) {
                return &NO_SHELL_ENV;
            }
            st.retrying = true;
            Some(t)
        } else {
            None
        }
    };
    let _done = failed_at.map(|_| RetryDone);
    off_async_worker(|| run_shell_probe_once(failed_at))
}

/// Run a blocking section without stalling a tokio worker: on a multi-thread
/// runtime the worker hands its other tasks off first (`block_in_place`).
/// Callers like `augment_command_path` are sync but reached from async code.
fn off_async_worker<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

/// Probe the login shell unless another caller already did: one that
/// succeeded (cached), or one that failed since `seen_failure` was read.
fn run_shell_probe_once(seen_failure: Option<std::time::Instant>) -> &'static ShellEnv {
    let _probe = SHELL_PROBE_RUN.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(env) = SHELL_ENV.get() {
        return env;
    }
    if SHELL_PROBE_STATE.lock().unwrap_or_else(|p| p.into_inner()).failed_at != seen_failure {
        return &NO_SHELL_ENV;
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    // -l (login) + -i (interactive) so profile AND rc files (nvm/fnm shims)
    // are sourced. The marker brackets the value so rc-file noise is ignored.
    let script = "printf '\\n__DEVDY_PATH__:%s\\n' \"$PATH\"";
    let Some(s) = run_shell_probe(&shell, script, SHELL_PROBE_TIMEOUT) else {
        SHELL_PROBE_STATE.lock().unwrap_or_else(|p| p.into_inner()).failed_at =
            Some(std::time::Instant::now());
        return &NO_SHELL_ENV;
    };
    let extract = |marker: &str| -> Option<String> {
        let idx = s.find(marker)? + marker.len();
        let line = s[idx..].lines().next().unwrap_or("").trim();
        (!line.is_empty()).then(|| line.to_string())
    };
    SHELL_ENV.get_or_init(|| extract("__DEVDY_PATH__:"))
}

/// How long the login-shell probe may take. An rc file that prompts or hangs
/// (an update check, a slow network mount) must not stall every run start,
/// while a cold-boot oh-my-zsh/nvm setup still gets time to load.
const SHELL_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(12);
/// After a failed probe, run starts go without it for this long before one
/// tries again (so a broken shell doesn't cost every start the timeout).
const SHELL_PROBE_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

fn shell_probe_due(failed_at: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    failed_at.is_none_or(|t| now.saturating_duration_since(t) >= SHELL_PROBE_RETRY)
}

const PROBE_END_MARKER: &[u8] = b"__DEVDY_PATH__:";

/// The probe printed its last marker line in full.
fn shell_probe_complete(out: &[u8]) -> bool {
    out.windows(PROBE_END_MARKER.len())
        .position(|w| w == PROBE_END_MARKER)
        .is_some_and(|i| out[i..].contains(&b'\n'))
}

/// Run `shell -lic script` and return its stdout once the `__DEVDY_PATH__:`
/// line is complete, or None when that doesn't happen within `timeout`. The
/// shell is reaped (killed if it lingers) either way.
fn run_shell_probe(shell: &str, script: &str, timeout: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = std::process::Command::new(shell)
        .args(["-lic", script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read on a thread so a chatty rc file can't fill the pipe and block the
    // shell, and stop at the end marker: an rc background job may hold the pipe
    // open long after the script is done. A channel (not a join) so a reader
    // stuck on such a pipe can't block us either.
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while let Ok(n @ 1..) = stdout.read(&mut chunk) {
            buf.extend_from_slice(&chunk[..n]);
            if shell_probe_complete(&buf) {
                break;
            }
        }
        let _ = tx.send(buf);
    });
    let out = rx.recv_timeout(timeout).ok();
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
    }
    let _ = child.wait();
    let out = out.filter(|o| shell_probe_complete(o))?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Run the login-shell probe in the background at startup, so the first run
/// start doesn't pay for it (or block an async worker on it).
pub fn prewarm_shell_env() {
    std::thread::spawn(|| {
        probe_shell_env();
    });
}

/// Merge the recovered login-shell PATH into a spawned command's environment,
/// so the tools the agent runs can be found even from a GUI launch. Node's dir
/// is deliberately not added (spec: engine manager §6.2): Devdy's processes use
/// the managed node by absolute path, the agent's `node` stays the user's.
pub fn augment_command_path(cmd: &mut tokio::process::Command) {
    apply_login_path(cmd, probe_shell_env().as_deref());
}

fn apply_login_path(cmd: &mut tokio::process::Command, login: Option<&str>) {
    let current = std::env::var("PATH").unwrap_or_default();
    if let Some(path) = merged_path(login, &current) {
        cmd.env("PATH", path);
    }
}

fn merged_path(login: Option<&str>, current: &str) -> Option<String> {
    let parts: Vec<&str> = login.into_iter().chain([current]).filter(|p| !p.is_empty()).collect();
    (!parts.is_empty()).then(|| parts.join(":"))
}

/// Put the spawned sidecar in its own process group (Unix) so the whole tree —
/// the `node` sidecar AND the `claude` / `codex` CLI it shells out to — can be
/// killed in one shot via the group. Without this, killing only the node
/// process orphans the CLI, which can keep running and burning API tokens.
pub fn detach_process_group(cmd: &mut tokio::process::Command) {
    #[cfg(unix)]
    {
        // 0 = put the child in a new group whose leader is the child itself,
        // so its pid doubles as the process-group id.
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

/// [`detach_process_group`] for a Devdy Node sidecar (`sidecar/index.mjs`,
/// `sidecar-codex/index.mjs`): also tells it that it leads its own group, so it
/// tears the group down if Devdy dies (see the orphan guard there). The sidecar
/// removes the variable from its env before spawning anything.
pub fn detach_sidecar_process_group(cmd: &mut tokio::process::Command) {
    detach_process_group(cmd);
    cmd.env("DEVDY_OWN_PROCESS_GROUP", "1");
}

/// Best-effort SIGKILL of the entire process group led by `pid` (Unix). Used on
/// run cancellation and app exit so no `claude` / `codex` process lingers after
/// its run is gone. Pair with [`detach_process_group`] at spawn time. Returns
/// whether the signal was delivered (false: no such group any more).
pub fn kill_process_group(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // Negative pgid targets every process in the group.
        unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Let a finished turn's handles go, before the drain releases `leases`. When
/// the sidecar has not exited yet (stdout closed but it lingers), its whole
/// process group is killed first: dropping the handles alone kills only node.
/// When it has exited (a crash, say) but its group lives on, the processes in
/// the group that run a leased engine version (`claude`, `codex`, its `rg`,
/// MCP servers on the managed node) are killed and waited for: a crashed
/// sidecar leaves them running, and they must not outlive their leases. Other
/// members (a dev server a tool started) are left alone, as the background
/// process view expects.
#[cfg(test)]
async fn drop_turn_handles(
    kept: Option<crate::runs::RunHandles>,
    exited: bool,
    leases: &[EngineLease],
) {
    let killed = release_turn_handles(kept, exited, leases).await;
    wait_killed_gone(&killed).await;
}

/// The part of [`drop_turn_handles`] that must happen under the run's handover
/// gate: the kills, and dropping the handles — their guards (broker
/// registration, per-run SSH dir) are keyed by run id, so they must be gone
/// before the run's next turn can register its own. Returns the pids signalled,
/// for [`wait_killed_gone`] to wait out once the gate is released (before the
/// drain releases its leases). The process lookups (`proc_listpids`,
/// `proc_pidpath`, `canonicalize`) run on the blocking pool.
async fn release_turn_handles(
    kept: Option<crate::runs::RunHandles>,
    exited: bool,
    leases: &[EngineLease],
) -> Vec<u32> {
    let mut killed = Vec::new();
    if let Some(pgid) = kept.as_ref().and_then(|h| h.pgid) {
        if !exited {
            kill_process_group(pgid);
        } else {
            // `kill_group_members_under` also matches the resolved roots.
            let roots: Vec<PathBuf> = leases.iter().filter(|l| l.is_guarded()).map(|l| l.root.clone()).collect();
            killed = tokio::task::spawn_blocking(move || {
                if process_group_alive(pgid) {
                    kill_group_members_under(pgid, &roots)
                } else {
                    Vec::new()
                }
            })
            .await
            .unwrap_or_default();
        }
    }
    drop(kept);
    killed
}

/// Wait (bounded) for the processes [`release_turn_handles`] killed to be gone.
async fn wait_killed_gone(killed: &[u32]) {
    if !killed.is_empty() {
        wait_pids_gone(killed, std::time::Duration::from_secs(2)).await;
    }
}

/// SIGKILL the members of process group `pgid` whose executable lies under one
/// of `roots`. Returns the pids signalled.
fn kill_group_members_under(pgid: u32, roots: &[PathBuf]) -> Vec<u32> {
    if roots.is_empty() {
        return Vec::new();
    }
    // The kernel reports resolved paths (`/private/var/...`), so compare against
    // the resolved roots too: a root reached through a symlink (`/var` on macOS,
    // a symlinked home) would otherwise never match.
    let roots: Vec<PathBuf> = roots
        .iter()
        .flat_map(|r| [Some(r.clone()), std::fs::canonicalize(r).ok()])
        .flatten()
        .collect();
    let mut killed = Vec::new();
    for pid in process_group_pids(pgid) {
        let Some(exe) = pid_executable(pid) else { continue };
        if roots.iter().any(|r| exe.starts_with(r)) {
            // SAFETY: plain signal delivery to a pid we just listed.
            if unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) } == 0 {
                killed.push(pid);
            }
        }
    }
    killed
}

/// Wait (bounded) until none of `pids` exists any more.
async fn wait_pids_gone(pids: &[u32], limit: std::time::Duration) {
    let deadline = tokio::time::Instant::now() + limit;
    while pids.iter().any(|p| engines::lease::pid_alive(*p)) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Pids of the members of process group `pgid` (macOS `proc_listpids`).
#[cfg(target_os = "macos")]
fn process_group_pids(pgid: u32) -> Vec<u32> {
    const PROC_PGRP_ONLY: u32 = 2;
    const PID: usize = std::mem::size_of::<libc::pid_t>();
    // SAFETY: a null buffer only asks for the size needed.
    let bytes = unsafe { libc::proc_listpids(PROC_PGRP_ONLY, pgid, std::ptr::null_mut(), 0) };
    if bytes <= 0 {
        return Vec::new();
    }
    // Room for members that appear between the two calls.
    let mut buf = vec![0 as libc::pid_t; bytes as usize / PID + 32];
    // SAFETY: `buf` is valid for `buf.len() * PID` bytes.
    let bytes = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            pgid,
            buf.as_mut_ptr().cast(),
            (buf.len() * PID) as libc::c_int,
        )
    };
    buf.truncate(bytes.max(0) as usize / PID);
    buf.into_iter().filter(|p| *p > 0).map(|p| p as u32).collect()
}

#[cfg(not(target_os = "macos"))]
fn process_group_pids(_pgid: u32) -> Vec<u32> {
    Vec::new()
}

/// Absolute path of `pid`'s executable (macOS `proc_pidpath`).
#[cfg(target_os = "macos")]
fn pid_executable(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is valid for its length.
    let n = unsafe { libc::proc_pidpath(pid as libc::c_int, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(PathBuf::from(std::ffi::OsString::from_vec(buf)))
}

#[cfg(not(target_os = "macos"))]
fn pid_executable(_pid: u32) -> Option<PathBuf> {
    None
}

/// Drain the sidecar's stdout/stderr until EOF, bridging events to the frontend
/// and persisting the stream-json log. On EOF, updates the run row and emits
/// `run:done:<run_id>`. Shared by both `start_run` and `resume_run`.
/// Persists a run's log to disk. The shared `log_buf` is only a pending tail:
/// each flush drains it and hands the new bytes here, so the run never holds
/// its whole log in memory. Only those bytes are appended; nothing is written
/// while there is nothing new. A fresh log (not a resume) replaces whatever
/// file was there atomically (temp + rename) on the first flush; a failed
/// append keeps its bytes in `pending`, is cut back and redone on the next one.
struct LogFlusher {
    path: PathBuf,
    /// Bytes of the file before this run's output (the log of a resumed run).
    base: u64,
    /// Bytes of this run's output on disk.
    written: u64,
    /// Drained from `log_buf` but not yet (successfully) on disk.
    pending: Vec<u8>,
    /// The file must be replaced first (fresh log).
    fresh: bool,
    /// An append may have left a partial write behind.
    torn: bool,
    /// Bytes are on disk (page cache) but not fsynced yet.
    unsynced: bool,
    /// The next flush must fsync (a turn ended / the run ends).
    sync_due: bool,
    /// When the log was last fsynced (or the flusher created).
    last_sync: std::time::Instant,
}

/// How often a streaming log is fsynced at most: a power cut loses at most
/// this much of a live run's output, while the drain (which awaits each flush
/// on the blocking pool) pays an fsync — F_FULLFSYNC on macOS — only this often.
const LOG_SYNC_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

impl LogFlusher {
    fn new(path: PathBuf, merge_existing: bool) -> Self {
        let mut base = if merge_existing { std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) } else { 0 };
        // A log that ends mid-line (its writer was killed) would glue the
        // resumed turn's first line onto the fragment: end that line first
        // (review-3 L2).
        if base > 0 && !ends_with_newline(&path) && Self::append_newline(&path).is_ok() {
            base += 1;
        }
        LogFlusher {
            path,
            base,
            written: 0,
            pending: Vec::new(),
            fresh: !merge_existing,
            torn: false,
            unsynced: false,
            sync_due: false,
            last_sync: std::time::Instant::now(),
        }
    }

    /// Make the next flush fsync what is on disk (turn end, run end).
    fn request_sync(&mut self) {
        self.sync_due = true;
    }

    /// Unsynced bytes on disk that are due for an fsync.
    fn needs_sync(&self) -> bool {
        self.unsynced && (self.sync_due || self.last_sync.elapsed() >= LOG_SYNC_EVERY)
    }

    /// fsync the log if due. Best effort: a failure keeps it due for the next flush.
    fn sync_if_due(&mut self) {
        if !self.needs_sync() {
            return;
        }
        if std::fs::File::open(&self.path).and_then(|f| f.sync_data()).is_ok() {
            self.unsynced = false;
            self.sync_due = false;
            self.last_sync = std::time::Instant::now();
        }
    }

    fn append_newline(path: &Path) -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().append(true).open(path)?;
        std::io::Write::write_all(&mut f, b"\n")
    }

    /// Persist `new` (the bytes drained from `log_buf` since the last flush)
    /// plus anything a failed earlier flush left pending. Blocking I/O — call
    /// through `flush_log_off_thread` from async code.
    fn flush(&mut self, new: &str) {
        self.write(new);
        self.sync_if_due();
    }

    fn write(&mut self, new: &str) {
        self.pending.extend_from_slice(new.as_bytes());
        if self.fresh {
            // `replace` fsyncs the file and the rename itself.
            if self.replace(&self.pending).is_ok() {
                self.fresh = false;
                self.written = self.pending.len() as u64;
                self.pending.clear();
                self.last_sync = std::time::Instant::now();
            }
            return;
        }
        if self.pending.is_empty() && !self.torn {
            return;
        }
        if self.torn {
            let cut = std::fs::OpenOptions::new()
                .write(true)
                .open(&self.path)
                .and_then(|f| f.set_len(self.base + self.written));
            if cut.is_err() {
                return;
            }
            self.torn = false;
        }
        let appended = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &self.pending));
        match appended {
            Ok(()) => {
                self.written += self.pending.len() as u64;
                self.pending.clear();
                self.unsynced = true;
            }
            Err(_) => self.torn = true,
        }
    }

    /// Bytes of the file that hold everything handed to `flush` so far, or an
    /// error while some of it isn't on disk yet.
    fn synced_end(&self) -> Result<u64, String> {
        if self.fresh || self.torn || !self.pending.is_empty() {
            return Err("log not fully written".to_string());
        }
        Ok(self.base + self.written)
    }

    fn replace(&self, bytes: &[u8]) -> std::io::Result<()> {
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tmp = self.path.with_file_name(format!(".{name}.flush-tmp"));
        // Durable from the first write: the temp's data, then the rename.
        let written = (|| -> std::io::Result<()> {
            let mut f = std::fs::File::create(&tmp)?;
            std::io::Write::write_all(&mut f, bytes)?;
            f.sync_data()?;
            drop(f);
            std::fs::rename(&tmp, &self.path)
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Some(dir) = self.path.parent() {
            crate::durable::sync_dir(dir);
        }
        Ok(())
    }
}

/// Drain `log_buf` (only the lock is held, never across I/O) and write the
/// bytes on the blocking pool. Awaited inline by the drain loop, so one run
/// never has two flushes in flight and lines land in order. The flusher is
/// moved into the blocking task and back; if that task panics, that chunk is
/// lost and a fresh flusher appends the rest, rather than taking the drain
/// loop down or silently letting `log_buf` grow for the rest of the run.
///
/// Returns the latest emit stamp as of taking the chunk, read under the
/// buffer's lock: a writer outside the drain that logs and emits under that
/// lock (see `input_stall_hook`) is then on both sides of it or on neither.
async fn flush_log_off_thread(slot: &mut Option<LogFlusher>, log_buf: &Arc<TokioMutex<String>>) -> u64 {
    let (chunk, seq) = {
        let mut buf = log_buf.lock().await;
        (std::mem::take(&mut *buf), crate::runs::last_emit_seq())
    };
    let Some(mut flusher) = slot.take() else {
        // Only after a panicked flush; the chunk is lost with it.
        return seq;
    };
    if chunk.is_empty() && flusher.pending.is_empty() && !flusher.fresh && !flusher.torn && !flusher.needs_sync() {
        *slot = Some(flusher);
        return seq;
    }
    let path = flusher.path.clone();
    *slot = Some(
        tokio::task::spawn_blocking(move || {
            flusher.flush(&chunk);
            flusher
        })
        .await
        .unwrap_or_else(|_| LogFlusher::new(path, true)),
    );
    seq
}

/// Once a turn is unregistered (under the handover gate): persist what reached
/// its log tail since the drain's final flush (a follow-up, a line appended
/// meanwhile — nothing can find the tail any more), then answer the syncs that
/// came in after the drain loop stopped polling for them. The run is still
/// live for them: its `run:done` follows.
async fn answer_late_syncs(
    ctl_rx: &mut crate::runs::RunCtlRx,
    events: &mut EventBatch,
    app: &impl TranscriptEmitter,
    run_id: &str,
    slot: &mut Option<LogFlusher>,
    log_buf: &Arc<TokioMutex<String>>,
) {
    if let Some(f) = slot.as_mut() {
        f.request_sync();
    }
    flush_log_off_thread(slot, log_buf).await;
    while let Ok(crate::runs::RunCtl::Sync(reply)) = ctl_rx.try_recv() {
        let point = sync_point(events, app, run_id, slot, log_buf).await;
        let _ = reply.send(point);
    }
}

/// Bring the log on disk up to date with what the webview was sent, and say
/// where both stand (see [`crate::runs::SyncPoint`]). Everything the drain
/// emitted was appended to `log_buf` before it was queued, so emitting the
/// queue and then persisting `log_buf` covers it all. Fails while the log
/// can't be written (a retry may succeed).
async fn sync_point(
    events: &mut EventBatch,
    app: &impl TranscriptEmitter,
    run_id: &str,
    slot: &mut Option<LogFlusher>,
    log_buf: &Arc<TokioMutex<String>>,
) -> Result<crate::runs::SyncPoint, String> {
    events.flush(app, run_id);
    let seq = flush_log_off_thread(slot, log_buf).await;
    match slot.as_ref() {
        Some(f) => f.synced_end().map(|end| crate::runs::SyncPoint { seq, end, path: f.path.clone() }),
        None => Err("log flush failed".to_string()),
    }
}

/// Whether the file's last byte is a newline (false when unreadable).
pub(crate) fn ends_with_newline(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let mut last = [0u8; 1];
    std::fs::File::open(path)
        .and_then(|mut f| {
            f.seek(SeekFrom::End(-1))?;
            f.read_exact(&mut last)
        })
        .is_ok_and(|()| last[0] == b'\n')
}

/// How long a run's stream events may wait before they are emitted as one batch.
/// Partial messages put a `stream_event` on stdout per token; one webview IPC
/// message per token, times several streaming runs, swamps the UI thread.
const EVENT_BATCH_WINDOW: std::time::Duration = std::time::Duration::from_millis(40);
/// Emit early once this many items are buffered (bounds the payload size).
const EVENT_BATCH_MAX: usize = 256;
/// Raw stderr lines a flush emits one `run:output` each; any more in the same
/// window are folded into one last multi-line `run:output`, so a chatty stderr
/// (a trace dump, a warning loop) can't flood the webview with one IPC message
/// per line.
const STDERR_LINES_PER_FLUSH: usize = 16;

/// One queued webview emit, in stdout order.
enum Batched {
    /// Consecutive stream events, as their raw JSON lines: one `run:events` array.
    Events(Vec<String>),
    /// A `run:output` payload (a `_devdy_log` / `_devdy_stderr` / non-JSON line).
    Output(Value),
}

/// Coalesces a run's webview emits per ~40ms window: stream-json events go out
/// as `run:events:<run_id>` arrays, interleaved in stdout order with the
/// `run:output:<run_id>` lines between them; raw stderr lines (another pipe, so
/// not ordered against stdout anyway) follow them.
///
/// Every other per-run emit that the webview orders against the transcript
/// (permission prompts, attention, budget, `run:done`) must call `flush` first,
/// so the frontend still sees events in stdout order.
struct EventBatch {
    queue: Vec<Batched>,
    /// Items in `queue` and `stderr`.
    queued: usize,
    stderr: Vec<String>,
    deadline: Option<tokio::time::Instant>,
}

impl EventBatch {
    fn new() -> Self {
        Self { queue: Vec::new(), queued: 0, stderr: Vec::new(), deadline: None }
    }

    /// Count an item in; arms the batch window on the first one.
    fn arm(&mut self) {
        if self.deadline.is_none() {
            self.deadline = Some(tokio::time::Instant::now() + EVENT_BATCH_WINDOW);
        }
        self.queued += 1;
    }

    /// Queue a stream event by its raw line, which must be valid JSON: it is
    /// emitted verbatim rather than re-serialized from its parsed form.
    fn push(&mut self, raw: String) {
        self.arm();
        match self.queue.last_mut() {
            Some(Batched::Events(lines)) => lines.push(raw),
            _ => self.queue.push(Batched::Events(vec![raw])),
        }
    }

    /// Queue a `run:output` payload after whatever is queued already.
    fn push_output(&mut self, payload: Value) {
        self.arm();
        self.queue.push(Batched::Output(payload));
    }

    /// Queue a raw stderr line.
    fn push_stderr(&mut self, line: String) {
        self.arm();
        self.stderr.push(line);
    }

    fn is_full(&self) -> bool {
        self.queued >= EVENT_BATCH_MAX
    }

    /// Emit whatever is buffered (no-op when empty) and disarm the window.
    fn flush(&mut self, out: &impl TranscriptEmitter, run_id: &str) {
        self.deadline = None;
        if self.queued == 0 {
            return;
        }
        self.queued = 0;
        for item in self.queue.drain(..) {
            match item {
                Batched::Events(lines) => {
                    out.emit_events(run_id, events_payload(crate::runs::next_emit_seq(), &lines));
                }
                Batched::Output(payload) => {
                    out.emit_output(run_id, with_seq(payload, crate::runs::next_emit_seq()));
                }
            }
        }
        for payload in stderr_payloads(run_id, std::mem::take(&mut self.stderr)) {
            out.emit_output(run_id, with_seq(payload, crate::runs::next_emit_seq()));
        }
    }
}

/// Where a run's batched transcript emits go: the webview, or a recorder in tests.
trait TranscriptEmitter {
    /// `run:events:<run_id>`, an already serialized payload.
    fn emit_events(&self, run_id: &str, payload: String);
    /// `run:output:<run_id>`.
    fn emit_output(&self, run_id: &str, payload: Value);
}

impl TranscriptEmitter for AppHandle {
    fn emit_events(&self, run_id: &str, payload: String) {
        let _ = self.emit_str(&format!("run:events:{}", run_id), payload);
    }
    fn emit_output(&self, run_id: &str, payload: Value) {
        let _ = self.emit(&format!("run:output:{}", run_id), payload);
    }
}

/// A `run:events` payload: `{"seq":n,"events":[…]}`, the events kept verbatim.
fn events_payload(seq: u64, lines: &[String]) -> String {
    format!("{{\"seq\":{},\"events\":{}}}", seq, json_array(lines))
}

/// A `run:output` payload stamped with its `seq`.
fn with_seq(mut payload: Value, seq: u64) -> Value {
    if let Some(o) = payload.as_object_mut() {
        o.insert("seq".to_string(), Value::from(seq));
    }
    payload
}

/// `[a,b,…]` from JSON texts — the same array `serde_json` would write for
/// their parsed values, minus the re-serialization (and with each event's own
/// key order and number spelling kept, as in the on-disk log).
fn json_array(items: &[String]) -> String {
    let mut out = String::with_capacity(items.iter().map(|i| i.len() + 1).sum::<usize>() + 1);
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(item);
    }
    out.push(']');
    out
}

/// `run:output` payloads for a window's raw stderr lines: one each, up to
/// `STDERR_LINES_PER_FLUSH`, the rest joined into the last one.
fn stderr_payloads(run_id: &str, mut lines: Vec<String>) -> Vec<Value> {
    if lines.len() > STDERR_LINES_PER_FLUSH {
        let rest = lines.split_off(STDERR_LINES_PER_FLUSH - 1).join("\n");
        lines.push(rest);
    }
    lines
        .into_iter()
        .map(|line| serde_json::json!({ "run_id": run_id, "line": line, "is_stderr": true }))
        .collect()
}

/// Show a permission request to the user: desktop drawer and paired phones.
fn surface_permission_request(
    app: &AppHandle,
    remote_bus: &Option<crate::remote::RemoteBus>,
    evt: PermissionRequestEvent,
) {
    // Remember it until answered — BEFORE anything can see it: the emit below is
    // lost if no webview listener is attached right now (a re-attached one
    // recovers it from this store), and an answer that races in from a phone
    // must find it pending or it is refused.
    crate::runs::permission::track_pending(evt.clone());
    // Remote tap: forward the permission_request with full context so a
    // Controller can decide (FR-006/BR-007). Conductor workers use the SAME flow
    // as any session: the request surfaces in the standard permission drawer
    // (shown in the Conductor tab for worker runs), with the per-project
    // "always allow/deny" list applying as usual.
    if let Some(bus) = remote_bus {
        bus.publish(crate::remote::RemoteRunEvent::PermissionRequest {
            run_id: evt.run_id.clone(),
            request_id: evt.request_id.clone(),
            tool: evt.tool_name.clone(),
            input: evt.tool_input.clone(),
            cwd: evt.cwd.clone(),
            once_only: false,
        });
    }
    let _ = app.emit(&format!("run:permission_request:{}", evt.run_id), evt);
}

#[allow(clippy::too_many_arguments)]
pub async fn drain_sidecar(
    app: AppHandle,
    run_id: String,
    cwd: String,
    stdout: ChildStdout,
    stderr: ChildStderr,
    db_pool: sqlx::SqlitePool,
    registry: RunRegistry,
    session_id_arc: Arc<TokioMutex<Option<String>>>,
    log_buf: Arc<TokioMutex<String>>,
    log_path: PathBuf,
    mut merge_existing_log: bool,
    // This spawn's `RunHandles::generation`: the drain only ever touches its own
    // handles, never those of a newer turn of the same run.
    mut generation: u64,
    // The receiving end of `RunHandles::ctl` (see `runs::RunCtl`).
    mut ctl_rx: crate::runs::RunCtlRx,
) {
    // Raw bytes, decoded lossily per line: one invalid UTF-8 byte must not read
    // as EOF and end the run.
    // Options: kept across warm turns, dropped when the process is done with.
    let mut stdout_reader = Some(BufReader::new(stdout));
    let mut stdout_buf: Vec<u8> = Vec::new();
    let mut stderr_reader = Some(CappedLines::new(BufReader::new(stderr), STDERR_LINE_MAX));
    // stderr reached EOF (or failed): stop polling it, or `select!` would spin
    // on its instant `None` until stdout closes.
    let mut stderr_done = false;
    // Every `RunHandles::ctl` sender is gone (the handles were dropped): stop
    // polling the channel, as for stderr.
    let mut ctl_done = false;
    // The sidecar's process group, kept here: cancel/resume replace the
    // registry entry, but the notices below are about THIS spawn.
    let pgid = crate::runs::own_handles(&mut *registry.lock().await, &run_id, generation)
        .and_then(|h| h.pgid);
    // Remote Control (C1) event tap: publish each run event onto the in-process
    // broadcast bus AS WE emit it locally (FR-004 "ưu tiên tap tại nguồn"). When
    // Remote Control is disabled / no forwarder is subscribed, publish is a
    // no-op, so there is zero cost on the local path. Cloned once here (cheap:
    // a broadcast::Sender handle). Absent state → None → never publishes.
    let remote_bus = app
        .try_state::<crate::remote::RemoteBus>()
        .map(|s| s.inner().clone());

    async fn append_log(buf: &Arc<TokioMutex<String>>, line: &str) {
        buf.lock().await.push_str(line);
    }

    // Snapshot the run's project + engine once so usage rows are self-contained
    // (they survive deletion of the run/project). `engine` is already updated to
    // the effective engine before this task spawns.
    let (project_id, project_name, engine, claude_account_id, codex_account_id) = {
        use sqlx::Row;
        match sqlx::query(
            "SELECT r.project_id, r.engine, r.claude_account_id, r.codex_account_id, p.name AS project_name
             FROM runs r JOIN projects p ON p.id = r.project_id
             WHERE r.id = ?",
        )
        .bind(&run_id)
        .fetch_one(&db_pool)
        .await
        {
            Ok(row) => (
                row.get::<String, _>("project_id"),
                row.get::<String, _>("project_name"),
                row.get::<String, _>("engine"),
                row.get::<Option<String>, _>("claude_account_id"),
                row.get::<Option<String>, _>("codex_account_id"),
            ),
            Err(_) => (String::new(), String::new(), String::new(), None, None),
        }
    };
    // The account (of this run's engine) the process runs on.
    let account_id = if engine == "codex" { codex_account_id } else { claude_account_id };

    // Which per-account snapshot key this run's live usage writes to, so
    // parallel runs on different accounts never overwrite each other's badge.
    let plan_usage_key = run_plan_usage_key(&engine, account_id.as_deref());

    // Most-recent model id seen on a `system.init` event; attached to usage rows.
    let mut last_model: Option<String> = None;
    // CLI version + results seen in this process: decide whether `modelUsage`
    // continues the previous turn's running totals (see `model_usage`).
    let mut cli_version: Option<String> = None;
    let mut results_in_process: usize = 0;

    // How many background tasks (backgrounded Bash, Monitor watchers…) the CLI
    // currently has alive, taken from the authoritative `background_tasks_changed`
    // event (its `tasks` array is the full live set, resent on every change).
    // A `result` can arrive with tasks still running: the CLI keeps the session
    // alive and WAKES it in-process when a task finishes (a fresh `init` + turn,
    // no resume). If we close stdin on that result we tear down the permission
    // channel for the wake-up turn, and every tool needing approval then fails
    // with "AbortError: Stream closed". So we only close once this reaches 0.
    let mut live_bg_tasks: usize = 0;

    // Set once the user's own foreground turn has ended (an origin-less `result`)
    // in THIS sidecar. It distinguishes the two look-alike shapes of an
    // origin-tagged `task-notification` result, both of which carry
    // `live_bg_tasks == 0`:
    //   • BEFORE any user turn — a spurious leftover from a previous session that
    //     lands on resume; closing stdin here would strand the real turn's
    //     permission channel (flag false → keep open);
    //   • AFTER the user turn plus all the background tasks it spawned have
    //     drained — the genuine end of the session's work (flag true → close).
    // Without it, a turn that spawns background subagents and finishes via a
    // task-notification wake-up never closes stdin: the process never exits, so
    // `run:done`/`status='done'` never fire and the run is stuck "running".
    let mut user_turn_ended_once = false;

    // The devdy MCP server writes projects / repos straight into the DB, which
    // tells nobody: the drain announces the project list as changed instead.
    let mut project_writes = ProjectWrites::default();
    // `gh pr create` calls, to link the run to the PRs it opens (My PRs).
    let mut pr_creates = crate::my_prs::links::PrCreateWatch::default();

    // Warm sidecars (see `runs::warm`): the config this process was spawned
    // with. None (translation and other drains): never kept warm.
    let warm_key = crate::runs::warm::take_spawn_key(generation);
    // Engine versions this process runs on: held until the drain returns,
    // i.e. after the process exited (or was killed) — across warm turns too.
    let engine_leases = crate::runs::warm::take_spawn_leases(generation);
    // The sidecar declared (or proved) its heartbeat: carried into warm turns,
    // whose `_devdy_ready` came long before.
    let mut heartbeat_declared = false;
    // This turn runs on a process kept warm from the previous one.
    let mut warm_turn = false;
    // Prompts this process's earlier turns took (see `end_turn_input`).
    let mut consumed_prompts: u64 = 0;
    // This process's latest `system.init`, tagged `devdy_replayed`, as a line
    // and as a value: replayed at the start of a warm turn that brings none of
    // its own (codex sends one per process), so the transcript and the
    // controllers still see one per turn (model, session, slash commands).
    let mut replay_init: Option<(String, Value)> = None;

    // Surface a watchdog message as a log line in the run (live + log + remote).
    async fn watchdog_line(
        app: &AppHandle,
        buf: &Arc<TokioMutex<String>>,
        bus: &Option<crate::remote::RemoteBus>,
        run_id: &str,
        level: &str,
        msg: &str,
    ) {
        let is_err = level == "error";
        let tag = if is_err { "[stderr]".to_string() } else { format!("[log:{}]", level) };
        append_log(buf, &tagged_lines(&tag, msg)).await;
        if let Some(bus) = bus {
            bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
                run_id: run_id.to_string(),
                line: msg.to_string(),
                is_stderr: is_err,
            });
        }
        let _ = app.emit(
            &format!("run:output:{}", run_id),
            serde_json::json!({
                "run_id": run_id, "line": msg, "is_stderr": is_err, "level": level,
                "seq": crate::runs::next_emit_seq(),
            }),
        );
    }

    // Carry out the liveness decisions: notices go to the UI as a banner with a
    // stop action (plus a log line); reminders re-alert about an open prompt.
    async fn apply_liveness(
        actions: Vec<LivenessAction>,
        app: &AppHandle,
        buf: &Arc<TokioMutex<String>>,
        bus: &Option<crate::remote::RemoteBus>,
        run_id: &str,
    ) {
        for action in actions {
            match action {
                LivenessAction::Notice(notice) => {
                    let msg = notice.message();
                    watchdog_line(app, buf, bus, run_id, "warn", &format!("⚠ {}", msg)).await;
                    let _ = app.emit(
                        &format!("run:attention:{}", run_id),
                        serde_json::json!({
                            "run_id": run_id, "key": notice.key(), "kind": notice.kind(),
                            "message": msg, "params": notice.params(), "active": true,
                        }),
                    );
                    if let Some(b) = bus {
                        b.publish(crate::remote::RemoteRunEvent::Attention {
                            run_id: run_id.to_string(),
                            key: notice.key(),
                            active: true,
                            kind: notice.kind().to_string(),
                            message: msg,
                            params: notice.params(),
                        });
                    }
                }
                LivenessAction::Clear { key } => {
                    let _ = app.emit(
                        &format!("run:attention:{}", run_id),
                        serde_json::json!({ "run_id": run_id, "key": key, "active": false }),
                    );
                    if let Some(b) = bus {
                        b.publish(crate::remote::RemoteRunEvent::Attention {
                            run_id: run_id.to_string(),
                            key: key.clone(),
                            active: false,
                            kind: String::new(),
                            message: String::new(),
                            params: serde_json::Value::Null,
                        });
                    }
                }
                LivenessAction::RemindPermission { request_id } => {
                    let _ = app.emit(
                        &format!("run:permission_reminder:{}", run_id),
                        serde_json::json!({ "run_id": run_id, "request_id": request_id }),
                    );
                }
            }
        }
    }

    loop {
        // A turn of a todo's session is under way (start, resume or follow-up).
        crate::focus::sync_todo_with_run(&app, &db_pool, &run_id, true).await;

        // Runtime Dashboard: per-run activity (last event, tool, context) for this turn.
        crate::runs::runtime::begin(&run_id, &engine);
        // A warm turn may get no `system.init` (codex sends one per process), and
        // that is what marks a conductor's turn live: mark it here instead.
        if warm_turn {
            if let Some(cst) = app.try_state::<crate::conductor::ConductorState>() {
                cst.turn_started(&run_id);
            }
        }

        // Announce this run to the desktop webview so app-wide surfaces (the active-
        // runs dock, the permission notifier and its native OS notification) attach
        // their per-run listeners even when the user never opened this run's view —
        // e.g. a run started/resumed entirely from a remote Controller, or one still
        // live after an app restart. Without this, `startListening` only ever runs
        // from RunView, so a remotely-driven run's permission prompts reach the phone
        // but nothing on the desktop. Keyed globally (not by run id) because the
        // webview cannot subscribe to a run id it does not yet know. Idempotent on the
        // JS side, so this is a no-op for runs the desktop already started locally.
        // On a resume, `history_end` is the log size before this turn (nothing of it
        // is flushed yet), so a window that first sees the run here can load the
        // earlier conversation up to that point instead of showing only new turns.
        if !project_id.is_empty() {
            let history_end = if merge_existing_log {
                std::fs::metadata(&log_path).ok().map(|m| m.len())
            } else {
                None
            };
            let _ = app.emit(
                "run:activated",
                serde_json::json!({ "run_id": run_id, "project_id": project_id, "history_end": history_end }),
            );
        }

        // Deferred drain-close (fixes "AbortError: Stream closed" on in-process wake
        // turns). `Some(deadline)` means a background task drained to 0 after the
        // user's turn and we are inside the grace window before closing stdin — see
        // the `background_tasks_changed` branch. Disarmed the moment a wake turn shows
        // activity; fires (closes) only if the session stays idle through the window.
        let mut drain_close_deadline: Option<tokio::time::Instant> = None;

        // True while a MAIN-thread turn is streaming (main-thread content since the
        // last `result`). A drain landing mid-turn must not arm the close — see
        // `drain_should_close_stdin`. Background subagents keep streaming after the
        // parent's `result`; they must not count (see `is_main_turn_activity`).
        let mut turn_active = false;

        // Watchdog: nothing may wait forever silently, and nothing is stopped or
        // answered on suspicion. Policy lives in `runs::liveness` (notices only);
        // the drain itself only tears down on definitive evidence (process exited,
        // stdout EOF, `_devdy_closed`).
        let mut liveness = Liveness::new(tokio::time::Instant::now());
        if warm_turn {
            // Up and heartbeating since earlier turns: not "not started".
            let _ = liveness.on_ready(tokio::time::Instant::now(), heartbeat_declared);
        }
        let mut watchdog_tick = tokio::time::interval(WATCHDOG_TICK);
        watchdog_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Armed once the session is provably over (`_devdy_closed`, or the sidecar
        // process exited). If stdout hasn't reached EOF by then, a descendant holds
        // it: we stop waiting and finish the run (descendants are left running —
        // they may be legitimate — and reported), instead of waiting forever.
        let mut exit_deadline: Option<tokio::time::Instant> = None;
        // The exit code the sidecar reported with `_devdy_closed` (codex: the
        // app-server's code; claude: whether the session loop failed).
        let mut closed_code: Option<i64> = None;
        // …and the signal, when the engine was killed by one (codex: `code` is
        // then null). Any signal the sidecar reports is a crash: it never reports
        // the one it sends itself on a normal shutdown.
        let mut closed_signal: Option<String> = None;
        // We stopped reading because the session was over but its output pipes were
        // still held open by descendants.
        let mut detached = false;
        // The sidecar reported a fatal `_devdy_error` that no later successful turn
        // superseded → the run ends `failed`.
        let mut unresolved_error = false;

        // Incremental persistence: append what the buffer gained to the on-disk
        // log while the run streams (after the existing log of a resumed run).
        // This lets the frontend recover partial output after an app restart
        // mid-run, instead of only seeing the log once the run finishes.
        let mut log_file = Some(LogFlusher::new(log_path.clone(), merge_existing_log));
        let mut flush_tick = tokio::time::interval(std::time::Duration::from_millis(500));
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        // Stream events headed for the webview, coalesced per ~40ms (see EventBatch).
        let mut events = EventBatch::new();
        // The turn ended and its process is kept warm (see `runs::warm`).
        let mut warm_end = false;
        // …and its input, held aside meanwhile: no follow-up reaches a process
        // being parked (a send fails instead), until a resume borrows it.
        let mut warm_input: Option<crate::runs::stdin_writer::SidecarInput> = None;
        // A warm turn whose first engine event is still to come (see `replay_init`).
        let mut init_pending = warm_turn;

        loop {
            tokio::select! {
                // The batch window elapsed: hand the buffered events to the webview.
                // Pends forever while nothing is buffered.
                _ = async {
                    match events.deadline {
                        Some(dl) => tokio::time::sleep_until(dl).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    events.flush(&app, &run_id);
                }
                _ = flush_tick.tick() => {
                    flush_log_off_thread(&mut log_file, &log_buf).await;
                }
                ctl = ctl_rx.recv(), if !ctl_done => match ctl {
                    Some(crate::runs::RunCtl::Sync(reply)) => {
                        let point = sync_point(&mut events, &app, &run_id, &mut log_file, &log_buf).await;
                        let _ = reply.send(point);
                    }
                    None => ctl_done = true,
                },
                // Watchdog: surface long waits (notices only), and detect the one
                // definitive hang the drain can see itself — the sidecar process has
                // exited but stdout never reached EOF (an orphan still holds the pipe).
                _ = watchdog_tick.tick() => {
                    let pending: Vec<(String, String)> = crate::runs::permission::pending_for(&run_id)
                        .into_iter()
                        .map(|p| (p.event.request_id, p.event.tool_name))
                        .collect();
                    // Quiet notices are Claude only: codex emits nothing while a long
                    // command runs.
                    let actions = liveness.tick(
                        tokio::time::Instant::now(),
                        turn_active,
                        &pending,
                        engine == "claude",
                    );
                    if !actions.is_empty() {
                        events.flush(&app, &run_id);
                    }
                    apply_liveness(actions, &app, &log_buf, &remote_bus, &run_id).await;

                    if exit_deadline.is_none() {
                        // No handles of ours any more: cancel_run killed and reaped
                        // the sidecar, so it has exited too.
                        let exited = {
                            let mut reg = registry.lock().await;
                            crate::runs::own_handles(&mut reg, &run_id, generation)
                                .map(|h| matches!(h.child.try_wait(), Ok(Some(_))))
                                .unwrap_or(true)
                        };
                        if exited {
                            exit_deadline = Some(tokio::time::Instant::now() + SIDECAR_EXIT_GRACE);
                        }
                    }
                }
                // Deferred drain-close safety net: a background task drained to 0 and no
                // wake turn started within the grace window, so the session is genuinely
                // idle — close stdin now so the process exits and the run isn't stuck
                // "running". Pends forever while unarmed so this arm never wins then.
                _ = async {
                    match drain_close_deadline {
                        Some(dl) => tokio::time::sleep_until(dl).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    drain_close_deadline = None;
                    if drain_should_close_stdin(live_bg_tasks, user_turn_ended_once, turn_active) {
                        let mut reg = registry.lock().await;
                        if let Some(handles) = crate::runs::own_handles(&mut reg, &run_id, generation) {
                            let warm_ok = can_keep_warm(warm_key.is_some() && usage_safe_warm(&engine, cli_version.as_deref()), unresolved_error, handles);
                            warm_input = end_turn_input(handles, warm_ok, consumed_prompts);
                            warm_end = warm_input.is_some();
                        }
                    }
                    if warm_end {
                        break;
                    }
                }
                // The session is provably over (`_devdy_closed`, or the sidecar process
                // exited) yet stdout is still open: something it started inherited
                // the pipe. Nothing more can come from the session, so stop waiting
                // and finish the run. The descendants are NOT killed (they may be
                // legitimate, e.g. a dev server); they are reported with their group.
                _ = async {
                    match exit_deadline {
                        Some(dl) => tokio::time::sleep_until(dl).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    events.flush(&app, &run_id);
                    watchdog_line(&app, &log_buf, &remote_bus, &run_id, "warn", &detach_notice(pgid)).await;
                    detached = true;
                    break;
                }
                read = stdout_reader.as_mut().expect("stdout open while draining").read_until(b'\n', &mut stdout_buf) => {
                    // `read_until` keeps a partial line in `stdout_buf` when another
                    // branch wins, so nothing is lost across iterations.
                    let line = match read {
                        Ok(0) if stdout_buf.is_empty() => Ok(None),
                        Ok(_) => Ok(Some(take_line(&mut stdout_buf))),
                        Err(e) => Err(e),
                    };
                    match line {
                        Ok(Some(l)) => {
                            // Partial-message deltas (one per token chunk) are most of
                            // stdout during a turn, but all they do here is prove the
                            // engine alive and go to the webview: read only their kind
                            // and thread (the whole line is still checked to be JSON)
                            // instead of building a `Value` for each. The first engine
                            // event of a turn takes the full path (init replay).
                            if !init_pending {
                                if let Some(main_thread) = partial_delta_head(&l) {
                                    crate::runs::runtime::observe_delta(&run_id);
                                    let actions = liveness.on_engine_progress(tokio::time::Instant::now());
                                    if !actions.is_empty() {
                                        events.flush(&app, &run_id);
                                    }
                                    apply_liveness(actions, &app, &log_buf, &remote_bus, &run_id).await;
                                    // As `is_wake_activity` / `is_main_turn_activity`
                                    // decide for a delta on the full path. Never logged
                                    // nor forwarded to the remote (see `is_partial_delta`).
                                    drain_close_deadline = None;
                                    if main_thread {
                                        turn_active = true;
                                    }
                                    events.push(l);
                                    if events.is_full() {
                                        events.flush(&app, &run_id);
                                    }
                                    continue;
                                }
                            }
                            let parsed = serde_json::from_str::<Value>(&l).ok();
                            let kind = parsed
                                .as_ref()
                                .and_then(|v| v.get("type"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            // Engine events and output lines join the batch; other
                            // control lines emit on their own channels, so release the
                            // batch first to keep the webview's view in stdout order.
                            let is_engine_event = parsed.is_some() && !kind.starts_with("_devdy_");
                            let is_output_line = parsed.is_none()
                                || matches!(kind, "_devdy_log" | "_devdy_stderr" | "_devdy_error");
                            if !is_engine_event && !is_output_line {
                                events.flush(&app, &run_id);
                            }
                            let is_result = kind == "result";
                            // A finished turn is fsynced by the next periodic
                            // flush (≤500ms), not inline on the hot path.
                            if is_result {
                                if let Some(f) = log_file.as_mut() {
                                    f.request_sync();
                                }
                            }
                            let mut budget_over: Option<crate::commands::stats::BudgetStatus> = None;
                            let mut queue_event = false;
                            let mut tap_remote = false;
                            if is_engine_event && std::mem::take(&mut init_pending) && !is_init_event(parsed.as_ref()) {
                                if let Some((line, value)) = replay_init.as_ref() {
                                    append_log(&log_buf, &format!("{}\n", line)).await;
                                    if let Some(bus) = &remote_bus {
                                        bus.publish_stream(|| crate::remote::RemoteRunEvent::Event {
                                            run_id: run_id.clone(),
                                            event: value.clone(),
                                        });
                                    }
                                    events.push(line.clone());
                                }
                            }
                            if let Some(v) = parsed.as_ref() {
                                crate::runs::runtime::observe(&run_id, v);
                            }

                            // Liveness bookkeeping: `_devdy_*` lines prove the sidecar
                            // alive; anything else is the engine making progress.
                            let now = tokio::time::Instant::now();
                            let actions = match (parsed.as_ref(), kind) {
                                (Some(_), "_devdy_heartbeat") => {
                                    heartbeat_declared = true;
                                    liveness.on_heartbeat(now)
                                }
                                (Some(v), "_devdy_ready") => {
                                    let heartbeat = ready_declares_heartbeat(v);
                                    heartbeat_declared |= heartbeat;
                                    if !heartbeat {
                                        watchdog_line(
                                            &app, &log_buf, &remote_bus, &run_id, "info",
                                            "This session bridge doesn't report liveness; only long silences during a turn will be flagged.",
                                        )
                                        .await;
                                    }
                                    liveness.on_ready(now, heartbeat)
                                }
                                (Some(_), k) if k.starts_with("_devdy_") => liveness.on_output(now),
                                (Some(v), _) => liveness.on_engine_event(now, v),
                                (None, _) => liveness.on_output(now),
                            };
                            if !actions.is_empty() {
                                events.flush(&app, &run_id);
                            }
                            apply_liveness(actions, &app, &log_buf, &remote_bus, &run_id).await;
                            match (parsed.as_ref(), kind) {
                                (Some(_), "_devdy_error") => unresolved_error = true,
                                (Some(v), "result") if v.get("subtype").and_then(|x| x.as_str()) == Some("success") => {
                                    unresolved_error = false;
                                }
                                _ => {}
                            }

                            match (parsed.as_ref(), kind) {
                                // ---- control: sidecar heartbeat (liveness only) -----
                                (Some(_), "_devdy_heartbeat") => {}
                                // ---- control: permission request withdrawn ----------
                                // The sidecar settled a request itself (the CLI cancelled
                                // the tool, or its input channel closed so no answer could
                                // ever arrive). Drop the prompt everywhere.
                                (Some(v), "_devdy_permission_cancelled") => {
                                    let request_id = v.get("requestId").and_then(|x| x.as_str()).unwrap_or_default().to_string();
                                    let was_pending = crate::runs::permission::resolve_pending(&run_id, &request_id);
                                    // A paired phone holds the prompt too (its Inbox
                                    // lists every run's): withdraw it there as well.
                                    if was_pending {
                                        if let Some(bus) = &remote_bus {
                                            bus.publish(crate::remote::RemoteRunEvent::PermissionResolved {
                                                run_id: run_id.clone(),
                                                request_id: request_id.clone(),
                                            });
                                        }
                                    }
                                    let _ = app.emit(
                                        &format!("run:permission_resolved:{}", run_id),
                                        serde_json::json!({ "request_id": request_id }),
                                    );
                                    if let Some(text) = v.get("text").and_then(|x| x.as_str()) {
                                        let level = v.get("level").and_then(|x| x.as_str()).unwrap_or("info");
                                        watchdog_line(&app, &log_buf, &remote_bus, &run_id, level, text).await;
                                    }
                                }
                                // ---- control: permission request --------------------
                                // A request still buffered from a cancelled sidecar is
                                // dropped: nobody can answer it, and once a newer turn
                                // is live it must not show up as that turn's prompt.
                                (Some(_), "_devdy_permission_request")
                                    if crate::runs::own_handles(&mut *registry.lock().await, &run_id, generation).is_none() => {}
                                (Some(v), "_devdy_permission_request") => {
                                    let session_id = session_id_arc.lock().await.clone();
                                    let evt = PermissionRequestEvent {
                                        run_id: run_id.clone(),
                                        request_id: v.get("requestId").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
                                        tool_name: v.get("tool_name").and_then(|x| x.as_str()).unwrap_or("tool").to_string(),
                                        tool_input: v.get("tool_input").cloned().unwrap_or(Value::Null),
                                        session_id,
                                        cwd: Some(cwd.clone()),
                                        title: v.get("title").and_then(|x| x.as_str()).map(str::to_string),
                                        description: v.get("description").and_then(|x| x.as_str()).map(str::to_string),
                                        display_name: v.get("display_name").and_then(|x| x.as_str()).map(str::to_string),
                                        once_only: false,
                                    };
                                    // Safe built-in devdy tools (todos, notes, Slack
                                    // threads, read-only lookups) are allowed without a
                                    // prompt. `remember` lets codex cache it for the
                                    // session. A failed delivery falls back to the prompt.
                                    if crate::runs::permission::is_auto_allowed(&evt.tool_name) {
                                        let line = format!(
                                            "{}\n",
                                            serde_json::json!({
                                                "type": "permission_response",
                                                "requestId": evt.request_id,
                                                "decision": "allow",
                                                "reason": "Auto-allowed Devdy tool",
                                                "remember": true,
                                            })
                                        );
                                        let (app, registry, remote_bus) = (app.clone(), registry.clone(), remote_bus.clone());
                                        tauri::async_runtime::spawn(async move {
                                            if crate::commands::runs::write_run_stdin(&registry, &evt.run_id, &line, "run is not accepting input")
                                                .await
                                                .is_err()
                                            {
                                                surface_permission_request(&app, &remote_bus, evt);
                                            }
                                        });
                                    } else {
                                        let request_id = evt.request_id.clone();
                                        surface_permission_request(&app, &remote_bus, evt);
                                        // A cancel that slipped in since the check above
                                        // has already cleared the run's prompts: don't
                                        // leave this one behind.
                                        if crate::runs::own_handles(&mut *registry.lock().await, &run_id, generation).is_none() {
                                            crate::runs::permission::resolve_pending(&run_id, &request_id);
                                        }
                                    }
                                }
                                // ---- control: diagnostic log (codex tracing / notes) -
                                // Carries a level so the UI renders it calmly, not as a
                                // system error. Only `error` level counts as stderr.
                                (Some(v), "_devdy_log") => {
                                    let text = v.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string();
                                    let level = v.get("level").and_then(|x| x.as_str()).unwrap_or("info").to_string();
                                    let is_err = level == "error";
                                    // An error-level line reads back as an error, as it shows live.
                                    let tag = if is_err { "[stderr]".to_string() } else { format!("[log:{}]", level) };
                                    append_log(&log_buf, &tagged_lines(&tag, &text)).await;
                                    if let Some(bus) = &remote_bus {
                                        bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
                                            run_id: run_id.clone(),
                                            line: text.clone(),
                                            is_stderr: is_err,
                                        });
                                    }
                                    events.push_output(
                                        serde_json::json!({ "run_id": run_id, "line": text, "is_stderr": is_err, "level": level }),
                                    );
                                }
                                // ---- control: sidecar stderr / errors ---------------
                                (Some(v), "_devdy_stderr") | (Some(v), "_devdy_error") => {
                                    let text = v.get("text").or_else(|| v.get("error"))
                                        .and_then(|x| x.as_str()).unwrap_or("").to_string();
                                    // A structured failure (`codex_not_logged_in`): the
                                    // UI keys its banner on `code`.
                                    let code = error_code(v);
                                    if code.as_deref() == Some(crate::commands::codex_accounts::ERR_NOT_LOGGED_IN) {
                                        codex_login_lost(&app, &db_pool, &run_id, account_id.as_deref()).await;
                                    }
                                    append_log(&log_buf, &tagged_lines("[stderr]", &text)).await;
                                    if let Some(bus) = &remote_bus {
                                        bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
                                            run_id: run_id.clone(),
                                            line: text.clone(),
                                            is_stderr: true,
                                        });
                                    }
                                    let mut payload =
                                        serde_json::json!({ "run_id": run_id, "line": text, "is_stderr": true, "level": "error" });
                                    if let Some(code) = code {
                                        payload["code"] = Value::String(code);
                                    }
                                    events.push_output(payload);
                                }
                                // ---- control: structured /usage snapshot ------------
                                // Real claude.ai plan rate-limit utilization + reset
                                // windows from the live session. Persisted as the
                                // latest-known plan-usage state and broadcast so the
                                // budget badge / settings panel refresh.
                                (Some(v), "_devdy_usage") => {
                                    persist_usage_snapshot(&app, &db_pool, &plan_usage_key, &run_id, v).await;
                                }
                                // ---- control: claude.ai connectors of this session ---
                                // Their real status on the run's account: refreshes the
                                // cache and warns about enabled ones it can't use.
                                (Some(v), "_devdy_connectors") => {
                                    crate::commands::claude_connectors::on_run_status(&app, &db_pool, &run_id, account_id.as_deref(), v).await;
                                }
                                // ---- control: Codex thread now carries its framing ----
                                // (thread/start developer instructions, or a one-time
                                // <session-framing> seed on a resumed turn). Persisted so
                                // later resumes don't seed it again.
                                (Some(_), "_devdy_framing_seeded") => {
                                    crate::conductor::commands::mark_framing_seeded(&db_pool, &run_id).await;
                                }
                                // ---- control: lifecycle (swallow) -------------------
                                (Some(_), "_devdy_ready") | (Some(_), "_devdy_done") => {}
                                // The session is torn down for good (finished, or the
                                // engine died). Release stdin so the sidecar can exit,
                                // and make sure it does: a sidecar lingering here would
                                // keep the run "running" and silently swallow follow-ups.
                                (Some(v), "_devdy_closed") => {
                                    closed_code = v.get("code").and_then(|c| c.as_i64());
                                    closed_signal = v
                                        .get("signal")
                                        .and_then(|c| c.as_str())
                                        .map(str::to_string);
                                    let mut reg = registry.lock().await;
                                    if let Some(handles) = crate::runs::own_handles(&mut reg, &run_id, generation) {
                                        handles.stdin.take();
                                    }
                                    drop(reg);
                                    exit_deadline.get_or_insert(tokio::time::Instant::now() + SIDECAR_EXIT_GRACE);
                                }
                                // ---- raw stream-json SDK message --------------------
                                (Some(v), _) => {
                                    // Partial-message deltas are UI-only: the complete
                                    // `assistant` message that follows carries the same
                                    // text, so persisting (or forwarding) every delta would
                                    // only bloat the log and the remote stream.
                                    let is_delta = is_partial_delta(v);
                                    if !is_delta {
                                        append_log(&log_buf, &format!("{}\n", l)).await;
                                    }
                                    capture_session_id(&session_id_arc, &db_pool, &run_id, v).await;
                                    // Track the active model from the init event so it
                                    // can be stamped onto the usage row at turn end.
                                    if v.get("type").and_then(|x| x.as_str()) == Some("system")
                                        && v.get("subtype").and_then(|x| x.as_str()) == Some("init")
                                    {
                                        if let Some(m) = v.get("model").and_then(|x| x.as_str()) {
                                            last_model = Some(m.to_string());
                                        }
                                        cli_version = v
                                            .get("claude_code_version")
                                            .and_then(|x| x.as_str())
                                            .map(str::to_string);
                                        replay_init = Some(replayed_init(v));
                                        results_in_process = 0;
                                        // A conductor's turn is live: a worker finishing now
                                        // defers its wake until this turn's `result`.
                                        if let Some(cst) = app.try_state::<crate::conductor::ConductorState>() {
                                            cst.turn_started(&run_id);
                                        }
                                        // Claude-shaped plan windows (Codex reports via `_devdy_usage`).
                                        if engine != "codex" && persist_plan_init_rate_limits(&db_pool, &plan_usage_key, v).await {
                                            let _ = app.emit(
                                                "plan_usage_updated",
                                                serde_json::json!({ "run_id": run_id }),
                                            );
                                            crate::commands::claude_accounts::request_balance_eval(&app);
                                        }
                                    }
                                    if engine != "codex"
                                        && v.get("type").and_then(|x| x.as_str()) == Some("rate_limit_event")
                                        && persist_plan_rate_limit_event(&db_pool, &plan_usage_key, v).await
                                    {
                                        let _ = app.emit(
                                            "plan_usage_updated",
                                            serde_json::json!({ "run_id": run_id }),
                                        );
                                        crate::commands::claude_accounts::request_balance_eval(&app);
                                    }
                                    // Keep the live background-task count current: its
                                    // `tasks` array is the full set the CLI still has
                                    // running, so we gate the turn-end stdin close on it.
                                    if v.get("type").and_then(|x| x.as_str()) == Some("system")
                                        && v.get("subtype").and_then(|x| x.as_str())
                                            == Some("background_tasks_changed")
                                    {
                                        if let Some(tasks) = v.get("tasks").and_then(|t| t.as_array()) {
                                            live_bg_tasks = count_blocking_bg_tasks(tasks);
                                        }
                                        // A `background_tasks_changed` that drains the last
                                        // task must EVENTUALLY close stdin (otherwise the
                                        // process never exits and the run is stuck "running"),
                                        // but it must NOT close it immediately: the CLI reacts
                                        // to a task finishing by WAKING the session in-process
                                        // for a fresh turn, and that drain event usually
                                        // arrives just BEFORE the wake turn starts. Closing on
                                        // it tears down the permission channel for the wake
                                        // turn, so every tool needing approval there fails with
                                        // "AbortError: Stream closed".
                                        //
                                        // So we DEFER: arm a short grace deadline instead of
                                        // closing. If a wake turn starts (any assistant/init/
                                        // stream activity) we disarm it below and let the wake
                                        // turn's own `result` close stdin via
                                        // `result_should_close_stdin`. If nothing comes (the
                                        // session is genuinely idle — the drain arrived after
                                        // the wake turn's result), the timer fires and closes.
                                        if drain_should_close_stdin(live_bg_tasks, user_turn_ended_once, turn_active) {
                                            drain_close_deadline =
                                                Some(tokio::time::Instant::now() + DRAIN_CLOSE_GRACE);
                                        } else {
                                            // Count went back up (a new task spawned) — cancel
                                            // any pending deferred close; the new work will
                                            // re-arm when it drains.
                                            drain_close_deadline = None;
                                        }
                                    }
                                    // Any wake-turn activity cancels a pending deferred
                                    // drain-close: the turn is live, so its own `result` will
                                    // close stdin once its tasks drain. Closing mid-turn here
                                    // is exactly what caused "AbortError: Stream closed".
                                    if is_wake_activity(v) {
                                        drain_close_deadline = None;
                                    }
                                    if is_main_turn_activity(v) {
                                        turn_active = true;
                                    }
                                    if project_writes.see(v, kind) {
                                        crate::commands::projects::emit_projects_changed(&app);
                                    }
                                    let created = pr_creates.see(v);
                                    if !created.is_empty() {
                                        if crate::my_prs::links::record_created(&db_pool, &run_id, &created).await {
                                            crate::my_prs::announce(&app, &db_pool).await;
                                        }
                                    }
                                    // End the turn: closing stdin makes the sidecar's
                                    // input stream close, the query finish, and the
                                    // process exit so `run:done` can fire. Follow-ups
                                    // continue via resume_run.
                                    if v.get("type").and_then(|x| x.as_str()) == Some("result") {
                                        let usage_recorded = capture_usage(
                                            &db_pool, &run_id, &project_id, &project_name,
                                            &engine, last_model.as_deref(), cli_version.as_deref(),
                                            results_in_process, v,
                                        )
                                        .await;
                                        results_in_process += 1;
                                        if usage_recorded {
                                            let _ = app.emit(
                                                "budget_status_updated",
                                                serde_json::json!({ "run_id": run_id }),
                                            );
                                        }
                                        // …but ONLY when this result truly ends the
                                        // session's work. Two cases must NOT close it,
                                        // or the permission channel dies mid-turn and
                                        // tools fail with "AbortError: Stream closed":
                                        //   1. a `result` the user never asked for (a
                                        //      resumed session's leftover background
                                        //      task) — see `result_ends_user_turn`;
                                        //   2. a `result` emitted while background tasks
                                        //      are still running — the CLI keeps the
                                        //      session alive and wakes it in-process
                                        //      when a task finishes.
                                        // The run stays "running" until the last task
                                        // drains; follow-ups then go to this same live
                                        // sidecar rather than a resume.
                                        turn_active = false;
                                        if result_ends_user_turn(v) {
                                            user_turn_ended_once = true;
                                        }
                                        if result_should_close_stdin(v, live_bg_tasks, user_turn_ended_once) {
                                            // The turn is over. Rather than closing stdin
                                            // (the process then exits), keep the process
                                            // warm for a follow-up when it can be.
                                            let mut reg = registry.lock().await;
                                            if let Some(handles) = crate::runs::own_handles(&mut reg, &run_id, generation) {
                                                let warm_ok = can_keep_warm(warm_key.is_some() && usage_safe_warm(&engine, cli_version.as_deref()), unresolved_error, handles);
                                                warm_input = end_turn_input(handles, warm_ok, consumed_prompts);
                                                warm_end = warm_input.is_some();
                                            }
                                        } else if let Some(cst) = app.try_state::<crate::conductor::ConductorState>() {
                                            // A conductor's turn ended but its sidecar stays
                                            // alive (e.g. a backgrounded Bash), so `run:done`
                                            // won't fire. Signal the turn end on the wake
                                            // channel so a wake a worker deferred meanwhile is
                                            // delivered to the live sidecar instead of lost.
                                            // (When stdin closes, `run:done` covers it.)
                                            if cst.session(&run_id).is_some() {
                                                cst.notify_run_finished(run_id.clone());
                                            }
                                        }
                                        // This turn's usage is now recorded. Re-check
                                        // the global budget; if it tipped over, tell
                                        // the UI to lock the composer so the next turn
                                        // (resume / follow-up) can't be started.
                                        if let Ok(status) =
                                            crate::commands::stats::budget_status_for(&db_pool, &engine, account_id.as_deref()).await
                                        {
                                            if status.is_over {
                                                // Announced below, after the result.
                                                budget_over = Some(status);
                                            }
                                        }
                                    }
                                    // Queued (and tapped for remote) below, once `parsed`
                                    // is no longer borrowed: moved rather than cloned.
                                    queue_event = true;
                                    tap_remote = !is_delta;
                                }
                                // ---- non-JSON line (rare) ---------------------------
                                (None, _) => {
                                    append_log(&log_buf, &format!("{}\n", l)).await;
                                    if let Some(bus) = &remote_bus {
                                        bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
                                            run_id: run_id.clone(),
                                            line: l.clone(),
                                            is_stderr: false,
                                        });
                                    }
                                    events.push_output(
                                        serde_json::json!({ "run_id": run_id, "line": l, "is_stderr": false }),
                                    );
                                }
                            }
                            if queue_event {
                                if let (true, Some(bus), Some(v)) = (tap_remote, &remote_bus, parsed) {
                                    bus.publish_stream(|| crate::remote::RemoteRunEvent::Event {
                                        run_id: run_id.clone(),
                                        event: v,
                                    });
                                }
                                // The line parsed as JSON, so it goes to the webview
                                // as is (see `EventBatch::push`).
                                events.push(l);
                                // A turn's end goes out at once: `run:done` and the
                                // finished state shouldn't wait on the window.
                                if is_result {
                                    events.flush(&app, &run_id);
                                }
                            }
                            // The notice that the turn tipped the budget over joins
                            // the transcript (log and webview) right after its result.
                            if let Some(status) = budget_over.take() {
                                let notice = budget_notice(&status.source, status.percent);
                                append_log(&log_buf, &format!("[stderr] {}\n", notice)).await;
                                events.push_output(serde_json::json!({
                                    "run_id": run_id, "line": notice, "is_stderr": true, "level": "error",
                                }));
                                events.flush(&app, &run_id);
                            }
                            if events.is_full() {
                                events.flush(&app, &run_id);
                            }
                            if warm_end {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
                line = stderr_reader.as_mut().expect("stderr open while draining").next_line(), if !stderr_done => {
                    let l = match line {
                        Ok(Some(l)) => l,
                        _ => {
                            stderr_done = true;
                            continue;
                        }
                    };
                    {
                        let actions = liveness.on_output(tokio::time::Instant::now());
                        if !actions.is_empty() {
                            events.flush(&app, &run_id);
                        }
                        apply_liveness(actions, &app, &log_buf, &remote_bus, &run_id).await;
                        append_log(&log_buf, &format!("[stderr] {}\n", l)).await;
                        if let Some(bus) = &remote_bus {
                            bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
                                run_id: run_id.clone(),
                                line: l.clone(),
                                is_stderr: true,
                            });
                        }
                        // Batched rather than emitted (and the batch flushed) per
                        // line: see `EventBatch` / `STDERR_LINES_PER_FLUSH`.
                        events.push_stderr(l);
                        if events.is_full() {
                            events.flush(&app, &run_id);
                        }
                    }
                }
            }
        }

        // Whatever is still batched precedes everything below, `run:done` included.
        events.flush(&app, &run_id);
        // A turn that stopped (cancelled, crashed) after such a tool ran but
        // before its result came back may still have written the project.
        if project_writes.take_pending() {
            crate::commands::projects::emit_projects_changed(&app);
        }

        // Drain any trailing stderr after stdout closed — bounded: a descendant may
        // hold stderr open long after the session ended. (Skipped when we already
        // stopped waiting on the pipes.)
        // (Also skipped for a warm process: it is still running, and keeps its pipes.)
        let (trailing, stderr_complete) = if detached || warm_end {
            (Vec::new(), true)
        } else {
            drain_trailing_lines(stderr_reader.as_mut().expect("stderr open"), SIDECAR_EXIT_GRACE).await
        };
        if !stderr_complete {
            watchdog_line(
                &app,
                &log_buf,
                &remote_bus,
                &run_id,
                "warn",
                &detach_notice(pgid),
            )
            .await;
        }
        // Stop reading for good: from here on nothing is emitted for this run except
        // its `run:done` below.
        if !warm_end {
            stdout_reader = None;
            stderr_reader = None;
        }
        for l in trailing {
            append_log(&log_buf, &format!("[stderr] {}\n", l)).await;
            if let Some(bus) = &remote_bus {
                bus.publish_stream(|| crate::remote::RemoteRunEvent::Output {
                    run_id: run_id.clone(),
                    line: l.clone(),
                    is_stderr: true,
                });
            }
            events.push_stderr(l);
        }
        events.flush(&app, &run_id);

        // Final persist (anything appended since the last periodic flush),
        // fsynced: the turn is over.
        if let Some(f) = log_file.as_mut() {
            f.request_sync();
        }
        flush_log_off_thread(&mut log_file, &log_buf).await;

        // How the sidecar process ended. stdout EOF usually lands just before the
        // exit, so poll briefly — without holding the registry lock across the wait.
        // A warm process is meant to keep running: nothing to wait for.
        let mut exit_status: Option<std::process::ExitStatus> = None;
        let polls = if warm_end { 0 } else { 60 };
        for _ in 0..polls {
            let polled = {
                let mut reg = registry.lock().await;
                match crate::runs::own_handles(&mut reg, &run_id, generation) {
                    Some(h) => h.child.try_wait().ok().flatten().map(Some),
                    None => Some(None), // cancelled (removed by cancel_run) or superseded
                }
            };
            if let Some(status) = polled {
                exit_status = status;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        // Hold the handover gate until `run:done` is emitted. A resume (e.g. a
        // conductor `session_send` that sees the DB status flip) needs it to register
        // the next turn, so its `run:activated` can never overtake this turn's
        // `run:done` — otherwise the webview applies them out of order and shows the
        // live worker as finished. The registry lock itself is only held to
        // unregister: it is not held across the DB write, so a slow write never
        // stalls input, cancels or permission answers of every other run.
        let gate = crate::runs::handover_gate(&run_id).await;
        let (turn_end, kept) = crate::runs::take_turn(&mut *registry.lock().await, &run_id, generation);
        // Unregistered: nothing can find this turn's log buffer any more. Persist
        // what reached it since the final flush (a follow-up or a line appended
        // meanwhile), and answer the syncs that came in after the loop stopped
        // polling for them — the run is still live until its `run:done` below.
        answer_late_syncs(&mut ctl_rx, &mut events, &app, &run_id, &mut log_file, &log_buf).await;
        // Where this turn's log ends: everything it emitted is before it, and
        // nothing after it is (a next turn registers only after `run:done`).
        let log_end = log_file.as_ref().and_then(|f| f.synced_end().ok());
        // Only a warm end keeps the handles; any other end drops them here, as
        // before. A kept process is parked right away — under the gate, before
        // the status write — so a follow-up that sees this turn finished finds it.
        // Processes killed with a dropped turn: waited for after the gate (a
        // crashed sidecar's engine processes can take a moment to go), but
        // before the leases go with this drain.
        let mut killed: Vec<u32> = Vec::new();
        let parked = match (kept, warm_key.clone()) {
            (Some(mut handles), Some(key)) if warm_end => {
                // Its input goes back with it; what it was handed so far
                // belonged to the turns that are over.
                handles.stdin = warm_input.take();
                consumed_prompts = handles.stdin.as_ref().map_or(consumed_prompts, |i| i.prompts());
                // Idle, it gets no credentials: whatever the turn left running
                // in the background must not keep reaching the broker as this
                // run. A borrower registers it again for the next turn.
                drop(handles.broker_run.take());
                let (ctl_tx, warm_ctl_rx) = tokio::sync::mpsc::unbounded_channel();
                let token = crate::runs::warm::park(
                    &run_id,
                    crate::runs::warm::ParkInfo {
                        key,
                        session_id: session_id_arc.lock().await.clone(),
                        pgid: handles.pgid,
                        ctl: ctl_tx,
                        leases: engine_leases.clone(),
                    },
                );
                Some((handles, token, warm_ctl_rx))
            }
            (kept, _) => {
                killed = release_turn_handles(kept, exit_status.is_some(), &engine_leases).await;
                None
            }
        };
        if turn_end == TurnEnd::Superseded {
            // This turn was cancelled and a newer one already took over the run: its
            // status, events and pending prompts are no longer this drain's to touch.
            drop(gate);
            wait_killed_gone(&killed).await;
            consume_conductor_cancel(&app, &db_pool, &run_id).await;
            return;
        }
        // The sidecar is gone, so any request it was blocked on can never be answered.
        crate::runs::permission::clear_pending(&run_id);
        let final_status = final_run_status(
            turn_end == TurnEnd::Cancelled,
            unresolved_error,
            closed_code,
            closed_signal.as_deref(),
            exit_status,
        );
        crate::runs::runtime::end(
            &run_id,
            final_status,
            crate::runs::runtime::exit_reason(
                closed_code,
                closed_signal.as_deref(),
                exit_status.map(|s| s.success()),
            )
            .as_deref(),
        );
        let finished_at = chrono::Utc::now().to_rfc3339();
        let _ = sqlx::query("UPDATE runs SET output_path = ? WHERE id = ?")
            .bind(log_path.to_string_lossy().as_ref())
            .bind(&run_id)
            .execute(&db_pool)
            .await;
        // A turn finishing is not user activity, so it must not float the run in
        // History. last_activity_at is only pinned to the run's existing sort key
        // (old row values) so the new finished_at can't take over the COALESCE.
        // After a cancel, cancel_run has written the status: a row back at
        // `running` is a resume already under way, which must not be overwritten.
        let _ = sqlx::query(final_status_sql(turn_end))
            .bind(final_status)
            .bind(&finished_at)
            .bind(&finished_at)
            .bind(&run_id)
            .execute(&db_pool)
            .await;
        crate::runs::runtime_snapshot::invalidate_today();

        if let Some(bus) = &remote_bus {
            bus.publish(crate::remote::RemoteRunEvent::Done {
                run_id: run_id.clone(),
                status: final_status.to_string(),
            });
        }
        let _ = app.emit(
            &format!("run:done:{}", run_id),
            serde_json::json!({ "run_id": run_id, "status": final_status, "log_end": log_end }),
        );
        drop(gate);
        wait_killed_gone(&killed).await;
        // Done, failed or stopped: the outcome waits for the user either way.
        crate::focus::sync_todo_with_run(&app, &db_pool, &run_id, false).await;

        // Close the conductor control loop: hand this finished run's id to the
        // conductor wake consumer (a channel send, never a direct resume). If the run
        // is a worker, the consumer auto-resumes its idle conductor so it reads the
        // result and continues without the human having to prod it; if the run is
        // itself a conductor, the consumer frees its auto-wake slot. The channel hop
        // keeps this drain future independent of `resume_run` (which spawns another
        // drain), which would otherwise make the drain's auto-traits cyclic.
        if let Some(cst) = app.try_state::<crate::conductor::ConductorState>() {
            cst.notify_run_finished(run_id.clone());
        }

        // The turn is over and reported. A warm process now waits for a follow-up
        // (a resume with the same config borrows it back for a new turn) and
        // otherwise ends silently: its exit is not a turn event.
        let Some((handles, token, warm_ctl_rx)) = parked else {
            return;
        };
        let next = park_warm(
            &app,
            &db_pool,
            &run_id,
            handles,
            token,
            warm_ctl_rx,
            stdout_reader.as_mut().expect("stdout open"),
            &mut stdout_buf,
            stderr_reader.as_mut().expect("stderr open"),
            &mut stderr_done,
            &plan_usage_key,
        )
        .await;
        let Some(next) = next else {
            return;
        };
        generation = next;
        merge_existing_log = true;
        warm_turn = true;
    }
}

/// `text` as log records under `tag` (`[stderr]`, `[log:<level>]`), one per
/// line (trailing line breaks dropped): a record never spans lines, or its
/// continuation would read back as junk (and be dropped) rather than as part
/// of it. The webview splits a multi-line `run:output` the same way.
fn tagged_lines(tag: &str, text: &str) -> String {
    let mut out = String::with_capacity(text.len() + tag.len() + 2);
    for line in text.trim_end_matches(['\n', '\r']).split('\n') {
        out.push_str(tag);
        out.push(' ');
        out.push_str(line.strip_suffix('\r').unwrap_or(line));
        out.push('\n');
    }
    out
}

/// Tracks a turn's calls to the devdy MCP tools that write projects / repos,
/// so the project list is announced as changed once one's result is in.
#[derive(Default)]
struct ProjectWrites {
    pending: bool,
}

impl ProjectWrites {
    /// Note an engine event; true when the list should be announced now (the
    /// result of such a call, or the turn's end, came in).
    fn see(&mut self, v: &Value, kind: &str) -> bool {
        if calls_project_write_tool(v) {
            self.pending = true;
            false
        } else if matches!(kind, "user" | "result") {
            std::mem::take(&mut self.pending)
        } else {
            false
        }
    }

    /// At a turn's end: true when a call never got its result in.
    fn take_pending(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }
}

/// An `assistant` message calling a devdy MCP tool that creates projects or
/// links / unlinks repos.
fn calls_project_write_tool(v: &Value) -> bool {
    v.get("type").and_then(|t| t.as_str()) == Some("assistant")
        && v.pointer("/message/content").and_then(|c| c.as_array()).is_some_and(|blocks| {
            blocks.iter().any(|b| {
                b.get("type").and_then(|t| t.as_str()) == Some("tool_use")
                    && matches!(
                        b.get("name").and_then(|n| n.as_str()),
                        Some("mcp__devdy__projects_create" | "mcp__devdy__repos_add" | "mcp__devdy__repos_remove")
                    )
            })
        })
}

/// The transcript line for a turn that tipped the global budget over — the
/// line the transcript shows right after that turn's result.
fn budget_notice(source: &str, percent: i64) -> String {
    let what = if source == "plan" { "subscription plan" } else { "token budget" };
    format!("⚠ Budget reached: {percent}% of the {what} limit. New turns are blocked (override per turn to continue).")
}

/// Persist a sidecar's structured `/usage` snapshot (`_devdy_usage`): real plan
/// rate-limit utilization + reset windows, kept as the latest-known plan-usage
/// state and broadcast so the budget badge / settings panel refresh.
async fn persist_usage_snapshot(
    app: &AppHandle,
    db_pool: &sqlx::SqlitePool,
    plan_usage_key: &str,
    run_id: &str,
    v: &Value,
) {
    let Some(usage) = v.get("usage") else {
        return;
    };
    // Codex sidecar tags its snapshot `provider:"codex"` and carries
    // `rate_limits` directly; route it to the Codex plan-usage state of the
    // run's account (`plan_usage_key` is the Codex key for a Codex run).
    let is_codex = usage.get("provider").and_then(|p| p.as_str()) == Some("codex");
    let persisted = if is_codex {
        if let Some(rl) = usage.get("rate_limits") {
            crate::commands::codex_sessions::persist_codex_plan_usage_at(db_pool, plan_usage_key, rl).await
        } else {
            false
        }
    } else {
        persist_plan_usage(db_pool, plan_usage_key, usage).await
    };
    if persisted {
        let _ = app.emit("plan_usage_updated", serde_json::json!({ "run_id": run_id }));
        // Fresh plan utilization → re-balance that engine's default account.
        if is_codex {
            crate::commands::codex_accounts::request_codex_balance_eval(app);
        } else {
            crate::commands::claude_accounts::request_balance_eval(app);
        }
    }
}

/// The settings key a run's live plan usage goes to: its account's snapshot
/// for its engine (the global key when it runs on no managed account).
fn run_plan_usage_key(engine: &str, account_id: Option<&str>) -> String {
    if engine == "codex" {
        crate::commands::codex_accounts::codex_plan_usage_key(account_id)
    } else {
        crate::commands::stats::claude_plan_usage_key(account_id)
    }
}

/// The DB side of [`codex_login_lost`]: the run's managed account (if any)
/// becomes `needs_login`.
async fn flag_codex_login_lost(db_pool: &sqlx::SqlitePool, account_id: Option<&str>) {
    if let Some(id) = account_id {
        crate::commands::codex_accounts::mark_codex_account_needs_login(db_pool, id).await;
    }
}

/// The structured `code` of a sidecar `_devdy_error` (`codex_not_logged_in`…).
fn error_code(v: &Value) -> Option<String> {
    v.get("code")
        .and_then(|c| c.as_str())
        .filter(|c| !c.is_empty())
        .map(str::to_string)
}

/// The sidecar reported the run's Codex login unusable: flag the account
/// (`needs_login`, so balancing skips it) and tell the UI which account to
/// sign in again. `account_id` None = the global `~/.codex` login.
async fn codex_login_lost(app: &AppHandle, db_pool: &sqlx::SqlitePool, run_id: &str, account_id: Option<&str>) {
    flag_codex_login_lost(db_pool, account_id).await;
    let _ = app.emit("codex_account_needs_login", needs_login_payload(run_id, account_id));
}

/// `codex_account_needs_login` payload: the run and its account (`null` = the
/// global `~/.codex` login).
fn needs_login_payload(run_id: &str, account_id: Option<&str>) -> Value {
    serde_json::json!({ "run_id": run_id, "account_id": account_id })
}

/// Whether a turn that just ended may keep its process warm instead of closing
/// its stdin: only a spawn with a warm key (a run start/resume), after a clean
/// turn, with its input still open, and without per-run SSH access (its agent
/// holds the keys of the moment; a follow-up always gets a fresh one).
/// Is this a `system.init`?
fn is_init_event(v: Option<&Value>) -> bool {
    v.is_some_and(|v| {
        v.get("type").and_then(|t| t.as_str()) == Some("system")
            && v.get("subtype").and_then(|s| s.as_str()) == Some("init")
    })
}

/// A `system.init` to replay on a later turn of the same process, marked
/// `devdy_replayed: true` (as a line and as a value).
fn replayed_init(init: &Value) -> (String, Value) {
    let mut v = init.clone();
    if let Some(obj) = v.as_object_mut() {
        obj.insert("devdy_replayed".into(), Value::Bool(true));
    }
    (v.to_string(), v)
}

/// Usage stays exact across turns of one process: a Claude CLI whose running
/// totals reset per process (before the carry-over versions) can't tell an
/// in-process turn from a fresh one in the ledger, so its process is never
/// kept warm. Codex reports each turn's own usage.
fn usage_safe_warm(engine: &str, cli_version: Option<&str>) -> bool {
    engine != "claude" || crate::runs::model_usage::carries_over(cli_version)
}

/// Whether every prompt handed to a process was for the turns that ended:
/// `written` so far, `consumed` by its earlier turns, and the one this turn
/// ran. Any more arrived during this turn — the sidecar queued it as a turn of
/// its own, which starts after this `result`.
fn prompts_settled(written: u64, consumed: u64) -> bool {
    written <= consumed + 1
}

/// A turn ended with nothing left for the process (decided under the registry
/// lock, where `write_run_prompt` counts prompts): keep it warm when it can
/// be and no prompt is still queued in it — its input is taken out of the
/// handles and returned, so no follow-up reaches a process being parked —
/// else close its input, so the process finishes what it holds (a queued
/// prompt runs as one more turn, drained like any) and exits.
fn end_turn_input(
    handles: &mut crate::runs::RunHandles,
    warm_ok: bool,
    consumed: u64,
) -> Option<crate::runs::stdin_writer::SidecarInput> {
    let input = handles.stdin.take()?;
    (warm_ok && prompts_settled(input.prompts(), consumed)).then_some(input)
}

fn can_keep_warm(has_key: bool, unresolved_error: bool, handles: &crate::runs::RunHandles) -> bool {
    has_key && !unresolved_error && handles.stdin.is_some() && handles.ssh_access.is_none()
}

/// A finished turn's process, parked warm (see `runs::warm`; the drain parked
/// it as `token`, with `ctl_rx` as its control channel): wait for a
/// follow-up to borrow it — returns the new turn's generation — or let it go
/// (idle timeout, eviction, release, unexpected output, exit) and return None.
/// The turn was already reported, so nothing here is a turn event: no emits
/// for the run, nothing written to its log.
#[allow(clippy::too_many_arguments)]
async fn park_warm(
    app: &AppHandle,
    db_pool: &sqlx::SqlitePool,
    run_id: &str,
    handles: crate::runs::RunHandles,
    token: u64,
    mut ctl_rx: tokio::sync::mpsc::UnboundedReceiver<crate::runs::warm::Ctl>,
    stdout: &mut BufReader<ChildStdout>,
    stdout_buf: &mut Vec<u8>,
    stderr: &mut CappedLines<BufReader<ChildStderr>>,
    stderr_done: &mut bool,
    plan_usage_key: &str,
) -> Option<u64> {
    use crate::runs::warm;
    let idle = tokio::time::sleep(warm::IDLE_TIMEOUT);
    tokio::pin!(idle);
    let mut handles = Some(handles);
    // Told once the process is gone (a cold start waits for it).
    let mut done: Option<tokio::sync::oneshot::Sender<()>> = None;
    let reason = loop {
        tokio::select! {
            _ = &mut idle => break "idle",
            ctl = ctl_rx.recv() => match ctl {
                Some(warm::Ctl::Lend(reply)) => {
                    let (go_tx, go_rx) = tokio::sync::oneshot::channel();
                    let lent = warm::Lent { handles: handles.take().expect("parked handles"), go: go_tx };
                    match reply.send(lent) {
                        Ok(()) => {
                            if let Ok(Some(next)) = go_rx.await {
                                return Some(next);
                            }
                            // The borrower couldn't register it (and killed it).
                            let _ = tokio::time::timeout(
                                SIDECAR_EXIT_GRACE,
                                drain_until_exit(stdout, stdout_buf, stderr, stderr_done),
                            )
                            .await;
                            return None;
                        }
                        Err(lent) => {
                            handles = Some(lent.handles);
                            break "borrower gone";
                        }
                    }
                }
                Some(warm::Ctl::Release(ack)) => {
                    done = ack;
                    break "released";
                }
                None => break "released",
            },
            read = stdout.read_until(b'\n', stdout_buf) => {
                match read {
                    Ok(0) if stdout_buf.is_empty() => break "exited",
                    Err(_) => break "exited",
                    _ => {}
                }
                let line = take_line(stdout_buf);
                if !parked_line_is_benign(app, db_pool, run_id, plan_usage_key, &line).await {
                    break "unexpected output";
                }
            }
            line = stderr.next_line(), if !*stderr_done => {
                if !matches!(line, Ok(Some(_))) {
                    *stderr_done = true;
                }
            }
        }
    };
    // Still parked (idle, exit, unexpected output): leave the pool. Otherwise
    // whoever removed the entry already dropped its broker registration.
    warm::unpark(run_id, token);
    let mut handles = handles.expect("handles kept on release");
    tracing::debug!(event = "warm_sidecar_released", run_id, reason);
    // The same graceful end a finished turn always got: close its input.
    handles.stdin.take();
    let exited = reason == "exited"
        || tokio::time::timeout(
            SIDECAR_EXIT_GRACE,
            drain_until_exit(stdout, stdout_buf, stderr, stderr_done),
        )
        .await
        .is_ok();
    let reaped = exited
        && tokio::time::timeout(std::time::Duration::from_secs(2), handles.child.wait())
            .await
            .is_ok();
    if !reaped {
        if let Some(pgid) = handles.pgid {
            kill_process_group(pgid);
        }
        let _ = handles.child.kill().await;
    }
    drop(handles);
    if let Some(done) = done {
        let _ = done.send(());
    }
    // Only now, with the process gone: a lend that raced the release is still
    // queued here, and its borrower starts cold once this drops it — never
    // while this process still holds the session.
    drop(ctl_rx);
    None
}

/// Read (and discard) a parked process's output until stdout closes.
async fn drain_until_exit(
    stdout: &mut BufReader<ChildStdout>,
    stdout_buf: &mut Vec<u8>,
    stderr: &mut CappedLines<BufReader<ChildStderr>>,
    stderr_done: &mut bool,
) {
    loop {
        tokio::select! {
            read = stdout.read_until(b'\n', stdout_buf) => {
                let more = matches!(read, Ok(n) if n > 0);
                stdout_buf.clear();
                if !more {
                    return;
                }
            }
            line = stderr.next_line(), if !*stderr_done => {
                if !matches!(line, Ok(Some(_))) {
                    *stderr_done = true;
                }
            }
        }
    }
}

/// What a parked (idle) process may print without being let go: liveness and
/// usage bookkeeping. Plan usage is still persisted (it is app-wide, not part
/// of the finished turn). Anything that looks like a turn — engine messages, a
/// permission request — or like the session ending is not.
async fn parked_line_is_benign(
    app: &AppHandle,
    db_pool: &sqlx::SqlitePool,
    run_id: &str,
    plan_usage_key: &str,
    line: &str,
) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return true;
    };
    match parked_line_kind(&v) {
        ParkedLine::Ignore => true,
        ParkedLine::Usage => {
            persist_usage_snapshot(app, db_pool, plan_usage_key, run_id, &v).await;
            true
        }
        ParkedLine::RateLimit => {
            if persist_plan_rate_limit_event(db_pool, plan_usage_key, &v).await {
                let _ = app.emit("plan_usage_updated", serde_json::json!({ "run_id": run_id }));
                crate::commands::claude_accounts::request_balance_eval(app);
            }
            true
        }
        ParkedLine::Release => false,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ParkedLine {
    Ignore,
    Usage,
    RateLimit,
    Release,
}

fn parked_line_kind(v: &Value) -> ParkedLine {
    let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    match kind {
        "_devdy_usage" => ParkedLine::Usage,
        "rate_limit_event" => ParkedLine::RateLimit,
        "_devdy_permission_request" | "_devdy_closed" | "_devdy_error" => ParkedLine::Release,
        k if k.starts_with("_devdy_") => ParkedLine::Ignore,
        // Status-like system messages are harmless; a new `init` is a turn.
        "system" if v.get("subtype").and_then(|s| s.as_str()) != Some("init") => ParkedLine::Ignore,
        _ => ParkedLine::Release,
    }
}

/// A superseded turn never reports its end, so a conductor's cancel marker for
/// it (`mark_cancelling`, meant to swallow exactly this exit) would otherwise
/// survive and swallow the NEW turn's real finish — the idle conductor would
/// never be woken. Consume it here instead. No wake is sent: the worker is live
/// again. (`take_finish_seen` with an empty `finished_at` only ever removes the
/// cancel marker; a recorded real finish is left untouched.)
async fn consume_conductor_cancel(app: &AppHandle, db_pool: &sqlx::SqlitePool, run_id: &str) {
    let Some(cst) = app.try_state::<crate::conductor::ConductorState>() else {
        return;
    };
    let conductor: Option<String> = sqlx::query_scalar(
        "SELECT conductor_run_id FROM runs WHERE id = ? AND role = 'worker'",
    )
    .bind(run_id)
    .fetch_optional(db_pool)
    .await
    .ok()
    .flatten()
    .flatten();
    if let Some(conductor) = conductor {
        cst.take_finish_seen(&conductor, run_id, "");
    }
}

/// The final status write of a turn that was not superseded (binds: status,
/// finished_at, finished_at, run id). A row already `cancelled` keeps it: a
/// stop (user cancel, clean quit — `recovery::mark_quit_cancelled`) decided
/// how the run ended, and the killed process must not turn it into `failed`.
fn final_status_sql(turn_end: TurnEnd) -> &'static str {
    if turn_end == TurnEnd::Cancelled {
        "UPDATE runs SET status = ?, finished_at = ?, \
         last_activity_at = COALESCE(last_activity_at, finished_at, started_at, created_at, ?) \
         WHERE id = ? AND status != 'running'"
    } else {
        "UPDATE runs SET status = ?, finished_at = ?, \
         last_activity_at = COALESCE(last_activity_at, finished_at, started_at, created_at, ?) \
         WHERE id = ? AND status != 'cancelled'"
    }
}

/// One stdout line out of `buf` (emptied), without its `\n` / `\r\n`; invalid
/// UTF-8 is replaced rather than failing the read.
fn take_line(buf: &mut Vec<u8>) -> String {
    if buf.last() == Some(&b'\n') {
        buf.pop();
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
    }
    if buf.capacity() > STDOUT_BUF_KEEP {
        // A huge line (an image, a whole file read): hand its allocation over
        // instead of copying it, which also stops the reader from holding
        // multi-MB of capacity for the rest of the run.
        return utf8_lossy_owned(std::mem::take(buf));
    }
    let line = String::from_utf8_lossy(buf).into_owned();
    buf.clear();
    line
}

/// Line buffer capacity the stdout reader keeps between lines.
const STDOUT_BUF_KEEP: usize = 1024 * 1024;

/// Bytes kept of one sidecar stderr line; the rest is dropped and counted in a
/// marker. stderr is diagnostics, and an unbounded line (a dumped buffer, a
/// minified bundle in a stack trace) would otherwise be held, logged and sent
/// to the webview whole.
const STDERR_LINE_MAX: usize = 64 * 1024;

fn utf8_lossy_owned(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Lines of a pipe, each cut to `cap` bytes, decoded lossily (one bad UTF-8
/// byte must not read as EOF). Cancel-safe: a partial line stays buffered when
/// a `select!` drops `next_line`.
struct CappedLines<R> {
    reader: R,
    buf: Vec<u8>,
    /// Bytes of the current line dropped past `cap`.
    dropped: usize,
    cap: usize,
}

impl<R: tokio::io::AsyncBufRead + Unpin> CappedLines<R> {
    fn new(reader: R, cap: usize) -> Self {
        Self { reader, buf: Vec::new(), dropped: 0, cap }
    }

    /// The next line without its ending, or `None` at EOF.
    async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            let avail = self.reader.fill_buf().await?;
            if avail.is_empty() {
                if self.buf.is_empty() && self.dropped == 0 {
                    return Ok(None);
                }
                return Ok(Some(self.take()));
            }
            // Nothing awaits from here to `consume`, so a cancel can't lose bytes.
            let newline = avail.iter().position(|b| *b == b'\n');
            let content = newline.unwrap_or(avail.len());
            let keep = content.min(self.cap.saturating_sub(self.buf.len()));
            self.buf.extend_from_slice(&avail[..keep]);
            self.dropped += content - keep;
            self.reader.consume(newline.map_or(content, |i| i + 1));
            if newline.is_some() {
                return Ok(Some(self.take()));
            }
        }
    }

    fn take(&mut self) -> String {
        let mut bytes = std::mem::take(&mut self.buf);
        if self.dropped == 0 && bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        let mut line = utf8_lossy_owned(bytes);
        if self.dropped > 0 {
            line.push_str(&format!(" … [{} more bytes]", self.dropped));
            self.dropped = 0;
        }
        line
    }
}

/// Grace window after a background task drains to 0 before the deferred
/// drain-close fires. Long enough for the CLI's in-process wake-up turn to start
/// emitting (which disarms the close), short enough that a genuinely idle session
/// still finishes promptly. Biased generous: closing late only delays `run:done`
/// by this much, while closing early reintroduces "AbortError: Stream closed".
const DRAIN_CLOSE_GRACE: std::time::Duration = std::time::Duration::from_millis(3000);

/// Read whatever is left on a pipe after the session ended, but give up after
/// `grace`: a descendant that inherited the pipe can hold it open indefinitely.
/// Returns the lines read and whether EOF was reached.
async fn drain_trailing_lines<R>(
    reader: &mut CappedLines<R>,
    grace: std::time::Duration,
) -> (Vec<String>, bool)
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut lines = Vec::new();
    let deadline = tokio::time::Instant::now() + grace;
    loop {
        match tokio::time::timeout_at(deadline, reader.next_line()).await {
            Ok(Ok(Some(l))) => lines.push(l),
            Ok(_) => return (lines, true),
            Err(_) => return (lines, false),
        }
    }
}

/// Is any process of group `pgid` still alive (signal 0 = existence check)?
fn process_group_alive(pgid: u32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::killpg(pgid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
        false
    }
}

/// Visible notice, always emitted when we stop waiting on pipes some process
/// still holds open after the session ended. Those processes are left running
/// (never killed on this path). When the session's original process group is
/// still alive the notice names it so the user can stop it; otherwise the holder
/// left the group (e.g. `setsid()`) and can't be addressed by it.
fn detach_notice(pgid: Option<u32>) -> String {
    match pgid.filter(|g| process_group_alive(*g)) {
        Some(pgid) => format!(
            "⚠ The session has ended, but process(es) it started are still running (process group {pgid}) and kept its output open. They were left running and are listed under Background processes, where you can stop them (or run `kill -TERM -{pgid}`)."
        ),
        None => "⚠ The session has ended, but a process it started (outside its process group) is still holding its output open. Devdy stopped waiting for it and left it running; it is listed under Background processes.".to_string(),
    }
}

/// Final status of a run whose sidecar is gone. `cancelled` wins (the user
/// stopped it); otherwise `failed` when the session ended on an unresolved
/// `_devdy_error`, reported a non-zero code or a signal with `_devdy_closed`, or
/// the process exited unsuccessfully. An unknown exit status (not reaped yet,
/// or left running when we stopped waiting) counts as success.
fn final_run_status(
    was_cancelled: bool,
    unresolved_error: bool,
    closed_code: Option<i64>,
    closed_signal: Option<&str>,
    exit_status: Option<std::process::ExitStatus>,
) -> &'static str {
    if was_cancelled {
        return "cancelled";
    }
    let bad_close = closed_code.is_some_and(|c| c != 0) || closed_signal.is_some();
    let bad_exit = exit_status.is_some_and(|s| !s.success());
    if unresolved_error || bad_close || bad_exit {
        "failed"
    } else {
        "done"
    }
}

/// Does this `_devdy_ready` declare the sidecar's liveness heartbeat?
fn ready_declares_heartbeat(ready: &Value) -> bool {
    ready
        .pointer("/capabilities/heartbeat_ms")
        .and_then(|v| v.as_u64())
        .is_some_and(|ms| ms > 0)
}

/// Is this raw SDK message the MAIN thread's turn making progress? Unlike
/// [`is_wake_activity`], messages of subagents (`parent_tool_use_id` set) don't
/// count: background subagents keep streaming after the parent turn's `result`
/// (seen in real logs), and treating that as an active turn would block the
/// drain-close forever and flag a finished turn as "quiet".
fn is_main_turn_activity(value: &Value) -> bool {
    let main_thread = matches!(value.get("parent_tool_use_id"), None | Some(Value::Null));
    match value.get("type").and_then(|t| t.as_str()) {
        Some("assistant") | Some("user") | Some("stream_event") => main_thread,
        Some("system") => value.get("subtype").and_then(|s| s.as_str()) == Some("init"),
        _ => false,
    }
}

/// The parts of a stdout line [`partial_delta_head`] reads; everything else is
/// skipped (still parsed, so a malformed line is not taken for a delta).
#[derive(serde::Deserialize)]
struct DeltaHead<'a> {
    #[serde(rename = "type", borrow, default)]
    kind: Option<std::borrow::Cow<'a, str>>,
    #[serde(default)]
    parent_tool_use_id: Option<serde::de::IgnoredAny>,
}

/// When `line` is a partial-message delta (a JSON object of type
/// `stream_event`, see [`is_partial_delta`]): whether it belongs to the main
/// thread (no `parent_tool_use_id`, as [`is_main_turn_activity`] decides).
/// None for any other line, which then takes the full parse.
fn partial_delta_head(line: &str) -> Option<bool> {
    // Objects only: serde's derived Deserialize also accepts a JSON array for a
    // struct (fields in order), which would read `["stream_event"]` as a delta.
    if !line.trim_start().starts_with('{') || !line.contains("stream_event") {
        return None;
    }
    let head: DeltaHead = serde_json::from_str(line).ok()?;
    (head.kind.as_deref() == Some("stream_event")).then_some(head.parent_tool_use_id.is_none())
}

/// Is this raw SDK message a partial-message delta (`includePartialMessages`)?
fn is_partial_delta(value: &Value) -> bool {
    value.get("type").and_then(|t| t.as_str()) == Some("stream_event")
}

/// Does this raw SDK stream message mean a (wake-up) turn is actively running?
/// Used to disarm a pending deferred drain-close: once the CLI has started a turn,
/// its own `result` is what should close stdin — not the drain event that preceded
/// it. Only `system/init` counts among system messages; `background_tasks_changed`
/// (also `type: system`) is the drain signal itself and must not disarm.
fn is_wake_activity(value: &Value) -> bool {
    match value.get("type").and_then(|t| t.as_str()) {
        Some("assistant") | Some("user") | Some("stream_event") => true,
        Some("system") => {
            value.get("subtype").and_then(|s| s.as_str()) == Some("init")
        }
        _ => false,
    }
}

/// Does this `result` event close the turn the user started?
///
/// A user turn ends with a plain `result` (no `origin`). But the CLI also runs
/// turns nobody typed a prompt for — a background task that outlived the
/// previous session, a scheduled wake-up — and those emit their own `result`,
/// tagged with `origin: { kind: … }`. On a resume these land BEFORE the user's
/// real turn even starts, so treating them as "turn over" closes the sidecar's
/// stdin too early: the SDK then ends the CLI's input stream and every
/// subsequent permission request dies instantly with "AbortError: Stream
/// closed", leaving the turn running but unable to ask for approval.
///
/// Only origin-less results end the user's turn; the rest are pass-through.
fn result_ends_user_turn(value: &Value) -> bool {
    match value.get("origin") {
        None | Some(Value::Null) => true,
        Some(_) => false,
    }
}

/// How many of a `background_tasks_changed` set's tasks should keep the session
/// alive past a `result`. `ambient` tasks are passive watchers the CLI arms on
/// its own (e.g. the live-updates `monitor_ws` auto-armed when an Artifact is
/// published): they never finish, so counting them would keep stdin open forever
/// and leave the run stuck "running" after its turn is done.
fn count_blocking_bg_tasks(tasks: &[Value]) -> usize {
    tasks
        .iter()
        .filter(|t| t.get("ambient").and_then(|a| a.as_bool()) != Some(true))
        .count()
}

/// Should this `result` cause the drain to close the sidecar's stdin (ending the
/// turn and letting the process exit)?
///
/// A live background task always keeps stdin open: the CLI will wake the session
/// in-process when it finishes, and closing stdin would kill that wake-up turn's
/// permission channel. With no tasks left, stdin closes when EITHER:
///   • this `result` ends the user's own turn (origin-less); or
///   • the user's turn already ended earlier in this sidecar (`user_turn_ended`)
///     and this is the origin-tagged `task-notification` result that fires once
///     the last background task the turn spawned drains — the true end of work.
/// The `user_turn_ended` guard is what stops a spurious leftover task-notification
/// result (arriving BEFORE the user's turn on resume) from closing stdin early.
fn result_should_close_stdin(value: &Value, live_bg_tasks: usize, user_turn_ended: bool) -> bool {
    if live_bg_tasks != 0 {
        return false;
    }
    result_ends_user_turn(value) || user_turn_ended
}

/// Is a `background_tasks_changed` draining to an empty set eligible to (eventually)
/// close stdin? Same shape as `result_should_close_stdin` minus the `result` check,
/// for the case where the count reaches 0 via a `background_tasks_changed` event.
///
/// NOTE: a `true` here no longer closes stdin immediately — the caller ARMS a
/// [`DRAIN_CLOSE_GRACE`] deadline instead, because the drain event usually lands
/// just before the CLI's in-process wake-up turn and closing now would kill that
/// turn's permission channel ("AbortError: Stream closed"). The deadline is
/// disarmed by [`is_wake_activity`] if a wake turn starts, and only fires (closes)
/// if the session stays idle. The `user_turn_ended` guard still stops a spurious
/// leftover task draining on resume (before the real turn runs) from arming at all.
///
/// `turn_active` (a turn has streamed content since the last `result`) also
/// blocks it: `user_turn_ended` stays true for the sidecar's whole life, so a
/// task draining in the MIDDLE of a later follow-up turn — e.g. a backgrounded
/// apply finishing while a foreground poll loop is still running — would
/// otherwise close stdin mid-turn. The next tool needing approval then hangs
/// with no prompt ever shown. That turn's own `result` closes instead.
fn drain_should_close_stdin(
    live_bg_tasks: usize,
    user_turn_ended: bool,
    turn_active: bool,
) -> bool {
    live_bg_tasks == 0 && user_turn_ended && !turn_active
}

async fn capture_session_id(
    session_id_arc: &Arc<TokioMutex<Option<String>>>,
    db_pool: &sqlx::SqlitePool,
    run_id: &str,
    value: &Value,
) {
    if value.get("type").and_then(|v| v.as_str()) != Some("system") {
        return;
    }
    if value.get("subtype").and_then(|v| v.as_str()) != Some("init") {
        return;
    }
    let Some(sid) = value.get("session_id").and_then(|v| v.as_str()) else {
        return;
    };
    let sid = sid.to_string();
    {
        let mut g = session_id_arc.lock().await;
        if g.as_deref() == Some(sid.as_str()) {
            return;
        }
        *g = Some(sid.clone());
    }
    let _ = sqlx::query("UPDATE runs SET session_id = ? WHERE id = ?")
        .bind(&sid)
        .bind(run_id)
        .execute(db_pool)
        .await;
}

/// Persist the latest structured `/usage` snapshot (claude.ai plan rate-limit
/// utilization + real per-account reset windows) into the `settings` KV under
/// `plan_usage`, as a normalized JSON blob stamped with the capture time. We
/// store only the fields the UI needs so we're insulated from churn in the
/// experimental SDK response shape.
pub(crate) async fn persist_plan_usage(
    db_pool: &sqlx::SqlitePool,
    key: &str,
    usage: &Value,
) -> bool {
    if !usage
        .get("rate_limits_available")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return false;
    }
    let limits = usage.get("rate_limits");
    if !limits.and_then(|v| v.as_object()).is_some() {
        return false;
    }

    // Extract one window ({ utilization, resets_at }) from the rate_limits map.
    let window = |limits: Option<&Value>, key: &str| -> Value {
        let w = limits.and_then(|l| l.get(key));
        serde_json::json!({
            "utilization": w.and_then(|x| x.get("utilization")).and_then(|x| x.as_f64()),
            "resets_at": w.and_then(|x| x.get("resets_at")).and_then(|x| x.as_str()),
            "status": null,
            "status_at": null,
        })
    };
    let mut snapshot = serde_json::json!({
        "captured_at": chrono::Utc::now().to_rfc3339(),
        "subscription_type": usage.get("subscription_type").and_then(|v| v.as_str()),
        "rate_limits_available": usage
            .get("rate_limits_available")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        "windows": {
            "five_hour": window(limits, "five_hour"),
            "seven_day": window(limits, "seven_day"),
            "seven_day_opus": window(limits, "seven_day_opus"),
            "seven_day_sonnet": window(limits, "seven_day_sonnet"),
        },
    });
    // Keep the live status captured from rate_limit_events (which have no %).
    let prior = load_plan_usage_snapshot(db_pool, key).await;
    merge_prior_window_status(&mut snapshot, &prior);

    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(key)
        .bind(snapshot.to_string())
        .execute(db_pool)
        .await
        .is_ok()
}

/// Persist `rate_limits` carried on Claude's `system.init`. This is the first
/// and often most reliable signal available to an idle usage probe, before the
/// experimental control `/usage` request has a chance to return.
pub(crate) async fn persist_plan_init_rate_limits(
    db_pool: &sqlx::SqlitePool,
    key: &str,
    event: &Value,
) -> bool {
    if event.get("type").and_then(|v| v.as_str()) != Some("system")
        || event.get("subtype").and_then(|v| v.as_str()) != Some("init")
    {
        return false;
    }
    let Some(limits) = event.get("rate_limits") else {
        return false;
    };
    if !limits.is_object() {
        return false;
    }

    let window = |key: &str| -> Value {
        let w = limits.get(key);
        serde_json::json!({
            "utilization": w.and_then(|x| x.get("utilization")).and_then(|x| x.as_f64()),
            "resets_at": w.and_then(|x| x.get("resets_at")).and_then(|x| x.as_str()),
            "status": null,
            "status_at": null,
        })
    };
    let mut snapshot = serde_json::json!({
        "captured_at": chrono::Utc::now().to_rfc3339(),
        "subscription_type": event.get("subscription_type").and_then(|v| v.as_str()),
        "rate_limits_available": true,
        "windows": {
            "five_hour": window("five_hour"),
            "seven_day": window("seven_day"),
            "seven_day_opus": window("seven_day_opus"),
            "seven_day_sonnet": window("seven_day_sonnet"),
        },
    });
    let prior = load_plan_usage_snapshot(db_pool, key).await;
    merge_prior_window_status(&mut snapshot, &prior);

    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(key)
        .bind(snapshot.to_string())
        .execute(db_pool)
        .await
        .is_ok()
}

/// Merge a live Claude `rate_limit_event` into the same `plan_usage` snapshot
/// used by the global budget badge. These events can arrive before the
/// experimental `/usage` helper returns, so they keep the warning at the newest
/// known utilization while a turn is streaming.
pub(crate) async fn persist_plan_rate_limit_event(
    db_pool: &sqlx::SqlitePool,
    key: &str,
    event: &Value,
) -> bool {
    let Some(info) = event.get("rate_limit_info").and_then(|v| v.as_object()) else {
        return false;
    };
    let Some(window_key) = info
        .get("rateLimitType")
        .or_else(|| info.get("rate_limit_type"))
        .and_then(|v| v.as_str())
        .and_then(plan_window_key)
    else {
        return false;
    };
    // These events carry live status + reset time but NO utilization %. Update
    // the reset/status without touching the % (only `/usage` knows the real %),
    // and DON'T bump `captured_at` — that stamps the freshness of the %.
    let resets_at = info
        .get("resetsAt")
        .or_else(|| info.get("resets_at"))
        .and_then(plan_reset_to_string);
    let status = info
        .get("status")
        .or_else(|| info.get("overageStatus"))
        .and_then(|v| v.as_str())
        .map(plan_status_severity);
    let now = chrono::Utc::now().to_rfc3339();

    let mut snapshot = load_plan_usage_snapshot(db_pool, key)
        .await
        .unwrap_or_else(empty_plan_usage_snapshot);

    snapshot["rate_limits_available"] = serde_json::json!(true);
    if snapshot.get("windows").and_then(|v| v.as_object()).is_none() {
        snapshot["windows"] = empty_plan_usage_snapshot()["windows"].clone();
    }
    if let Some(windows) = snapshot.get_mut("windows").and_then(|v| v.as_object_mut()) {
        let entry = windows.entry(window_key.to_string()).or_insert_with(
            || serde_json::json!({ "utilization": null, "resets_at": null, "status": null, "status_at": null }),
        );
        if let Some(obj) = entry.as_object_mut() {
            if resets_at.is_some() {
                obj.insert("resets_at".to_string(), serde_json::json!(resets_at));
            }
            if let Some(status) = status {
                obj.insert("status".to_string(), serde_json::json!(status));
                obj.insert("status_at".to_string(), serde_json::json!(now));
            }
        }
    }

    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(key)
        .bind(snapshot.to_string())
        .execute(db_pool)
        .await
        .is_ok()
}

fn empty_plan_usage_snapshot() -> Value {
    serde_json::json!({
        "captured_at": chrono::Utc::now().to_rfc3339(),
        "subscription_type": null,
        "rate_limits_available": false,
        "windows": {
            "five_hour": { "utilization": null, "resets_at": null, "status": null, "status_at": null },
            "seven_day": { "utilization": null, "resets_at": null, "status": null, "status_at": null },
            "seven_day_opus": { "utilization": null, "resets_at": null, "status": null, "status_at": null },
            "seven_day_sonnet": { "utilization": null, "resets_at": null, "status": null, "status_at": null },
        },
    })
}

/// Read the current plan-usage snapshot for `key` from settings, if any.
async fn load_plan_usage_snapshot(db_pool: &sqlx::SqlitePool, key: &str) -> Option<Value> {
    let stored: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(db_pool)
            .await
            .ok()
            .flatten();
    stored
        .as_deref()
        .and_then(|json| serde_json::from_str::<Value>(json).ok())
}

/// Copy the live `status`/`status_at` per window from a prior snapshot onto a
/// freshly-built one. The `/usage` control response carries accurate
/// `utilization` but no status, while `rate_limit_event`s carry live status but
/// no `utilization` — so each source must preserve the other's fields.
fn merge_prior_window_status(snapshot: &mut Value, prior: &Option<Value>) {
    let Some(prior_windows) = prior
        .as_ref()
        .and_then(|s| s.get("windows"))
        .and_then(|w| w.as_object())
    else {
        return;
    };
    if let Some(windows) = snapshot.get_mut("windows").and_then(|v| v.as_object_mut()) {
        for (key, win) in windows.iter_mut() {
            let (Some(obj), Some(prior_win)) = (
                win.as_object_mut(),
                prior_windows.get(key).and_then(|v| v.as_object()),
            ) else {
                continue;
            };
            if let Some(status) = prior_win.get("status") {
                obj.insert("status".to_string(), status.clone());
            }
            if let Some(status_at) = prior_win.get("status_at") {
                obj.insert("status_at".to_string(), status_at.clone());
            }
        }
    }
}

/// Map a raw `rate_limit_event` status string onto our tri-state severity.
fn plan_status_severity(raw: &str) -> &'static str {
    let s = raw.to_ascii_lowercase();
    if s.contains("reject") || s.contains("block") || s.contains("exceed") || s.contains("over_limit")
    {
        "blocked"
    } else if s.contains("warn") || s.contains("approach") || s.contains("near") {
        "warning"
    } else {
        "allowed"
    }
}

fn plan_window_key(raw: &str) -> Option<&'static str> {
    match raw {
        "five_hour" => Some("five_hour"),
        "seven_day" => Some("seven_day"),
        "seven_day_opus" => Some("seven_day_opus"),
        "seven_day_sonnet" => Some("seven_day_sonnet"),
        _ => None,
    }
}

fn plan_reset_to_string(value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        return Some(s.to_string());
    }
    let raw = value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| value.as_f64().map(|n| n as i64))?;
    let ms = if raw > 1_000_000_000_000 {
        raw
    } else {
        raw * 1000
    };
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms).map(|dt| dt.to_rfc3339())
}

/// Live-capture usage at turn end, stamped with the current time. Claude
/// results carry `modelUsage` — complete (subagents included) and per model —
/// so the turn is recorded from it as one row per model; results without it
/// (Codex) or runs without a baseline take the single-row legacy path.
#[allow(clippy::too_many_arguments)]
async fn capture_usage(
    db_pool: &sqlx::SqlitePool,
    run_id: &str,
    project_id: &str,
    project_name: &str,
    engine: &str,
    model: Option<&str>,
    cli_version: Option<&str>,
    results_in_process: usize,
    value: &Value,
) -> bool {
    use crate::runs::model_usage as mu;
    let created_at = chrono::Utc::now().to_rfc3339();
    let Some(cur) = mu::parse_model_usage(value) else {
        return insert_usage_from_result(
            db_pool, run_id, project_id, project_name, engine, model, value, &created_at,
        )
        .await;
    };
    let per_model = mu::live_turn_usage(db_pool, run_id, &cur, cli_version, results_in_process).await;
    let mut recorded = false;
    if per_model.is_none() {
        recorded = insert_usage_from_result(
            db_pool, run_id, project_id, project_name, engine, model, value, &created_at,
        )
        .await;
    }
    let meta = mu::RowMeta {
        run_id,
        project_id,
        project_name,
        engine,
        created_at: &created_at,
        deleted_run: false,
    };
    let baseline = mu::Baseline { usage: cur, carries_over: mu::carries_over(cli_version) };
    match mu::commit_live_turn(db_pool, &meta, per_model.as_ref(), value, &baseline).await {
        Ok(n) => recorded || n > 0,
        Err(e) => {
            eprintln!("[usage] recording turn of run {run_id} failed: {e}");
            recorded
        }
    }
}

/// Persist one usage row from a `result` stream event. Prefers the SDK-reported
/// `total_cost_usd` (Claude) — a session running total, so the row stores its
/// difference from the run's previous total (see `usage_cost`); otherwise
/// estimates the cost from token counts (Codex) and flags it. Empty results (no tokens, no cost) are skipped and
/// return `false`. Shared by live capture and the log backfill command.
pub(crate) async fn insert_usage_from_result(
    db_pool: &sqlx::SqlitePool,
    run_id: &str,
    project_id: &str,
    project_name: &str,
    engine: &str,
    model: Option<&str>,
    value: &Value,
    created_at: &str,
) -> bool {
    if value.get("type").and_then(|v| v.as_str()) != Some("result") {
        return false;
    }

    let usage = value.get("usage");
    let tok = |k: &str| -> i64 {
        usage
            .and_then(|u| u.get(k))
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
    };
    let input = tok("input_tokens");
    let output = tok("output_tokens");
    let cache_creation = tok("cache_creation_input_tokens");
    let cache_read = tok("cache_read_input_tokens");
    let total = input + output + cache_creation + cache_read;

    // Effective model: explicit field on the event (codex sets it) else the
    // model captured from `system.init`.
    let eff_model = value
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| model.map(str::to_string));

    let turn_estimate = crate::runs::pricing::estimate_cost(
        eff_model.as_deref().unwrap_or(""),
        input,
        output,
        cache_creation,
        cache_read,
    );
    let reported = value.get("total_cost_usd").and_then(|v| v.as_f64());
    let (cost, estimated) = match reported {
        Some(total) => {
            let prev = crate::runs::usage_cost::previous_total(db_pool, run_id).await;
            let (c, est) = crate::runs::usage_cost::turn_cost(prev, total, turn_estimate);
            (c, est as i64)
        }
        None => (turn_estimate, 1_i64),
    };

    if total == 0 && cost == 0.0 {
        return false;
    }

    let num_turns = value.get("num_turns").and_then(|v| v.as_i64());
    let duration_ms = value.get("duration_ms").and_then(|v| v.as_i64());
    let id = uuid::Uuid::new_v4().to_string();

    let res = sqlx::query(
        "INSERT INTO run_usage (
            id, run_id, project_id, project_name, engine, model,
            input_tokens, output_tokens, cache_creation_tokens, cache_read_tokens,
            total_tokens, cost_usd, cost_cumulative_usd, cost_estimated, num_turns, duration_ms,
            created_at, deleted_run
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0)",
    )
    .bind(id)
    .bind(run_id)
    .bind(project_id)
    .bind(project_name)
    .bind(engine)
    .bind(eff_model)
    .bind(input)
    .bind(output)
    .bind(cache_creation)
    .bind(cache_read)
    .bind(total)
    .bind(cost)
    .bind(reported)
    .bind(estimated)
    .bind(num_turns)
    .bind(duration_ms)
    .bind(created_at.to_string())
    .execute(db_pool)
    .await;

    res.is_ok()
}

#[cfg(test)]
mod turn_end_input_tests {
    use super::{end_turn_input, prompts_settled};
    use crate::commands::runs::{prompt_input, RUN_ALREADY_ACTIVE, TURN_ENDED};
    use crate::runs::stdin_writer::SidecarInput;
    use crate::runs::RunHandles;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    fn handles(stdin: Option<SidecarInput>) -> RunHandles {
        RunHandles {
            generation: crate::runs::next_generation(),
            pgid: None,
            child: tokio::process::Command::new("true").kill_on_drop(true).spawn().unwrap(),
            stdin,
            session_id: Arc::new(Mutex::new(None)),
            log_buf: Arc::new(Mutex::new(String::new())),
            broker_run: None,
            ssh_access: None,
            proc: None,
            ctl: None,
        }
    }

    fn input() -> SidecarInput {
        SidecarInput::spawn(tokio::io::sink(), Box::new(|_| {}))
    }

    const WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    async fn never_resume() -> Result<(), String> {
        panic!("not resumed")
    }

    #[test]
    fn a_turn_settles_with_at_most_its_own_prompt() {
        assert!(prompts_settled(0, 0), "a turn started without one (a wake)");
        assert!(prompts_settled(1, 0));
        assert!(!prompts_settled(2, 0), "a follow-up queued behind it");
        assert!(prompts_settled(4, 3), "a warm turn after three");
        assert!(!prompts_settled(5, 3));
    }

    /// A follow-up sent in the last moments of a turn: the sidecar queues it as
    /// a turn of its own after this `result`. Parking the process warm then
    /// would swallow that turn — its input is closed instead, so the process
    /// runs it (drained to EOF like any turn) and the message isn't lost.
    #[tokio::test]
    async fn a_prompt_queued_behind_the_ending_turn_keeps_the_process_draining() {
        let registry = crate::runs::new_registry();
        let stdin = input();
        stdin.note_prompt(); // the turn's own prompt
        registry.lock().await.insert("r".into(), handles(Some(stdin)));
        // The follow-up lands before the drain reaches the turn's `result`.
        let (_, to) = prompt_input(&registry, "r", WAIT, never_resume).await.unwrap();
        to.enqueue("{}\n".into()).unwrap();
        let mut reg = registry.lock().await;
        let h = reg.get_mut("r").unwrap();
        assert!(end_turn_input(h, true, 0).is_none(), "not kept warm");
        assert!(h.stdin.is_none(), "its input is closed: the process finishes what it holds");
    }

    /// The same follow-up a moment later — once the drain decided to keep the
    /// process warm: it never reaches the process being parked; once that
    /// turn is over the run is resumed for it and it goes to the new turn.
    #[tokio::test]
    async fn a_prompt_after_the_turn_was_parked_goes_to_a_resumed_turn() {
        let registry = crate::runs::new_registry();
        let stdin = input();
        stdin.note_prompt();
        registry.lock().await.insert("r".into(), handles(Some(stdin)));
        let held = {
            let mut reg = registry.lock().await;
            end_turn_input(reg.get_mut("r").unwrap(), true, 0)
        };
        let held = held.expect("kept warm: nothing else was sent");
        // The turn finishes (unregistered) a little later.
        let reg2 = registry.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            reg2.lock().await.remove("r");
        });
        let resumed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let next = input();
        let (reg3, count, next2) = (registry.clone(), resumed.clone(), next.clone());
        let resume = move || {
            let (reg, count, next) = (reg3.clone(), count.clone(), next2.clone());
            async move {
                assert!(!reg.lock().await.contains_key("r"), "only once that turn is over");
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                reg.lock().await.insert("r".into(), handles(Some(next)));
                Ok(())
            }
        };
        prompt_input(&registry, "r", WAIT, resume).await.unwrap();
        assert_eq!(resumed.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(held.prompts(), 1, "nothing reached the parked process");
        assert_eq!(next.prompts(), 1, "the resumed turn got it");
    }

    #[tokio::test]
    async fn a_resume_that_lost_the_race_to_another_still_delivers() {
        let registry = crate::runs::new_registry();
        registry.lock().await.insert("r".into(), handles(None)); // ending
        let reg2 = registry.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            reg2.lock().await.remove("r");
        });
        let other = input();
        let (reg3, other2) = (registry.clone(), other.clone());
        let resume = move || {
            let (reg, other) = (reg3.clone(), other2.clone());
            async move {
                // Another resume (a conductor wake, the phone) got there first.
                reg.lock().await.insert("r".into(), handles(Some(other)));
                Err(format!("{RUN_ALREADY_ACTIVE} (another launch of it is under way)"))
            }
        };
        prompt_input(&registry, "r", WAIT, resume).await.unwrap();
        assert_eq!(other.prompts(), 1);
    }

    /// The drain unregisters a turn before it writes its end (status,
    /// `run:done`) under the handover gate: a resume in that window would read
    /// the run as still running. The send waits the gate out, then resumes.
    #[tokio::test]
    async fn a_turn_unregistered_but_still_running_in_the_db_is_waited_out() {
        let registry = crate::runs::new_registry();
        registry.lock().await.insert("r".into(), handles(None)); // ending
        let db_running = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (reg2, running2) = (registry.clone(), db_running.clone());
        let drain = tokio::spawn(async move {
            // As the drain, while the send waits: take_turn, then the status
            // write and `run:done`, under the gate.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let gate = crate::runs::handover_gate("r").await;
            reg2.lock().await.remove("r");
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            running2.store(false, std::sync::atomic::Ordering::SeqCst);
            drop(gate);
        });
        let next = input();
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (reg3, running3, next2, attempts2) = (registry.clone(), db_running.clone(), next.clone(), attempts.clone());
        let resume = move || {
            let (reg, running, next, attempts) = (reg3.clone(), running3.clone(), next2.clone(), attempts2.clone());
            async move {
                attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if running.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(RUN_ALREADY_ACTIVE.to_string()); // resume_run_with's status check
                }
                reg.lock().await.insert("r".into(), handles(Some(next)));
                Ok(())
            }
        };
        prompt_input(&registry, "r", WAIT, resume).await.unwrap();
        drain.await.unwrap();
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 1, "resumed once, after the turn's end was written");
        assert_eq!(next.prompts(), 1);
    }

    /// A resume refused because another launch claimed the run but hasn't
    /// registered it yet: the message goes to that launch once it has.
    #[tokio::test]
    async fn a_competing_launch_that_registers_late_still_gets_the_message() {
        let registry = crate::runs::new_registry();
        registry.lock().await.insert("r".into(), handles(None)); // ending
        let reg2 = registry.clone();
        let other = input();
        let other2 = other.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            reg2.lock().await.remove("r");
            // The other launch registers well after our resume was refused.
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            reg2.lock().await.insert("r".into(), handles(Some(other2)));
        });
        let resume = || async { Err(format!("{RUN_ALREADY_ACTIVE} (another launch of it is under way)")) };
        prompt_input(&registry, "r", WAIT, resume).await.unwrap();
        assert_eq!(other.prompts(), 1);
    }

    #[tokio::test]
    async fn a_turn_that_does_not_end_in_time_or_a_run_not_live_fails_loudly() {
        let registry = crate::runs::new_registry();
        assert_eq!(
            prompt_input(&registry, "r", WAIT, never_resume).await.err().unwrap(),
            "run not active",
            "not live at all: as before (the caller resumes it)",
        );
        registry.lock().await.insert("r".into(), handles(None));
        let err = prompt_input(&registry, "r", std::time::Duration::from_millis(250), never_resume)
            .await
            .err()
            .unwrap();
        assert!(err.starts_with(TURN_ENDED), "{err}");
        // A failed resume says so too.
        let registry = crate::runs::new_registry();
        registry.lock().await.insert("r".into(), handles(None));
        let reg2 = registry.clone();
        tokio::spawn(async move { reg2.lock().await.remove("r"); });
        let err = prompt_input(&registry, "r", WAIT, || async { Err("BUDGET_EXCEEDED: no".to_string()) })
            .await
            .err()
            .unwrap();
        assert!(err.starts_with(TURN_ENDED) && err.contains("BUDGET_EXCEEDED"), "{err}");
    }

    #[tokio::test]
    async fn a_process_that_cannot_be_kept_warm_closes_its_input() {
        let stdin = input();
        let mut h = handles(Some(stdin));
        assert!(end_turn_input(&mut h, false, 0).is_none());
        assert!(h.stdin.is_none());
        assert!(end_turn_input(&mut handles(None), true, 0).is_none());
    }
}

#[cfg(test)]
mod log_flusher_tests {
    use super::{
        answer_late_syncs, budget_notice, tagged_lines, calls_project_write_tool, ends_with_newline, events_payload,
        flush_log_off_thread, sync_point, with_seq, EventBatch, LogFlusher, ProjectWrites, TranscriptEmitter, LOG_SYNC_EVERY,
    };
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex as StdMutex};
    use tokio::sync::Mutex as TokioMutex;

    fn tmp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("devdy-log-flush-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    fn stamp(p: &std::path::Path) -> (u64, std::time::SystemTime) {
        let m = std::fs::metadata(p).unwrap();
        (m.len(), m.modified().unwrap())
    }

    #[test]
    fn fresh_log_replaces_then_only_appends_when_grown() {
        let p = tmp("r1.log");
        std::fs::write(&p, "stale from an earlier run\n").unwrap();
        let mut f = LogFlusher::new(p.clone(), false);
        f.flush("line 1\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "line 1\n");
        // Unchanged buffer: the file is not touched (mtime/size stay).
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options().append(true).open(&p).unwrap().set_modified(old).unwrap();
        let before = stamp(&p);
        f.flush("");
        f.flush("");
        assert_eq!(stamp(&p), before);
        // Grown: only the new bytes are appended (same inode, never shorter).
        #[cfg(unix)]
        let ino = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&p).unwrap());
        f.flush("line 2\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "line 1\nline 2\n");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&p).unwrap()), ino);
        assert!(!p.with_file_name(".r1.log.flush-tmp").exists());
    }

    /// Written bytes are fsynced at most every LOG_SYNC_EVERY while a run
    /// streams, and right away once a sync is requested (turn / run end) —
    /// even by a flush with nothing new to write.
    #[test]
    fn log_is_fsynced_periodically_and_on_request() {
        let p = tmp("sync.log");
        let mut f = LogFlusher::new(p.clone(), false);
        f.flush("a\n");
        assert!(!f.unsynced, "the first write (temp + rename) is fsynced");
        f.flush("b\n");
        assert!(f.unsynced, "appended, not due yet");
        assert!(!f.needs_sync());
        // Due by time: the next flush syncs even with nothing new.
        f.last_sync -= LOG_SYNC_EVERY;
        assert!(f.needs_sync());
        f.flush("");
        assert!(!f.unsynced && !f.needs_sync());
        // Requested (turn end): synced on the next flush, within the interval.
        f.flush("c\n");
        assert!(f.unsynced && !f.needs_sync());
        f.request_sync();
        assert!(f.needs_sync());
        f.flush("");
        assert!(!f.unsynced && !f.sync_due);
        // A request with nothing unsynced costs no fsync and stays pending
        // until there is something to sync.
        f.request_sync();
        assert!(!f.needs_sync());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a\nb\nc\n");
    }

    #[test]
    fn resumed_log_appends_after_the_existing_one() {
        let p = tmp("r2.log");
        std::fs::write(&p, "turn 1\n").unwrap();
        let mut f = LogFlusher::new(p.clone(), true);
        f.flush("");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "turn 1\n");
        f.flush("--- resumed ---\nturn 2\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "turn 1\n--- resumed ---\nturn 2\n");
        // A torn append is cut back to what was flushed, then redone.
        f.torn = true;
        std::fs::write(&p, "turn 1\n--- resumed ---\nturn 2\ngarbage").unwrap();
        f.flush("turn 3\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "turn 1\n--- resumed ---\nturn 2\nturn 3\n");
    }

    /// A failed write keeps its bytes: they are written on the next flush,
    /// ahead of whatever was drained after them.
    #[test]
    fn failed_append_keeps_pending_bytes_in_order() {
        let p = tmp("r6.log");
        std::fs::write(&p, "turn 1\n").unwrap();
        let mut f = LogFlusher::new(p.clone(), true);
        // Unwritable path: the append fails and the chunk stays pending.
        let real = std::mem::replace(&mut f.path, p.with_file_name("no-such-dir/x.log"));
        f.flush("a\n");
        assert!(f.torn);
        assert_eq!(f.pending, b"a\n");
        f.path = real;
        f.flush("b\n");
        assert!(f.pending.is_empty());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "turn 1\na\nb\n");
    }

    /// Review-3 L2: resuming onto a log that ends mid-line starts on a new
    /// line instead of gluing the first new line onto the fragment.
    #[test]
    fn resumed_log_cut_mid_line_starts_on_a_new_line() {
        let p = tmp("r3.log");
        std::fs::write(&p, "turn 1\n{\"type\":\"assi").unwrap();
        let mut f = LogFlusher::new(p.clone(), true);
        f.flush("--- resumed ---\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "turn 1\n{\"type\":\"assi\n--- resumed ---\n");
        // The cut-back of a torn append keeps that newline.
        f.torn = true;
        f.flush("turn 2\n");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "turn 1\n{\"type\":\"assi\n--- resumed ---\nturn 2\n");
        // A complete log or an empty / missing one gets nothing added.
        let q = tmp("r4.log");
        std::fs::write(&q, "turn 1\n").unwrap();
        LogFlusher::new(q.clone(), true);
        assert_eq!(std::fs::read_to_string(&q).unwrap(), "turn 1\n");
        let e = tmp("r5.log");
        std::fs::write(&e, "").unwrap();
        LogFlusher::new(e.clone(), true);
        assert_eq!(std::fs::read_to_string(&e).unwrap(), "");
        assert!(!ends_with_newline(&tmp("missing.log")));
    }

    /// What the webview got: each emit's stamp and the lines it carries
    /// (stream events verbatim, output lines by text).
    #[derive(Default)]
    struct Recorder(StdMutex<Vec<(u64, Vec<String>)>>);

    impl TranscriptEmitter for Recorder {
        fn emit_events(&self, _run_id: &str, payload: String) {
            let v: Value = serde_json::from_str(&payload).unwrap();
            let events = v["events"].as_array().unwrap().iter().map(|e| e.to_string()).collect();
            self.0.lock().unwrap().push((v["seq"].as_u64().unwrap(), events));
        }
        fn emit_output(&self, _run_id: &str, payload: Value) {
            let line = payload["line"].as_str().unwrap().to_string();
            self.0.lock().unwrap().push((payload["seq"].as_u64().unwrap(), vec![line]));
        }
    }

    #[test]
    fn transcript_emits_carry_their_seq() {
        let lines = vec![r#"{"type":"assistant","n":1.50}"#.to_string(), r#"{"type":"result"}"#.to_string()];
        let payload = events_payload(42, &lines);
        assert_eq!(payload, r#"{"seq":42,"events":[{"type":"assistant","n":1.50},{"type":"result"}]}"#);
        let v: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(v, json!({ "seq": 42, "events": [{ "type": "assistant", "n": 1.5 }, { "type": "result" }] }));

        let out = with_seq(json!({ "run_id": "r", "line": "x", "is_stderr": false, "level": "info" }), 43);
        assert_eq!(out, json!({ "run_id": "r", "line": "x", "is_stderr": false, "level": "info", "seq": 43 }));

        // A flush stamps each emit in order, stream events and output lines alike.
        let rec = Recorder::default();
        let mut batch = EventBatch::new();
        batch.push(r#"{"type":"a"}"#.to_string());
        batch.push(r#"{"type":"b"}"#.to_string());
        batch.push_output(json!({ "run_id": "r", "line": "log", "is_stderr": false }));
        batch.push(r#"{"type":"c"}"#.to_string());
        batch.push_stderr("err".to_string());
        batch.flush(&rec, "r");
        let got = rec.0.lock().unwrap().clone();
        assert_eq!(got.len(), 4);
        assert_eq!(got[0].1, vec![r#"{"type":"a"}"#, r#"{"type":"b"}"#]);
        assert_eq!(got[3].1, vec!["err"]);
        assert!(got.windows(2).all(|w| w[0].0 < w[1].0), "stamps increase: {got:?}");
    }

    /// After a sync, every line the webview got stamped `seq` or lower is in
    /// the log before `end`, and every one stamped higher is not.
    #[tokio::test]
    async fn a_sync_puts_everything_emitted_so_far_on_disk_before_end() {
        let p = tmp("sync.log");
        std::fs::write(&p, "{\"type\":\"user\",\"turn\":1}\n").unwrap();
        let mut slot = Some(LogFlusher::new(p.clone(), true));
        let log_buf = Arc::new(TokioMutex::new(String::new()));
        let rec = Recorder::default();
        let mut batch = EventBatch::new();
        // As the drain does: logged first, then queued. Partial deltas are
        // queued only.
        async fn line(buf: &Arc<TokioMutex<String>>, batch: &mut EventBatch, raw: &str, logged: bool) {
            if logged {
                buf.lock().await.push_str(&format!("{raw}\n"));
            }
            batch.push(raw.to_string());
        }
        line(&log_buf, &mut batch, r#"{"type":"system","subtype":"init"}"#, true).await;
        line(&log_buf, &mut batch, r#"{"type":"stream_event","d":1}"#, false).await;
        batch.flush(&rec, "r");
        flush_log_off_thread(&mut slot, &log_buf).await;
        line(&log_buf, &mut batch, r#"{"type":"assistant","n":1}"#, true).await;
        log_buf.lock().await.push_str("[log:info] note\n");
        batch.push_output(json!({ "run_id": "r", "line": "note", "is_stderr": false, "level": "info" }));
        batch.flush(&rec, "r");
        // Still queued (not emitted) and still only in the pending tail.
        line(&log_buf, &mut batch, r#"{"type":"assistant","n":2}"#, true).await;
        log_buf.lock().await.push_str("[stderr] boom\n");
        batch.push_stderr("boom".to_string());

        let point = sync_point(&mut batch, &rec, "r", &mut slot, &log_buf).await.unwrap();
        assert_eq!(point.path, p);
        line(&log_buf, &mut batch, r#"{"type":"result"}"#, true).await;
        batch.flush(&rec, "r");
        flush_log_off_thread(&mut slot, &log_buf).await;

        let disk = std::fs::read_to_string(&p).unwrap();
        assert_eq!(point.end, disk.find(r#"{"type":"result"}"#).unwrap() as u64);
        let (before, after) = disk.split_at(point.end as usize);
        // Stream events by value (the recorder re-serialized them), output lines
        // by text after their `[…]` tag.
        let same = |x: &str, l: &str| match (serde_json::from_str::<Value>(x), serde_json::from_str::<Value>(l)) {
            (Ok(a), Ok(b)) => a == b,
            _ => x.ends_with(&format!("] {l}")),
        };
        let in_log = |l: &str, part: &str| part.lines().any(|x| same(x, l));
        let got = rec.0.lock().unwrap().clone();
        assert_eq!(got.len(), 6);
        for (seq, lines) in &got {
            for l in lines {
                if l.contains("stream_event") {
                    assert!(!in_log(l, &disk), "deltas are never logged");
                } else if *seq <= point.seq {
                    assert!(in_log(l, before), "{l} (seq {seq}) is before end");
                } else {
                    assert!(!in_log(l, before) && in_log(l, after), "{l} (seq {seq}) is after end");
                }
            }
        }
        assert!(got.iter().filter(|(seq, _)| *seq > point.seq).count() == 1);
    }

    /// A sync reports no point while part of the log isn't on disk.
    #[tokio::test]
    async fn a_sync_fails_while_the_log_cannot_be_written() {
        let p = tmp("torn.log");
        std::fs::write(&p, "a\n").unwrap();
        let mut f = LogFlusher::new(p.clone(), true);
        f.path = p.with_file_name("no-such-dir/x.log");
        let mut slot = Some(f);
        let log_buf = Arc::new(TokioMutex::new("b\n".to_string()));
        let mut batch = EventBatch::new();
        assert!(sync_point(&mut batch, &Recorder::default(), "r", &mut slot, &log_buf).await.is_err());
        slot.as_mut().unwrap().path = p.clone();
        let point = sync_point(&mut batch, &Recorder::default(), "r", &mut slot, &log_buf).await.unwrap();
        assert_eq!(point.end, 4);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a\nb\n");
    }

    #[test]
    fn multi_line_text_is_one_tagged_record_per_line() {
        assert_eq!(tagged_lines("[stderr]", "a\r\nb\n"), "[stderr] a\n[stderr] b\n");
        assert_eq!(tagged_lines("[stderr]", ""), "[stderr] \n");
        assert_eq!(tagged_lines("[log:warn]", "one"), "[log:warn] one\n");
    }

    #[test]
    fn budget_notice_matches_the_desktop_text() {
        assert_eq!(
            budget_notice("plan", 100),
            "⚠ Budget reached: 100% of the subscription plan limit. New turns are blocked (override per turn to continue)."
        );
        assert!(budget_notice("tokens", 104).contains("104% of the token budget limit"));
    }

    /// Syncs that arrive while a turn ends (after the drain loop, before the
    /// turn is unregistered) are answered once it is, with the log's whole
    /// tail on disk — including what reached it after the final flush.
    #[tokio::test]
    async fn syncs_left_at_a_turns_end_are_answered_with_everything_on_disk() {
        let p = tmp("late.log");
        std::fs::write(&p, "a\n").unwrap();
        let mut slot = Some(LogFlusher::new(p.clone(), true));
        let log_buf = Arc::new(TokioMutex::new("b\n".to_string()));
        flush_log_off_thread(&mut slot, &log_buf).await; // the drain's final flush
        log_buf.lock().await.push_str("c\n"); // a follow-up appended after it
        let (tx, mut rx) = crate::runs::control_channel();
        let (r1, a1) = tokio::sync::oneshot::channel();
        let (r2, a2) = tokio::sync::oneshot::channel();
        tx.send(crate::runs::RunCtl::Sync(r1)).unwrap();
        tx.send(crate::runs::RunCtl::Sync(r2)).unwrap();
        let mut batch = EventBatch::new();
        answer_late_syncs(&mut rx, &mut batch, &Recorder::default(), "r", &mut slot, &log_buf).await;
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a\nb\nc\n");
        for a in [a1, a2] {
            let point = a.await.unwrap().unwrap();
            assert_eq!((point.end, point.path.clone()), (6, p.clone()));
        }
        // None left over: nothing blocks, a dropped request is just skipped.
        drop(tx);
        answer_late_syncs(&mut rx, &mut batch, &Recorder::default(), "r", &mut slot, &log_buf).await;
    }

    #[test]
    fn project_writes_are_announced_on_their_result_or_at_the_turns_end() {
        let call = json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": "t", "name": "mcp__devdy__projects_create", "input": {} },
        ]}});
        let other = json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "x" }] }});
        let result = json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "tool_use_id": "t" }] }});
        let mut w = ProjectWrites::default();
        assert!(!w.see(&result, "user"), "nothing called yet");
        assert!(!w.see(&call, "assistant"));
        assert!(!w.see(&other, "assistant"));
        assert!(w.see(&result, "user"), "the tool's result is in");
        assert!(!w.see(&result, "user"), "once");
        assert!(!w.take_pending());
        // The turn stops (cancelled, crashed) before the result comes back.
        assert!(!w.see(&call, "assistant"));
        assert!(w.take_pending());
        assert!(!w.take_pending());
    }

    #[test]
    fn project_write_tools_are_recognised() {
        let call = |name: &str| {
            json!({ "type": "assistant", "message": { "content": [
                { "type": "text", "text": "x" }, { "type": "tool_use", "id": "t", "name": name, "input": {} },
            ]}})
        };
        assert!(calls_project_write_tool(&call("mcp__devdy__projects_create")));
        assert!(calls_project_write_tool(&call("mcp__devdy__repos_add")));
        assert!(calls_project_write_tool(&call("mcp__devdy__repos_remove")));
        assert!(!calls_project_write_tool(&call("mcp__devdy__projects_list")));
        assert!(!calls_project_write_tool(&json!({ "type": "user", "message": { "content": [] } })));
    }
}

#[cfg(test)]
mod plan_usage_tests {
    use super::*;

    #[test]
    fn status_severity_mapping() {
        assert_eq!(plan_status_severity("allowed"), "allowed");
        assert_eq!(plan_status_severity("allowed_warning"), "warning");
        assert_eq!(plan_status_severity("approaching_limit"), "warning");
        assert_eq!(plan_status_severity("rejected"), "blocked");
        assert_eq!(plan_status_severity("blocked"), "blocked");
        assert_eq!(plan_status_severity("something_else"), "allowed");
    }

    #[test]
    fn merge_preserves_prior_live_status() {
        // Fresh /usage snapshot has the % but no status yet.
        let mut fresh = serde_json::json!({
            "windows": {
                "five_hour": { "utilization": 12.0, "resets_at": "R", "status": null, "status_at": null },
            }
        });
        // Prior snapshot carries live status from a rate_limit_event.
        let prior = Some(serde_json::json!({
            "windows": {
                "five_hour": { "utilization": null, "resets_at": "R", "status": "warning", "status_at": "T" },
            }
        }));
        merge_prior_window_status(&mut fresh, &prior);
        let w = &fresh["windows"]["five_hour"];
        assert_eq!(w["utilization"].as_f64(), Some(12.0)); // % kept
        assert_eq!(w["status"].as_str(), Some("warning")); // live status merged in
        assert_eq!(w["status_at"].as_str(), Some("T"));
    }

    #[test]
    fn merge_is_noop_without_prior() {
        let mut fresh = serde_json::json!({
            "windows": { "five_hour": { "utilization": 5.0, "status": null } }
        });
        merge_prior_window_status(&mut fresh, &None);
        assert_eq!(fresh["windows"]["five_hour"]["utilization"].as_f64(), Some(5.0));
    }
}

#[cfg(test)]
mod turn_end_tests {
    use super::*;

    #[test]
    fn plain_result_ends_the_user_turn() {
        let v = serde_json::json!({
            "type": "result", "subtype": "success", "num_turns": 61, "origin": null,
        });
        assert!(result_ends_user_turn(&v));
        // Older CLIs omit the field entirely.
        let v = serde_json::json!({ "type": "result", "subtype": "success", "num_turns": 61 });
        assert!(result_ends_user_turn(&v));
    }

    #[test]
    fn background_origin_result_does_not_end_the_user_turn() {
        // Shape seen on resume when a background shell outlived the last session.
        let v = serde_json::json!({
            "type": "result",
            "subtype": "success",
            "num_turns": 0,
            "duration_ms": 9,
            "origin": { "kind": "task-notification" },
        });
        assert!(!result_ends_user_turn(&v));
        // Any other system-initiated origin is treated the same way.
        let v = serde_json::json!({
            "type": "result", "subtype": "success", "origin": { "kind": "wakeup" },
        });
        assert!(!result_ends_user_turn(&v));
    }

    // The four `result` events from the run that surfaced this bug, keyed by
    // (origin, live background tasks at that point) → whether stdin should close.
    #[test]
    fn close_gate_matches_the_real_run() {
        // Turn 2 (resume): spurious task-notification result BEFORE the user's
        // turn runs, no live tasks → must NOT close (user turn hasn't ended yet).
        let bg = serde_json::json!({
            "type": "result", "subtype": "success", "num_turns": 0,
            "origin": { "kind": "task-notification" },
        });
        assert!(!result_should_close_stdin(&bg, 0, false));

        // Turn 3: real result but a docker build + 2 monitors still running →
        // the CLI will wake this session in-process, so keep stdin open.
        let with_tasks = serde_json::json!({
            "type": "result", "subtype": "success", "num_turns": 14, "origin": null,
        });
        assert!(!result_should_close_stdin(&with_tasks, 3, false));

        // Turn 4: real result, all background tasks drained → close for real.
        let done = serde_json::json!({
            "type": "result", "subtype": "success", "num_turns": 1, "origin": null,
        });
        assert!(result_should_close_stdin(&done, 0, false));
    }

    // Regression for run e075dd38: a user turn spawns background subagents, its
    // own foreground `result` lands while they're still running (kept open), then
    // the FINAL `result` that drains the last task is tagged
    // `origin: task-notification`. Once the user turn has ended and no tasks
    // remain, that task-notification result must close stdin — otherwise the
    // process never exits and the run is stuck "running".
    #[test]
    fn task_notification_end_after_user_turn_closes() {
        // Foreground result while 2 subagents still run → keep open, but it marks
        // the user turn as ended.
        let fg = serde_json::json!({
            "type": "result", "subtype": "success", "num_turns": 15, "origin": null,
        });
        assert!(result_ends_user_turn(&fg));
        assert!(!result_should_close_stdin(&fg, 2, false));

        // Final wake-up result once the last task drained → close for real.
        let wake = serde_json::json!({
            "type": "result", "subtype": "success", "num_turns": 1,
            "origin": { "kind": "task-notification" },
        });
        assert!(!result_ends_user_turn(&wake));
        assert!(result_should_close_stdin(&wake, 0, /* user_turn_ended */ true));
    }

    // Regression: publishing an Artifact auto-arms an `ambient` monitor_ws that
    // never ends; counting it kept stdin open and the run stuck "running".
    #[test]
    fn ambient_bg_tasks_do_not_keep_session_alive() {
        let tasks = serde_json::json!([
            { "task_id": "a", "task_type": "monitor_ws", "ambient": true },
            { "task_id": "b", "task_type": "local_bash", "is_backgrounded": true },
            { "task_id": "c", "task_type": "monitor", "ambient": false },
        ]);
        assert_eq!(count_blocking_bg_tasks(tasks.as_array().unwrap()), 2);

        let only_ambient = serde_json::json!([
            { "task_id": "a", "task_type": "monitor_ws", "ambient": true },
        ]);
        let live = count_blocking_bg_tasks(only_ambient.as_array().unwrap());
        assert_eq!(live, 0);
        let fg = serde_json::json!({ "type": "result", "subtype": "success", "origin": null });
        assert!(result_should_close_stdin(&fg, live, false));
    }

    // Regression: the `task-notification` wake `result` can arrive BEFORE the
    // `background_tasks_changed` that clears the count. The result branch then
    // sees a non-zero count and keeps stdin open, so the close must happen when
    // the drain event finally brings the count to 0 — otherwise the process
    // never exits and the run (e.g. a conductor worker) is stuck "running".
    #[test]
    fn drain_after_wake_result_closes_when_count_hits_zero() {
        // User turn already ended earlier in this sidecar.
        let user_turn_ended = true;

        // Wake result arrives while the drain event is still in flight (count 1).
        let wake = serde_json::json!({
            "type": "result", "subtype": "success", "num_turns": 1,
            "origin": { "kind": "task-notification" },
        });
        assert!(!result_should_close_stdin(&wake, 1, user_turn_ended));

        // The delayed `background_tasks_changed` drains the last task → close now.
        assert!(drain_should_close_stdin(0, user_turn_ended, false));

        // A leftover task draining BEFORE the user's turn (resume) must NOT close.
        assert!(!drain_should_close_stdin(
            0, /* user_turn_ended */ false, false
        ));
        // Tasks still live never close on drain.
        assert!(!drain_should_close_stdin(2, user_turn_ended, false));
    }

    // Regression: a follow-up turn on a live sidecar (an earlier turn already
    // ended, so `user_turn_ended` is true) whose background task drains while the
    // turn is still running (foreground tool in flight). Arming the close here
    // shut stdin mid-turn and the next tool needing approval hung with no prompt.
    #[test]
    fn drain_mid_turn_does_not_close() {
        assert!(!drain_should_close_stdin(0, true, /* turn_active */ true));
    }

    // A turn whose sidecar has not exited when its handles go: the whole group
    // dies, not just the sidecar, before the drain lets go of the leases.
    #[cfg(unix)]
    #[tokio::test]
    async fn unfinished_turn_handles_take_the_process_group_down() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg("sleep 30 & wait");
        detach_process_group(&mut cmd);
        let child = cmd.kill_on_drop(true).spawn().unwrap();
        let pgid = child.id().unwrap();
        let handles = crate::runs::RunHandles {
            generation: crate::runs::next_generation(),
            pgid: Some(pgid),
            child,
            stdin: None,
            session_id: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            log_buf: std::sync::Arc::new(tokio::sync::Mutex::new(String::new())),
            broker_run: None,
            ssh_access: None,
            proc: None,
            ctl: None,
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(process_group_alive(pgid));
        drop_turn_handles(Some(handles), false, &[]).await;
        let mut gone = false;
        for _ in 0..50 {
            if !process_group_alive(pgid) {
                gone = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(gone, "the grandchild `sleep` was killed too");
    }

    // The spawned process inherits a copy of each lease's lock fd (named in
    // DEVDY_ENGINE_LEASE_FDS): the same open file, so the same `flock`.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn spawned_processes_inherit_the_lease_lock_fds() {
        use crate::engines::{lease, manifest, version_dir_in};
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = std::env::temp_dir().join(format!("devdy-lease-fds-{}", uuid::Uuid::new_v4()));
        let mut spec = manifest::spec(Engine::Codex).clone();
        spec.version = "9.9.8".into();
        let dir = version_dir_in(&root, Engine::Codex, &spec.version);
        let bin = dir.join(spec.bin_rel());
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let held = lease::resolve_spec_in(&root, Engine::Codex, &spec).unwrap();
        let unguarded = fake_lease(Engine::Node, "/e/node", &[]);

        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c")
            .arg(format!("for f in $(echo ${LEASE_FDS_ENV} | tr , ' '); do stat -L -f %i /dev/fd/$f; done"))
            .stdout(std::process::Stdio::piped());
        inherit_lease_fds(&mut cmd, &[&held, &unguarded]);
        let out = cmd.output().await.unwrap();
        let inodes: Vec<u64> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().parse().unwrap())
            .collect();
        let file = std::fs::read_dir(dir.join(crate::engines::LEASES_DIR))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(inodes, vec![std::fs::metadata(&file).unwrap().ino()], "one fd: the guarded lease's");
        drop(held);
        std::fs::remove_dir_all(&root).ok();
    }

    // A sidecar that crashed while its group lives on: the leased engine
    // process in the group is killed (and gone) before the leases go; another
    // member (a background tool process) is left running.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn exited_sidecar_takes_its_engine_processes_down_but_not_the_rest() {
        use crate::engines::{lease, manifest, version_dir_in};
        let root = std::env::temp_dir().join(format!("devdy-turn-engine-{}", uuid::Uuid::new_v4()));
        let mut spec = manifest::spec(Engine::Codex).clone();
        spec.version = "9.9.9".into();
        let bin = version_dir_in(&root, Engine::Codex, &spec.version).join(spec.bin_rel());
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        // A real executable living in the version dir stands in for `codex`.
        std::fs::copy("/bin/sleep", &bin).unwrap();
        let lease = lease::resolve_spec_in(&root, Engine::Codex, &spec).unwrap();

        let pids_file = root.join("pids");
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg(format!(
            "'{}' 30 & e=$!; sleep 30 & echo \"$e $!\" > '{}'; exit 3",
            bin.display(),
            pids_file.display()
        ));
        detach_process_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pgid = child.id().unwrap();
        assert!(!child.wait().await.unwrap().success(), "the sidecar \"crashed\"");
        let pids = std::fs::read_to_string(&pids_file).unwrap();
        let (engine_pid, other_pid) = pids.trim().split_once(' ').unwrap();
        let (engine_pid, other_pid): (u32, u32) = (engine_pid.parse().unwrap(), other_pid.parse().unwrap());
        assert!(process_group_alive(pgid));
        // `$!` is known at fork time: under load the engine may not have exec'd
        // yet (it still reads as `sh`), so wait until it really is the engine.
        let engine_root = root.canonicalize().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !pid_executable(engine_pid).is_some_and(|exe| exe.starts_with(&engine_root))
            && std::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let handles = crate::runs::RunHandles {
            generation: crate::runs::next_generation(),
            pgid: Some(pgid),
            child,
            stdin: None,
            session_id: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
            log_buf: std::sync::Arc::new(tokio::sync::Mutex::new(String::new())),
            broker_run: None,
            ssh_access: None,
            proc: None,
            ctl: None,
        };
        drop_turn_handles(Some(handles), true, std::slice::from_ref(&lease)).await;
        assert!(!lease::pid_alive(engine_pid), "the engine process is gone before the leases go");
        assert!(lease::pid_alive(other_pid), "a non-engine member is left running");
        kill_process_group(pgid);
        drop(lease);
        std::fs::remove_dir_all(&root).ok();
    }

    // Regression: the sidecar exits (and is reaped, so `child.id()` is None) while
    // a descendant that inherited its stdout/stderr keeps the pipes open. The
    // drain must reach teardown anyway — bounded reads, then a detach notice
    // naming the group — WITHOUT killing the descendant.
    #[cfg(unix)]
    #[tokio::test]
    async fn teardown_detaches_from_descendant_holding_pipes() {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c")
            .arg("echo last-line >&2; sleep 30 & exit 0")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        detach_process_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pgid = child.id();
        let mut stdout = CappedLines::new(BufReader::new(child.stdout.take().unwrap()), STDERR_LINE_MAX);
        let mut stderr = CappedLines::new(BufReader::new(child.stderr.take().unwrap()), STDERR_LINE_MAX);
        assert!(child.wait().await.unwrap().success());
        assert_eq!(child.id(), None, "reaped child has no id any more");

        let grace = std::time::Duration::from_millis(300);
        let started = std::time::Instant::now();
        let (out, out_eof) = drain_trailing_lines(&mut stdout, grace).await;
        let (err, err_eof) = drain_trailing_lines(&mut stderr, grace).await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "reads are bounded"
        );
        assert!(
            out.is_empty() && !out_eof,
            "stdout still held → no EOF, but we returned"
        );
        assert_eq!(
            err,
            vec!["last-line".to_string()],
            "trailing output is kept"
        );
        assert!(!err_eof);

        let notice = detach_notice(pgid);
        assert!(
            notice.contains(&format!("kill -TERM -{}", pgid.unwrap())),
            "{notice}"
        );
        // Nothing was killed: the descendant is still running.
        assert!(process_group_alive(pgid.unwrap()));

        // Test cleanup only (the drain never does this).
        kill_process_group(pgid.unwrap());
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(!process_group_alive(pgid.unwrap()));
        // Original group gone (e.g. the holder did setsid()): still a visible
        // notice, just without a group to kill.
        let gone = detach_notice(pgid);
        assert!(
            gone.starts_with("⚠") && !gone.contains("kill -TERM"),
            "{gone}"
        );
        assert!(!detach_notice(None).contains("kill -TERM"));
    }

    // The holder escaped the session's process group (setsid): the original
    // group is gone, yet the pipe is still held. Detaching must still notify.
    #[cfg(unix)]
    #[tokio::test]
    async fn detach_notice_when_holder_left_the_group() {
        let pid_file = std::env::temp_dir().join(format!("devdy-setsid-{}", uuid::Uuid::new_v4()));
        let mut cmd = tokio::process::Command::new("sh");
        // The holder starts a new session, so it is no longer in our process
        // group (perl's POSIX::setsid is a portable setsid), records its pid,
        // then becomes `sleep` while still holding our stdout.
        cmd.arg("-c")
            .arg("perl -e 'use POSIX qw(setsid); setsid(); open(F, \">$ENV{PIDF}\"); print F $$; close F; exec @ARGV' sleep 30 & exit 0")
            .env("PIDF", &pid_file)
            .stdout(std::process::Stdio::piped());
        detach_process_group(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let pgid = child.id();
        let mut stdout = CappedLines::new(BufReader::new(child.stdout.take().unwrap()), STDERR_LINE_MAX);
        assert!(child.wait().await.unwrap().success());
        // Poll rather than sleep a fixed time: perl may not have written its pid
        // yet on a slow CI runner (the file can also exist but still be empty).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let holder: i32 = loop {
            let pid = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|s| s.trim().parse().ok());
            match pid {
                Some(pid) => break pid,
                None if std::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await
                }
                None => panic!("holder never wrote its pid to {}", pid_file.display()),
            }
        };

        let (_, eof) =
            drain_trailing_lines(&mut stdout, std::time::Duration::from_millis(300)).await;
        assert!(!eof, "the escaped holder keeps stdout open");
        assert!(
            !process_group_alive(pgid.unwrap()),
            "original group is gone"
        );
        let notice = detach_notice(pgid);
        assert!(
            notice.starts_with("⚠") && !notice.contains("kill -TERM"),
            "{notice}"
        );
        // Detaching killed nothing: the holder is still alive.
        assert_eq!(unsafe { libc::kill(holder, 0) }, 0);

        // Test cleanup only.
        unsafe {
            libc::kill(holder, libc::SIGKILL);
        }
        let _ = std::fs::remove_file(&pid_file);
        drop(stdout);
    }

    #[test]
    fn shell_probe_is_bounded() {
        let five = std::time::Duration::from_secs(5);
        let out = run_shell_probe("/bin/sh", "printf 'rc noise\\n__DEVDY_PATH__:/x\\n'", five);
        assert_eq!(out.as_deref(), Some("rc noise\n__DEVDY_PATH__:/x\n"));
        // A background job holding stdout open doesn't hide the output.
        let started = std::time::Instant::now();
        let out = run_shell_probe("/bin/sh", "printf '__DEVDY_PATH__:/y\\n'; sleep 30", five);
        assert_eq!(out.as_deref(), Some("__DEVDY_PATH__:/y\n"));
        assert!(started.elapsed() < five);
        // A hung shell is cut off; one that never prints the marker fails.
        let started = std::time::Instant::now();
        let out = run_shell_probe("/bin/sh", "sleep 30", std::time::Duration::from_millis(200));
        assert!(out.is_none());
        assert!(started.elapsed() < five);
        assert!(run_shell_probe("/bin/sh", "printf ok", five).is_none());
    }

    #[test]
    fn a_failed_shell_probe_is_retried_later() {
        let now = std::time::Instant::now();
        assert!(shell_probe_due(None, now));
        assert!(!shell_probe_due(Some(now), now + std::time::Duration::from_secs(1)));
        assert!(shell_probe_due(Some(now), now + SHELL_PROBE_RETRY));
        assert!(shell_probe_complete(b"a\n__DEVDY_PATH__:/p\n"));
        assert!(!shell_probe_complete(b"__DEVDY_PATH__:/p"));
        assert!(!shell_probe_complete(b"__DEVDY_NODE__:/n\n"));
    }

    fn fake_lease(engine: Engine, root: &str, extra: &[&str]) -> EngineLease {
        let spec = crate::engines::manifest().get(engine);
        let mut lease = EngineLease::from_spec(engine, spec, PathBuf::from(root), None);
        lease.extra_path = extra.iter().map(PathBuf::from).collect();
        lease
    }

    fn env_of(cmd: &tokio::process::Command, key: &str) -> Option<String> {
        cmd.as_std()
            .get_envs()
            .find(|(k, _)| *k == std::ffi::OsStr::new(key))
            .and_then(|(_, v)| v)
            .map(|v| v.to_string_lossy().into_owned())
    }

    #[test]
    fn a_claude_sidecar_runs_on_the_managed_engines_without_node_on_path() {
        let launch = SidecarLaunch {
            node: fake_lease(Engine::Node, "/e/node/26.15.0", &[]),
            engine: fake_lease(Engine::Claude, "/e/claude/2.1.346", &[]),
            script: PathBuf::from("/app/sidecar/index.mjs"),
        };
        let cmd = launch.command_with_login_path(Some("/opt/homebrew/bin:/usr/bin"));
        assert_eq!(cmd.as_std().get_program(), launch.node.bin.as_os_str());
        assert!(launch.node.bin.starts_with("/e/node/26.15.0"));
        assert_eq!(
            cmd.as_std().get_args().collect::<Vec<_>>(),
            vec![std::ffi::OsStr::new("--max-semi-space-size=1"), std::ffi::OsStr::new("/app/sidecar/index.mjs")]
        );
        assert_eq!(env_of(&cmd, "DEVDY_NODE_BIN"), Some(launch.node_bin()));
        assert_eq!(env_of(&cmd, "DISABLE_AUTOUPDATER").as_deref(), Some("1"));
        assert_eq!(
            env_of(&cmd, "DEVDY_CLAUDE_PATH"),
            Some(launch.engine.bin.to_string_lossy().into_owned())
        );
        assert_eq!(env_of(&cmd, "DEVDY_CODEX_PATH"), None);
        let path = env_of(&cmd, "PATH").unwrap();
        assert!(path.starts_with("/opt/homebrew/bin:/usr/bin"), "{path}");
        let node_dir = launch.node.bin.parent().unwrap().to_string_lossy().into_owned();
        assert!(!path.split(':').any(|d| d == node_dir || d.starts_with("/e/")), "{path}");
        assert_eq!(launch.leases().len(), 2);
    }

    #[test]
    fn a_codex_sidecar_gets_its_binary_and_extra_path() {
        let launch = SidecarLaunch {
            node: fake_lease(Engine::Node, "/e/node/26.15.0", &[]),
            engine: fake_lease(Engine::Codex, "/e/codex/0.177.4", &["/e/codex/0.177.4/codex-path", "/x"]),
            script: PathBuf::from("/app/sidecar-codex/index.mjs"),
        };
        let cmd = launch.command_with_login_path(None);
        assert_eq!(
            cmd.as_std().get_args().collect::<Vec<_>>(),
            vec![std::ffi::OsStr::new("/app/sidecar-codex/index.mjs")],
            "no V8 flags for the codex sidecar"
        );
        assert_eq!(env_of(&cmd, "DEVDY_NODE_BIN"), Some(launch.node_bin()));
        assert_eq!(
            env_of(&cmd, "DEVDY_CODEX_PATH"),
            Some(launch.engine.bin.to_string_lossy().into_owned())
        );
        assert_eq!(
            env_of(&cmd, "DEVDY_CODEX_EXTRA_PATH").as_deref(),
            Some("/e/codex/0.177.4/codex-path:/x")
        );
        assert_eq!(env_of(&cmd, "DEVDY_CLAUDE_PATH"), None);
        // `rg` goes to the codex process (sidecar-codex), not the sidecar's PATH.
        assert!(!env_of(&cmd, "PATH").unwrap_or_default().contains("/e/codex"));

        let mut direct = tokio::process::Command::new(&launch.engine.bin);
        direct.env("PATH", "/usr/bin");
        prepend_extra_path(&mut direct, &launch.engine);
        assert_eq!(
            env_of(&direct, "PATH").as_deref(),
            Some("/e/codex/0.177.4/codex-path:/x:/usr/bin")
        );
    }

    #[test]
    fn login_path_merges_without_empty_parts() {
        assert_eq!(merged_path(Some("/a:/b"), "/usr/bin").as_deref(), Some("/a:/b:/usr/bin"));
        assert_eq!(merged_path(None, "/usr/bin").as_deref(), Some("/usr/bin"));
        assert_eq!(merged_path(Some(""), ""), None);
    }

    #[test]
    fn a_failed_resolve_is_a_coded_error() {
        let root = std::env::temp_dir().join(format!("devdy-u4-{}", uuid::Uuid::new_v4()));
        let err = engines::resolve_in(&root, Engine::Claude).map_err(engine_error).unwrap_err();
        let v = parse_engine_error(&err).expect("structured");
        assert_eq!(v["code"], "engine_missing");
        assert_eq!(v["engine"], "claude");
        assert!(v["message"].as_str().unwrap().contains("not installed"));
        assert!(parse_engine_error("Run is already active").is_none());
        assert!(parse_engine_error(r#"{"code":"x","message":"m"}"#).is_none());
    }

    /// A Codex account failure is as structured as an engine error, both as a
    /// command error and as a sidecar `_devdy_error.code`.
    #[test]
    fn codex_account_failures_carry_their_code() {
        use crate::commands::codex_accounts::{account_error, ERR_NOT_LOGGED_IN};
        let err = account_error(ERR_NOT_LOGGED_IN, "sign in");
        assert_eq!(parse_engine_error(&err).expect("structured")["code"], ERR_NOT_LOGGED_IN);
        let line = serde_json::json!({ "type": "_devdy_error", "error": "Not logged in", "code": "codex_not_logged_in" });
        assert_eq!(error_code(&line).as_deref(), Some(ERR_NOT_LOGGED_IN));
        assert_eq!(error_code(&serde_json::json!({ "type": "_devdy_error", "error": "boom" })), None);
        assert_eq!(error_code(&serde_json::json!({ "type": "_devdy_error", "code": "" })), None);
    }

    /// `codex_not_logged_in` from a run's sidecar flags that run's account
    /// (the banner and auto-balance key on `needs_login`), never another one.
    #[tokio::test]
    async fn a_lost_codex_login_flags_the_runs_account() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for q in [
            "INSERT INTO codex_accounts (id, label, codex_home, status, created_at) VALUES ('c1', 'A', '/tmp/c1', 'ready', '2026-01-01')",
            "INSERT INTO codex_accounts (id, label, codex_home, status, created_at) VALUES ('c2', 'B', '/tmp/c2', 'ready', '2026-01-02')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        flag_codex_login_lost(&db, Some("c1")).await;
        flag_codex_login_lost(&db, None).await; // global ~/.codex: nothing to flag
        let statuses: Vec<(String, String)> = sqlx::query_as("SELECT id, status FROM codex_accounts ORDER BY id")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(
            statuses,
            vec![("c1".to_string(), "needs_login".to_string()), ("c2".to_string(), "ready".to_string())]
        );
    }

    #[test]
    fn live_plan_usage_goes_to_the_runs_own_account_key() {
        assert_eq!(run_plan_usage_key("codex", Some("c1")), "plan_usage_codex:c1");
        assert_eq!(run_plan_usage_key("codex", None), "plan_usage_codex");
        assert_eq!(run_plan_usage_key("claude", Some("a1")), "plan_usage:a1");
        assert_eq!(run_plan_usage_key("claude", None), "plan_usage");
    }

    /// Against the real store (`~/.devdy/engines`, pinned versions installed):
    /// `cargo test real_managed_engines -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn real_managed_engines_resolve_and_run() {
        for (engine, arg, want) in [
            (Engine::Node, "--version", "v"),
            (Engine::Claude, "--version", "(Claude Code)"),
            (Engine::Codex, "--version", "codex-cli"),
        ] {
            let lease = resolve_engine(engine).unwrap_or_else(|e| panic!("{e}"));
            assert!(lease.is_guarded(), "{engine}: a real lease");
            let mut cmd = tokio::process::Command::new(&lease.bin);
            cmd.arg(arg).env("DISABLE_AUTOUPDATER", "1");
            prepend_extra_path(&mut cmd, &lease);
            let out = cmd.output().await.unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains(want), "{engine}: {text}");
            assert!(text.contains(&lease.version), "{engine}: {text} vs {}", lease.version);
            eprintln!("{engine} {} → {}", lease.bin.display(), text.trim());
        }
    }

    #[test]
    fn sidecar_script_override_is_debug_only() {
        let got = sidecar_script_override(" /tmp/s.mjs ", "DEVDY_U4_UNSET_ENV");
        if cfg!(debug_assertions) {
            assert_eq!(got, Some(PathBuf::from("/tmp/s.mjs")));
        } else {
            assert_eq!(got, None);
        }
        assert_eq!(sidecar_script_override("", "DEVDY_U4_UNSET_ENV"), None);
    }

    #[test]
    fn stdout_lines_survive_invalid_utf8() {
        let mut buf = b"{\"a\":1}\r\n".to_vec();
        assert_eq!(take_line(&mut buf), "{\"a\":1}");
        assert!(buf.is_empty());
        let mut buf = vec![b'x', 0xff, b'y', b'\n'];
        assert_eq!(take_line(&mut buf), "x\u{fffd}y");
        // A last line without a newline (EOF) is kept whole.
        let mut buf = b"tail".to_vec();
        assert_eq!(take_line(&mut buf), "tail");
    }

    #[test]
    fn a_replayed_init_is_the_same_init_marked_as_replayed() {
        let init = serde_json::json!({ "type": "system", "subtype": "init", "model": "m", "session_id": "s" });
        let (line, value) = replayed_init(&init);
        assert_eq!(value["model"], "m");
        assert_eq!(value["devdy_replayed"], true);
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), value);
        assert!(is_init_event(Some(&init)));
        assert!(is_init_event(Some(&value)));
        assert!(!is_init_event(Some(&serde_json::json!({ "type": "system", "subtype": "status" }))));
        assert!(!is_init_event(None));
    }

    #[test]
    fn only_usage_safe_processes_are_kept_warm() {
        assert!(usage_safe_warm("codex", None));
        assert!(usage_safe_warm("claude", Some("2.1.288")));
        assert!(usage_safe_warm("claude", Some("2.2.0 (Claude Code)")));
        assert!(!usage_safe_warm("claude", Some("2.1.268")));
        assert!(!usage_safe_warm("claude", None));
    }

    #[test]
    fn a_parked_process_is_let_go_on_anything_turn_like() {
        let kind = |v: Value| parked_line_kind(&v);
        use serde_json::json;
        assert_eq!(kind(json!({ "type": "_devdy_heartbeat" })), ParkedLine::Ignore);
        assert_eq!(kind(json!({ "type": "_devdy_done" })), ParkedLine::Ignore);
        assert_eq!(kind(json!({ "type": "_devdy_log", "text": "x" })), ParkedLine::Ignore);
        assert_eq!(kind(json!({ "type": "_devdy_usage", "usage": {} })), ParkedLine::Usage);
        assert_eq!(kind(json!({ "type": "rate_limit_event" })), ParkedLine::RateLimit);
        assert_eq!(
            kind(json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] })),
            ParkedLine::Ignore
        );
        for turn_like in [
            json!({ "type": "system", "subtype": "init" }),
            json!({ "type": "assistant", "message": {} }),
            json!({ "type": "stream_event" }),
            json!({ "type": "result", "subtype": "success" }),
            json!({ "type": "_devdy_permission_request" }),
            json!({ "type": "_devdy_closed", "code": 0 }),
            json!({ "type": "_devdy_error", "error": "x" }),
        ] {
            assert_eq!(kind(turn_like.clone()), ParkedLine::Release, "{turn_like}");
        }
    }

    #[test]
    fn a_huge_stdout_line_releases_its_buffer() {
        let mut buf = vec![b'a'; STDOUT_BUF_KEEP + 10];
        buf.push(b'\n');
        assert_eq!(take_line(&mut buf).len(), STDOUT_BUF_KEEP + 10);
        assert_eq!(buf.capacity(), 0);
        // A normal line keeps the buffer for the next one.
        let mut buf = Vec::with_capacity(4096);
        buf.extend_from_slice(b"{}\n");
        assert_eq!(take_line(&mut buf), "{}");
        assert!(buf.capacity() >= 4096);
    }

    #[tokio::test]
    async fn stderr_lines_are_capped_and_decoded_lossily() {
        let mut input = Vec::new();
        input.extend_from_slice(b"short\r\n");
        input.extend_from_slice(&[b'x'; 100]);
        input.push(b'\n');
        input.extend_from_slice(b"bad \xff bytes!\n");
        input.extend_from_slice(b"\n");
        input.extend_from_slice(b"no newline at eof");
        // A tiny reader buffer makes lines span many `fill_buf` calls.
        let reader = tokio::io::BufReader::with_capacity(7, std::io::Cursor::new(input));
        let mut lines = CappedLines::new(reader, 10);
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("short"));
        assert_eq!(
            lines.next_line().await.unwrap().as_deref(),
            Some("xxxxxxxxxx … [90 more bytes]")
        );
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("bad \u{fffd} byte … [2 more bytes]"));
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some(""));
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("no newline … [7 more bytes]"));
        assert_eq!(lines.next_line().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_cancelled_stderr_read_keeps_its_partial_line() {
        let (mut tx, rx) = tokio::io::duplex(64);
        let mut lines = CappedLines::new(BufReader::new(rx), STDERR_LINE_MAX);
        tokio::io::AsyncWriteExt::write_all(&mut tx, b"par").await.unwrap();
        let timed_out = tokio::time::timeout(std::time::Duration::from_millis(50), lines.next_line()).await;
        assert!(timed_out.is_err(), "no full line yet");
        tokio::io::AsyncWriteExt::write_all(&mut tx, b"tial\nnext\n").await.unwrap();
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("partial"));
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("next"));
    }

    #[test]
    fn raw_event_batch_is_the_array_of_the_parsed_events() {
        let lines = vec![
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hé \"q\"  "}]}}"#.to_string(),
            r#"{"z":1,"a":[1.5,-2e3,null,true]}"#.to_string(),
            "  {\"type\":\"result\"}  ".to_string(),
        ];
        let parsed: Vec<Value> = lines.iter().map(|l| serde_json::from_str(l).unwrap()).collect();
        let batch: Value = serde_json::from_str(&json_array(&lines)).unwrap();
        assert_eq!(batch, Value::Array(parsed));
        assert_eq!(json_array(&[]), "[]");
    }

    #[test]
    fn a_stderr_flood_is_folded_per_flush() {
        let few: Vec<String> = (0..3).map(|i| i.to_string()).collect();
        let out = stderr_payloads("r", few);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0], serde_json::json!({ "run_id": "r", "line": "0", "is_stderr": true }));

        let many: Vec<String> = (0..100).map(|i| i.to_string()).collect();
        let out = stderr_payloads("r", many);
        assert_eq!(out.len(), STDERR_LINES_PER_FLUSH);
        assert_eq!(out[STDERR_LINES_PER_FLUSH - 2]["line"], (STDERR_LINES_PER_FLUSH - 2).to_string());
        let folded = out.last().unwrap()["line"].as_str().unwrap().to_string();
        let expected: Vec<String> = (STDERR_LINES_PER_FLUSH - 1..100).map(|i| i.to_string()).collect();
        assert_eq!(folded, expected.join("\n"));
    }

    #[tokio::test]
    async fn a_cancelled_turn_never_overwrites_a_resume_under_way() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE runs (id TEXT PRIMARY KEY, status TEXT, finished_at TEXT, \
             last_activity_at TEXT, started_at TEXT, created_at TEXT)",
        )
        .execute(&db)
        .await
        .unwrap();
        let status = |id: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, String>("SELECT status FROM runs WHERE id = ?")
                    .bind(id)
                    .fetch_one(&db)
                    .await
                    .unwrap()
            }
        };
        let finish = |id: &'static str, end: TurnEnd, st: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query(final_status_sql(end))
                    .bind(st)
                    .bind("t")
                    .bind("t")
                    .bind(id)
                    .execute(&db)
                    .await
                    .unwrap();
            }
        };
        sqlx::query("INSERT INTO runs (id, status) VALUES ('resumed', 'running'), ('stopped', 'cancelled'), ('own', 'running'), ('quit', 'cancelled'), ('was-done', 'done')")
            .execute(&db)
            .await
            .unwrap();

        // Cancelled, and a resume already marked the row running again: kept.
        finish("resumed", TurnEnd::Cancelled, "cancelled").await;
        assert_eq!(status("resumed").await, "running");
        // Cancelled, nothing after: the (redundant) cancelled status lands.
        finish("stopped", TurnEnd::Cancelled, "cancelled").await;
        assert_eq!(status("stopped").await, "cancelled");
        // Its own turn ended: the final status always lands.
        finish("own", TurnEnd::Finished, "done").await;
        assert_eq!(status("own").await, "done");
        // A clean quit marked it cancelled before killing it: the killed
        // process's exit does not turn it into failed.
        finish("quit", TurnEnd::Finished, "failed").await;
        assert_eq!(status("quit").await, "cancelled");
        // Any other prior status still takes the turn's end.
        finish("was-done", TurnEnd::Finished, "failed").await;
        assert_eq!(status("was-done").await, "failed");
    }

    #[test]
    fn final_status_rules() {
        use std::os::unix::process::ExitStatusExt;
        let ok = Some(std::process::ExitStatus::from_raw(0));
        let exit1 = Some(std::process::ExitStatus::from_raw(1 << 8));
        let sigkill = Some(std::process::ExitStatus::from_raw(9));
        assert_eq!(final_run_status(false, false, None, None, ok), "done");
        assert_eq!(final_run_status(false, false, None, None, None), "done");
        assert_eq!(final_run_status(false, false, Some(0), None, ok), "done");
        assert_eq!(final_run_status(false, true, None, None, ok), "failed");
        assert_eq!(final_run_status(false, false, None, None, exit1), "failed");
        assert_eq!(
            final_run_status(false, false, None, None, sigkill),
            "failed"
        );
        // `_devdy_closed { code: 1 }` (e.g. codex app-server exited 1): failed even
        // when the process itself exited cleanly or was left running (detached).
        assert_eq!(final_run_status(false, false, Some(1), None, ok), "failed");
        assert_eq!(
            final_run_status(false, false, Some(1), None, None),
            "failed"
        );
        // `_devdy_closed { code: null, signal: "SIGTERM" }` (codex killed by a
        // signal): failed, even if the process exit itself looked clean.
        assert_eq!(
            final_run_status(false, false, None, Some("SIGTERM"), ok),
            "failed"
        );
        assert_eq!(
            final_run_status(false, false, None, Some("SIGTERM"), None),
            "failed"
        );
        // A user cancel is never relabelled.
        assert_eq!(
            final_run_status(true, true, Some(1), Some("SIGKILL"), exit1),
            "cancelled"
        );
    }

    #[test]
    fn ready_capability_detection() {
        let ready = serde_json::json!({ "type": "_devdy_ready", "capabilities": { "heartbeat_ms": 30000 } });
        assert!(ready_declares_heartbeat(&ready));
        assert!(!ready_declares_heartbeat(
            &serde_json::json!({ "type": "_devdy_ready" })
        ));
    }

    // Background subagents stream after the parent's `result`; only main-thread
    // content (or a fresh init) marks the parent turn active.
    #[test]
    fn subagent_messages_are_not_main_turn_activity() {
        let sub = serde_json::json!({
            "type": "assistant", "parent_tool_use_id": "toolu_01CDnJDdZrRyPtWw6Eb3ujjS",
            "message": { "content": [] },
        });
        assert!(is_wake_activity(&sub));
        assert!(!is_main_turn_activity(&sub));

        let main =
            serde_json::json!({ "type": "assistant", "parent_tool_use_id": null, "message": {} });
        assert!(is_main_turn_activity(&main));
        let main_no_field = serde_json::json!({ "type": "user", "message": {} });
        assert!(is_main_turn_activity(&main_no_field));
        let init = serde_json::json!({ "type": "system", "subtype": "init" });
        assert!(is_main_turn_activity(&init));
        let progress = serde_json::json!({ "type": "system", "subtype": "task_progress" });
        assert!(!is_main_turn_activity(&progress));
        let drain = serde_json::json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": [] });
        assert!(!is_main_turn_activity(&drain));
    }

    // Deferred drain-close (fix for "AbortError: Stream closed"): when a background
    // task drains to 0, the drain event often arrives just BEFORE the CLI's
    // in-process wake-up turn starts. Closing stdin on it kills that turn's
    // permission channel. So the drain now only ARMS a grace deadline; any wake-turn
    // activity disarms it (the wake turn's own `result` closes instead), and the
    // timer closes only if the session stays idle. `is_wake_activity` is the disarm
    // signal — it must fire for turn content but NOT for the drain event itself.
    #[test]
    fn only_stream_events_are_partial_deltas() {
        assert!(is_partial_delta(&serde_json::json!({ "type": "stream_event" })));
        assert!(!is_partial_delta(&serde_json::json!({ "type": "assistant" })));
        assert!(!is_partial_delta(&serde_json::json!({ "type": "result" })));
    }

    #[test]
    fn delta_head_reads_kind_and_thread_without_a_full_parse() {
        let main = r#"{"type":"stream_event","event":{"delta":{"text":"a \"stream_event\""}},"parent_tool_use_id":null}"#;
        assert_eq!(partial_delta_head(main), Some(true));
        let sub = r#"{"type":"stream_event","event":{},"parent_tool_use_id":"toolu_1"}"#;
        assert_eq!(partial_delta_head(sub), Some(false));
        assert_eq!(partial_delta_head(r#"{"event":{},"type":"stream_event"}"#), Some(true));
        // Other kinds (even mentioning it) and malformed lines take the full path.
        assert_eq!(partial_delta_head(r#"{"type":"assistant","text":"stream_event"}"#), None);
        assert_eq!(partial_delta_head(r#"{"type":"stream_event","event":"#), None);
        assert_eq!(partial_delta_head(r#"["stream_event"]"#), None);
        assert_eq!(partial_delta_head("stream_event"), None);
        // Agrees with the full-parse predicates.
        for l in [main, sub] {
            let v: Value = serde_json::from_str(l).unwrap();
            assert!(is_partial_delta(&v));
            assert_eq!(partial_delta_head(l), Some(is_main_turn_activity(&v)));
        }
    }

    #[test]
    fn wake_activity_disarms_but_drain_signal_does_not() {
        // Wake-turn content → disarm.
        assert!(is_wake_activity(&serde_json::json!({ "type": "assistant" })));
        assert!(is_wake_activity(&serde_json::json!({ "type": "user" })));
        assert!(is_wake_activity(&serde_json::json!({ "type": "stream_event" })));
        assert!(is_wake_activity(
            &serde_json::json!({ "type": "system", "subtype": "init" })
        ));

        // The drain signal itself is `type: system` too, but must NOT disarm —
        // otherwise it would cancel the very deadline it just armed.
        assert!(!is_wake_activity(&serde_json::json!({
            "type": "system", "subtype": "background_tasks_changed", "tasks": []
        })));
        // A `result` is handled by its own close gate, not by the disarm path.
        assert!(!is_wake_activity(&serde_json::json!({ "type": "result" })));
    }
}

#[cfg(test)]
mod needs_login_event_tests {
    #[test]
    fn needs_login_names_the_run_and_its_account() {
        let v = super::needs_login_payload("r1", Some("cx"));
        assert_eq!(v, serde_json::json!({ "run_id": "r1", "account_id": "cx" }));
        let v = super::needs_login_payload("r2", None);
        assert_eq!(v, serde_json::json!({ "run_id": "r2", "account_id": null }));
    }
}
