//! Transparent SSH access for a Claude run (ssh-transparent-connect pivot).
//!
//! When a project has VPS servers mapped (GĐ2), a Claude run is given a per-run
//! ssh config + a private ssh-agent so the agent can `ssh <alias> '<cmd>'` with
//! zero interaction — the same "credential mediated per project" model as the
//! gh/glab broker. Only servers mapped to THIS project appear (BR-301 isolation).
//!
//! Private keys never touch the disk here: every key-auth server's key (from the
//! Keychain, or read from the user's own key file) is fed to the per-run agent
//! over `ssh-add -`'s stdin, and the config points ssh at a `.pub` file
//! (`IdentityFile` + `IdentitiesOnly yes`) so the agent offers exactly that key.
//! The agent can use the key for the run but never hands it back.
//!
//! This module is split into two layers:
//!   - PURE builders (`slugify_alias`, `build_ssh_config`, `build_ssh_context`)
//!     that take an already-resolved `&[MappedServer]` → `String`. They touch no
//!     DB / Keychain / filesystem and are exhaustively unit-tested. By
//!     construction they can NEVER see a secret: `MappedServer` carries no
//!     passphrase and no key (SEC-301 / AC-306).
//!   - The async orchestration (`prepare_ssh_access` + `SshAccessGuard`) that
//!     queries the mapping, spawns the agent, loads keys (askpass supplies a
//!     passphrase) and writes the config — verified at runtime (NFR-304).

use crate::db::Db;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use zeroize::Zeroizing;

/// One project-mapped server, ready to render into an ssh config `Host` block.
///
/// NO secret field by construction (SEC-301): neither the passphrase nor the key
/// ever reach the pure config/context builders.
#[derive(Debug, Clone)]
pub struct MappedServer {
    /// Slug derived from the server label, unique within one run.
    pub alias: String,
    /// A second, stable `Host` pattern (`devdy-<server id>`) the devdy MCP server's
    /// `vps_run` targets; `None` when the id is not a safe ssh pattern.
    pub id_alias: Option<String>,
    pub host: String,
    pub port: i64,
    pub username: String,
    /// `"agent"` | `"key"`.
    pub auth_method: String,
    /// `IdentityFile` for `auth_method="key"`: the run's `.pub` copy of the key's
    /// public half (the private key sits in the per-run agent), or — when the
    /// agent could not take it — the user's own private key file.
    pub identity_file: Option<String>,
}

/// Slug-ify `label` into an ssh alias (`a-z0-9-`, collapsing runs of separators,
/// trimming leading/trailing `-`). A label that is empty or made entirely of
/// non-alphanumeric characters falls back to `"server"`. If the result already
/// exists in `existing`, a `-2`, `-3`… suffix is appended until it is unique.
/// The returned alias is inserted into `existing` so repeated calls accumulate
/// uniqueness (AC-304).
pub fn slugify_alias(label: &str, existing: &mut HashSet<String>) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in label.chars() {
        let lc = ch.to_ascii_lowercase();
        if lc.is_ascii_alphanumeric() {
            slug.push(lc);
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            // Any other char becomes a single separating dash (collapsed).
            slug.push('-');
            prev_dash = true;
        }
    }
    // Trim a trailing dash left by a separator at the end of the label.
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug = "server".to_string();
    }

    // Ensure uniqueness against previously assigned aliases.
    let mut candidate = slug.clone();
    let mut n = 2;
    while existing.contains(&candidate) {
        candidate = format!("{slug}-{n}");
        n += 1;
    }
    existing.insert(candidate.clone());
    candidate
}

/// The `devdy-<id>` Host pattern for a server id, when the id is safe in ssh_config
/// (ids normally are UUIDs; a restored backup may carry anything).
pub fn id_alias(server_id: &str) -> Option<String> {
    let ok = !server_id.is_empty()
        && server_id.len() <= 64
        && server_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    ok.then(|| format!("devdy-{server_id}"))
}

/// Render the full per-run ssh config from an already-aliased server list.
/// Empty input → `""` (no-op: caller writes no file, sets no `DEVDY_SSH_CONFIG`
/// — AC-305). One `Host` block per server; `IdentityFile` is emitted ONLY for
/// `auth_method="key"` with a non-empty identity file. Always sets `BatchMode yes` +
/// `StrictHostKeyChecking accept-new` + `IdentitiesOnly yes` so ssh never
/// prompts (BR-303) and offers only the server's own key. NEVER contains a
/// secret (SEC-301): `MappedServer` has no passphrase or key field.
///
/// `IdentityAgent` is pinned **per Host** so agent-auth and key-auth servers use
/// the RIGHT ssh-agent even though the child process's ambient `SSH_AUTH_SOCK`
/// points at the per-run agent (SRS §3.3):
///   - `auth_method="key"`  → the per-run agent (`per_run_sock`, when present),
///     which holds the keys Devdy `ssh-add`ed.
///   - `auth_method="agent"` → the USER's own agent (`user_sock`, when the user
///     has one), so a server that relies on the user's already-loaded keys still
///     authenticates instead of failing against an empty per-run agent. When the
///     user has NO ambient agent, no `IdentityAgent` is emitted for that Host —
///     ssh then fails cleanly for lack of a key (the honest outcome, not a
///     silent failure caused by shadowing the user's agent).
///
/// This is still a PURE function: it reads no environment; both socket paths are
/// passed in by the caller.
pub fn build_ssh_config(
    servers: &[MappedServer],
    user_sock: Option<&str>,
    per_run_sock: Option<&str>,
) -> String {
    let mut out = String::new();
    for s in servers {
        match &s.id_alias {
            Some(extra) => out.push_str(&format!("Host {} {}\n", s.alias, extra)),
            None => out.push_str(&format!("Host {}\n", s.alias)),
        }
        out.push_str(&format!("    HostName {}\n", s.host));
        out.push_str(&format!("    User {}\n", s.username));
        out.push_str(&format!("    Port {}\n", s.port));
        out.push_str("    IdentitiesOnly yes\n");
        out.push_str("    StrictHostKeyChecking accept-new\n");
        out.push_str("    BatchMode yes\n");
        if s.auth_method == "key" {
            if let Some(path) = s.identity_file.as_deref().filter(|p| !p.is_empty()) {
                out.push_str(&format!("    IdentityFile {}\n", ssh_config_value(path)));
            }
            // Key-auth servers use the per-run agent (holds ssh-add'ed keys).
            if let Some(sock) = per_run_sock.filter(|p| !p.is_empty()) {
                out.push_str(&format!("    IdentityAgent {}\n", ssh_config_value(sock)));
            }
        } else if s.auth_method == "agent" {
            // Agent-auth servers inherit the user's OWN agent, not the empty
            // per-run one (SRS §3.3). No user agent → no IdentityAgent → ssh
            // fails cleanly rather than silently against a keyless agent.
            if let Some(sock) = user_sock.filter(|p| !p.is_empty()) {
                out.push_str(&format!("    IdentityAgent {}\n", ssh_config_value(sock)));
            }
        }
        out.push('\n');
    }
    out
}

