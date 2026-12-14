use crate::db::Db;
use crate::engines::{Engine, EngineLease};
use crate::runs::sidecar::{apply_claude_config_dir, augment_command_path, inherit_lease_fds, resolve_engine};
use serde::Serialize;
use serde_json::Value;
use sqlx::Row;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::process::Command;
use tokio::sync::Mutex;
use uuid::Uuid;

const STATUS_UNKNOWN: &str = "unknown";
const STATUS_READY: &str = "ready";
const STATUS_NEEDS_LOGIN: &str = "needs_login";
const STATUS_ERROR: &str = "error";

#[derive(Debug, Serialize, Clone)]
pub struct ClaudeAccount {
    pub id: String,
    pub label: String,
    pub config_dir: String,
    pub email: Option<String>,
    pub auth_method: Option<String>,
    pub api_provider: Option<String>,
    pub status: String,
    pub is_default: bool,
    pub last_checked_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct ClaudeValidation {
    pub logged_in: bool,
    pub status: String,
    pub email: Option<String>,
    pub auth_method: Option<String>,
    pub api_provider: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ClaudeRuntimeAccount {
    pub id: String,
    /// Human label, kept for diagnostics/logging even though the runtime only
    /// needs `id` + `config_dir`.
    #[allow(dead_code)]
    pub label: String,
    pub config_dir: String,
}

fn row_to_account(row: &sqlx::sqlite::SqliteRow) -> ClaudeAccount {
    ClaudeAccount {
        id: row.get("id"),
        label: row.get("label"),
        config_dir: row.get("config_dir"),
        email: row.get("email"),
        auth_method: row.get("auth_method"),
        api_provider: row.get("api_provider"),
        status: row.get("status"),
        is_default: row.get::<i64, _>("is_default") != 0,
        last_checked_at: row.get("last_checked_at"),
        created_at: row.get("created_at"),
    }
}

fn clean_label(label: &str) -> Result<String, String> {
    let label = label.trim();
    if label.is_empty() {
        Err("Claude account label is required".to_string())
    } else {
        Ok(label.to_string())
    }
}

fn claude_accounts_root(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|p| p.join("claude-accounts"))
        .map_err(|e| e.to_string())
}

fn account_config_dir(app: &AppHandle, id: &str) -> Result<PathBuf, String> {
    Ok(claude_accounts_root(app)?.join(id))
}

/// `claude <args>` on the managed binary — the same one runs use — with the
/// auto updater off (the version is pinned by the app). Keep the lease until
/// the process has exited; the process holds it too (`inherit_lease_fds`).
fn claude_command(claude: &EngineLease) -> Command {
    let mut cmd = Command::new(&claude.bin);
    cmd.env("DISABLE_AUTOUPDATER", "1");
    inherit_lease_fds(&mut cmd, &[claude]);
    cmd
}

async fn fetch_account(db: &Db, id: &str) -> Result<ClaudeAccount, String> {
    let row = sqlx::query(
        "SELECT id, label, config_dir, email, auth_method, api_provider, status, \
                is_default, last_checked_at, created_at \
         FROM claude_accounts WHERE id = ?",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(|_| "Claude account not found".to_string())?;
    Ok(row_to_account(&row))
}

#[tauri::command]
pub async fn list_claude_accounts(db: State<'_, Db>) -> Result<Vec<ClaudeAccount>, String> {
    let rows = sqlx::query(
        "SELECT id, label, config_dir, email, auth_method, api_provider, status, \
                is_default, last_checked_at, created_at \
         FROM claude_accounts ORDER BY label COLLATE NOCASE ASC, created_at ASC",
    )
    .fetch_all(db.inner())
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(row_to_account).collect())
}

#[tauri::command]
pub async fn create_claude_account(
    app: AppHandle,
    db: State<'_, Db>,
    label: String,
) -> Result<ClaudeAccount, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let label = clean_label(&label)?;
    let id = Uuid::new_v4().to_string();
    let config_dir = account_config_dir(&app, &id)?;
    std::fs::create_dir_all(&config_dir).map_err(|e| e.to_string())?;

