//! Lazy start for stdio MCP servers.
//!
//! Every run starts every enabled MCP server, though most sessions never call
//! most of them (a playwright server alone is ~86 MB, and the whole tree is
//! respawned whenever the warm pool has expired). An eligible server is wrapped
//! in `sidecar-mcp/lazy.mjs`, which answers `initialize` / `tools/list` / … from
//! a cache recorded by an earlier run and only starts the real server on the
//! first call that needs it (see the script's header).
//!
//! The wrapper is itself a node process (~15–20 MB), so wrapping a small native
//! binary would cost more than it saves: by default only runtimes that are
//! heavy to start (node / npx / bun / deno / python / uv / docker, or a bin
//! installed under `mcp-packages/`) are wrapped. A per-server override
//! (`mcp_servers.lazy`: NULL auto, 1 on, 0 off) wins. HTTP / SSE servers are
//! never wrapped. Of the built-ins, `devdy` (sidecar-mcp, ~60 MB, injected into
//! every run) is always wrapped, its cache keyed by a hash of its own source
//! ([`builtin_cache_file`]).
//!
//! The cache file is named after the server id plus a hash of everything that
//! shapes the server's answers — command, args (Devdy Browser's per-run endpoint
//! and token redacted), env var NAMES (never values) and the installed
//! package's resolved version + install time — so an edit or reinstall starts a
//! fresh cache. Edits and deletes also remove the server's cache files.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static CACHE_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Set once at startup to `<app data>/mcp-lazy-cache`.
pub fn set_cache_root(dir: PathBuf) {
    let _ = CACHE_ROOT.set(dir);
}

pub fn cache_root() -> Option<&'static Path> {
    CACHE_ROOT.get().map(PathBuf::as_path)
}

/// Commands whose server is a heavy runtime (worth a ~15–20 MB wrapper).
fn is_runtime_command(command: &str) -> bool {
    let file = Path::new(command.trim())
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or("");
    matches!(
        file,
        "node"
            | "nodejs"
            | "npx"
            | "npm"
            | "pnpm"
            | "pnpx"
            | "yarn"
            | "bun"
            | "bunx"
            | "deno"
            | "uv"
            | "uvx"
            | "pipx"
            | "docker"
            | "podman"
    ) || file.starts_with("python")
}

/// Whether a server configured with `command` is lazy by default (the UI's
/// "automatic" — the run-time check also counts Devdy's own launch).
pub fn auto_for_command(command: &str) -> bool {
    is_runtime_command(command)
}

/// Whether a server is lazy by default: its configured command is a heavy
/// runtime, or Devdy launches it as a node script / an installed package.
pub fn auto_eligible(command: &str, launched: &str, node_bin: &str) -> bool {
    is_runtime_command(command)
        || (!node_bin.is_empty() && launched == node_bin)
        || crate::commands::mcp_packages::install_fingerprint(launched).is_some()
}

/// The override when set, else [`auto_eligible`].
pub fn is_lazy(override_: Option<bool>, command: &str, launched: &str, node_bin: &str) -> bool {
    override_.unwrap_or_else(|| auto_eligible(command, launched, node_bin))
}

/// What shapes a server's answers (see the module doc). Secret values never
/// enter it: env is passed by name, and `redact` values are replaced in args.
pub struct CacheKey<'a> {
    pub server_id: &'a str,
    pub command: &'a str,
    pub args: &'a [String],
    pub env_names: &'a [String],
    /// The launch Devdy actually runs (after npx / managed-node / browser rewrites).
    pub launched: &'a str,
    pub launched_args: &'a [String],
    /// Per-run values (Devdy Browser endpoint + token) to keep out of the key.
    pub redact: &'a [&'a str],
}

impl CacheKey<'_> {
    pub fn digest(&self) -> String {
        let redact = |a: &str| {
            self.redact
                .iter()
                .filter(|r| !r.is_empty())
                .fold(a.to_string(), |acc, r| acc.replace(r, "<redacted>"))
        };
        let mut env: Vec<&str> = self.env_names.iter().map(String::as_str).collect();
        env.sort_unstable();
        env.dedup();
        let package = std::iter::once(self.launched)
            .chain(self.launched_args.iter().map(String::as_str))
            .find_map(crate::commands::mcp_packages::install_fingerprint)
            .unwrap_or_default();
        let parts = serde_json::json!({
            "v": 1,
            "id": self.server_id,
            "command": self.command,
            "args": self.args.iter().map(|a| redact(a)).collect::<Vec<_>>(),
            "env": env,
            "launched": self.launched,
            "launched_args": self.launched_args.iter().map(|a| redact(a)).collect::<Vec<_>>(),
            "package": package,
        });
        let hash = Sha256::digest(parts.to_string().as_bytes());
        hex::encode(&hash[..12])
    }
}

