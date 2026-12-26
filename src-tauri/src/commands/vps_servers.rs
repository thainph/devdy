//! Central VPS/server management (parallel to github_accounts / mcp).
//!
//! A managed server is defined once (label, host, port, user, auth method). Its
//! secrets — the SSH private-key passphrase, if any, and the private key itself
//! when Devdy manages it — live in the macOS Keychain (consolidated store, map
//! `servers`). SQLite never holds either: only where the key lives
//! (`key_storage`) and its public half (`public_key`). The frontend only ever
//! receives derived flags (`has_passphrase`, the key's fingerprint…). A managed
//! key is never written to disk: connection tests and runs feed it to a
//! throwaway ssh-agent over `ssh-add -`'s stdin, and ssh is pointed at a `.pub`.
//! Connection testing runs SSH non-interactively (`BatchMode=yes` +
//! `ConnectTimeout`) so it never prompts and never leaks a secret through argv.

use crate::db::Db;
use crate::runs::ssh_access::{self, KeyLoad, KeyRef, ProbeAgent};
use crate::secrets;
use crate::ssh_keys;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;
use zeroize::Zeroizing;

// ---- Wire types ------------------------------------------------------------

/// Server summary for list/detail views. Never carries a secret VALUE — only
/// derived flags (`has_passphrase`, `key_*`).
#[derive(Debug, Serialize, Clone)]
pub struct VpsServer {
    pub id: String,
    pub label: String,
    pub host: String,
    pub port: i64,
    pub username: String,
    pub auth_method: String, // 'agent' | 'key'
    /// The user's own key file (`key_storage = "file"`); `None` for a Keychain-held key.
    pub private_key_path: Option<String>,
    pub tags: Option<String>,
    pub status: Option<String>, // 'online' | 'offline' | 'unknown' | None
    pub last_checked_at: Option<String>,
    pub has_passphrase: bool, // derived from Keychain, never the value
    #[serde(flatten)]
    pub key: KeySummary,
    pub created_at: String,
}

/// Where a key-auth server's private key lives, for the UI. No secret.
#[derive(Debug, Serialize, Clone, Default)]
pub struct KeySummary {
    /// `"keychain"` | `"file"` | `None` (agent auth).
    pub key_storage: Option<String>,
    /// For a Keychain key: whether this machine's Keychain actually holds it.
    pub key_present: bool,
    /// The managed key's original file name (cosmetic).
    pub key_file_name: Option<String>,
    /// `SHA256:…` of the public key, when known.
    pub key_fingerprint: Option<String>,
    /// Whether the key itself is passphrase-protected (`None`: unknown).
    pub key_encrypted: Option<bool>,
}

// No `Debug` derive: this payload holds a secret (`passphrase`), so we never
// want it accidentally rendered via `{:?}` in a log/error (SEC-001).
#[derive(Deserialize)]
pub struct CreateServerPayload {
    pub label: String,
    pub host: String,
    #[serde(default)]
    pub port: Option<i64>, // default 22 when None
    pub username: String,
    pub auth_method: String,
    #[serde(default)]
    pub private_key_path: Option<String>,
    #[serde(default)]
    pub private_key_source_path: Option<String>, // key file selected by the user; imported into the Keychain
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub passphrase: Option<String>, // Some(v) → store in Keychain; None → skip
}

// No `Debug` derive: holds a secret (`passphrase`) — see CreateServerPayload (SEC-001).
#[derive(Deserialize)]
pub struct UpdateServerPayload {
    pub id: String,
    pub label: String,
    pub host: String,
    #[serde(default)]
    pub port: Option<i64>,
    pub username: String,
    pub auth_method: String,
    #[serde(default)]
    pub private_key_path: Option<String>,
    #[serde(default)]
    pub private_key_source_path: Option<String>, // key file selected by the user; imported into the Keychain
    #[serde(default)]
    pub tags: Option<String>,
    #[serde(default)]
    pub passphrase: Option<String>, // None/"" → keep; Some(non-empty) → overwrite
}

/// Result of a connection test (shape matches `mcp::TestConnectionResult`).
#[derive(Debug, Serialize)]
pub struct TestConnectionResult {
    pub ok: bool,
    pub message: String,
    /// Why it failed, as a short code the UI translates (see [`probe_failure`]).
    /// Never raw ssh output.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
}

// ---- Validation ------------------------------------------------------------

/// Validated, normalized fields ready for persistence.
#[derive(Debug)]
struct ValidatedFields {
    port: i64,
    auth_method: String,
    /// `Some(path)` only for auth_method == "key" with a user key file; `None`
    /// when a selected key is imported, the Keychain already holds one, or "agent".
    private_key_path: Option<String>,
}

const SERVER_KEYS_DIR: &str = "server-keys";

fn trimmed_optional(value: &Option<String>) -> Option<String> {
    value
        .as_ref()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
}

/// Validate BR-001..003 BEFORE any write. Returns cleaned fields on success,
/// `Err(String)` otherwise. `stored_key`: the Keychain already holds this server's key.
#[allow(clippy::too_many_arguments)]
fn validate_payload(
    label: &str,
    host: &str,
    username: &str,
    port: Option<i64>,
    auth_method: &str,
    private_key_path: &Option<String>,
    private_key_source_path: &Option<String>,
    stored_key: bool,
) -> Result<ValidatedFields, String> {
    // BR-003: label/host/username non-empty after trim.
    if label.trim().is_empty() {
        return Err("label cannot be empty".to_string());
    }
    if host.trim().is_empty() {
        return Err("host cannot be empty".to_string());
    }
    if username.trim().is_empty() {
        return Err("username cannot be empty".to_string());
    }

    // BR-003: port defaults to 22, must be 1..=65535.
    let port = port.unwrap_or(22);
    if !(1..=65535).contains(&port) {
        return Err(format!("port must be between 1 and 65535 (got {})", port));
    }

    // BR-001: auth_method ∈ {agent, key}.
    match auth_method {
        "agent" => Ok(ValidatedFields {
            port,
            auth_method: auth_method.to_string(),
            private_key_path: None, // 'agent' ignores the key path → NULL
        }),
        "key" => {
            // BR-002: 'key' requires a newly selected key to import, a key already in the
            // Keychain, or the user's own key file.
            let fields = |path| ValidatedFields {
                port,
                auth_method: auth_method.to_string(),
                private_key_path: path,
            };
            if trimmed_optional(private_key_source_path).is_some() || stored_key {
                return Ok(fields(None));
            }
            match trimmed_optional(private_key_path) {
                Some(p) => Ok(fields(Some(p))),
                None => Err("auth_method 'key' requires a private key file".to_string()),
            }
        }
        other => Err(format!(
            "auth_method must be 'agent' or 'key' (got '{}')",
            other
        )),
    }
}

fn sanitize_key_filename(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let out = out.trim_matches('.').to_string();
    if out.is_empty() {
        "id_key".to_string()
    } else {
        out
    }
}

fn key_filename_from_source(source: &Path) -> String {
    source
        .file_name()
        .and_then(|name| name.to_str())
        .map(sanitize_key_filename)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "id_key".to_string())
}

