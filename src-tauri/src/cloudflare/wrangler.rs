//! The Devdy-managed wrangler: one pinned version installed with the managed
//! node into `<app_data>/tools/wrangler/`, together with the exact `dotenv` /
//! `dotenv-expand` versions that wrangler bundles (the shim parses a project's
//! `.env` files with them, so its filtering matches wrangler's own loader).
//!
//! Everything that runs wrangler — Devdy's credential management (E1) and the
//! broker-gated shim (E3) — uses [`resolve_wrangler`]: absolute paths of node
//! and the wrangler entry, never a `wrangler` / `node` found on PATH or in a
//! project's `node_modules`. A project's own wrangler is ignored in v1.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;

use super::env::e1_env;
use crate::cloudflare_sandbox::EMPTY_ENV_FILE;

/// The wrangler version Devdy installs and supports. Raising it means re-running
/// the compatibility suite (plan §4.4).
pub const WRANGLER_PIN: &str = "4.177.0";
/// `dotenv` / `dotenv-expand` bundled by wrangler 4.177.0 for its global `.env`
/// loader (`loadDotEnv`). Source: `wrangler-dist/cli.js` of wrangler@4.177.0 —
/// module banners `.pnpm/dotenv@16.3.1/.../dotenv/lib/main.js` and
/// `.pnpm/dotenv-expand@12.0.2/.../dotenv-expand/lib/main.js`, both imported by
/// `init_dot_env` (`import_main$13 = require_main$4()` → dotenv,
/// `import_main$14 = require_main$2()` → dotenv-expand 12.0.2). The bundle
/// also carries dotenv-expand 13.0.0, which that loader does not use.
pub const DOTENV_PIN: &str = "16.3.1";
pub const DOTENV_EXPAND_PIN: &str = "12.0.2";

/// Error prefix of commands when the managed wrangler is not installed.
pub const CLOUDFLARE_WRANGLER_MISSING: &str = "CLOUDFLARE_WRANGLER_MISSING";

const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

static TOOLS_DIR: OnceLock<PathBuf> = OnceLock::new();

/// `<app_data>/tools/wrangler`.
pub fn tools_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("tools").join("wrangler")
}

/// Record the managed install dir (startup). First call wins.
pub fn init_tools_dir(app_data_dir: &Path) {
    let _ = TOOLS_DIR.set(tools_dir(app_data_dir));
}

pub fn registered_tools_dir() -> Option<&'static Path> {
    TOOLS_DIR.get().map(|p| p.as_path())
}

/// Absolute paths of the managed wrangler and its helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWrangler {
    pub node_path: PathBuf,
    pub entry_js: PathBuf,
    pub version: String,
    pub dotenv_entry: PathBuf,
    pub dotenv_expand_entry: PathBuf,
}

/// Why the managed wrangler cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WranglerUnavailable {
    /// Not installed (or the install is incomplete).
    Missing,
    /// Installed, but not the supported version.
    Unsupported(String),
    /// No managed node to run it on.
    // Only built outside tests: `managed_node()` is stubbed under cfg(test).
    #[cfg_attr(test, allow(dead_code))]
    NoNode(String),
}

impl WranglerUnavailable {
    /// Short, secret-free description.
    pub fn detail(&self) -> String {
        match self {
            WranglerUnavailable::Missing => {
                "the Devdy-managed wrangler is not installed — install it from Devdy → Settings → Cloudflare".into()
            }
            WranglerUnavailable::Unsupported(v) => format!(
                "the Devdy-managed wrangler is version {v}, but only {WRANGLER_PIN} is supported — update it from Devdy → Settings → Cloudflare"
            ),
            WranglerUnavailable::NoNode(e) => format!("no managed Node.js to run wrangler: {e}"),
        }
    }
}

fn package_version(pkg_dir: &Path) -> Option<String> {
    let raw = std::fs::read(pkg_dir.join("package.json")).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    v.get("version")?.as_str().map(str::to_string)
}

/// The file a package's `main` points at (default `index.js`), if it exists.
fn package_main(pkg_dir: &Path) -> Option<PathBuf> {
    let raw = std::fs::read(pkg_dir.join("package.json")).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    let main = v.get("main").and_then(|m| m.as_str()).unwrap_or("index.js");
    let path = pkg_dir.join(main);
    path.is_file().then_some(path)
}