/// Quote an ssh_config value when it contains whitespace. Devdy keeps agent
/// sockets and `.pub` files under `~/Library/Application Support/…`, and an
/// unquoted space makes ssh reject the WHOLE config ("extra arguments at end of
/// line"), which breaks every server in the run, not just this one.
fn ssh_config_value(v: &str) -> String {
    if v.chars().any(char::is_whitespace) {
        format!("\"{v}\"")
    } else {
        v.to_string()
    }
}

/// Build the appended system-prompt block listing the run's available servers so
/// Claude knows the aliases + how to use them (AC-308). Empty input → `""` so
/// the caller appends nothing (AC-305 no-op). Contains only public metadata
/// (alias/host/user) — NEVER a secret (SEC-301).
pub fn build_ssh_context(servers: &[MappedServer]) -> String {
    if servers.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    out.push_str(
        "This project has managed VPS servers pre-wired for transparent SSH by Devdy. \
         You can connect to them without entering any secret (auth is already \
         configured on this run):\n",
    );
    for s in servers {
        out.push_str(&format!(
            "- `{}` (host `{}`, user `{}`)\n",
            s.alias, s.host, s.username
        ));
    }
    out.push_str("\nRun `ssh <alias> '<command>'` (e.g. `ssh ");
    // Safe: servers is non-empty here.
    out.push_str(&servers[0].alias);
    out.push_str(
        " 'uname -a'`) or `scp` as usual — the connection, host key and key auth \
         are handled for you. Only these mapped servers are reachable.",
    );
    out
}

/// Where a key-auth server's private key lives (row fields, no secret).
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyRef {
    /// `"keychain"` | `"file"` | `None` (agent auth, or a row from before the column).
    pub key_storage: Option<String>,
    /// The user's own key file (only meaningful when not in the Keychain).
    pub private_key_path: Option<String>,
    /// The stored public key line, when known.
    pub public_key: Option<String>,
}

/// A private key in memory, ready to feed to `ssh-add -`. No `Debug`: holds the key.
pub(crate) struct KeyMaterial {
    pub data: Zeroizing<Vec<u8>>,
    /// Public key line (stored, or derived in-process); `None`: ask the agent.
    pub public_key: Option<String>,
    /// Whether the key is passphrase-protected (`None`: unknown).
    pub encrypted: Option<bool>,
    /// The user's key file it was read from (`None`: from the Keychain).
    pub file: Option<String>,
}

/// Load a key-auth server's private key into memory: from the Keychain for a
/// managed key, else from the user's key file. `None`: not on this machine.
pub(crate) fn key_material(server_id: &str, key: &KeyRef) -> Option<KeyMaterial> {
    let (data, file) = if key.key_storage.as_deref() == Some("keychain") {
        (crate::secrets::get_server_key(server_id)?.bytes()?, None)
    } else {
        let path = key.private_key_path.as_deref().filter(|p| !p.is_empty())?;
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() as usize > crate::ssh_keys::MAX_KEY_BYTES {
            return None;
        }
        (
            Zeroizing::new(std::fs::read(path).ok()?),
            Some(path.to_string()),
        )
    };
    let info = crate::ssh_keys::inspect(&data).ok();
    let public_key = key
        .public_key
        .clone()
        .filter(|p| !p.is_empty())
        .or_else(|| info.as_ref().and_then(|i| i.public_key.clone()));
    Some(KeyMaterial {
        data,
        public_key,
        encrypted: info.and_then(|i| i.encrypted),
        file,
    })
}

/// A mapped server paired with its DB id and key location. Kept OUT of
/// `MappedServer` (which flows into the pure builders); used only at ssh-add time.
struct MappedServerWithId {
    server_id: String,
    key: KeyRef,
    server: MappedServer,
}

/// Query the servers mapped to `project_id` (GĐ2 `project_servers` × `servers`)
/// and resolve them into `MappedServer`s with unique aliases. Mirrors
/// `list_project_servers`'s JOIN but scoped to the fields the ssh layer needs;
/// `WHERE ps.project_id = ?` enforces isolation (BR-301 / SEC-302). A server
/// mapped under multiple roles is de-duplicated by server id so it yields a
/// single Host block.
async fn mapped_servers_for_project(
    db: &Db,
    project_id: &str,
) -> Result<Vec<MappedServerWithId>, String> {
    use sqlx::Row;

    let rows = sqlx::query(
        "SELECT DISTINCT servers.id AS id, servers.label AS label, servers.host AS host, \
                servers.port AS port, servers.username AS username, \
                servers.auth_method AS auth_method, servers.private_key_path AS private_key_path, \
                servers.key_storage AS key_storage, servers.public_key AS public_key \
         FROM project_servers ps \
         JOIN servers ON servers.id = ps.server_id \
         WHERE ps.project_id = ? \
         ORDER BY servers.label",
    )
    .bind(project_id)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;

    let mut aliases: HashSet<String> = HashSet::new();
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let server_id: String = row.get("id");
        let label: String = row.get("label");
        let alias = slugify_alias(&label, &mut aliases);
        out.push(MappedServerWithId {
            key: KeyRef {
                key_storage: row.get("key_storage"),
                private_key_path: row.get("private_key_path"),
                public_key: row.get("public_key"),
            },
            server: MappedServer {
                alias,
                id_alias: id_alias(&server_id),
                host: row.get("host"),
                port: row.get("port"),
                username: row.get("username"),
                auth_method: row.get("auth_method"),
                identity_file: None,
            },
            server_id,
        });
    }
    Ok(out)
}

