//! claude.ai connectors for Claude runs under "Only use Devdy-managed MCP
//! servers" (`mcp_strict_config`).
//!
//! Strict runs load only what Devdy passes, so the connectors of the Claude
//! login are gone unless the user turns them on here: app-wide per connector
//! (`off` by default), with an optional per-project override. The enabled ones
//! are handed to the sidecar ([`run_connectors`], `DEVDY_CLAUDE_CONNECTORS`),
//! which loads them and enforces `read` (see `sidecar/connectors.mjs`).
//!
//! The catalog is a cache filled by asking each account's CLI for its MCP status
//! (no model turn). Only metadata is stored or logged: the CLI keeps its own
//! login, and what a server answers never reaches an error or a log line.

use crate::db::Db;
use crate::engines::Engine;
use crate::runs::sidecar::{apply_claude_config_dir, resolve_sidecar, SidecarLaunch};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, State};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Env the sidecar reads its connectors from (only honoured in strict mode).
pub const CONNECTORS_ENV: &str = "DEVDY_CLAUDE_CONNECTORS";
/// A strict run has enabled connectors its account can't use; with an empty list:
/// a run that had some no longer does.
pub const UNAVAILABLE_EVENT: &str = "claude_connectors_unavailable";
/// The cached catalog changed (a refresh finished). No payload.
pub const CHANGED_EVENT: &str = "claude_connectors_changed";

const ERR_NOT_FOUND: &str = "connector_not_found";
const ERR_ACCESS_INVALID: &str = "connector_access_invalid";
const ERR_NOT_CONNECTED: &str = "connector_not_connected";
const ERR_REFRESH_FAILED: &str = "connector_refresh_failed";

/// The CLI's own login, used when no managed account exists.
const CLI_ACCOUNT_ID: &str = "";
const CLI_ACCOUNT_LABEL: &str = "Claude CLI";

/// The sidecar stops waiting after ~20s; this also covers the CLI's two starts.
const PROBE_TIMEOUT: Duration = Duration::from_secs(40);
const PROBE_CONCURRENCY: usize = 3;
/// The cache is refreshed in the background once it is older than this.
const MAX_AGE_HOURS: i64 = 24;
/// Automatic attempts (an account may keep failing) are at least this far apart.
const AUTO_GAP_SECS: i64 = 60 * 60;

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Off,
    Read,
    Full,
}

