//! Settings Mirror (host feature [`FEATURE_SETTINGS_MIRROR`]):
//! read the desktop's account list and core run-defaults, and let the web
//! settings screen change the four switches that do not need local context.
//!
//! Security invariants:
//! - Absolutely no tokens, PATs, refresh tokens, OAuth secrets or Keychain
//!   values are included. Only labels / display names / is_default flags.
//! - All write actions are gated on `data && multi_run` (same as project admin).
//! - Every accepted write is audited and charged to the mutating rate budget.
//!
//! [`FEATURE_SETTINGS_MIRROR`]: crate::remote::protocol::FEATURE_SETTINGS_MIRROR

use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, StreamPayload};

/// The seven actions exposed by this module.
pub const ACTIONS: [&str; 7] = [
    "settings_snapshot",
    "settings_set_default_engine",
    "settings_set_engine_model",
    "settings_set_default_claude_account",
    "settings_set_claude_auto_balance",
    "settings_set_default_codex_account",
    "settings_set_codex_auto_balance",
];

pub fn is_action(action: &str) -> bool {
    ACTIONS.contains(&action)
}

/// All settings-mirror actions need `data && multi_run`: they are Host-wide,
/// never scoped to one run.
pub fn permitted(action: &str, data: bool, multi_run: bool) -> bool {
    !is_action(action) || (data && multi_run)
}

// ---- Wire types (labels / counts only — no secrets) ------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccountInfo {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClaudeAccountInfo {
    pub id: String,
    pub label: String,
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CodexAccountInfo {
    pub id: String,
    pub label: String,
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_pct: Option<f64>,
    /// `unknown` | `ready` | `needs_login` | `error`.
    #[serde(default = "unknown_status")]
    pub status: String,
    /// The ChatGPT login's email, once known. Never the home path or a token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// `plus` | `pro` | `team` | … as codex reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

fn unknown_status() -> String {
    "unknown".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CountSummary {
    pub count: i64,
}

/// A Slack workspace Devdy has a token for. The token stays on the Host, as do
/// adding, testing and deleting one.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SlackAccountInfo {
    pub id: String,
    pub team_name: String,
    /// Empty until verified.
    pub host: String,
    pub verified: bool,
}

/// The Inbox API (Chrome extension endpoint) switch. The bearer token and the
/// listening port stay on the Host.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InboxSummary {
    pub enabled: bool,
}

/// Settings → Backup is a desktop-only file export / import, so it has no
/// state in the snapshot; the web section only points at the desktop.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SettingsSnapshot {
    pub github_accounts: Vec<AccountInfo>,
    pub gitlab_accounts: Vec<AccountInfo>,
    pub aws_accounts: Vec<AccountInfo>,
    pub azure_accounts: Vec<AccountInfo>,
    /// Cloudflare accounts (label only). There is no app-wide default: a
    /// project picks its own, so `is_default` is always false (as AWS).
    #[serde(default)]
    pub cloudflare_accounts: Vec<AccountInfo>,
    pub google_accounts: Vec<AccountInfo>,
    pub claude_accounts: Vec<ClaudeAccountInfo>,
    pub claude_auto_balance: bool,
    pub codex_accounts: Vec<CodexAccountInfo>,
    pub codex_auto_balance: bool,
    pub default_engine: String,
    pub claude_model: String,
    pub codex_model: String,
    pub inbox: InboxSummary,
    pub slack_customers: CountSummary,
    /// Oldest first ([`FEATURE_SLACK_ACCOUNTS`](crate::remote::protocol::FEATURE_SLACK_ACCOUNTS)).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slack_accounts: Vec<SlackAccountInfo>,
}

// ---- Snapshot builder -------------------------------------------------------