/// File-name-safe form of a server id (ids are UUIDs; be defensive anyway).
fn safe_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn cache_file(root: &Path, key: &CacheKey<'_>) -> PathBuf {
    root.join(format!("{}-{}.json", safe_id(key.server_id), key.digest()))
}

/// Hash of a bundled server's source: every `.mjs` under `dir` (tests, test
/// fixtures and `node_modules` skipped), by relative path + content. A Devdy
/// update or a dev edit of the server changes it, so its cached `tools/list`
/// can never outlive the code that produced it. None when `dir` is unreadable.
pub fn source_fingerprint(dir: &Path) -> Option<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            if e.file_type()?.is_dir() {
                if name != "node_modules" && name != "test-fixtures" && !name.starts_with('.') {
                    walk(base, &path, out)?;
                }
            } else if name.ends_with(".mjs") && !name.starts_with("test-") {
                let rel = path
                    .strip_prefix(base)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                out.push((rel, path));
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files).ok()?;
    if files.is_empty() {
        return None;
    }
    files.sort();
    let mut h = Sha256::new();
    for (rel, path) in files {
        let body = std::fs::read(&path).ok()?;
        h.update(rel.as_bytes());
        h.update([0u8]);
        h.update((body.len() as u64).to_le_bytes());
        h.update(&body);
    }
    Some(hex::encode(&h.finalize()[..12]))
}

/// Cache file of a built-in server (`name` = "devdy"…) whose code is `script`:
/// keyed by [`source_fingerprint`] of the script's directory. Cache files of
/// older versions of that server are removed when a new one is first used.
/// None (= don't wrap) when the source can't be fingerprinted.
pub fn builtin_cache_file(root: &Path, name: &str, script: &Path) -> Option<PathBuf> {
    let fp = source_fingerprint(script.parent()?)?;
    let prefix = format!("builtin_{}", safe_id(name));
    let file = root.join(format!("{prefix}-{fp}.json"));
    if !file.exists() {
        clear_cache_in(root, &prefix);
    }
    Some(file)
}

/// Remove every cache file of a server (edited, reinstalled, deleted).
pub fn clear_cache(server_id: &str) {
    if let Some(root) = cache_root() {
        clear_cache_in(root, server_id);
    }
}

