//! The Cloudflare env source shared by Rust (E1, E2) and the `wrangler` shim
//! (E3): `sidecar-proxy/cloudflare-env.json`, compiled in. Nothing about it is
//! read from the environment — an agent can set env per command, so a list
//! steered by env could be switched off.
//!
//! - E1 (Devdy's own wrangler: login / logout / `auth token --json` / whoami /
//!   `--version`): cleared env + PATH + `HOME`/`XDG_CONFIG_HOME` = account dir +
//!   pin + `WRANGLER_LOG=error` ([`e1_env`]).
//! - E2 (every run sidecar, setup command, git hook): strip + pin + sentinel
//!   `CLOUDFLARE_API_TOKEN` ([`sidecar_env_ops`]).
//! - E3 (the shim's wrangler child): done by `sidecar-proxy/shim.mjs`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use serde::Deserialize;

/// The bundled file, byte for byte what the shim reads next to itself.
pub const CLOUDFLARE_ENV_JSON: &str = include_str!("../../../sidecar-proxy/cloudflare-env.json");

#[derive(Debug, Deserialize)]
pub struct CloudflareEnvSpec {
    pub strip_prefixes: Vec<String>,
    pub strip_exact: Vec<String>,
    pub pin: BTreeMap<String, String>,
    pub sentinel_token: String,
}

/// The parsed bundled spec. The file is compiled in and covered by tests, so a
/// parse failure is a build defect.
pub fn spec() -> &'static CloudflareEnvSpec {
    static SPEC: OnceLock<CloudflareEnvSpec> = OnceLock::new();
    SPEC.get_or_init(|| {
        serde_json::from_str(CLOUDFLARE_ENV_JSON)
            .expect("sidecar-proxy/cloudflare-env.json is valid")
    })
}

/// Env var wrangler takes its API token from (and the sentinel's slot).
pub const API_TOKEN_ENV: &str = "CLOUDFLARE_API_TOKEN";

/// Keys of `strip_exact` that E2 keeps: they shape every process of the run
/// (corporate proxy / CA, the agent's own Docker), not just wrangler, and E2
/// carries no Cloudflare credential they could leak (only the sentinel). The
/// shim strips them for the token-carrying wrangler child (E3).
pub const E2_KEEP: &[&str] = &[
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "NO_PROXY",
    "no_proxy",
    "NODE_OPTIONS",
    "NODE_EXTRA_CA_CERTS",
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "NODE_DEBUG",
    "DEBUG",
    "DOCKER_HOST",
];

/// Does the shared source strip `key` (prefix or exact match)?
pub fn should_strip(key: &str) -> bool {
    let s = spec();
    s.strip_prefixes.iter().any(|p| key.starts_with(p.as_str()))
        || s.strip_exact.iter().any(|e| e == key)
}

/// One env edit for a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvOp {
    Remove(String),
    Set(String, String),
}

/// E2: the env edits a run's sidecar (and setup command / git hook) gets, given
/// the keys it would otherwise inherit. Removes every Cloudflare / wrangler key
/// of the shared source (except [`E2_KEEP`]), then pins the safe values and the
/// sentinel token: a wrangler reached around the shim (`npx wrangler`, an
/// absolute path) authenticates with the sentinel — env credentials win over
/// wrangler's on-disk OAuth state, and a non-empty value cannot be filled in
/// by a project `.env` — so it gets a 401 instead of the user's global login.
pub fn sidecar_env_ops<'a>(inherited_keys: impl IntoIterator<Item = &'a str>) -> Vec<EnvOp> {
    let s = spec();
    let mut removed: Vec<String> = inherited_keys
        .into_iter()
        .filter(|k| should_strip(k) && !E2_KEEP.contains(k))
        .filter(|k| !s.pin.contains_key(*k) && *k != API_TOKEN_ENV)
        .map(str::to_string)
        .collect();
    removed.sort();
    removed.dedup();
    let mut ops: Vec<EnvOp> = removed.into_iter().map(EnvOp::Remove).collect();
    for (k, v) in &s.pin {
        ops.push(EnvOp::Set(k.clone(), v.clone()));
    }
    ops.push(EnvOp::Set(
        API_TOKEN_ENV.to_string(),
        s.sentinel_token.clone(),
    ));
    ops
}