/// Resolve the ssh context block for a project's mapped servers (AC-308). Empty
/// string when the project maps no server (AC-305 no-op). Called by
/// `build_account_context` (token.rs) so `start_run` is not touched.
pub async fn build_project_ssh_context(db: &Db, project_id: &str) -> String {
    match mapped_servers_for_project(db, project_id).await {
        Ok(list) => {
            let servers: Vec<MappedServer> = list.into_iter().map(|m| m.server).collect();
            build_ssh_context(&servers)
        }
        // Fail-soft: ssh context is not a secret and must never break a run.
        Err(_) => String::new(),
    }
}

/// A run's ssh scratch dir, its config and its agent socket (`<app_data>/ssh-runs/<run_id>/`).
/// The devdy MCP server gets the last two explicitly (Codex starts it with a minimal env).
///
/// The dir is named after a short slug of the run id, not the full UUID: a Unix
/// socket path is capped at 104 bytes on macOS, and `~/Library/Application
/// Support/vn.papay.devdy/ssh-runs/<36-char uuid>/agent.sock` is already ~114, so
/// `ssh-agent -a` refused to bind, no key was loaded and every `ssh` / `vps_run`
/// of the run failed with "Permission denied (publickey)".
pub fn run_paths(app_data: &Path, run_id: &str) -> (PathBuf, PathBuf, PathBuf) {
    let dir = app_data.join("ssh-runs").join(run_dir_name(run_id));
    (dir.clone(), dir.join("config"), dir.join("agent.sock"))
}

/// `r-` + the first 12 alphanumerics of the run id (48 random bits of a UUID v4:
/// unique among the runs alive at once). Deterministic, so every caller of
/// [`run_paths`] agrees on the dir.
fn run_dir_name(run_id: &str) -> String {
    let short: String = run_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect();
    if short.is_empty() {
        "r-run".to_string()
    } else {
        format!("r-{short}")
    }
}

/// Longest Unix socket path ssh-agent can bind (`sun_path` is 104 bytes on macOS,
/// 108 on Linux; keep the smaller, minus the NUL).
const MAX_SOCK_PATH: usize = 103;

fn sock_path_fits(sock: &Path) -> bool {
    sock.as_os_str().len() <= MAX_SOCK_PATH
}

/// RAII handle for a run's transparent-ssh resources. On Drop it kills the
/// per-run ssh-agent and removes the temp config dir, so no agent or key
/// material lingers after the run ends (§3.6). Stored in `RunHandles.ssh_access`.
pub struct SshAccessGuard {
    agent_pid: Option<u32>,
    dir: PathBuf,
    /// Background-process registration of the agent; released after the kill
    /// below, so an agent that survives it is listed as a leftover.
    _proc: Option<crate::procs::ProcGuard>,
}

impl Drop for SshAccessGuard {
    fn drop(&mut self) {
        // Kill the per-run agent (best-effort; the agent holds decrypted keys).
        if let Some(pid) = self.agent_pid {
            #[cfg(unix)]
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
        }
        // Remove the temp dir (config + agent socket + .pub files). Best-effort.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn make_private_dir(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_private_file(path: &Path, body: &str) -> Result<(), String> {
    std::fs::write(path, body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Prepare transparent SSH for one Claude run of `project_id`.
///
/// Returns `Ok(None)` when the project maps no server (AC-305 no-op): no config
/// is written, `DEVDY_SSH_CONFIG` is not set, no agent is spawned. Otherwise it:
///   - spawns a per-run `ssh-agent -a <dir>/agent.sock` (dir 0700),
///   - loads EVERY key-auth server's private key into it with `ssh-add -` (the
///     key on stdin, never a file; a passphrase via `DEVDY_ASKPASS_PASS` on the
///     ssh-add child env + `SSH_ASKPASS` — SEC-301: never argv/file/log), and
///     writes the key's public half to `<dir>/<alias>.pub`,
///   - writes `<dir>/config` (0600) from `build_ssh_config` (`IdentityFile` = that `.pub`),
///   - sets `DEVDY_SSH_CONFIG` + `SSH_AUTH_SOCK` on `cmd` (the shim dir is already
///     on PATH via `prepend_shim_path` in `wire_broker`),
///   - returns an `SshAccessGuard` to store in `RunHandles`.
///
/// Fail-soft (BR-303): agent/ssh-add failures are logged as warnings (NEVER a
/// secret) and do not abort the run — ssh may still fail at use time and the
/// agent sees the error in output.
pub async fn prepare_ssh_access(
    app: &AppHandle,
    db: &Db,
    cmd: &mut Command,
    run_id: &str,
    project_id: &str,
) -> Result<Option<SshAccessGuard>, String> {
    let mut mapped = mapped_servers_for_project(db, project_id).await?;
    if mapped.is_empty() {
        return Ok(None); // AC-305: no-op.
    }

    // Per-run scratch dir under app data: <app_data>/ssh-runs/<run_id>/.
    let base = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("no app data dir: {e}"))?;
    let (dir, config_path, sock_path) = run_paths(&base, run_id);
    make_private_dir(&dir)?;

    // Capture the user's OWN ssh-agent socket (if any) BEFORE we override
    // SSH_AUTH_SOCK on `cmd`, so agent-auth servers can keep inheriting it via a
    // per-Host IdentityAgent (SRS §3.3). Read from this process's environment,
    // which the run inherits by default; None when the user has no agent.
    let user_sock = std::env::var("SSH_AUTH_SOCK")
        .ok()
        .filter(|s| !s.is_empty());

    // Spawn a per-run ssh-agent bound to a socket inside the temp dir, BEFORE
    // writing the config so key-auth Hosts are pinned at it only when it came up.
    let agent_pid = spawn_agent(&sock_path).await;
    let per_run_sock = agent_pid.map(|_| sock_path.to_string_lossy().into_owned());

    // Load every key-auth server's key into the agent. Fail-soft per server.
    for m in mapped.iter_mut().filter(|m| m.server.auth_method == "key") {
        let Some(material) = key_material(&m.server_id, &m.key) else {
            eprintln!("devdy: a mapped server's private key is not on this machine (transparent ssh degraded)");
            continue;
        };
        let loaded = match agent_pid {
            Some(_) => load_key(app, &sock_path, &m.server_id, &material, None).await,
            None => Err(KeyLoad::Unavailable),
        };
        m.server.identity_file = match loaded {
            Ok(public_key) => {
                let pub_path = dir.join(format!("{}.pub", m.server.alias));
                match write_private_file(&pub_path, &format!("{public_key}\n")) {
                    Ok(()) => Some(pub_path.to_string_lossy().into_owned()),
                    Err(_) => material.file.clone(),
                }
            }
            Err(_) => {
                eprintln!("devdy: ssh-add failed for a mapped key (transparent ssh degraded)");
                // A user key file still works without the agent when it has no passphrase.
                material.file.clone()
            }
        };
    }

    // Write the ssh config (0600). Contains no secret (SEC-301).
    let servers: Vec<MappedServer> = mapped.iter().map(|m| m.server.clone()).collect();
    let config_body = build_ssh_config(&servers, user_sock.as_deref(), per_run_sock.as_deref());
    write_private_file(&config_path, &config_body)?;

    // Point the sidecar (and the ssh/scp shim) at this run's config + agent.
    cmd.env("DEVDY_SSH_CONFIG", &config_path);
    if agent_pid.is_some() {
        cmd.env("SSH_AUTH_SOCK", &sock_path);
    }

    // ssh-agent daemonizes (its own session), so it is tracked by pid alone.
    let proc = crate::procs::track(
        crate::procs::ProcSpec::new(crate::procs::ProcKind::SshAgent, "ssh-agent")
            .run(run_id, project_id)
            .no_group(),
        agent_pid,
    );
    Ok(Some(SshAccessGuard {
        agent_pid,
        dir,
        _proc: proc,
    }))
}

/// Spawn `ssh-agent -a <sock>` and return its pid. Returns `None` (fail-soft) if
/// the agent could not be started.
async fn spawn_agent(sock_path: &std::path::Path) -> Option<u32> {
    if !sock_path_fits(sock_path) {
        // ssh-agent would only fail with "too long for Unix domain socket".
        eprintln!(
            "devdy: ssh-agent socket path is {} bytes (max {MAX_SOCK_PATH}); transparent ssh degraded",
            sock_path.as_os_str().len()
        );
        return None;
    }
    // `ssh-agent -a <sock>` daemonizes and prints the agent pid; we parse it so
    // the guard can kill it. `-D` (foreground) would block, so use the default.
    let out = Command::new("ssh-agent")
        .arg("-a")
        .arg(sock_path)
        .output()
        .await;
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            parse_agent_pid(&text)
        }
        Ok(_) | Err(_) => {
            eprintln!("devdy: ssh-agent failed to start for run (transparent ssh degraded)");
            None
        }
    }
}

