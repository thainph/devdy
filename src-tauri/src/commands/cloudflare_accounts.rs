//! Cloudflare account management.
//!
//! Each Devdy Cloudflare account is an isolated wrangler config dir (see
//! `cloudflare_sandbox`). Sign-in happens in-app via `wrangler login` (browser
//! OAuth flow) INTO that dir; Devdy's wrangler always runs in the E1 env
//! (cleared env, `HOME` / `XDG_CONFIG_HOME` = the account dir, keyring off,
//! official endpoints). The user's own wrangler login is never touched.
//!
//! Every mutation holds `sync_freeze::shared()` and the account's
//! `account_lock` — the same lock the broker takes to mint / refresh tokens —
//! and invalidates the broker's token cache where the session or the target
//! account may have changed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::Row;
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

use crate::cloudflare::token::{classify_failure, invalidate, runner_for, CfTokenError};
use crate::cloudflare::wrangler::{
    self, E1Command, ManagedWranglerStatus, WranglerRunner, CLOUDFLARE_WRANGLER_MISSING,
    WRANGLER_PIN,
};
use crate::cloudflare_sandbox::{self as sandbox, account_lock};
use crate::db::Db;

/// Sentinel error prefix the frontend matches to offer a sign-in button.
pub(crate) const CLOUDFLARE_LOGIN_REQUIRED: &str = "CLOUDFLARE_LOGIN_REQUIRED";

const WHOAMI_TIMEOUT: Duration = Duration::from_secs(45);
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(45);
// `wrangler login` opens a browser and waits for the OAuth callback.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareAccount {
    pub id: String,
    pub label: String,
    pub auth_method: String,
    pub cf_account_id: Option<String>,
    pub cf_account_name: Option<String>,
    pub user_email: Option<String>,
    pub scopes: Vec<String>,
    pub wrangler_version: Option<String>,
    pub tags: Option<String>,
    pub last_validated_at: Option<String>,
    pub created_at: String,
    /// The account dir holds an OAuth session (cheap local check).
    pub logged_in: bool,
}

/// One Cloudflare account the signed-in user can access (`whoami`).
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct CfAccountRef {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareValidation {
    pub account: CloudflareAccount,
    pub cf_accounts: Vec<CfAccountRef>,
}

#[derive(Deserialize)]
struct WhoamiJson {
    #[serde(rename = "loggedIn", default)]
    logged_in: bool,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    accounts: Vec<CfAccountRef>,
}

/// `wrangler login --scopes …` for a preset. `offline_access` is appended by
/// wrangler itself (passing it is rejected by its scope check). wrangler has no
/// `workers:read` scope; `workers_tail:read` is the closest read-only one.
/// `full` = wrangler's default scope set (no `--scopes`).
pub fn scopes_for_preset(preset: &str) -> Result<Option<Vec<String>>, String> {
    const READ: &[&str] = &[
        "account:read",
        "user:read",
        "zone:read",
        "workers_tail:read",
    ];
    const DEPLOY: &[&str] = &[
        "workers:write",
        "workers_scripts:write",
        "workers_kv:write",
        "workers_routes:write",
        "d1:write",
        "pages:write",
    ];
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    match preset {
        "read" => Ok(Some(v(READ))),
        "deploy" => Ok(Some(v(&[READ, DEPLOY].concat()))),
        "full" => Ok(None),
        other => Err(format!("unknown scope preset: {other}")),
    }
}

/// Last `whoami` account list per Devdy account (what `cfAccountId` may be set to).
fn last_validated() -> &'static Mutex<HashMap<String, Vec<CfAccountRef>>> {
    static M: OnceLock<Mutex<HashMap<String, Vec<CfAccountRef>>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn app_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}

fn root_of(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(sandbox::accounts_root(&app_data_dir(app)?))
}

fn dir_in(root: &Path, id: &str) -> Result<PathBuf, String> {
    sandbox::account_dir_in(root, id).ok_or_else(|| "invalid Cloudflare account id".to_string())
}

const SELECT_COLUMNS: &str =
    "SELECT id, label, auth_method, cf_account_id, cf_account_name, user_email, \
     scopes, wrangler_version, tags, last_validated_at, created_at FROM cloudflare_accounts";

