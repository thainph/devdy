//! Central MCP server management.
//!
//! Servers are defined once (like skills/rules), toggled per project, then
//! injected into a run at launch: Claude gets `options.mcpServers`, Codex gets
//! `-c mcp_servers.*` config overrides (stdio + streamable HTTP). Secret env/header VALUEs
//! live in the macOS Keychain — SQLite only holds the KEY names.

use crate::db::Db;
use crate::secrets;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;
use tauri::State;
use uuid::Uuid;

// ---- Wire types ------------------------------------------------------------

/// A single secret key/value row (env var or header) as sent from the UI.
/// `value` is `None` on update when the user leaves an existing key untouched
/// (→ keep the stored VALUE); `Some("")` / `Some(v)` overwrites it.
#[derive(Clone, Serialize, Deserialize)]
pub struct SecretEntry {
    pub key: String,
    #[serde(default)]
    pub value: Option<String>,
}

/// Never prints the VALUE (payloads holding it derive `Debug`).
impl std::fmt::Debug for SecretEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretEntry")
            .field("key", &self.key)
            .field("value", &self.value.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Server summary for list views (no secret VALUEs, no key names).
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env_keys: Vec<String>,
    pub header_keys: Vec<String>,
    pub enabled: bool,
    pub created_at: String,
    /// Start mode, the lazy-start override (stdio only, see `mcp_lazy`): `Some(None)` =
    /// automatic, `Some(Some(on))` = forced. `None` only for an incoming entry without the field
    /// (a device / backup that predates it): an import keeps this machine's. A row always has it.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub lazy: Option<Option<bool>>,
    /// What "automatic" means for this server's command (for the UI).
    #[serde(default)]
    pub lazy_auto: bool,
}

/// Server + per-project enabled flag (for the project detail assignment UI).
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ProjectMcpServer {
    #[serde(flatten)]
    pub server: McpServer,
    pub enabled_for_project: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateMcpServerPayload {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub env: Vec<SecretEntry>,
    #[serde(default)]
    pub headers: Vec<SecretEntry>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateMcpServerPayload {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub env: Vec<SecretEntry>,
    #[serde(default)]
    pub headers: Vec<SecretEntry>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// Result of a connection test.
#[derive(Debug, Serialize)]
pub struct TestConnectionResult {
    pub ok: bool,
    pub message: String,
}

/// Portable export/import shape — INCLUDES secret VALUEs (user action to a
/// file of their choice; the UI warns the file contains secrets).
#[derive(Debug, Serialize, Deserialize)]
pub struct McpServerExport {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

// ---- Validation ------------------------------------------------------------

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("MCP server name cannot be empty".to_string());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(
            "MCP server name must only contain letters, numbers, hyphens, and underscores"
                .to_string(),
        );
    }
    Ok(())
}

/// Validate transport + required fields + secret KEY rows (non-empty, unique).
/// Returns the cleaned (trimmed key) secret rows split into env + headers.
fn validate_shape(
    transport: &str,
    command: &Option<String>,
    url: &Option<String>,
    env: &[SecretEntry],
    headers: &[SecretEntry],
) -> Result<(), String> {
    match transport {
        "stdio" => {
            if command
                .as_ref()
                .map(|c| c.trim().is_empty())
                .unwrap_or(true)
            {
                return Err("stdio transport requires a command".to_string());
            }
        }
        "http" | "sse" => {
            if url.as_ref().map(|u| u.trim().is_empty()).unwrap_or(true) {
                return Err(format!("{} transport requires a url", transport));
            }
        }
        other => {
            return Err(format!(
                "transport must be one of stdio, http, sse (got '{}')",
                other
            ));
        }
    }
    validate_secret_keys(env, "env")?;
    validate_secret_keys(headers, "header")?;
    Ok(())
}

fn validate_secret_keys(entries: &[SecretEntry], label: &str) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    for e in entries {
        let key = e.key.trim();
        if key.is_empty() {
            return Err(format!("{} key cannot be empty", label));
        }
        if !seen.insert(key.to_string()) {
            return Err(format!("duplicate {} key '{}'", label, key));
        }
    }
    Ok(())
}

// ---- Row mapping -----------------------------------------------------------

fn parse_json_array(raw: Option<String>) -> Vec<String> {
    raw.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
}

fn row_to_server(row: &sqlx::sqlite::SqliteRow) -> McpServer {
    use sqlx::Row;
    McpServer {
        id: row.get("id"),
        name: row.get("name"),
        description: row
            .get::<Option<String>, _>("description")
            .unwrap_or_default(),
        transport: row.get("transport"),
        command: row.get("command"),
        args: parse_json_array(row.get("args")),
        url: row.get("url"),
        env_keys: parse_json_array(row.get("env_keys")),
        header_keys: parse_json_array(row.get("header_keys")),
        enabled: row.get::<i64, _>("enabled") != 0,
        created_at: row.get("created_at"),
        lazy: Some(row.get::<Option<i64>, _>("lazy").map(|v| v != 0)),
        lazy_auto: false,
    }
    .with_lazy_auto()
}

/// A field that is present (`null` included): `Some(..)`; with `#[serde(default)]`, absent = `None`.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<bool>>, D::Error> {
    <Option<bool> as Deserialize>::deserialize(d).map(Some)
}

const SELECT_COLS: &str =
    "id, name, description, transport, command, args, url, env_keys, header_keys, enabled, created_at, lazy";

impl McpServer {
    fn with_lazy_auto(mut self) -> Self {
        self.lazy_auto = self.transport == "stdio"
            && crate::commands::mcp_lazy::auto_for_command(self.command.as_deref().unwrap_or(""));
        self
    }
}

// ---- Secret helpers --------------------------------------------------------

/// Collect the KEY names (trimmed) from a set of secret rows.
fn keys_of(entries: &[SecretEntry]) -> Vec<String> {
    entries.iter().map(|e| e.key.trim().to_string()).collect()
}

/// Build a KEY→VALUE map from create-time rows (missing VALUE → empty string).
fn map_from_entries(entries: &[SecretEntry]) -> HashMap<String, String> {
    entries
        .iter()
        .map(|e| {
            (
                e.key.trim().to_string(),
                e.value.clone().unwrap_or_default(),
            )
        })
        .collect()
}

/// Merge update rows against the previously stored map: for each key keep the
/// new VALUE when supplied, else fall back to the stored VALUE (or empty).
/// Keys no longer present are dropped. Returns the merged map to persist.
fn merge_secrets(
    entries: &[SecretEntry],
    prev: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for e in entries {
        let key = e.key.trim().to_string();
        let value = match &e.value {
            Some(v) => v.clone(),
            None => prev.get(&key).cloned().unwrap_or_default(),
        };
        out.insert(key, value);
    }
    out
}

/// Where a server's secret VALUEs are kept: the Keychain ([`KeychainSecrets`])
/// in the app; tests use an in-memory map so they never touch the Keychain.
pub trait McpSecretStore: Send + Sync {
    /// Fail-closed: an empty payload when missing or unreadable.
    fn get(&self, server_id: &str) -> secrets::McpSecrets;
    fn set(
        &self,
        server_id: &str,
        env: &HashMap<String, String>,
        headers: &HashMap<String, String>,
    ) -> Result<(), String>;
    fn delete(&self, server_id: &str);
}

/// The consolidated Keychain item (`secrets.rs`).
pub struct KeychainSecrets;

impl McpSecretStore for KeychainSecrets {
    fn get(&self, server_id: &str) -> secrets::McpSecrets {
        secrets::get_mcp_secrets(server_id)
    }

    fn set(
        &self,
        server_id: &str,
        env: &HashMap<String, String>,
        headers: &HashMap<String, String>,
    ) -> Result<(), String> {
        secrets::set_mcp_secrets(server_id, env, headers)
            .map_err(|e| format!("Failed to store secrets: {}", e))
    }

    fn delete(&self, server_id: &str) {
        let _ = secrets::delete_mcp_secrets(server_id);
    }
}

// ---- CRUD commands ---------------------------------------------------------

#[tauri::command]
pub async fn list_mcp_servers(db: State<'_, Db>) -> Result<Vec<McpServer>, String> {
    list_mcp_servers_inner(db.inner()).await
}

pub async fn list_mcp_servers_inner(db: &Db) -> Result<Vec<McpServer>, String> {
    let rows = sqlx::query(&format!(
        "SELECT {} FROM mcp_servers ORDER BY name",
        SELECT_COLS
    ))
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows.iter().map(row_to_server).collect())
}

#[tauri::command]
pub async fn get_mcp_server(db: State<'_, Db>, id: String) -> Result<McpServer, String> {
    get_mcp_server_inner(db.inner(), &id).await
}

pub async fn get_mcp_server_inner(db: &Db, id: &str) -> Result<McpServer, String> {
    let row = sqlx::query(&format!(
        "SELECT {} FROM mcp_servers WHERE id = ?",
        SELECT_COLS
    ))
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(|e| format!("MCP server not found: {}", e))?;
    // Deliberately returns only env_keys/header_keys — never secret VALUEs.
    Ok(row_to_server(&row))
}