impl Access {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "off" => Some(Self::Off),
            "read" => Some(Self::Read),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    fn from_input(s: &str) -> Result<Self, String> {
        Self::parse(s).ok_or_else(|| ERR_ACCESS_INVALID.to_string())
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Read => "read",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ConnectorTool {
    pub name: String,
    pub read_only: bool,
    pub destructive: bool,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
pub struct ConnectorAccountStatus {
    pub account_id: String,
    pub label: String,
    pub status: String,
}

#[derive(Debug, Serialize)]
pub struct ClaudeConnector {
    pub id: String,
    pub name: String,
    pub access: Access,
    pub tools: Vec<ConnectorTool>,
    pub accounts: Vec<ConnectorAccountStatus>,
}

#[derive(Debug, Serialize)]
pub struct ClaudeConnectorList {
    pub connectors: Vec<ClaudeConnector>,
    pub refreshed_at: Option<String>,
    pub strict: bool,
}

#[derive(Debug, Serialize)]
pub struct ProjectConnector {
    pub id: String,
    pub name: String,
    pub default_access: Access,
    #[serde(rename = "override")]
    pub override_access: Option<Access>,
    pub accounts: Vec<ConnectorAccountStatus>,
    pub tools: Vec<ConnectorTool>,
}

/// One connector as the sidecar's `_devdy_connector_list` reports it.
#[derive(Debug, Deserialize, Clone)]
struct Found {
    id: String,
    name: String,
    url: String,
    status: String,
    #[serde(default)]
    tools: Vec<ConnectorTool>,
}

impl Found {
    fn is_valid(&self) -> bool {
        !self.id.is_empty() && !self.name.trim().is_empty() && self.url.starts_with("https://")
    }
}

/// A CLI status as stored, or None when it says nothing about the account:
/// still `pending`, or not loaded at all.
fn stored_status(cli: &str) -> Option<&'static str> {
    match cli {
        "connected" => Some("connected"),
        "needs-auth" => Some("needs-auth"),
        "failed" | "disabled" => Some("failed"),
        _ => None,
    }
}

fn db_err(e: sqlx::Error) -> String {
    e.to_string()
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

// ---- Reading the cache -----------------------------------------------------

/// `(id, label, config_dir)` of every account runs can use: the managed ones,
/// else the CLI's own login.
async fn accounts(db: &Db) -> Result<Vec<(String, String, Option<String>)>, String> {
    let rows: Vec<(String, String, String)> =
        sqlx::query_as("SELECT id, label, config_dir FROM claude_accounts ORDER BY created_at, id")
            .fetch_all(db)
            .await
            .map_err(db_err)?;
    if rows.is_empty() {
        return Ok(vec![(
            CLI_ACCOUNT_ID.into(),
            CLI_ACCOUNT_LABEL.into(),
            None,
        )]);
    }
    Ok(rows
        .into_iter()
        .map(|(id, label, dir)| (id, label, Some(dir)))
        .collect())
}

/// Per connector, the status on every current account (`unknown` when never seen).
async fn statuses(db: &Db) -> Result<impl Fn(&str) -> Vec<ConnectorAccountStatus>, String> {
    let accounts = accounts(db).await?;
    let known: HashMap<(String, String), String> = sqlx::query_as::<_, (String, String, String)>(
        "SELECT connector_id, account_id, status FROM claude_connector_accounts",
    )
    .fetch_all(db)
    .await
    .map_err(db_err)?
    .into_iter()
    .map(|(c, a, s)| ((c, a), s))
    .collect();
    Ok(move |connector: &str| {
        accounts
            .iter()
            .map(|(id, label, _)| ConnectorAccountStatus {
                account_id: id.clone(),
                label: label.clone(),
                status: known
                    .get(&(connector.to_string(), id.clone()))
                    .cloned()
                    .unwrap_or_else(|| "unknown".into()),
            })
            .collect()
    })
}

fn parse_tools(raw: &str) -> Vec<ConnectorTool> {
    serde_json::from_str(raw).unwrap_or_default()
}

/// Anything unreadable counts as off.
fn access_of(raw: &str) -> Access {
    Access::parse(raw).unwrap_or(Access::Off)
}

async fn list(db: &Db) -> Result<ClaudeConnectorList, String> {
    let accounts_of = statuses(db).await?;
    let rows = sqlx::query(
        "SELECT id, name, access, tools FROM claude_connectors ORDER BY name COLLATE NOCASE, id",
    )
    .fetch_all(db)
    .await
    .map_err(db_err)?;
    let refreshed_at =
        sqlx::query_scalar("SELECT MAX(refreshed_at) FROM claude_connector_refreshes")
            .fetch_one(db)
            .await
            .map_err(db_err)?;
    Ok(ClaudeConnectorList {
        connectors: rows
            .iter()
            .map(|r| {
                let id: String = r.get("id");
                ClaudeConnector {
                    accounts: accounts_of(&id),
                    id,
                    name: r.get("name"),
                    access: access_of(r.get("access")),
                    tools: parse_tools(r.get("tools")),
                }
            })
            .collect(),
        refreshed_at,
        strict: crate::commands::mcp::strict_mcp_config_enabled(db).await,
    })
}

async fn list_for_project(db: &Db, project_id: &str) -> Result<Vec<ProjectConnector>, String> {
    let accounts_of = statuses(db).await?;
    let rows = sqlx::query(
        "SELECT c.id, c.name, c.access, c.tools, p.access AS override \
         FROM claude_connectors c \
         LEFT JOIN project_claude_connectors p ON p.connector_id = c.id AND p.project_id = ? \
         ORDER BY c.name COLLATE NOCASE, c.id",
    )
    .bind(project_id)
    .fetch_all(db)
    .await
    .map_err(db_err)?;
    Ok(rows
        .iter()
        .map(|r| {
            let id: String = r.get("id");
            ProjectConnector {
                accounts: accounts_of(&id),
                id,
                name: r.get("name"),
                default_access: access_of(r.get("access")),
                override_access: r.get::<Option<&str>, _>("override").map(access_of),
                tools: parse_tools(r.get("tools")),
            }
        })
        .collect())
}

// ---- Changing levels -------------------------------------------------------

/// SQL condition: connector `c` is connected on a current account.
const CONNECTED: &str = "EXISTS (SELECT 1 FROM claude_connector_accounts a \
     WHERE a.connector_id = c.id AND a.status = 'connected' \
       AND (a.account_id IN (SELECT id FROM claude_accounts) \
            OR (a.account_id = '' AND NOT EXISTS (SELECT 1 FROM claude_accounts))))";

/// Refuse to raise a connector's level while no account is connected to it.
/// Lowering it always works.
async fn check_raise(
    db: &Db,
    id: &str,
    project_id: Option<&str>,
    access: Access,
) -> Result<(), String> {
    let row = sqlx::query(&format!(
        "SELECT COALESCE(p.access, c.access) AS level, {CONNECTED} AS connected \
         FROM claude_connectors c \
         LEFT JOIN project_claude_connectors p ON p.connector_id = c.id AND p.project_id = ? \
         WHERE c.id = ?"
    ))
    .bind(project_id)
    .bind(id)
    .fetch_optional(db)
    .await
    .map_err(db_err)?
    .ok_or(ERR_NOT_FOUND)?;
    if access > access_of(row.get("level")) && !row.get::<bool, _>("connected") {
        return Err(ERR_NOT_CONNECTED.into());
    }
    Ok(())
}

async fn set_access(db: &Db, id: &str, access: &str) -> Result<(), String> {
    let access = Access::from_input(access)?;
    check_raise(db, id, None, access).await?;
    sqlx::query("UPDATE claude_connectors SET access = ? WHERE id = ?")
        .bind(access.as_str())
        .bind(id)
        .execute(db)
        .await
        .map_err(db_err)?;
    Ok(())
}

/// Connected connectors only, except for `off`, which reaches every one: a
/// connector left on would come back to life once its account reconnects.
async fn set_all_access(db: &Db, access: &str) -> Result<(), String> {
    let access = Access::from_input(access)?;
    let scope = if access == Access::Off {
        "1"
    } else {
        CONNECTED
    };
    sqlx::query(&format!(
        "UPDATE claude_connectors AS c SET access = ? WHERE {scope}"
    ))
    .bind(access.as_str())
    .execute(db)
    .await
    .map_err(db_err)?;
    Ok(())
}

async fn set_project_access(
    db: &Db,
    project_id: &str,
    id: &str,
    access: Option<&str>,
) -> Result<(), String> {
    let Some(access) = access else {
        sqlx::query(
            "DELETE FROM project_claude_connectors WHERE project_id = ? AND connector_id = ?",
        )
        .bind(project_id)
        .bind(id)
        .execute(db)
        .await
        .map_err(db_err)?;
        return Ok(());
    };
    let access = Access::from_input(access)?;
    check_raise(db, id, Some(project_id), access).await?;
    sqlx::query(
        "INSERT INTO project_claude_connectors (project_id, connector_id, access) VALUES (?, ?, ?) \
         ON CONFLICT(project_id, connector_id) DO UPDATE SET access = excluded.access",
    )
    .bind(project_id)
    .bind(id)
    .bind(access.as_str())
    .execute(db)
    .await
    .map_err(db_err)?;
    Ok(())
}

// ---- Runs ------------------------------------------------------------------

/// The connectors a Claude run of `project_id` loads, as the sidecar's
/// [`CONNECTORS_ENV`] value; None when strict mode is off or none is enabled.
/// Part of the warm key: built in a stable order, without account status.
///
/// Connectors are passed whatever the cached status says (it may be stale); the
/// sidecar reports the real one. A failed read means no connector, never a
/// failed run.
pub async fn run_connectors(db: &Db, project_id: &str, strict: bool) -> Option<String> {
    if !strict {
        return None;
    }
    let rows = sqlx::query(
        "SELECT c.id, c.name, c.url, c.tools, COALESCE(p.access, c.access) AS level \
         FROM claude_connectors c \
         LEFT JOIN project_claude_connectors p ON p.connector_id = c.id AND p.project_id = ? \
         ORDER BY c.id",
    )
    .bind(project_id)
    .fetch_all(db)
    .await
    .inspect_err(|_| tracing::warn!(event = "claude_connectors_read_failed"))
    .ok()?;
    let enabled: Vec<Value> = rows
        .iter()
        .filter_map(|r| {
            let level = access_of(r.get("level"));
            if level == Access::Off {
                return None;
            }
            let (read, other): (Vec<_>, Vec<_>) = parse_tools(r.get("tools"))
                .into_iter()
                .partition(|t| t.read_only && !t.destructive);
            let names =
                |tools: Vec<ConnectorTool>| tools.into_iter().map(|t| t.name).collect::<Vec<_>>();
            Some(serde_json::json!({
                "id": r.get::<String, _>("id"),
                "name": r.get::<String, _>("name"),
                "url": r.get::<String, _>("url"),
                "access": level,
                "read_tools": names(read),
                "other_tools": names(other),
            }))
        })
        .collect();
    (!enabled.is_empty()).then(|| Value::Array(enabled).to_string())
}

/// Hand `connectors` to a run's sidecar. Without any, the variable is removed:
/// one inherited from Devdy's own environment must not enable a connector.
pub fn apply_connectors_env(cmd: &mut tokio::process::Command, connectors: Option<&str>) {
    match connectors {
        Some(c) => cmd.env(CONNECTORS_ENV, c),
        None => cmd.env_remove(CONNECTORS_ENV),
    };
}

/// `{ id, name, status, reason? }` of a run's `_devdy_connectors` line.
#[derive(Debug, Deserialize)]
struct RunStatus {
    id: String,
    name: String,
    status: String,
    /// Why Devdy left it out itself (status `skipped`).
    #[serde(default)]
    reason: Option<String>,
}

impl RunStatus {
    /// Why the run can't use it; None when it can, or may soon (`pending`).
    fn reason(&self) -> Option<&'static str> {
        match (self.status.as_str(), self.reason.as_deref()) {
            ("connected" | "pending", _) => None,
            ("skipped", Some("name_conflict")) => Some("name_conflict"),
            ("skipped", Some("guard_unavailable")) => Some("guard_unavailable"),
            // `missing`: the login has no claude.ai access, so the CLI dropped it.
            ("needs-auth" | "missing", _) => Some("not_connected"),
            _ => Some("failed"),
        }
    }
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
struct Unavailable {
    id: String,
    name: String,
    reason: &'static str,
}

/// What each run was last told it can't use (absent = nothing).
static REPORTED: Mutex<BTreeMap<String, Vec<Unavailable>>> = Mutex::new(BTreeMap::new());

/// The list to send for `run_id` given its new status, or None for nothing to
/// say. A connector that is connecting again keeps its last verdict.
fn next_report(
    reported: &mut BTreeMap<String, Vec<Unavailable>>,
    run_id: &str,
    seen: &[RunStatus],
) -> Option<Vec<Unavailable>> {
    let before = reported.remove(run_id).unwrap_or_default();
    let now: Vec<Unavailable> = seen
        .iter()
        .filter_map(|s| match s.reason() {
            Some(reason) => Some(Unavailable {
                id: s.id.clone(),
                name: s.name.clone(),
                reason,
            }),
            None if s.status == "pending" => before.iter().find(|u| u.id == s.id).cloned(),
            None => None,
        })
        .collect();
    if !now.is_empty() {
        reported.insert(run_id.to_string(), now.clone());
    }
    (!now.is_empty() || !before.is_empty()).then_some(now)
}

/// Record what a run saw on its account.
async fn record_run_status(db: &Db, account_id: &str, seen: &[RunStatus]) {
    for s in seen {
        let Some(status) = stored_status(&s.status) else {
            continue;
        };
        // Guarded like a refresh: the connector or the account may be gone.
        let _ = sqlx::query(
            "INSERT INTO claude_connector_accounts (connector_id, account_id, status, checked_at) \
             SELECT c.id, ?1, ?2, ?3 FROM claude_connectors c \
             WHERE c.id = ?4 AND (?1 = '' OR EXISTS (SELECT 1 FROM claude_accounts WHERE id = ?1)) \
             ON CONFLICT(connector_id, account_id) DO UPDATE \
             SET status = excluded.status, checked_at = excluded.checked_at",
        )
        .bind(account_id)
        .bind(status)
        .bind(now())
        .bind(&s.id)
        .execute(db)
        .await;
    }
}

/// A run reported how its connectors really are (`_devdy_connectors`).
pub async fn on_run_status(
    app: &AppHandle,
    db: &Db,
    run_id: &str,
    account_id: Option<&str>,
    line: &Value,
) {
    let seen: Vec<RunStatus> = line
        .get("connectors")
        .and_then(|c| serde_json::from_value(c.clone()).ok())
        .unwrap_or_default();
    let account_id = account_id.unwrap_or(CLI_ACCOUNT_ID);
    record_run_status(db, account_id, &seen).await;
    report(app, db, run_id, account_id, &seen).await;
}

/// A run goes on without any connector (all turned off, or strict mode is off):
/// what it was told before no longer holds.
pub async fn on_run_without(app: &AppHandle, db: &Db, run_id: &str) {
    report(app, db, run_id, CLI_ACCOUNT_ID, &[]).await;
}

async fn report(app: &AppHandle, db: &Db, run_id: &str, account_id: &str, seen: &[RunStatus]) {
    let next = next_report(
        &mut REPORTED.lock().unwrap_or_else(|e| e.into_inner()),
        run_id,
        seen,
    );
    let Some(unavailable) = next else { return };
    let label = sqlx::query_scalar::<_, String>("SELECT label FROM claude_accounts WHERE id = ?")
        .bind(account_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| CLI_ACCOUNT_LABEL.into());
    let _ = app.emit(
        UNAVAILABLE_EVENT,
        serde_json::json!({
            "run_id": run_id,
            "account_id": account_id,
            "account_label": label,
            "connectors": unavailable,
        }),
    );
}

// ---- Refreshing the cache --------------------------------------------------

/// Ask the CLI logged in at `config_dir` for its connectors, through the same
/// sidecar, node and claude a run uses. No model turn.
async fn probe(
    launch: SidecarLaunch,
    config_dir: Option<String>,
) -> Result<Vec<Found>, &'static str> {
    let cwd = std::env::temp_dir();
    let mut cmd = launch.command();
    cmd.current_dir(&cwd);
    apply_claude_config_dir(&mut cmd, config_dir.as_deref());
    apply_connectors_env(&mut cmd, None);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    crate::runs::sidecar::detach_sidecar_process_group(&mut cmd);
    cmd.kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|_| "spawn")?;
    let _proc = crate::procs::track(
        crate::procs::ProcSpec::new(crate::procs::ProcKind::Probe, "Connector check (claude)"),
        child.id(),
    );
    let answer = async {
        let mut stdin = child.stdin.take().ok_or("stdin")?;
        let stdout = child.stdout.take().ok_or("stdout")?;
        let req = serde_json::json!({ "type": "list_connectors", "options": { "cwd": cwd.to_string_lossy() } });
        stdin
            .write_all(format!("{req}\n").as_bytes())
            .await
            .map_err(|_| "write")?;
        stdin.flush().await.map_err(|_| "write")?;
        let mut lines = BufReader::new(stdout).lines();
        while let Some(line) = lines.next_line().await.map_err(|_| "read")? {
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match v.get("type").and_then(|t| t.as_str()) {
                Some("_devdy_connector_list") => {
                    let found: Vec<Found> = v
                        .get("connectors")
                        .and_then(|c| serde_json::from_value(c.clone()).ok())
                        .ok_or("malformed")?;
                    return Ok(found.into_iter().filter(Found::is_valid).collect());
                }
                Some("_devdy_error") => return Err("sidecar"),
                Some("_devdy_closed") => break,
                _ => {}
            }
        }
        Err("closed")
    };
    let result = tokio::time::timeout(PROBE_TIMEOUT, answer)
        .await
        .unwrap_or(Err("timeout"));
    // The CLI runs in the sidecar's group: take the whole group down.
    if let Some(pid) = child.id() {
        crate::runs::sidecar::kill_process_group(pid);
    }
    let _ = child.kill().await;
    result
}

/// Merge the tool lists several accounts report for one connector. A tool is
/// read-only only if every one says so. The stored list takes part too when some
/// account's say is missing.
fn merge_tools(into: &mut BTreeMap<String, ConnectorTool>, tools: &[ConnectorTool]) {
    for t in tools {
        into.entry(t.name.clone())
            .and_modify(|m| {
                m.read_only &= t.read_only;
                m.destructive |= t.destructive;
            })
            .or_insert_with(|| t.clone());
    }
}

/// Store the answers of a refresh (`None` = that account failed: its rows stay).
/// Levels are never touched, and a new connector starts off.
async fn store(db: &Db, answers: &[(String, Option<Vec<Found>>)]) -> Result<(), sqlx::Error> {
    let at = now();
    let mut tx = db.begin().await?;
    // Accounts deleted (or added, for the CLI's own login) while we were asking.
    let managed: HashSet<String> = sqlx::query_scalar("SELECT id FROM claude_accounts")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
    let is_current = |id: &str| {
        if id.is_empty() {
            managed.is_empty()
        } else {
            managed.contains(id)
        }
    };

    let mut tools: HashMap<&str, BTreeMap<String, ConnectorTool>> = HashMap::new();
    // Connectors some account gave no verdict on (still connecting).
    let mut undecided: HashSet<&str> = HashSet::new();
    // Whether every current account gave a non-empty list (an empty one may
    // just mean "signed out").
    let answered: HashSet<&str> = answers.iter().map(|(a, _)| a.as_str()).collect();
    let mut complete = managed.iter().all(|a| answered.contains(a.as_str()));
    for (account, found) in answers.iter().filter(|(a, _)| is_current(a)) {
        let Some(found) = found else {
            complete = false;
            continue;
        };
        sqlx::query("INSERT OR REPLACE INTO claude_connector_refreshes (account_id, refreshed_at) VALUES (?, ?)")
            .bind(account)
            .bind(&at)
            .execute(&mut *tx)
            .await?;
        if found.is_empty() {
            complete = false;
            sqlx::query("UPDATE claude_connector_accounts SET status = 'unknown', checked_at = ? WHERE account_id = ?")
                .bind(&at)
                .bind(account)
                .execute(&mut *tx)
                .await?;
            continue;
        }
        for f in found {
            sqlx::query(
                "INSERT INTO claude_connectors (id, name, url, updated_at) VALUES (?, ?, ?, ?) \
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, url = excluded.url, updated_at = excluded.updated_at",
            )
            .bind(&f.id)
            .bind(f.name.trim())
            .bind(&f.url)
            .bind(&at)
            .execute(&mut *tx)
            .await?;
            // No verdict (still connecting): keep what was known.
            let status = stored_status(&f.status);
            if status.is_none() {
                undecided.insert(&f.id);
            }
            sqlx::query(
                "INSERT INTO claude_connector_accounts (connector_id, account_id, status, checked_at) \
                 VALUES (?1, ?2, COALESCE(?3, 'unknown'), ?4) \
                 ON CONFLICT(connector_id, account_id) DO UPDATE \
                 SET status = COALESCE(?3, status), checked_at = ?4",
            )
            .bind(&f.id)
            .bind(account)
            .bind(status)
            .bind(&at)
            .execute(&mut *tx)
            .await?;
            if !f.tools.is_empty() {
                merge_tools(tools.entry(f.id.as_str()).or_default(), &f.tools);
            }
        }
        let ids = serde_json::json!(found.iter().map(|f| &f.id).collect::<Vec<_>>()).to_string();
        sqlx::query(
            "DELETE FROM claude_connector_accounts WHERE account_id = ? \
             AND connector_id NOT IN (SELECT value FROM json_each(?))",
        )
        .bind(account)
        .bind(ids)
        .execute(&mut *tx)
        .await?;
    }
    for (id, mut tools) in tools {
        if !complete || undecided.contains(id) {
            let stored: String =
                sqlx::query_scalar("SELECT tools FROM claude_connectors WHERE id = ?")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
            merge_tools(&mut tools, &parse_tools(&stored));
        }
        let json = serde_json::to_string(&tools.into_values().collect::<Vec<_>>())
            .unwrap_or_else(|_| "[]".into());
        sqlx::query("UPDATE claude_connectors SET tools = ? WHERE id = ?")
            .bind(json)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    // The CLI login's rows are stale once managed accounts exist.
    if !managed.is_empty() {
        for table in ["claude_connector_accounts", "claude_connector_refreshes"] {
            sqlx::query(&format!("DELETE FROM {table} WHERE account_id = ''"))
                .execute(&mut *tx)
                .await?;
        }
    }
    // A connector no account has any more goes away only if the user never chose
    // anything for it: one incomplete list must not cost them a choice.
    if complete {
        sqlx::query(
            "DELETE FROM claude_connectors WHERE access = 'off' \
             AND id NOT IN (SELECT connector_id FROM claude_connector_accounts) \
             AND id NOT IN (SELECT connector_id FROM project_claude_connectors)",
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

/// One refresh at a time; a second caller waits for it, then runs its own.
static REFRESHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Unix seconds of the last automatic attempt.
static LAST_AUTO: AtomicI64 = AtomicI64::new(0);

/// Ask every account and store the answers. An account that fails keeps its
/// rows; only all of them failing is an error.
async fn refresh(app: &AppHandle, db: &Db) -> Result<(), String> {
    let _one = REFRESHING.lock().await;
    let sidecar_path =
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = 'sidecar_path'")
            .fetch_optional(db)
            .await
            .map_err(db_err)?
            .unwrap_or_default();
    // A missing engine keeps its own `{ code, engine, message }`.
    let launch = resolve_sidecar(app, Engine::Claude, &sidecar_path)?;
    let mut answers: Vec<(String, Option<Vec<Found>>)> = Vec::new();
    for chunk in accounts(db).await?.chunks(PROBE_CONCURRENCY) {
        let mut set = tokio::task::JoinSet::new();
        for (id, _, dir) in chunk.iter().cloned() {
            let launch = launch.clone();
            set.spawn(async move {
                let found = probe(launch, dir).await;
                if let Err(kind) = &found {
                    tracing::info!(event = "claude_connector_probe_failed", kind);
                }
                (id, found.ok())
            });
        }
        while let Some(done) = set.join_next().await {
            answers.extend(done.ok());
        }
    }
    if answers.iter().all(|(_, found)| found.is_none()) {
        return Err(ERR_REFRESH_FAILED.into());
    }
    store(db, &answers)
        .await
        .map_err(|_| ERR_REFRESH_FAILED.to_string())?;
    let _ = app.emit(CHANGED_EVENT, ());
    Ok(())
}

/// Whether some current account was never asked, or too long ago.
async fn is_stale(db: &Db, now: chrono::DateTime<chrono::Utc>) -> bool {
    let Ok(accounts) = accounts(db).await else {
        return false;
    };
    let seen: HashMap<String, String> =
        sqlx::query_as("SELECT account_id, refreshed_at FROM claude_connector_refreshes")
            .fetch_all(db)
            .await
            .unwrap_or_default()
            .into_iter()
            .collect();
    accounts.iter().any(|(id, _, _)| {
        seen.get(id)
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .is_none_or(|at| now.signed_duration_since(at).num_hours() >= MAX_AGE_HOURS)
    })
}

/// Refresh in the background when the cache is empty or old. Returns at once:
/// neither a run nor a list ever waits for it.
pub fn refresh_if_stale(app: &AppHandle, db: &Db) {
    let (app, db) = (app.clone(), db.clone());
    tauri::async_runtime::spawn(async move {
        let now = chrono::Utc::now();
        if !is_stale(&db, now).await {
            return;
        }
        let last = LAST_AUTO.load(Ordering::SeqCst);
        if now.timestamp() - last < AUTO_GAP_SECS
            || LAST_AUTO
                .compare_exchange(last, now.timestamp(), Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }
        let _ = refresh(&app, &db).await;
    });
}

// ---- Commands --------------------------------------------------------------

#[tauri::command]
pub async fn list_claude_connectors(
    app: AppHandle,
    db: State<'_, Db>,
) -> Result<ClaudeConnectorList, String> {
    refresh_if_stale(&app, db.inner());
    list(db.inner()).await
}

#[tauri::command]
pub async fn refresh_claude_connectors(
    app: AppHandle,
    db: State<'_, Db>,
) -> Result<ClaudeConnectorList, String> {
    refresh(&app, db.inner()).await?;
    list(db.inner()).await
}

#[tauri::command]
pub async fn set_claude_connector_access(
    db: State<'_, Db>,
    id: String,
    access: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    set_access(db.inner(), &id, &access).await
}

#[tauri::command]
pub async fn set_all_claude_connectors_access(
    db: State<'_, Db>,
    access: String,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    set_all_access(db.inner(), &access).await
}

#[tauri::command]
pub async fn list_project_claude_connectors(
    app: AppHandle,
    db: State<'_, Db>,
    project_id: String,
) -> Result<Vec<ProjectConnector>, String> {
    refresh_if_stale(&app, db.inner());
    list_for_project(db.inner(), &project_id).await
}

#[tauri::command]
pub async fn set_project_claude_connector(
    db: State<'_, Db>,
    project_id: String,
    id: String,
    access: Option<String>,
) -> Result<(), String> {
    let _sync = crate::sync_freeze::shared().await?;
    set_project_access(db.inner(), &project_id, &id, access.as_deref()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for p in ["p1", "p2"] {
            sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES (?1, ?1, '/tmp/' || ?1, 'x')")
                .bind(p)
                .execute(&db)
                .await
                .unwrap();
        }
        db
    }

    async fn add_account(db: &Db, id: &str) {
        sqlx::query("INSERT INTO claude_accounts (id, label, config_dir, created_at) VALUES (?1, 'L-' || ?1, '/cfg/' || ?1, ?1)")
            .bind(id)
            .execute(db)
            .await
            .unwrap();
    }

    fn tool(name: &str, read_only: bool) -> ConnectorTool {
        ConnectorTool {
            name: name.into(),
            read_only,
            destructive: false,
        }
    }

    fn found(id: &str, status: &str) -> Found {
        Found {
            id: id.into(),
            name: format!("N {id}"),
            url: format!("https://example.test/{id}"),
            status: status.into(),
            tools: if status == "connected" {
                vec![tool("create", false), tool("read", true)]
            } else {
                vec![]
            },
        }
    }

    async fn store_one(db: &Db, account: &str, found: Vec<Found>) {
        store(db, &[(account.into(), Some(found))]).await.unwrap();
    }

    /// `{ id: access }` of what a run of `project` would load.
    async fn levels(db: &Db, project: &str) -> BTreeMap<String, String> {
        let Some(raw) = run_connectors(db, project, true).await else {
            return BTreeMap::new();
        };
        let list: Vec<Value> = serde_json::from_str(&raw).unwrap();
        list.iter()
            .map(|c| {
                (
                    c["id"].as_str().unwrap().into(),
                    c["access"].as_str().unwrap().into(),
                )
            })
            .collect()
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    async fn count(db: &Db, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table}"))
            .fetch_one(db)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn levels_start_off_and_a_project_overrides_the_default() {
        let db = db().await;
        store_one(
            &db,
            "",
            vec![found("a", "connected"), found("b", "connected")],
        )
        .await;
        assert_eq!(
            run_connectors(&db, "p1", true).await,
            None,
            "everything starts off"
        );

        set_access(&db, "a", "read").await.unwrap();
        set_project_access(&db, "p1", "a", Some("off"))
            .await
            .unwrap();
        set_project_access(&db, "p1", "b", Some("full"))
            .await
            .unwrap();
        assert_eq!(
            levels(&db, "p1").await,
            map(&[("b", "full")]),
            "`off` is an override too"
        );
        assert_eq!(
            levels(&db, "p2").await,
            map(&[("a", "read")]),
            "no row follows the default"
        );

        let listed = list_for_project(&db, "p1").await.unwrap();
        assert_eq!(listed[0].default_access, Access::Read);
        assert_eq!(listed[0].override_access, Some(Access::Off));
        assert_eq!(serde_json::to_value(&listed[0]).unwrap()["override"], "off");

        set_project_access(&db, "p1", "a", None).await.unwrap();
        assert_eq!(
            levels(&db, "p1").await,
            map(&[("a", "read"), ("b", "full")])
        );

        // A refresh never touches levels; a connector new to it is off.
        store_one(
            &db,
            "",
            vec![
                found("a", "connected"),
                found("b", "connected"),
                found("c", "connected"),
            ],
        )
        .await;
        assert_eq!(levels(&db, "p2").await, map(&[("a", "read")]));
    }

    #[tokio::test]
    async fn strict_off_passes_nothing() {
        let db = db().await;
        store_one(&db, "", vec![found("a", "connected")]).await;
        set_access(&db, "a", "full").await.unwrap();
        assert_eq!(run_connectors(&db, "p1", false).await, None);
    }

    #[tokio::test]
    async fn a_run_gets_only_tools_marked_read_only_as_read_tools() {
        let db = db().await;
        let mut f = found("a", "connected");
        f.tools.push(ConnectorTool {
            name: "odd".into(),
            read_only: true,
            destructive: true,
        });
        store_one(&db, "", vec![f]).await;
        set_access(&db, "a", "read").await.unwrap();
        let list: Value =
            serde_json::from_str(&run_connectors(&db, "p1", true).await.unwrap()).unwrap();
        assert_eq!(list[0]["read_tools"], serde_json::json!(["read"]));
        assert_eq!(list[0]["other_tools"], serde_json::json!(["create", "odd"]));
        assert_eq!(list[0]["name"], "N a");
    }

    #[tokio::test]
    async fn setters_validate_and_refuse_to_raise_a_disconnected_connector() {
        let db = db().await;
        store_one(
            &db,
            "",
            vec![found("a", "needs-auth"), found("b", "connected")],
        )
        .await;
        assert_eq!(
            set_access(&db, "a", "write").await.unwrap_err(),
            ERR_ACCESS_INVALID
        );
        assert_eq!(
            set_access(&db, "nope", "read").await.unwrap_err(),
            ERR_NOT_FOUND
        );
        assert_eq!(
            set_access(&db, "a", "read").await.unwrap_err(),
            ERR_NOT_CONNECTED
        );
        assert_eq!(
            set_project_access(&db, "p1", "a", Some("read"))
                .await
                .unwrap_err(),
            ERR_NOT_CONNECTED
        );
        set_access(&db, "a", "off").await.unwrap();

        // Lowering works after the connection is lost.
        set_access(&db, "b", "full").await.unwrap();
        store_one(
            &db,
            "",
            vec![found("a", "needs-auth"), found("b", "needs-auth")],
        )
        .await;
        set_access(&db, "b", "read").await.unwrap();
        assert_eq!(
            set_access(&db, "b", "full").await.unwrap_err(),
            ERR_NOT_CONNECTED
        );
        set_project_access(&db, "p1", "b", Some("off"))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn set_all_raises_connected_ones_and_turns_every_one_off() {
        let db = db().await;
        store_one(
            &db,
            "",
            vec![
                found("a", "connected"),
                found("b", "needs-auth"),
                found("c", "connected"),
            ],
        )
        .await;
        set_all_access(&db, "read").await.unwrap();
        assert_eq!(
            levels(&db, "p1").await,
            map(&[("a", "read"), ("c", "read")])
        );
        store_one(
            &db,
            "",
            vec![
                found("a", "connected"),
                found("b", "needs-auth"),
                found("c", "failed"),
            ],
        )
        .await;
        set_all_access(&db, "off").await.unwrap();
        assert!(levels(&db, "p1").await.is_empty());
        assert_eq!(
            set_all_access(&db, "x").await.unwrap_err(),
            ERR_ACCESS_INVALID
        );
    }

    #[tokio::test]
    async fn deleting_a_project_or_an_account_cleans_up() {
        let db = db().await;
        for a in ["acc1", "acc2"] {
            add_account(&db, a).await;
        }
        let both = || Some(vec![found("a", "connected")]);
        store(&db, &[("acc1".into(), both()), ("acc2".into(), both())])
            .await
            .unwrap();
        set_project_access(&db, "p1", "a", Some("read"))
            .await
            .unwrap();

        sqlx::query("DELETE FROM projects WHERE id = 'p1'")
            .execute(&db)
            .await
            .unwrap();
        assert_eq!(count(&db, "project_claude_connectors").await, 0);

        crate::commands::claude_accounts::delete_claude_account_inner(&db, "acc1")
            .await
            .unwrap();
        assert_eq!(count(&db, "claude_connector_accounts").await, 1);
        assert_eq!(count(&db, "claude_connector_refreshes").await, 1);

        // An answer arriving after its account was deleted leaves nothing behind.
        store(&db, &[("acc1".into(), both())]).await.unwrap();
        assert_eq!(count(&db, "claude_connector_accounts").await, 1);
        assert_eq!(count(&db, "claude_connectors").await, 1);
    }

    #[tokio::test]
    async fn a_failed_or_signed_out_account_never_loses_levels() {
        let db = db().await;
        for a in ["acc1", "acc2"] {
            add_account(&db, a).await;
        }
        store(
            &db,
            &[
                ("acc1".into(), Some(vec![found("a", "connected")])),
                (
                    "acc2".into(),
                    Some(vec![found("a", "needs-auth"), found("b", "connected")]),
                ),
            ],
        )
        .await
        .unwrap();
        set_access(&db, "b", "read").await.unwrap();

        // acc2 fails, then answers with nothing: `b` stays, with its level.
        for answer in [None, Some(vec![])] {
            store(
                &db,
                &[
                    ("acc1".into(), Some(vec![found("a", "connected")])),
                    ("acc2".into(), answer),
                ],
            )
            .await
            .unwrap();
            assert_eq!(levels(&db, "p1").await, map(&[("b", "read")]));
        }
        let status = |l: &ClaudeConnectorList, c: usize| {
            l.connectors[c]
                .accounts
                .iter()
                .map(|a| a.status.clone())
                .collect::<Vec<_>>()
        };
        let l = list(&db).await.unwrap();
        assert_eq!(status(&l, 0), ["connected", "unknown"]);
        assert_eq!(l.connectors[0].accounts[0].label, "L-acc1");

        // Everyone answers without it: no longer connected, but the choice stays.
        let a = || Some(vec![found("a", "connected")]);
        let both = [("acc1".to_string(), a()), ("acc2".to_string(), a())];
        store(&db, &both).await.unwrap();
        let l = list(&db).await.unwrap();
        assert_eq!(status(&l, 1), ["unknown", "unknown"]);
        assert_eq!(l.connectors[1].access, Access::Read);

        // A project's choice (even `off`) keeps it too.
        set_access(&db, "b", "off").await.unwrap();
        set_project_access(&db, "p1", "b", Some("off"))
            .await
            .unwrap();
        store(&db, &both).await.unwrap();
        assert_eq!(
            list_for_project(&db, "p1").await.unwrap()[1].override_access,
            Some(Access::Off)
        );

        // Never chosen: gone.
        set_project_access(&db, "p1", "b", None).await.unwrap();
        store(&db, &both).await.unwrap();
        assert_eq!(list(&db).await.unwrap().connectors.len(), 1);
    }

    /// While an account's say is missing, labels can only get stricter.
    #[tokio::test]
    async fn a_missing_answer_never_loosens_a_tool_label() {
        let db = db().await;
        for a in ["acc1", "acc2"] {
            add_account(&db, a).await;
        }
        let with = |read_only: bool| {
            let mut f = found("a", "connected");
            f.tools = vec![tool("read", read_only)];
            Some(vec![f])
        };
        let label = async |db: &Db| list(db).await.unwrap().connectors[0].tools.clone();
        store(
            &db,
            &[("acc1".into(), with(true)), ("acc2".into(), with(false))],
        )
        .await
        .unwrap();

        let missing = [None, Some(vec![]), Some(vec![found("a", "pending")])];
        for answer in missing {
            store(&db, &[("acc1".into(), with(true)), ("acc2".into(), answer)])
                .await
                .unwrap();
            assert_eq!(label(&db).await, [tool("read", false)]);
        }
        store(&db, &[("acc1".into(), with(true))]).await.unwrap();
        assert_eq!(
            label(&db).await,
            [tool("read", false)],
            "an account that was not asked"
        );

        store(
            &db,
            &[("acc1".into(), with(true)), ("acc2".into(), with(true))],
        )
        .await
        .unwrap();
        assert_eq!(
            label(&db).await,
            [tool("read", true)],
            "everyone agrees again"
        );
        store(&db, &[("acc1".into(), with(false)), ("acc2".into(), None)])
            .await
            .unwrap();
        assert_eq!(
            label(&db).await,
            [tool("read", false)],
            "stricter applies at once"
        );
    }

    #[tokio::test]
    async fn a_tool_is_read_only_only_if_every_account_agrees_and_pending_keeps_the_status() {
        let db = db().await;
        for a in ["acc1", "acc2"] {
            add_account(&db, a).await;
        }
        let mut other = found("a", "connected");
        other.tools = vec![tool("read", false), tool("guide", true)];
        store(
            &db,
            &[
                ("acc1".into(), Some(vec![found("a", "connected")])),
                ("acc2".into(), Some(vec![other])),
            ],
        )
        .await
        .unwrap();
        let expected = vec![
            tool("create", false),
            tool("guide", true),
            tool("read", false),
        ];
        assert_eq!(list(&db).await.unwrap().connectors[0].tools, expected);

        store_one(&db, "acc1", vec![found("a", "pending")]).await;
        let l = list(&db).await.unwrap();
        assert_eq!(l.connectors[0].accounts[0].status, "connected");
        assert_eq!(
            l.connectors[0].tools, expected,
            "no tool list: the known one stays"
        );
    }

    #[tokio::test]
    async fn a_run_updates_the_cached_status() {
        let db = db().await;
        add_account(&db, "acc1").await;
        store_one(
            &db,
            "acc1",
            vec![
                found("a", "connected"),
                found("b", "connected"),
                found("c", "needs-auth"),
                found("d", "connected"),
            ],
        )
        .await;
        let seen = |id: &str, status: &str| run_status(id, status, None);
        record_run_status(
            &db,
            "acc1",
            &[
                seen("a", "needs-auth"),
                seen("b", "pending"),
                seen("c", "connected"),
                seen("d", "missing"),
                seen("gone", "failed"),
            ],
        )
        .await;
        let l = list(&db).await.unwrap();
        let status: Vec<_> = l
            .connectors
            .iter()
            .map(|c| c.accounts[0].status.as_str())
            .collect();
        assert_eq!(
            status,
            ["needs-auth", "connected", "connected", "connected"]
        );
    }

    fn run_status(id: &str, status: &str, reason: Option<&str>) -> RunStatus {
        RunStatus {
            id: id.into(),
            name: format!("N {id}"),
            status: status.into(),
            reason: reason.map(Into::into),
        }
    }

    #[test]
    fn a_run_is_told_why_each_connector_is_unusable() {
        let seen = [
            run_status("ok", "connected", None),
            run_status("slow", "pending", None),
            run_status("auth", "needs-auth", None),
            run_status("gone", "missing", None),
            run_status("down", "failed", None),
            run_status("off", "disabled", None),
            run_status("twin", "skipped", Some("name_conflict")),
            run_status("guard", "skipped", Some("guard_unavailable")),
            run_status("odd", "skipped", Some("anything else")),
        ];
        let out = next_report(&mut BTreeMap::new(), "r", &seen).unwrap();
        let got: Vec<_> = out.iter().map(|u| (u.id.as_str(), u.reason)).collect();
        assert_eq!(
            got,
            [
                ("auth", "not_connected"),
                ("gone", "not_connected"),
                ("down", "failed"),
                ("off", "failed"),
                ("twin", "name_conflict"),
                ("guard", "guard_unavailable"),
                ("odd", "failed"),
            ],
        );
        assert_eq!(
            serde_json::to_value(&out[0]).unwrap(),
            serde_json::json!({ "id": "auth", "name": "N auth", "reason": "not_connected" }),
        );
    }

    #[test]
    fn a_run_that_recovers_is_told_once_with_an_empty_list() {
        let mut reported = BTreeMap::new();
        let mut next = |run: &str, status: &str| {
            next_report(&mut reported, run, &[run_status("a", status, None)])
                .map(|l| l.iter().map(|u| u.reason).collect::<Vec<_>>())
        };
        assert_eq!(next("r1", "connected"), None, "nothing was ever wrong");
        assert_eq!(next("r1", "needs-auth"), Some(vec!["not_connected"]));
        assert_eq!(
            next("r2", "connected"),
            None,
            "another run has its own state"
        );
        assert_eq!(
            next("r1", "pending"),
            Some(vec!["not_connected"]),
            "connecting again is not recovered yet"
        );
        assert_eq!(next("r1", "connected"), Some(vec![]));
        assert_eq!(next("r1", "connected"), None);

        // Every connector turned off before the run goes on.
        next_report(&mut reported, "r1", &[run_status("a", "failed", None)]);
        assert_eq!(next_report(&mut reported, "r1", &[]), Some(vec![]));
        assert!(reported.is_empty());
    }

    #[tokio::test]
    async fn staleness_is_per_account() {
        let db = db().await;
        let now = chrono::Utc::now();
        assert!(is_stale(&db, now).await, "never asked");
        store_one(&db, "", vec![]).await;
        assert!(!is_stale(&db, now).await);
        assert!(is_stale(&db, now + chrono::Duration::hours(25)).await);
        add_account(&db, "acc1").await;
        assert!(is_stale(&db, now).await, "a new account was never asked");
    }

    #[test]
    fn a_leftover_env_never_reaches_a_sidecar() {
        let mut cmd = tokio::process::Command::new("true");
        apply_connectors_env(&mut cmd, None);
        let removed = cmd
            .as_std()
            .get_envs()
            .any(|(k, v)| k == CONNECTORS_ENV && v.is_none());
        assert!(removed);
    }

    /// Remote Control can't change connector levels: no action and no setting.
    #[test]
    fn the_web_has_no_connector_write() {
        assert!(crate::remote::command::ALLOW_LIST
            .iter()
            .all(|a| !a.contains("connector")));
        assert!(crate::remote::app_settings::KEYS
            .iter()
            .all(|k| !k.contains("connector")));
    }
}