/// Parse the `SSH_AGENT_PID=<n>;` line ssh-agent prints on stdout.
fn parse_agent_pid(text: &str) -> Option<u32> {
    for line in text.lines() {
        if let Some(rest) = line.split_once("SSH_AGENT_PID=") {
            let digits: String = rest.1.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(pid) = digits.parse::<u32>() {
                return Some(pid);
            }
        }
    }
    None
}

/// Outcome of loading one private key into an agent (when it did not load).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyLoad {
    /// The key is passphrase-protected and no passphrase is stored on this machine.
    NoPassphrase,
    /// askpass helper, managed node or ssh-agent missing: the key could not be offered.
    Unavailable,
    /// `ssh-add` refused it (wrong passphrase, invalid key).
    Rejected,
}

/// How long one `ssh-add` may take (askpass included) before it is killed.
const SSH_ADD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

/// Load `material` into the agent at `sock_path` with `ssh-add -` (the key goes
/// over stdin; its passphrase, if this machine's Keychain has one, through the
/// devdy-askpass helper and the child's `DEVDY_ASKPASS_PASS` env — SEC-301: never
/// argv, never a file, never logged). Returns the key's public line (the stored /
/// parsed one, else what the agent reports for it). `lifetime`: `ssh-add -t`.
pub(crate) async fn load_key(
    app: &AppHandle,
    sock_path: &Path,
    server_id: &str,
    material: &KeyMaterial,
    lifetime: Option<u32>,
) -> Result<String, KeyLoad> {
    // Read the passphrase from the Keychain-backed store at the last moment.
    let passphrase = crate::secrets::get_server_secret(server_id)
        .passphrase
        .filter(|p| !p.is_empty())
        .map(Zeroizing::new);
    let before = match material.public_key {
        Some(_) => Vec::new(),
        None => agent_public_keys(sock_path).await,
    };

    let askpass = match &passphrase {
        Some(pass) => {
            let Some(helper) = resolve_askpass(app) else {
                eprintln!("devdy: askpass helper not found; key with passphrase not loaded");
                return Err(KeyLoad::Unavailable);
            };
            // devdy-askpass is a `#!/bin/sh` wrapper that execs the managed node from
            // `DEVDY_NODE_BIN`; the lease pins that node until ssh-add has exited.
            let node = match crate::engines::resolve(crate::engines::Engine::Node) {
                Ok(lease) => lease,
                Err(e) => {
                    eprintln!(
                        "devdy: managed node unavailable ({}); key with passphrase not loaded",
                        e.code()
                    );
                    return Err(KeyLoad::Unavailable);
                }
            };
            Some((helper, pass.clone(), node))
        }
        None => None,
    };
    let mut cmd = ssh_add_command(
        sock_path,
        askpass
            .as_ref()
            .map(|(helper, pass, node)| (helper.as_path(), pass.as_str(), node)),
        lifetime,
    );
    let ok = run_ssh_add(&mut cmd, &material.data).await;
    drop(askpass);
    if !ok {
        // NEVER log the passphrase; callers report only the outcome.
        return Err(match (&passphrase, material.encrypted) {
            (None, Some(true)) => KeyLoad::NoPassphrase,
            _ => KeyLoad::Rejected,
        });
    }
    if let Some(public_key) = &material.public_key {
        return Ok(public_key.clone());
    }
    // The agent tells the public half of the key it just took (legacy PEM keys).
    let after = agent_public_keys(sock_path).await;
    after
        .into_iter()
        .find(|k| !before.contains(k))
        .ok_or(KeyLoad::Rejected)
}

