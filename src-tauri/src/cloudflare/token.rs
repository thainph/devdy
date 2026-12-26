//! Short-lived OAuth access tokens for the broker (plan §4.5).
//!
//! Under the account's [`account_lock`](crate::cloudflare_sandbox::account_lock)
//! (shared with every account mutation), Devdy runs `wrangler auth token --json`
//! in E1, reads the expiry from the account's own `default.toml` (wrangler does
//! not print it) and, when the token is close to expiring, forces a refresh by
//! moving `expiration_time` into the past (wrangler only refreshes once
//! `now >= expiration_time`). Tokens are cached in memory until 60 s before
//! they expire; the cache is invalidated on logout / re-login / delete /
//! account change. Nothing here logs or returns wrangler's stderr.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};

use super::wrangler::{E1Command, E1Output, WranglerRunner};
use crate::cloudflare_sandbox::{account_lock, auth_config_path, read_auth_config};

/// Refresh when less than this is left.
pub const REFRESH_MARGIN: chrono::Duration = chrono::Duration::minutes(5);
/// Never hand out a token with less than this left; cached until expiry minus this.
pub const MIN_TTL: chrono::Duration = chrono::Duration::seconds(60);
const AUTH_TOKEN_TIMEOUT: Duration = Duration::from_secs(45);
/// `expiration_time` written to force a refresh.
const PAST: &str = "2000-01-01T00:00:00.000Z";

/// Deny-reason codes of a failed token resolve (plan §4.5, source.md §1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CfTokenError {
    /// No session in the account dir (never signed in, signed out, wiped).
    LoginRequired,
    /// The session exists but the refresh was rejected or the network failed.
    RefreshFailed,
    /// wrangler does not know the command (wrong version).
    Unsupported,
    /// wrangler answered with a non-OAuth credential: the E1 env was not clean.
    EnvCredentialLeak,
    /// Anything else (unparsable output / state file, spawn failure).
    WranglerError,
}

impl CfTokenError {
    pub fn code(self) -> &'static str {
        match self {
            CfTokenError::LoginRequired => "cloudflare_login_required",
            CfTokenError::RefreshFailed => "cloudflare_token_refresh_failed",
            CfTokenError::Unsupported => "cloudflare_wrangler_unsupported",
            CfTokenError::EnvCredentialLeak => "cloudflare_env_credential_leak",
            CfTokenError::WranglerError => "cloudflare_wrangler_error",
        }
    }
}

#[derive(Clone)]
struct Cached {
    token: String,
    /// Usable until (already `expiration_time - 60s`).
    until: DateTime<Utc>,
}

fn cache() -> &'static Mutex<HashMap<String, Cached>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Cached>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Drop the cached token of one account (logout, re-login, delete, change of
/// `cf_account_id`, import / device sync).
pub fn invalidate(account_id: &str) {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(account_id);
}

#[cfg(test)]
pub fn is_cached(account_id: &str) -> bool {
    cache().lock().unwrap().contains_key(account_id)
}

fn cached(account_id: &str, now: DateTime<Utc>) -> Option<String> {
    let map = cache().lock().unwrap_or_else(|e| e.into_inner());
    let c = map.get(account_id)?;
    // `until` is expiry - 60s, so expiry - now > 5m ⇔ until - now > 4m.
    (c.until - now > REFRESH_MARGIN - MIN_TTL).then(|| c.token.clone())
}

fn put(account_id: &str, token: &str, expires: DateTime<Utc>) {
    cache().lock().unwrap_or_else(|e| e.into_inner()).insert(
        account_id.to_string(),
        Cached {
            token: token.to_string(),
            until: expires - MIN_TTL,
        },
    );
}

/// `expiration_time` of the account's `default.toml`.
pub fn read_expiration(dir: &Path) -> Option<DateTime<Utc>> {
    let t = read_auth_config(dir)?;
    let s = t.get("expiration_time")?.as_str()?;
    DateTime::parse_from_rfc3339(s.trim())
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// Rewrite `expiration_time` (atomically, keeping 0600). The file is Devdy's.
fn write_expiration(dir: &Path, value: &str) -> Result<(), String> {
    let path = auth_config_path(dir);
    let mut t = read_auth_config(dir).ok_or("unreadable auth config")?;
    t.insert(
        "expiration_time".into(),
        toml::Value::String(value.to_string()),
    );
    let text = toml::to_string(&t).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("toml.devdy-{}", uuid::Uuid::new_v4()));
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn has_key(dir: &Path, key: &str) -> bool {
    read_auth_config(dir)
        .and_then(|t| {
            t.get(key)
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty())
        })
        .unwrap_or(false)
}