/// A private key read into memory from a file the user picked. No `Debug`.
struct KeySource {
    file_name: String,
    data: Zeroizing<Vec<u8>>,
    info: ssh_keys::KeyInfo,
}

/// Read and check a key file (never logs or echoes its content).
fn read_key_source(source_path: &str) -> Result<KeySource, String> {
    let source_path = source_path.trim();
    if source_path.is_empty() {
        return Err("private key file is required".to_string());
    }
    let source = PathBuf::from(source_path);
    let meta =
        fs::metadata(&source).map_err(|e| format!("Private key file cannot be read: {e}"))?;
    if !meta.is_file() {
        return Err("Private key selection must be a file".to_string());
    }
    if meta.len() as usize > ssh_keys::MAX_KEY_BYTES {
        return Err(ssh_keys::NotAPrivateKey.to_string());
    }
    let data = Zeroizing::new(
        fs::read(&source).map_err(|e| format!("Private key file cannot be read: {e}"))?,
    );
    let info = ssh_keys::inspect(&data).map_err(|e| e.to_string())?;
    Ok(KeySource {
        file_name: key_filename_from_source(&source),
        data,
        info,
    })
}

/// Store `key` in the Keychain for `server_id` and return its public key line (derived
/// in-process, else from a throwaway agent — a legacy PEM key; `None` when neither works).
/// Call after the server's passphrase (if any) is stored: the agent needs it.
async fn store_key(
    app: &AppHandle,
    server_id: &str,
    key: &KeySource,
) -> Result<Option<String>, String> {
    secrets::set_server_key(server_id, &key.file_name, &key.data)
        .map_err(|e| format!("Failed to store the private key in the Keychain: {e}"))?;
    Ok(match &key.info.public_key {
        Some(p) => Some(p.clone()),
        None => ssh_access::public_key_via_agent(app, server_id, &key.data).await,
    })
}

/// Whether `path` is a private key file an older Devdy copied into its own key store (as
/// opposed to a user path such as `~/.ssh/id_ed25519`). Such files move into the Keychain
/// at startup ([`migrate_managed_keys`]).
pub(crate) fn is_managed_key_path_in(app_data: &Path, path: &str) -> bool {
    Path::new(path).starts_with(app_data.join(SERVER_KEYS_DIR))
}

/// Overwrite a file with zeros, flush it to disk and remove it (best-effort: a copy-on-write
/// file system may keep the old blocks, but the plaintext is no longer reachable by path).
fn wipe_file(path: &Path) {
    use std::io::Write;
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.is_file() {
            if let Ok(mut f) = fs::OpenOptions::new().write(true).open(path) {
                let zeros = vec![0u8; meta.len() as usize];
                let _ = f.write_all(&zeros);
                let _ = f.sync_all();
            }
        }
    }
    let _ = fs::remove_file(path);
}

/// Wipe the managed key files an older Devdy kept for `server_id` (and the dir, if empty).
fn wipe_managed_key_dir(app_data: &Path, server_id: &str) {
    let dir = app_data.join(SERVER_KEYS_DIR).join(server_id);
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            wipe_file(&entry.path());
        }
    }
    let _ = fs::remove_dir(&dir);
    let _ = fs::remove_dir(app_data.join(SERVER_KEYS_DIR));
}

fn wipe_managed_keys(app: &AppHandle, server_id: &str) {
    if let Ok(dir) = app.path().app_data_dir() {
        wipe_managed_key_dir(&dir, server_id);
    }
}

// ---- Row mapping -----------------------------------------------------------

const SELECT_COLS: &str = "id, label, host, port, username, auth_method, private_key_path, \
     tags, status, last_checked_at, created_at, key_storage, public_key";
const PROJECT_SERVER_SELECT_COLS: &str = "servers.id, servers.label, servers.host, servers.port, \
     servers.username, servers.auth_method, servers.private_key_path, servers.tags, servers.status, \
     servers.last_checked_at, servers.created_at, servers.key_storage, servers.public_key";

/// The key summary of a row: Keychain presence / file name / encryption come from the
/// in-memory store (no prompt beyond the store's one load), the fingerprint from the
/// stored public key.
fn key_summary(id: &str, row: &sqlx::sqlite::SqliteRow) -> KeySummary {
    let auth_method: String = row.get("auth_method");
    if auth_method != "key" {
        return KeySummary::default();
    }
    let storage: Option<String> = row.get("key_storage");
    let public_key: Option<String> = row.get("public_key");
    let path: Option<String> = row.get("private_key_path");
    let storage = storage.or_else(|| path.as_ref().map(|_| "file".to_string()));
    let mut summary = KeySummary {
        key_fingerprint: public_key.as_deref().and_then(ssh_keys::fingerprint),
        ..Default::default()
    };
    if storage.as_deref() == Some("keychain") {
        if let Some(key) = secrets::get_server_key(id) {
            summary.key_present = true;
            summary.key_file_name = Some(key.file_name.clone());
            let info = key.bytes().and_then(|b| ssh_keys::inspect(&b).ok());
            summary.key_encrypted = info.as_ref().and_then(|i| i.encrypted);
            if summary.key_fingerprint.is_none() {
                summary.key_fingerprint = info
                    .and_then(|i| i.public_key)
                    .as_deref()
                    .and_then(ssh_keys::fingerprint);
            }
        }
    } else {
        summary.key_present = path.as_deref().is_some_and(|p| Path::new(p).is_file());
    }
    summary.key_storage = storage;
    summary
}

fn row_to_server(row: &sqlx::sqlite::SqliteRow) -> VpsServer {
    let id: String = row.get("id");
    let has_passphrase = secrets::has_server_secret(&id);
    VpsServer {
        label: row.get("label"),
        host: row.get("host"),
        port: row.get("port"),
        username: row.get("username"),
        auth_method: row.get("auth_method"),
        private_key_path: row.get("private_key_path"),
        tags: row.get("tags"),
        status: row.get("status"),
        last_checked_at: row.get("last_checked_at"),
        has_passphrase,
        key: key_summary(&id, row),
        created_at: row.get("created_at"),
        id,
    }
}

async fn fetch_server(db: &Db, id: &str) -> Result<VpsServer, String> {
    let row = sqlx::query(&format!("SELECT {} FROM servers WHERE id = ?", SELECT_COLS))
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(|e| format!("Server not found: {}", e))?;
    Ok(row_to_server(&row))
}

/// The key location of a server row (no secret).
async fn fetch_key_ref(db: &Db, id: &str) -> Result<KeyRef, String> {
    let row =
        sqlx::query("SELECT key_storage, private_key_path, public_key FROM servers WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .map_err(|e| format!("Server not found: {}", e))?;
    Ok(KeyRef {
        key_storage: row.get("key_storage"),
        private_key_path: row.get("private_key_path"),
        public_key: row.get("public_key"),
    })
}

/// Public accessor for other command modules. Returns the server summary —
/// public metadata only, never a secret VALUE (SEC-101/SEC-201).
///
/// Kept as a foundation accessor after the GĐ3 deploy module (its sole caller)
/// was removed in the ssh-transparent-connect pivot.
#[allow(dead_code)]
pub(crate) async fn fetch_server_public(db: &Db, id: &str) -> Result<VpsServer, String> {
    fetch_server(db, id).await
}

// ---- CRUD commands ---------------------------------------------------------

#[tauri::command]
pub async fn list_vps_servers(db: State<'_, Db>) -> Result<Vec<VpsServer>, String> {
    let rows = sqlx::query(&format!(
        "SELECT {} FROM servers ORDER BY label",
        SELECT_COLS
    ))
    .fetch_all(db.inner())
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(row_to_server).collect())
}