async fn build_snapshot(ctx: &HandlerCtx) -> Result<SettingsSnapshot, String> {
    let db = &ctx.db;

    // GitHub accounts — no global default, no PAT exposed.
    let github_accounts =
        sqlx::query("SELECT id, label, username FROM github_accounts ORDER BY label")
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|r| AccountInfo {
                id: r.get("id"),
                label: r.get("label"),
                detail: r
                    .get::<Option<String>, _>("username")
                    .filter(|v| !v.is_empty()),
                is_default: false,
            })
            .collect();

    // GitLab accounts — no global default, no PAT exposed.
    let gitlab_accounts =
        sqlx::query("SELECT id, label, username, host FROM gitlab_accounts ORDER BY label")
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|r| {
                let username: Option<String> = r.get("username");
                let host: Option<String> = r.get("host");
                let detail = match (
                    username.filter(|v| !v.is_empty()),
                    host.filter(|v| !v.is_empty()),
                ) {
                    (Some(u), Some(h)) => Some(format!("{u}@{h}")),
                    (Some(u), None) => Some(u),
                    (None, Some(h)) => Some(h),
                    (None, None) => None,
                };
                AccountInfo {
                    id: r.get("id"),
                    label: r.get("label"),
                    detail,
                    is_default: false,
                }
            })
            .collect();

    // AWS / Azure accounts — no credentials exposed. Neither has a global
    // default: the default is per project (`projects.aws_account_id` /
    // `projects.azure_account_id`), so `is_default` is always false here.
    let aws_accounts = cloud_account_infos(db, "aws_accounts").await?;
    let azure_accounts = cloud_account_infos(db, "azure_accounts").await?;

    // Cloudflare accounts — label only: no session, signed-in email, scopes or
    // Cloudflare account id. No `is_default` column (the default is per project).
    let cloudflare_accounts =
        sqlx::query("SELECT id, label FROM cloudflare_accounts ORDER BY label")
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|r| AccountInfo {
                id: r.get("id"),
                label: r.get("label"),
                detail: None,
                is_default: false,
            })
            .collect();

    // Google accounts — no OAuth token exposed; the email only where the
    // labels alone cannot tell two accounts apart (see `google_details`).
    let google_rows: Vec<(String, String, String, bool)> =
        sqlx::query("SELECT id, label, email, is_default FROM google_accounts ORDER BY label")
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|r| {
                (
                    r.get("id"),
                    r.get("label"),
                    r.get("email"),
                    r.get::<i64, _>("is_default") != 0,
                )
            })
            .collect();
    let google_accounts = google_details(google_rows);

    // Claude accounts — no config dir, no auth token; usage_pct from stats.
    let claude_rows =
        sqlx::query("SELECT id, label, is_default FROM claude_accounts ORDER BY label")
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?;

    let mut claude_accounts = Vec::with_capacity(claude_rows.len());
    for row in claude_rows {
        let id: String = row.get("id");
        let usage_pct = crate::commands::stats::claude_display_percent(db, &id).await;
        claude_accounts.push(ClaudeAccountInfo {
            id,
            label: row.get("label"),
            is_default: row.get::<i64, _>("is_default") != 0,
            usage_pct,
        });
    }

    let codex_accounts = codex_account_infos(db).await?;

    // Core run-default settings.
    let setting = |key: &'static str| {
        let db = db.clone();
        async move {
            crate::remote::get_setting(&db, key)
                .await
                .unwrap_or_default()
        }
    };

    let default_engine = {
        let v = setting("default_engine").await;
        if v.trim().is_empty() {
            "claude".to_string()
        } else {
            v
        }
    };
    let claude_model = setting("claude_model").await;
    let codex_model = setting("codex_model").await;
    let claude_auto_balance = setting("claude_auto_balance").await.trim() != "false";
    let codex_auto_balance = setting("codex_auto_balance").await.trim() != "false";

    let inbox_enabled = crate::inbox_api::load_enabled(db).await;

    // Slack customers: count of configured customers.
    let slack_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM slack_customers")
        .fetch_one(db)
        .await
        .unwrap_or(0);

    let slack_accounts = crate::slack_threads::accounts::list_rows(db)
        .await
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|a| SlackAccountInfo {
            id: a.id,
            team_name: a.team_name,
            host: a.host,
            verified: a.verified,
        })
        .collect();

    Ok(SettingsSnapshot {
        github_accounts,
        gitlab_accounts,
        aws_accounts,
        azure_accounts,
        cloudflare_accounts,
        google_accounts,
        claude_accounts,
        claude_auto_balance,
        codex_accounts,
        codex_auto_balance,
        default_engine,
        claude_model,
        codex_model,
        inbox: InboxSummary {
            enabled: inbox_enabled,
        },
        slack_customers: CountSummary { count: slack_count },
        slack_accounts,
    })
}

