//! wrangler config dirs managed by Devdy (Cloudflare accounts).
//!
//! Every Devdy Cloudflare account is an ISOLATED wrangler config dir `D` at
//! `<app_data>/cloudflare-accounts/<account_id>`. Devdy runs wrangler for it
//! (login / logout / `auth token --json` / whoami) with `HOME=D`,
//! `XDG_CONFIG_HOME=D` and a pre-created `D/.wrangler`: wrangler then reads and
//! writes only `D/.wrangler` (its legacy `$HOME/.wrangler` branch wins whenever
//! that dir exists), never the user's own `~/.wrangler`,
//! `~/Library/Preferences/.wrangler` or `$XDG_CONFIG_HOME/.wrangler`.
//!
//! A run never sees an account dir: the sidecar carries a sentinel
//! `CLOUDFLARE_API_TOKEN`, and the broker-gated `wrangler` shim gets a
//! short-lived access token per call, plus the shared EMPTY dir
//! (`<app_data>/cloudflare-projects/_empty`) as `XDG_CONFIG_HOME`.
//!
//! Limitation (as Azure): `D/.wrangler/config/default.toml` holds the OAuth
//! refresh token in plaintext (0600). Any process of the same OS user that knows
//! the path can read it; the broker gates `wrangler` calls, not the files.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

const CLOUDFLARE_ACCOUNTS_DIR: &str = "cloudflare-accounts";
const CLOUDFLARE_PROJECTS_DIR: &str = "cloudflare-projects";
const EMPTY_DIR: &str = "_empty";
/// wrangler's config dir inside an account dir (its legacy `$HOME/.wrangler`).
pub const WRANGLER_DIR: &str = ".wrangler";
/// Empty dotenv file every Devdy-run wrangler gets as `--env-file`, so no
/// `.env` is ever loaded for credential management.
pub const EMPTY_ENV_FILE: &str = "empty.env";

/// Root of the account dirs, recorded once at startup so the broker (which has
/// no `AppHandle` in unit tests) can locate an account's config dir.
static ACCOUNTS_ROOT: OnceLock<PathBuf> = OnceLock::new();
/// The shared empty dir, recorded at startup with the account root.
static EMPTY_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Record the account root (`<app_data>/cloudflare-accounts`). First call wins.
pub fn init_accounts_root(app_data_dir: &Path) {
    let _ = ACCOUNTS_ROOT.set(accounts_root(app_data_dir));
    let _ = EMPTY_ROOT.set(empty_cloudflare_dir(app_data_dir));
}

/// The account root recorded at startup, if any.
pub fn registered_accounts_root() -> Option<&'static Path> {
    ACCOUNTS_ROOT.get().map(|p| p.as_path())
}

/// The shared empty dir recorded at startup, if any.
pub fn registered_empty_dir() -> Option<&'static Path> {
    EMPTY_ROOT.get().map(|p| p.as_path())
}

pub fn accounts_root(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(CLOUDFLARE_ACCOUNTS_DIR)
}