/// E1: the complete env (the command's env is cleared first) for a wrangler
/// Devdy runs against account dir `dir`. `HOME` and `XDG_CONFIG_HOME` both point
/// at `dir` (with `dir/.wrangler` present wrangler only ever uses that), the
/// shared pins apply (keyring off, official endpoints, no debug log file), and
/// logging is limited to errors so stdout stays parseable JSON.
pub fn e1_env(dir: &Path, path: &str) -> Vec<(String, String)> {
    let d = dir.to_string_lossy().into_owned();
    let mut env: Vec<(String, String)> = vec![
        ("PATH".into(), path.to_string()),
        ("HOME".into(), d.clone()),
        ("XDG_CONFIG_HOME".into(), d),
        ("WRANGLER_LOG".into(), "error".into()),
        ("WRANGLER_HIDE_BANNER".into(), "true".into()),
        ("CLOUDFLARE_CF_FETCH_ENABLED".into(), "false".into()),
        ("NO_COLOR".into(), "1".into()),
    ];
    for key in ["TMPDIR", "LANG"] {
        if let Ok(v) = std::env::var(key) {
            env.push((key.to_string(), v));
        }
    }
    for (k, v) in &spec().pin {
        env.push((k.clone(), v.clone()));
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_spec_parses_and_matches_the_contract() {
        let s = spec();
        assert_eq!(
            s.strip_prefixes,
            ["CLOUDFLARE_", "CF_", "WRANGLER_", "MINIFLARE_", "SENTRY_"]
        );
        for k in ["NODE_OPTIONS", "HTTPS_PROXY", "TUNNEL_TOKEN", "DOTENV_KEY"] {
            assert!(s.strip_exact.iter().any(|e| e == k), "{k}");
        }
        assert_eq!(s.pin["CLOUDFLARE_AUTH_USE_KEYRING"], "false");
        assert_eq!(
            s.pin["CLOUDFLARE_API_BASE_URL"],
            "https://api.cloudflare.com/client/v4"
        );
        assert_eq!(s.pin["WRANGLER_WRITE_LOGS"], "false");
        assert_eq!(s.sentinel_token, "devdy-blocked:use-the-wrangler-command");
        // Every pinned value is non-empty: an empty one could be filled by a `.env`.
        assert!(s.pin.values().all(|v| !v.trim().is_empty()));
        // The file on disk (what the shim reads) is the compiled-in one.
        let on_disk = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../sidecar-proxy/cloudflare-env.json"),
        )
        .unwrap();
        assert_eq!(on_disk, CLOUDFLARE_ENV_JSON);
    }

    #[test]
    fn e2_keep_is_a_subset_of_strip_exact() {
        for k in E2_KEEP {
            assert!(
                spec().strip_exact.iter().any(|e| e == k),
                "{k} not in strip_exact"
            );
        }
    }

    /// Invariant 1: no real Cloudflare credential survives into a sidecar; the
    /// sentinel and every pin are set.
    #[test]
    fn sidecar_ops_strip_credentials_and_set_sentinel() {
        let inherited = [
            "PATH",
            "HOME",
            "CLOUDFLARE_API_TOKEN",
            "CF_API_TOKEN",
            "CLOUDFLARE_API_KEY",
            "CLOUDFLARE_EMAIL",
            "CF_API_KEY",
            "CLOUDFLARE_ACCOUNT_ID",
            "CLOUDFLARE_API_BASE_URL",
            "CLOUDFLARE_API_HEADERS",
            "WRANGLER_CF_AUTHORIZATION_TOKEN",
            "WRANGLER_LOG_PATH",
            "MINIFLARE_WORKERD_PATH",
            "SENTRY_DSN",
            "TUNNEL_TOKEN",
            "DOTENV_KEY",
            "CLOUDFLARED_PATH",
            "HTTPS_PROXY",
            "NODE_EXTRA_CA_CERTS",
        ];
        let ops = sidecar_env_ops(inherited);
        let removed: Vec<&str> = ops
            .iter()
            .filter_map(|o| match o {
                EnvOp::Remove(k) => Some(k.as_str()),
                _ => None,
            })
            .collect();
        let set: BTreeMap<&str, &str> = ops
            .iter()
            .filter_map(|o| match o {
                EnvOp::Set(k, v) => Some((k.as_str(), v.as_str())),
                _ => None,
            })
            .collect();
        for k in [
            "CF_API_TOKEN",
            "CLOUDFLARE_API_KEY",
            "CLOUDFLARE_EMAIL",
            "CF_API_KEY",
            "CLOUDFLARE_ACCOUNT_ID",
            "CLOUDFLARE_API_HEADERS",
            "WRANGLER_CF_AUTHORIZATION_TOKEN",
            "WRANGLER_LOG_PATH",
            "MINIFLARE_WORKERD_PATH",
            "SENTRY_DSN",
            "TUNNEL_TOKEN",
            "DOTENV_KEY",
            "CLOUDFLARED_PATH",
        ] {
            assert!(removed.contains(&k), "{k} must be removed");
        }
        for k in ["PATH", "HOME", "HTTPS_PROXY", "NODE_EXTRA_CA_CERTS"] {
            assert!(!removed.contains(&k), "{k} must be kept");
        }
        assert_eq!(set[API_TOKEN_ENV], spec().sentinel_token);
        for (k, v) in &spec().pin {
            assert_eq!(set.get(k.as_str()), Some(&v.as_str()), "{k} pinned");
        }
        // Applying the ops leaves only the sentinel as a Cloudflare credential.
        let mut env: BTreeMap<String, String> = inherited
            .iter()
            .map(|k| (k.to_string(), "REAL-SECRET".to_string()))
            .collect();
        for op in &ops {
            match op {
                EnvOp::Remove(k) => {
                    env.remove(k);
                }
                EnvOp::Set(k, v) => {
                    env.insert(k.clone(), v.clone());
                }
            }
        }
        for (k, v) in &env {
            if should_strip(k) && !E2_KEEP.contains(&k.as_str()) {
                assert_ne!(v, "REAL-SECRET", "{k} leaked");
            }
        }
    }

    #[test]
    fn e1_env_isolates_config_dir_and_pins() {
        let env: BTreeMap<String, String> = e1_env(Path::new("/acct/D"), "/usr/bin:/bin")
            .into_iter()
            .collect();
        assert_eq!(env["HOME"], "/acct/D");
        assert_eq!(env["XDG_CONFIG_HOME"], "/acct/D");
        assert_eq!(env["PATH"], "/usr/bin:/bin");
        assert_eq!(env["WRANGLER_LOG"], "error");
        assert_eq!(env["CLOUDFLARE_AUTH_USE_KEYRING"], "false");
        assert_eq!(
            env["WRANGLER_TOKEN_URL"],
            "https://dash.cloudflare.com/oauth2/token"
        );
        assert!(!env.contains_key(API_TOKEN_ENV), "E1 never carries a token");
        assert!(!env.contains_key("NODE_OPTIONS") && !env.contains_key("HTTPS_PROXY"));
    }
}