/// The installed wrangler version in `dir` (`node_modules/wrangler`).
pub fn installed_version_in(dir: &Path) -> Option<String> {
    package_version(&dir.join("node_modules").join("wrangler"))
}

/// Resolve the install in `dir` (everything but node). Every path is absolute
/// and exists; every version is the pinned one.
pub fn resolve_install_in(
    dir: &Path,
    node_path: PathBuf,
) -> Result<ResolvedWrangler, WranglerUnavailable> {
    let nm = dir.join("node_modules");
    let version = installed_version_in(dir).ok_or(WranglerUnavailable::Missing)?;
    if version != WRANGLER_PIN {
        return Err(WranglerUnavailable::Unsupported(version));
    }
    let entry_js = nm.join("wrangler").join("bin").join("wrangler.js");
    if !entry_js.is_file() {
        return Err(WranglerUnavailable::Missing);
    }
    for (pkg, pin) in [("dotenv", DOTENV_PIN), ("dotenv-expand", DOTENV_EXPAND_PIN)] {
        match package_version(&nm.join(pkg)) {
            Some(v) if v == pin => {}
            Some(v) => {
                return Err(WranglerUnavailable::Unsupported(format!(
                    "{WRANGLER_PIN} with {pkg} {v}"
                )))
            }
            None => return Err(WranglerUnavailable::Missing),
        }
    }
    let dotenv_entry = package_main(&nm.join("dotenv")).ok_or(WranglerUnavailable::Missing)?;
    let dotenv_expand_entry =
        package_main(&nm.join("dotenv-expand")).ok_or(WranglerUnavailable::Missing)?;
    if !node_path.is_absolute() || !entry_js.is_absolute() {
        return Err(WranglerUnavailable::Missing);
    }
    Ok(ResolvedWrangler {
        node_path,
        entry_js,
        version,
        dotenv_entry,
        dotenv_expand_entry,
    })
}

/// The managed node a wrangler runs on, with the lease keeping that version
/// from being collected while it is held.
fn managed_node() -> Result<(PathBuf, Option<crate::engines::EngineLease>), WranglerUnavailable> {
    #[cfg(test)]
    {
        Ok((PathBuf::from("/devdy-test/node/bin/node"), None))
    }
    #[cfg(not(test))]
    {
        let lease = crate::runs::sidecar::resolve_engine(crate::engines::Engine::Node)
            .map_err(WranglerUnavailable::NoNode)?;
        Ok((lease.bin.clone(), Some(lease)))
    }
}

/// `resolve_wrangler()` of plan §4.4: the managed wrangler, or why it is not
/// usable. Never looks at PATH or a project's `node_modules`.
pub fn resolve_wrangler() -> Result<ResolvedWrangler, WranglerUnavailable> {
    resolve_wrangler_leased().map(|(w, _)| w)
}

/// [`resolve_wrangler`] plus the node lease to hold while wrangler runs.
pub fn resolve_wrangler_leased(
) -> Result<(ResolvedWrangler, Option<crate::engines::EngineLease>), WranglerUnavailable> {
    let dir = registered_tools_dir().ok_or(WranglerUnavailable::Missing)?;
    // Check the install before resolving node (cheap, and the usual failure).
    resolve_install_in(dir, PathBuf::from("/"))?;
    let (node, lease) = managed_node()?;
    Ok((resolve_install_in(dir, node)?, lease))
}

/// `managed_wrangler_status` / `install_managed_wrangler` result.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ManagedWranglerStatus {
    pub installed: bool,
    pub version: Option<String>,
    pub pinned_version: String,
    pub supported: bool,
}

pub fn status_in(dir: &Path) -> ManagedWranglerStatus {
    let version = installed_version_in(dir);
    let supported = resolve_install_in(dir, PathBuf::from("/")).is_ok();
    ManagedWranglerStatus {
        installed: version.is_some(),
        version,
        pinned_version: WRANGLER_PIN.to_string(),
        supported,
    }
}