#[tauri::command]
pub async fn create_vps_server(
    app: AppHandle,
    db: State<'_, Db>,
    payload: CreateServerPayload,
) -> Result<VpsServer, String> {
    let _sync = crate::sync_freeze::shared().await?;
    // Validate BEFORE any write (BR-001..003).
    let fields = validate_payload(
        &payload.label,
        &payload.host,
        &payload.username,
        payload.port,
        &payload.auth_method,
        &payload.private_key_path,
        &payload.private_key_source_path,
        false,
    )?;
    let source = match trimmed_optional(&payload.private_key_source_path) {
        Some(path) if fields.auth_method == "key" => Some(read_key_source(&path)?),
        _ => None,
    };

    let id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();

    // Secrets first (passphrase before the key: deriving a legacy key's public half needs
    // it); the row only once they are stored, so a row never points at a missing key.
    if let Some(pass) = payload.passphrase.as_ref().filter(|p| !p.is_empty()) {
        secrets::set_server_secret(&id, pass)
            .map_err(|e| format!("Failed to store passphrase: {}", e))?;
    }
    let (key_storage, public_key, private_key_path) = match &source {
        Some(key) => match store_key(&app, &id, key).await {
            Ok(public) => (Some("keychain"), public, None),
            Err(e) => {
                let _ = secrets::delete_server_secret(&id);
                return Err(e);
            }
        },
        None if fields.auth_method == "key" => {
            (Some("file"), None, fields.private_key_path.clone())
        }
        None => (None, None, None),
    };

    let insert_result = sqlx::query(
        "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, \
         tags, status, last_checked_at, created_at, key_storage, public_key) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?, ?)",
    )
    .bind(&id)
    .bind(payload.label.trim())
    .bind(payload.host.trim())
    .bind(fields.port)
    .bind(payload.username.trim())
    .bind(&fields.auth_method)
    .bind(&private_key_path)
    .bind(&payload.tags)
    .bind(&now)
    .bind(key_storage)
    .bind(&public_key)
    .execute(db.inner())
    .await;
    if let Err(e) = insert_result {
        let _ = secrets::delete_server_secret(&id);
        return Err(e.to_string());
    }

    fetch_server(db.inner(), &id).await
}

#[tauri::command]
pub async fn update_vps_server(
    app: AppHandle,
    db: State<'_, Db>,
    payload: UpdateServerPayload,
) -> Result<VpsServer, String> {
    let _sync = crate::sync_freeze::shared().await?;
    // Ensure the server exists; keep its key as the default when the user edits other
    // fields without selecting a replacement key.
    let existing = fetch_key_ref(db.inner(), &payload.id).await?;
    let in_keychain = existing.key_storage.as_deref() == Some("keychain");
    let effective_private_key_path = trimmed_optional(&payload.private_key_path)
        .or_else(|| trimmed_optional(&existing.private_key_path).filter(|_| !in_keychain));

    // Validate BEFORE any write (BR-001..003).
    let fields = validate_payload(
        &payload.label,
        &payload.host,
        &payload.username,
        payload.port,
        &payload.auth_method,
        &effective_private_key_path,
        &payload.private_key_source_path,
        in_keychain && secrets::has_server_key(&payload.id),
    )?;
    let source = match trimmed_optional(&payload.private_key_source_path) {
        Some(path) if fields.auth_method == "key" => Some(read_key_source(&path)?),
        _ => None,
    };

    // BR-005 / AC-008: a new non-empty passphrase overwrites; None/"" keeps the
    // stored value untouched. Stored before a new key (its public half may need it).
    if let Some(pass) = payload.passphrase.as_ref().filter(|p| !p.is_empty()) {
        secrets::set_server_secret(&payload.id, pass)
            .map_err(|e| format!("Failed to store passphrase: {}", e))?;
    }

    let (key_storage, public_key, private_key_path) = if fields.auth_method != "key" {
        (None, None, None)
    } else if let Some(key) = &source {
        (
            Some("keychain"),
            store_key(&app, &payload.id, key).await?,
            None,
        )
    } else if in_keychain && fields.private_key_path.is_none() {
        (Some("keychain"), existing.public_key.clone(), None)
    } else {
        let path = fields.private_key_path.clone();
        let public = existing
            .public_key
            .clone()
            .filter(|_| path == existing.private_key_path);
        (Some("file"), public, path)
    };

    sqlx::query(
        "UPDATE servers SET label = ?, host = ?, port = ?, username = ?, auth_method = ?, \
         private_key_path = ?, tags = ?, key_storage = ?, public_key = ? WHERE id = ?",
    )
    .bind(payload.label.trim())
    .bind(payload.host.trim())
    .bind(fields.port)
    .bind(payload.username.trim())
    .bind(&fields.auth_method)
    .bind(&private_key_path)
    .bind(&payload.tags)
    .bind(key_storage)
    .bind(&public_key)
    .bind(&payload.id)
    .execute(db.inner())
    .await
    .map_err(|e| e.to_string())?;

    // A key no longer used goes: the Keychain copy when the server stopped using it, and any
    // file an older Devdy kept for it.
    if key_storage != Some("keychain") && in_keychain {
        let _ = secrets::delete_server_key(&payload.id);
    }
    if source.is_some() || fields.auth_method != "key" {
        wipe_managed_keys(&app, &payload.id);
    }

    fetch_server(db.inner(), &payload.id).await
}

/// Move a server's user key file (e.g. `~/.ssh/id_ed25519`) into the Keychain. The user's
/// own file is left where it is; a file an older Devdy kept in its key store is wiped.
#[tauri::command]
pub async fn import_vps_server_key(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
) -> Result<VpsServer, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let key_ref = fetch_key_ref(db.inner(), &id).await?;
    if key_ref.key_storage.as_deref() == Some("keychain") {
        return fetch_server(db.inner(), &id).await;
    }
    let path =
        trimmed_optional(&key_ref.private_key_path).ok_or("This server has no private key file")?;
    let mut source = read_key_source(&path)?;
    // Keep the original name (an older Devdy prefixed "<uuid>-" to its copies).
    source.file_name = strip_managed_prefix(&source.file_name);
    let public_key = store_key(&app, &id, &source).await?;
    sqlx::query("UPDATE servers SET key_storage = 'keychain', private_key_path = NULL, public_key = ? WHERE id = ?")
        .bind(&public_key)
        .bind(&id)
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    if let Ok(app_data) = app.path().app_data_dir() {
        if is_managed_key_path_in(&app_data, &path) {
            wipe_file(Path::new(&path));
            wipe_managed_key_dir(&app_data, &id);
        }
    }
    fetch_server(db.inner(), &id).await
}