#[tauri::command]
pub async fn create_mcp_server(
    db: State<'_, Db>,
    payload: CreateMcpServerPayload,
) -> Result<McpServer, String> {
    let _sync = crate::sync_freeze::shared().await?;
    create_mcp_server_inner(db.inner(), payload, &KeychainSecrets).await
}

pub async fn create_mcp_server_inner(
    db: &Db,
    payload: CreateMcpServerPayload,
    store: &dyn McpSecretStore,
) -> Result<McpServer, String> {
    validate_name(&payload.name)?;
    validate_shape(
        &payload.transport,
        &payload.command,
        &payload.url,
        &payload.env,
        &payload.headers,
    )?;

    let existing = sqlx::query("SELECT id FROM mcp_servers WHERE name = ?")
        .bind(&payload.name)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    if existing.is_some() {
        return Err(format!("MCP server '{}' already exists", payload.name));
    }

    let id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let env_keys = keys_of(&payload.env);
    let header_keys = keys_of(&payload.headers);
    let (command, url) = normalized_fields(&payload.transport, payload.command, payload.url);

    insert_server_row(
        db,
        &id,
        &payload.name,
        &payload.description,
        &payload.transport,
        &command,
        &payload.args,
        &url,
        &env_keys,
        &header_keys,
        payload.enabled,
        &now,
    )
    .await?;

    // Persist secret VALUEs to the Keychain.
    store.set(
        &id,
        &map_from_entries(&payload.env),
        &map_from_entries(&payload.headers),
    )?;

    get_mcp_server_inner(db, &id).await
}

#[tauri::command]
pub async fn update_mcp_server(
    db: State<'_, Db>,
    payload: UpdateMcpServerPayload,
) -> Result<McpServer, String> {
    // Warm sidecars run on the MCP config of their start (see runs::warm).
    crate::runs::warm::release_all();
    let _sync = crate::sync_freeze::shared().await?;
    update_mcp_server_inner(db.inner(), payload, &KeychainSecrets).await
}