/// The `npm install` package specs of the managed install.
pub fn install_specs() -> Vec<String> {
    vec![
        format!("wrangler@{WRANGLER_PIN}"),
        format!("dotenv@{DOTENV_PIN}"),
        format!("dotenv-expand@{DOTENV_EXPAND_PIN}"),
    ]
}

/// Install (or update to) the pinned wrangler + dotenv helpers into `dir` with
/// the managed node's npm. Installs into a staging dir, then swaps it in, so a
/// running shim never sees a half-written tree. One install at a time.
pub async fn install_into(dir: &Path) -> Result<ManagedWranglerStatus, String> {
    static INSTALLING: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    let _one = INSTALLING.get_or_init(Default::default).lock().await;

    let lease = crate::runs::sidecar::resolve_engine(crate::engines::Engine::Node)?;
    let node_bin = lease.bin.to_string_lossy().into_owned();
    let (node, npm_argv, _) =
        crate::commands::mcp_packages::managed_node_argv("npm", &[], &node_bin)
            .ok_or_else(|| "the managed Node.js has no bundled npm".to_string())?;
    let parent = dir.parent().ok_or("invalid tools dir")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let staging = parent.join(format!("wrangler.staging-{stamp}"));
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    let mut cmd = tokio::process::Command::new(&node);
    cmd.args(&npm_argv)
        .arg("install")
        .arg("--prefix")
        .arg(&staging)
        .args(install_specs())
        .args([
            "--no-audit",
            "--no-fund",
            "--save-exact",
            "--loglevel=error",
        ])
        .current_dir(&staging)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::runs::sidecar::augment_command_path(&mut cmd);
    let path = crate::runs::sidecar::command_path(&cmd);
    cmd.env(
        "PATH",
        crate::commands::mcp_packages::path_with_node(&node_bin, &path),
    );
    // A user's npm config must not redirect the install (registry / scripts
    // tokens are theirs to set, but the Cloudflare env of the app is not used).
    for (key, _) in std::env::vars_os() {
        if key.to_str().map(super::env::should_strip).unwrap_or(false) {
            cmd.env_remove(key);
        }
    }
    crate::runs::sidecar::inherit_lease_fds(&mut cmd, &[&lease]);
    let out = tokio::time::timeout(INSTALL_TIMEOUT, cmd.output()).await;
    let result = match out {
        Err(_) => Err("installing wrangler timed out".to_string()),
        Ok(Err(e)) => Err(format!("failed to run npm: {e}")),
        Ok(Ok(o)) if !o.status.success() => {
            let stderr = String::from_utf8_lossy(&o.stderr);
            let tail: Vec<&str> = stderr.lines().rev().take(8).collect();
            Err(format!(
                "npm install failed: {}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            ))
        }
        Ok(Ok(_)) => match resolve_install_in(&staging, lease.bin.clone()) {
            Err(e) => Err(format!("installed wrangler is unusable: {}", e.detail())),
            // The staged entry really runs and reports the pinned version (E1
            // env; `--version` reads no config) — checked BEFORE the swap, so
            // a broken install never replaces a working one.
            Ok(w) => {
                let cwd = crate::cloudflare_sandbox::registered_empty_dir()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| staging.clone());
                let _ = std::fs::create_dir_all(&cwd);
                staged_version_ok(&w.node_path, &w.entry_js, &cwd, Some(&lease)).await
            }
        },
    };
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    let old = parent.join(format!("wrangler.old-{stamp}"));
    if dir.exists() {
        std::fs::rename(dir, &old).map_err(|e| e.to_string())?;
    }
    if let Err(e) = std::fs::rename(&staging, dir) {
        let _ = std::fs::rename(&old, dir);
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e.to_string());
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(status_in(dir))
}

/// `wrangler --version` of an install (by its node + entry) reports the pin.
async fn staged_version_ok(
    node: &Path,
    entry_js: &Path,
    cwd: &Path,
    lease: Option<&crate::engines::EngineLease>,
) -> Result<(), String> {
    let out = run_entry(
        node,
        entry_js,
        lease,
        cwd,
        &E1Command::Version,
        Duration::from_secs(60),
    )
    .await?;
    let reported = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.success || reported != WRANGLER_PIN {
        return Err(format!(
            "installed wrangler did not report version {WRANGLER_PIN}"
        ));
    }
    Ok(())
}

// ------------------------------------------------------------- E1 runner --

/// One wrangler invocation Devdy makes for credential management (E1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum E1Command {
    AuthToken,
    Whoami,
    Login { scopes: Option<Vec<String>> },
    Logout,
    Version,
}