/// Classify a failed `auth token --json` by state Devdy controls (wrangler
/// prints the same "Not logged in" for every cause).
pub fn classify_failure(dir: &Path, stderr: &str, now: DateTime<Utc>) -> CfTokenError {
    if stderr.contains("Unknown argument") {
        return CfTokenError::Unsupported;
    }
    if !has_key(dir, "oauth_token") {
        return CfTokenError::LoginRequired;
    }
    let expired = read_expiration(dir).is_some_and(|e| e <= now);
    if has_key(dir, "refresh_token") && expired {
        return CfTokenError::RefreshFailed;
    }
    if !has_key(dir, "refresh_token") {
        return CfTokenError::LoginRequired;
    }
    CfTokenError::WranglerError
}

/// Strictly parse `auth token --json` stdout: one JSON object, `type == "oauth"`
/// with a non-empty `token`.
pub fn parse_auth_token(stdout: &[u8]) -> Result<String, CfTokenError> {
    let v: serde_json::Value =
        serde_json::from_slice(stdout).map_err(|_| CfTokenError::WranglerError)?;
    let obj = v.as_object().ok_or(CfTokenError::WranglerError)?;
    match obj.get("type").and_then(|t| t.as_str()) {
        Some("oauth") => {}
        Some(_) => return Err(CfTokenError::EnvCredentialLeak),
        None => return Err(CfTokenError::WranglerError),
    }
    obj.get("token")
        .and_then(|t| t.as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or(CfTokenError::WranglerError)
}

async fn run_auth_token(runner: &dyn WranglerRunner, dir: &Path) -> Result<E1Output, CfTokenError> {
    runner
        .run(dir, &E1Command::AuthToken, AUTH_TOKEN_TIMEOUT)
        .await
        .map_err(|e| {
            if e.starts_with(super::wrangler::CLOUDFLARE_WRANGLER_MISSING) {
                CfTokenError::Unsupported
            } else {
                CfTokenError::WranglerError
            }
        })
}

/// A valid access token of account `account_id` (dir `dir`) with at least
/// [`MIN_TTL`] left — normally at least [`REFRESH_MARGIN`].
pub async fn access_token(
    account_id: &str,
    dir: &Path,
    runner: &dyn WranglerRunner,
    now: impl Fn() -> DateTime<Utc>,
) -> Result<String, CfTokenError> {
    let lock = account_lock(account_id);
    let _guard = lock.lock().await;
    if let Some(t) = cached(account_id, now()) {
        return Ok(t);
    }
    let out = run_auth_token(runner, dir).await?;
    if !out.success {
        return Err(classify_failure(dir, &out.stderr, now()));
    }
    let token = parse_auth_token(&out.stdout)?;
    let exp = read_expiration(dir).ok_or(CfTokenError::WranglerError)?;
    if exp - now() >= REFRESH_MARGIN {
        put(account_id, &token, exp);
        return Ok(token);
    }

    // Close to expiring: force wrangler to refresh.
    let original_exp = read_auth_config(dir).and_then(|t| {
        t.get("expiration_time")
            .and_then(|v| v.as_str())
            .map(str::to_string)
    });
    write_expiration(dir, PAST).map_err(|_| CfTokenError::WranglerError)?;
    let out = run_auth_token(runner, dir).await?;
    if !out.success {
        // wrangler leaves the file untouched on a failed refresh: put the real
        // expiry back so the state stays truthful.
        let past = DateTime::parse_from_rfc3339(PAST)
            .ok()
            .map(|d| d.with_timezone(&Utc));
        if let Some(e) = original_exp.as_deref() {
            if read_expiration(dir) == past {
                let _ = write_expiration(dir, e);
            }
        }
        return Err(if !has_key(dir, "oauth_token") {
            CfTokenError::LoginRequired
        } else if out.stderr.contains("Unknown argument") {
            CfTokenError::Unsupported
        } else {
            CfTokenError::RefreshFailed
        });
    }
    let token = parse_auth_token(&out.stdout)?;
    // Postcondition: the expiry read back after the refresh (the token may be
    // unchanged when the server only extended it — still valid).
    let exp = read_expiration(dir).ok_or(CfTokenError::WranglerError)?;
    let left = exp - now();
    if left >= MIN_TTL {
        put(account_id, &token, exp);
        Ok(token)
    } else {
        Err(CfTokenError::RefreshFailed)
    }
}

// ------------------------------------------------------------ runner seam --

/// The runner the broker uses for account dir `dir`: the managed wrangler, or
/// in tests a fake registered for that dir.
pub fn runner_for(dir: &Path) -> Arc<dyn WranglerRunner> {
    #[cfg(test)]
    {
        if let Some(r) = test_runners().lock().unwrap().get(dir) {
            return r.clone();
        }
    }
    let _ = dir;
    Arc::new(super::wrangler::ManagedRunner)
}

#[cfg(test)]
fn test_runners() -> &'static Mutex<HashMap<std::path::PathBuf, Arc<dyn WranglerRunner>>> {
    static R: OnceLock<Mutex<HashMap<std::path::PathBuf, Arc<dyn WranglerRunner>>>> =
        OnceLock::new();
    R.get_or_init(Default::default)
}