/// Spawn `cmd` (an `ssh-add -`), write the key to its stdin and close it; true when it
/// exited 0 within [`SSH_ADD_TIMEOUT`].
async fn run_ssh_add(cmd: &mut Command, key: &[u8]) -> bool {
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let fed = match child.stdin.take() {
        Some(mut stdin) => {
            let r = stdin.write_all(key).await;
            let _ = stdin.shutdown().await;
            drop(stdin);
            r.is_ok()
        }
        None => false,
    };
    let status = tokio::time::timeout(SSH_ADD_TIMEOUT, child.wait()).await;
    match status {
        Ok(Ok(s)) => fed && s.success(),
        _ => {
            let _ = child.kill().await;
            false
        }
    }
}

/// The public key lines (normalized) the agent at `sock_path` holds.
pub(crate) async fn agent_public_keys(sock_path: &Path) -> Vec<String> {
    let out = Command::new("ssh-add")
        .arg("-L")
        .env("SSH_AUTH_SOCK", sock_path)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(10), out).await {
        Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout)
            .lines()
            .filter_map(crate::ssh_keys::normalize_public_key)
            .collect(),
        _ => Vec::new(),
    }
}

/// A throwaway ssh-agent (Test connection, deriving a legacy key's public half).
/// Killed and its dir removed on drop.
pub(crate) struct ProbeAgent {
    pub(crate) sock: PathBuf,
    pub(crate) dir: PathBuf,
    agent_pid: Option<u32>,
    _proc: Option<crate::procs::ProcGuard>,
}