/// The argv (after the entry script) of an E1 command against account dir
/// `dir`. `auth token` / `whoami` always carry `--json` (a plain `auth token`
/// writes the token into wrangler's debug log); never `--no-use-keyring` or
/// `auth keyring …` (they can delete the user's own Keychain item) — keyring
/// is kept off with `CLOUDFLARE_AUTH_USE_KEYRING=false` in the env instead.
/// `--env-file <dir>/empty.env` stops wrangler from loading any `.env`.
pub fn e1_args(cmd: &E1Command, dir: &Path) -> Vec<String> {
    let env_file = dir.join(EMPTY_ENV_FILE).to_string_lossy().into_owned();
    let mut args: Vec<String> = match cmd {
        E1Command::AuthToken => vec!["auth".into(), "token".into(), "--json".into()],
        E1Command::Whoami => vec!["whoami".into(), "--json".into()],
        E1Command::Login { scopes } => {
            let mut a = vec!["login".to_string()];
            if let Some(scopes) = scopes.as_ref().filter(|s| !s.is_empty()) {
                a.push("--scopes".into());
                a.extend(scopes.iter().cloned());
            }
            a
        }
        E1Command::Logout => vec!["logout".into()],
        E1Command::Version => return vec!["--version".into()],
    };
    args.push("--env-file".into());
    args.push(env_file);
    args
}

/// The env of an E1 command: the E1 env, except that `--version` runs at
/// `WRANGLER_LOG=log` — wrangler prints its version through `logger.log`, so
/// the E1 default (`error`) leaves stdout empty. (`--json` output goes through
/// `logger.json`, which ignores the level, so the other commands keep `error`.)
pub fn e1_command_env(cmd: &E1Command, dir: &Path, path: &str) -> Vec<(String, String)> {
    let mut env = e1_env(dir, path);
    if *cmd == E1Command::Version {
        for (k, v) in env.iter_mut() {
            if k == "WRANGLER_LOG" {
                *v = "log".into();
            }
        }
    }
    env
}

