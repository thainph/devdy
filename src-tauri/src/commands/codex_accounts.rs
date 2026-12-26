//! Multiple Codex (ChatGPT) accounts, isolated by `CODEX_HOME` — the Codex
//! counterpart of `claude_accounts`.
//!
//! Each account owns `<app_data>/codex-accounts/<id>` (0700) with a minimal
//! `config.toml` Devdy writes; codex itself writes the credential
//! (`auth.json`, 0600). Devdy never reads or copies it. Sign-in, account and
//! rate-limit reads and sign-out go through `codex app-server` JSON-RPC
//! (`codex_app_server`). No account = the legacy global `~/.codex`.
//!
//! Errors meant for the UI to key on are `{"code","message"}` JSON strings
//! (see [`account_error`]); engine resolve failures keep the
//! `{"code":"engine_*",…}` shape of `runs::sidecar::engine_error`.

use crate::commands::account_balance::{self, BalanceConfig, BalanceRecommendation};
use crate::commands::codex_app_server::{
    self as rpc, AccountInfo, AppServer, LoginMethod, LoginOutcome, LoginStart, RpcError,
};
use crate::commands::stats::BudgetStatus;
use crate::db::Db;
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

const STATUS_UNKNOWN: &str = "unknown";
const STATUS_READY: &str = "ready";
const STATUS_NEEDS_LOGIN: &str = "needs_login";
const STATUS_ERROR: &str = "error";

/// Another Codex sign-in is already running in Devdy (one at a time: the
/// browser flow uses codex's fixed callback port).
pub const ERR_LOGIN_BUSY: &str = "codex_login_busy";
/// `127.0.0.1:1455` is taken by another process — offer the device code.
pub const ERR_LOGIN_PORT_BUSY: &str = "codex_login_port_busy";
pub const ERR_LOGIN_CANCELLED: &str = "codex_login_cancelled";
pub const ERR_LOGIN_TIMEOUT: &str = "codex_login_timeout";
pub const ERR_LOGIN_FAILED: &str = "codex_login_failed";
/// The account has no (valid) login.
pub const ERR_NOT_LOGGED_IN: &str = "codex_not_logged_in";
pub const ERR_NOT_FOUND: &str = "codex_account_not_found";
/// A run's thread lives under a Codex account that has since been removed, so
/// it can't be resumed (its rollout went with the account's home).
pub const ERR_ACCOUNT_MISSING: &str = "codex_account_missing";
pub const ERR_LABEL_REQUIRED: &str = "codex_label_required";
pub const ERR_LABEL_TAKEN: &str = "codex_label_taken";
/// `codex app-server` could not be started or stopped answering.
pub const ERR_APP_SERVER: &str = "codex_app_server_failed";
pub const ERR_INVALID: &str = "codex_invalid_request";
/// A live (or launching) run still uses the account: it can't be deleted now.
pub const ERR_IN_USE: &str = "codex_account_in_use";
/// The account's home is not a directory Devdy manages (`codex-accounts/<uuid>`),
/// so Devdy refuses to write to, sign out of or delete it.
pub const ERR_HOME_INVALID: &str = "codex_account_home_invalid";

/// The `{ code, message }` error string commands return.
pub fn account_error(code: &str, message: impl Into<String>) -> String {
    json!({ "code": code, "message": message.into() }).to_string()
}

/// The code of an [`account_error`] string, if it is one.
pub fn account_error_code(err: &str) -> Option<String> {
    let v: Value = serde_json::from_str(err).ok()?;
    let code = v.get("code")?.as_str()?;
    code.starts_with("codex_").then(|| code.to_string())
}

/// Keep provider text short in errors shown to the user.
fn short(text: &str) -> String {
    let t = text.trim();
    match t.char_indices().nth(200) {
        Some((i, _)) => format!("{}…", &t[..i]),
        None => t.to_string(),
    }
}

fn app_server_error(e: RpcError) -> String {
    account_error(ERR_APP_SERVER, short(&e.message))
}

#[derive(Debug, Serialize, Clone)]
pub struct CodexAccount {
    pub id: String,
    pub label: String,
    pub codex_home: String,
    pub email: Option<String>,
    /// `chatgpt` (codex's account type) once signed in.
    pub auth_mode: Option<String>,
    /// `plus` | `pro` | `team` | … as codex reports it.
    pub plan_type: Option<String>,
    pub workspace_name: Option<String>,
    pub status: String,
    pub is_default: bool,
    pub last_checked_at: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Serialize, Clone)]
pub struct CodexValidation {
    pub logged_in: bool,
    pub status: String,
    pub email: Option<String>,
    pub auth_mode: Option<String>,
    pub plan_type: Option<String>,
    pub workspace_name: Option<String>,
}

/// The account a runtime operation (run, probe) uses. Holds a launch lease on
/// the account (see [`AccountLease`]) for as long as any clone of it lives:
/// keep it until the spawned process is registered (runs) or gone (probes).
#[derive(Debug, Clone)]
pub struct CodexRuntimeAccount {
    pub id: String,
    pub label: String,
    pub codex_home: PathBuf,
    /// `None` only for values built outside [`resolve_runtime_account`] (tests).
    pub lease: Option<Arc<AccountLease>>,
}

const ACCOUNT_COLUMNS: &str =
    "id, label, codex_home, email, auth_mode, plan_type, workspace_name, \
                               status, is_default, last_checked_at, created_at";

fn row_to_account(row: &sqlx::sqlite::SqliteRow) -> CodexAccount {
    CodexAccount {
        id: row.get("id"),
        label: row.get("label"),
        codex_home: row.get("codex_home"),
        email: row.get("email"),
        auth_mode: row.get("auth_mode"),
        plan_type: row.get("plan_type"),
        workspace_name: row.get("workspace_name"),
        status: row.get("status"),
        is_default: row.get::<i64, _>("is_default") != 0,
        last_checked_at: row.get("last_checked_at"),
        created_at: row.get("created_at"),
    }
}

fn clean_label(label: &str) -> Result<String, String> {
    let label = label.trim();
    if label.is_empty() {
        Err(account_error(
            ERR_LABEL_REQUIRED,
            "Codex account label is required",
        ))
    } else {
        Ok(label.to_string())
    }
}

fn label_error(label: &str, e: sqlx::Error) -> String {
    if e.to_string().contains("UNIQUE") {
        account_error(
            ERR_LABEL_TAKEN,
            format!("A Codex account labelled '{label}' already exists."),
        )
    } else {
        e.to_string()
    }
}

async fn fetch_account(db: &Db, id: &str) -> Result<CodexAccount, String> {
    let row = sqlx::query(&format!(
        "SELECT {ACCOUNT_COLUMNS} FROM codex_accounts WHERE id = ?"
    ))
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| account_error(ERR_NOT_FOUND, "Codex account not found"))?;
    Ok(row_to_account(&row))
}

// ── Account homes ───────────────────────────────────────────────────────────

const ROOT_DIR: &str = "codex-accounts";
const MIN_CONFIG: &str = "# Managed by Devdy: this account's own CODEX_HOME.\n\
                          # The ChatGPT login lives in auth.json next to this file.\n\
                          cli_auth_credentials_store = \"file\"\n";

/// Prefix of a home being deleted (renamed aside inside the root first).
const TRASH_PREFIX: &str = ".trash-";

/// `<app_data>/codex-accounts`, registered on first use for the code paths
/// that have no `AppHandle` (run spawns, probes).
static MANAGED_ROOT: OnceLock<PathBuf> = OnceLock::new();

fn codex_accounts_root(app: &AppHandle) -> Result<PathBuf, String> {
    let root = app
        .path()
        .app_data_dir()
        .map(|p| p.join(ROOT_DIR))
        .map_err(|e| e.to_string())?;
    let _ = MANAGED_ROOT.set(root.clone());
    Ok(root)
}

/// A home of an account that no longer has a row (removed from another device
/// by device sync, which drops only the row: the login there may still be
/// wanted if the account comes back) is kept this long after its last change,
/// then signed out of and deleted at startup.
pub const ORPHAN_HOME_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// `.trash-<account id>-<random>`: the account id is recoverable, so a
/// startup after a crash mid-delete knows whose home it is.
fn trash_name(id: &str) -> String {
    format!("{TRASH_PREFIX}{id}-{}", Uuid::new_v4())
}

/// The account id a [`trash_name`] encodes.
fn trash_account_id(name: &str) -> Option<String> {
    let rest = name.strip_prefix(TRASH_PREFIX)?;
    let id = rest.get(..36)?;
    (rest.as_bytes().get(36) == Some(&b'-') && Uuid::parse_str(id).is_ok()).then(|| id.to_string())
}

/// Startup: register the accounts root, then (in the background) reconcile it
/// with the database — see [`reconcile_managed_root`].
pub fn init_managed_root(app: &AppHandle, db: &Db) {
    let Ok(root) = codex_accounts_root(app) else {
        return;
    };
    let db = db.clone();
    tauri::async_runtime::spawn(async move {
        reconcile_managed_root(&db, &root, ORPHAN_HOME_MAX_AGE).await;
    });
}

/// Bring `root` back in line with the `codex_accounts` rows:
/// - a home renamed aside by a delete that never committed (`.trash-<id>-…`
///   while row `id` still exists) is moved back to `<root>/<id>` — it holds
///   the account's login and transcripts; one whose row is gone is deleted;
/// - a `<root>/<uuid>` home without a row, untouched for `max_age`, is signed
///   out of (best effort, when it has a login) and deleted.
///
/// Anything else (unparseable names, a trash whose home was recreated meanwhile)
/// is left alone and logged.
pub async fn reconcile_managed_root(db: &Db, root: &Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let ids: std::collections::HashSet<String> =
        match sqlx::query_scalar::<_, String>("SELECT id FROM codex_accounts")
            .fetch_all(db)
            .await
        {
            Ok(ids) => ids.into_iter().collect(),
            // Without the rows nothing can be told apart: touch nothing.
            Err(_) => return,
        };
    let mut orphans = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if !path.is_dir() || path.is_symlink() {
            continue;
        }
        if name.starts_with(TRASH_PREFIX) {
            match trash_account_id(&name) {
                Some(id) if ids.contains(&id) => {
                    let home = root.join(&id);
                    if home.exists() {
                        tracing::warn!(account = %id, "codex account home exists next to its trash; trash kept");
                    } else if std::fs::rename(&path, &home).is_err() {
                        tracing::warn!(account = %id, "could not restore the codex account home");
                    }
                }
                Some(_) => {
                    let _ = std::fs::remove_dir_all(&path);
                }
                None => tracing::warn!(name = %name, "unrecognised codex account trash kept"),
            }
        } else if Uuid::parse_str(&name).is_ok()
            && !ids.contains(&name)
            && !lifecycle_busy(&name)
            && last_change_age(&path).is_some_and(|age| age >= max_age)
        {
            orphans.push((name, path));
        }
    }
    for (id, home) in orphans {
        remove_orphan_home(db, root, &id, &home).await;
    }
}