fn row_to_account(row: &sqlx::sqlite::SqliteRow, root: &Path) -> CloudflareAccount {
    let id: String = row.get("id");
    let logged_in = sandbox::account_dir_in(root, &id)
        .map(|d| sandbox::is_logged_in(&d))
        .unwrap_or(false);
    let scopes: Option<String> = row.get("scopes");
    CloudflareAccount {
        label: row.get("label"),
        auth_method: row.get("auth_method"),
        cf_account_id: row.get("cf_account_id"),
        cf_account_name: row.get("cf_account_name"),
        user_email: row.get("user_email"),
        scopes: scopes
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default(),
        wrangler_version: row.get("wrangler_version"),
        tags: row.get("tags"),
        last_validated_at: row.get("last_validated_at"),
        created_at: row.get("created_at"),
        logged_in,
        id,
    }
}

async fn fetch_account(db: &Db, root: &Path, id: &str) -> Result<CloudflareAccount, String> {
    let row = sqlx::query(&format!("{SELECT_COLUMNS} WHERE id = ?"))
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Cloudflare account not found".to_string())?;
    Ok(row_to_account(&row, root))
}

pub async fn list_cloudflare_accounts_inner(
    db: &Db,
    root: &Path,
) -> Result<Vec<CloudflareAccount>, String> {
    let rows = sqlx::query(&format!("{SELECT_COLUMNS} ORDER BY label COLLATE NOCASE"))
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(|r| row_to_account(r, root)).collect())
}

fn label_error(e: sqlx::Error, label: &str) -> String {
    let s = e.to_string();
    if s.contains("UNIQUE") {
        format!("a Cloudflare account named \"{label}\" already exists")
    } else {
        s
    }
}

pub async fn create_cloudflare_account_inner(
    db: &Db,
    root: &Path,
    label: &str,
    tags: Option<String>,
) -> Result<CloudflareAccount, String> {
    let label = label.trim();
    if label.is_empty() {
        return Err("label is required".into());
    }
    let id = Uuid::new_v4().to_string();
    let dir = dir_in(root, &id)?;
    sqlx::query(
        "INSERT INTO cloudflare_accounts (id, label, auth_method, tags, created_at) VALUES (?, ?, 'oauth', ?, ?)",
    )
    .bind(&id)
    .bind(label)
    .bind(clean_optional(tags))
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(db)
    .await
    .map_err(|e| label_error(e, label))?;
    if let Err(e) = sandbox::create_account_dir(&dir) {
        let _ = sqlx::query("DELETE FROM cloudflare_accounts WHERE id = ?")
            .bind(&id)
            .execute(db)
            .await;
        sandbox::remove_account_dir(&dir);
        return Err(format!("Failed to create the Cloudflare account dir: {e}"));
    }
    fetch_account(db, root, &id).await
}

fn login_required(detail: &str) -> String {
    format!("{CLOUDFLARE_LOGIN_REQUIRED}: {detail}")
}

/// `whoami --json` in E1. Caller holds the account lock.
async fn whoami(runner: &dyn WranglerRunner, dir: &Path) -> Result<WhoamiJson, String> {
    if !sandbox::is_logged_in(dir) {
        return Err(login_required("the Cloudflare account is not signed in"));
    }
    let out = runner.run(dir, &E1Command::Whoami, WHOAMI_TIMEOUT).await?;
    let text = String::from_utf8_lossy(&out.stdout);
    let json = text.find('{').map(|i| &text[i..]).unwrap_or("");
    let parsed: Option<WhoamiJson> = serde_json::from_str(json.trim()).ok();
    match parsed {
        Some(w) if out.success && w.logged_in => Ok(w),
        _ => match classify_failure(dir, &out.stderr, chrono::Utc::now()) {
            CfTokenError::LoginRequired | CfTokenError::RefreshFailed => Err(login_required(
                "the Cloudflare session expired or was revoked — sign in again",
            )),
            CfTokenError::Unsupported => Err(format!(
                "{CLOUDFLARE_WRANGLER_MISSING}: the managed wrangler does not support this command"
            )),
            _ => Err("Cloudflare account check failed (wrangler whoami)".into()),
        },
    }
}

/// The Cloudflare account to keep after a `whoami`. A pin survives only while
/// the signed-in identity can still see it: after a sign-in as another user it
/// is dropped (the account becomes unvalidated, the broker denies
/// `cloudflare_account_unvalidated` and the user picks again) — it is never
/// auto-replaced, even by a single visible account. Without a pin, a single
/// visible account is selected.
fn selected_cf_account(
    pinned: Option<&str>,
    visible: &[CfAccountRef],
) -> (Option<String>, Option<String>) {
    match pinned {
        Some(cur) => match visible.iter().find(|a| a.id == cur) {
            Some(a) => (Some(a.id.clone()), clean_optional(Some(a.name.clone()))),
            None => (None, None),
        },
        None if visible.len() == 1 => (
            Some(visible[0].id.clone()),
            clean_optional(Some(visible[0].name.clone())),
        ),
        None => (None, None),
    }
}