/// Write a server's Keychain-held private key to `dest` (0600), after the device owner
/// re-authenticated (Touch ID / login password). Errors are short codes
/// (`auth_cancelled`, `auth_failed`, `auth_unavailable`, `key_missing`, `write_failed`).
#[tauri::command]
pub async fn export_vps_server_key(
    db: State<'_, Db>,
    id: String,
    dest: String,
) -> Result<(), String> {
    let row = sqlx::query("SELECT label, key_storage FROM servers WHERE id = ?")
        .bind(&id)
        .fetch_one(db.inner())
        .await
        .map_err(|e| format!("Server not found: {}", e))?;
    let label: String = row.get("label");
    let storage: Option<String> = row.get("key_storage");
    if storage.as_deref() != Some("keychain") || !secrets::has_server_key(&id) {
        return Err("key_missing".into());
    }
    let dest = PathBuf::from(dest.trim());
    if dest.as_os_str().is_empty() || dest.is_dir() {
        return Err("write_failed".into());
    }
    let reason = format!("export the SSH private key of “{label}”");
    tauri::async_runtime::spawn_blocking(move || {
        crate::local_auth::authenticate_owner(&reason).map_err(|e| e.code().to_string())?;
        // Read only after the owner said yes.
        let key = secrets::get_server_key(&id)
            .and_then(|k| k.bytes())
            .ok_or("key_missing")?;
        write_exported_key(&dest, &key).map_err(|_| "write_failed".to_string())
    })
    .await
    .map_err(|_| "write_failed".to_string())?
}

/// Write `data` to `path` with mode 0600 (also when replacing an existing file).
fn write_exported_key(path: &Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        crate::durable::write_atomic_mode(path, data, 0o600)?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        crate::durable::write_atomic(path, data)
    }
}

/// A managed key file's name without the `<uuid>-` prefix an older Devdy added.
fn strip_managed_prefix(name: &str) -> String {
    let prefixed =
        name.len() > 37 && name.as_bytes()[36] == b'-' && Uuid::parse_str(&name[..36]).is_ok();
    if prefixed {
        name[37..].to_string()
    } else {
        name.to_string()
    }
}

#[tauri::command]
pub async fn delete_vps_server(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    delete_vps_server_inner(Some(&app), db.inner(), &id).await
}

/// `app` locates key files an older Devdy kept for the server (`None` leaves them).
pub async fn delete_vps_server_inner(
    app: Option<&AppHandle>,
    db: &Db,
    id: &str,
) -> Result<(), String> {
    // BR-004: remove the Keychain secrets (passphrase + managed key) alongside the row.
    let _ = secrets::delete_server_secret(id);
    if let Some(app) = app {
        wipe_managed_keys(app, id);
    }
    sqlx::query("DELETE FROM servers WHERE id = ?")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---- Startup migration: managed key files → Keychain -----------------------

/// Where the migration stores keys (the Keychain store; a fake in tests).
pub(crate) trait ServerKeyStore {
    /// Whether the store can be written without wiping secrets it could not read.
    fn readable(&self) -> bool;
    fn set(&self, server_id: &str, file_name: &str, data: &[u8]) -> Result<(), String>;
    fn get(&self, server_id: &str) -> Option<Zeroizing<Vec<u8>>>;
}

pub(crate) struct KeychainServerKeys;

impl ServerKeyStore for KeychainServerKeys {
    fn readable(&self) -> bool {
        secrets::store_readable()
    }
    fn set(&self, server_id: &str, file_name: &str, data: &[u8]) -> Result<(), String> {
        secrets::set_server_key(server_id, file_name, data).map_err(|e| e.to_string())
    }
    fn get(&self, server_id: &str) -> Option<Zeroizing<Vec<u8>>> {
        secrets::get_server_key(server_id)?.bytes()
    }
}

/// What a migration pass did (counts only).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyMigration {
    pub moved: usize,
    pub failed: usize,
    /// The Keychain item could not be read: nothing was touched.
    pub skipped_unreadable: bool,
}

/// Move every private key file an older Devdy copied into `<app_data>/server-keys/` into the
/// Keychain: read it, store it, read it back and compare, then switch the row
/// (`key_storage = 'keychain'`, its public key, no path) and only then wipe the file. A file
/// that cannot be read or stored stays, and is retried at the next start. Files no server row
/// references any more (left behind by an older version) are wiped; empty dirs removed. A file
/// a device sync's undo history still names is kept until that history is pruned. Does
/// nothing while the Keychain item is unreadable. Idempotent.
pub(crate) async fn migrate_managed_keys_in(
    app_data: &Path,
    db: &Db,
    store: &impl ServerKeyStore,
) -> KeyMigration {
    let mut report = KeyMigration::default();
    let root = app_data.join(SERVER_KEYS_DIR);
    if !root.exists() {
        return report;
    }
    if !store.readable() {
        report.skipped_unreadable = true;
        return report;
    }
    let rows = match sqlx::query(
        "SELECT id, private_key_path FROM servers WHERE private_key_path IS NOT NULL \
         AND (key_storage IS NULL OR key_storage <> 'keychain')",
    )
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows,
        Err(_) => return report,
    };
    // Key files a sync's undo may still put back (its copy of the server names the file): kept
    // until the history is pruned; a later start wipes them.
    let in_history: Vec<String> = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        "SELECT previous, side_prev FROM device_sync_history_items WHERE kind = 'vpsServers'",
    )
    .fetch_all(db)
    .await
    .map(|rows| {
        rows.into_iter()
            .flat_map(|(a, b)| [a, b])
            .flatten()
            .collect()
    })
    .unwrap_or_default();
    let undo_needs = |path: &str| in_history.iter().any(|h| h.contains(path));
    for row in rows {
        let id: String = row.get("id");
        let path: String = row.get("private_key_path");
        if !is_managed_key_path_in(app_data, &path) {
            continue; // the user's own key file: never touched
        }
        match migrate_one(db, store, &id, Path::new(&path)).await {
            Ok(()) => {
                if !undo_needs(&path) {
                    wipe_file(Path::new(&path));
                }
                report.moved += 1;
            }
            Err(()) => report.failed += 1,
        }
    }
    // Leftovers no row references (a key replaced or a server deleted by an older version).
    let referenced: std::collections::HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT private_key_path FROM servers WHERE private_key_path IS NOT NULL",
    )
    .fetch_all(db)
    .await
    .map(|v| v.into_iter().collect())
    .unwrap_or_default();
    if let Ok(dirs) = fs::read_dir(&root) {
        for dir in dirs.flatten() {
            let dir = dir.path();
            if let Ok(files) = fs::read_dir(&dir) {
                for file in files.flatten() {
                    let file = file.path();
                    let path = file.to_string_lossy();
                    if !referenced.contains(path.as_ref()) && !undo_needs(path.as_ref()) {
                        wipe_file(&file);
                    }
                }
            }
            let _ = fs::remove_dir(&dir);
        }
    }
    let _ = fs::remove_dir(&root);
    report
}