/// Cloud (AWS / Azure) accounts for the snapshot: id and label only. These
/// tables have no `is_default` column — a default exists only per project — so
/// every entry reports `is_default: false`.
async fn cloud_account_infos(
    db: &sqlx::SqlitePool,
    table: &'static str,
) -> Result<Vec<AccountInfo>, String> {
    debug_assert!(matches!(table, "aws_accounts" | "azure_accounts"));
    Ok(
        sqlx::query(&format!("SELECT id, label FROM {table} ORDER BY label"))
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|r| AccountInfo {
                id: r.get("id"),
                label: r.get("label"),
                detail: None,
                is_default: false,
            })
            .collect(),
    )
}

/// Codex accounts for the snapshot: label, default, usage, status, email and
/// plan — never the home path or anything from `auth.json`.
async fn codex_account_infos(db: &sqlx::SqlitePool) -> Result<Vec<CodexAccountInfo>, String> {
    let rows = sqlx::query(
        "SELECT id, label, is_default, status, email, plan_type FROM codex_accounts ORDER BY label",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.get("id");
        let usage_pct = codex_display_percent(db, &id).await;
        out.push(CodexAccountInfo {
            id,
            label: row.get("label"),
            is_default: row.get::<i64, _>("is_default") != 0,
            usage_pct,
            status: row.get("status"),
            email: row.get("email"),
            plan: row.get("plan_type"),
        });
    }
    Ok(out)
}

/// Codex account plan-usage percent for the snapshot (like `claude_display_percent` in stats.rs,
/// but reading from `codex_plan_usage_key`). Returns `None` when no snapshot exists or the
/// source is not a real plan snapshot.
async fn codex_display_percent(db: &sqlx::SqlitePool, account_id: &str) -> Option<f64> {
    use crate::commands::codex_accounts::codex_plan_usage_key;
    use crate::commands::stats::{budget_status, BudgetStatus};
    let key = codex_plan_usage_key(Some(account_id));
    let status: BudgetStatus = budget_status(db, &key).await;
    (status.source == "plan").then_some(status.percent as f64)
}

/// Google rows (`id`, `label`, `email`, `is_default`) as snapshot entries.
/// GitHub / GitLab keep their username / host as `detail` (that is how the
/// same label on two hosts is told apart, and it is public anyway); a Google
/// email is personal, so it goes out only when another Google account has the
/// same label (compared case-insensitively) and it says something the label
/// does not.
fn google_details(rows: Vec<(String, String, String, bool)>) -> Vec<AccountInfo> {
    let label_key = |l: &str| l.trim().to_lowercase();
    let mut seen = std::collections::HashMap::<String, usize>::new();
    for (_, label, _, _) in &rows {
        *seen.entry(label_key(label)).or_default() += 1;
    }
    rows.into_iter()
        .map(|(id, label, email, is_default)| {
            let ambiguous = seen.get(&label_key(&label)).copied().unwrap_or(0) > 1;
            let says_more = !email.trim().is_empty() && label_key(&email) != label_key(&label);
            AccountInfo {
                id,
                detail: (ambiguous && says_more).then_some(email),
                label,
                is_default,
            }
        })
        .collect()
}