fn clear_cache_in(root: &Path, server_id: &str) {
    let prefix = format!("{}-", safe_id(server_id));
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Wrap a resolved stdio config (`{type, command, args?, env?}`) in the lazy
/// wrapper. Env is kept as is (the wrapper passes it to the child unchanged).
pub fn wrap(
    cfg: serde_json::Value,
    node_bin: &str,
    script: &Path,
    cache: &Path,
) -> serde_json::Value {
    let Some(command) = cfg.get("command").and_then(|c| c.as_str()) else {
        return cfg;
    };
    let mut args = vec![
        script.to_string_lossy().into_owned(),
        "--cache".to_string(),
        cache.to_string_lossy().into_owned(),
        "--".to_string(),
        command.to_string(),
    ];
    if let Some(a) = cfg.get("args").and_then(|a| a.as_array()) {
        args.extend(a.iter().filter_map(|v| v.as_str().map(str::to_string)));
    }
    let mut out = serde_json::json!({
        "type": "stdio",
        "command": node_bin,
        "args": args,
    });
    if let Some(env) = cfg.get("env") {
        out["env"] = env.clone();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn runtimes_are_lazy_by_default_native_binaries_are_not() {
        for c in [
            "npx",
            "/usr/local/bin/node",
            "bunx",
            "uvx",
            "python3",
            "python3.12",
            "docker",
            "deno",
        ] {
            assert!(auto_eligible(c, c, "/opt/node"), "{c}");
        }
        for c in [
            "devbox-mcp",
            "/usr/local/bin/github-mcp-server",
            "./target/release/srv",
        ] {
            assert!(!auto_eligible(c, c, "/opt/node"), "{c}");
        }
        // An npx package Devdy launches as a node script on the managed node.
        assert!(auto_eligible("npx", "/opt/node", "/opt/node"));
        assert!(!auto_eligible("srv", "srv", ""));
    }

    #[test]
    fn the_override_wins() {
        assert!(!is_lazy(Some(false), "npx", "npx", "/opt/node"));
        assert!(is_lazy(Some(true), "devbox-mcp", "devbox-mcp", "/opt/node"));
        assert!(is_lazy(None, "npx", "npx", "/opt/node"));
        assert!(!is_lazy(None, "devbox-mcp", "devbox-mcp", "/opt/node"));
    }

    fn key<'a>(args: &'a [String], env: &'a [String], redact: &'a [&'a str]) -> CacheKey<'a> {
        CacheKey {
            server_id: "abc-123",
            command: "npx",
            args,
            env_names: env,
            launched: "/opt/node",
            launched_args: args,
            redact,
        }
    }

    #[test]
    fn cache_key_tracks_config_but_not_per_run_secrets() {
        let a = s(&[
            "@playwright/mcp",
            "--cdp-endpoint",
            "http://127.0.0.1:5000/cdp",
            "--cdp-header=X-Devdy-Browser: tok1",
        ]);
        let b = s(&[
            "@playwright/mcp",
            "--cdp-endpoint",
            "http://127.0.0.1:6000/cdp",
            "--cdp-header=X-Devdy-Browser: tok2",
        ]);
        let env = s(&["API_KEY"]);
        let ka = key(&a, &env, &["http://127.0.0.1:5000/cdp", "tok1"]).digest();
        let kb = key(&b, &env, &["http://127.0.0.1:6000/cdp", "tok2"]).digest();
        assert_eq!(ka, kb, "the per-run endpoint/token don't split the cache");

        let other_args = s(&["@playwright/mcp", "--headless"]);
        assert_ne!(
            key(&other_args, &env, &[]).digest(),
            key(&a, &env, &[]).digest()
        );
        let other_env = s(&["API_KEY", "OTHER"]);
        assert_ne!(
            key(&a, &other_env, &[]).digest(),
            key(&a, &env, &[]).digest()
        );
        // Env order / duplicates don't matter.
        let shuffled = s(&["OTHER", "API_KEY", "OTHER"]);
        assert_eq!(
            key(&a, &shuffled, &[]).digest(),
            key(&a, &other_env, &[]).digest()
        );
    }

    #[test]
    fn cache_file_is_named_after_the_server_and_cleared_with_it() {
        let root = std::env::temp_dir().join(format!("devdy-lazy-cache-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let args = s(&["x"]);
        let f = cache_file(&root, &key(&args, &[], &[]));
        assert!(f
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("abc-123-"));
        std::fs::write(&f, "{}").unwrap();
        std::fs::write(root.join("other-1.json"), "{}").unwrap();
        clear_cache_in(&root, "abc-123");
        assert!(!f.exists());
        assert!(root.join("other-1.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn builtin_cache_follows_the_server_source() {
        let base = std::env::temp_dir().join(format!("devdy-lazy-builtin-{}", std::process::id()));
        let src = base.join("sidecar-mcp");
        let root = base.join("cache");
        std::fs::create_dir_all(src.join("lib")).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let script = src.join("main.mjs");
        std::fs::write(&script, "a").unwrap();
        std::fs::write(src.join("lib/x.mjs"), "x").unwrap();
        std::fs::write(src.join("test-y.mjs"), "t").unwrap();

        let f1 = builtin_cache_file(&root, "devdy", &script).unwrap();
        assert!(f1
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("builtin_devdy-"));
        std::fs::write(&f1, "{}").unwrap();
        // Tests don't shape the answers; a stable source keeps the cache.
        std::fs::write(src.join("test-y.mjs"), "changed").unwrap();
        assert_eq!(builtin_cache_file(&root, "devdy", &script).unwrap(), f1);
        assert!(f1.exists());
        // Any source change (here a lib file) → new file, the old one removed.
        std::fs::write(src.join("lib/x.mjs"), "y").unwrap();
        let f2 = builtin_cache_file(&root, "devdy", &script).unwrap();
        assert_ne!(f1, f2);
        assert!(!f1.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn wrap_runs_the_original_command_behind_the_wrapper_with_env_kept() {
        let cfg = serde_json::json!({
            "type": "stdio",
            "command": "/opt/node",
            "args": ["/launch.mjs", "env", "srv", "--", "npx", "-y", "pkg"],
            "env": {"DEVDY_BROKER_SOCK": "/tmp/b.sock"},
        });
        let w = wrap(
            cfg,
            "/opt/node",
            Path::new("/res/lazy.mjs"),
            Path::new("/cache/srv-1.json"),
        );
        assert_eq!(w["command"], "/opt/node");
        assert_eq!(
            w["args"],
            serde_json::json!([
                "/res/lazy.mjs",
                "--cache",
                "/cache/srv-1.json",
                "--",
                "/opt/node",
                "/launch.mjs",
                "env",
                "srv",
                "--",
                "npx",
                "-y",
                "pkg"
            ])
        );
        assert_eq!(w["env"]["DEVDY_BROKER_SOCK"], "/tmp/b.sock");
        let bare = wrap(
            serde_json::json!({"type": "stdio", "command": "uvx"}),
            "/opt/node",
            Path::new("/l.mjs"),
            Path::new("/c.json"),
        );
        assert_eq!(
            bare["args"],
            serde_json::json!(["/l.mjs", "--cache", "/c.json", "--", "uvx"])
        );
        assert!(bare.get("env").is_none());
    }
}