pub async fn update_mcp_server_inner(
    db: &Db,
    payload: UpdateMcpServerPayload,
    store: &dyn McpSecretStore,
) -> Result<McpServer, String> {
    validate_name(&payload.name)?;
    validate_shape(
        &payload.transport,
        &payload.command,
        &payload.url,
        &payload.env,
        &payload.headers,
    )?;

    // Ensure the server exists.
    let _ = sqlx::query("SELECT id FROM mcp_servers WHERE id = ?")
        .bind(&payload.id)
        .fetch_one(db)
        .await
        .map_err(|e| format!("MCP server not found: {}", e))?;

    // Name-uniqueness against OTHER rows.
    let clash = sqlx::query("SELECT id FROM mcp_servers WHERE name = ? AND id <> ?")
        .bind(&payload.name)
        .bind(&payload.id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    if clash.is_some() {
        return Err(format!("MCP server '{}' already exists", payload.name));
    }

    let env_keys = keys_of(&payload.env);
    let header_keys = keys_of(&payload.headers);
    let (command, url) = normalized_fields(&payload.transport, payload.command, payload.url);
    let args_json = serde_json::to_string(&payload.args).unwrap_or_else(|_| "[]".to_string());
    let env_keys_json = serde_json::to_string(&env_keys).unwrap_or_else(|_| "[]".to_string());
    let header_keys_json = serde_json::to_string(&header_keys).unwrap_or_else(|_| "[]".to_string());

    sqlx::query(
        "UPDATE mcp_servers SET name = ?, description = ?, transport = ?, command = ?, args = ?, \
         url = ?, env_keys = ?, header_keys = ?, enabled = ? WHERE id = ?",
    )
    .bind(&payload.name)
    .bind(&payload.description)
    .bind(&payload.transport)
    .bind(&command)
    .bind(&args_json)
    .bind(&url)
    .bind(&env_keys_json)
    .bind(&header_keys_json)
    .bind(payload.enabled as i64)
    .bind(&payload.id)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    // Merge secrets: keep stored VALUE for keys with no new value supplied.
    let prev = store.get(&payload.id);
    let env_map = merge_secrets(&payload.env, &prev.env);
    let header_map = merge_secrets(&payload.headers, &prev.headers);
    store.set(&payload.id, &env_map, &header_map)?;
    crate::commands::mcp_lazy::clear_cache(&payload.id);

    get_mcp_server_inner(db, &payload.id).await
}

/// Switch one server on/off app-wide, nothing else touched. Idempotent.
pub async fn set_mcp_server_enabled_inner(db: &Db, id: &str, enabled: bool) -> Result<(), String> {
    // Warm sidecars run on the MCP config of their start (see runs::warm).
    crate::runs::warm::release_all();
    let done = sqlx::query("UPDATE mcp_servers SET enabled = ? WHERE id = ?")
        .bind(enabled as i64)
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    if done.rows_affected() == 0 {
        return Err("MCP server not found".to_string());
    }
    Ok(())
}

/// Set a server's lazy-start override (`None` = automatic). Its cache is
/// dropped so the next run records afresh.
#[tauri::command]
pub async fn set_mcp_server_lazy(
    db: State<'_, Db>,
    id: String,
    lazy: Option<bool>,
) -> Result<McpServer, String> {
    let _sync = crate::sync_freeze::shared().await?;
    set_mcp_server_lazy_inner(db.inner(), &id, lazy).await
}

pub async fn set_mcp_server_lazy_inner(
    db: &Db,
    id: &str,
    lazy: Option<bool>,
) -> Result<McpServer, String> {
    // Warm sidecars run on the MCP config of their start (see runs::warm).
    crate::runs::warm::release_all();
    let done = sqlx::query("UPDATE mcp_servers SET lazy = ? WHERE id = ?")
        .bind(lazy.map(i64::from))
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    if done.rows_affected() == 0 {
        return Err("MCP server not found".to_string());
    }
    crate::commands::mcp_lazy::clear_cache(id);
    get_mcp_server_inner(db, id).await
}

#[tauri::command]
pub async fn delete_mcp_server(db: State<'_, Db>, id: String) -> Result<(), String> {
    // Warm sidecars run on the MCP config of their start (see runs::warm).
    crate::runs::warm::release_all();
    let _sync = crate::sync_freeze::shared().await?;
    delete_mcp_server_inner(db.inner(), &id).await
}

pub async fn delete_mcp_server_inner(db: &Db, id: &str) -> Result<(), String> {
    delete_mcp_server_with(db, id, &KeychainSecrets).await
}

pub async fn delete_mcp_server_with(
    db: &Db,
    id: &str,
    store: &dyn McpSecretStore,
) -> Result<(), String> {
    // Rows in project_mcp_servers are removed by the FK ON DELETE CASCADE.
    sqlx::query("DELETE FROM mcp_servers WHERE id = ?")
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    // Remove the Keychain item too.
    store.delete(id);
    crate::commands::mcp_lazy::clear_cache(id);
    Ok(())
}

/// Trim + null-out fields irrelevant to the chosen transport, so the DB stays clean.
fn normalized_fields(
    transport: &str,
    command: Option<String>,
    url: Option<String>,
) -> (Option<String>, Option<String>) {
    let trim = |o: Option<String>| o.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    match transport {
        "stdio" => (trim(command), None),
        _ => (None, trim(url)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_server_row(
    db: &Db,
    id: &str,
    name: &str,
    description: &str,
    transport: &str,
    command: &Option<String>,
    args: &[String],
    url: &Option<String>,
    env_keys: &[String],
    header_keys: &[String],
    enabled: bool,
    created_at: &str,
) -> Result<(), String> {
    let args_json = serde_json::to_string(args).unwrap_or_else(|_| "[]".to_string());
    let env_keys_json = serde_json::to_string(env_keys).unwrap_or_else(|_| "[]".to_string());
    let header_keys_json = serde_json::to_string(header_keys).unwrap_or_else(|_| "[]".to_string());
    sqlx::query(
        "INSERT INTO mcp_servers (id, name, description, transport, command, args, url, \
         env_keys, header_keys, enabled, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(name)
    .bind(description)
    .bind(transport)
    .bind(command)
    .bind(&args_json)
    .bind(url)
    .bind(&env_keys_json)
    .bind(&header_keys_json)
    .bind(enabled as i64)
    .bind(created_at)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

// ---- Per-project assignment ------------------------------------------------

#[tauri::command]
pub async fn list_project_mcp_servers(
    db: State<'_, Db>,
    project_id: String,
) -> Result<Vec<ProjectMcpServer>, String> {
    use sqlx::Row;
    let rows = sqlx::query(&format!(
        "SELECT {}, (SELECT 1 FROM project_mcp_servers pms WHERE pms.server_id = mcp_servers.id \
         AND pms.project_id = ?) AS enabled_for_project FROM mcp_servers ORDER BY name",
        SELECT_COLS
    ))
    .bind(&project_id)
    .fetch_all(db.inner())
    .await
    .map_err(|e| e.to_string())?;

    Ok(rows
        .iter()
        .map(|row| ProjectMcpServer {
            server: row_to_server(row),
            enabled_for_project: row
                .get::<Option<i64>, _>("enabled_for_project")
                .unwrap_or(0)
                != 0,
        })
        .collect())
}

#[tauri::command]
pub async fn set_project_mcp_servers(
    db: State<'_, Db>,
    project_id: String,
    server_ids: Vec<String>,
) -> Result<(), String> {
    // Warm sidecars run on the MCP config of their start (see runs::warm).
    crate::runs::warm::release_all();
    let _sync = crate::sync_freeze::shared().await?;
    let mut tx = db.inner().begin().await.map_err(|e| e.to_string())?;
    sqlx::query("DELETE FROM project_mcp_servers WHERE project_id = ?")
        .bind(&project_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    let now = chrono::Utc::now().to_rfc3339();
    for sid in &server_ids {
        sqlx::query(
            "INSERT INTO project_mcp_servers (project_id, server_id, enabled_at) VALUES (?, ?, ?)",
        )
        .bind(&project_id)
        .bind(sid)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

/// Assign (`enabled`) or unassign one server for a project, leaving the
/// project's other assignments alone. Idempotent.
pub async fn set_project_mcp_server_enabled(
    db: &Db,
    project_id: &str,
    server_id: &str,
    enabled: bool,
) -> Result<(), String> {
    if enabled {
        sqlx::query(
            "INSERT OR IGNORE INTO project_mcp_servers (project_id, server_id, enabled_at) \
             VALUES (?, ?, ?)",
        )
        .bind(project_id)
        .bind(server_id)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    } else {
        sqlx::query("DELETE FROM project_mcp_servers WHERE project_id = ? AND server_id = ?")
            .bind(project_id)
            .bind(server_id)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ---- Import / export -------------------------------------------------------

#[tauri::command]
pub async fn export_mcp_server(db: State<'_, Db>, id: String, path: String) -> Result<(), String> {
    let server = get_mcp_server_inner(db.inner(), &id).await?;
    // Export INCLUDES secret VALUEs (user-initiated to a chosen file).
    let secret = secrets::get_mcp_secrets(&id);
    let export = McpServerExport {
        name: server.name,
        description: server.description,
        transport: server.transport,
        command: server.command,
        args: server.args,
        url: server.url,
        env: secret.env,
        headers: secret.headers,
        enabled: server.enabled,
    };
    let json = serde_json::to_string_pretty(&export).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn import_mcp_server(db: State<'_, Db>, path: String) -> Result<McpServer, String> {
    // Warm sidecars run on the MCP config of their start (see runs::warm).
    crate::runs::warm::release_all();
    let _sync = crate::sync_freeze::shared().await?;
    let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let export: McpServerExport =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid MCP export file: {}", e))?;

    validate_name(&export.name)?;
    // Re-validate shape via SecretEntry projection.
    let env_entries: Vec<SecretEntry> = export
        .env
        .iter()
        .map(|(k, v)| SecretEntry {
            key: k.clone(),
            value: Some(v.clone()),
        })
        .collect();
    let header_entries: Vec<SecretEntry> = export
        .headers
        .iter()
        .map(|(k, v)| SecretEntry {
            key: k.clone(),
            value: Some(v.clone()),
        })
        .collect();
    validate_shape(
        &export.transport,
        &export.command,
        &export.url,
        &env_entries,
        &header_entries,
    )?;

    // Unique name: append a suffix if taken, so import never clobbers.
    let name = unique_name(db.inner(), &export.name).await?;

    let id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let env_keys: Vec<String> = export.env.keys().cloned().collect();
    let header_keys: Vec<String> = export.headers.keys().cloned().collect();
    let (command, url) = normalized_fields(&export.transport, export.command, export.url);

    insert_server_row(
        db.inner(),
        &id,
        &name,
        &export.description,
        &export.transport,
        &command,
        &export.args,
        &url,
        &env_keys,
        &header_keys,
        export.enabled,
        &now,
    )
    .await?;

    secrets::set_mcp_secrets(&id, &export.env, &export.headers)
        .map_err(|e| format!("Failed to store secrets: {}", e))?;

    get_mcp_server_inner(db.inner(), &id).await
}

/// Create or overwrite (by name) an MCP server from a settings backup. `secrets` replaces the
/// stored VALUEs when present; without it a new server gets its KEY names only and an existing
/// one keeps its current VALUEs.
pub(crate) async fn import_backup_mcp(
    db: &Db,
    id_hint: &str,
    server: &McpServer,
    secret: Option<&secrets::McpSecrets>,
) -> Result<crate::commands::settings_backup::Upsert, String> {
    use crate::commands::settings_backup::Upsert;
    use sqlx::Row;
    validate_name(&server.name)?;
    if !matches!(server.transport.as_str(), "stdio" | "http" | "sse") {
        return Err(format!("MCP server '{}': unknown transport", server.name));
    }
    let (command, url) = normalized_fields(
        &server.transport,
        server.command.clone(),
        server.url.clone(),
    );
    let local = sqlx::query(&format!(
        "SELECT {} FROM mcp_servers WHERE name = ?",
        SELECT_COLS
    ))
    .bind(&server.name)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;

    let (id, outcome) = match local {
        Some(row) => {
            let id: String = row.get("id");
            let current = row_to_server(&row);
            let same = current.description == server.description
                && current.transport == server.transport
                && current.command == command
                && current.args == server.args
                && current.url == url
                && current.env_keys == server.env_keys
                && current.header_keys == server.header_keys
                && current.enabled == server.enabled
                // Start mode: an entry without it (older source) keeps this machine's.
                && server.lazy.is_none_or(|l| Some(l) == current.lazy);
            let lazy = server.lazy.or(current.lazy).flatten();
            if !same {
                sqlx::query(
                    "UPDATE mcp_servers SET description = ?, transport = ?, command = ?, args = ?, \
                     url = ?, env_keys = ?, header_keys = ?, enabled = ?, lazy = ? WHERE id = ?",
                )
                .bind(&server.description)
                .bind(&server.transport)
                .bind(&command)
                .bind(serde_json::to_string(&server.args).unwrap_or_else(|_| "[]".to_string()))
                .bind(&url)
                .bind(serde_json::to_string(&server.env_keys).unwrap_or_else(|_| "[]".to_string()))
                .bind(serde_json::to_string(&server.header_keys).unwrap_or_else(|_| "[]".to_string()))
                .bind(server.enabled as i64)
                .bind(lazy.map(i64::from))
                .bind(&id)
                .execute(db)
                .await
                .map_err(|e| e.to_string())?;
            }
            (
                id,
                if same {
                    Upsert::Unchanged
                } else {
                    Upsert::Updated
                },
            )
        }
        None => {
            let id_taken = sqlx::query("SELECT 1 FROM mcp_servers WHERE id = ?")
                .bind(id_hint)
                .fetch_optional(db)
                .await
                .map_err(|e| e.to_string())?
                .is_some();
            let id = if id_hint.is_empty() || id_taken {
                Uuid::new_v4().to_string()
            } else {
                id_hint.to_string()
            };
            insert_server_row(
                db,
                &id,
                &server.name,
                &server.description,
                &server.transport,
                &command,
                &server.args,
                &url,
                &server.env_keys,
                &server.header_keys,
                server.enabled,
                &chrono::Utc::now().to_rfc3339(),
            )
            .await?;
            if let Some(Some(l)) = server.lazy {
                sqlx::query("UPDATE mcp_servers SET lazy = ? WHERE id = ?")
                    .bind(i64::from(l))
                    .bind(&id)
                    .execute(db)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            (id, Upsert::Created)
        }
    };

    if let Some(secret) = secret {
        let current = secrets::get_mcp_secrets(&id);
        if current.env != secret.env || current.headers != secret.headers {
            secrets::set_mcp_secrets(&id, &secret.env, &secret.headers)
                .map_err(|e| format!("Failed to store secrets: {}", e))?;
            if outcome == Upsert::Unchanged {
                return Ok(Upsert::Updated);
            }
        }
    }
    Ok(outcome)
}

async fn unique_name(db: &Db, base: &str) -> Result<String, String> {
    let mut candidate = base.to_string();
    let mut n = 1;
    loop {
        let hit = sqlx::query("SELECT id FROM mcp_servers WHERE name = ?")
            .bind(&candidate)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?;
        if hit.is_none() {
            return Ok(candidate);
        }
        n += 1;
        candidate = format!("{}-{}", base, n);
    }
}

// ---- Test connection -------------------------------------------------------

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(9);

fn initialize_request() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "devdy", "version": "1.0.0" }
        }
    })
}

/// The editor's current (possibly unsaved) form. `id` is set when editing an
/// existing server so untouched secret rows (`value: None`) reuse stored VALUEs.
#[derive(Debug, Deserialize)]
pub struct TestMcpConnectionPayload {
    #[serde(default)]
    pub id: Option<String>,
    pub transport: String,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub env: Vec<SecretEntry>,
    #[serde(default)]
    pub headers: Vec<SecretEntry>,
}

#[tauri::command]
pub async fn test_mcp_connection(
    payload: TestMcpConnectionPayload,
) -> Result<TestConnectionResult, String> {
    Ok(test_mcp_connection_inner(payload, &KeychainSecrets).await)
}

/// Test a config; untouched secret rows of a saved server (`id`) reuse its
/// stored VALUEs from `store`.
pub async fn test_mcp_connection_inner(
    payload: TestMcpConnectionPayload,
    store: &dyn McpSecretStore,
) -> TestConnectionResult {
    let prev = match payload.id.as_deref() {
        Some(id) => store.get(id),
        None => secrets::McpSecrets::default(),
    };
    let env = merge_secrets(&payload.env, &prev.env);
    let headers = merge_secrets(&payload.headers, &prev.headers);
    let (command, url) = normalized_fields(&payload.transport, payload.command, payload.url);

    let result = match payload.transport.as_str() {
        "stdio" => test_stdio(command.as_deref().unwrap_or(""), &payload.args, &env).await,
        "http" | "sse" => test_http(url.as_deref().unwrap_or(""), &headers).await,
        other => TestConnectionResult {
            ok: false,
            message: format!("Unknown transport '{}'", other),
        },
    };
    result
}

/// stdio: spawn command+args+env, send an `initialize` JSON-RPC over stdin,
/// read one JSON-RPC response line from stdout. Kill the child afterwards.
async fn test_stdio(
    command: &str,
    args: &[String],
    env: &HashMap<String, String>,
) -> TestConnectionResult {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::Command;

    if command.trim().is_empty() {
        return TestConnectionResult {
            ok: false,
            message: "No command configured".to_string(),
        };
    }

    // Test the way a run launches it: an installed `npx` package directly, a
    // bare `node` / `npx` / `npm` on the managed node (with that node on this
    // process's PATH), so the result doesn't depend on Node on the machine.
    let lease = crate::runs::sidecar::resolve_engine(crate::engines::Engine::Node).ok();
    let node_bin = lease
        .as_ref()
        .map(|l| l.bin.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (program, argv) = crate::commands::mcp_packages::direct_launch(command, args, &node_bin)
        .or_else(|| {
            crate::commands::mcp_packages::managed_node_argv(command, args, &node_bin)
                .map(|(c, a, _)| (c, a))
        })
        .unwrap_or_else(|| (command.to_string(), args.to_vec()));
    let mut cmd = Command::new(&program);
    cmd.args(&argv);
    // GUI launches don't inherit the login-shell PATH (nvm/Homebrew), so bare
    // `uvx` etc. wouldn't resolve. Applied before user env so it can override.
    crate::runs::sidecar::augment_command_path(&mut cmd);
    if !node_bin.is_empty() && program == node_bin {
        let path = crate::runs::sidecar::command_path(&cmd);
        cmd.env(
            "PATH",
            crate::commands::mcp_packages::path_with_node(&node_bin, &path),
        );
    }
    if let Some(l) = &lease {
        crate::runs::sidecar::inherit_lease_fds(&mut cmd, &[l]);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // Own process group: `npx` / `uvx` launch the real server as a child, which
    // killing only the launcher would orphan.
    crate::runs::sidecar::detach_process_group(&mut cmd);
    cmd.kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return TestConnectionResult {
                ok: false,
                message: format!("Failed to spawn '{}': {}", command, e),
            }
        }
    };
    let pgid = child.id();
    let _proc = crate::procs::track(
        crate::procs::ProcSpec::new(
            crate::procs::ProcKind::McpTest,
            format!("MCP test: {command}"),
        ),
        pgid,
    );

    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();

    // Drain stderr in the background: servers that exit before the handshake
    // (bad token, missing scope…) only explain why there.
    let stderr_task = child.stderr.take().map(|stderr| {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut collected: Vec<String> = Vec::new();
            while let Ok(Some(line)) = lines.next_line().await {
                if collected.len() < 200 {
                    collected.push(line);
                }
            }
            collected
        })
    });

    let work = async {
        if let Some(stdin) = stdin.as_mut() {
            let line = format!("{}\n", initialize_request());
            stdin.write_all(line.as_bytes()).await.ok();
            stdin.flush().await.ok();
        }
        let stdout = stdout.ok_or_else(|| "No stdout from process".to_string())?;
        let mut reader = BufReader::new(stdout).lines();
        // Read lines until we find a JSON-RPC response with id==1 (skip logs).
        while let Ok(Some(line)) = reader.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                if v.get("id").is_some() && v.get("result").is_some() {
                    let name = v
                        .pointer("/result/serverInfo/name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("MCP server");
                    return Ok(format!("Connected to {}", name));
                }
                if let Some(err) = v.get("error") {
                    return Err(format!("Server returned error: {}", err));
                }
            }
        }
        Err("No initialize response received".to_string())
    };

    let result = match tokio::time::timeout(HANDSHAKE_TIMEOUT, work).await {
        Ok(r) => r,
        Err(_) => Err(format!("Timed out after {}s", HANDSHAKE_TIMEOUT.as_secs())),
    };

    // Kill regardless of outcome.
    if let Some(pgid) = pgid {
        crate::runs::sidecar::kill_process_group(pgid);
    }
    let _ = child.start_kill();
    let _ = child.wait().await;

    match result {
        Ok(message) => TestConnectionResult { ok: true, message },
        Err(mut message) => {
            // Bounded: a grandchild (e.g. the binary `npx` execs) may outlive
            // the kill and keep the pipe open.
            let stderr = match stderr_task {
                Some(task) => tokio::time::timeout(std::time::Duration::from_secs(2), task)
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            if let Some(reason) = stderr_reason(&stderr) {
                message = format!("{}: {}", message, reason);
            }
            TestConnectionResult { ok: false, message }
        }
    }
}

/// Pick the most useful line from a failed server's stderr: the first one that
/// looks like an error (wrapper stack traces tend to follow it), else the last
/// non-empty line. Structured JSON logs are condensed to `message (error)`.
fn stderr_reason(lines: &[String]) -> Option<String> {
    let non_empty: Vec<&str> = lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    let line = non_empty
        .iter()
        .find(|l| {
            let lower = l.to_lowercase();
            lower.contains("error") || lower.contains("fatal")
        })
        .or_else(|| non_empty.last())?;

    let condensed = serde_json::from_str::<serde_json::Value>(line)
        .ok()
        .and_then(|v| {
            let msg = v
                .get("message")
                .or_else(|| v.get("msg"))?
                .as_str()?
                .to_string();
            Some(match v.get("error").and_then(|e| e.as_str()) {
                Some(err) => format!("{} ({})", msg, err),
                None => msg,
            })
        })
        .unwrap_or_else(|| line.to_string());

    Some(condensed.chars().take(400).collect())
}

/// http/sse: POST an `initialize` JSON-RPC to the URL with headers. Accepts
/// either a JSON body or an SSE `data:` event carrying the JSON-RPC response.
async fn test_http(url: &str, headers: &HashMap<String, String>) -> TestConnectionResult {
    if url.trim().is_empty() {
        return TestConnectionResult {
            ok: false,
            message: "No url configured".to_string(),
        };
    }

    let client = match reqwest::Client::builder()
        .timeout(HANDSHAKE_TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return TestConnectionResult {
                ok: false,
                message: format!("HTTP client error: {}", e),
            }
        }
    };

    let mut req = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .json(&initialize_request());
    for (k, v) in headers {
        req = req.header(k, v);
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            return TestConnectionResult {
                ok: false,
                message: format!("Request failed: {}", e),
            }
        }
    };

    let status = resp.status();
    if !status.is_success() {
        return TestConnectionResult {
            ok: false,
            message: format!("Server responded with HTTP {}", status.as_u16()),
        };
    }

    let body = match resp.text().await {
        Ok(b) => b,
        Err(e) => {
            return TestConnectionResult {
                ok: false,
                message: format!("Failed to read response: {}", e),
            }
        }
    };

    // Try to locate a JSON-RPC result, either as a plain JSON body or inside an
    // SSE `data:` line.
    if let Some(msg) = extract_initialize_result(&body) {
        return TestConnectionResult {
            ok: true,
            message: msg,
        };
    }
    // Connected (HTTP 2xx) but no recognizable initialize result — still a
    // meaningful signal that the endpoint is reachable.
    TestConnectionResult {
        ok: true,
        message: format!("Endpoint reachable (HTTP {})", status.as_u16()),
    }
}

fn extract_initialize_result(body: &str) -> Option<String> {
    let try_value = |v: &serde_json::Value| -> Option<String> {
        if v.get("result").is_some() {
            let name = v
                .pointer("/result/serverInfo/name")
                .and_then(|n| n.as_str())
                .unwrap_or("MCP server");
            Some(format!("Connected to {}", name))
        } else {
            None
        }
    };
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body.trim()) {
        if let Some(m) = try_value(&v) {
            return Some(m);
        }
    }
    for line in body.lines() {
        let line = line.trim();
        if let Some(data) = line.strip_prefix("data:") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(data.trim()) {
                if let Some(m) = try_value(&v) {
                    return Some(m);
                }
            }
        }
    }
    None
}

// ---- Resolve for a run -----------------------------------------------------

/// How a run's MCP config reaches secrets without carrying them.
///
/// The config is handed to the engine CLI on its command line (`--mcp-config`,
/// `-c mcp_servers.*`) and ends up in process environments, both readable by any
/// process of the same user. So it only names a server; the values come from the
/// credential broker when the server starts (stdio env, via
/// `sidecar-proxy/devdy-mcp-launch.mjs`) or connects (HTTP headers, via Claude's
/// `headersHelper` / the Codex sidecar). See `runs::broker::mcp_creds`.
pub struct McpLaunch {
    pub node_bin: String,
    /// `devdy-mcp-launch.mjs` in the shim dir.
    pub launcher: std::path::PathBuf,
    pub broker_sock: std::path::PathBuf,
    pub project_id: String,
    pub run_id: String,
    /// Devdy Browser gateway endpoint for this run (None = Devdy Browser off):
    /// `@playwright/mcp` servers are rewritten to attach to it.
    pub browser: Option<crate::browser::rewrite::BrowserEndpoint>,
    /// `sidecar-mcp/lazy.mjs` (None = lazy start off): eligible stdio servers
    /// are wrapped in it (see `mcp_lazy`).
    pub lazy_script: Option<std::path::PathBuf>,
}

impl McpLaunch {
    /// Env a server needs to reach the broker. Codex starts stdio servers with a
    /// minimal env, so it is set explicitly rather than inherited. Not secret.
    pub fn broker_env(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut env = serde_json::Map::new();
        env.insert(
            "DEVDY_BROKER_SOCK".into(),
            self.broker_sock.to_string_lossy().into(),
        );
        env.insert("DEVDY_PROJECT_ID".into(), self.project_id.clone().into());
        env.insert("DEVDY_RUN_ID".into(), self.run_id.clone().into());
        env
    }

    fn launcher_argv(&self, mode: &str, server: &str) -> Vec<String> {
        vec![
            self.node_bin.clone(),
            self.launcher.to_string_lossy().into_owned(),
            mode.to_string(),
            server.to_string(),
        ]
    }

    /// Stdio server whose env comes from the broker: the launcher fetches it and
    /// then runs `command args…` with it.
    pub fn stdio_with_secret_env(
        &self,
        server: &str,
        command: &str,
        args: &[String],
    ) -> serde_json::Value {
        let mut argv = self.launcher_argv("env", server);
        argv.push("--".into());
        argv.push(command.to_string());
        argv.extend(args.iter().cloned());
        serde_json::json!({
            "type": "stdio",
            "command": argv[0],
            "args": argv[1..],
            "env": self.broker_env(),
        })
    }

    /// Stdio server run through the launcher only so it finds the managed node
    /// on its PATH (an `npx` server on the managed npm). No broker, no secret.
    pub fn stdio_with_node_path(&self, command: &str, args: &[String]) -> serde_json::Value {
        let mut argv = vec![
            self.launcher.to_string_lossy().into_owned(),
            "exec".to_string(),
            "--".to_string(),
            command.to_string(),
        ];
        argv.extend(args.iter().cloned());
        serde_json::json!({
            "type": "stdio",
            "command": self.node_bin,
            "args": argv,
        })
    }

    /// Wrap a resolved stdio config in the lazy-start wrapper when the server is
    /// lazy (override, else `mcp_lazy::auto_eligible`) and the wrapper is
    /// available. `launched` / `launched_args` are the command Devdy runs.
    pub fn maybe_lazy(
        &self,
        cfg: serde_json::Value,
        server: &McpServer,
        secret: &secrets::McpSecrets,
        launched: &str,
        launched_args: &[String],
    ) -> serde_json::Value {
        use crate::commands::mcp_lazy;
        let (Some(script), Some(root)) = (self.lazy_script.as_deref(), mcp_lazy::cache_root())
        else {
            return cfg;
        };
        let configured = server.command.as_deref().unwrap_or("");
        if self.node_bin.is_empty()
            || !script.exists()
            || !mcp_lazy::is_lazy(server.lazy.flatten(), configured, launched, &self.node_bin)
        {
            return cfg;
        }
        let mut env_names = server.env_keys.clone();
        env_names.extend(secret.env.keys().cloned());
        let redact: Vec<&str> = self
            .browser
            .iter()
            .flat_map(|b| [b.url.as_str(), b.token.as_str()])
            .collect();
        let key = mcp_lazy::CacheKey {
            server_id: &server.id,
            command: configured,
            args: &server.args,
            env_names: &env_names,
            launched,
            launched_args,
            redact: &redact,
        };
        mcp_lazy::wrap(
            cfg,
            &self.node_bin,
            script,
            &mcp_lazy::cache_file(root, &key),
        )
    }

    /// Point an HTTP/SSE server config at the broker for its headers. Claude runs
    /// `headersHelper` through a shell and merges the JSON it prints; the Codex
    /// sidecar runs `devdy_headers_helper` itself (Codex has no helper of its own)
    /// and maps the result onto `env_http_headers`.
    pub fn set_headers_helper(&self, cfg: &mut serde_json::Value, engine: &str, server: &str) {
        let argv = self.launcher_argv("headers", server);
        if engine == "codex" {
            cfg["devdy_headers_helper"] = serde_json::json!(argv);
        } else {
            // The CLI passes its own env through, which already carries these;
            // spelling them out keeps the helper working if that ever changes.
            let env = self
                .broker_env()
                .into_iter()
                .map(|(k, v)| format!("{k}={}", sh_quote(v.as_str().unwrap_or_default())));
            let cmd = env
                .chain(argv.iter().map(|a| sh_quote(a)))
                .collect::<Vec<_>>()
                .join(" ");
            cfg["headersHelper"] = serde_json::Value::String(cmd);
        }
    }
}

/// Single-quote `s` for a POSIX shell.
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Build the MCP config to inject for a run on `engine` ("claude" | "codex").
///
/// Returns `(value, skipped)`:
/// - `value` is a `Record<name, config>` JSON object, or `Value::Null` when no
///   server applies.
/// - `skipped` lists server names dropped for the engine (Codex + unsupported transports).
///
/// Only servers with `enabled = 1` that are assigned to the project count.
/// Secret values never enter the config: a server that has env or header
/// secrets is wired to fetch them from the broker at start (see [`McpLaunch`]).
pub async fn resolve_project_mcp_servers(
    db: &Db,
    project_id: &str,
    engine: &str,
    launch: &McpLaunch,
) -> (serde_json::Value, Vec<String>) {
    let rows = match sqlx::query(&format!(
        "SELECT {} FROM mcp_servers WHERE enabled = 1 AND id IN \
         (SELECT server_id FROM project_mcp_servers WHERE project_id = ?) ORDER BY name",
        SELECT_COLS
    ))
    .bind(project_id)
    .fetch_all(db)
    .await
    {
        Ok(r) => r,
        Err(_) => return (serde_json::Value::Null, Vec::new()),
    };

    let mut map = serde_json::Map::new();
    let mut skipped = Vec::new();

    for row in &rows {
        let server = row_to_server(row);
        let secret = secrets::get_mcp_secrets(&server.id);

        match server.transport.as_str() {
            "stdio" => {
                let command = server.command.clone().unwrap_or_default();
                // Devdy Browser: a safe `@playwright/mcp` config is pointed at
                // the gateway, on the exact tested version (see browser::rewrite).
                let browser_launch = launch.browser.as_ref().and_then(|ep| {
                    browser_rewrite(&server, &command, &secret, ep, &launch.node_bin)
                });
                // `npx` servers launch their installed bin directly (no
                // per-run `npm exec` wrapper) once Devdy has installed them;
                // until then, and for bare `node` / `npm`, they run on the
                // managed node so Node on the user's machine isn't required.
                let direct = browser_launch.or_else(|| {
                    crate::commands::mcp_packages::direct_launch(
                        &command,
                        &server.args,
                        &launch.node_bin,
                    )
                });
                let (command, args, needs_node_path) = match direct {
                    Some((c, a)) => (c, a, false),
                    None => crate::commands::mcp_packages::managed_node_argv(
                        &command,
                        &server.args,
                        &launch.node_bin,
                    )
                    .unwrap_or((command, server.args.clone(), false)),
                };
                let cfg = if !secret.env.is_empty() {
                    // The launcher puts its node on the child's PATH itself.
                    launch.stdio_with_secret_env(&server.id, &command, &args)
                } else if needs_node_path {
                    launch.stdio_with_node_path(&command, &args)
                } else {
                    let mut cfg = serde_json::json!({
                        "type": "stdio",
                        "command": command,
                    });
                    if !args.is_empty() {
                        cfg["args"] = serde_json::json!(args);
                    }
                    cfg
                };
                let cfg = launch.maybe_lazy(cfg, &server, &secret, &command, &args);
                map.insert(server.name.clone(), cfg);
            }
            "http" => {
                let mut cfg = serde_json::json!({
                    "type": server.transport,
                    "url": server.url.clone().unwrap_or_default(),
                });
                if !secret.headers.is_empty() {
                    launch.set_headers_helper(&mut cfg, engine, &server.id);
                }
                map.insert(server.name.clone(), cfg);
            }
            "sse" => {
                if engine == "codex" {
                    // Codex app-server supports stdio + streamable HTTP MCP; legacy SSE is Claude-only.
                    skipped.push(server.name.clone());
                    continue;
                }
                let mut cfg = serde_json::json!({
                    "type": server.transport,
                    "url": server.url.clone().unwrap_or_default(),
                });
                if !secret.headers.is_empty() {
                    launch.set_headers_helper(&mut cfg, engine, &server.id);
                }
                map.insert(server.name.clone(), cfg);
            }
            _ => {}
        }
    }

    if map.is_empty() {
        (serde_json::Value::Null, skipped)
    } else {
        (serde_json::Value::Object(map), skipped)
    }
}

/// Rewrite one stdio server for Devdy Browser. Returns the direct launch of the
/// tested `@playwright/mcp` pointed at the gateway, or None (old behavior) when
/// the server isn't playwright, is skipped by the rules, or the tested version
/// isn't installed yet (its install is started in the background, so the next
/// run is rewritten). Logs the server name and reason only — never the token.
fn browser_rewrite(
    server: &McpServer,
    command: &str,
    secret: &secrets::McpSecrets,
    ep: &crate::browser::rewrite::BrowserEndpoint,
    node_bin: &str,
) -> Option<(String, Vec<String>)> {
    use crate::browser::rewrite::{rewrite, Outcome, SkipReason};
    let mut env_names = server.env_keys.clone();
    env_names.extend(secret.env.keys().cloned());
    match rewrite(command, &server.args, &env_names, ep) {
        Outcome::NotPlaywright => None,
        Outcome::Skipped(r) => {
            tracing::info!(event = "browser_rewrite_skipped", server = %server.name, reason = %r.message());
            None
        }
        Outcome::Rewritten { command, args } => {
            let launched = crate::commands::mcp_packages::direct_launch(&command, &args, node_bin);
            if launched.is_none() {
                tracing::info!(
                    event = "browser_rewrite_skipped",
                    server = %server.name,
                    reason = %SkipReason::NotInstalled.message()
                );
            }
            launched
        }
    }
}

/// Enabled stdio servers (assigned to `project_id` when given), for the
/// Devdy Browser status / consent checks.
pub(crate) async fn enabled_stdio_servers(db: &Db, project_id: Option<&str>) -> Vec<McpServer> {
    let sql = match project_id {
        Some(_) => format!(
            "SELECT {} FROM mcp_servers WHERE enabled = 1 AND transport = 'stdio' AND id IN \
             (SELECT server_id FROM project_mcp_servers WHERE project_id = ?) ORDER BY name",
            SELECT_COLS
        ),
        None => format!(
            "SELECT {} FROM mcp_servers WHERE enabled = 1 AND transport = 'stdio' ORDER BY name",
            SELECT_COLS
        ),
    };
    let mut q = sqlx::query(&sql);
    if let Some(p) = project_id {
        q = q.bind(p);
    }
    q.fetch_all(db)
        .await
        .map(|rows| rows.iter().map(row_to_server).collect())
        .unwrap_or_default()
}

// ---- Built-in servers ------------------------------------------------------

/// The built-in native servers injected at run launch. They can be switched
/// off app-wide (`mcp_builtin_<name>_enabled` setting) or for one project
/// (`project_builtin_mcp_disabled`), never deleted.
pub const BUILTIN_MCP_NAMES: &[&str] = &["devdy", "google"];

fn validate_builtin_name(name: &str) -> Result<(), String> {
    if BUILTIN_MCP_NAMES.contains(&name) {
        Ok(())
    } else {
        Err(format!("Unknown built-in MCP server: {name}"))
    }
}

/// Whether built-in `name` is on app-wide. Reads `mcp_builtin_<name>_enabled`;
/// defaults to `true` when unset (only an explicit `"false"` disables it).
pub async fn builtin_mcp_globally_enabled(db: &Db, name: &str) -> bool {
    let v = sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(format!("mcp_builtin_{name}_enabled"))
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    !matches!(v.as_deref(), Some("false"))
}

/// Settings key for "Only use Devdy-managed MCP servers".
pub const STRICT_MCP_CONFIG_KEY: &str = "mcp_strict_config";

/// Parse the `mcp_strict_config` setting value: on only for an explicit `"true"`
/// (default off keeps the CLI's own MCP sources — `.mcp.json`, user settings, plugins).
pub fn strict_mcp_config_from(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("true"))
}

/// Whether Claude runs load ONLY the MCP servers Devdy passes in (Agent SDK
/// `strictMcpConfig`, CLI `--strict-mcp-config`). Codex has no equivalent.
pub async fn strict_mcp_config_enabled(db: &Db) -> bool {
    let v = sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(STRICT_MCP_CONFIG_KEY)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    strict_mcp_config_from(v.as_deref())
}

/// Whether the built-in `devdy` MCP server is on app-wide.
pub async fn builtin_devdy_enabled(db: &Db) -> bool {
    builtin_mcp_globally_enabled(db, "devdy").await
}

async fn builtin_mcp_disabled_for_project(db: &Db, name: &str, project_id: &str) -> bool {
    sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM project_builtin_mcp_disabled WHERE project_id = ? AND name = ?",
    )
    .bind(project_id)
    .bind(name)
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .is_some()
}