async fn migrate_one(
    db: &Db,
    store: &impl ServerKeyStore,
    id: &str,
    path: &Path,
) -> Result<(), ()> {
    let data = Zeroizing::new(fs::read(path).map_err(|_| ())?);
    let file_name = path
        .file_name()
        .map(|f| strip_managed_prefix(&f.to_string_lossy()))
        .unwrap_or_else(|| "id_key".to_string());
    store.set(id, &file_name, &data).map_err(|_| ())?;
    match store.get(id) {
        Some(back) if back.as_slice() == data.as_slice() => {}
        _ => return Err(()),
    }
    let public_key = ssh_keys::inspect(&data).ok().and_then(|i| i.public_key);
    let mut tx = db.begin().await.map_err(|_| ())?;
    let updated = sqlx::query(
        "UPDATE servers SET key_storage = 'keychain', public_key = ?, private_key_path = NULL \
         WHERE id = ? AND private_key_path = ?",
    )
    .bind(&public_key)
    .bind(id)
    .bind(path.to_string_lossy().as_ref())
    .execute(&mut *tx)
    .await
    .map_err(|_| ())?
    .rows_affected();
    if updated != 1 {
        return Err(());
    }
    tx.commit().await.map_err(|_| ())
}

/// Startup: move managed key files into the Keychain. Release builds only — a debug build's
/// Keychain item is its own (`pnpm dev`), like the legacy secret migrations in `secrets`.
pub async fn migrate_managed_keys(app_data: PathBuf, db: Db) {
    if cfg!(debug_assertions) || !app_data.join(SERVER_KEYS_DIR).exists() {
        return;
    }
    let _sync = crate::sync_freeze::shared_wait().await;
    // The store's first load may prompt; it is done on a blocking thread at startup anyway.
    let readable = tauri::async_runtime::spawn_blocking(secrets::store_readable)
        .await
        .unwrap_or(false);
    if !readable {
        eprintln!("devdy: server keys not moved into the Keychain (Keychain item unreadable); retrying next start");
        return;
    }
    let r = migrate_managed_keys_in(&app_data, &db, &KeychainServerKeys).await;
    if r.moved > 0 || r.failed > 0 {
        eprintln!(
            "devdy: moved {} server key(s) into the Keychain ({} left for the next start)",
            r.moved, r.failed
        );
    }
}

// ---- Test connection -------------------------------------------------------

/// Overall wrapper timeout. ConnectTimeout=10 governs the TCP/SSH connect; the
/// extra headroom covers process spawn + auth so a dead host never hangs the UI.
const SSH_TIMEOUT: Duration = Duration::from_secs(12);

/// SEC-002 / BR-006: run SSH non-interactively and report reachability.
///
/// Command: `ssh -o BatchMode=yes -o ConnectTimeout=10 -o
/// StrictHostKeyChecking=accept-new -p <port> [-o IdentityFile=<pub> -o
/// IdentitiesOnly=yes] <user>@<host> echo devdy-ok`. `ok` requires exit 0 AND
/// stdout containing `devdy-ok`. A key-auth server's key (from the Keychain, or
/// the user's key file) is first loaded into a throwaway ssh-agent over stdin
/// (its passphrase via askpass), exactly as a run does — so the test answers
/// "will a run be able to log in", and the key never touches the disk. The
/// result (`online`/`offline`) plus `last_checked_at` is written back to the row.
/// Never logs a secret or raw ssh output.
#[tauri::command]
pub async fn test_vps_connection(
    app: AppHandle,
    db: State<'_, Db>,
    id: String,
) -> Result<TestConnectionResult, String> {
    let server = fetch_server(db.inner(), &id).await?;
    let key_ref = fetch_key_ref(db.inner(), &id).await?;

    let result = run_ssh_probe(&app, db.inner(), &server, &key_ref).await;

    let status = if result.ok { "online" } else { "offline" };
    let now = chrono::Utc::now().to_rfc3339();
    let _ = sqlx::query("UPDATE servers SET status = ?, last_checked_at = ? WHERE id = ?")
        .bind(status)
        .bind(&now)
        .bind(&id)
        .execute(db.inner())
        .await;

    Ok(result)
}

/// Spawn the non-interactive SSH probe under a hard timeout. Returns a concise
/// `TestConnectionResult`; deliberately does NOT include raw stdout/stderr in
/// the message so no server-side output can leak here.
///
/// The probe builds its ssh config with [`build_ssh_config`] — the same function a
/// real run uses — so "Test passes" ⇔ "a run can connect". The config is written to
/// a temp dir (0700/0600) and passed with `-F`; the dir is removed when the probe
/// finishes (success or failure).
async fn run_ssh_probe(
    app: &AppHandle,
    db: &Db,
    server: &VpsServer,
    key_ref: &KeyRef,
) -> TestConnectionResult {
    use crate::runs::ssh_access::{build_ssh_config, id_alias, slugify_alias, MappedServer};
    use std::collections::HashSet;
    use tokio::process::Command;

    let fail = |code: &'static str| TestConnectionResult {
        ok: false,
        message: probe_failure_message(code).to_string(),
        code: Some(code),
    };

    let is_key = server.auth_method == "key";
    // Load the key into a throwaway agent the way a run does. Kept alive until ssh exits.
    let mut agent: Option<(ProbeAgent, PathBuf)> = None;
    if is_key {
        // A key from another machine that did not come along (or a missing key file).
        let Some(material) = ssh_access::key_material(&server.id, key_ref) else {
            return fail("key_missing");
        };
        let probe = match ProbeAgent::start(app).await {
            Ok(a) => a,
            Err(_) => return fail("agent_unavailable"),
        };
        match ssh_access::load_key(app, &probe.sock, &server.id, &material, Some(60)).await {
            Ok(public_key) => {
                // Remember a public half learnt from the agent (legacy PEM key).
                if key_ref.public_key.is_none() {
                    let _ = sqlx::query(
                        "UPDATE servers SET public_key = ? WHERE id = ? AND public_key IS NULL",
                    )
                    .bind(&public_key)
                    .bind(&server.id)
                    .execute(db)
                    .await;
                }
                let Some(pub_path) = probe.write_public_key(&public_key) else {
                    return fail("agent_unavailable");
                };
                agent = Some((probe, pub_path));
            }
            Err(KeyLoad::NoPassphrase) => return fail("passphrase_needed"),
            Err(KeyLoad::Unavailable) => return fail("askpass_unavailable"),
            Err(KeyLoad::Rejected) if server.has_passphrase => return fail("passphrase_rejected"),
            Err(KeyLoad::Rejected) => return fail("key_unreadable"),
        }
    }

    // Capture the user's own agent socket before we set up per-host routing (SRS §3.3).
    let user_sock = std::env::var("SSH_AUTH_SOCK")
        .ok()
        .filter(|s| !s.is_empty());
    let per_run_sock = agent
        .as_ref()
        .map(|(a, _)| a.sock.to_string_lossy().into_owned());

    // Build the same kind of ssh config a run uses: IdentitiesOnly, StrictHostKeyChecking,
    // BatchMode, per-host IdentityAgent routing — so the probe faithfully mirrors a run.
    let mut aliases = HashSet::new();
    let mapped = MappedServer {
        alias: slugify_alias(&server.label, &mut aliases),
        id_alias: id_alias(&server.id),
        host: server.host.clone(),
        port: server.port,
        username: server.username.clone(),
        auth_method: server.auth_method.clone(),
        // Exactly the agent's copy of this key (its public half), like a run.
        identity_file: agent
            .as_ref()
            .map(|(_, pub_path)| pub_path.to_string_lossy().into_owned()),
    };
    let config_body = build_ssh_config(
        std::slice::from_ref(&mapped),
        user_sock.as_deref(),
        per_run_sock.as_deref(),
    );

    // Write the config to a temp dir isolated from the user's ~/.ssh/config.
    let probe_dir = match probe_config_dir(app) {
        Some(d) => d,
        None => return fail("ssh_unavailable"),
    };
    let config_path = probe_dir.join("config");
    if std::fs::write(&config_path, &config_body).is_err() {
        let _ = std::fs::remove_dir_all(&probe_dir);
        return fail("ssh_unavailable");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o600));
    }

    let mut cmd = Command::new("ssh");
    // ConnectTimeout is not part of the config template; pass it on the command line.
    cmd.arg("-F")
        .arg(&config_path)
        .arg("-o")
        .arg("ConnectTimeout=10")
        .arg(&mapped.alias)
        .arg("echo")
        .arg("devdy-ok");
    // Key auth: the config routes the host to the probe agent (`IdentityAgent`); agent auth:
    // to the user's own agent. SSH_AUTH_SOCK is left as it is.
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let output = match tokio::time::timeout(SSH_TIMEOUT, cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(_)) => {
            let _ = std::fs::remove_dir_all(&probe_dir);
            return fail("ssh_unavailable");
        }
        Err(_) => {
            let _ = std::fs::remove_dir_all(&probe_dir);
            return fail("timeout");
        }
    };
    drop(agent);
    let _ = std::fs::remove_dir_all(&probe_dir);

    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() && stdout.contains("devdy-ok") {
        return TestConnectionResult {
            ok: true,
            message: "Connection succeeded".to_string(),
            code: None,
        };
    }

    // stderr is only classified here, never returned or logged.
    let mut code = probe_failure(&String::from_utf8_lossy(&output.stderr));
    if code == "auth_failed" && !is_key {
        code = "agent_no_key";
    }
    fail(code)
}