    let now = chrono::Utc::now().to_rfc3339();
    let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM claude_accounts")
        .fetch_one(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    let is_default = existing == 0;

    sqlx::query(
        "INSERT INTO claude_accounts \
         (id, label, config_dir, status, is_default, created_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&label)
    .bind(config_dir.to_string_lossy().as_ref())
    .bind(STATUS_UNKNOWN)
    .bind(if is_default { 1 } else { 0 })
    .bind(&now)
    .execute(db.inner())
    .await
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            format!("A Claude account labelled '{label}' already exists.")
        } else {
            e.to_string()
        }
    })?;

    fetch_account(db.inner(), &id).await
}

#[tauri::command]
pub async fn rename_claude_account(
    db: State<'_, Db>,
    id: String,
    label: String,
) -> Result<ClaudeAccount, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let label = clean_label(&label)?;
    sqlx::query("UPDATE claude_accounts SET label = ? WHERE id = ?")
        .bind(&label)
        .bind(&id)
        .execute(db.inner())
        .await
        .map_err(|e| {
            if e.to_string().contains("UNIQUE") {
                format!("A Claude account labelled '{label}' already exists.")
            } else {
                e.to_string()
            }
        })?;
    fetch_account(db.inner(), &id).await
}

#[tauri::command]
pub async fn delete_claude_account(db: State<'_, Db>, id: String) -> Result<(), String> {
    // Warm sidecars run on the account they started with (see runs::warm).
    crate::runs::warm::release_all();
    let _sync = crate::sync_freeze::shared().await?;
    delete_claude_account_inner(db.inner(), &id).await
}