// ---- Handlers ---------------------------------------------------------------

pub async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "settings_snapshot" => handle_snapshot(ctx, cmd).await,
        "settings_set_default_engine" => handle_set_default_engine(ctx, cmd).await,
        "settings_set_engine_model" => handle_set_engine_model(ctx, cmd).await,
        "settings_set_default_claude_account" => handle_set_default_claude_account(ctx, cmd).await,
        "settings_set_claude_auto_balance" => handle_set_claude_auto_balance(ctx, cmd).await,
        "settings_set_default_codex_account" => handle_set_default_codex_account(ctx, cmd).await,
        "settings_set_codex_auto_balance" => handle_set_codex_auto_balance(ctx, cmd).await,
        _ => reject(ctx, &cmd.action, None, RejectReason::NotAllowed).await,
    }
}

async fn handle_snapshot(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "settings_snapshot";
    match build_snapshot(ctx).await {
        Ok(snapshot) => {
            accept(ctx, action, None, None).await;
            send_payload(ctx, StreamPayload::SettingsSnapshot(Box::new(snapshot))).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_settings_snapshot_failed", error = %e);
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        }
    }
}

const ENGINES: [&str; 2] = ["claude", "codex"];

async fn handle_set_default_engine(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "settings_set_default_engine";
    let engine = cmd.engine.as_deref().unwrap_or("").trim();
    if !ENGINES.contains(&engine) {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some("invalid_engine")).await;
        return;
    }
    match crate::commands::settings::set_setting(&ctx.db, "default_engine", engine).await {
        Ok(()) => {
            crate::remote::live_lists::emit_setting_changed(&ctx.app, "default_engine");
            accept(ctx, action, None, None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_set_default_engine_failed", error = %e);
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        }
    }
}

async fn handle_set_engine_model(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "settings_set_engine_model";
    let engine = cmd.engine.as_deref().unwrap_or("").trim();
    if !ENGINES.contains(&engine) {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some("invalid_engine")).await;
        return;
    }
    let model = cmd.model.as_deref().unwrap_or("").trim();
    if !model.is_empty() && !crate::remote::is_model_id(model) {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some("model_rejected")).await;
        return;
    }
    let key = if engine == "codex" {
        "codex_model"
    } else {
        "claude_model"
    };
    match crate::commands::settings::set_setting(&ctx.db, key, model).await {
        Ok(()) => {
            crate::remote::live_lists::emit_setting_changed(&ctx.app, key);
            accept(ctx, action, None, None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_set_engine_model_failed", error = %e);
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        }
    }
}

