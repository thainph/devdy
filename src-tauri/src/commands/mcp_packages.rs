//! Direct launch for `npx`-based stdio MCP servers.
//!
//! A server configured as `npx [-y] <pkg>[@ver] …` costs every run an extra
//! `npm exec` wrapper process (~90–120 MB RSS) that does nothing but sit between
//! the engine and the real server for the whole session, and `@latest` makes npm
//! hit the registry on every spawn. Devdy instead installs the package once into
//! `<app data>/mcp-packages/<spec>/` and launches its bin directly.
//!
//! Never blocks or breaks a run: when the package isn't installed yet the
//! original `npx` command is used unchanged and an install starts in the
//! background, so the NEXT run gets the direct launch. Floating specs (no
//! version, a dist-tag like `latest`, or a range) are re-installed in the
//! background once the install is older than `REFRESH_AFTER`; the current
//! install keeps being used meanwhile. Anything this module doesn't fully
//! understand (unknown npx flags, `-p`, git/path specs) is left to `npx`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

/// Re-install a floating spec in the background once its install is this old.
const REFRESH_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Written after a successful install; its mtime is the install time.
const MARKER: &str = ".devdy-installed";

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Specs with an install in flight, so concurrent runs don't race npm.
static INSTALLING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// Specs whose last install attempt failed (cleared when one starts again).
static FAILED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// Install state of a package spec (see [`ensure_package`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageState {
    Installed,
    Installing,
    /// The last install failed; not retried until asked to.
    Failed,
    /// No install root (not set up) or not an installable spec.
    Unavailable,
}

/// State of the exact npx `spec` (e.g. `@playwright/mcp@0.0.88`), starting its
/// background install when it is missing. A failed install is only retried
/// with `retry_failed` (an explicit user action), so polling a status doesn't
/// loop npm.
pub fn ensure_package(spec: &str, retry_failed: bool) -> PackageState {
    let Some(call) = parse_npx("npx", &[spec.to_string()]) else {
        return PackageState::Unavailable;
    };
    let Some(root) = ROOT.get() else {
        return PackageState::Unavailable;
    };
    let dir = install_dir(root, &call.spec);
    let installed = installed_bin(&dir, &call).is_some();
    let installing = INSTALLING
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .contains(&call.spec);
    let failed = FAILED
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .contains(&call.spec);
    let state = package_state(installed, installing, failed && !retry_failed);
    if state == PackageState::Installing && !installing {
        schedule_install(call.spec, dir, String::new());
    }
    state
}

fn package_state(installed: bool, installing: bool, failed: bool) -> PackageState {
    if installed {
        PackageState::Installed
    } else if installing || !failed {
        PackageState::Installing
    } else {
        PackageState::Failed
    }
}

/// Set once at startup to `<app data>/mcp-packages`.
pub fn set_root(dir: PathBuf) {
    let _ = ROOT.set(dir);
}

/// An `npx` invocation this module can launch directly.
#[derive(Debug, PartialEq, Eq)]
struct NpxCall {
    /// Package spec as written, e.g. `@playwright/mcp@latest`.
    spec: String,
    /// Package name without the version, e.g. `@playwright/mcp`.
    name: String,
    /// Whether the spec can resolve to a newer version over time.
    floating: bool,
    /// Arguments passed through to the package's bin.
    args: Vec<String>,
}

/// Parse `npx` + args into a launchable call. None when the command isn't npx
/// or uses anything beyond `-y`/`--yes`/`-q`/`--quiet`/`--` before the package.
fn parse_npx(command: &str, args: &[String]) -> Option<NpxCall> {
    let file = Path::new(command.trim()).file_name()?.to_str()?;
    if file != "npx" {
        return None;
    }
    let mut it = args.iter();
    let spec = loop {
        let a = it.next()?;
        match a.as_str() {
            "-y" | "--yes" | "-q" | "--quiet" | "--" => continue,
            s if s.starts_with('-') => return None,
            s => break s.to_string(),
        }
    };
    let (name, version) = split_spec(&spec)?;
    let floating = !version.as_deref().is_some_and(is_exact_version);
    Some(NpxCall {
        name: name.to_string(),
        spec,
        floating,
        args: it.cloned().collect(),
    })
}