/// Account ids are Devdy-generated UUIDs; reject anything else so a stray id can
/// never escape the account root via path traversal.
fn is_safe_account_id(account_id: &str) -> bool {
    !account_id.is_empty()
        && account_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `<root>/<account_id>`; `None` for an id that is not a plain identifier.
pub fn account_dir_in(root: &Path, account_id: &str) -> Option<PathBuf> {
    is_safe_account_id(account_id).then(|| root.join(account_id))
}

/// The account's isolated dir: `<app_data>/cloudflare-accounts/<account_id>`.
pub fn account_dir(app_data_dir: &Path, account_id: &str) -> Option<PathBuf> {
    account_dir_in(&accounts_root(app_data_dir), account_id)
}

/// The shared empty dir the shim's wrangler child gets as `XDG_CONFIG_HOME`.
pub fn empty_cloudflare_dir(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(CLOUDFLARE_PROJECTS_DIR).join(EMPTY_DIR)
}

/// Reset the shared `_empty` dir to a fresh, empty state (startup): wrangler
/// writes metrics / preferences into whatever config dir it is given.
pub fn ensure_empty_sandbox(app_data_dir: &Path) {
    let dir = empty_cloudflare_dir(app_data_dir);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = create_private_dir(&dir);
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Create the account dir `D` (0700) with `D/.wrangler` (0700) and an empty
/// `D/empty.env` (0600). Idempotent; an existing session is kept.
pub fn create_account_dir(dir: &Path) -> std::io::Result<()> {
    create_private_dir(dir)?;
    create_private_dir(&dir.join(WRANGLER_DIR))?;
    let env_file = dir.join(EMPTY_ENV_FILE);
    std::fs::write(&env_file, b"")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&env_file, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Remove an account dir (on account deletion / failed creation).
pub fn remove_account_dir(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// wrangler's OAuth state file of the default profile:
/// `D/.wrangler/config/default.toml`.
pub fn auth_config_path(dir: &Path) -> PathBuf {
    dir.join(WRANGLER_DIR).join("config").join("default.toml")
}

/// Parsed `default.toml`, if readable.
pub fn read_auth_config(dir: &Path) -> Option<toml::Table> {
    let text = std::fs::read_to_string(auth_config_path(dir)).ok()?;
    text.parse::<toml::Table>().ok()
}

fn has_str(t: &toml::Table, key: &str) -> bool {
    t.get(key)
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty())
}

/// Cheap, LOCAL "is this dir signed in?" check: `default.toml` holds a refresh
/// token. Never runs wrangler or refreshes; does not prove the token still works.
pub fn is_logged_in(dir: &Path) -> bool {
    read_auth_config(dir).is_some_and(|t| has_str(&t, "refresh_token"))
}

/// Startup: record the account root and reset the shared empty sandbox.
pub fn sync_all(app_data_dir: &Path) {
    init_accounts_root(app_data_dir);
    let _ = create_private_dir(&accounts_root(app_data_dir));
    ensure_empty_sandbox(app_data_dir);
}

/// Per-account lock shared by every account mutation (login, logout, validate,
/// delete…) and the broker's token resolve/refresh: two wrangler processes must
/// never write `default.toml` concurrently (a rotated refresh token would be lost).
pub fn account_lock(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    use std::collections::HashMap;
    static LOCKS: OnceLock<std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        OnceLock::new();
    let map = LOCKS.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard.entry(id.to_string()).or_default().clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_dir_rejects_traversal() {
        let root = Path::new("/tmp/devdy-cf");
        assert_eq!(
            account_dir_in(root, "6f1c-ab_9").as_deref(),
            Some(Path::new("/tmp/devdy-cf/6f1c-ab_9"))
        );
        for bad in ["", "..", "../x", "a/b", "a b", "."] {
            assert!(
                account_dir_in(root, bad).is_none(),
                "id {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn create_account_dir_lays_out_private_wrangler_dir() {
        let dir = std::env::temp_dir().join(format!("devdy-cf-test-{}", uuid::Uuid::new_v4()));
        create_account_dir(&dir).unwrap();
        assert!(dir.join(WRANGLER_DIR).is_dir());
        assert_eq!(std::fs::read(dir.join(EMPTY_ENV_FILE)).unwrap(), b"");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&dir.join(WRANGLER_DIR)), 0o700);
            assert_eq!(mode(&dir.join(EMPTY_ENV_FILE)), 0o600);
        }
        // Idempotent.
        create_account_dir(&dir).unwrap();
        remove_account_dir(&dir);
        assert!(!dir.exists());
    }

    #[test]
    fn is_logged_in_needs_a_refresh_token() {
        let dir = std::env::temp_dir().join(format!("devdy-cf-test-{}", uuid::Uuid::new_v4()));
        create_account_dir(&dir).unwrap();
        assert!(!is_logged_in(&dir), "no config");
        let cfg = auth_config_path(&dir);
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &cfg,
            "oauth_token = \"a\"\nexpiration_time = \"2099-01-01T00:00:00.000Z\"\n",
        )
        .unwrap();
        assert!(!is_logged_in(&dir), "no refresh token");
        std::fs::write(&cfg, "oauth_token = \"a\"\nrefresh_token = \"r\"\n").unwrap();
        assert!(is_logged_in(&dir));
        std::fs::write(&cfg, "not toml = = =").unwrap();
        assert!(!is_logged_in(&dir), "unparsable");
        remove_account_dir(&dir);
    }

    #[tokio::test]
    async fn account_lock_is_shared_per_id() {
        let a = account_lock("cf-lock-test-a");
        let a2 = account_lock("cf-lock-test-a");
        let b = account_lock("cf-lock-test-b");
        assert!(Arc::ptr_eq(&a, &a2));
        let _held = a.lock().await;
        assert!(a2.try_lock().is_err());
        assert!(b.try_lock().is_ok());
    }
}