/// How long ago the home or anything directly in it last changed.
fn last_change_age(home: &Path) -> Option<Duration> {
    let mtime = |p: &Path| std::fs::symlink_metadata(p).and_then(|m| m.modified()).ok();
    let mut newest = mtime(home)?;
    if let Ok(entries) = std::fs::read_dir(home) {
        for t in entries.flatten().filter_map(|e| mtime(&e.path())) {
            newest = newest.max(t);
        }
    }
    std::time::SystemTime::now()
        .duration_since(newest)
        .ok()
        .or(Some(Duration::ZERO))
}

/// Sign out of (best effort) and delete an orphaned home, under a delete mark
/// so nothing launches on it meanwhile, and only while still row-less.
async fn remove_orphan_home(db: &Db, root: &Path, id: &str, home: &Path) {
    let Ok(_deleting) = begin_delete(id) else {
        return;
    };
    let row: Option<i64> = sqlx::query_scalar("SELECT 1 FROM codex_accounts WHERE id = ?")
        .bind(id)
        .fetch_optional(db)
        .await
        .unwrap_or(Some(1));
    let Ok(home) = checked_home(root, home, id) else {
        return;
    };
    if row.is_some() {
        return;
    }
    if has_credential(&home) {
        let signed_out = tokio::time::timeout(Duration::from_secs(30), async {
            let server = AppServer::start(&home, "Codex sign-out").await?;
            let out = rpc::logout(&server.rpc).await.map_err(app_server_error);
            server.shutdown().await;
            out
        })
        .await;
        if !matches!(signed_out, Ok(Ok(()))) {
            tracing::warn!(
                account = id,
                "codex sign-out of an orphaned home failed; deleting it anyway"
            );
        }
    }
    let trash = home.with_file_name(trash_name(id));
    if std::fs::rename(&home, &trash).is_ok() {
        let _ = std::fs::remove_dir_all(&trash);
    }
}

/// The checked, canonical home of account `id` under `root`: `id` must be a
/// UUID and `home` must resolve (symlinks included) to `<root>/<id>`. Every
/// write, sign-out and delete goes through this first.
fn checked_home(root: &Path, home: &Path, id: &str) -> Result<PathBuf, String> {
    let invalid = || {
        account_error(
            ERR_HOME_INVALID,
            "Codex account home is not managed by Devdy",
        )
    };
    if Uuid::parse_str(id).is_err() || home.file_name().is_none_or(|n| n != id) {
        return Err(invalid());
    }
    let root = std::fs::canonicalize(root).map_err(|_| invalid())?;
    let resolved = if home.exists() {
        std::fs::canonicalize(home).map_err(|_| invalid())?
    } else {
        std::fs::canonicalize(home.parent().ok_or_else(invalid)?)
            .map_err(|_| invalid())?
            .join(id)
    };
    if resolved.starts_with(&root)
        && resolved.parent() == Some(root.as_path())
        && resolved.file_name() == Some(id.as_ref())
    {
        Ok(resolved)
    } else {
        Err(invalid())
    }
}

/// [`checked_home`] against the registered root. Without one (unit tests
/// only: the app registers it at startup) the home's own `codex-accounts`
/// parent stands in, minus the UUID requirement.
fn guard_home(home: &Path, id: &str) -> Result<PathBuf, String> {
    if let Some(root) = MANAGED_ROOT.get() {
        return checked_home(root, home, id);
    }
    let parent = home
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == ROOT_DIR))
        .ok_or_else(|| {
            account_error(
                ERR_HOME_INVALID,
                "Codex account home is not managed by Devdy",
            )
        })?;
    if !id.is_empty() && home.file_name().is_some_and(|n| n == id) {
        let canonical = std::fs::canonicalize(parent).map_err(|e| e.to_string())?;
        if !home.exists() || std::fs::canonicalize(home).ok() == Some(canonical.join(id)) {
            return Ok(canonical.join(id));
        }
    }
    Err(account_error(
        ERR_HOME_INVALID,
        "Codex account home is not managed by Devdy",
    ))
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