/// Whether built-in `name` should be injected into a run of `project_id`: on
/// app-wide AND not switched off for the project.
pub async fn builtin_mcp_enabled(db: &Db, name: &str, project_id: &str) -> bool {
    builtin_mcp_globally_enabled(db, name).await
        && !builtin_mcp_disabled_for_project(db, name, project_id).await
}

/// One built-in server's switches for the project MCP tab.
#[derive(Debug, Serialize, Clone)]
pub struct ProjectBuiltinMcp {
    pub name: String,
    pub enabled_globally: bool,
    pub enabled_for_project: bool,
}

#[tauri::command]
pub async fn list_project_builtin_mcp(
    db: State<'_, Db>,
    project_id: String,
) -> Result<Vec<ProjectBuiltinMcp>, String> {
    let mut out = Vec::with_capacity(BUILTIN_MCP_NAMES.len());
    for name in BUILTIN_MCP_NAMES {
        out.push(ProjectBuiltinMcp {
            name: name.to_string(),
            enabled_globally: builtin_mcp_globally_enabled(db.inner(), name).await,
            enabled_for_project: !builtin_mcp_disabled_for_project(db.inner(), name, &project_id)
                .await,
        });
    }
    Ok(out)
}

/// Switch built-in `name` on/off for one project. Idempotent.
#[tauri::command]
pub async fn set_project_builtin_mcp_enabled(
    db: State<'_, Db>,
    project_id: String,
    name: String,
    enabled: bool,
) -> Result<(), String> {
    // Warm sidecars run on the MCP config of their start (see runs::warm).
    crate::runs::warm::release_all();
    let _sync = crate::sync_freeze::shared().await?;
    set_project_builtin_mcp(db.inner(), &project_id, &name, enabled).await
}