/// Validate under the held account lock: refresh the metadata from `whoami`,
/// remember the account list, auto-select the only Cloudflare account.
async fn validate_locked(
    db: &Db,
    root: &Path,
    id: &str,
    runner: &dyn WranglerRunner,
) -> Result<CloudflareValidation, String> {
    let dir = dir_in(root, id)?;
    let current = fetch_account(db, root, id).await?;
    let who = whoami(runner, &dir).await?;
    // whoami may have refreshed the session: never reuse a cached token across it.
    invalidate(id);
    let scopes: Option<String> = sandbox::read_auth_config(&dir)
        .and_then(|t| t.get("scopes").and_then(|v| v.as_array()).cloned())
        .map(|a| {
            let v: Vec<String> = a
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
            serde_json::to_string(&v).unwrap_or_default()
        });
    let (cf_id, cf_name) = selected_cf_account(current.cf_account_id.as_deref(), &who.accounts);
    if cf_id != current.cf_account_id {
        invalidate(id);
    }
    sqlx::query(
        "UPDATE cloudflare_accounts SET user_email = ?, scopes = COALESCE(?, scopes), wrangler_version = ?, \
         cf_account_id = ?, cf_account_name = ?, last_validated_at = ? WHERE id = ?",
    )
    .bind(&who.email)
    .bind(scopes)
    .bind(WRANGLER_PIN)
    .bind(&cf_id)
    .bind(&cf_name)
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(id)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    last_validated()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_string(), who.accounts.clone());
    Ok(CloudflareValidation {
        account: fetch_account(db, root, id).await?,
        cf_accounts: who.accounts,
    })
}

pub async fn validate_cloudflare_account_inner(
    db: &Db,
    root: &Path,
    id: &str,
    runner: &dyn WranglerRunner,
) -> Result<CloudflareValidation, String> {
    let lock = account_lock(id);
    let _guard = lock.lock().await;
    validate_locked(db, root, id, runner).await
}

pub async fn cloudflare_login_inner(
    db: &Db,
    root: &Path,
    id: &str,
    scope_preset: &str,
    runner: &dyn WranglerRunner,
) -> Result<CloudflareAccount, String> {
    let scopes = scopes_for_preset(scope_preset)?;
    fetch_account(db, root, id).await?;
    let dir = dir_in(root, id)?;
    let lock = account_lock(id);
    let _guard = lock.lock().await;
    sandbox::create_account_dir(&dir)
        .map_err(|e| format!("Failed to create the Cloudflare account dir: {e}"))?;
    invalidate(id);
    let out = runner
        .run(&dir, &E1Command::Login { scopes }, LOGIN_TIMEOUT)
        .await;
    invalidate(id);
    let out = out?;
    if !out.success || !sandbox::is_logged_in(&dir) {
        return Err("Cloudflare sign-in did not complete".into());
    }
    validate_locked(db, root, id, runner).await?;
    fetch_account(db, root, id).await
}

pub async fn cloudflare_logout_inner(
    db: &Db,
    root: &Path,
    id: &str,
    runner: &dyn WranglerRunner,
) -> Result<(), String> {
    fetch_account(db, root, id).await?;
    let dir = dir_in(root, id)?;
    let lock = account_lock(id);
    let _guard = lock.lock().await;
    invalidate(id);
    if sandbox::is_logged_in(&dir) {
        // Revokes the session server-side. A failure there only warns: the
        // local session is removed below either way, which is what signs the
        // account out of Devdy.
        match runner.run(&dir, &E1Command::Logout, LOGOUT_TIMEOUT).await {
            Ok(out) if out.success => {}
            Ok(_) => tracing::warn!(
                account = id,
                "wrangler logout failed; the session may not be revoked at Cloudflare"
            ),
            Err(_) => tracing::warn!(
                account = id,
                "wrangler logout did not run; the session may not be revoked at Cloudflare"
            ),
        }
    }
    let local = remove_local_session(&dir);
    invalidate(id);
    last_validated()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
    local?;
    if sandbox::is_logged_in(&dir) {
        return Err("Cloudflare sign-out failed: the local session is still present".into());
    }
    Ok(())
}