#[cfg(test)]
pub fn set_test_runner(dir: &Path, runner: Arc<dyn WranglerRunner>) {
    test_runners()
        .lock()
        .unwrap()
        .insert(dir.to_path_buf(), runner);
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// What the fake server does on a refresh.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Refresh {
        /// New token, expiry now + ttl.
        Ok { ttl_secs: i64 },
        /// Same token, expiry now + ttl (server only extended it).
        SameToken { ttl_secs: i64 },
        /// Rejected / unreachable: exit 1, file untouched.
        Fail,
    }

    /// A fake wrangler emulating `auth token --json` on the account's
    /// `default.toml` (refresh when `now >= expiration_time`, as wrangler does).
    pub struct FakeWrangler {
        pub refresh: Mutex<Refresh>,
        pub calls: AtomicUsize,
        pub other: Mutex<Vec<E1Command>>,
        pub whoami: Mutex<String>,
        pub json_type: Mutex<&'static str>,
        /// `wrangler logout` fails at Cloudflare (the local file stays).
        pub logout_fails: std::sync::atomic::AtomicBool,
    }

    impl FakeWrangler {
        pub fn new(refresh: Refresh) -> Arc<Self> {
            Arc::new(FakeWrangler {
                refresh: Mutex::new(refresh),
                calls: AtomicUsize::new(0),
                other: Mutex::new(Vec::new()),
                whoami: Mutex::new(
                    r#"{"loggedIn":true,"authType":"OAuth Token","email":"me@example.com","accounts":[{"id":"cf-acc-1","name":"Main"}]}"#.into(),
                ),
                json_type: Mutex::new("oauth"),
                logout_fails: std::sync::atomic::AtomicBool::new(false),
            })
        }
        pub fn auth_calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    pub fn write_state(dir: &Path, token: &str, exp: DateTime<Utc>, refresh: Option<&str>) {
        let p = auth_config_path(dir);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut s = format!(
            "oauth_token = \"{token}\"\nexpiration_time = \"{}\"\nscopes = [\"account:read\", \"user:read\"]\n",
            exp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        );
        if let Some(r) = refresh {
            s.push_str(&format!("refresh_token = \"{r}\"\n"));
        }
        std::fs::write(p, s).unwrap();
    }

    #[async_trait]
    impl WranglerRunner for FakeWrangler {
        async fn run(&self, dir: &Path, cmd: &E1Command, _t: Duration) -> Result<E1Output, String> {
            match cmd {
                E1Command::AuthToken => {}
                E1Command::Whoami => {
                    self.other.lock().unwrap().push(cmd.clone());
                    let ok = crate::cloudflare_sandbox::is_logged_in(dir);
                    return Ok(E1Output {
                        success: ok,
                        stdout: if ok {
                            self.whoami.lock().unwrap().clone().into_bytes()
                        } else {
                            br#"{"loggedIn":false}"#.to_vec()
                        },
                        stderr: String::new(),
                    });
                }
                E1Command::Logout => {
                    self.other.lock().unwrap().push(cmd.clone());
                    if self.logout_fails.load(Ordering::SeqCst) {
                        return Ok(E1Output {
                            success: false,
                            stderr: "revoke failed".into(),
                            ..Default::default()
                        });
                    }
                    let _ = std::fs::remove_file(auth_config_path(dir));
                    return Ok(E1Output {
                        success: true,
                        ..Default::default()
                    });
                }
                E1Command::Login { .. } => {
                    self.other.lock().unwrap().push(cmd.clone());
                    write_state(
                        dir,
                        "LOGIN-TOKEN",
                        Utc::now() + chrono::Duration::hours(1),
                        Some("R0"),
                    );
                    return Ok(E1Output {
                        success: true,
                        ..Default::default()
                    });
                }
                E1Command::Version => {
                    return Ok(E1Output {
                        success: true,
                        stdout: b"4.177.0\n".to_vec(),
                        ..Default::default()
                    });
                }
            }
            self.calls.fetch_add(1, Ordering::SeqCst);
            let not_logged_in = E1Output {
                success: false,
                stdout: Vec::new(),
                stderr: "✘ [ERROR] Not logged in. Please run `wrangler login` to authenticate."
                    .into(),
            };
            let Some(t) = read_auth_config(dir) else {
                return Ok(not_logged_in);
            };
            let Some(token) = t
                .get("oauth_token")
                .and_then(|v| v.as_str())
                .map(str::to_string)
            else {
                return Ok(not_logged_in);
            };
            let exp = read_expiration(dir).unwrap_or_else(Utc::now);
            let token = if Utc::now() >= exp {
                let refresh = t
                    .get("refresh_token")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let Some(refresh) = refresh else {
                    return Ok(not_logged_in);
                };
                match *self.refresh.lock().unwrap() {
                    Refresh::Fail => return Ok(not_logged_in),
                    Refresh::Ok { ttl_secs } => {
                        let n = format!("{token}+r");
                        write_state(
                            dir,
                            &n,
                            Utc::now() + chrono::Duration::seconds(ttl_secs),
                            Some(&format!("{refresh}+")),
                        );
                        n
                    }
                    Refresh::SameToken { ttl_secs } => {
                        write_state(
                            dir,
                            &token,
                            Utc::now() + chrono::Duration::seconds(ttl_secs),
                            Some(&refresh),
                        );
                        token
                    }
                }
            } else {
                token
            };
            let ty = *self.json_type.lock().unwrap();
            Ok(E1Output {
                success: true,
                stdout: format!("{{\n    \"type\": \"{ty}\",\n    \"token\": \"{token}\"\n}}\n")
                    .into_bytes(),
                stderr: String::new(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    fn acct() -> (String, std::path::PathBuf) {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = std::env::temp_dir().join(format!("devdy-cf-tok-{id}"));
        crate::cloudflare_sandbox::create_account_dir(&dir).unwrap();
        (id, dir)
    }

    fn hours(h: i64) -> DateTime<Utc> {
        Utc::now() + chrono::Duration::hours(h)
    }

    #[tokio::test]
    async fn fresh_token_is_returned_and_cached() {
        let (id, dir) = acct();
        write_state(&dir, "T1", hours(1), Some("R"));
        let w = FakeWrangler::new(Refresh::Fail);
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await.unwrap(),
            "T1"
        );
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await.unwrap(),
            "T1"
        );
        assert_eq!(w.auth_calls(), 1, "second call served from cache");
        invalidate(&id);
        assert!(!is_cached(&id));
        access_token(&id, &dir, w.as_ref(), Utc::now).await.unwrap();
        assert_eq!(w.auth_calls(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn near_expiry_forces_a_refresh() {
        let (id, dir) = acct();
        write_state(
            &dir,
            "T1",
            Utc::now() + chrono::Duration::minutes(2),
            Some("R"),
        );
        let w = FakeWrangler::new(Refresh::Ok { ttl_secs: 3600 });
        let t = access_token(&id, &dir, w.as_ref(), Utc::now).await.unwrap();
        assert_eq!(t, "T1+r");
        assert_eq!(w.auth_calls(), 2);
        assert!(read_expiration(&dir).unwrap() - Utc::now() > chrono::Duration::minutes(50));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(auth_config_path(&dir))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(m, 0o600);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn unchanged_token_with_new_expiry_is_valid() {
        let (id, dir) = acct();
        write_state(
            &dir,
            "SAME",
            Utc::now() + chrono::Duration::minutes(1),
            Some("R"),
        );
        let w = FakeWrangler::new(Refresh::SameToken { ttl_secs: 3600 });
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await.unwrap(),
            "SAME"
        );
        assert!(is_cached(&id));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn short_ttl_after_refresh() {
        // Server hands out 3 minutes: returned (≥ 60s), cached until expiry - 60s.
        let (id, dir) = acct();
        write_state(
            &dir,
            "T",
            Utc::now() + chrono::Duration::minutes(1),
            Some("R"),
        );
        let w = FakeWrangler::new(Refresh::Ok { ttl_secs: 180 });
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await.unwrap(),
            "T+r"
        );
        // 30s: refused.
        let (id2, dir2) = acct();
        write_state(
            &dir2,
            "T",
            Utc::now() + chrono::Duration::minutes(1),
            Some("R"),
        );
        let w2 = FakeWrangler::new(Refresh::Ok { ttl_secs: 30 });
        assert_eq!(
            access_token(&id2, &dir2, w2.as_ref(), Utc::now).await,
            Err(CfTokenError::RefreshFailed)
        );
        assert!(!is_cached(&id2));
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(dir2);
    }

    #[tokio::test]
    async fn failed_refresh_is_classified_and_not_cached() {
        let (id, dir) = acct();
        let exp = Utc::now() + chrono::Duration::minutes(2);
        write_state(&dir, "T", exp, Some("R"));
        let w = FakeWrangler::new(Refresh::Fail);
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await,
            Err(CfTokenError::RefreshFailed)
        );
        assert!(!is_cached(&id));
        // The real expiry was put back.
        let back = read_expiration(&dir).unwrap();
        assert!((back - exp).num_seconds().abs() <= 1, "{back} vs {exp}");
        // Already expired + refresh rejected on the first call.
        write_state(
            &dir,
            "T",
            Utc::now() - chrono::Duration::minutes(1),
            Some("R"),
        );
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await,
            Err(CfTokenError::RefreshFailed)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn not_logged_in_and_bad_output() {
        let (id, dir) = acct();
        let w = FakeWrangler::new(Refresh::Fail);
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await,
            Err(CfTokenError::LoginRequired)
        );
        // A non-OAuth credential means the env was not clean.
        write_state(&dir, "T", hours(1), Some("R"));
        *w.json_type.lock().unwrap() = "api_token";
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await,
            Err(CfTokenError::EnvCredentialLeak)
        );
        // Unreadable expiry → wrangler error, not cached.
        *w.json_type.lock().unwrap() = "oauth";
        std::fs::write(
            auth_config_path(&dir),
            "oauth_token = \"T\"\nrefresh_token = \"R\"\n",
        )
        .unwrap();
        assert_eq!(
            access_token(&id, &dir, w.as_ref(), Utc::now).await,
            Err(CfTokenError::WranglerError)
        );
        assert!(!is_cached(&id));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parse_is_strict() {
        assert_eq!(
            parse_auth_token(br#"{"type":"oauth","token":"x"}"#),
            Ok("x".into())
        );
        assert_eq!(
            parse_auth_token(br#"{"type":"api_token","token":"x"}"#),
            Err(CfTokenError::EnvCredentialLeak)
        );
        assert_eq!(
            parse_auth_token(br#"{"type":"api_key","key":"k","email":"e"}"#),
            Err(CfTokenError::EnvCredentialLeak)
        );
        assert_eq!(
            parse_auth_token(b"debug line\n{\"type\":\"oauth\",\"token\":\"x\"}"),
            Err(CfTokenError::WranglerError)
        );
        assert_eq!(
            parse_auth_token(br#"{"type":"oauth","token":""}"#),
            Err(CfTokenError::WranglerError)
        );
        assert_eq!(parse_auth_token(b""), Err(CfTokenError::WranglerError));
    }

    #[test]
    fn classifies_by_file_state() {
        let (_, dir) = acct();
        let now = Utc::now();
        assert_eq!(
            classify_failure(&dir, "Not logged in", now),
            CfTokenError::LoginRequired
        );
        assert_eq!(
            classify_failure(&dir, "✘ Unknown arguments: json, auth, token", now),
            CfTokenError::Unsupported
        );
        write_state(&dir, "T", now - chrono::Duration::minutes(1), Some("R"));
        assert_eq!(
            classify_failure(&dir, "Not logged in", now),
            CfTokenError::RefreshFailed
        );
        write_state(&dir, "T", now + chrono::Duration::hours(1), Some("R"));
        assert_eq!(
            classify_failure(&dir, "boom", now),
            CfTokenError::WranglerError
        );
        write_state(&dir, "T", now - chrono::Duration::minutes(1), None);
        assert_eq!(
            classify_failure(&dir, "Not logged in", now),
            CfTokenError::LoginRequired
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Concurrent resolves of one account run wrangler one at a time (the
    /// shared account lock) and the second is served from cache.
    #[tokio::test]
    async fn concurrent_resolves_are_serialized() {
        let (id, dir) = acct();
        write_state(
            &dir,
            "T",
            Utc::now() + chrono::Duration::minutes(1),
            Some("R"),
        );
        let w = FakeWrangler::new(Refresh::Ok { ttl_secs: 3600 });
        let (a, b) = tokio::join!(
            access_token(&id, &dir, w.as_ref(), Utc::now),
            access_token(&id, &dir, w.as_ref(), Utc::now)
        );
        assert_eq!(a.unwrap(), b.unwrap());
        assert_eq!(
            w.auth_calls(),
            2,
            "one forced refresh (2 auth token calls), then cache"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