/// Split `name[@version]` (scoped or not). None for paths, URLs, git specs.
fn split_spec(spec: &str) -> Option<(&str, Option<String>)> {
    if spec.is_empty() || spec.contains(':') || spec.starts_with('.') || spec.starts_with('/') {
        return None;
    }
    let (scope_len, rest) = match spec.strip_prefix('@') {
        Some(r) => {
            let slash = r.find('/')?;
            (slash + 2, &r[slash + 1..])
        }
        None => (0, spec),
    };
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    match rest.find('@') {
        Some(at) => {
            let end = scope_len + at;
            let version = &spec[end + 1..];
            if version.is_empty() {
                return None;
            }
            Some((&spec[..end], Some(version.to_string())))
        }
        None => Some((spec, None)),
    }
}

fn is_exact_version(v: &str) -> bool {
    let core = v.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// The bin `npx <name>` runs, from the installed package.json: a string `bin`
/// is named after the package; a map uses its only entry, else the entry named
/// after the package (as npx does).
fn bin_name(name: &str, manifest: &serde_json::Value) -> Option<String> {
    let unscoped = name.rsplit('/').next().unwrap_or(name);
    match manifest.get("bin")? {
        serde_json::Value::String(_) => Some(unscoped.to_string()),
        serde_json::Value::Object(map) if map.len() == 1 => map.keys().next().cloned(),
        serde_json::Value::Object(map) => map.contains_key(unscoped).then(|| unscoped.to_string()),
        _ => None,
    }
}

/// Install directory for a spec (`/` in scoped names flattened).
fn install_dir(root: &Path, spec: &str) -> PathBuf {
    root.join(spec.replace('/', "+"))
}

/// The installed bin for `call`, if present.
fn installed_bin(dir: &Path, call: &NpxCall) -> Option<PathBuf> {
    if !dir.join(MARKER).exists() {
        return None;
    }
    let manifest_path = dir
        .join("node_modules")
        .join(&call.name)
        .join("package.json");
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(manifest_path).ok()?).ok()?;
    let bin = dir
        .join("node_modules")
        .join(".bin")
        .join(bin_name(&call.name, &manifest)?);
    bin.exists().then_some(bin)
}

fn is_stale(dir: &Path) -> bool {
    std::fs::metadata(dir.join(MARKER))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_none_or(|age| age > REFRESH_AFTER)
}

/// Whether `bin` is a Node script (`#!/usr/bin/env node`, `#!/…/node`).
fn is_node_script(bin: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 128];
    let n = std::fs::File::open(bin)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    let first = String::from_utf8_lossy(&head[..n]);
    let line = first.lines().next().unwrap_or("");
    line.starts_with("#!")
        && line[2..]
            .split_whitespace()
            .any(|w| Path::new(w).file_name().is_some_and(|f| f == "node"))
}

/// The argv to launch `bin`: a Node script runs on `node_bin` explicitly,
/// because the run's PATH deliberately carries no `node` (the managed one stays
/// off PATH, and a user's nvm may only be lazy-loaded in an interactive shell),
/// so its `#!/usr/bin/env node` shebang would fail with "env: node: No such file
/// or directory". Anything else is executed as is.
fn launch_argv(bin: &Path, node_bin: &str, args: Vec<String>) -> (String, Vec<String>) {
    let bin_str = bin.to_string_lossy().into_owned();
    if !node_bin.is_empty() && is_node_script(bin) {
        let mut argv = Vec::with_capacity(args.len() + 1);
        argv.push(bin_str);
        argv.extend(args);
        (node_bin.to_string(), argv)
    } else {
        (bin_str, args)
    }
}