/// Delete the account's wrangler session file; already gone is fine.
fn remove_local_session(dir: &Path) -> Result<(), String> {
    match std::fs::remove_file(sandbox::auth_config_path(dir)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "Cloudflare sign-out failed: could not remove the local session ({})",
            e.kind()
        )),
    }
}

pub async fn update_cloudflare_account_inner(
    db: &Db,
    root: &Path,
    id: &str,
    label: Option<String>,
    tags: Option<String>,
    cf_account_id: Option<String>,
    runner: &dyn WranglerRunner,
) -> Result<CloudflareAccount, String> {
    let lock = account_lock(id);
    let _guard = lock.lock().await;
    // Read under the lock: a concurrent login / validation may change the pin.
    let current = fetch_account(db, root, id).await?;
    let label = clean_optional(label).unwrap_or(current.label.clone());
    let cf_account_id = clean_optional(cf_account_id);
    let cf_name = match cf_account_id.as_deref() {
        None => None,
        // Callers resend the current pin with every edit: it was checked when
        // it was set, so a label/tags edit needs no fresh sign-in check.
        Some(want) if Some(want) == current.cf_account_id.as_deref() => {
            current.cf_account_name.clone()
        }
        Some(want) => {
            let known = last_validated()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(id)
                .cloned();
            let list = match known {
                Some(l) => l,
                None => validate_locked(db, root, id, runner).await?.cf_accounts,
            };
            let found = list.iter().find(|a| a.id == want).ok_or_else(|| {
                format!("Cloudflare account {want} is not accessible to this sign-in — validate the account and pick one of its accounts")
            })?;
            clean_optional(Some(found.name.clone()))
        }
    };
    sqlx::query(
        "UPDATE cloudflare_accounts SET label = ?, tags = ?, cf_account_id = ?, cf_account_name = ? WHERE id = ?",
    )
    .bind(&label)
    .bind(clean_optional(tags))
    .bind(&cf_account_id)
    .bind(&cf_name)
    .bind(id)
    .execute(db)
    .await
    .map_err(|e| label_error(e, &label))?;
    if cf_account_id != current.cf_account_id {
        invalidate(id);
    }
    fetch_account(db, root, id).await
}

/// `app_data_dir` holds the account dir (`None` leaves it on disk).
pub async fn delete_cloudflare_account_inner(
    app_data_dir: Option<&Path>,
    db: &Db,
    id: &str,
) -> Result<(), String> {
    delete_cloudflare_account_rows(db, id).await?;
    if let Some(dir) = app_data_dir.and_then(|root| sandbox::account_dir(root, id)) {
        sandbox::remove_account_dir(&dir);
    }
    Ok(())
}

/// [`delete_cloudflare_account_inner`] without removing the account dir (a
/// device sync removes it once its transaction committed). Invalidates the
/// broker's token cache here, so every delete path does.
pub(crate) async fn delete_cloudflare_account_rows(db: &Db, id: &str) -> Result<(), String> {
    let lock = account_lock(id);
    let _guard = lock.lock().await;
    invalidate(id);
    let _ = sqlx::query(
        "UPDATE projects SET cloudflare_account_id = NULL WHERE cloudflare_account_id = ?",
    )
    .bind(id)
    .execute(db)
    .await;
    sqlx::query("DELETE FROM project_cloudflare_accounts WHERE account_id = ?")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("DELETE FROM cloudflare_accounts WHERE id = ?")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    super::project_git_accounts::repair_defaults(db, super::project_git_accounts::CLOUDFLARE, None)
        .await?;
    last_validated()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(id);
    Ok(())
}

// ------------------------------------------------------------- commands --

#[tauri::command]
pub async fn list_cloudflare_accounts(
    app: AppHandle,
    db: State<'_, Db>,
) -> Result<Vec<CloudflareAccount>, String> {
    list_cloudflare_accounts_inner(db.inner(), &root_of(&app)?).await
}

#[tauri::command]
pub async fn create_cloudflare_account(
    app: AppHandle,
    db: State<'_, Db>,
    label: String,
    tags: Option<String>,
) -> Result<CloudflareAccount, String> {
    let _sync = crate::sync_freeze::shared().await?;
    create_cloudflare_account_inner(db.inner(), &root_of(&app)?, &label, tags).await
}

