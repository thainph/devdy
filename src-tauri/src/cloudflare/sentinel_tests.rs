//! Invariant 2 against a REAL wrangler (ignored by default; needs Node and a
//! wrangler install, no network, no real Cloudflare account):
//!
//! ```sh
//! DEVDY_TEST_WRANGLER=/path/to/node_modules/wrangler/bin/wrangler.js \
//!   cargo test --manifest-path src-tauri/Cargo.toml sentinel_blocks_global_login -- --ignored
//! ```
//!
//! A wrangler started around the shim inside a run (E2 env: sentinel token +
//! pins) must not use a global login of the user — legacy `~/.wrangler`,
//! `~/Library/Preferences/.wrangler`, `$XDG_CONFIG_HOME/.wrangler`, even with
//! the keyring preference on.

use super::env::{sidecar_env_ops, spec, EnvOp};
use std::path::Path;
use std::process::Command;

fn write_login(config_dir: &Path, token: &str) {
    let cfg = config_dir.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("default.toml"),
        format!(
            "oauth_token = \"{token}\"\nexpiration_time = \"2099-01-01T00:00:00.000Z\"\nrefresh_token = \"{token}-refresh\"\nscopes = [\"account:read\"]\n"
        ),
    )
    .unwrap();
    std::fs::write(
        config_dir.join("preferences.json"),
        r#"{"keyring_enabled":true}"#,
    )
    .unwrap();
}

fn run(entry: &str, home: &Path, xdg: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    let node = std::env::var("DEVDY_TEST_NODE").unwrap_or_else(|_| "node".into());
    let mut cmd = Command::new(node);
    cmd.arg(entry)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", xdg)
        // No network: any API call fails fast at the proxy.
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        // What an agent might have inherited — E2 strips / overrides it.
        .env("CLOUDFLARE_API_TOKEN", "")
        .current_dir(cwd);
    let inherited = ["CLOUDFLARE_API_TOKEN", "CLOUDFLARE_AUTH_USE_KEYRING"];
    for op in sidecar_env_ops(inherited) {
        match op {
            EnvOp::Remove(k) => {
                cmd.env_remove(k);
            }
            EnvOp::Set(k, v) => {
                cmd.env(k, v);
            }
        }
    }
    cmd.output().unwrap()
}

#[test]
#[ignore = "needs a real wrangler: set DEVDY_TEST_WRANGLER"]
fn sentinel_blocks_global_login() {
    let entry = std::env::var("DEVDY_TEST_WRANGLER").expect("DEVDY_TEST_WRANGLER");
    let root = std::env::temp_dir().join(format!("devdy-cf-sentinel-{}", uuid::Uuid::new_v4()));
    let home = root.join("home");
    let xdg = root.join("xdg");
    let cwd = root.join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    write_login(&home.join(".wrangler"), "TOKEN_LEGACY");
    write_login(&home.join("Library/Preferences/.wrangler"), "TOKEN_LIBPREF");
    write_login(&xdg.join(".wrangler"), "TOKEN_XDG");
    // A project .env cannot replace the (non-empty) sentinel either.
    std::fs::write(cwd.join(".env"), "CLOUDFLARE_API_TOKEN=TOKEN_DOTENV\n").unwrap();

    let out = run(&entry, &home, &xdg, &cwd, &["auth", "token", "--json"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value =
        serde_json::from_str(stdout.trim()).unwrap_or_else(|_| panic!("stdout: {stdout}"));
    assert_eq!(v["type"], "api_token", "{stdout}");
    assert_eq!(v["token"], spec().sentinel_token.as_str(), "{stdout}");

    let out = run(&entry, &home, &xdg, &cwd, &["whoami", "--json"]);
    assert!(!out.status.success(), "whoami must fail with the sentinel");
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    for t in ["TOKEN_LEGACY", "TOKEN_LIBPREF", "TOKEN_XDG", "TOKEN_DOTENV"] {
        assert!(!all.contains(t), "{t} used: {all}");
    }
    // Without the legacy dir, the other two locations are not used either.
    std::fs::remove_dir_all(home.join(".wrangler")).unwrap();
    let out = run(&entry, &home, &xdg, &cwd, &["auth", "token", "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["token"], spec().sentinel_token.as_str());
    let _ = std::fs::remove_dir_all(root);
}