/// `npm` / `npx` of the Node distribution `node_bin` belongs to
/// (`<root>/bin/node` → `<root>/lib/node_modules/npm/bin/<tool>-cli.js`).
/// None when it isn't laid out like the official tarball (e.g. a dev override).
fn npm_cli(node_bin: &Path, tool: &str) -> Option<PathBuf> {
    let root = node_bin.parent()?.parent()?;
    let cli = root
        .join("lib")
        .join("node_modules")
        .join("npm")
        .join("bin")
        .join(format!("{tool}-cli.js"));
    cli.is_file().then_some(cli)
}

/// A bare `node` / `npx` / `npm` stdio command rewritten onto the managed node,
/// so a server configured the usual way works without Node on the user's
/// machine (Devdy keeps its node off PATH; nvm may only load in an interactive
/// shell). Returns `(command, args, needs_node_on_path)`: `npx` / `npm` start
/// children through `#!/usr/bin/env node` shebangs and `sh -c node …` scripts,
/// so that process (only — never the agent's shell) must see node on its PATH
/// (see [`path_with_node`]). An explicit path (`/usr/local/bin/npx`) is the
/// user's choice and is left alone, as is anything else.
pub fn managed_node_argv(
    command: &str,
    args: &[String],
    node_bin: &str,
) -> Option<(String, Vec<String>, bool)> {
    if node_bin.is_empty() {
        return None;
    }
    match command.trim() {
        "node" => Some((node_bin.to_string(), args.to_vec(), false)),
        tool @ ("npx" | "npm") => {
            let cli = npm_cli(Path::new(node_bin), tool)?;
            let mut argv = Vec::with_capacity(args.len() + 1);
            argv.push(cli.to_string_lossy().into_owned());
            argv.extend(args.iter().cloned());
            Some((node_bin.to_string(), argv, true))
        }
        _ => None,
    }
}

/// `path` with the managed node's dir in front, for a Devdy-launched helper
/// process (npm install, an `npx` MCP server) — never for the agent's PATH.
pub fn path_with_node(node_bin: &str, path: &str) -> String {
    let dir = Path::new(node_bin)
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .unwrap_or_default();
    match (dir.is_empty(), path.is_empty()) {
        (true, _) => path.to_string(),
        (false, true) => dir,
        (false, false) => format!("{dir}:{path}"),
    }
}

/// Rewrite an `npx` stdio server to launch its installed bin directly (on
/// `node_bin` when the bin is a Node script). Returns None (keep the configured
/// command) when not applicable or not installed yet; schedules a background
/// install / refresh as needed.
pub fn direct_launch(
    command: &str,
    args: &[String],
    node_bin: &str,
) -> Option<(String, Vec<String>)> {
    let call = parse_npx(command, args)?;
    let root = ROOT.get()?;
    let dir = install_dir(root, &call.spec);
    let bin = installed_bin(&dir, &call);
    if bin.is_none() || (call.floating && is_stale(&dir)) {
        schedule_install(call.spec.clone(), dir, node_bin.to_string());
    }
    let bin = bin?;
    Some(launch_argv(&bin, node_bin, call.args))
}

/// Identity of the installed package a launch path points into (a bin under
/// `<root>/<spec>/…`): the spec dir, each direct dependency's resolved version
/// and the install time. Changes whenever the package is (re)installed, so it
/// can key caches of what the server answers. None outside the install root.
pub fn install_fingerprint(path: &str) -> Option<String> {
    install_fingerprint_in(ROOT.get()?, Path::new(path))
}