/// `label` absent → unchanged; `tags` / `cfAccountId` are set as given (absent
/// or `null` clears). `cfAccountId` must be one of the accounts the last
/// validation listed.
#[tauri::command]
pub async fn update_cloudflare_account(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
    label: Option<String>,
    tags: Option<String>,
    cf_account_id: Option<String>,
) -> Result<CloudflareAccount, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let root = root_of(&app)?;
    let runner = runner_for(&dir_in(&root, &id)?);
    update_cloudflare_account_inner(
        db.inner(),
        &root,
        &id,
        label,
        tags,
        cf_account_id,
        runner.as_ref(),
    )
    .await
}

#[tauri::command]
pub async fn delete_cloudflare_account(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    delete_cloudflare_account_inner(app_data_dir(&app).ok().as_deref(), db.inner(), &id).await
}

#[tauri::command]
pub async fn cloudflare_login(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
    scope_preset: String,
) -> Result<CloudflareAccount, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let root = root_of(&app)?;
    let runner = runner_for(&dir_in(&root, &id)?);
    cloudflare_login_inner(db.inner(), &root, &id, &scope_preset, runner.as_ref()).await
}

#[tauri::command]
pub async fn cloudflare_logout(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    let root = root_of(&app)?;
    let runner = runner_for(&dir_in(&root, &id)?);
    cloudflare_logout_inner(db.inner(), &root, &id, runner.as_ref()).await
}

#[tauri::command]
pub async fn validate_cloudflare_account(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
) -> Result<CloudflareValidation, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let root = root_of(&app)?;
    let runner = runner_for(&dir_in(&root, &id)?);
    validate_cloudflare_account_inner(db.inner(), &root, &id, runner.as_ref()).await
}

/// Make `account_id` the project's default Cloudflare account (enabling it), or
/// clear the default with `None`.
#[tauri::command]
pub async fn set_project_cloudflare_account(
    db: State<'_, Db>,
    project_id: String,
    account_id: Option<String>,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    super::project_git_accounts::set_default(
        db.inner(),
        super::project_git_accounts::CLOUDFLARE,
        &project_id,
        account_id.as_deref(),
    )
    .await
}

#[tauri::command]
pub async fn managed_wrangler_status(app: AppHandle) -> Result<ManagedWranglerStatus, String> {
    Ok(wrangler::status_in(&wrangler::tools_dir(&app_data_dir(
        &app,
    )?)))
}