/// Create a fresh temp dir for a probe ssh config (0700). Returns `None` on failure.
fn probe_config_dir(app: &AppHandle) -> Option<PathBuf> {
    let base = app.path().app_data_dir().ok()?;
    let dir = base
        .join("ssh-runs")
        .join(format!("probe-cfg-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

/// Map a failed ssh's stderr to a short code. Pure, so the raw output stays here.
fn probe_failure(stderr: &str) -> &'static str {
    let s = stderr.to_ascii_lowercase();
    if s.contains("remote host identification has changed")
        || s.contains("host key verification failed")
    {
        "host_key_changed"
    } else if s.contains("could not resolve hostname") {
        "dns"
    } else if s.contains("connection refused") {
        "refused"
    } else if s.contains("timed out")
        || s.contains("no route to host")
        || s.contains("network is unreachable")
    {
        "unreachable"
    } else if s.contains("load key") && s.contains("passphrase") {
        // A locked key ssh could not open in BatchMode: refined by the caller.
        "auth_failed"
    } else if s.contains("unprotected private key file")
        || s.contains("load key")
        || s.contains("invalid format")
    {
        "key_unreadable"
    } else if s.contains("permission denied") || s.contains("too many authentication failures") {
        "auth_failed"
    } else {
        "failed"
    }
}

/// English fallback for a failure code (the UI shows its own translation).
fn probe_failure_message(code: &str) -> &'static str {
    match code {
        "key_missing" => "The private key is not on this machine",
        "key_unreadable" => "The private key cannot be used (invalid format)",
        "passphrase_needed" => {
            "The private key needs a passphrase, but none is saved on this machine"
        }
        "passphrase_rejected" => "The saved passphrase does not unlock the private key",
        "askpass_unavailable" => "Could not unlock the private key (Devdy helper unavailable)",
        "agent_unavailable" => "Could not start ssh-agent to load the private key",
        "agent_no_key" => {
            "Authentication failed: this machine's ssh-agent has no key the server accepts"
        }
        "auth_failed" => "Authentication failed (server rejected the user or key)",
        "host_key_changed" => "Host key changed — check ~/.ssh/known_hosts",
        "dns" => "Host name cannot be resolved",
        "refused" => "Connection refused (wrong port or SSH not running)",
        "unreachable" | "timeout" => "Host unreachable or timed out",
        "ssh_unavailable" => "Could not run ssh",
        _ => "Connection failed",
    }
}

// ---- Per-project assignment (GĐ2) ------------------------------------------
//
// Maps a managed server to a project under a deployment role. Mirrors the
// `project_mcp_servers` precedent. SEC-101: never carries the passphrase VALUE —
// only the derived `has_passphrase` flag, exactly like `VpsServer`.

/// A server mapped to a project, carrying the full server summary plus the
/// deployment `role`. Never includes the passphrase (SEC-101) — only
/// `has_passphrase`.
#[derive(Debug, Serialize, Clone)]
pub struct ProjectServer {
    pub id: String,
    pub label: String,
    pub host: String,
    pub port: i64,
    pub username: String,
    pub auth_method: String,
    pub private_key_path: Option<String>,
    pub tags: Option<String>,
    pub status: Option<String>,
    pub last_checked_at: Option<String>,
    pub has_passphrase: bool,
    #[serde(flatten)]
    pub key: KeySummary,
    pub created_at: String,
    pub role: String,
}

fn row_to_project_server(row: &sqlx::sqlite::SqliteRow) -> ProjectServer {
    let id: String = row.get("id");
    let has_passphrase = secrets::has_server_secret(&id);
    ProjectServer {
        label: row.get("label"),
        host: row.get("host"),
        port: row.get("port"),
        username: row.get("username"),
        auth_method: row.get("auth_method"),
        private_key_path: row.get("private_key_path"),
        tags: row.get("tags"),
        status: row.get("status"),
        last_checked_at: row.get("last_checked_at"),
        has_passphrase,
        key: key_summary(&id, row),
        created_at: row.get("created_at"),
        role: row.get("role"),
        id,
    }
}

/// FR-101 / AC-101,102: list every server mapped to `project_id`. JOIN
/// `project_servers` × `servers`, ordered by role then label. A server mapped
/// under two roles yields two rows. Empty project → `[]` (no error).
#[tauri::command]
pub async fn list_project_servers(
    db: State<'_, Db>,
    project_id: String,
) -> Result<Vec<ProjectServer>, String> {
    let rows = sqlx::query(&format!(
        "SELECT {}, ps.role AS role FROM project_servers ps \
         JOIN servers ON servers.id = ps.server_id \
         WHERE ps.project_id = ? ORDER BY ps.role, servers.label",
        PROJECT_SERVER_SELECT_COLS
    ))
    .bind(&project_id)
    .fetch_all(db.inner())
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(row_to_project_server).collect())
}