fn install_fingerprint_in(root: &Path, path: &Path) -> Option<String> {
    let spec_dir = path.strip_prefix(root).ok()?.components().next()?;
    let dir = root.join(spec_dir);
    let installed_at = std::fs::metadata(dir.join(MARKER))
        .and_then(|m| m.modified())
        .ok()?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("package.json")).ok()?).ok()?;
    let mut versions: Vec<String> = manifest
        .get("dependencies")
        .and_then(|d| d.as_object())
        .map(|deps| {
            deps.keys()
                .map(|name| {
                    let v = std::fs::read_to_string(
                        dir.join("node_modules").join(name).join("package.json"),
                    )
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .and_then(|m| {
                        m.get("version")
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                    format!("{name}@{v}")
                })
                .collect()
        })
        .unwrap_or_default();
    versions.sort();
    Some(format!(
        "{}|{}|{installed_at}",
        spec_dir.as_os_str().to_string_lossy(),
        versions.join(",")
    ))
}

/// Install `spec` into `dir` in the background (once at a time per spec).
/// Failures are logged; runs keep using `npx` until an install succeeds.
fn schedule_install(spec: String, dir: PathBuf, node_bin: String) {
    let installing = INSTALLING.get_or_init(Default::default);
    if !installing.lock().unwrap().insert(spec.clone()) {
        return;
    }
    let failed = FAILED.get_or_init(Default::default);
    failed.lock().unwrap().remove(&spec);
    tokio::spawn(async move {
        let result = install(&spec, &dir, &node_bin).await;
        // Marked failed before leaving the in-flight set, so a status read in
        // between never sees "missing, not installing" and restarts it.
        if result.is_err() {
            failed.lock().unwrap().insert(spec.clone());
        }
        installing.lock().unwrap().remove(&spec);
        match result {
            Ok(()) => tracing::info!(event = "mcp_package_installed", spec = %spec),
            Err(e) => {
                tracing::warn!(event = "mcp_package_install_failed", spec = %spec, error = %e)
            }
        }
    });
}

/// Install into a fresh staging dir, then swap it in, so a run spawning
/// mid-install never sees a half-written tree (it falls back to `npx` during the
/// brief swap). Servers already running keep their open files.
async fn install(spec: &str, dir: &Path, node_bin: &str) -> Result<(), String> {
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let sibling = |tag: &str| {
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        dir.with_file_name(format!("{name}.{tag}-{stamp}"))
    };
    let staging = sibling("staging");
    let result = install_into(spec, &staging, node_bin).await.and_then(|()| {
        let old = sibling("old");
        if dir.exists() {
            std::fs::rename(dir, &old).map_err(|e| e.to_string())?;
        }
        std::fs::rename(&staging, dir).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_dir_all(&old);
        Ok(())
    });
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// `npm install` runs on the managed node (its own npm, node on the install's
/// PATH for lifecycle scripts like `sh -c "node install.js"`), holding a node
/// lease so the version can't be collected mid-install. Falls back to the
/// user's `npm` only when no managed node is available.
async fn install_into(spec: &str, dir: &Path, node_bin: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let lease = crate::runs::sidecar::resolve_engine(crate::engines::Engine::Node).ok();
    let node_bin = lease
        .as_ref()
        .map(|l| l.bin.to_string_lossy().into_owned())
        .unwrap_or_else(|| node_bin.to_string());
    let managed = managed_node_argv("npm", &[], &node_bin);
    let mut cmd = match &managed {
        Some((node, argv, _)) => {
            let mut c = tokio::process::Command::new(node);
            c.args(argv);
            c
        }
        None => tokio::process::Command::new("npm"),
    };
    cmd.arg("install")
        .arg("--prefix")
        .arg(dir)
        .args(["--no-audit", "--no-fund", "--omit=dev", "--loglevel=error"])
        .arg(spec)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    crate::runs::sidecar::augment_command_path(&mut cmd);
    if managed.is_some() {
        let path = crate::runs::sidecar::command_path(&cmd);
        cmd.env("PATH", path_with_node(&node_bin, &path));
    }
    if let Some(l) = &lease {
        crate::runs::sidecar::inherit_lease_fds(&mut cmd, &[l]);
    }
    let out = tokio::time::timeout(Duration::from_secs(300), cmd.output())
        .await
        .map_err(|_| "npm install timed out".to_string())?
        .map_err(|e| format!("npm not runnable: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let last = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("");
        return Err(format!("npm install exited with {}: {}", out.status, last));
    }
    std::fs::write(dir.join(MARKER), spec).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_state_never_reports_a_failed_install_as_in_progress() {
        use PackageState::*;
        assert_eq!(package_state(true, false, true), Installed);
        assert_eq!(package_state(false, true, true), Installing);
        assert_eq!(package_state(false, false, false), Installing);
        assert_eq!(package_state(false, false, true), Failed);
        assert_eq!(ensure_package("./local", false), Unavailable);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_common_npx_forms() {
        let c = parse_npx("npx", &s(&["@playwright/mcp@latest"])).unwrap();
        assert_eq!(c.name, "@playwright/mcp");
        assert!(c.floating);
        assert!(c.args.is_empty());

        let c = parse_npx(
            "/opt/node/bin/npx",
            &s(&["-y", "slack-mcp-server@latest", "--transport", "stdio"]),
        )
        .unwrap();
        assert_eq!(c.spec, "slack-mcp-server@latest");
        assert_eq!(c.name, "slack-mcp-server");
        assert_eq!(c.args, s(&["--transport", "stdio"]));

        let c = parse_npx("npx", &s(&["--yes", "--", "@scope/pkg@1.2.3", "-v"])).unwrap();
        assert_eq!(c.name, "@scope/pkg");
        assert!(!c.floating);
        assert_eq!(c.args, s(&["-v"]));

        let c = parse_npx("npx", &s(&["chrome-devtools-mcp"])).unwrap();
        assert!(c.floating);
        assert!(parse_npx("npx", &s(&["pkg@^1.2.0"])).unwrap().floating);
    }

    #[test]
    fn leaves_unsupported_invocations_to_npx() {
        assert!(parse_npx("node", &s(&["server.js"])).is_none());
        assert!(parse_npx("npx", &s(&[])).is_none());
        assert!(parse_npx("npx", &s(&["-p", "pkg", "bin"])).is_none());
        assert!(parse_npx("npx", &s(&["--package=pkg", "bin"])).is_none());
        assert!(parse_npx("npx", &s(&["github:user/repo"])).is_none());
        assert!(parse_npx("npx", &s(&["./local"])).is_none());
        assert!(parse_npx("npx", &s(&["@scope"])).is_none());
        assert!(parse_npx("npx", &s(&["pkg@"])).is_none());
    }

    #[test]
    fn node_script_bins_run_on_the_given_node() {
        let dir = std::env::temp_dir().join(format!("devdy-mcp-argv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let js = dir.join("cli");
        std::fs::write(&js, "#!/usr/bin/env node\nconsole.log(1)\n").unwrap();
        let (cmd, argv) = launch_argv(&js, "/e/node/bin/node", s(&["--port", "1"]));
        assert_eq!(cmd, "/e/node/bin/node");
        assert_eq!(
            argv,
            vec![
                js.to_string_lossy().into_owned(),
                "--port".into(),
                "1".into()
            ]
        );

        let abs = dir.join("abs");
        std::fs::write(&abs, "#!/usr/local/bin/node --no-warnings\n").unwrap();
        assert_eq!(launch_argv(&abs, "/n", vec![]).0, "/n");

        let sh = dir.join("sh");
        std::fs::write(&sh, "#!/bin/sh\nexec foo\n").unwrap();
        let (cmd, argv) = launch_argv(&sh, "/n", s(&["x"]));
        assert_eq!(cmd, sh.to_string_lossy());
        assert_eq!(argv, s(&["x"]));
        // No node known: keep executing the bin itself.
        assert_eq!(launch_argv(&js, "", vec![]).0, js.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bare_node_tools_run_on_the_managed_node() {
        let root = std::env::temp_dir().join(format!("devdy-node-dist-{}", std::process::id()));
        let bin = root.join("bin");
        let cli = root.join("lib/node_modules/npm/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&cli).unwrap();
        std::fs::write(cli.join("npx-cli.js"), "").unwrap();
        std::fs::write(cli.join("npm-cli.js"), "").unwrap();
        let node = bin.join("node").to_string_lossy().into_owned();

        let (cmd, argv, path) =
            managed_node_argv("npx", &s(&["-y", "pkg@latest", "--x"]), &node).unwrap();
        assert_eq!(cmd, node);
        assert_eq!(argv[0], cli.join("npx-cli.js").to_string_lossy());
        assert_eq!(&argv[1..], &s(&["-y", "pkg@latest", "--x"])[..]);
        assert!(path);
        let (_, argv, _) = managed_node_argv("npm", &s(&["i"]), &node).unwrap();
        assert!(argv[0].ends_with("npm-cli.js"));
        assert_eq!(
            managed_node_argv("node", &s(&["server.js"]), &node),
            Some((node.clone(), s(&["server.js"]), false))
        );
        // An explicit path or another tool is the user's choice.
        assert!(managed_node_argv("/usr/local/bin/npx", &[], &node).is_none());
        assert!(managed_node_argv("uvx", &s(&["mcp"]), &node).is_none());
        assert!(managed_node_argv("npx", &[], "").is_none());
        // A node not laid out like the official tarball: npx stays npx.
        assert!(managed_node_argv("npx", &[], "/elsewhere/node").is_none());

        assert_eq!(
            path_with_node(&node, "/usr/bin"),
            format!("{}:/usr/bin", bin.to_string_lossy())
        );
        assert_eq!(path_with_node(&node, ""), bin.to_string_lossy());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn picks_the_bin_npx_would_run() {
        let one = serde_json::json!({ "bin": { "playwright-mcp": "cli.js" } });
        assert_eq!(
            bin_name("@playwright/mcp", &one).as_deref(),
            Some("playwright-mcp")
        );
        let string = serde_json::json!({ "bin": "index.js" });
        assert_eq!(bin_name("@scope/tool", &string).as_deref(), Some("tool"));
        let many = serde_json::json!({ "bin": { "a": "a.js", "tool": "t.js" } });
        assert_eq!(bin_name("tool", &many).as_deref(), Some("tool"));
        let ambiguous = serde_json::json!({ "bin": { "a": "a.js", "b": "b.js" } });
        assert_eq!(bin_name("tool", &ambiguous), None);
        assert_eq!(bin_name("tool", &serde_json::json!({})), None);
    }

    #[test]
    fn launches_installed_bin_with_passthrough_args() {
        let root = std::env::temp_dir().join(format!("devdy-mcp-pkg-{}", std::process::id()));
        let call = parse_npx("npx", &s(&["-y", "@scope/tool@1.0.0", "--port", "1"])).unwrap();
        let dir = install_dir(&root, &call.spec);
        assert!(dir.ends_with("@scope+tool@1.0.0"));
        assert!(installed_bin(&dir, &call).is_none());

        let pkg = dir.join("node_modules/@scope/tool");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("package.json"), r#"{"bin":{"tool":"cli.js"}}"#).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/.bin")).unwrap();
        std::fs::write(dir.join("node_modules/.bin/tool"), "").unwrap();
        // No marker yet: a half-finished install is not used.
        assert!(installed_bin(&dir, &call).is_none());
        std::fs::write(dir.join(MARKER), &call.spec).unwrap();
        assert_eq!(
            installed_bin(&dir, &call),
            Some(dir.join("node_modules/.bin/tool"))
        );
        assert!(!is_stale(&dir));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_fingerprint_names_the_resolved_version_and_changes_on_reinstall() {
        let root = std::env::temp_dir().join(format!("devdy-fp-{}", std::process::id()));
        let dir = root.join("@x+mcp@latest");
        let pkg = dir.join("node_modules").join("@x").join("mcp");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"dependencies":{"@x/mcp":"^1.2.3"}}"#,
        )
        .unwrap();
        std::fs::write(pkg.join("package.json"), r#"{"version":"1.2.3"}"#).unwrap();
        std::fs::write(dir.join(MARKER), "x").unwrap();
        let bin = dir.join("node_modules").join(".bin").join("mcp");
        let a = install_fingerprint_in(&root, &bin).unwrap();
        assert!(a.starts_with("@x+mcp@latest|@x/mcp@1.2.3|"), "{a}");
        assert_eq!(
            install_fingerprint_in(&root, Path::new("/usr/bin/node")),
            None
        );
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(dir.join(MARKER), "x").unwrap();
        let b = install_fingerprint_in(&root, &bin).unwrap();
        assert_ne!(a, b, "a reinstall changes the fingerprint");
        let _ = std::fs::remove_dir_all(&root);
    }
}