impl Drop for ProbeAgent {
    fn drop(&mut self) {
        if let Some(pid) = self.agent_pid {
            #[cfg(unix)]
            unsafe {
                libc::kill(pid as i32, libc::SIGTERM);
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl ProbeAgent {
    /// Start an empty agent in a fresh 0700 dir under `<app_data>/ssh-runs/`.
    pub(crate) async fn start(app: &AppHandle) -> Result<ProbeAgent, KeyLoad> {
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|_| KeyLoad::Unavailable)?
            .join("ssh-runs")
            .join(format!(
                "probe-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            ));
        make_private_dir(&dir).map_err(|_| KeyLoad::Unavailable)?;
        let sock = dir.join("agent.sock");
        let agent_pid = spawn_agent(&sock).await;
        let proc = crate::procs::track(
            crate::procs::ProcSpec::new(crate::procs::ProcKind::SshAgent, "ssh-agent (test)")
                .no_group(),
            agent_pid,
        );
        let agent = ProbeAgent {
            sock,
            dir,
            agent_pid,
            _proc: proc,
        };
        if agent.agent_pid.is_none() {
            return Err(KeyLoad::Unavailable);
        }
        Ok(agent)
    }

    /// Write `public_key` next to the agent as an `IdentityFile` for ssh.
    pub(crate) fn write_public_key(&self, public_key: &str) -> Option<PathBuf> {
        let path = self.dir.join("id.pub");
        write_private_file(&path, &format!("{public_key}\n"))
            .ok()
            .map(|_| path)
    }
}

/// The public key line of a key whose public half cannot be read in-process (legacy PEM),
/// by loading it into a throwaway agent. The passphrase comes from the server's Keychain entry.
pub(crate) async fn public_key_via_agent(
    app: &AppHandle,
    server_id: &str,
    data: &[u8],
) -> Option<String> {
    let agent = ProbeAgent::start(app).await.ok()?;
    let material = KeyMaterial {
        data: Zeroizing::new(data.to_vec()),
        public_key: None,
        encrypted: crate::ssh_keys::inspect(data)
            .ok()
            .and_then(|i| i.encrypted),
        file: None,
    };
    load_key(app, &agent.sock, server_id, &material, Some(30))
        .await
        .ok()
}

/// `ssh-add [-t <secs>] -` against `sock_path`: the key comes on stdin. With `askpass`
/// (helper, passphrase, node lease) the passphrase prompt is answered by the helper;
/// without, any prompt fails at once (`/usr/bin/false`) — never a tty prompt.
fn ssh_add_command(
    sock_path: &std::path::Path,
    askpass: Option<(&std::path::Path, &str, &crate::engines::EngineLease)>,
    lifetime: Option<u32>,
) -> Command {
    let mut cmd = Command::new("ssh-add");
    if let Some(secs) = lifetime {
        cmd.arg("-t").arg(secs.to_string());
    }
    cmd.arg("-")
        .env("SSH_AUTH_SOCK", sock_path)
        // OpenSSH >= 8.4: use askpass even with no tty/DISPLAY (headless), never a tty.
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("DISPLAY", ":0");
    match askpass {
        Some((helper, passphrase, node)) => {
            crate::runs::sidecar::apply_node_env(&mut cmd, node);
            crate::runs::sidecar::inherit_lease_fds(&mut cmd, &[node]);
            cmd.env("SSH_ASKPASS", helper)
                // The passphrase travels ONLY on this child process's env (SEC-301).
                .env("DEVDY_ASKPASS_PASS", passphrase);
        }
        None => {
            cmd.env("SSH_ASKPASS", "/usr/bin/false")
                .env_remove("DEVDY_ASKPASS_PASS");
        }
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // A dropped (timed out / aborted) add must not outlive the node lease.
        .kill_on_drop(true);
    cmd
}

/// Resolve the devdy-askpass helper next to the sidecar shims. Mirrors
/// `resolve_shim_dir` resolution order: DEVDY_SHIM_DIR → bundled resource dir →
/// dev fallback.
fn resolve_askpass(app: &AppHandle) -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Ok(p) = std::env::var("DEVDY_SHIM_DIR") {
        let cand = PathBuf::from(p).join("devdy-askpass");
        if cand.exists() {
            return Some(cand);
        }
    }
    if let Ok(res) = app.path().resource_dir() {
        let cand = res.join("sidecar-proxy").join("devdy-askpass");
        if cand.exists() {
            return Some(cand);
        }
    }
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("sidecar-proxy")
        .join("devdy-askpass");
    if dev.exists() {
        Some(dev)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(cmd: &Command, k: &str) -> Option<String> {
        cmd.as_std()
            .get_envs()
            .find(|(n, _)| *n == std::ffi::OsStr::new(k))
            .and_then(|(_, v)| v)
            .map(|v| v.to_string_lossy().into_owned())
    }

    #[test]
    fn ssh_add_reads_the_key_from_stdin_and_hands_askpass_the_managed_node() {
        use crate::engines::{manifest, Engine, EngineLease};
        let node = EngineLease::from_spec(
            Engine::Node,
            manifest::spec(Engine::Node),
            PathBuf::from("/e/node/26.15.0"),
            None,
        );
        let cmd = ssh_add_command(
            std::path::Path::new("/tmp/agent.sock"),
            Some((std::path::Path::new("/r/devdy-askpass"), "pw", &node)),
            Some(30),
        );
        // The key comes on stdin (`-`), never a path on argv.
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["-t", "30", "-"]);
        assert_eq!(
            env_of(&cmd, "DEVDY_NODE_BIN").as_deref(),
            Some(node.bin.to_str().unwrap())
        );
        assert_eq!(
            env_of(&cmd, "SSH_ASKPASS").as_deref(),
            Some("/r/devdy-askpass")
        );
        assert_eq!(
            env_of(&cmd, "SSH_ASKPASS_REQUIRE").as_deref(),
            Some("force")
        );
        assert_eq!(env_of(&cmd, "DEVDY_ASKPASS_PASS").as_deref(), Some("pw"));
        assert_eq!(
            env_of(&cmd, "SSH_AUTH_SOCK").as_deref(),
            Some("/tmp/agent.sock")
        );
    }

    #[test]
    fn ssh_add_without_a_passphrase_never_prompts() {
        let cmd = ssh_add_command(std::path::Path::new("/tmp/agent.sock"), None, None);
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["-"]);
        assert_eq!(
            env_of(&cmd, "SSH_ASKPASS").as_deref(),
            Some("/usr/bin/false")
        );
        assert_eq!(
            env_of(&cmd, "SSH_ASKPASS_REQUIRE").as_deref(),
            Some("force")
        );
        assert_eq!(env_of(&cmd, "DEVDY_ASKPASS_PASS"), None);
    }

    /// The real `ssh-add -` path: a key fed over stdin lands in an agent, which then reports
    /// its public half (what a legacy PEM key's `.pub` is derived from).
    #[tokio::test]
    async fn a_key_fed_over_stdin_loads_into_an_agent() {
        let dir = PathBuf::from(format!(
            "/tmp/dvk-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (private, public) =
            crate::ssh_keys::tests::keygen(&dir, "k", "rsa", Some("2048"), "", &["-m", "PEM"]);
        std::fs::remove_file(dir.join("k")).unwrap();
        let sock = dir.join("a.sock");
        let pid = spawn_agent(&sock).await.expect("ssh-agent");
        let mut cmd = ssh_add_command(&sock, None, Some(30));
        assert!(run_ssh_add(&mut cmd, &private).await);
        let keys = agent_public_keys(&sock).await;
        assert_eq!(
            keys,
            vec![crate::ssh_keys::normalize_public_key(&public).unwrap()]
        );
        // A passphrase-protected key without a passphrase fails at once (no prompt, no hang).
        let (locked, _) =
            crate::ssh_keys::tests::keygen(&dir, "l", "ed25519", None, "secret-pw", &[]);
        let mut cmd = ssh_add_command(&sock, None, None);
        assert!(!run_ssh_add(&mut cmd, &locked).await);
        unsafe {
            libc::kill(pid as i32, libc::SIGTERM);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn key_server(alias: &str, host: &str, path: Option<&str>, _has_pass: bool) -> MappedServer {
        MappedServer {
            alias: alias.to_string(),
            id_alias: None,
            host: host.to_string(),
            port: 22,
            username: "deploy".to_string(),
            auth_method: "key".to_string(),
            identity_file: path.map(str::to_string),
        }
    }

    fn agent_server(alias: &str, host: &str) -> MappedServer {
        MappedServer {
            alias: alias.to_string(),
            id_alias: None,
            host: host.to_string(),
            port: 2222,
            username: "root".to_string(),
            auth_method: "agent".to_string(),
            identity_file: None,
        }
    }

    // ---- AC-303: config renders the right fields, isolates unmapped servers ----

    #[test]
    fn paths_with_spaces_are_quoted() {
        let s = key_server(
            "s1",
            "h",
            Some("/Users/u/Library/Application Support/k"),
            false,
        );
        let cfg = build_ssh_config(
            &[s],
            None,
            Some("/Users/u/Library/Application Support/agent.sock"),
        );
        assert!(cfg.contains("    IdentityFile \"/Users/u/Library/Application Support/k\"\n"));
        assert!(
            cfg.contains("    IdentityAgent \"/Users/u/Library/Application Support/agent.sock\"\n")
        );
    }

    #[test]
    fn build_ssh_config_two_blocks_with_and_without_identity_file() {
        // S1 key+path, S2 agent — mirrors the AC-303 scenario.
        let servers = vec![
            key_server("s1", "203.0.113.10", Some("/home/u/.ssh/id_ed25519"), true),
            agent_server("s2", "198.51.100.5"),
        ];
        let cfg = build_ssh_config(&servers, None, None);

        // Exactly two Host blocks.
        assert_eq!(cfg.matches("Host ").count(), 2);
        assert!(cfg.contains("Host s1\n"));
        assert!(cfg.contains("Host s2\n"));
        // S1 carries the IdentityFile; S2 (agent) does not.
        assert!(cfg.contains("    IdentityFile /home/u/.ssh/id_ed25519\n"));
        assert_eq!(cfg.matches("IdentityFile ").count(), 1);
        // Both carry the non-interactive hardening.
        assert_eq!(cfg.matches("BatchMode yes").count(), 2);
        assert_eq!(cfg.matches("StrictHostKeyChecking accept-new").count(), 2);
        assert_eq!(cfg.matches("IdentitiesOnly yes").count(), 2);
        // Connection fields.
        assert!(cfg.contains("HostName 203.0.113.10"));
        assert!(cfg.contains("HostName 198.51.100.5"));
        assert!(cfg.contains("User deploy"));
        assert!(cfg.contains("User root"));
        assert!(cfg.contains("Port 22"));
        assert!(cfg.contains("Port 2222"));
        // A server not in the list never appears (BR-301 isolation).
        assert!(!cfg.contains("Host s3"));
    }

    #[test]
    fn build_ssh_config_key_without_path_omits_identity_file() {
        // auth_method="key" but no path → still a valid block, no IdentityFile.
        let servers = vec![key_server("s1", "h", None, false)];
        let cfg = build_ssh_config(&servers, None, None);
        assert!(cfg.contains("Host s1\n"));
        assert!(!cfg.contains("IdentityFile"));
    }

    #[test]
    fn build_ssh_config_points_key_hosts_at_the_runs_pub_file_and_the_per_run_agent() {
        let mut s = key_server(
            "web",
            "203.0.113.10",
            Some("/run/ssh-runs/r1/web.pub"),
            false,
        );
        s.id_alias = id_alias("0b7e4c1a-3c2d-4f51-9a0e-6f1d2c3b4a59");
        let cfg = build_ssh_config(&[s], None, Some("/run/ssh-runs/r1/agent.sock"));
        assert!(cfg.contains("Host web devdy-0b7e4c1a-3c2d-4f51-9a0e-6f1d2c3b4a59\n"));
        assert!(cfg.contains("    IdentityFile /run/ssh-runs/r1/web.pub\n"));
        assert!(cfg.contains("    IdentitiesOnly yes\n"));
        assert!(cfg.contains("    IdentityAgent /run/ssh-runs/r1/agent.sock\n"));
        assert!(!cfg.contains("PRIVATE KEY"));
    }

    #[test]
    fn id_alias_only_for_ids_safe_in_ssh_config() {
        assert_eq!(
            id_alias("abc-123_x.y").as_deref(),
            Some("devdy-abc-123_x.y")
        );
        assert_eq!(id_alias(""), None);
        assert_eq!(id_alias("a b"), None);
        assert_eq!(id_alias("a*"), None);
        assert_eq!(id_alias(&"a".repeat(65)), None);
    }

    #[test]
    fn build_ssh_config_empty_is_noop() {
        // AC-305: no servers → empty config (caller writes nothing).
        assert_eq!(build_ssh_config(&[], None, None), "");
    }

    #[test]
    fn build_ssh_config_never_contains_passphrase() {
        // SEC-301 / AC-306: MappedServer has no passphrase field, so a
        // passphrase-shaped token can never appear in the rendered config.
        let servers = vec![
            key_server("s1", "h1", Some("/k1"), true),
            agent_server("s2", "h2"),
        ];
        let cfg = build_ssh_config(&servers, Some("/run/user.sock"), Some("/run/per-run.sock"));
        assert!(!cfg.to_lowercase().contains("passphrase"));
        assert!(!cfg.contains("has_passphrase"));
    }

    // ---- SRS §3.3: per-Host IdentityAgent picks the right agent per auth_method ----

    #[test]
    fn build_ssh_config_agent_host_uses_user_sock_key_host_uses_per_run_sock() {
        // Mixed run: a key-auth server + an agent-auth server. The key Host must
        // pin the per-run agent (holds ssh-add'ed keys); the agent Host must pin
        // the user's OWN agent so it keeps working (SRS §3.3), NOT the empty
        // per-run agent that would shadow it.
        let servers = vec![
            key_server("kx", "203.0.113.10", Some("/home/u/.ssh/id_ed25519"), true),
            agent_server("ax", "198.51.100.5"),
        ];
        let cfg = build_ssh_config(&servers, Some("/run/user.sock"), Some("/run/per-run.sock"));

        // The key Host block pins the per-run agent.
        let kx = cfg.split("Host ax\n").next().unwrap();
        assert!(kx.contains("Host kx\n"));
        assert!(kx.contains("    IdentityAgent /run/per-run.sock\n"));
        assert!(!kx.contains("/run/user.sock"));

        // The agent Host block pins the USER's agent.
        let ax = &cfg[cfg.find("Host ax\n").unwrap()..];
        assert!(ax.contains("    IdentityAgent /run/user.sock\n"));
        assert!(!ax.contains("/run/per-run.sock"));

        // Two IdentityAgent lines total (one per Host), the right sock each.
        assert_eq!(cfg.matches("IdentityAgent").count(), 2);
    }

    #[test]
    fn build_ssh_config_agent_host_without_user_sock_omits_identity_agent() {
        // No ambient user agent → the agent-auth Host emits NO IdentityAgent, so
        // ssh fails cleanly for lack of a key rather than silently against the
        // empty per-run agent that would otherwise shadow the (absent) user one.
        let servers = vec![agent_server("ax", "198.51.100.5")];
        let cfg = build_ssh_config(&servers, None, Some("/run/per-run.sock"));
        assert!(cfg.contains("Host ax\n"));
        assert!(!cfg.contains("IdentityAgent"));
    }

    #[test]
    fn build_ssh_config_key_host_without_per_run_sock_omits_identity_agent() {
        // Agent failed to start (per_run_sock None) → key Host keeps only its
        // IdentityFile (fail-soft fallback), no IdentityAgent line.
        let servers = vec![key_server("kx", "h", Some("/k"), false)];
        let cfg = build_ssh_config(&servers, Some("/run/user.sock"), None);
        assert!(cfg.contains("    IdentityFile /k\n"));
        assert!(!cfg.contains("IdentityAgent"));
    }

    // ---- AC-304: alias slug + uniqueness ----

    #[test]
    fn slugify_alias_is_deterministic_and_lowercased() {
        let mut seen = HashSet::new();
        assert_eq!(slugify_alias("My Server", &mut seen), "my-server");
    }

    #[test]
    fn slugify_alias_dedupes_duplicate_labels() {
        // AC-304: two identical labels → unique aliases with -2 suffix.
        let mut seen = HashSet::new();
        assert_eq!(slugify_alias("My Server", &mut seen), "my-server");
        assert_eq!(slugify_alias("My Server", &mut seen), "my-server-2");
        assert_eq!(slugify_alias("My Server", &mut seen), "my-server-3");
    }

    #[test]
    fn slugify_alias_strips_exotic_chars_and_collapses_dashes() {
        let mut seen = HashSet::new();
        assert_eq!(
            slugify_alias("Prod  Web!!Server", &mut seen),
            "prod-web-server"
        );
        assert_eq!(
            slugify_alias("  leading/trailing  ", &mut seen),
            "leading-trailing"
        );
        // Only a-z0-9- survive.
        assert_eq!(slugify_alias("héllo_wörld", &mut seen), "h-llo-w-rld");
    }

    #[test]
    fn slugify_alias_empty_or_symbol_only_falls_back_to_server() {
        let mut seen = HashSet::new();
        assert_eq!(slugify_alias("", &mut seen), "server");
        assert_eq!(slugify_alias("@@@", &mut seen), "server-2");
    }

    // ---- AC-308 / AC-305: context block ----

    #[test]
    fn run_paths_keep_the_agent_socket_under_the_unix_socket_limit() {
        // The real macOS app data dir; the full-UUID dir made this 114 bytes.
        let base = Path::new("/Users/someusername/Library/Application Support/vn.papay.devdy");
        let run_id = "e828878b-84e6-440b-af5c-85b1a68d838c";
        let (dir, config, sock) = run_paths(base, run_id);
        assert!(sock_path_fits(&sock), "{} bytes", sock.as_os_str().len());
        assert_eq!(dir.file_name().unwrap(), "r-e828878b84e6");
        assert_eq!(config, dir.join("config"));
        // Deterministic: the MCP env and prepare_ssh_access must agree.
        assert_eq!(run_paths(base, run_id).2, sock);
        assert_ne!(
            run_paths(base, "f0000000-0000-4000-8000-000000000000").0,
            dir
        );
        // The old layout would not have fit.
        assert!(!sock_path_fits(&base.join("ssh-runs").join(run_id).join("agent.sock")));
    }

    #[test]
    fn build_ssh_context_empty_is_noop() {
        // AC-305: no servers → empty context (caller appends nothing).
        assert_eq!(build_ssh_context(&[]), "");
    }

    #[test]
    fn build_ssh_context_lists_alias_host_user_and_usage() {
        // AC-308: alias/host/user + the `ssh <alias>` usage hint.
        let servers = vec![
            key_server("web", "203.0.113.10", Some("/k"), true),
            agent_server("db", "198.51.100.5"),
        ];
        let ctx = build_ssh_context(&servers);
        assert!(ctx.contains("`web`"));
        assert!(ctx.contains("`db`"));
        assert!(ctx.contains("203.0.113.10"));
        assert!(ctx.contains("198.51.100.5"));
        assert!(ctx.contains("deploy"));
        assert!(ctx.contains("root"));
        assert!(ctx.contains("ssh <alias>"));
        // Usage example uses the first server's alias.
        assert!(ctx.contains("ssh web"));
    }

    #[test]
    fn build_ssh_context_never_contains_passphrase() {
        // SEC-301 / AC-306.
        let servers = vec![key_server("web", "h", Some("/k"), true)];
        let ctx = build_ssh_context(&servers);
        assert!(!ctx.to_lowercase().contains("passphrase"));
    }

    // ---- ssh-agent pid parsing (orchestration helper) ----

    #[test]
    fn parse_agent_pid_reads_the_pid_line() {
        let out = "SSH_AUTH_SOCK=/tmp/run/agent.sock; export SSH_AUTH_SOCK;\n\
                   SSH_AGENT_PID=45231; export SSH_AGENT_PID;\n\
                   echo Agent pid 45231;\n";
        assert_eq!(parse_agent_pid(out), Some(45231));
    }

    #[test]
    fn parse_agent_pid_none_when_absent() {
        assert_eq!(parse_agent_pid("no pid here\n"), None);
    }

    // ---- mapped_servers_for_project: isolation + empty (BR-301 / AC-305) ----

    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_db() -> Db {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .expect("mem db");
        sqlx::query(
            "CREATE TABLE servers (id TEXT PRIMARY KEY, label TEXT, host TEXT, port INTEGER, \
             username TEXT, auth_method TEXT, private_key_path TEXT, key_storage TEXT, public_key TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("CREATE TABLE project_servers (project_id TEXT, server_id TEXT, role TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    #[tokio::test]
    async fn mapped_servers_empty_when_project_maps_none() {
        // AC-305: no mapping → empty list → context is empty (no-op).
        let db = mem_db().await;
        let list = mapped_servers_for_project(&db, "p1").await.unwrap();
        assert!(list.is_empty());
        assert_eq!(build_project_ssh_context(&db, "p1").await, "");
    }

    #[tokio::test]
    async fn mapped_servers_isolated_to_project() {
        // BR-301 / SEC-302: only this project's servers are returned.
        let db = mem_db().await;
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path) \
             VALUES ('s1','Web','h1',22,'deploy','key','/k'), \
                    ('s2','Other','h2',22,'root','agent',NULL)",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO project_servers (project_id, server_id, role) VALUES ('p1','s1','production')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO project_servers (project_id, server_id, role) VALUES ('p2','s2','production')")
            .execute(&db)
            .await
            .unwrap();

        let list = mapped_servers_for_project(&db, "p1").await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].server.alias, "web");
        assert_eq!(list[0].server.host, "h1");
        // The other project's server never leaks into the context.
        let ctx = build_project_ssh_context(&db, "p1").await;
        assert!(ctx.contains("`web`"));
        assert!(!ctx.contains("h2"));
    }

    #[tokio::test]
    async fn mapped_servers_dedupes_multi_role_mapping() {
        // A server mapped under two roles yields one Host entry (one alias).
        let db = mem_db().await;
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path) \
             VALUES ('s1','Web','h1',22,'deploy','key','/k')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO project_servers (project_id, server_id, role) VALUES ('p1','s1','production'),('p1','s1','staging')")
            .execute(&db)
            .await
            .unwrap();
        let list = mapped_servers_for_project(&db, "p1").await.unwrap();
        assert_eq!(
            list.len(),
            1,
            "multi-role mapping must de-dupe to one server"
        );
    }
}