pub async fn set_project_builtin_mcp(
    db: &Db,
    project_id: &str,
    name: &str,
    enabled: bool,
) -> Result<(), String> {
    validate_builtin_name(name)?;
    if enabled {
        sqlx::query("DELETE FROM project_builtin_mcp_disabled WHERE project_id = ? AND name = ?")
            .bind(project_id)
            .bind(name)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
    } else {
        sqlx::query(
            "INSERT OR IGNORE INTO project_builtin_mcp_disabled (project_id, name, created_at) \
             VALUES (?, ?, ?)",
        )
        .bind(project_id)
        .bind(name)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Switch built-in `name` on/off app-wide.
#[tauri::command]
pub async fn set_builtin_mcp_enabled(
    db: State<'_, Db>,
    name: String,
    enabled: bool,
) -> Result<(), String> {
    // Warm sidecars run on the MCP config of their start (see runs::warm).
    crate::runs::warm::release_all();
    let _sync = crate::sync_freeze::shared().await?;
    set_builtin_mcp_enabled_inner(db.inner(), &name, enabled).await
}

pub async fn set_builtin_mcp_enabled_inner(
    db: &Db,
    name: &str,
    enabled: bool,
) -> Result<(), String> {
    validate_builtin_name(name)?;
    crate::commands::settings::set_setting(
        db,
        &format!("mcp_builtin_{name}_enabled"),
        if enabled { "true" } else { "false" },
    )
    .await
}

/// Add the built-in `devdy` stdio MCP server (quick notes + cross-session
/// recall) to an already-resolved MCP map. Injected into every run so the AI
/// can read/write Devdy's own store, scoped to the current project via env.
///
/// `mcp` may be `Null` (no user servers) or an `Object`. Returns an `Object`
/// that also carries `devdy` — unless the server script is missing (dev/bundle
/// mismatch), in which case `mcp` is returned unchanged so the run still works.
/// A user server literally named `devdy` takes precedence (not overwritten).
/// Runs with `OWN_NODE_FLAGS` as argv (in the map, so part of the warm key).
///
/// `ssh`: the run's ssh config + agent socket (see `ssh_access::run_paths`), so
/// `vps_run` connects the way the run's own `ssh` does — through the per-run
/// agent that holds only the project's server keys. Passed explicitly: Codex
/// starts stdio servers with a minimal env. Paths only, never a secret.
pub fn with_builtin_devdy(
    mcp: serde_json::Value,
    launch: &McpLaunch,
    script: &std::path::Path,
    db_path: &std::path::Path,
    project_path: &str,
    ssh: Option<(&std::path::Path, &std::path::Path)>,
) -> serde_json::Value {
    if !script.exists() {
        return mcp;
    }
    let mut map = match mcp {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    // The broker env lets the radar tools ask the app for a board refresh.
    let mut env = launch.broker_env();
    env.insert("DEVDY_DB_PATH".into(), db_path.to_string_lossy().into());
    env.insert("DEVDY_PROJECT_PATH".into(), project_path.into());
    if let Some((config, sock)) = ssh {
        env.insert("DEVDY_SSH_CONFIG".into(), config.to_string_lossy().into());
        env.insert("DEVDY_SSH_AUTH_SOCK".into(), sock.to_string_lossy().into());
    }
    let script_str = script.to_string_lossy();
    let flags = crate::runs::sidecar::OWN_NODE_FLAGS;
    let args = [flags, &[script_str.as_ref()]].concat();
    map.entry("devdy".to_string()).or_insert_with(|| {
        let cfg = serde_json::json!({
            "type": "stdio",
            "command": launch.node_bin,
            "args": args,
            "env": env,
        });
        lazy_builtin(cfg, launch, "devdy", script, flags)
    });
    serde_json::Value::Object(map)
}

/// Wrap a built-in node server in the lazy-start wrapper (when available), so
/// it is only spawned on its first `tools/call`; `tools/list` etc. come from a
/// cache keyed by the server's source hash (`mcp_lazy::builtin_cache_file`).
/// The wrapper runs with the same node `flags` as the server.
fn lazy_builtin(
    cfg: serde_json::Value,
    launch: &McpLaunch,
    name: &str,
    script: &std::path::Path,
    flags: &[&str],
) -> serde_json::Value {
    use crate::commands::mcp_lazy;
    let (Some(lazy), Some(root)) = (launch.lazy_script.as_deref(), mcp_lazy::cache_root()) else {
        return cfg;
    };
    if launch.node_bin.is_empty() || !lazy.exists() {
        return cfg;
    }
    let Some(cache) = mcp_lazy::builtin_cache_file(root, name, script) else {
        return cfg;
    };
    let mut wrapped = mcp_lazy::wrap(cfg, &launch.node_bin, lazy, &cache);
    if let Some(args) = wrapped["args"].as_array_mut() {
        for (i, f) in flags.iter().enumerate() {
            args.insert(i, serde_json::json!(f));
        }
    }
    wrapped
}

/// Add the built-in `google` stdio MCP server (Drive + Gmail + Calendar) to an
/// already-resolved MCP map when at least one Google account is connected. It
/// runs the same Node binary as the Claude/devdy sidecar and learns the
/// connected accounts via env (`GOOGLE_ACCOUNTS` = JSON array of
/// {label,email,default} — no credentials). It asks the broker for a
/// short-lived access token per account as needed, so a run can outlive the 1h
/// access-token lifetime while refresh tokens and the client secret stay in this
/// process. The AI selects an account via each tool's optional `account`
/// argument (default account when omitted).
///
/// One server rather than three: the three product groups share this exact gate,
/// these exact credentials and one lifetime, so separate processes bought
/// nothing. Tools stay distinguishable via the `drive_` / `mail_` / `cal_`
/// prefixes applied in `sidecar-mcp/google.mjs`.
///
/// No-ops (returns `mcp` unchanged) when it is switched off app-wide or for
/// `project_id`, when no client creds or no accounts exist, when the script is
/// missing, or when the map already carries a user server named `google` (user
/// servers take precedence).
pub async fn with_builtin_google(
    db: &Db,
    mcp: serde_json::Value,
    launch: &McpLaunch,
    google_script: &std::path::Path,
    project_id: &str,
) -> serde_json::Value {
    use sqlx::Row;
    if !builtin_mcp_enabled(db, "google", project_id).await {
        return mcp;
    }
    // Keychain reads can block on the initial secret-store load (one-time per
    // process) or on a macOS security-daemon call.  Offload to spawn_blocking so
    // we do not stall a tokio worker thread while waiting.
    let has_client = tokio::task::spawn_blocking(secrets::get_google_client)
        .await
        .is_ok_and(|v| v.is_some());
    if !has_client {
        return mcp;
    }
    let rows = match sqlx::query(
        "SELECT id, label, email, is_default FROM google_accounts ORDER BY is_default DESC, label",
    )
    .fetch_all(db)
    .await
    {
        Ok(r) if !r.is_empty() => r,
        _ => return mcp,
    };

    // Collect account ids, then filter by token presence in one spawn_blocking call.
    let account_ids: Vec<String> = rows.iter().map(|r| r.get::<String, _>("id")).collect();
    let valid_ids: std::collections::HashSet<String> = tokio::task::spawn_blocking(move || {
        account_ids
            .into_iter()
            .filter(|id| secrets::get_google_account_token(id).is_some())
            .collect()
    })
    .await
    .unwrap_or_default();

    let mut accounts = Vec::new();
    for row in &rows {
        let id: String = row.get("id");
        if !valid_ids.contains(&id) {
            continue;
        }
        accounts.push(serde_json::json!({
            "label": row.get::<String, _>("label"),
            "email": row.try_get::<String, _>("email").unwrap_or_default(),
            "default": row.get::<i64, _>("is_default") != 0,
        }));
    }
    if accounts.is_empty() {
        return mcp;
    }

    let mut env = launch.broker_env();
    env.insert(
        "GOOGLE_ACCOUNTS".into(),
        serde_json::Value::Array(accounts).to_string().into(),
    );

    let mut map = match mcp {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    if google_script.exists() {
        map.entry("google".to_string()).or_insert_with(|| {
            serde_json::json!({
                "type": "stdio",
                "command": launch.node_bin,
                "args": [google_script.to_string_lossy()],
                "env": env,
            })
        });
    }

    serde_json::Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::{sh_quote, McpLaunch};

    use super::stderr_reason;

    #[test]
    fn strict_mcp_config_is_on_only_for_an_explicit_true() {
        use super::strict_mcp_config_from;
        assert!(!strict_mcp_config_from(None));
        assert!(!strict_mcp_config_from(Some("")));
        assert!(!strict_mcp_config_from(Some("false")));
        assert!(strict_mcp_config_from(Some("true")));
        assert!(strict_mcp_config_from(Some(" true ")));
    }

    fn launch() -> McpLaunch {
        McpLaunch {
            node_bin: "/opt/node".into(),
            launcher: "/App Support/devdy-mcp-launch.mjs".into(),
            broker_sock: "/tmp/b.sock".into(),
            project_id: "p1".into(),
            run_id: "r1".into(),
            browser: None,
            lazy_script: None,
        }
    }

    fn stdio_server(command: &str, lazy: Option<bool>) -> super::McpServer {
        super::McpServer {
            id: "srv-1".into(),
            name: "s".into(),
            description: String::new(),
            transport: "stdio".into(),
            command: Some(command.into()),
            args: vec!["pkg".into()],
            url: None,
            env_keys: vec!["API_KEY".into()],
            header_keys: vec![],
            enabled: true,
            created_at: String::new(),
            lazy: Some(lazy),
            lazy_auto: false,
        }
    }

    #[test]
    fn eligible_stdio_servers_are_wrapped_for_lazy_start() {
        let dir = std::env::temp_dir().join(format!("devdy-maybe-lazy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("lazy.mjs");
        std::fs::write(&script, "").unwrap();
        crate::commands::mcp_lazy::set_cache_root(dir.join("cache"));
        let root = crate::commands::mcp_lazy::cache_root()
            .unwrap()
            .to_path_buf();
        let l = McpLaunch {
            lazy_script: Some(script.clone()),
            ..launch()
        };
        let mut secret = crate::secrets::McpSecrets::default();
        secret
            .env
            .insert("API_KEY".into(), "sk-very-secret-value".into());
        let args = vec!["pkg".to_string()];
        let cfg = |c: &str| serde_json::json!({"type": "stdio", "command": c, "args": ["pkg"]});

        let wrapped = l.maybe_lazy(
            cfg("npx"),
            &stdio_server("npx", None),
            &secret,
            "npx",
            &args,
        );
        assert_eq!(wrapped["command"], "/opt/node");
        assert_eq!(wrapped["args"][0], script.to_string_lossy().as_ref());
        let cache = wrapped["args"][2].as_str().unwrap();
        assert!(cache.starts_with(root.to_string_lossy().as_ref()));
        assert!(
            !wrapped.to_string().contains("sk-very-secret-value"),
            "no secret in the config"
        );

        // Native binary: left alone unless forced on; a runtime forced off too.
        let native = l.maybe_lazy(
            cfg("devbox-mcp"),
            &stdio_server("devbox-mcp", None),
            &secret,
            "devbox-mcp",
            &args,
        );
        assert_eq!(native, cfg("devbox-mcp"));
        let forced = l.maybe_lazy(
            cfg("devbox-mcp"),
            &stdio_server("devbox-mcp", Some(true)),
            &secret,
            "devbox-mcp",
            &args,
        );
        assert_eq!(forced["command"], "/opt/node");
        let off = l.maybe_lazy(
            cfg("npx"),
            &stdio_server("npx", Some(false)),
            &secret,
            "npx",
            &args,
        );
        assert_eq!(off, cfg("npx"));

        // No wrapper script (lazy start unavailable) → unchanged.
        let none = McpLaunch {
            lazy_script: None,
            ..launch()
        };
        assert_eq!(
            none.maybe_lazy(
                cfg("npx"),
                &stdio_server("npx", None),
                &secret,
                "npx",
                &args
            ),
            cfg("npx")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_builtin_devdy_server_runs_with_devdys_node_flags() {
        let script = std::env::current_exe().unwrap(); // any existing file
        let mcp = super::with_builtin_devdy(
            serde_json::Value::Null,
            &launch(),
            &script,
            std::path::Path::new("/db"),
            "/p",
            None,
        );
        let args = mcp["devdy"]["args"].as_array().unwrap();
        assert_eq!(args.len(), crate::runs::sidecar::OWN_NODE_FLAGS.len() + 1);
        assert_eq!(args[0], "--max-semi-space-size=1");
        assert_eq!(
            args.last().unwrap(),
            &serde_json::json!(script.to_string_lossy())
        );
    }

    #[test]
    fn the_builtin_devdy_server_starts_lazily_when_the_wrapper_is_available() {
        let dir = std::env::temp_dir().join(format!("devdy-builtin-lazy-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("mcp")).unwrap();
        let lazy = dir.join("lazy.mjs");
        std::fs::write(&lazy, "").unwrap();
        let script = dir.join("mcp/main.mjs");
        std::fs::write(&script, "// server").unwrap();
        crate::commands::mcp_lazy::set_cache_root(dir.join("cache"));
        let l = McpLaunch {
            lazy_script: Some(lazy.clone()),
            ..launch()
        };
        let mcp = super::with_builtin_devdy(
            serde_json::Value::Null,
            &l,
            &script,
            std::path::Path::new("/db"),
            "/p",
            None,
        );
        let d = &mcp["devdy"];
        assert_eq!(d["command"], "/opt/node");
        let args: Vec<&str> = d["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        let n = crate::runs::sidecar::OWN_NODE_FLAGS.len();
        // node <flags> lazy.mjs --cache <file> -- node <flags> main.mjs
        assert_eq!(&args[..n], crate::runs::sidecar::OWN_NODE_FLAGS);
        assert_eq!(args[n], lazy.to_string_lossy());
        assert_eq!(args[n + 1], "--cache");
        assert!(args[n + 2].contains("builtin_devdy-"));
        assert_eq!(args[n + 3], "--");
        assert_eq!(args[n + 4], "/opt/node");
        assert_eq!(
            &args[n + 5..n + 5 + n],
            crate::runs::sidecar::OWN_NODE_FLAGS
        );
        assert_eq!(*args.last().unwrap(), script.to_string_lossy());
        assert_eq!(d["env"]["DEVDY_DB_PATH"], "/db");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stdio_server_with_secret_env_gets_it_from_the_launcher() {
        let cfg = launch().stdio_with_secret_env("srv-1", "npx", &["-y".into(), "pkg".into()]);
        assert_eq!(cfg["command"], "/opt/node");
        assert_eq!(
            cfg["args"],
            serde_json::json!([
                "/App Support/devdy-mcp-launch.mjs",
                "env",
                "srv-1",
                "--",
                "npx",
                "-y",
                "pkg"
            ])
        );
        // Only the broker coordinates — no secret.
        assert_eq!(
            cfg["env"],
            serde_json::json!({ "DEVDY_BROKER_SOCK": "/tmp/b.sock", "DEVDY_PROJECT_ID": "p1", "DEVDY_RUN_ID": "r1" })
        );
    }

    #[test]
    fn http_headers_come_from_a_helper_on_both_engines() {
        let mut claude = serde_json::json!({ "type": "http", "url": "https://x" });
        launch().set_headers_helper(&mut claude, "claude", "srv-1");
        assert!(claude.get("headers").is_none());
        assert_eq!(
            claude["headersHelper"],
            "DEVDY_BROKER_SOCK='/tmp/b.sock' DEVDY_PROJECT_ID='p1' DEVDY_RUN_ID='r1' \
             '/opt/node' '/App Support/devdy-mcp-launch.mjs' 'headers' 'srv-1'"
        );

        let mut codex = serde_json::json!({ "type": "http", "url": "https://x" });
        launch().set_headers_helper(&mut codex, "codex", "srv-1");
        assert!(codex.get("headers").is_none());
        assert_eq!(
            codex["devdy_headers_helper"],
            serde_json::json!([
                "/opt/node",
                "/App Support/devdy-mcp-launch.mjs",
                "headers",
                "srv-1"
            ])
        );
    }

    #[test]
    fn sh_quote_escapes_single_quotes() {
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
    }

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn stderr_reason_condenses_structured_fatal_over_wrapper_trace() {
        let input = lines(&[
            r#"{"level":"fatal","message":"Authentication failed - check your Slack tokens","error":"invalid_auth"}"#,
            "node:child_process:954",
            "Error: Command failed: slack-mcp-server --transport stdio",
        ]);
        assert_eq!(
            stderr_reason(&input).as_deref(),
            Some("Authentication failed - check your Slack tokens (invalid_auth)")
        );
    }

    #[test]
    fn stderr_reason_falls_back_to_last_line() {
        let input = lines(&["starting", "", "missing DATABASE_URI", "  "]);
        assert_eq!(
            stderr_reason(&input).as_deref(),
            Some("missing DATABASE_URI")
        );
    }

    #[test]
    fn stderr_reason_none_when_empty() {
        assert_eq!(stderr_reason(&lines(&["", "  "])), None);
    }

    #[tokio::test]
    async fn builtin_switches_combine_app_wide_and_per_project() {
        use super::{builtin_mcp_enabled, set_project_builtin_mcp};
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for id in ["p1", "p2"] {
            sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES (?, ?, ?, 'c')")
                .bind(id)
                .bind(id)
                .bind(format!("/tmp/{id}"))
                .execute(&db)
                .await
                .unwrap();
        }

        // On by default everywhere.
        assert!(builtin_mcp_enabled(&db, "devdy", "p1").await);
        assert!(builtin_mcp_enabled(&db, "google", "p1").await);

        // Off for p1 only, idempotently.
        set_project_builtin_mcp(&db, "p1", "devdy", false)
            .await
            .unwrap();
        set_project_builtin_mcp(&db, "p1", "devdy", false)
            .await
            .unwrap();
        assert!(!builtin_mcp_enabled(&db, "devdy", "p1").await);
        assert!(builtin_mcp_enabled(&db, "devdy", "p2").await);
        assert!(builtin_mcp_enabled(&db, "google", "p1").await);

        // Off app-wide wins over a project that is on.
        crate::commands::settings::set_setting(&db, "mcp_builtin_devdy_enabled", "false")
            .await
            .unwrap();
        assert!(!builtin_mcp_enabled(&db, "devdy", "p2").await);

        set_project_builtin_mcp(&db, "p1", "devdy", true)
            .await
            .unwrap();
        crate::commands::settings::set_setting(&db, "mcp_builtin_devdy_enabled", "true")
            .await
            .unwrap();
        assert!(builtin_mcp_enabled(&db, "devdy", "p1").await);

        // Only the known built-ins can be switched.
        assert!(set_project_builtin_mcp(&db, "p1", "github", false)
            .await
            .is_err());
    }
}