/// FR-102 / AC-103,104,105: map a server to a project under a role.
/// BR-101: role is trimmed; empty → `'production'`. BR-102: idempotent via
/// `INSERT OR IGNORE` on the (project, server, role) PK. BR-103: FK guarantees
/// both ids exist — a violation returns `Err`, never panics.
#[tauri::command]
pub async fn map_server_to_project(
    db: State<'_, Db>,
    project_id: String,
    server_id: String,
    role: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    let role = role.trim();
    let role = if role.is_empty() { "production" } else { role };
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR IGNORE INTO project_servers (project_id, server_id, role, created_at) \
         VALUES (?, ?, ?, ?)",
    )
    .bind(&project_id)
    .bind(&server_id)
    .bind(role)
    .bind(&now)
    .execute(db.inner())
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// The project page's simple on/off: on maps the server under the default role,
/// off drops every role mapping it has for the project.
pub async fn set_project_server_enabled(
    db: &Db,
    project_id: &str,
    server_id: &str,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        sqlx::query(
            "INSERT OR IGNORE INTO project_servers (project_id, server_id, role, created_at) \
             VALUES (?, ?, 'production', ?)",
        )
        .bind(project_id)
        .bind(server_id)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    } else {
        sqlx::query("DELETE FROM project_servers WHERE project_id = ? AND server_id = ?")
            .bind(project_id)
            .bind(server_id)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// FR-103 / AC-106 / BR-104: remove exactly the (project, server, role) triple.
/// Other mappings of the same server/project are untouched.
#[tauri::command]
pub async fn unmap_server(
    db: State<'_, Db>,
    project_id: String,
    server_id: String,
    role: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    sqlx::query("DELETE FROM project_servers WHERE project_id = ? AND server_id = ? AND role = ?")
        .bind(&project_id)
        .bind(&server_id)
        .bind(&role)
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_key_filename_keeps_safe_names() {
        assert_eq!(sanitize_key_filename("id_ed25519"), "id_ed25519");
        assert_eq!(sanitize_key_filename("prod key.pem"), "prod_key.pem");
        assert_eq!(sanitize_key_filename("../id_rsa"), "_id_rsa");
        assert_eq!(sanitize_key_filename("..."), "id_key");
    }

    #[test]
    fn validate_key_auth_accepts_selected_source_file() {
        let fields = validate_payload(
            "Prod",
            "example.com",
            "root",
            Some(22),
            "key",
            &None,
            &Some("/tmp/id_ed25519".to_string()),
            false,
        )
        .unwrap();
        assert_eq!(fields.port, 22);
        assert_eq!(fields.auth_method, "key");
        assert_eq!(fields.private_key_path, None);
    }

    #[test]
    fn probe_failure_classifies_ssh_stderr() {
        assert_eq!(
            probe_failure("root@1.2.3.4: Permission denied (publickey)."),
            "auth_failed"
        );
        assert_eq!(
            probe_failure("Load key \"/k\": incorrect passphrase supplied to decrypt private key\r\nroot@h: Permission denied (publickey)."),
            "auth_failed"
        );
        assert_eq!(
            probe_failure("Load key \"/k\": invalid format\r\nroot@h: Permission denied"),
            "key_unreadable"
        );
        assert_eq!(
            probe_failure("WARNING: UNPROTECTED PRIVATE KEY FILE!"),
            "key_unreadable"
        );
        assert_eq!(
            probe_failure("ssh: Could not resolve hostname nope: nodename nor servname"),
            "dns"
        );
        assert_eq!(
            probe_failure("ssh: connect to host h port 2222: Connection refused"),
            "refused"
        );
        assert_eq!(
            probe_failure("ssh: connect to host h port 22: Operation timed out"),
            "unreachable"
        );
        assert_eq!(
            probe_failure("@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@"),
            "host_key_changed"
        );
        assert_eq!(probe_failure("something else"), "failed");
        assert_eq!(probe_failure_message("nope"), "Connection failed");
    }

    #[test]
    fn validate_key_auth_rejects_missing_key_file() {
        let err = validate_payload(
            "Prod",
            "example.com",
            "root",
            Some(22),
            "key",
            &None,
            &None,
            false,
        )
        .unwrap_err();
        assert!(err.contains("private key file"));
    }

    #[test]
    fn validate_key_auth_accepts_a_key_already_in_the_keychain() {
        let fields = validate_payload(
            "Prod",
            "example.com",
            "root",
            None,
            "key",
            &None,
            &None,
            true,
        )
        .unwrap();
        assert_eq!(fields.private_key_path, None);
        // A user key file is still accepted as such.
        let fields = validate_payload(
            "Prod",
            "h",
            "root",
            None,
            "key",
            &Some(" /Users/u/.ssh/id ".into()),
            &None,
            false,
        )
        .unwrap();
        assert_eq!(fields.private_key_path.as_deref(), Some("/Users/u/.ssh/id"));
    }

    #[test]
    fn strip_managed_prefix_only_strips_a_uuid() {
        assert_eq!(
            strip_managed_prefix("0b7e4c1a-3c2d-4f51-9a0e-6f1d2c3b4a59-id_ed25519"),
            "id_ed25519"
        );
        assert_eq!(strip_managed_prefix("id_ed25519"), "id_ed25519");
        assert_eq!(
            strip_managed_prefix("not-a-uuid-but-long-enough-to-look-like-one-id"),
            "not-a-uuid-but-long-enough-to-look-like-one-id"
        );
    }

    #[test]
    fn read_key_source_rejects_a_non_key_file() {
        let dir = crate::ssh_keys::tests::temp_dir("src");
        let f = dir.join("notes.txt");
        std::fs::write(&f, "hello").unwrap();
        let err = read_key_source(f.to_str().unwrap()).err().unwrap();
        assert!(err.contains("not an SSH private key"));
        assert!(!err.contains("hello"), "never echoes the content");
        let (_, _) = crate::ssh_keys::tests::keygen(&dir, "k", "ed25519", None, "", &[]);
        let src = read_key_source(dir.join("k").to_str().unwrap()).unwrap();
        assert_eq!(src.file_name, "k");
        assert!(src.info.public_key.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exported_key_is_owner_only() {
        let dir = crate::ssh_keys::tests::temp_dir("export");
        let dest = dir.join("id_export");
        std::fs::write(&dest, "old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write_exported_key(&dest, b"key-bytes").unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"key-bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Startup migration: managed key files → Keychain ----

    use std::cell::RefCell;
    use std::collections::HashMap;

    /// An in-memory key store; `readable = false` stands for an unreadable Keychain item.
    #[derive(Default)]
    struct FakeStore {
        unreadable: bool,
        /// Store writes "succeed" but read back something else.
        corrupt: bool,
        keys: RefCell<HashMap<String, (String, Vec<u8>)>>,
    }

    impl ServerKeyStore for FakeStore {
        fn readable(&self) -> bool {
            !self.unreadable
        }
        fn set(&self, id: &str, name: &str, data: &[u8]) -> Result<(), String> {
            let data = if self.corrupt {
                b"x".to_vec()
            } else {
                data.to_vec()
            };
            self.keys
                .borrow_mut()
                .insert(id.into(), (name.into(), data));
            Ok(())
        }
        fn get(&self, id: &str) -> Option<Zeroizing<Vec<u8>>> {
            self.keys
                .borrow()
                .get(id)
                .map(|(_, d)| Zeroizing::new(d.clone()))
        }
    }

    async fn migrated_db() -> Db {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    async fn insert_server(db: &Db, id: &str, path: &str) {
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, created_at, key_storage) \
             VALUES (?, ?, 'h', 22, 'u', 'key', ?, 'c', 'file')",
        )
        .bind(id)
        .bind(id)
        .bind(path)
        .execute(db)
        .await
        .unwrap();
    }

    async fn row(db: &Db, id: &str) -> (Option<String>, Option<String>, Option<String>) {
        let r = sqlx::query(
            "SELECT key_storage, private_key_path, public_key FROM servers WHERE id = ?",
        )
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap();
        (
            r.get("key_storage"),
            r.get("private_key_path"),
            r.get("public_key"),
        )
    }

    /// app_data with a managed key for `s1` (+ a leftover file) and a user key file for `s2`.
    async fn setup() -> (PathBuf, Db, PathBuf, PathBuf, Vec<u8>, String) {
        let app_data = crate::ssh_keys::tests::temp_dir("migrate");
        let keys = app_data.join(SERVER_KEYS_DIR).join("s1");
        std::fs::create_dir_all(&keys).unwrap();
        let (private, public) =
            crate::ssh_keys::tests::keygen(&keys, "gen", "ed25519", None, "pw-pw", &[]);
        std::fs::remove_file(keys.join("gen")).unwrap();
        std::fs::remove_file(keys.join("gen.pub")).unwrap();
        let managed = keys.join("0b7e4c1a-3c2d-4f51-9a0e-6f1d2c3b4a59-id_ed25519");
        std::fs::write(&managed, &private).unwrap();
        std::fs::write(keys.join("old-leftover"), "stale key").unwrap();
        let user_dir = app_data.join("home-ssh");
        std::fs::create_dir_all(&user_dir).unwrap();
        let user_key = user_dir.join("id_user");
        std::fs::write(&user_key, "user key").unwrap();
        let db = migrated_db().await;
        insert_server(&db, "s1", managed.to_str().unwrap()).await;
        insert_server(&db, "s2", user_key.to_str().unwrap()).await;
        (app_data, db, managed, user_key, private, public)
    }

    #[tokio::test]
    async fn migration_moves_managed_keys_into_the_store_and_wipes_the_files() {
        let (app_data, db, managed, user_key, private, public) = setup().await;
        let store = FakeStore::default();
        let r = migrate_managed_keys_in(&app_data, &db, &store).await;
        assert_eq!(
            r,
            KeyMigration {
                moved: 1,
                failed: 0,
                skipped_unreadable: false
            }
        );
        // The key is in the store under its original name, the row points at it.
        let (name, data) = store.keys.borrow().get("s1").cloned().unwrap();
        assert_eq!((name.as_str(), data), ("id_ed25519", private.clone()));
        let (storage, path, public_key) = row(&db, "s1").await;
        assert_eq!(storage.as_deref(), Some("keychain"));
        assert_eq!(path, None);
        assert_eq!(public_key, crate::ssh_keys::normalize_public_key(&public));
        // The managed file, the leftover and the empty dirs are gone; the user's key file stays.
        assert!(!managed.exists());
        assert!(!app_data.join(SERVER_KEYS_DIR).exists());
        assert!(user_key.exists());
        assert_eq!(row(&db, "s2").await.0.as_deref(), Some("file"));
        assert!(!store.keys.borrow().contains_key("s2"));

        // Idempotent: a second pass finds nothing to do and changes nothing.
        let again = migrate_managed_keys_in(&app_data, &db, &store).await;
        assert_eq!(again, KeyMigration::default());
        assert_eq!(row(&db, "s1").await.0.as_deref(), Some("keychain"));
        let _ = std::fs::remove_dir_all(&app_data);
    }

    /// A key file a device-sync undo may still put back (named by a history row) is moved into
    /// the store but not wiped; a later start, once the history is pruned, removes it.
    #[tokio::test]
    async fn migration_keeps_key_files_the_sync_history_still_references() {
        let (app_data, db, managed, _, _, _) = setup().await;
        let leftover = app_data
            .join(SERVER_KEYS_DIR)
            .join("s1")
            .join("old-leftover");
        let previous =
            serde_json::json!({ "label": "prod", "private_key_path": leftover.to_str().unwrap() })
                .to_string();
        let current =
            serde_json::json!({ "label": "prod", "private_key_path": managed.to_str().unwrap() })
                .to_string();
        for sql in [
            "INSERT INTO device_sync_history (id, source_device_id, at, at_ms) VALUES ('h1', 'dev-a', 'now', 0)".to_string(),
        ] {
            sqlx::query(&sql).execute(&db).await.unwrap();
        }
        for (i, prev) in [previous, current].iter().enumerate() {
            sqlx::query(
                "INSERT INTO device_sync_history_items (id, history_id, seq, kind, key, action, version, previous) \
                 VALUES (?, 'h1', ?, 'vpsServers', 'prod', 'update', 'v', ?)",
            )
            .bind(format!("i{i}"))
            .bind(i as i64)
            .bind(prev)
            .execute(&db)
            .await
            .unwrap();
        }
        let store = FakeStore::default();
        let r = migrate_managed_keys_in(&app_data, &db, &store).await;
        assert_eq!(r.moved, 1);
        assert_eq!(row(&db, "s1").await.0.as_deref(), Some("keychain"));
        assert!(managed.exists(), "an undo may still need the migrated file");
        assert!(leftover.exists(), "an undo may still need the leftover");
        // History pruned: the next start wipes them.
        sqlx::query("DELETE FROM device_sync_history_items")
            .execute(&db)
            .await
            .unwrap();
        migrate_managed_keys_in(&app_data, &db, &store).await;
        assert!(!managed.exists() && !leftover.exists());
        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[tokio::test]
    async fn migration_waits_while_the_keychain_item_is_unreadable() {
        let (app_data, db, managed, _, _, _) = setup().await;
        let store = FakeStore {
            unreadable: true,
            ..Default::default()
        };
        let r = migrate_managed_keys_in(&app_data, &db, &store).await;
        assert!(r.skipped_unreadable);
        assert!(
            managed.exists(),
            "the file stays until the key is safely stored"
        );
        assert!(app_data
            .join(SERVER_KEYS_DIR)
            .join("s1")
            .join("old-leftover")
            .exists());
        assert!(store.keys.borrow().is_empty());
        assert_eq!(row(&db, "s1").await.0.as_deref(), Some("file"));
        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[tokio::test]
    async fn migration_keeps_the_file_when_the_read_back_differs() {
        let (app_data, db, managed, _, _, _) = setup().await;
        let store = FakeStore {
            corrupt: true,
            ..Default::default()
        };
        let r = migrate_managed_keys_in(&app_data, &db, &store).await;
        assert_eq!((r.moved, r.failed), (0, 1));
        assert!(managed.exists());
        let (storage, path, _) = row(&db, "s1").await;
        assert_eq!(storage.as_deref(), Some("file"));
        assert_eq!(path.as_deref(), managed.to_str());
        let _ = std::fs::remove_dir_all(&app_data);
    }
}