async fn handle_set_default_claude_account(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "settings_set_default_claude_account";
    let Some(account_id) = cmd.item_id.as_deref().filter(|s| !s.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    // The same path as the desktop command (it releases warm sidecars).
    match crate::commands::claude_accounts::switch_default_claude_account(&ctx.db, account_id).await
    {
        Ok(()) => {
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            accept(ctx, action, None, None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_set_default_claude_account_failed", error = %e);
            let code = if e.contains("not found") || e.contains("no rows") {
                "not_found"
            } else {
                RejectReason::Malformed.as_str()
            };
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(code)).await;
        }
    }
}

async fn handle_set_claude_auto_balance(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "settings_set_claude_auto_balance";
    let Some(enabled) = cmd.enabled else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    let value = if enabled { "true" } else { "false" };
    match crate::commands::settings::set_setting(&ctx.db, "claude_auto_balance", value).await {
        Ok(()) => {
            crate::remote::live_lists::emit_setting_changed(&ctx.app, "claude_auto_balance");
            accept(ctx, action, None, None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_set_claude_auto_balance_failed", error = %e);
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        }
    }
}

async fn handle_set_default_codex_account(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "settings_set_default_codex_account";
    let Some(account_id) = cmd.item_id.as_deref().filter(|s| !s.trim().is_empty()) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    match crate::commands::codex_accounts::switch_default_codex_account(&ctx.db, account_id).await {
        Ok(()) => {
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            accept(ctx, action, None, None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_set_default_codex_account_failed", error = %e);
            let code = if e.contains("not found") || e.contains("no rows") {
                "not_found"
            } else {
                RejectReason::Malformed.as_str()
            };
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(code)).await;
        }
    }
}

async fn handle_set_codex_auto_balance(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "settings_set_codex_auto_balance";
    let Some(enabled) = cmd.enabled else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    let value = if enabled { "true" } else { "false" };
    match crate::commands::settings::set_setting(&ctx.db, "codex_auto_balance", value).await {
        Ok(()) => {
            crate::remote::live_lists::emit_setting_changed(&ctx.app, "codex_auto_balance");
            accept(ctx, action, None, None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_set_codex_auto_balance_failed", error = %e);
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        }
    }
}

// ---- Tests ------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cloud_accounts_list_without_a_global_default() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        // The old query selected a non-existent `azure_accounts.is_default`.
        assert!(
            sqlx::query("SELECT id, label, is_default FROM azure_accounts")
                .fetch_all(&db)
                .await
                .is_err()
        );
        sqlx::query(
            "INSERT INTO azure_accounts (id, label, created_at) VALUES ('z2', 'Prod', 'c'), ('z1', 'Dev', 'c')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO aws_accounts (id, label, auth_method, region, created_at) VALUES ('a1', 'Main', 'keys', 'us-east-1', 'c')")
            .execute(&db)
            .await
            .unwrap();
        let azure = cloud_account_infos(&db, "azure_accounts").await.unwrap();
        assert_eq!(
            azure.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
            ["z1", "z2"]
        );
        assert!(azure.iter().all(|a| !a.is_default && a.detail.is_none()));
        let aws = cloud_account_infos(&db, "aws_accounts").await.unwrap();
        assert_eq!(
            (aws.len(), aws[0].label.as_str(), aws[0].is_default),
            (1, "Main", false)
        );
    }

    #[tokio::test]
    async fn codex_accounts_carry_status_email_and_plan_but_no_home() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO codex_accounts (id, label, codex_home, email, plan_type, status, is_default, created_at) \
             VALUES ('cx1', 'Work', '/secret/home', 'me@x.y', 'pro', 'ready', 1, 'c'), \
                    ('cx2', 'New', '/secret/new', NULL, NULL, 'unknown', 0, 'c')",
        )
        .execute(&db)
        .await
        .unwrap();
        let infos = codex_account_infos(&db).await.unwrap();
        assert_eq!(infos[0].label, "New");
        assert_eq!(
            (infos[0].status.as_str(), infos[0].email.as_deref()),
            ("unknown", None)
        );
        assert_eq!(
            (
                infos[1].status.as_str(),
                infos[1].email.as_deref(),
                infos[1].plan.as_deref(),
                infos[1].is_default
            ),
            ("ready", Some("me@x.y"), Some("pro"), true)
        );
        let json = serde_json::to_string(&infos).unwrap();
        assert!(!json.contains("/secret"), "{json}");
        // An older Host's entry (no status) still parses.
        let old: CodexAccountInfo =
            serde_json::from_str(r#"{"id":"a","label":"A","is_default":false}"#).unwrap();
        assert_eq!(old.status, "unknown");
    }

    #[test]
    fn all_actions_in_the_const() {
        for a in ACTIONS {
            assert!(is_action(a), "{a} must be in ACTIONS");
        }
    }

    #[test]
    fn permitted_requires_data_and_multi_run() {
        for a in ACTIONS {
            assert!(!permitted(a, false, true), "{a}: data=false must deny");
            assert!(!permitted(a, true, false), "{a}: multi_run=false must deny");
            assert!(!permitted(a, false, false), "{a}: both false must deny");
            assert!(permitted(a, true, true), "{a}: both true must pass");
        }
        // Non-settings-mirror actions are always permitted.
        assert!(permitted("start_run", false, false));
        assert!(permitted("list_runs", false, false));
    }

    #[test]
    fn snapshot_contains_no_secret_field_names() {
        // Serialize a bare snapshot and check that none of the forbidden key
        // names appear anywhere in the JSON.
        let snap = SettingsSnapshot {
            github_accounts: vec![AccountInfo {
                id: "g1".into(),
                label: "GitHub".into(),
                detail: Some("user".into()),
                is_default: false,
            }],
            gitlab_accounts: vec![],
            aws_accounts: vec![],
            azure_accounts: vec![],
            cloudflare_accounts: vec![],
            google_accounts: vec![],
            claude_accounts: vec![ClaudeAccountInfo {
                id: "c1".into(),
                label: "Claude".into(),
                is_default: true,
                usage_pct: Some(42.0),
            }],
            claude_auto_balance: true,
            codex_accounts: vec![],
            codex_auto_balance: true,
            default_engine: "claude".into(),
            claude_model: "claude-sonnet-5-5".into(),
            codex_model: "".into(),
            inbox: InboxSummary { enabled: false },
            slack_customers: CountSummary { count: 1 },
            slack_accounts: vec![SlackAccountInfo {
                id: "s1".into(),
                team_name: "Acme".into(),
                host: "acme.slack.com".into(),
                verified: true,
            }],
        };
        let json = serde_json::to_string(&snap).unwrap();
        // None of the secret-adjacent field names should appear.
        for forbidden in [
            "token",
            "secret",
            "pat",
            "refresh",
            "access_key",
            "config_dir",
            "auth_method",
            "api_provider",
            "keychain",
            "password",
            "credential",
            "private_key",
        ] {
            assert!(
                !json.to_lowercase().contains(forbidden),
                "snapshot JSON must not contain '{forbidden}'"
            );
        }
    }

    #[test]
    fn engine_validation() {
        // is_model_id: empty allowed (engine default), valid characters pass.
        assert!(crate::remote::is_model_id(""), "empty = engine default");
        assert!(crate::remote::is_model_id("claude-sonnet-5-5"));
        assert!(crate::remote::is_model_id("gpt-5-codex"));
        // Reject shell-special characters (space, semicolon, ampersand, etc.).
        assert!(!crate::remote::is_model_id("model;rm -rf"));
        assert!(!crate::remote::is_model_id("model&evil"));
        assert!(!crate::remote::is_model_id(&"x".repeat(65)));
    }

    #[test]
    fn snapshot_wire_round_trip() {
        let original = SettingsSnapshot {
            github_accounts: vec![],
            gitlab_accounts: vec![],
            aws_accounts: vec![AccountInfo {
                id: "a1".into(),
                label: "prod".into(),
                detail: None,
                is_default: false,
            }],
            azure_accounts: vec![],
            cloudflare_accounts: vec![],
            google_accounts: vec![AccountInfo {
                id: "go1".into(),
                label: "Work".into(),
                detail: Some("work@example.com".into()),
                is_default: true,
            }],
            claude_accounts: vec![],
            claude_auto_balance: false,
            codex_accounts: vec![CodexAccountInfo {
                id: "cx1".into(),
                label: "ChatGPT".into(),
                is_default: true,
                usage_pct: Some(30.0),
                status: "ready".into(),
                email: Some("me@example.com".into()),
                plan: Some("plus".into()),
            }],
            codex_auto_balance: false,
            default_engine: "codex".into(),
            claude_model: "".into(),
            codex_model: "gpt-5-codex".into(),
            inbox: InboxSummary { enabled: true },
            slack_customers: CountSummary { count: 7 },
            slack_accounts: vec![SlackAccountInfo {
                id: "s1".into(),
                team_name: "Acme".into(),
                host: "acme.slack.com".into(),
                verified: true,
            }],
        };
        let json = serde_json::to_string(&original).unwrap();
        let decoded: SettingsSnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(original, decoded);
    }

    /// The exact frame the web parses (`src/controller/protocol.ts`
    /// `parseSettingsSnapshot`); the same JSON is pinned in
    /// `src/lib/__tests__/remoteWireContracts.test.mjs`.
    #[test]
    fn snapshot_stream_payload_wire_shape() {
        let payload = StreamPayload::SettingsSnapshot(Box::new(SettingsSnapshot {
            github_accounts: vec![AccountInfo {
                id: "gh1".into(),
                label: "Work".into(),
                detail: Some("octocat".into()),
                is_default: false,
            }],
            gitlab_accounts: vec![],
            aws_accounts: vec![AccountInfo {
                id: "a1".into(),
                label: "prod".into(),
                detail: None,
                is_default: false,
            }],
            azure_accounts: vec![],
            cloudflare_accounts: vec![AccountInfo {
                id: "cf1".into(),
                label: "edge".into(),
                detail: None,
                is_default: false,
            }],
            google_accounts: vec![],
            claude_accounts: vec![
                ClaudeAccountInfo {
                    id: "c1".into(),
                    label: "Personal".into(),
                    is_default: true,
                    usage_pct: Some(42.5),
                },
                ClaudeAccountInfo {
                    id: "c2".into(),
                    label: "Team".into(),
                    is_default: false,
                    usage_pct: None,
                },
            ],
            claude_auto_balance: true,
            codex_accounts: vec![CodexAccountInfo {
                id: "cx1".into(),
                label: "ChatGPT".into(),
                is_default: true,
                usage_pct: Some(30.0),
                status: "needs_login".into(),
                email: None,
                plan: Some("pro".into()),
            }],
            codex_auto_balance: false,
            default_engine: "codex".into(),
            claude_model: "".into(),
            codex_model: "gpt-5-codex".into(),
            inbox: InboxSummary { enabled: true },
            slack_customers: CountSummary { count: 3 },
            slack_accounts: vec![],
        }));
        let v = serde_json::to_value(&payload).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "kind": "settings_snapshot",
                "github_accounts": [{ "id": "gh1", "label": "Work", "detail": "octocat", "is_default": false }],
                "gitlab_accounts": [],
                "aws_accounts": [{ "id": "a1", "label": "prod", "is_default": false }],
                "azure_accounts": [],
                "cloudflare_accounts": [{ "id": "cf1", "label": "edge", "is_default": false }],
                "google_accounts": [],
                "claude_accounts": [
                    { "id": "c1", "label": "Personal", "is_default": true, "usage_pct": 42.5 },
                    { "id": "c2", "label": "Team", "is_default": false }
                ],
                "claude_auto_balance": true,
                "codex_accounts": [
                    { "id": "cx1", "label": "ChatGPT", "is_default": true, "usage_pct": 30.0, "status": "needs_login", "plan": "pro" }
                ],
                "codex_auto_balance": false,
                "default_engine": "codex",
                "claude_model": "",
                "codex_model": "gpt-5-codex",
                "inbox": { "enabled": true },
                "slack_customers": { "count": 3 }
            })
        );
    }

    #[test]
    fn google_email_only_when_labels_collide() {
        let row = |id: &str, label: &str, email: &str| {
            (id.to_string(), label.to_string(), email.to_string(), false)
        };
        let got = google_details(vec![
            row("g1", "Work", "me@corp.example"),
            row("g2", "Personal", "me@gmail.example"),
            row("g3", "work", "other@corp.example"),
            row("g4", "x@y.example", "x@y.example"),
        ]);
        let details: Vec<_> = got
            .iter()
            .map(|a| (a.id.as_str(), a.detail.as_deref()))
            .collect();
        assert_eq!(
            details,
            vec![
                ("g1", Some("me@corp.example")),
                ("g2", None),
                ("g3", Some("other@corp.example")),
                ("g4", None),
            ]
        );
    }
}