pub async fn delete_claude_account_inner(db: &Db, id: &str) -> Result<(), String> {
    let was_default: i64 =
        sqlx::query_scalar("SELECT is_default FROM claude_accounts WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?
            .unwrap_or(0);

    sqlx::query("UPDATE projects SET claude_account_id = NULL WHERE claude_account_id = ?")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("UPDATE runs SET claude_account_id = NULL WHERE claude_account_id = ?")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("DELETE FROM claude_accounts WHERE id = ?")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;

    if was_default != 0 {
        if let Some(next_id) =
            sqlx::query_scalar::<_, String>("SELECT id FROM claude_accounts ORDER BY created_at LIMIT 1")
                .fetch_optional(db)
                .await
                .map_err(|e| e.to_string())?
        {
            let _ = sqlx::query("UPDATE claude_accounts SET is_default = 1 WHERE id = ?")
                .bind(next_id)
                .execute(db)
                .await;
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn set_default_claude_account(db: State<'_, Db>, id: String) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    switch_default_claude_account(db.inner(), &id).await
}

/// Make `id` the default account, as the desktop Settings and Remote Control
/// both do: warm sidecars run on the account they started with (see
/// `runs::warm`), so they are released first. The caller holds the sync freeze.
pub async fn switch_default_claude_account(db: &Db, id: &str) -> Result<(), String> {
    crate::runs::warm::release_all();
    set_default_claude_account_inner(db, id).await
}

/// Point `is_default` at `id` in a single transaction (resets the flag on every
/// other account first). Shared by the manual Settings action and the
/// auto-balancer, so both go through the exact same atomic swap.
pub async fn set_default_claude_account_inner(db: &Db, id: &str) -> Result<(), String> {
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM claude_accounts WHERE id = ?")
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    if exists == 0 {
        return Err("Claude account not found".to_string());
    }
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("UPDATE claude_accounts SET is_default = 0")
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("UPDATE claude_accounts SET is_default = 1 WHERE id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

/// How long a background `claude auth login` may wait for the browser flow.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A `claude auth login` in flight for one account. The CLI waits for the
/// browser's localhost callback; as a fallback it also accepts the code shown
/// by the manual-login page on stdin.
struct LoginSession {
    stdin: Mutex<Option<tokio::process::ChildStdin>>,
    cancel: tokio::sync::Notify,
}

fn login_sessions() -> &'static std::sync::Mutex<HashMap<String, Arc<LoginSession>>> {
    static SESSIONS: OnceLock<std::sync::Mutex<HashMap<String, Arc<LoginSession>>>> =
        OnceLock::new();
    SESSIONS.get_or_init(Default::default)
}

fn login_session(id: &str) -> Option<Arc<LoginSession>> {
    login_sessions().lock().ok()?.get(id).cloned()
}

/// Removes the account's session when the login ends, however it ends.
struct LoginSessionGuard(String);

impl Drop for LoginSessionGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = login_sessions().lock() {
            map.remove(&self.0);
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeLoginUrlEvent {
    account_id: String,
    url: String,
}

/// The manual-login URL from the CLI's "If the browser didn't open, visit: <url>" line.
fn parse_login_url(line: &str) -> Option<String> {
    let rest = &line[line.find("visit:")? + "visit:".len()..];
    let url = rest.trim().split_whitespace().next()?;
    url.starts_with("https://").then(|| url.to_string())
}

/// Forward CLI output: emit the manual-login URL once seen, keep the text for
/// error details.
fn pump_login_output<R>(
    reader: R,
    app: AppHandle,
    account_id: String,
) -> tokio::task::JoinHandle<String>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        use tokio::io::AsyncBufReadExt;
        let mut lines = tokio::io::BufReader::new(reader).lines();
        let mut text = String::new();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(url) = parse_login_url(&line) {
                let _ = app.emit(
                    "claude_login_url",
                    ClaudeLoginUrlEvent {
                        account_id: account_id.clone(),
                        url,
                    },
                );
            } else if !line.trim().is_empty() {
                text.push_str(line.trim());
                text.push('\n');
            }
        }
        text
    })
}

/// Sign an account in by running `claude auth login` in the background (no
/// terminal), like `aws sso login` / `az login`. The CLI opens the browser and
/// finishes on its own via the localhost callback; resolves once it exits,
/// with the account re-validated.
#[tauri::command]
pub async fn login_claude_account(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
) -> Result<ClaudeValidation, String> {
    // Warm sidecars run on the account they started with (see runs::warm).
    crate::runs::warm::release_all();
    let account = fetch_account(db.inner(), &id).await?;
    std::fs::create_dir_all(&account.config_dir).map_err(|e| e.to_string())?;
    // Held until the login process is done (function scope).
    let claude = resolve_engine(Engine::Claude)?;

    let session = Arc::new(LoginSession {
        stdin: Mutex::new(None),
        cancel: tokio::sync::Notify::new(),
    });
    {
        let mut map = login_sessions().lock().map_err(|e| e.to_string())?;
        if map.contains_key(&id) {
            return Err("A Claude login is already in progress for this account.".to_string());
        }
        map.insert(id.clone(), session.clone());
    }
    let _guard = LoginSessionGuard(id.clone());

    let mut cmd = claude_command(&claude);
    cmd.arg("auth")
        .arg("login")
        .arg("--claudeai")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Ok(home) = std::env::var("HOME") {
        cmd.current_dir(home);
    }
    augment_command_path(&mut cmd);
    apply_claude_config_dir(&mut cmd, Some(&account.config_dir));

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to run Claude login: {e}"))?;
    *session.stdin.lock().await = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .map(|r| pump_login_output(r, app.clone(), id.clone()));
    let stderr = child
        .stderr
        .take()
        .map(|r| pump_login_output(r, app.clone(), id.clone()));

    let status = tokio::select! {
        res = tokio::time::timeout(LOGIN_TIMEOUT, child.wait()) => match res {
            Ok(Ok(status)) => status,
            Ok(Err(e)) => return Err(format!("Claude login failed: {e}")),
            Err(_) => {
                return Err(format!(
                    "Claude login timed out after {} minutes",
                    LOGIN_TIMEOUT.as_secs() / 60
                ))
            }
        },
        _ = session.cancel.notified() => {
            let _ = child.kill().await;
            return Err("Claude login cancelled".to_string());
        }
    };

    if !status.success() {
        let mut detail = String::new();
        for task in [stderr, stdout].into_iter().flatten() {
            if let Ok(text) = task.await {
                detail.push_str(&text);
            }
        }
        let detail = detail.trim();
        return Err(if detail.is_empty() {
            "Claude login failed.".to_string()
        } else {
            format!("Claude login failed: {detail}")
        });
    }

    validate_claude_account_inner(db.inner(), &id).await
}

/// Fallback when the browser can't reach the CLI's localhost callback: pass the
/// code shown by the manual-login page to the waiting `claude auth login`.
#[tauri::command]
pub async fn submit_claude_login_code(id: String, code: String) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let code = code.trim();
    if code.is_empty() {
        return Err("Code is required".to_string());
    }
    let session = login_session(&id).ok_or_else(|| "No Claude login in progress".to_string())?;
    let mut stdin = session.stdin.lock().await;
    let pipe = stdin
        .as_mut()
        .ok_or_else(|| "Claude login is not accepting a code".to_string())?;
    pipe.write_all(format!("{code}\n").as_bytes())
        .await
        .map_err(|e| format!("Failed to send code to Claude login: {e}"))?;
    pipe.flush().await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn cancel_claude_account_login(id: String) -> Result<(), String> {
    if let Some(session) = login_session(&id) {
        session.cancel.notify_one();
    }
    Ok(())
}

#[tauri::command]
pub async fn validate_claude_account(
    db: State<'_, Db>,
    id: String,
) -> Result<ClaudeValidation, String> {
    validate_claude_account_inner(db.inner(), &id).await
}

pub async fn validate_claude_account_inner(
    db: &Db,
    id: &str,
) -> Result<ClaudeValidation, String> {
    let account = fetch_account(db, id).await?;
    std::fs::create_dir_all(&account.config_dir).map_err(|e| e.to_string())?;
    let claude = resolve_engine(Engine::Claude)?;

    let mut cmd = claude_command(&claude);
    cmd.arg("auth")
        .arg("status")
        .arg("--json")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // A timed-out probe must die before `claude` (its lease) is dropped.
        .kill_on_drop(true);
    augment_command_path(&mut cmd);
    apply_claude_config_dir(&mut cmd, Some(&account.config_dir));

    let output = tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| "Claude auth status timed out".to_string())?
        .map_err(|e| format!("Failed to run Claude auth status: {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let parsed = serde_json::from_str::<Value>(&stdout).map_err(|_| {
        let detail = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        format!("Claude auth status did not return JSON: {detail}")
    })?;

    let logged_in = parsed
        .get("loggedIn")
        .or_else(|| parsed.get("logged_in"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let auth_method = parsed
        .get("authMethod")
        .or_else(|| parsed.get("auth_method"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let api_provider = parsed
        .get("apiProvider")
        .or_else(|| parsed.get("api_provider"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let email = parsed
        .get("email")
        .or_else(|| parsed.get("accountEmail"))
        .or_else(|| parsed.get("userEmail"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let status = if logged_in {
        STATUS_READY
    } else {
        STATUS_NEEDS_LOGIN
    }
    .to_string();
    let checked_at = chrono::Utc::now().to_rfc3339();

    sqlx::query(
        "UPDATE claude_accounts \
         SET email = ?, auth_method = ?, api_provider = ?, status = ?, last_checked_at = ? \
         WHERE id = ?",
    )
    .bind(&email)
    .bind(&auth_method)
    .bind(&api_provider)
    .bind(&status)
    .bind(&checked_at)
    .bind(id)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    if !output.status.success() && logged_in {
        sqlx::query("UPDATE claude_accounts SET status = ? WHERE id = ?")
            .bind(STATUS_ERROR)
            .bind(id)
            .execute(db)
            .await
            .ok();
    }

    Ok(ClaudeValidation {
        logged_in,
        status,
        email,
        auth_method,
        api_provider,
    })
}

/// Resolve the Claude account a runtime operation uses: the explicit id when
/// given (a per-account usage probe), else the current default account (the
/// one Settings and auto-balance point at), else None — the legacy global
/// `~/.claude` profile. Runs always pass None: every start / resume /
/// follow-up follows the default, whatever account the run used before.
pub async fn resolve_runtime_account(
    db: &Db,
    explicit_account_id: Option<&str>,
) -> Result<Option<ClaudeRuntimeAccount>, String> {
    let explicit = explicit_account_id
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let account_id = match explicit {
        Some(id) => Some(id),
        None => sqlx::query_scalar::<_, String>(
            "SELECT id FROM claude_accounts WHERE is_default = 1 ORDER BY created_at LIMIT 1",
        )
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?,
    };

    let Some(account_id) = account_id else {
        return Ok(None);
    };

    let row = sqlx::query("SELECT id, label, config_dir FROM claude_accounts WHERE id = ?")
        .bind(&account_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    let Some(row) = row else {
        return if explicit_account_id.is_some() {
            Err("Claude account no longer exists".to_string())
        } else {
            Ok(None)
        };
    };

    let config_dir: String = row.get("config_dir");
    if config_dir.trim().is_empty() {
        return Err("Claude account has no config directory".to_string());
    }
    std::fs::create_dir_all(Path::new(&config_dir)).map_err(|e| e.to_string())?;

    Ok(Some(ClaudeRuntimeAccount {
        id: row.get("id"),
        label: row.get("label"),
        config_dir,
    }))
}

pub async fn default_runtime_account(db: &Db) -> Result<Option<ClaudeRuntimeAccount>, String> {
    resolve_runtime_account(db, None).await
}

/// Id of the current default Claude account, if any. Lightweight (no filesystem
/// side effects) — used by the read-only budget/usage badge paths to pick which
/// per-account plan-usage snapshot to display.
pub async fn default_account_id(db: &Db) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT id FROM claude_accounts WHERE is_default = 1 ORDER BY created_at LIMIT 1",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
}

// ===========================================================================
// Auto-balance: keep `is_default` pointed at the least-loaded managed account
// so plan usage spreads across logins instead of hammering one. This only
// automates the "Set as default" action a user would otherwise click by hand.
// Every run follows the default from its next spawn on (start / resume /
// follow-up); a sidecar already running keeps the account it started with.
// ===========================================================================

/// Quiet window (ms) that coalesces a burst of plan-usage updates (e.g. many
/// runs finishing together) into a single balance evaluation. See `BalanceGuard`.
const BALANCE_DEBOUNCE_MS: u64 = 2500;

const ENGINE_CLAUDE: &str = "claude";
const KEY_AUTO_BALANCE: &str = "claude_auto_balance";
const KEY_MIN_SWAP_MINUTES: &str = "claude_auto_balance_min_swap_minutes";
const KEY_SWAP_THRESHOLD: &str = "claude_auto_balance_swap_threshold_pct";
const KEY_LAST_SWAP_AT: &str = "claude_auto_balance_last_swap_at";

/// Shared, Tauri-managed guard for the auto-balancer. `scheduled` debounces many
/// triggers into one evaluation; `apply` single-flights the decide-and-swap
/// section so two overlapping evaluations can never both swap in the same window.
#[derive(Default)]
pub struct BalanceGuard {
    scheduled: Mutex<bool>,
    apply: Mutex<()>,
}

/// One account's load reading, as surfaced to the Settings UI.
#[derive(Debug, Serialize, Clone)]
pub struct AccountLoad {
    pub id: String,
    pub label: String,
    /// Comparable load in [0, 100]: the same plan-usage % the usage chip shows
    /// for this account (5h window first; 0 when no snapshot yet).
    pub load_percent: f64,
    pub source: String,
    pub eligible: bool,
}

/// The balancer's verdict: which account should be default and whether the gap
/// is wide enough to act on. Read-only; consumed by the UI and by the automatic
/// swap path alike.
#[derive(Debug, Serialize, Clone)]
pub struct BalanceRecommendation {
    pub enabled: bool,
    pub metric: String,
    pub current_default_id: Option<String>,
    pub recommended_id: Option<String>,
    pub should_swap: bool,
    pub threshold_pct: f64,
    pub min_swap_minutes: i64,
    pub last_swap_at: Option<String>,
    pub accounts: Vec<AccountLoad>,
}

pub(crate) async fn setting_value(db: &Db, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
}

/// Whether auto-balance is on. Defaults to ON when unset, matching the setting
/// default; only an explicit "false" disables it.
async fn auto_balance_enabled(db: &Db) -> bool {
    setting_value(db, KEY_AUTO_BALANCE)
        .await
        .map(|v| v.trim() != "false")
        .unwrap_or(true)
}

pub(crate) fn setting_f64(value: Option<String>, default: f64, min: f64, max: f64) -> f64 {
    value
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
        .clamp(min, max)
}

pub(crate) fn setting_i64(value: Option<String>, default: i64, min: i64, max: i64) -> i64 {
    value
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(default)
        .clamp(min, max)
}

/// One account as the balancer sees it (shared by the Claude and Codex
/// balancers, see [`pick_balanced`]).
pub(crate) struct BalanceCandidate {
    pub id: String,
    /// A healthy account new runs can safely go to (ready, not over budget).
    pub eligible: bool,
    pub is_default: bool,
    /// Comparable load in [0, 100].
    pub load: f64,
}

/// The lightest eligible account, and whether moving the default to it is
/// warranted: always when the default is unhealthy or unset, else only when it
/// is ahead by at least `threshold_pct` (hysteresis). Pure.
pub(crate) fn pick_balanced(
    candidates: &[BalanceCandidate],
    threshold_pct: f64,
) -> (Option<String>, bool) {
    let recommended = candidates
        .iter()
        .filter(|c| c.eligible)
        .min_by(|a, b| a.load.partial_cmp(&b.load).unwrap_or(std::cmp::Ordering::Equal));
    let default = candidates.iter().find(|c| c.is_default);
    let should_swap = match (recommended, default) {
        (Some(rec), Some(def)) if rec.id == def.id => false,
        // Default is a healthy account: only swap when the lighter account is
        // ahead by at least the hysteresis threshold.
        (Some(rec), Some(def)) if def.eligible => (def.load - rec.load) >= threshold_pct,
        // Default is unhealthy (needs login / over budget): move off it now.
        (Some(_), Some(_)) => true,
        // No default set but we found a candidate → adopt it.
        (Some(_), None) => true,
        _ => false,
    };
    (recommended.map(|c| c.id.clone()), should_swap)
}

/// Compute the current balance verdict without changing anything. Pure read —
/// safe to call from the UI command and from the swap path.
pub async fn compute_recommendation(db: &Db) -> Result<BalanceRecommendation, String> {
    let enabled = auto_balance_enabled(db).await;
    let threshold_pct = setting_f64(setting_value(db, KEY_SWAP_THRESHOLD).await, 10.0, 0.0, 100.0);
    let min_swap_minutes = setting_i64(setting_value(db, KEY_MIN_SWAP_MINUTES).await, 10, 0, 1440);
    let last_swap_at = setting_value(db, KEY_LAST_SWAP_AT)
        .await
        .filter(|v| !v.trim().is_empty());

    let rows = sqlx::query("SELECT id, label, status, is_default FROM claude_accounts")
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;

    // Per-account load = the same % the usage chip shows for that account.
    struct Raw {
        id: String,
        label: String,
        eligible: bool,
        is_default: bool,
        load: f64,
    }
    let mut raws: Vec<Raw> = Vec::with_capacity(rows.len());
    let mut current_default_id: Option<String> = None;
    for row in &rows {
        let id: String = row.get("id");
        let label: String = row.get("label");
        let status: String = row.get("status");
        let is_default = row.get::<i64, _>("is_default") != 0;
        if is_default {
            current_default_id = Some(id.clone());
        }

        let budget = crate::commands::stats::budget_status_for(db, ENGINE_CLAUDE, Some(&id))
            .await
            .ok();
        let is_over = budget.as_ref().map(|b| b.is_over).unwrap_or(false);
        // Eligible = a healthy account we can safely route new runs to.
        let eligible = status == STATUS_READY && !is_over;
        // No snapshot yet (never run) counts as 0%: it gets picked, runs once,
        // and from then on reports its real usage.
        let load = crate::commands::stats::claude_display_percent(db, &id)
            .await
            .unwrap_or(0.0);

        raws.push(Raw {
            id,
            label,
            eligible,
            is_default,
            load,
        });
    }

    let metric = "plan";

    let accounts: Vec<AccountLoad> = raws
        .iter()
        .map(|r| AccountLoad {
            id: r.id.clone(),
            label: r.label.clone(),
            load_percent: r.load,
            source: metric.to_string(),
            eligible: r.eligible,
        })
        .collect();

    let candidates: Vec<BalanceCandidate> = raws
        .iter()
        .map(|r| BalanceCandidate {
            id: r.id.clone(),
            eligible: r.eligible,
            is_default: r.is_default,
            load: r.load,
        })
        .collect();
    let (recommended_id, should_swap) = pick_balanced(&candidates, threshold_pct);

    Ok(BalanceRecommendation {
        enabled,
        metric: metric.to_string(),
        current_default_id,
        recommended_id,
        should_swap,
        threshold_pct,
        min_swap_minutes,
        last_swap_at,
        accounts,
    })
}

/// Read-only balance verdict for the Settings UI (works regardless of the
/// toggle, so the panel can show the current spread and suggestion).
#[tauri::command]
pub async fn get_claude_balance(db: State<'_, Db>) -> Result<BalanceRecommendation, String> {
    compute_recommendation(db.inner()).await
}

/// Decide and, if warranted, perform one automatic default swap. Honors the
/// toggle, the hysteresis threshold, and the min-interval cooldown. Serialized
/// by `BalanceGuard::apply` so concurrent evaluations never double-swap.
pub async fn evaluate_and_maybe_swap(app: &AppHandle, db: &Db) -> Result<(), String> {
    if !auto_balance_enabled(db).await {
        return Ok(());
    }
    let guard = app.state::<BalanceGuard>();
    let _apply = guard.apply.lock().await;

    let rec = compute_recommendation(db).await?;
    let (Some(recommended_id), true) = (rec.recommended_id.clone(), rec.should_swap) else {
        return Ok(());
    };

    // Cooldown: enforce a minimum gap between automatic swaps.
    if rec.min_swap_minutes > 0 {
        if let Some(last) = rec
            .last_swap_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        {
            let elapsed = chrono::Utc::now().signed_duration_since(last.with_timezone(&chrono::Utc));
            if elapsed < chrono::Duration::minutes(rec.min_swap_minutes) {
                // Within cooldown — leave the default alone; a later trigger past
                // the window will apply it. The UI still shows the suggestion.
                return Ok(());
            }
        }
    }

    set_default_claude_account_inner(db, &recommended_id).await?;
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
        .bind(KEY_LAST_SWAP_AT)
        .bind(&now)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;

    // Tell the UI: the account list / badge should refresh and a toast can fire.
    let _ = app.emit(
        "claude_default_changed",
        serde_json::json!({
            "account_id": recommended_id,
            "previous_id": rec.current_default_id,
            "metric": rec.metric,
            "automatic": true,
        }),
    );
    Ok(())
}

/// Debounced entry point: call on every plan-usage update. The first call in a
/// burst schedules one evaluation after a short quiet window; calls arriving
/// during the window coalesce into it. Cheap and safe from hot stream paths.
pub fn request_balance_eval(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        {
            let guard = app.state::<BalanceGuard>();
            let mut scheduled = guard.scheduled.lock().await;
            if *scheduled {
                return; // coalesced into the already-pending evaluation
            }
            *scheduled = true;
        }
        tokio::time::sleep(Duration::from_millis(BALANCE_DEBOUNCE_MS)).await;
        {
            let guard = app.state::<BalanceGuard>();
            let mut scheduled = guard.scheduled.lock().await;
            *scheduled = false;
        }
        let db = app.state::<Db>().inner().clone();
        if let Err(e) = evaluate_and_maybe_swap(&app, &db).await {
            eprintln!("claude auto-balance eval failed: {e}");
        }
    });
}

/// Absolute config dirs of every Devdy-managed Claude account. Used by session
/// mirroring and storage cleanup to scan transcripts across account profiles in
/// addition to the global `~/.claude` store. Best-effort: returns empty on error.
pub async fn account_config_dirs(db: &Db) -> Vec<String> {
    sqlx::query_scalar::<_, String>("SELECT config_dir FROM claude_accounts")
        .fetch_all(db)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|d| !d.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod login_url_tests {
    use super::parse_login_url;

    #[test]
    fn parses_manual_login_url() {
        assert_eq!(
            parse_login_url("If the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&x=1"),
            Some("https://claude.com/cai/oauth/authorize?code=true&x=1".to_string())
        );
        assert_eq!(parse_login_url("Opening browser to sign in…"), None);
        assert_eq!(parse_login_url("visit: javascript:alert(1)"), None);
    }
}

#[cfg(test)]
mod switch_default_tests {
    use crate::runs::warm::{self, Ctl, ParkInfo, WarmKey};
    use tokio::sync::mpsc;

    /// Switching the default (desktop Settings or Remote Control) releases
    /// the warm sidecars: they run on the account they started with.
    #[tokio::test]
    async fn switching_the_default_releases_warm_sidecars() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query("CREATE TABLE claude_accounts (id TEXT PRIMARY KEY, is_default INTEGER)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO claude_accounts VALUES ('a1', 1), ('a2', 0)")
            .execute(&db)
            .await
            .unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let run_id = format!("switch-default-{}", uuid::Uuid::new_v4());
        warm::park(&run_id, ParkInfo { key: WarmKey::new(), session_id: Some("s".into()), pgid: None, ctl: tx, leases: Vec::new() });

        super::switch_default_claude_account(&db, "a2").await.unwrap();
        assert!(matches!(rx.try_recv(), Ok(Ctl::Release(None))), "the warm process is released");
        assert!(!warm::release(&run_id), "nothing is left parked");
        let default: String = sqlx::query_scalar("SELECT id FROM claude_accounts WHERE is_default = 1")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(default, "a2");

        let missing = super::switch_default_claude_account(&db, "nope").await.unwrap_err();
        assert!(missing.contains("not found"), "the remote handler maps this to `not_found`: {missing}");
    }
}