#[tauri::command]
pub async fn install_managed_wrangler(app: AppHandle) -> Result<ManagedWranglerStatus, String> {
    wrangler::install_into(&wrangler::tools_dir(&app_data_dir(&app)?)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloudflare::token::test_support::{write_state, FakeWrangler, Refresh};
    use crate::cloudflare::token::{access_token, is_cached};
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_db() -> Db {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        for sql in [
            "CREATE TABLE projects (id TEXT PRIMARY KEY, cloudflare_account_id TEXT)",
            "CREATE TABLE cloudflare_accounts (id TEXT PRIMARY KEY, label TEXT NOT NULL, auth_method TEXT NOT NULL DEFAULT 'oauth' CHECK (auth_method IN ('oauth')), cf_account_id TEXT, cf_account_name TEXT, user_email TEXT, scopes TEXT, wrangler_version TEXT, tags TEXT, last_validated_at TEXT, created_at TEXT NOT NULL)",
            "CREATE UNIQUE INDEX idx_cf_label ON cloudflare_accounts (lower(trim(label)))",
            "CREATE TABLE project_cloudflare_accounts (project_id TEXT, account_id TEXT, created_at TEXT, PRIMARY KEY (project_id, account_id))",
            "INSERT INTO projects (id) VALUES ('p1')",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }
        pool
    }

    fn root() -> PathBuf {
        std::env::temp_dir().join(format!("devdy-cf-cmd-{}", Uuid::new_v4()))
    }

    #[test]
    fn scope_presets() {
        assert_eq!(scopes_for_preset("full").unwrap(), None);
        let read = scopes_for_preset("read").unwrap().unwrap();
        assert!(read.contains(&"account:read".to_string()));
        assert!(!read
            .iter()
            .any(|s| s.ends_with(":write") || s == "offline_access"));
        let deploy = scopes_for_preset("deploy").unwrap().unwrap();
        assert!(
            deploy.contains(&"workers_scripts:write".to_string())
                && deploy.contains(&"user:read".to_string())
        );
        assert!(scopes_for_preset("admin").is_err());
    }

    #[tokio::test]
    async fn create_login_validate_and_labels() {
        let db = mem_db().await;
        let root = root();
        let a = create_cloudflare_account_inner(&db, &root, " Main ", None)
            .await
            .unwrap();
        assert_eq!(a.label, "Main");
        assert_eq!(a.auth_method, "oauth");
        assert!(!a.logged_in);
        assert!(root.join(&a.id).join(".wrangler").is_dir());
        let dup = create_cloudflare_account_inner(&db, &root, "main", None)
            .await
            .err()
            .unwrap();
        assert!(dup.contains("already exists"), "{dup}");

        let w = FakeWrangler::new(Refresh::Fail);
        // Validate before sign-in → the login-required sentinel, no wrangler call.
        let e = validate_cloudflare_account_inner(&db, &root, &a.id, w.as_ref())
            .await
            .err()
            .unwrap();
        assert!(e.starts_with(CLOUDFLARE_LOGIN_REQUIRED), "{e}");
        assert!(w.other.lock().unwrap().is_empty());

        let acc = cloudflare_login_inner(&db, &root, &a.id, "read", w.as_ref())
            .await
            .unwrap();
        assert!(acc.logged_in);
        // The single Cloudflare account is selected automatically.
        assert_eq!(acc.cf_account_id.as_deref(), Some("cf-acc-1"));
        assert_eq!(acc.cf_account_name.as_deref(), Some("Main"));
        assert_eq!(acc.user_email.as_deref(), Some("me@example.com"));
        assert_eq!(acc.wrangler_version.as_deref(), Some(WRANGLER_PIN));
        assert_eq!(acc.scopes, vec!["account:read", "user:read"]);
        let calls = w.other.lock().unwrap().clone();
        assert!(
            matches!(&calls[0], E1Command::Login { scopes: Some(s) } if s.contains(&"account:read".to_string()))
        );

        let v = validate_cloudflare_account_inner(&db, &root, &a.id, w.as_ref())
            .await
            .unwrap();
        assert_eq!(
            v.cf_accounts,
            vec![CfAccountRef {
                id: "cf-acc-1".into(),
                name: "Main".into()
            }]
        );
        // Serialized camelCase as the contract says.
        let json = serde_json::to_value(&v).unwrap();
        assert!(json.get("cfAccounts").is_some());
        assert!(
            json["account"].get("cfAccountId").is_some()
                && json["account"].get("loggedIn").is_some()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// Invariant 10 (command paths): logout / re-login / account change / delete
    /// drop the broker's cached token.
    #[tokio::test]
    async fn mutations_invalidate_the_token_cache() {
        let db = mem_db().await;
        let root = root();
        let a = create_cloudflare_account_inner(&db, &root, "Main", None)
            .await
            .unwrap();
        let dir = root.join(&a.id);
        let w = FakeWrangler::new(Refresh::Fail);
        *w.whoami.lock().unwrap() = r#"{"loggedIn":true,"email":"me@example.com","accounts":[{"id":"cf-1","name":"One"},{"id":"cf-2","name":"Two"}]}"#.into();
        cloudflare_login_inner(&db, &root, &a.id, "full", w.as_ref())
            .await
            .unwrap();
        let warm = |w: std::sync::Arc<FakeWrangler>, id: String, dir: PathBuf| async move {
            access_token(&id, &dir, w.as_ref(), chrono::Utc::now)
                .await
                .unwrap();
            assert!(is_cached(&id));
        };

        // Two Cloudflare accounts: none picked automatically; an unknown one is refused.
        let acc = fetch_account(&db, &root, &a.id).await.unwrap();
        assert_eq!(acc.cf_account_id, None);
        let e = update_cloudflare_account_inner(
            &db,
            &root,
            &a.id,
            None,
            None,
            Some("cf-9".into()),
            w.as_ref(),
        )
        .await
        .err()
        .unwrap();
        assert!(e.contains("not accessible"), "{e}");

        warm(w.clone(), a.id.clone(), dir.clone()).await;
        let acc = update_cloudflare_account_inner(
            &db,
            &root,
            &a.id,
            None,
            Some("t".into()),
            Some("cf-2".into()),
            w.as_ref(),
        )
        .await
        .unwrap();
        assert_eq!(acc.cf_account_name.as_deref(), Some("Two"));
        assert!(!is_cached(&a.id), "account change");

        warm(w.clone(), a.id.clone(), dir.clone()).await;
        // Label-only update keeps the target and the cache.
        update_cloudflare_account_inner(
            &db,
            &root,
            &a.id,
            Some("Renamed".into()),
            None,
            Some("cf-2".into()),
            w.as_ref(),
        )
        .await
        .unwrap();
        assert!(is_cached(&a.id));

        cloudflare_logout_inner(&db, &root, &a.id, w.as_ref())
            .await
            .unwrap();
        assert!(!is_cached(&a.id), "logout");
        assert!(!sandbox::is_logged_in(&dir));
        assert!(w.other.lock().unwrap().contains(&E1Command::Logout));

        cloudflare_login_inner(&db, &root, &a.id, "deploy", w.as_ref())
            .await
            .unwrap();
        warm(w.clone(), a.id.clone(), dir.clone()).await;
        cloudflare_login_inner(&db, &root, &a.id, "deploy", w.as_ref())
            .await
            .unwrap();
        assert!(!is_cached(&a.id), "re-login");

        write_state(
            &dir,
            "T",
            chrono::Utc::now() + chrono::Duration::hours(1),
            Some("R"),
        );
        warm(w.clone(), a.id.clone(), dir.clone()).await;
        sqlx::query("UPDATE projects SET cloudflare_account_id = ? WHERE id = 'p1'")
            .bind(&a.id)
            .execute(&db)
            .await
            .unwrap();
        delete_cloudflare_account_rows(&db, &a.id).await.unwrap();
        assert!(!is_cached(&a.id), "delete (device-sync path)");
        let p: Option<String> =
            sqlx::query("SELECT cloudflare_account_id FROM projects WHERE id = 'p1'")
                .fetch_one(&db)
                .await
                .unwrap()
                .get(0);
        assert_eq!(p, None);
        assert!(dir.exists(), "rows-only delete keeps the dir");
        let _ = std::fs::remove_dir_all(root);
    }

    /// The UI resends the current pin and tags with every edit: an unchanged pin
    /// is kept without a fresh validation (no wrangler call, works signed out).
    #[tokio::test]
    async fn update_with_the_current_pin_skips_validation() {
        let db = mem_db().await;
        let root = root();
        let a = create_cloudflare_account_inner(&db, &root, "Main", Some("prod".into()))
            .await
            .unwrap();
        let w = FakeWrangler::new(Refresh::Fail);
        cloudflare_login_inner(&db, &root, &a.id, "read", w.as_ref())
            .await
            .unwrap();
        cloudflare_logout_inner(&db, &root, &a.id, w.as_ref())
            .await
            .unwrap();
        let calls = w.other.lock().unwrap().len();
        let acc = update_cloudflare_account_inner(
            &db,
            &root,
            &a.id,
            Some("Renamed".into()),
            Some("prod".into()),
            Some("cf-acc-1".into()),
            w.as_ref(),
        )
        .await
        .unwrap();
        assert_eq!(acc.label, "Renamed");
        assert_eq!(acc.tags.as_deref(), Some("prod"));
        assert_eq!(acc.cf_account_id.as_deref(), Some("cf-acc-1"));
        assert_eq!(acc.cf_account_name.as_deref(), Some("Main"));
        assert_eq!(w.other.lock().unwrap().len(), calls, "no wrangler call");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_pin_the_sign_in_cannot_see_is_dropped() {
        let r = |id: &str, name: &str| CfAccountRef {
            id: id.into(),
            name: name.into(),
        };
        let two = [r("x", "X"), r("y", "Y")];
        assert_eq!(
            selected_cf_account(Some("x"), &two),
            (Some("x".into()), Some("X".into()))
        );
        // Another user: the old pin goes, the single visible one is NOT taken.
        assert_eq!(selected_cf_account(Some("x"), &[r("y", "Y")]), (None, None));
        assert_eq!(
            selected_cf_account(None, &[r("y", "Y")]),
            (Some("y".into()), Some("Y".into()))
        );
        assert_eq!(selected_cf_account(None, &two), (None, None));
        assert_eq!(selected_cf_account(Some("x"), &[]), (None, None));
        // An empty Cloudflare account name is stored as NULL, not ''.
        assert_eq!(
            selected_cf_account(None, &[r("y", " ")]),
            (Some("y".into()), None)
        );
        assert_eq!(
            selected_cf_account(Some("x"), &[r("x", "")]),
            (Some("x".into()), None)
        );
    }

    /// Re-login as another Cloudflare user (A sees X, B only Y) clears the pin.
    #[tokio::test]
    async fn relogin_as_another_user_clears_the_pin() {
        let db = mem_db().await;
        let root = root();
        let a = create_cloudflare_account_inner(&db, &root, "Main", None)
            .await
            .unwrap();
        let w = FakeWrangler::new(Refresh::Fail);
        *w.whoami.lock().unwrap() =
            r#"{"loggedIn":true,"email":"a@example.com","accounts":[{"id":"cf-x","name":"X"}]}"#
                .into();
        let acc = cloudflare_login_inner(&db, &root, &a.id, "read", w.as_ref())
            .await
            .unwrap();
        assert_eq!(acc.cf_account_id.as_deref(), Some("cf-x"));
        *w.whoami.lock().unwrap() =
            r#"{"loggedIn":true,"email":"b@example.com","accounts":[{"id":"cf-y","name":"Y"}]}"#
                .into();
        let acc = cloudflare_login_inner(&db, &root, &a.id, "read", w.as_ref())
            .await
            .unwrap();
        assert_eq!(acc.cf_account_id, None);
        assert_eq!(acc.cf_account_name, None);
        assert_eq!(acc.user_email.as_deref(), Some("b@example.com"));
        // A later explicit Validate with no pin applies the usual rule: the
        // only visible account is selected.
        let v = validate_cloudflare_account_inner(&db, &root, &a.id, w.as_ref())
            .await
            .unwrap();
        assert_eq!(v.account.cf_account_id.as_deref(), Some("cf-y"));
        let _ = std::fs::remove_dir_all(root);
    }

    /// A Cloudflare-side revoke failure only warns: the local session is gone, Ok.
    #[tokio::test]
    async fn logout_revoke_failure_still_signs_out_locally() {
        let db = mem_db().await;
        let root = root();
        let a = create_cloudflare_account_inner(&db, &root, "Main", None)
            .await
            .unwrap();
        let w = FakeWrangler::new(Refresh::Fail);
        cloudflare_login_inner(&db, &root, &a.id, "read", w.as_ref())
            .await
            .unwrap();
        w.logout_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let dir = root.join(&a.id);
        assert!(sandbox::is_logged_in(&dir));
        cloudflare_logout_inner(&db, &root, &a.id, w.as_ref())
            .await
            .unwrap();
        assert!(!sandbox::is_logged_in(&dir));
        assert!(w.other.lock().unwrap().contains(&E1Command::Logout));
        let _ = std::fs::remove_dir_all(root);
    }

    /// The local session cannot be removed → Err, never a silent Ok.
    #[tokio::test]
    async fn logout_local_removal_failure_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let db = mem_db().await;
        let root = root();
        let a = create_cloudflare_account_inner(&db, &root, "Main", None)
            .await
            .unwrap();
        let w = FakeWrangler::new(Refresh::Fail);
        cloudflare_login_inner(&db, &root, &a.id, "read", w.as_ref())
            .await
            .unwrap();
        w.logout_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let dir = root.join(&a.id);
        let cfg_dir = sandbox::auth_config_path(&dir)
            .parent()
            .unwrap()
            .to_path_buf();
        let before = std::fs::metadata(&cfg_dir).unwrap().permissions();
        std::fs::set_permissions(&cfg_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let r = cloudflare_logout_inner(&db, &root, &a.id, w.as_ref()).await;
        std::fs::set_permissions(&cfg_dir, before).unwrap();
        let e = r.err().expect("local removal failure must be an error");
        assert!(e.contains("could not remove the local session"), "{e}");
        assert!(sandbox::is_logged_in(&dir));
        let _ = std::fs::remove_dir_all(root);
    }

    /// Picking a Cloudflare account without a name stores NULL, not ''.
    #[tokio::test]
    async fn update_never_stores_an_empty_account_name() {
        let db = mem_db().await;
        let root = root();
        let a = create_cloudflare_account_inner(&db, &root, "Main", None)
            .await
            .unwrap();
        let w = FakeWrangler::new(Refresh::Fail);
        *w.whoami.lock().unwrap() = r#"{"loggedIn":true,"email":"me@example.com","accounts":[{"id":"cf-1","name":""},{"id":"cf-2","name":"Two"}]}"#.into();
        cloudflare_login_inner(&db, &root, &a.id, "read", w.as_ref())
            .await
            .unwrap();
        let acc = update_cloudflare_account_inner(
            &db,
            &root,
            &a.id,
            None,
            None,
            Some("cf-1".into()),
            w.as_ref(),
        )
        .await
        .unwrap();
        assert_eq!(acc.cf_account_id.as_deref(), Some("cf-1"));
        assert_eq!(acc.cf_account_name, None);
        let _ = std::fs::remove_dir_all(root);
    }
}