/// Create the home (0700) and its minimal `config.toml` when missing. Never
/// copies anything from `~/.codex`.
pub fn prepare_home(home: &Path) -> Result<(), String> {
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    set_mode(home, 0o700).map_err(|e| e.to_string())?;
    let config = home.join("config.toml");
    if !config.exists() {
        std::fs::write(&config, MIN_CONFIG).map_err(|e| e.to_string())?;
        set_mode(&config, 0o600).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Re-tighten permissions after codex wrote the credential.
fn secure_home(home: &Path) {
    let _ = set_mode(home, 0o700);
    let auth = home.join("auth.json");
    if auth.exists() {
        let _ = set_mode(&auth, 0o600);
    }
}

fn has_credential(home: &Path) -> bool {
    home.join("auth.json").exists()
}

// ── Account lifecycle ───────────────────────────────────────────────────────
//
// What is happening to each account's home right now. Launches (run start /
// resume / warm reuse, translate, probes, model discovery, validate) and
// sign-ins hold a lease; a delete marks the account `deleting` before it
// checks anything and keeps the mark until it is done. So:
// - a launch or sign-in never starts on an account being deleted (it can't
//   recreate `<root>/<id>` behind the delete);
// - a delete never starts while a launch holds the account ([`ERR_IN_USE`])
//   and waits for its sign-in to exit (cancelled) before touching the home.
// The state lives under a std mutex that is never held across an await.

#[derive(Default, Debug)]
struct Lifecycle {
    launching: usize,
    logging_in: usize,
    deleting: bool,
}

impl Lifecycle {
    fn is_empty(&self) -> bool {
        self.launching == 0 && self.logging_in == 0 && !self.deleting
    }
}

fn lifecycles() -> &'static StdMutex<std::collections::HashMap<String, Lifecycle>> {
    static STATES: OnceLock<StdMutex<std::collections::HashMap<String, Lifecycle>>> =
        OnceLock::new();
    STATES.get_or_init(Default::default)
}

fn with_lifecycle<T>(id: &str, f: impl FnOnce(&mut Lifecycle) -> T) -> T {
    let mut map = lifecycles().lock().unwrap_or_else(|e| e.into_inner());
    let state = map.entry(id.to_string()).or_default();
    let out = f(state);
    if state.is_empty() {
        map.remove(id);
    }
    out
}

fn being_deleted_error() -> String {
    account_error(ERR_ACCOUNT_MISSING, "This Codex account is being removed.")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeaseKind {
    Launch,
    Login,
}

/// A launch or sign-in in progress on an account; released on drop.
#[derive(Debug)]
pub struct AccountLease {
    id: String,
    kind: LeaseKind,
}

impl Drop for AccountLease {
    fn drop(&mut self) {
        with_lifecycle(&self.id, |s| match self.kind {
            LeaseKind::Launch => s.launching = s.launching.saturating_sub(1),
            LeaseKind::Login => s.logging_in = s.logging_in.saturating_sub(1),
        });
    }
}

fn begin(id: &str, kind: LeaseKind) -> Result<AccountLease, String> {
    with_lifecycle(id, |s| {
        if s.deleting {
            return Err(being_deleted_error());
        }
        match kind {
            LeaseKind::Launch => s.launching += 1,
            LeaseKind::Login => s.logging_in += 1,
        }
        Ok(AccountLease {
            id: id.to_string(),
            kind,
        })
    })
}

/// Take a launch lease on `id` (refused while it is being deleted).
fn begin_launch(id: &str) -> Result<AccountLease, String> {
    begin(id, LeaseKind::Launch)
}

/// Take a sign-in lease on `id` (refused while it is being deleted).
fn begin_login(id: &str) -> Result<AccountLease, String> {
    begin(id, LeaseKind::Login)
}

/// The `deleting` mark of one delete; cleared on drop.
#[derive(Debug)]
pub struct DeleteMark(String);

impl Drop for DeleteMark {
    fn drop(&mut self) {
        with_lifecycle(&self.0, |s| s.deleting = false);
    }
}

/// Mark `id` as being deleted: from here on launches and sign-ins of it are
/// refused. Refused ([`ERR_IN_USE`]) while a launch holds it or another
/// delete runs; a sign-in in progress is left to the caller
/// ([`wait_logins_gone`]).
fn begin_delete(id: &str) -> Result<DeleteMark, String> {
    with_lifecycle(id, |s| {
        if s.deleting || s.launching > 0 {
            return Err(account_error(
                ERR_IN_USE,
                "A session is starting on this Codex account. Try again once it has started.",
            ));
        }
        s.deleting = true;
        Ok(DeleteMark(id.to_string()))
    })
}

fn peek_lifecycle<T>(id: &str, f: impl FnOnce(Option<&Lifecycle>) -> T) -> T {
    let map = lifecycles().lock().unwrap_or_else(|e| e.into_inner());
    f(map.get(id))
}

fn is_deleting(id: &str) -> bool {
    peek_lifecycle(id, |s| s.is_some_and(|s| s.deleting))
}

fn logins_running(id: &str) -> usize {
    peek_lifecycle(id, |s| s.map_or(0, |s| s.logging_in))
}

/// Whether anything (launch, sign-in, delete) holds account `id` right now.
fn lifecycle_busy(id: &str) -> bool {
    peek_lifecycle(id, |s| s.is_some())
}

/// Cancel every sign-in of `id` (also one that took its lease but not yet its
/// slot) until none holds the account — each holds its lease until its
/// app-server has exited, so nothing writes the home any more. Still running
/// after `wait` → `codex_login_busy`.
async fn wait_logins_gone(id: &str, wait: Duration) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        cancel_login_for(id);
        if logins_running(id) == 0 {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(account_error(
                ERR_LOGIN_BUSY,
                "The Codex sign-in of this account is still stopping.",
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ── CRUD ────────────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn list_codex_accounts(db: State<'_, Db>) -> Result<Vec<CodexAccount>, String> {
    list_codex_accounts_inner(db.inner()).await
}

pub async fn list_codex_accounts_inner(db: &Db) -> Result<Vec<CodexAccount>, String> {
    let rows = sqlx::query(&format!(
        "SELECT {ACCOUNT_COLUMNS} FROM codex_accounts ORDER BY label COLLATE NOCASE ASC, created_at ASC"
    ))
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(row_to_account).collect())
}

#[tauri::command]
pub async fn create_codex_account(
    app: AppHandle,
    db: State<'_, Db>,
    label: String,
) -> Result<CodexAccount, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let root = codex_accounts_root(&app)?;
    let account = create_codex_account_in(db.inner(), &root, &label).await?;
    crate::runs::session_watcher::refresh_codex_watch(db.inner().clone());
    Ok(account)
}

/// Create an account whose home is `<root>/<new id>`. The first account
/// becomes the default.
pub async fn create_codex_account_in(
    db: &Db,
    root: &Path,
    label: &str,
) -> Result<CodexAccount, String> {
    let label = clean_label(label)?;
    let id = Uuid::new_v4().to_string();
    let home = root.join(&id);
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let _ = set_mode(root, 0o700);
    prepare_home(&home)?;

    // One statement = one SQLite write transaction: the "no default yet" check
    // and the insert can't interleave with a concurrent create (the partial
    // unique index on is_default = 1 backs this up).
    let inserted = sqlx::query(
        "INSERT INTO codex_accounts (id, label, codex_home, status, is_default, created_at) \
         SELECT ?, ?, ?, ?, NOT EXISTS (SELECT 1 FROM codex_accounts WHERE is_default = 1), ?",
    )
    .bind(&id)
    .bind(&label)
    .bind(home.to_string_lossy().as_ref())
    .bind(STATUS_UNKNOWN)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(db)
    .await;
    if let Err(e) = inserted {
        let _ = std::fs::remove_dir_all(&home);
        return Err(label_error(&label, e));
    }
    fetch_account(db, &id).await
}

/// Change an account's label (the only editable field).
#[tauri::command]
pub async fn rename_codex_account(
    db: State<'_, Db>,
    id: String,
    label: String,
) -> Result<CodexAccount, String> {
    let _sync = crate::sync_freeze::shared().await?;
    rename_codex_account_inner(db.inner(), &id, &label).await
}

pub async fn rename_codex_account_inner(
    db: &Db,
    id: &str,
    label: &str,
) -> Result<CodexAccount, String> {
    let label = clean_label(label)?;
    sqlx::query("UPDATE codex_accounts SET label = ? WHERE id = ?")
        .bind(&label)
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| label_error(&label, e))?;
    fetch_account(db, id).await
}

/// Delete = sign out (`account/logout`, revokes the token) + remove its home
/// + forget the account. Refused while a run still uses the account.
#[tauri::command]
pub async fn delete_codex_account(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, crate::runs::RunRegistry>,
    id: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    let root = codex_accounts_root(&app)?;
    let removed = delete_codex_account_guarded(db.inner(), registry.inner(), &root, &id).await;
    crate::runs::session_watcher::refresh_codex_watch(db.inner().clone());
    removed
}

/// The delete sequence under the account's `deleting` mark (held to the end,
/// so no launch or sign-in can start on it meanwhile): refuse while a launch
/// or live run holds it, release warm sidecars, stop its sign-in, then
/// [`remove_codex_account`].
async fn delete_codex_account_guarded(
    db: &Db,
    registry: &crate::runs::RunRegistry,
    root: &Path,
    id: &str,
) -> Result<(), String> {
    let _deleting = begin_delete(id)?;
    ensure_account_idle(db, registry, id).await?;
    // Warm sidecars run on the account they started with (see runs::warm).
    crate::runs::warm::release_all();
    wait_logins_gone(id, LOGIN_RELEASE_WAIT).await?;
    remove_codex_account(db, root, id).await
}

/// Refuse ([`ERR_IN_USE`]) while a live or launching run is on account `id`
/// — by the account it spawned on or the one its thread belongs to (a resume
/// goes back there). A launch not yet stamped that will take the default
/// counts too when `id` is the default.
pub async fn ensure_account_idle(
    db: &Db,
    registry: &crate::runs::RunRegistry,
    id: &str,
) -> Result<(), String> {
    let live: Vec<String> = registry.lock().await.keys().cloned().collect();
    account_idle_given(db, &live, &crate::runs::launching_run_ids(), id).await
}

async fn account_idle_given(
    db: &Db,
    live: &[String],
    launching: &[String],
    id: &str,
) -> Result<(), String> {
    if live.is_empty() && launching.is_empty() {
        return Ok(());
    }
    let all: Vec<&String> = live.iter().chain(launching).collect();
    let busy: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM runs WHERE id IN (SELECT value FROM json_each(?1)) \
           AND (codex_account_id = ?3 OR codex_account_origin = ?3 \
                OR (id IN (SELECT value FROM json_each(?2)) AND engine = 'codex' \
                    AND codex_account_origin IS NULL AND codex_account_id IS NULL \
                    AND EXISTS (SELECT 1 FROM codex_accounts WHERE id = ?3 AND is_default = 1)))",
    )
    .bind(serde_json::to_string(&all).map_err(|e| e.to_string())?)
    .bind(serde_json::to_string(launching).map_err(|e| e.to_string())?)
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    if busy > 0 {
        Err(account_error(
            ERR_IN_USE,
            "A running session uses this Codex account. Stop it before deleting the account.",
        ))
    } else {
        Ok(())
    }
}

/// [`delete_codex_account`] without the command plumbing (the caller holds
/// the sync freeze and checked the account is idle). `root` is
/// `<app_data>/codex-accounts`.
///
/// Order: sign out (best effort — a dead token or no network must not keep
/// the account around), move the home aside, drop the row, then delete the
/// moved home. A failure before the row is gone leaves the account listed
/// (the home is moved back when the row could not be dropped). A home that
/// isn't a managed `<root>/<uuid>` is never signed out of or touched: only
/// the row goes.
pub async fn remove_codex_account(db: &Db, root: &Path, id: &str) -> Result<(), String> {
    let Some(home) =
        sqlx::query_scalar::<_, String>("SELECT codex_home FROM codex_accounts WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?
            .map(PathBuf::from)
    else {
        return Ok(());
    };
    let home = match checked_home(root, &home, id) {
        Ok(home) => home,
        Err(_) => {
            tracing::warn!(
                account = id,
                "codex account home is not managed; removing only the row"
            );
            return delete_codex_account_inner(db, id).await;
        }
    };
    if has_credential(&home) {
        let signed_out = tokio::time::timeout(Duration::from_secs(30), async {
            let server = AppServer::start(&home, "Codex sign-out").await?;
            let out = rpc::logout(&server.rpc).await.map_err(app_server_error);
            server.shutdown().await;
            out
        })
        .await;
        if !matches!(signed_out, Ok(Ok(()))) {
            tracing::warn!(
                account = id,
                "codex sign-out failed; removing the account anyway"
            );
        }
    }
    let trash = if home.exists() {
        let trash = home.with_file_name(trash_name(id));
        std::fs::rename(&home, &trash).map_err(|e| e.to_string())?;
        Some(trash)
    } else {
        None
    };
    if let Err(e) = delete_codex_account_inner(db, id).await {
        if let Some(trash) = &trash {
            // Kept, never deleted: the row is still there, so the next
            // startup moves it back (see `reconcile_managed_root`).
            if std::fs::rename(trash, &home).is_err() {
                tracing::warn!(
                    account = id,
                    "could not restore the codex account home; kept aside until restart"
                );
            }
        }
        return Err(e);
    }
    if let Some(trash) = trash {
        // The account is gone; a leftover is swept at the next startup.
        // (its row is gone, so the sweep deletes rather than restores it).
        if std::fs::remove_dir_all(&trash).is_err() {
            tracing::warn!(
                account = id,
                "could not delete the removed codex account home"
            );
        }
    }
    Ok(())
}

/// The database half of a delete: unlink projects / runs, drop the row, move
/// the default to the oldest remaining account.
pub async fn delete_codex_account_inner(db: &Db, id: &str) -> Result<(), String> {
    let was_default: i64 = sqlx::query_scalar("SELECT is_default FROM codex_accounts WHERE id = ?")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .unwrap_or(0);

    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    for sql in [
        "UPDATE projects SET codex_account_id = NULL WHERE codex_account_id = ?",
        "UPDATE runs SET codex_account_id = NULL WHERE codex_account_id = ?",
        "DELETE FROM codex_accounts WHERE id = ?",
    ] {
        sqlx::query(sql)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    if was_default != 0 {
        sqlx::query(
            "UPDATE codex_accounts SET is_default = 1 \
             WHERE id = (SELECT id FROM codex_accounts ORDER BY created_at LIMIT 1)",
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    let _ = sqlx::query("DELETE FROM settings WHERE key = ?")
        .bind(codex_plan_usage_key(Some(id)))
        .execute(db)
        .await;
    Ok(())
}

#[tauri::command]
pub async fn set_default_codex_account(db: State<'_, Db>, id: String) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    switch_default_codex_account(db.inner(), &id).await
}

/// Make `id` the default (desktop Settings and Remote Control): warm sidecars
/// run on the account they started with, so they are released first. The
/// caller holds the sync freeze.
pub async fn switch_default_codex_account(db: &Db, id: &str) -> Result<(), String> {
    crate::runs::warm::release_all();
    set_default_codex_account_inner(db, id).await
}

/// Atomically point `is_default` at `id` (manual action and auto-balancer).
pub async fn set_default_codex_account_inner(db: &Db, id: &str) -> Result<(), String> {
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM codex_accounts WHERE id = ?")
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    if exists == 0 {
        return Err(account_error(ERR_NOT_FOUND, "Codex account not found"));
    }
    // Clear first, then set: the partial unique index on is_default = 1 is
    // checked row by row.
    for sql in [
        "UPDATE codex_accounts SET is_default = 0 WHERE is_default = 1 AND id <> ?",
        "UPDATE codex_accounts SET is_default = 1 WHERE id = ?",
    ] {
        sqlx::query(sql)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())
}

// ── Sign-in ─────────────────────────────────────────────────────────────────

/// codex's fixed ChatGPT OAuth callback port.
pub const CALLBACK_PORT: u16 = 1455;
const BROWSER_LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// The device code is valid for 15 minutes.
const DEVICE_LOGIN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long a new sign-in on the same account waits for the one it replaces.
const REPLACE_WAIT: Duration = Duration::from_secs(10);

/// How long a delete waits for the account's cancelled sign-in to stop.
const LOGIN_RELEASE_WAIT: Duration = Duration::from_secs(15);

/// A sign-in in progress. At most one per account; at most one browser
/// sign-in app-wide (codex's fixed callback port), device-code ones of
/// different accounts may run side by side.
struct LoginSlot {
    account_id: String,
    browser: bool,
    token: String,
    cancel: Arc<Notify>,
}

fn login_slots() -> &'static StdMutex<Vec<LoginSlot>> {
    static SLOTS: StdMutex<Vec<LoginSlot>> = StdMutex::new(Vec::new());
    &SLOTS
}

/// Frees the slot when its sign-in ends, however it ends.
struct LoginSlotGuard(String);

impl Drop for LoginSlotGuard {
    fn drop(&mut self) {
        if let Ok(mut slots) = login_slots().lock() {
            slots.retain(|s| s.token != self.0);
        }
    }
}

/// Whether any Codex sign-in is running (its account's state is in flux).
///
/// The auto-balancer holds the default still while this is true — for every
/// sign-in of any account, including a device-code one that may wait up to
/// 15 minutes for the user. Accepted: sign-ins are rare and user-driven, and
/// a swap right after one would act on stale usage anyway.
pub fn login_in_progress() -> bool {
    login_slots().lock().map(|s| !s.is_empty()).unwrap_or(true)
}

/// Take a sign-in slot for `account_id`. A sign-in of the same account (e.g.
/// switching from the browser to the device code) is cancelled and replaced;
/// a browser sign-in while another account's browser sign-in runs →
/// `codex_login_busy`.
async fn acquire_login_slot(
    account_id: &str,
    method: LoginMethod,
) -> Result<(LoginSlotGuard, Arc<Notify>), String> {
    let busy = || account_error(ERR_LOGIN_BUSY, "Another Codex sign-in is in progress.");
    let browser = method == LoginMethod::Browser;
    let deadline = tokio::time::Instant::now() + REPLACE_WAIT;
    loop {
        {
            let mut slots = login_slots().lock().map_err(|e| e.to_string())?;
            if let Some(s) = slots.iter().find(|s| s.account_id == account_id) {
                s.cancel.notify_one();
            } else if browser && slots.iter().any(|s| s.browser) {
                return Err(busy());
            } else {
                let token = Uuid::new_v4().to_string();
                let cancel = Arc::new(Notify::new());
                slots.push(LoginSlot {
                    account_id: account_id.to_string(),
                    browser,
                    token: token.clone(),
                    cancel: cancel.clone(),
                });
                return Ok((LoginSlotGuard(token), cancel));
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(busy());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Ask the sign-in of `account_id` (if any) to stop. Returns whether one is running.
fn cancel_login_for(account_id: &str) -> bool {
    let Ok(slots) = login_slots().lock() else {
        return false;
    };
    match slots.iter().find(|s| s.account_id == account_id) {
        Some(s) => {
            s.cancel.notify_one();
            true
        }
        None => false,
    }
}

/// Whether codex can bind its callback port (another process, e.g. a
/// `codex login` in a terminal, may hold it).
fn callback_port_free() -> bool {
    std::net::TcpListener::bind(("127.0.0.1", CALLBACK_PORT)).is_ok()
}

fn port_busy_error() -> String {
    account_error(
        ERR_LOGIN_PORT_BUSY,
        format!("Port {CALLBACK_PORT} is in use by another program. Sign in with a device code instead."),
    )
}

fn login_start_error(e: RpcError) -> String {
    let m = e.message.to_ascii_lowercase();
    if m.contains("address already in use") || m.contains(&CALLBACK_PORT.to_string()) {
        port_busy_error()
    } else {
        account_error(ERR_LOGIN_FAILED, short(&e.message))
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CodexLoginUrlEvent {
    account_id: String,
    url: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CodexLoginDeviceEvent {
    account_id: String,
    verification_url: String,
    user_code: String,
    /// RFC3339 instant the code stops working.
    expires_at: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CodexLoginFinishedEvent {
    account_id: String,
    /// success | failed | cancelled | timeout
    outcome: &'static str,
    /// The error code when not a success.
    code: Option<&'static str>,
}

/// Sign an account in through `codex app-server` (`account/login/start`):
/// `method` = `"browser"` (default; Devdy opens the auth URL and emits
/// `codex_login_url`) or `"device"` (emits `codex_login_device` with the URL
/// and code). Resolves once codex reports `account/login/completed`, with the
/// account re-read.
#[tauri::command]
pub async fn login_codex_account(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
    method: Option<String>,
) -> Result<CodexValidation, String> {
    let method =
        LoginMethod::parse(method.as_deref()).map_err(|m| account_error(ERR_INVALID, m))?;
    let result = login_inner(&app, db.inner(), &id, method).await;
    let (outcome, code) = match &result {
        Ok(_) => ("success", None),
        Err(e) => match account_error_code(e).as_deref() {
            Some(ERR_LOGIN_CANCELLED) => ("cancelled", Some(ERR_LOGIN_CANCELLED)),
            Some(ERR_LOGIN_TIMEOUT) => ("timeout", Some(ERR_LOGIN_TIMEOUT)),
            Some(ERR_LOGIN_BUSY) => return result, // the running sign-in is untouched
            Some(ERR_LOGIN_PORT_BUSY) => ("failed", Some(ERR_LOGIN_PORT_BUSY)),
            Some(ERR_NOT_LOGGED_IN) => ("failed", Some(ERR_NOT_LOGGED_IN)),
            Some(ERR_APP_SERVER) => ("failed", Some(ERR_APP_SERVER)),
            _ => ("failed", Some(ERR_LOGIN_FAILED)),
        },
    };
    let _ = app.emit(
        "codex_login_finished",
        CodexLoginFinishedEvent {
            account_id: id,
            outcome,
            code,
        },
    );
    result
}

async fn login_inner(
    app: &AppHandle,
    db: &Db,
    id: &str,
    method: LoginMethod,
) -> Result<CodexValidation, String> {
    // Taken before the row is read and released last (after the slot and the
    // server): a delete waits for it, so the row read below can't be stale and
    // nothing recreates the home behind the delete.
    let _lease = begin_login(id)?;
    let account = fetch_account(db, id).await?;
    let home = PathBuf::from(&account.codex_home);
    guard_home(&home, id)?;
    // Declared before the server: the slot is freed only after the server
    // has been shut down below.
    let (_slot, cancel) = acquire_login_slot(id, method).await?;
    // A delete that began meanwhile already asked this sign-in to stop.
    if is_deleting(id) {
        return Err(account_error(
            ERR_LOGIN_CANCELLED,
            "Codex sign-in cancelled",
        ));
    }
    // Warm sidecars run on the account they started with (see runs::warm).
    crate::runs::warm::release_all();
    prepare_home(&home)?;
    if method == LoginMethod::Browser && !callback_port_free() {
        return Err(port_busy_error());
    }

    let server = AppServer::start(&home, "Codex sign-in").await?;
    let result = login_on_server(app, db, id, method, &home, &server, &cancel).await;
    server.shutdown().await;
    result
}

async fn login_on_server(
    app: &AppHandle,
    db: &Db,
    id: &str,
    method: LoginMethod,
    home: &Path,
    server: &AppServer,
    cancel: &Notify,
) -> Result<CodexValidation, String> {
    let start = rpc::start_login(&server.rpc, method)
        .await
        .map_err(login_start_error)?;
    match &start {
        LoginStart::Browser { auth_url, .. } => {
            let _ = app.emit(
                "codex_login_url",
                CodexLoginUrlEvent {
                    account_id: id.to_string(),
                    url: auth_url.clone(),
                },
            );
            use tauri_plugin_opener::OpenerExt;
            if app.opener().open_url(auth_url, None::<&str>).is_err() {
                tracing::warn!("could not open the browser for the Codex sign-in");
            }
        }
        LoginStart::Device {
            verification_url,
            user_code,
            ..
        } => {
            let expires_at = chrono::Utc::now()
                + chrono::Duration::from_std(DEVICE_LOGIN_TIMEOUT).unwrap_or_default();
            let _ = app.emit(
                "codex_login_device",
                CodexLoginDeviceEvent {
                    account_id: id.to_string(),
                    verification_url: verification_url.clone(),
                    user_code: user_code.clone(),
                    expires_at: expires_at.to_rfc3339(),
                },
            );
        }
    }

    let timeout = match method {
        LoginMethod::Browser => BROWSER_LOGIN_TIMEOUT,
        LoginMethod::Device => DEVICE_LOGIN_TIMEOUT,
    };
    match rpc::wait_login(&server.rpc, start.login_id(), timeout, cancel).await {
        LoginOutcome::Success => {}
        LoginOutcome::Cancelled => {
            return Err(account_error(
                ERR_LOGIN_CANCELLED,
                "Codex sign-in cancelled",
            ))
        }
        LoginOutcome::TimedOut => {
            return Err(account_error(
                ERR_LOGIN_TIMEOUT,
                format!(
                    "Codex sign-in timed out after {} minutes",
                    timeout.as_secs() / 60
                ),
            ))
        }
        LoginOutcome::Failed(detail) => {
            return Err(account_error(
                ERR_LOGIN_FAILED,
                detail
                    .map(|d| short(&d))
                    .unwrap_or_else(|| "Codex sign-in failed".to_string()),
            ))
        }
        LoginOutcome::Exited => {
            return Err(account_error(
                ERR_APP_SERVER,
                "codex app-server exited during sign-in",
            ))
        }
    }
    secure_home(home);
    check_on_server(Some(app), db, id, server, false).await
}

#[tauri::command]
pub async fn cancel_codex_account_login(id: String) -> Result<(), String> {
    let _ = cancel_login_for(&id);
    Ok(())
}

// ── Validate / refresh ──────────────────────────────────────────────────────

/// Re-check an account: `account/read` (refreshing the token) for status,
/// email and plan, then — when signed in — `account/rateLimits/read` for the
/// usage the auto-balancer and the usage chips read (`plan_usage_codex:<id>`).
#[tauri::command]
pub async fn validate_codex_account(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
) -> Result<CodexValidation, String> {
    validate_codex_account_inner(Some(&app), db.inner(), &id).await
}

/// [`validate_codex_account`] off the command path; `app` (when given) emits
/// `plan_usage_updated` and schedules a balance evaluation.
pub async fn validate_codex_account_inner(
    app: Option<&AppHandle>,
    db: &Db,
    id: &str,
) -> Result<CodexValidation, String> {
    // Before the row read, like a sign-in (see `login_inner`).
    let _lease = begin_launch(id)?;
    let account = fetch_account(db, id).await?;
    let home = PathBuf::from(&account.codex_home);
    guard_home(&home, id)?;
    prepare_home(&home)?;
    if !has_credential(&home) {
        let info = AccountInfo::default();
        save_check(db, id, &info, STATUS_NEEDS_LOGIN).await?;
        return Ok(validation(&info, STATUS_NEEDS_LOGIN));
    }
    let server = match AppServer::start(&home, "Codex account check").await {
        Ok(s) => s,
        Err(e) => {
            mark_codex_account_status(db, id, STATUS_ERROR).await;
            return Err(e);
        }
    };
    let checked = check_on_server(app, db, id, &server, true).await;
    server.shutdown().await;
    checked
}

async fn check_on_server(
    app: Option<&AppHandle>,
    db: &Db,
    id: &str,
    server: &AppServer,
    refresh_token: bool,
) -> Result<CodexValidation, String> {
    let info = match rpc::read_account(&server.rpc, refresh_token).await {
        Ok(info) => info,
        Err(e) if e.is_auth_required() => AccountInfo::default(),
        Err(e) => {
            mark_codex_account_status(db, id, STATUS_ERROR).await;
            return Err(app_server_error(e));
        }
    };
    let status = if info.logged_in {
        STATUS_READY
    } else {
        STATUS_NEEDS_LOGIN
    };
    save_check(db, id, &info, status).await?;

    if info.logged_in {
        match rpc::read_rate_limits(&server.rpc).await {
            Ok(rl) => {
                if persist_codex_account_plan_usage(db, Some(id), &rl).await {
                    if let Some(app) = app {
                        let _ = app.emit(
                            "plan_usage_updated",
                            json!({ "provider": "codex", "account_id": id, "source": "probe" }),
                        );
                        request_codex_balance_eval(app);
                    }
                }
            }
            Err(e) => {
                tracing::debug!(account = id, error = %e.message, "codex rate limits unavailable")
            }
        }
    }
    Ok(validation(&info, status))
}

fn validation(info: &AccountInfo, status: &str) -> CodexValidation {
    CodexValidation {
        logged_in: info.logged_in,
        status: status.to_string(),
        email: info.email.clone(),
        auth_mode: info.auth_mode.clone(),
        plan_type: info.plan_type.clone(),
        workspace_name: info.workspace_name.clone(),
    }
}

/// Store a check result. A signed-out read keeps the last known email / plan
/// (so the row still says whose login expired).
async fn save_check(db: &Db, id: &str, info: &AccountInfo, status: &str) -> Result<(), String> {
    let now = chrono::Utc::now().to_rfc3339();
    let q = if info.logged_in {
        sqlx::query(
            "UPDATE codex_accounts SET email = ?, auth_mode = ?, plan_type = ?, workspace_name = ?, \
             status = ?, last_checked_at = ? WHERE id = ?",
        )
        .bind(&info.email)
        .bind(&info.auth_mode)
        .bind(&info.plan_type)
        .bind(&info.workspace_name)
    } else {
        sqlx::query("UPDATE codex_accounts SET status = ?, last_checked_at = ? WHERE id = ?")
    };
    q.bind(status)
        .bind(&now)
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Set an account's status without a check — e.g. W2's run path marking it
/// `needs_login` when the sidecar reports `codex_not_logged_in`.
pub async fn mark_codex_account_status(db: &Db, id: &str, status: &str) {
    let _ = sqlx::query("UPDATE codex_accounts SET status = ?, last_checked_at = ? WHERE id = ?")
        .bind(status)
        .bind(chrono::Utc::now().to_rfc3339())
        .bind(id)
        .execute(db)
        .await;
}

/// [`mark_codex_account_status`] with `needs_login`.
pub async fn mark_codex_account_needs_login(db: &Db, id: &str) {
    mark_codex_account_status(db, id, STATUS_NEEDS_LOGIN).await
}

// ── Runtime resolution (for runs / probes) ──────────────────────────────────

/// The explicit account when given, else the default, else `None` (legacy
/// global `~/.codex`). Ensures the home exists. The result holds a launch
/// lease on the account: an account being deleted → `codex_account_missing`.
pub async fn resolve_runtime_account(
    db: &Db,
    explicit_account_id: Option<&str>,
) -> Result<Option<CodexRuntimeAccount>, String> {
    // A default deleted between its read and the lease: once more on the new one.
    for _ in 0..2 {
        match resolve_leased(db, explicit_account_id).await? {
            Resolved::Account(a) => return Ok(Some(a)),
            Resolved::None => return Ok(None),
            Resolved::Vanished if explicit_account_id.is_none() => continue,
            Resolved::Vanished => break,
        }
    }
    Err(account_error(
        ERR_NOT_FOUND,
        "Codex account no longer exists",
    ))
}

enum Resolved {
    Account(CodexRuntimeAccount),
    None,
    /// The row went away before the lease was taken.
    Vanished,
}

async fn resolve_leased(db: &Db, explicit_account_id: Option<&str>) -> Result<Resolved, String> {
    let explicit = explicit_account_id.map(str::trim).filter(|v| !v.is_empty());
    let row = match explicit {
        Some(id) => sqlx::query("SELECT id, label, codex_home FROM codex_accounts WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?,
        None => sqlx::query(
            "SELECT id, label, codex_home FROM codex_accounts WHERE is_default = 1 ORDER BY created_at LIMIT 1",
        )
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?,
    };
    let Some(row) = row else {
        return if explicit.is_some() {
            Err(account_error(
                ERR_NOT_FOUND,
                "Codex account no longer exists",
            ))
        } else {
            Ok(Resolved::None)
        };
    };
    let codex_home: String = row.get("codex_home");
    if codex_home.trim().is_empty() {
        return Err("Codex account has no home directory".to_string());
    }
    let id: String = row.get("id");
    let lease = begin_launch(&id)?;
    // A delete can't start while the lease is held, so a row still there now
    // stays until the lease is dropped.
    let still_there: Option<i64> = sqlx::query_scalar("SELECT 1 FROM codex_accounts WHERE id = ?")
        .bind(&id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    if still_there.is_none() {
        return Ok(Resolved::Vanished);
    }
    // Checked, but used as stored: rollout lookups match on the stored path.
    let codex_home = PathBuf::from(codex_home);
    guard_home(&codex_home, &id)?;
    prepare_home(&codex_home)?;
    Ok(Resolved::Account(CodexRuntimeAccount {
        id,
        label: row.get("label"),
        codex_home,
        lease: Some(Arc::new(lease)),
    }))
}

pub async fn default_runtime_account(db: &Db) -> Result<Option<CodexRuntimeAccount>, String> {
    resolve_runtime_account(db, None).await
}

/// `(account id, CODEX_HOME)` of the default account; `None` = no managed
/// account, keep using `~/.codex` as before.
/// Only for reads of the home: the launch lease is released on return (use
/// [`default_account_or_global`] to spawn codex).
pub async fn resolve_codex_home(db: &Db) -> Option<(String, PathBuf)> {
    default_account_or_global(db)
        .await
        .map(|a| (a.id, a.codex_home))
}

/// The default account (holding its launch lease), or `None` = `~/.codex`
/// also when the default is unusable (logged).
pub async fn default_account_or_global(db: &Db) -> Option<CodexRuntimeAccount> {
    match default_runtime_account(db).await {
        Ok(account) => account,
        Err(e) => {
            tracing::warn!(error = %e, "codex default account unusable; falling back to ~/.codex");
            None
        }
    }
}

/// Fail fast, before a spawn, when a managed account has no login at all (no
/// `auth.json`): marks it `needs_login` and returns the structured
/// [`ERR_NOT_LOGGED_IN`] error. A login that exists but no longer works is
/// reported by the sidecar instead (`_devdy_error.code`).
pub async fn ensure_runtime_login(db: &Db, account: &CodexRuntimeAccount) -> Result<(), String> {
    if has_credential(&account.codex_home) {
        return Ok(());
    }
    mark_codex_account_needs_login(db, &account.id).await;
    Err(account_error(
        ERR_NOT_LOGGED_IN,
        format!(
            "Codex account '{}' is not signed in. Sign in under Settings › Codex accounts.",
            account.label
        ),
    ))
}

/// Id of the default account, without filesystem side effects.
pub async fn default_account_id(db: &Db) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT id FROM codex_accounts WHERE is_default = 1 ORDER BY created_at LIMIT 1",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
}

/// Every managed account home (sessions roots, storage scans). Best effort.
pub async fn account_codex_homes(db: &Db) -> Vec<PathBuf> {
    sqlx::query_scalar::<_, String>("SELECT codex_home FROM codex_accounts")
        .fetch_all(db)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|d| !d.trim().is_empty())
        .map(PathBuf::from)
        .collect()
}

// ── Plan usage per account ──────────────────────────────────────────────────

/// Settings key of an account's Codex plan-usage snapshot; `None` = the
/// legacy global `plan_usage_codex`.
pub fn codex_plan_usage_key(account_id: Option<&str>) -> String {
    match account_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => format!("{}:{id}", crate::commands::stats::CODEX_PLAN_USAGE_KEY),
        None => crate::commands::stats::CODEX_PLAN_USAGE_KEY.to_string(),
    }
}

/// Store a codex RateLimitSnapshot (`account/rateLimits/read` result,
/// `account/rateLimits/updated` params or a rollout `rate_limits`) as the
/// account's snapshot. False when it carries no usable window.
pub async fn persist_codex_account_plan_usage(
    db: &Db,
    account_id: Option<&str>,
    rate_limits: &Value,
) -> bool {
    crate::commands::codex_sessions::persist_codex_plan_usage_at(
        db,
        &codex_plan_usage_key(account_id),
        rate_limits,
    )
    .await
}

/// The usage chip of one account (`disabled` until it has a snapshot).
#[tauri::command]
pub async fn get_codex_account_budget(
    db: State<'_, Db>,
    account_id: String,
) -> Result<BudgetStatus, String> {
    Ok(
        crate::commands::stats::budget_status(db.inner(), &codex_plan_usage_key(Some(&account_id)))
            .await,
    )
}

// ===========================================================================
// Auto-balance: same policy as Claude (`account_balance`), over the Codex
// accounts and their `plan_usage_codex:<id>` snapshots.
// ===========================================================================

const BALANCE_DEBOUNCE_MS: u64 = 2500;
pub const KEY_AUTO_BALANCE: &str = "codex_auto_balance";
pub const KEY_MIN_SWAP_MINUTES: &str = "codex_auto_balance_min_swap_minutes";
pub const KEY_SWAP_THRESHOLD: &str = "codex_auto_balance_swap_threshold_pct";
pub const KEY_LAST_SWAP_AT: &str = "codex_auto_balance_last_swap_at";

/// Tauri-managed guard: `scheduled` debounces triggers, `apply` single-flights
/// the decide-and-swap section.
#[derive(Default)]
pub struct CodexBalanceGuard {
    scheduled: Mutex<bool>,
    apply: Mutex<()>,
}

const BALANCE: BalanceConfig = BalanceConfig {
    table: "codex_accounts",
    key_enabled: KEY_AUTO_BALANCE,
    key_min_swap_minutes: KEY_MIN_SWAP_MINUTES,
    key_threshold: KEY_SWAP_THRESHOLD,
    key_last_swap_at: KEY_LAST_SWAP_AT,
    plan_usage_key: codex_plan_usage_key,
};

/// Read-only verdict for Settings (regardless of the toggle).
#[tauri::command]
pub async fn get_codex_balance(db: State<'_, Db>) -> Result<BalanceRecommendation, String> {
    account_balance::compute(db.inner(), &BALANCE).await
}

/// Swap the default when warranted; returns the `(new, previous)` default ids
/// when it did. Pure DB (no events), serialized by the caller.
async fn apply_codex_balance(db: &Db) -> Result<Option<(String, Option<String>)>, String> {
    apply_codex_balance_with(db, login_in_progress()).await
}

/// [`apply_codex_balance`] given whether a sign-in is running: while one is,
/// the default stays put (that account's state is about to change).
async fn apply_codex_balance_with(
    db: &Db,
    login_busy: bool,
) -> Result<Option<(String, Option<String>)>, String> {
    if login_busy || !account_balance::enabled(db, &BALANCE).await {
        return Ok(None);
    }
    let rec = account_balance::compute(db, &BALANCE).await?;
    let Some(target) = rec.swap_target(chrono::Utc::now()).map(str::to_string) else {
        return Ok(None);
    };
    set_default_codex_account_inner(db, &target).await?;
    account_balance::record_swap(db, &BALANCE).await?;
    Ok(Some((target, rec.current_default_id)))
}

/// Decide and, if warranted, perform one automatic swap, then emit
/// `codex_default_changed`.
pub async fn evaluate_and_maybe_swap_codex(app: &AppHandle, db: &Db) -> Result<(), String> {
    let Some(guard) = app.try_state::<CodexBalanceGuard>() else {
        return Ok(());
    };
    let _apply = guard.apply.lock().await;
    // Like Claude: don't move onto an idle account on hours-old numbers.
    if !login_in_progress() && account_balance::enabled(db, &BALANCE).await {
        let rec = account_balance::compute(db, &BALANCE).await?;
        if let Some(id) = rec.stale_target(chrono::Utc::now()) {
            let _ =
                crate::commands::stats::probe_codex_account_plan_usage(app, db, Some(id), false)
                    .await;
        }
    }
    if let Some((account_id, previous_id)) = apply_codex_balance(db).await? {
        // New spawns pick the new default; parked warm sidecars still hold the old one.
        crate::runs::warm::release_all();
        let _ = app.emit(
            "codex_default_changed",
            json!({
                "account_id": account_id,
                "previous_id": previous_id,
                "metric": "plan",
                "automatic": true,
            }),
        );
    }
    Ok(())
}

/// Debounced entry point: call on every Codex plan-usage update (W2: after a
/// rate-limit update / turn end of a codex run). Cheap from hot paths.
pub fn request_codex_balance_eval(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(guard) = app.try_state::<CodexBalanceGuard>() else {
            return;
        };
        {
            let mut scheduled = guard.scheduled.lock().await;
            if *scheduled {
                return;
            }
            *scheduled = true;
        }
        tokio::time::sleep(Duration::from_millis(BALANCE_DEBOUNCE_MS)).await;
        *guard.scheduled.lock().await = false;
        let db = app.state::<Db>().inner().clone();
        if let Err(e) = evaluate_and_maybe_swap_codex(&app, &db).await {
            tracing::warn!(error = %e, "codex auto-balance eval failed");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::claude_accounts::setting_value;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_db() -> Db {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        db
    }

    fn tmp_root() -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("devdy-codex-accts-{}", Uuid::new_v4()))
            .join(ROOT_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn set(db: &Db, key: &str, value: &str) {
        sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
            .bind(key)
            .bind(value)
            .execute(db)
            .await
            .unwrap();
    }

    fn rate_limits(used: f64) -> Value {
        json!({ "rateLimits": {
            "primary": { "usedPercent": used, "windowDurationMins": 300, "resetsAt": 4_102_444_800i64 },
            "secondary": { "usedPercent": 1.0, "windowDurationMins": 10080, "resetsAt": 4_102_444_800i64 },
            "planType": "plus"
        }})
    }

    #[tokio::test]
    async fn create_makes_a_private_home_and_first_is_default() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "  Work ")
            .await
            .unwrap();
        let b = create_codex_account_in(&db, &root, "Home").await.unwrap();
        assert_eq!(a.label, "Work");
        assert!(a.is_default && !b.is_default);
        assert_eq!(a.status, STATUS_UNKNOWN);
        let home = PathBuf::from(&a.codex_home);
        assert_eq!(home, root.join(&a.id));
        let config = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(config.contains("cli_auth_credentials_store = \"file\""));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&home).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }

        let dup = create_codex_account_in(&db, &root, "work").await;
        assert!(dup.is_ok(), "labels are case-sensitive UNIQUE like Claude");
        let dup = create_codex_account_in(&db, &root, "Work")
            .await
            .unwrap_err();
        assert_eq!(account_error_code(&dup).as_deref(), Some(ERR_LABEL_TAKEN));
        let empty = create_codex_account_in(&db, &root, "  ").await.unwrap_err();
        assert_eq!(
            account_error_code(&empty).as_deref(),
            Some(ERR_LABEL_REQUIRED)
        );
        // A failed insert leaves no stray home behind.
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 3);

        let renamed = rename_codex_account_inner(&db, &b.id, "Personal")
            .await
            .unwrap();
        assert_eq!(renamed.label, "Personal");
        let list = list_codex_accounts_inner(&db).await.unwrap();
        assert_eq!(
            list.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(),
            ["Personal", "Work", "work"]
        );
    }

    #[tokio::test]
    async fn default_resolution_and_switch() {
        let db = mem_db().await;
        assert!(
            resolve_codex_home(&db).await.is_none(),
            "no account = ~/.codex"
        );
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let b = create_codex_account_in(&db, &root, "B").await.unwrap();
        assert_eq!(
            resolve_codex_home(&db).await,
            Some((a.id.clone(), root.join(&a.id)))
        );

        switch_default_codex_account(&db, &b.id).await.unwrap();
        assert_eq!(default_account_id(&db).await, Some(b.id.clone()));
        let rt = resolve_runtime_account(&db, Some(&a.id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rt.codex_home, root.join(&a.id));
        let missing = switch_default_codex_account(&db, "nope").await.unwrap_err();
        assert_eq!(account_error_code(&missing).as_deref(), Some(ERR_NOT_FOUND));
        assert_eq!(
            default_account_id(&db).await,
            Some(b.id.clone()),
            "a failed switch keeps the default"
        );
        assert_eq!(account_codex_homes(&db).await.len(), 2);
    }

    #[tokio::test]
    async fn remove_unlinks_moves_default_and_deletes_the_home() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let b = create_codex_account_in(&db, &root, "B").await.unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at, codex_account_id) VALUES ('p1', 'P', '/tmp/p1', 'x', ?)")
            .bind(&a.id)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO runs (id, project_id, type, status, engine, created_at, codex_account_id) VALUES ('r1', 'p1', 'session', 'done', 'codex', 'c', ?)")
            .bind(&a.id)
            .execute(&db)
            .await
            .unwrap();
        assert!(persist_codex_account_plan_usage(&db, Some(&a.id), &rate_limits(5.0)).await);

        // No auth.json → no sign-out (nothing to revoke), no codex spawned.
        remove_codex_account(&db, &root, &a.id).await.unwrap();
        assert!(!root.join(&a.id).exists());
        assert_eq!(default_account_id(&db).await, Some(b.id.clone()));
        let link: Option<String> =
            sqlx::query_scalar("SELECT codex_account_id FROM runs WHERE id = 'r1'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(link, None);
        assert!(setting_value(&db, &codex_plan_usage_key(Some(&a.id)))
            .await
            .is_none());
    }

    #[tokio::test]
    async fn never_deletes_a_directory_devdy_does_not_own() {
        let db = mem_db().await;
        let foreign = std::env::temp_dir().join(format!("devdy-foreign-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&foreign).unwrap();
        sqlx::query("INSERT INTO codex_accounts (id, label, codex_home, created_at) VALUES ('x', 'X', ?, 'c')")
            .bind(foreign.to_string_lossy().as_ref())
            .execute(&db)
            .await
            .unwrap();
        let root = tmp_root();
        remove_codex_account(&db, &root, "x").await.unwrap();
        assert!(foreign.exists());
        assert!(fetch_account(&db, "x").await.is_err(), "the row still goes");
    }

    #[test]
    fn checked_home_accepts_only_uuid_children_of_the_real_root() {
        let root = tmp_root();
        let id = Uuid::new_v4().to_string();
        let real = std::fs::canonicalize(&root).unwrap();
        // Not created yet, and created.
        assert_eq!(
            checked_home(&root, &root.join(&id), &id).unwrap(),
            real.join(&id)
        );
        prepare_home(&root.join(&id)).unwrap();
        assert_eq!(
            checked_home(&root, &root.join(&id), &id).unwrap(),
            real.join(&id)
        );
        let invalid = |home: PathBuf, id: &str| {
            account_error_code(&checked_home(&root, &home, id).unwrap_err()).as_deref()
                == Some(ERR_HOME_INVALID)
        };
        assert!(invalid(root.join("not-a-uuid"), "not-a-uuid"));
        assert!(
            invalid(root.join(&id), &Uuid::new_v4().to_string()),
            "home must be named by the id"
        );
        assert!(invalid(root.join("..").join(&id), &id), "outside the root");
        let other = std::env::temp_dir().join(format!("devdy-elsewhere-{}", Uuid::new_v4()));
        assert!(invalid(other.join(&id), &id));
        // A symlink in the root pointing elsewhere resolves outside it.
        #[cfg(unix)]
        {
            let target = other.join("target");
            std::fs::create_dir_all(&target).unwrap();
            let linked = Uuid::new_v4().to_string();
            std::os::unix::fs::symlink(&target, root.join(&linked)).unwrap();
            assert!(invalid(root.join(&linked), &linked));
        }
    }

    #[tokio::test]
    async fn validate_without_credential_is_needs_login() {
        let db = mem_db().await;
        let a = create_codex_account_in(&db, &tmp_root(), "A")
            .await
            .unwrap();
        let v = validate_codex_account_inner(None, &db, &a.id)
            .await
            .unwrap();
        assert!(!v.logged_in);
        assert_eq!(v.status, STATUS_NEEDS_LOGIN);
        let row = fetch_account(&db, &a.id).await.unwrap();
        assert_eq!(row.status, STATUS_NEEDS_LOGIN);
        assert!(row.last_checked_at.is_some());
    }

    #[tokio::test]
    async fn save_check_keeps_identity_when_signed_out() {
        let db = mem_db().await;
        let a = create_codex_account_in(&db, &tmp_root(), "A")
            .await
            .unwrap();
        let info = AccountInfo {
            logged_in: true,
            auth_mode: Some("chatgpt".into()),
            email: Some("me@x.y".into()),
            plan_type: Some("pro".into()),
            workspace_name: Some("WS".into()),
        };
        save_check(&db, &a.id, &info, STATUS_READY).await.unwrap();
        save_check(&db, &a.id, &AccountInfo::default(), STATUS_NEEDS_LOGIN)
            .await
            .unwrap();
        let row = fetch_account(&db, &a.id).await.unwrap();
        assert_eq!(row.status, STATUS_NEEDS_LOGIN);
        assert_eq!(row.email.as_deref(), Some("me@x.y"));
        assert_eq!(row.plan_type.as_deref(), Some("pro"));
        mark_codex_account_status(&db, &a.id, STATUS_READY).await;
        assert_eq!(
            fetch_account(&db, &a.id).await.unwrap().status,
            STATUS_READY
        );
    }

    #[tokio::test]
    async fn plan_usage_is_kept_per_account() {
        let db = mem_db().await;
        assert_eq!(codex_plan_usage_key(None), "plan_usage_codex");
        assert_eq!(codex_plan_usage_key(Some("a1")), "plan_usage_codex:a1");
        assert!(persist_codex_account_plan_usage(&db, Some("a1"), &rate_limits(42.0)).await);
        assert!(!persist_codex_account_plan_usage(&db, Some("a1"), &json!({})).await);
        let usage = crate::commands::stats::budget_status(&db, "plan_usage_codex:a1").await;
        assert_eq!((usage.source.as_str(), usage.percent), ("plan", 42));
        assert!(
            setting_value(&db, "plan_usage_codex").await.is_none(),
            "global key untouched"
        );
    }

    #[tokio::test]
    async fn auto_balance_moves_default_to_lighter_account() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let b = create_codex_account_in(&db, &root, "B").await.unwrap();
        for id in [&a.id, &b.id] {
            mark_codex_account_status(&db, id, STATUS_READY).await;
        }
        persist_codex_account_plan_usage(&db, Some(&a.id), &rate_limits(60.0)).await;
        persist_codex_account_plan_usage(&db, Some(&b.id), &rate_limits(55.0)).await;

        // Gap 5 < threshold 10 → stay.
        let rec = account_balance::compute(&db, &BALANCE).await.unwrap();
        assert!(rec.enabled);
        assert_eq!(rec.recommended_id.as_deref(), Some(b.id.as_str()));
        assert!(!rec.should_swap);
        assert_eq!(apply_codex_balance_with(&db, false).await.unwrap(), None);

        // Gap 40 → swap, recorded for the cooldown.
        persist_codex_account_plan_usage(&db, Some(&b.id), &rate_limits(20.0)).await;
        assert_eq!(
            apply_codex_balance_with(&db, false).await.unwrap(),
            Some((b.id.clone(), Some(a.id.clone())))
        );
        assert_eq!(default_account_id(&db).await, Some(b.id.clone()));
        assert!(setting_value(&db, KEY_LAST_SWAP_AT).await.is_some());

        // Within the cooldown nothing moves even when B becomes heavier…
        persist_codex_account_plan_usage(&db, Some(&b.id), &rate_limits(90.0)).await;
        assert_eq!(apply_codex_balance_with(&db, false).await.unwrap(), None);
        // …until it has no quota left.
        persist_codex_account_plan_usage(&db, Some(&b.id), &rate_limits(95.0)).await;
        assert_eq!(
            apply_codex_balance_with(&db, false).await.unwrap(),
            Some((a.id.clone(), Some(b.id.clone())))
        );

        // Disabled → never swaps; an unhealthy default is left alone too.
        set(&db, KEY_AUTO_BALANCE, "false").await;
        mark_codex_account_needs_login(&db, &a.id).await;
        assert_eq!(apply_codex_balance_with(&db, false).await.unwrap(), None);
        // Re-enabled: the default needs login → move off it at once.
        persist_codex_account_plan_usage(&db, Some(&b.id), &rate_limits(90.0)).await;
        set(&db, KEY_AUTO_BALANCE, "true").await;
        assert_eq!(
            apply_codex_balance_with(&db, false).await.unwrap(),
            Some((b.id.clone(), Some(a.id.clone())))
        );
    }

    #[tokio::test]
    async fn login_slots_lock_the_browser_port_and_one_sign_in_per_account() {
        use LoginMethod::{Browser, Device};
        let (a, b, c) = ("slot-a", "slot-b", "slot-c");
        let (first, cancel_a) = acquire_login_slot(a, Browser).await.unwrap();
        // Another account's browser sign-in waits for the port…
        let busy = acquire_login_slot(b, Browser).await.err().unwrap();
        assert_eq!(account_error_code(&busy).as_deref(), Some(ERR_LOGIN_BUSY));
        // …but device-code sign-ins of other accounts run side by side.
        let (dev_b, _) = acquire_login_slot(b, Device).await.unwrap();
        let (dev_c, _) = acquire_login_slot(c, Device).await.unwrap();
        assert!(login_in_progress());

        // Same account: the running sign-in is asked to cancel, then replaced.
        let waiter = tokio::spawn(async move {
            cancel_a.notified().await;
            drop(first);
        });
        let (second, _cancel) = acquire_login_slot(a, Device).await.unwrap();
        waiter.await.unwrap();
        drop(second);
        // The port is free again once no browser sign-in holds it.
        let (third, _) = acquire_login_slot(a, Browser).await.unwrap();
        drop((third, dev_b, dev_c));
    }

    #[tokio::test]
    async fn delete_waits_for_the_cancelled_sign_in_to_release_its_lease() {
        let id = Uuid::new_v4().to_string();
        // A sign-in between its row read and its slot: no slot to cancel yet.
        let lease = begin_login(&id).unwrap();
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = released.clone();
        let id2 = id.clone();
        tokio::spawn(async move {
            let (slot, cancel) = acquire_login_slot(&id2, LoginMethod::Device).await.unwrap();
            cancel.notified().await;
            // The app-server takes a moment to exit before the sign-in ends.
            tokio::time::sleep(Duration::from_millis(200)).await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            drop(slot);
            drop(lease);
        });
        wait_logins_gone(&id, Duration::from_secs(5)).await.unwrap();
        assert!(released.load(std::sync::atomic::Ordering::SeqCst));

        // A sign-in that never stops keeps the delete from going ahead.
        let _stuck = begin_login(&id).unwrap();
        let err = wait_logins_gone(&id, Duration::from_millis(150))
            .await
            .unwrap_err();
        assert_eq!(account_error_code(&err).as_deref(), Some(ERR_LOGIN_BUSY));
    }

    #[tokio::test]
    async fn launches_sign_ins_and_deletes_exclude_each_other() {
        let db = mem_db().await;
        let root = tmp_root();
        let registry = crate::runs::new_registry();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let home = root.join(&a.id);
        let code = |r: &Result<(), String>| r.as_ref().err().and_then(|e| account_error_code(e));

        // A launch holds the account (from resolve until its value is dropped):
        // the delete is refused and touches nothing.
        let launch = resolve_runtime_account(&db, None).await.unwrap().unwrap();
        let held = launch.clone();
        drop(launch);
        let r = delete_codex_account_guarded(&db, &registry, &root, &a.id).await;
        assert_eq!(code(&r).as_deref(), Some(ERR_IN_USE));
        assert!(home.exists() && fetch_account(&db, &a.id).await.is_ok());
        drop(held);
        assert!(
            !lifecycle_busy(&a.id),
            "the lease is gone with the last clone"
        );

        // While a delete holds its mark, no launch or sign-in starts on the account.
        let mark = begin_delete(&a.id).unwrap();
        let err = resolve_runtime_account(&db, Some(&a.id)).await.unwrap_err();
        assert_eq!(
            account_error_code(&err).as_deref(),
            Some(ERR_ACCOUNT_MISSING)
        );
        assert!(
            default_account_or_global(&db).await.is_none(),
            "default falls back to ~/.codex"
        );
        assert_eq!(
            account_error_code(&begin_login(&a.id).unwrap_err()).as_deref(),
            Some(ERR_ACCOUNT_MISSING)
        );
        assert!(validate_codex_account_inner(None, &db, &a.id)
            .await
            .is_err());
        assert_eq!(
            code(&begin_delete(&a.id).map(drop)).as_deref(),
            Some(ERR_IN_USE),
            "one delete at a time"
        );
        drop(mark);

        // Idle → deleted; a later resolve finds nothing and recreates no home.
        delete_codex_account_guarded(&db, &registry, &root, &a.id)
            .await
            .unwrap();
        assert!(!home.exists());
        let err = resolve_runtime_account(&db, Some(&a.id)).await.unwrap_err();
        assert_eq!(account_error_code(&err).as_deref(), Some(ERR_NOT_FOUND));
        assert!(!home.exists(), "no orphan home recreated");
        assert!(!lifecycle_busy(&a.id));
    }

    #[tokio::test]
    async fn a_default_deleted_before_its_lease_resolves_to_the_next_default() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let b = create_codex_account_in(&db, &root, "B").await.unwrap();
        // A's row is gone (and B is default now) by the time the launch resolves.
        delete_codex_account_inner(&db, &a.id).await.unwrap();
        let got = resolve_runtime_account(&db, None).await.unwrap().unwrap();
        assert_eq!(got.id, b.id);
        assert!(
            matches!(resolve_leased(&db, Some(&a.id)).await, Err(e) if account_error_code(&e).as_deref() == Some(ERR_NOT_FOUND))
        );
    }

    #[tokio::test]
    async fn startup_restores_trash_of_live_rows_and_sweeps_the_rest() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let b = create_codex_account_in(&db, &root, "B").await.unwrap();
        // Crash after the rename, before the row went: A's home is aside.
        let a_trash = root.join(trash_name(&a.id));
        std::fs::write(root.join(&a.id).join("rollout.jsonl"), "x").unwrap();
        std::fs::rename(root.join(&a.id), &a_trash).unwrap();
        // A delete that committed: no row, trash left.
        let gone = Uuid::new_v4().to_string();
        let gone_trash = root.join(trash_name(&gone));
        std::fs::create_dir_all(&gone_trash).unwrap();
        // B's home was recreated while its trash lingers: both kept.
        let b_trash = root.join(trash_name(&b.id));
        std::fs::create_dir_all(&b_trash).unwrap();
        let odd = root.join(".trash-not-an-id");
        std::fs::create_dir_all(&odd).unwrap();
        assert_eq!(
            trash_account_id(&a_trash.file_name().unwrap().to_string_lossy()),
            Some(a.id.clone())
        );

        reconcile_managed_root(&db, &root, ORPHAN_HOME_MAX_AGE).await;
        assert!(
            root.join(&a.id).join("rollout.jsonl").exists(),
            "A's transcripts are back"
        );
        assert!(!a_trash.exists());
        assert!(!gone_trash.exists());
        assert!(b_trash.exists() && root.join(&b.id).exists());
        assert!(odd.exists());
    }

    #[tokio::test]
    async fn startup_removes_only_old_homes_without_a_row() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        // Removed by device sync (row only): the home stays for a while.
        let orphan = create_codex_account_in(&db, &root, "Gone").await.unwrap();
        delete_codex_account_inner(&db, &orphan.id).await.unwrap();
        let stray = root.join("not-a-uuid");
        std::fs::create_dir_all(&stray).unwrap();

        reconcile_managed_root(&db, &root, ORPHAN_HOME_MAX_AGE).await;
        assert!(root.join(&orphan.id).exists(), "recent orphan kept");

        // Held by something (e.g. a sign-in): kept even when old.
        let lease = begin_login(&orphan.id).unwrap();
        reconcile_managed_root(&db, &root, Duration::ZERO).await;
        assert!(root.join(&orphan.id).exists());
        drop(lease);

        // Old enough (no auth.json → no sign-out attempted): deleted.
        reconcile_managed_root(&db, &root, Duration::ZERO).await;
        assert!(!root.join(&orphan.id).exists());
        assert!(
            root.join(&a.id).exists(),
            "accounts with a row are never touched"
        );
        assert!(stray.exists(), "only <uuid> homes are managed");
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            2,
            "no trash left behind"
        );
    }

    #[tokio::test]
    async fn balance_leaves_the_default_alone_during_a_sign_in() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let b = create_codex_account_in(&db, &root, "B").await.unwrap();
        for id in [&a.id, &b.id] {
            mark_codex_account_status(&db, id, STATUS_READY).await;
        }
        persist_codex_account_plan_usage(&db, Some(&a.id), &rate_limits(90.0)).await;
        persist_codex_account_plan_usage(&db, Some(&b.id), &rate_limits(10.0)).await;
        assert_eq!(apply_codex_balance_with(&db, true).await.unwrap(), None);
        assert_eq!(default_account_id(&db).await, Some(a.id.clone()));
        assert_eq!(
            apply_codex_balance_with(&db, false).await.unwrap(),
            Some((b.id, Some(a.id)))
        );
    }

    async fn insert_run(db: &Db, id: &str, account: Option<&str>, origin: Option<&str>) {
        sqlx::query("INSERT OR IGNORE INTO projects (id, name, path, created_at) VALUES ('p1', 'P', '/tmp/p1', 'x')")
            .execute(db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, status, engine, created_at, codex_account_id, codex_account_origin) \
             VALUES (?, 'p1', 'session', 'running', 'codex', 'c', ?, ?)",
        )
        .bind(id)
        .bind(account)
        .bind(origin)
        .execute(db)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn delete_is_refused_while_a_run_uses_the_account() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let b = create_codex_account_in(&db, &root, "B").await.unwrap();
        insert_run(&db, "on-a", Some(&a.id), Some(&a.id)).await;
        insert_run(&db, "resume-a", None, Some(&a.id)).await;
        insert_run(&db, "fresh", None, None).await;
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let in_use = |r: Result<(), String>| {
            account_error_code(&r.unwrap_err()).as_deref() == Some(ERR_IN_USE)
        };

        // Live by the account it spawned on, or launching a resume of its thread.
        assert!(in_use(
            account_idle_given(&db, &s(&["on-a"]), &[], &a.id).await
        ));
        assert!(in_use(
            account_idle_given(&db, &[], &s(&["resume-a"]), &a.id).await
        ));
        // A fresh launch not stamped yet takes the default (A), not B.
        assert!(in_use(
            account_idle_given(&db, &[], &s(&["fresh"]), &a.id).await
        ));
        account_idle_given(&db, &[], &s(&["fresh"]), &b.id)
            .await
            .unwrap();
        // Nothing live on B; finished runs of A don't count.
        account_idle_given(&db, &s(&["on-a", "resume-a"]), &[], &b.id)
            .await
            .unwrap();
        account_idle_given(&db, &[], &[], &a.id).await.unwrap();

        let registry = crate::runs::new_registry();
        ensure_account_idle(&db, &registry, &b.id).await.unwrap();
    }

    #[tokio::test]
    async fn a_failed_delete_keeps_the_account_and_its_home() {
        let db = mem_db().await;
        let root = tmp_root();
        let a = create_codex_account_in(&db, &root, "A").await.unwrap();
        let home = root.join(&a.id);
        std::fs::write(home.join("marker"), "x").unwrap();
        // The row can't be dropped (a trigger aborts the delete) → the home is put back.
        sqlx::query(
            "CREATE TRIGGER t_keep BEFORE DELETE ON codex_accounts BEGIN SELECT RAISE(ABORT, 'locked'); END",
        )
        .execute(&db)
        .await
        .unwrap();
        assert!(remove_codex_account(&db, &root, &a.id).await.is_err());
        assert!(
            fetch_account(&db, &a.id).await.is_ok(),
            "the account is still listed"
        );
        assert!(home.join("marker").exists(), "its home is back in place");
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            1,
            "no trash left behind"
        );

        // The home can't be moved aside → nothing is dropped either.
        sqlx::query("DROP TRIGGER t_keep")
            .execute(&db)
            .await
            .unwrap();
        #[cfg(unix)]
        {
            set_mode(&root, 0o500).unwrap();
            assert!(remove_codex_account(&db, &root, &a.id).await.is_err());
            set_mode(&root, 0o700).unwrap();
            assert!(fetch_account(&db, &a.id).await.is_ok());
            assert!(home.exists());
        }
        remove_codex_account(&db, &root, &a.id).await.unwrap();
        assert!(!home.exists());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn concurrent_first_creates_make_exactly_one_default() {
        let file = std::env::temp_dir().join(format!("devdy-codex-default-{}.db", Uuid::new_v4()));
        let db = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .filename(&file)
                    .create_if_missing(true)
                    .busy_timeout(Duration::from_secs(10)),
            )
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        let root = tmp_root();
        let creates = (0..8).map(|i| {
            let (db, root) = (db.clone(), root.clone());
            tokio::spawn(
                async move { create_codex_account_in(&db, &root, &format!("acct {i}")).await },
            )
        });
        for c in creates {
            c.await.unwrap().unwrap();
        }
        let defaults: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM codex_accounts WHERE is_default = 1")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(defaults, 1);
        // The index refuses a second default outright; switching still works.
        let other: String =
            sqlx::query_scalar("SELECT id FROM codex_accounts WHERE is_default = 0 LIMIT 1")
                .fetch_one(&db)
                .await
                .unwrap();
        assert!(
            sqlx::query("UPDATE codex_accounts SET is_default = 1 WHERE id = ?")
                .bind(&other)
                .execute(&db)
                .await
                .is_err()
        );
        set_default_codex_account_inner(&db, &other).await.unwrap();
        assert_eq!(default_account_id(&db).await, Some(other));
        db.close().await;
        let _ = std::fs::remove_file(&file);
    }

    #[tokio::test]
    async fn migration_keeps_the_oldest_of_duplicate_defaults() {
        let db = mem_db().await;
        sqlx::query("DROP INDEX idx_codex_accounts_single_default")
            .execute(&db)
            .await
            .unwrap();
        for (id, created) in [
            ("n", "2026-02-01"),
            ("o", "2026-01-01"),
            ("x", "2026-03-01"),
        ] {
            sqlx::query("INSERT INTO codex_accounts (id, label, codex_home, is_default, created_at) VALUES (?, ?, ?, ?, ?)")
                .bind(id)
                .bind(id)
                .bind(format!("/tmp/{id}"))
                .bind((id != "x") as i64)
                .bind(created)
                .execute(&db)
                .await
                .unwrap();
        }
        sqlx::raw_sql(include_str!(
            "../../migrations/0101_codex_accounts_single_default.sql"
        ))
        .execute(&db)
        .await
        .unwrap();
        let defaults: Vec<String> =
            sqlx::query_scalar("SELECT id FROM codex_accounts WHERE is_default = 1")
                .fetch_all(&db)
                .await
                .unwrap();
        assert_eq!(defaults, ["o"]);
    }

    #[test]
    fn error_shapes() {
        let e = account_error(ERR_LOGIN_BUSY, "x");
        assert_eq!(account_error_code(&e).as_deref(), Some(ERR_LOGIN_BUSY));
        assert_eq!(account_error_code("plain text"), None);
        assert_eq!(
            account_error_code(r#"{"code":"engine_missing","message":"m"}"#),
            None
        );
        let port = login_start_error(RpcError {
            code: Some(-32000),
            message: "Address already in use (os error 48)".into(),
        });
        assert_eq!(
            account_error_code(&port).as_deref(),
            Some(ERR_LOGIN_PORT_BUSY)
        );
        let other = login_start_error(RpcError {
            code: None,
            message: "boom".into(),
        });
        assert_eq!(
            account_error_code(&other).as_deref(),
            Some(ERR_LOGIN_FAILED)
        );
        assert_eq!(short(&"x".repeat(300)).chars().count(), 201);
    }

    #[tokio::test]
    async fn usage_trigger_stamps_codex_account_on_ledger_rows() {
        let db = mem_db().await;
        let a = create_codex_account_in(&db, &tmp_root(), "A")
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'P', '/tmp/p1', 'x')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO runs (id, project_id, type, status, engine, created_at, codex_account_id) VALUES ('r1', 'p1', 'session', 'done', 'codex', 'c', ?)")
            .bind(&a.id)
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO run_usage (id, run_id, engine, created_at) VALUES ('u1', 'r1', 'codex', 'c')")
            .execute(&db)
            .await
            .unwrap();
        let stamped: Option<String> =
            sqlx::query_scalar("SELECT codex_account_id FROM run_usage WHERE run_id = 'r1'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(stamped, Some(a.id));
    }

    /// Real managed codex, temp CODEX_HOME (never `~/.codex`): starts a browser
    /// and a device-code sign-in up to the URL / code, then cancels both.
    /// Run by hand: `cargo test --manifest-path src-tauri/Cargo.toml
    /// real_codex_login_reaches_url_and_cancels -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn real_codex_login_reaches_url_and_cancels() {
        let home = tmp_root().join("real");
        prepare_home(&home).unwrap();
        let server = AppServer::start(&home, "test")
            .await
            .expect("managed codex");
        let info = rpc::read_account(&server.rpc, false).await.unwrap();
        assert!(!info.logged_in);

        if callback_port_free() {
            let start = rpc::start_login(&server.rpc, LoginMethod::Browser)
                .await
                .unwrap();
            let LoginStart::Browser { auth_url, login_id } = &start else {
                panic!()
            };
            assert!(auth_url.starts_with("https://auth.openai.com/"));
            assert!(
                !callback_port_free(),
                "codex now listens on {CALLBACK_PORT}"
            );
            let cancel = Notify::new();
            cancel.notify_one();
            let out =
                rpc::wait_login(&server.rpc, login_id, Duration::from_secs(10), &cancel).await;
            assert_eq!(out, LoginOutcome::Cancelled);
            println!(
                "browser: auth URL received ({} chars), cancelled",
                auth_url.len()
            );
        } else {
            println!("browser: port {CALLBACK_PORT} busy, skipped");
        }

        let start = rpc::start_login(&server.rpc, LoginMethod::Device)
            .await
            .unwrap();
        let LoginStart::Device {
            verification_url,
            user_code,
            login_id,
        } = &start
        else {
            panic!()
        };
        assert!(verification_url.starts_with("https://"));
        assert!(!user_code.is_empty());
        let cancel = Notify::new();
        cancel.notify_one();
        let out = rpc::wait_login(&server.rpc, login_id, Duration::from_secs(10), &cancel).await;
        assert_eq!(out, LoginOutcome::Cancelled);
        println!("device: {verification_url} + code received, cancelled");
        drop(server);
        assert!(!home.join("auth.json").exists());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(callback_port_free(), "the callback port is released");
    }
}