/// What an E1 wrangler call produced. `stderr` is for classification only and
/// is never forwarded to a run.
#[derive(Debug, Clone, Default)]
pub struct E1Output {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

/// Runs E1 wrangler commands. The broker and the account commands go through
/// this seam so tests can substitute a fake wrangler.
#[async_trait]
pub trait WranglerRunner: Send + Sync {
    async fn run(&self, dir: &Path, cmd: &E1Command, timeout: Duration)
        -> Result<E1Output, String>;
}

/// The real runner: the managed wrangler in the E1 env (cleared env, `HOME` and
/// `XDG_CONFIG_HOME` = account dir, pins), cwd = account dir.
pub struct ManagedRunner;

#[async_trait]
impl WranglerRunner for ManagedRunner {
    async fn run(
        &self,
        dir: &Path,
        cmd: &E1Command,
        timeout: Duration,
    ) -> Result<E1Output, String> {
        let (w, lease) = resolve_wrangler_leased().map_err(|e| match e {
            WranglerUnavailable::Missing => {
                format!("{CLOUDFLARE_WRANGLER_MISSING}: {}", e.detail())
            }
            other => other.detail(),
        })?;
        run_entry(&w.node_path, &w.entry_js, lease.as_ref(), dir, cmd, timeout).await
    }
}

/// Run one E1 command with a given node + wrangler entry (E1 env, cwd `dir`).
async fn run_entry(
    node: &Path,
    entry_js: &Path,
    lease: Option<&crate::engines::EngineLease>,
    dir: &Path,
    cmd: &E1Command,
    timeout: Duration,
) -> Result<E1Output, String> {
    let node_dir = node
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let path = format!("{node_dir}:/usr/bin:/bin:/usr/sbin:/sbin");
    let mut c = tokio::process::Command::new(node);
    c.arg(entry_js)
        .args(e1_args(cmd, dir))
        .env_clear()
        .envs(e1_command_env(cmd, dir, &path))
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(l) = lease {
        crate::runs::sidecar::inherit_lease_fds(&mut c, &[l]);
    }
    let out = match tokio::time::timeout(timeout, c.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => return Err(format!("failed to run wrangler: {e}")),
        Err(_) => return Err(format!("wrangler timed out after {}s", timeout.as_secs())),
    };
    Ok(E1Output {
        success: out.status.success(),
        stdout: out.stdout,
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

#[cfg(test)]
mod staged_version_tests {
    use super::*;

    /// The pre-swap check runs the staged entry: the pinned version passes,
    /// another version or a crashing entry fails (so the old install stays).
    #[tokio::test]
    async fn staged_entry_must_report_the_pin() {
        let Some(node) = std::env::var_os("DEVDY_TEST_NODE")
            .map(PathBuf::from)
            .or_else(|| {
                let out = std::process::Command::new("/bin/sh")
                    .args(["-c", "command -v node"])
                    .output()
                    .ok()?;
                let p = String::from_utf8(out.stdout).ok()?.trim().to_string();
                (!p.is_empty()).then(|| PathBuf::from(p))
            })
        else {
            eprintln!("skipped: no node on PATH");
            return;
        };
        let dir = std::env::temp_dir().join(format!("devdy-staged-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        let good = entry("good.js", &format!("console.log('{WRANGLER_PIN}')"));
        let other = entry("other.js", "console.log('4.0.0')");
        let broken = entry("broken.js", "process.exit(3)");
        assert!(staged_version_ok(&node, &good, &dir, None).await.is_ok());
        assert!(staged_version_ok(&node, &other, &dir, None).await.is_err());
        assert!(staged_version_ok(&node, &broken, &dir, None).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    /// Lay out a fake managed install (pinned versions) in `dir`.
    /// Write `contents` to `path` atomically (temp file + rename), so a reader
    /// running in parallel — another test, another test process sharing the
    /// temp dir — sees the old file or the new one, never an empty one.
    fn write_atomic(path: &Path, contents: &str) {
        let tmp = path.with_file_name(format!(
            ".{}.{}.tmp",
            path.file_name().unwrap().to_string_lossy(),
            uuid::Uuid::new_v4()
        ));
        std::fs::write(&tmp, contents).unwrap();
        std::fs::rename(&tmp, path).unwrap();
    }

    pub fn fake_install(dir: &Path, wrangler_version: &str) {
        let nm = dir.join("node_modules");
        for (pkg, version, main) in [
            ("wrangler", wrangler_version, "wrangler-dist/cli.js"),
            ("dotenv", DOTENV_PIN, "lib/main.js"),
            ("dotenv-expand", DOTENV_EXPAND_PIN, "lib/main.js"),
        ] {
            let p = nm.join(pkg);
            std::fs::create_dir_all(p.join("lib")).unwrap();
            write_atomic(
                &p.join("package.json"),
                &format!(r#"{{"name":"{pkg}","version":"{version}","main":"{main}"}}"#),
            );
            if pkg != "wrangler" {
                write_atomic(&p.join(main), "module.exports = {}");
            }
        }
        std::fs::create_dir_all(nm.join("wrangler").join("bin")).unwrap();
        write_atomic(&nm.join("wrangler").join("bin").join("wrangler.js"), "");
    }

    /// The process-wide test install: `<tmp>/devdy-cf-test-app/tools/wrangler`
    /// at the pinned version, laid out and registered once per process (tests
    /// calling this in parallel must not rewrite files others are reading).
    pub fn registered_fake_install() -> PathBuf {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let app = std::env::temp_dir().join("devdy-cf-test-app");
            fake_install(&tools_dir(&app), WRANGLER_PIN);
            init_tools_dir(&app);
        });
        registered_tools_dir().unwrap().to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::fake_install;
    use super::*;

    fn tmp() -> PathBuf {
        std::env::temp_dir().join(format!("devdy-wr-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn resolves_only_the_pinned_install() {
        let dir = tmp();
        assert_eq!(
            resolve_install_in(&dir, "/n/node".into()),
            Err(WranglerUnavailable::Missing)
        );
        fake_install(&dir, "4.100.0");
        assert_eq!(
            resolve_install_in(&dir, "/n/node".into()),
            Err(WranglerUnavailable::Unsupported("4.100.0".into()))
        );
        assert!(!status_in(&dir).supported);
        assert!(status_in(&dir).installed);
        fake_install(&dir, WRANGLER_PIN);
        let w = resolve_install_in(&dir, "/n/node".into()).unwrap();
        assert_eq!(w.version, WRANGLER_PIN);
        assert!(w
            .entry_js
            .ends_with("node_modules/wrangler/bin/wrangler.js"));
        assert!(w.dotenv_entry.ends_with("node_modules/dotenv/lib/main.js"));
        assert!(w
            .dotenv_expand_entry
            .ends_with("node_modules/dotenv-expand/lib/main.js"));
        assert!(status_in(&dir).supported);
        // Relative node path is refused.
        assert!(resolve_install_in(&dir, "node".into()).is_err());
        // A dotenv of another version is not the bundled parser.
        std::fs::write(
            dir.join("node_modules/dotenv/package.json"),
            r#"{"name":"dotenv","version":"17.0.0","main":"lib/main.js"}"#,
        )
        .unwrap();
        assert!(matches!(
            resolve_install_in(&dir, "/n/node".into()),
            Err(WranglerUnavailable::Unsupported(_))
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn install_specs_are_exact_pins() {
        assert_eq!(
            install_specs(),
            vec!["wrangler@4.177.0", "dotenv@16.3.1", "dotenv-expand@12.0.2"]
        );
    }

    /// Invariant 11: E1 never passes keyring flags; `auth token` / `whoami`
    /// always use `--json`; every command but `--version` loads no `.env`.
    #[test]
    fn e1_args_follow_the_contract() {
        let d = Path::new("/acct/D");
        let all = [
            E1Command::AuthToken,
            E1Command::Whoami,
            E1Command::Login { scopes: None },
            E1Command::Login {
                scopes: Some(vec!["account:read".into(), "user:read".into()]),
            },
            E1Command::Logout,
            E1Command::Version,
        ];
        for c in &all {
            let a = e1_args(c, d);
            assert!(
                !a.iter()
                    .any(|x| x == "--no-use-keyring" || x == "--use-keyring"),
                "{c:?}"
            );
            assert!(
                !(a.first().map(String::as_str) == Some("auth")
                    && a.get(1).map(String::as_str) == Some("keyring"))
            );
            if *c != E1Command::Version {
                let i = a
                    .iter()
                    .position(|x| x == "--env-file")
                    .expect("--env-file");
                assert_eq!(a[i + 1], "/acct/D/empty.env");
            }
        }
        assert_eq!(
            &e1_args(&E1Command::AuthToken, d)[..3],
            ["auth", "token", "--json"]
        );
        assert_eq!(&e1_args(&E1Command::Whoami, d)[..2], ["whoami", "--json"]);
        assert_eq!(
            &e1_args(
                &E1Command::Login {
                    scopes: Some(vec!["a:read".into(), "b:read".into()])
                },
                d
            )[..4],
            ["login", "--scopes", "a:read", "b:read"]
        );
        assert_eq!(e1_args(&E1Command::Login { scopes: None }, d)[0], "login");
        assert!(!e1_args(&E1Command::Login { scopes: None }, d).contains(&"--scopes".to_string()));
        assert_eq!(e1_args(&E1Command::Version, d), ["--version"]);
    }

    /// `--version` prints via `logger.log`: it must not run at `WRANGLER_LOG=error`
    /// (stdout would be empty and the install check would fail).
    #[test]
    fn version_runs_at_log_level() {
        let d = Path::new("/acct/D");
        let level = |c: &E1Command| {
            e1_command_env(c, d, "/usr/bin")
                .into_iter()
                .filter(|(k, _)| k == "WRANGLER_LOG")
                .map(|(_, v)| v)
                .collect::<Vec<_>>()
        };
        assert_eq!(level(&E1Command::Version), ["log"]);
        assert_eq!(level(&E1Command::AuthToken), ["error"]);
        assert_eq!(level(&E1Command::Whoami), ["error"]);
    }
}
