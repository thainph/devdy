//! Slack workspaces Devdy reads and answers threads with (Settings → Slack):
//! rows in `slack_accounts`, one token each in the Keychain.
//!
//! Every token write happens under `AccountState::ops`, which is never held
//! during a request. Add and delete also take a generation there: one that was
//! overtaken by a newer add / delete while it waited for Slack changes nothing
//! (`superseded`). `record_auth` only acts on the exact token it checked.

use super::api::{AuthInfo, SlackClient, SlackError};
use super::store::internal;
use super::token::{auth_error, looks_like_token, TokenSource};
use super::{CodedError, SlackCtx};
use crate::db::Db;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{Mutex, MutexGuard, OnceCell};
use uuid::Uuid;

/// Env key the Slack MCP server keeps its token under; only read by the
/// one-time import.
const MCP_TOKEN_ENV_KEY: &str = "SLACK_MCP_XOXP_TOKEN";
/// `settings` key set once the MCP tokens were copied.
const IMPORTED_KEY: &str = "slack_accounts_imported";
/// `settings` key holding the MCP server ids (JSON) already copied while others
/// could not be read; gone once `IMPORTED_KEY` is set.
const COPIED_SERVERS_KEY: &str = "slack_accounts_copied_servers";
/// What reading, downloading and answering a thread needs.
pub const NEEDED_SCOPES: [&str; 7] = [
    "channels:history",
    "groups:history",
    "channels:read",
    "groups:read",
    "users:read",
    "files:read",
    "chat:write",
];
pub const STORAGE_UNAVAILABLE: &str = "credential storage unavailable";

/// Where the tokens live (the Keychain in the app, a map in tests). Calls may
/// block on a Keychain prompt: never from the async runtime.
pub trait TokenVault: Send + Sync {
    /// Every token by account id. `Err` = the storage can't be read.
    fn tokens(&self) -> anyhow::Result<HashMap<String, String>>;
    /// Store and remove tokens in one write.
    fn change(&self, set: &[(String, String)], remove: &[String]) -> anyhow::Result<()>;
    /// The Slack token in an MCP server's secrets.
    fn mcp_token(&self, server_id: &str) -> anyhow::Result<Option<String>>;
}

pub struct KeychainVault;

impl TokenVault for KeychainVault {
    fn tokens(&self) -> anyhow::Result<HashMap<String, String>> {
        crate::secrets::slack_tokens()
    }
    fn change(&self, set: &[(String, String)], remove: &[String]) -> anyhow::Result<()> {
        crate::secrets::change_slack_tokens(set, remove)
    }
    fn mcp_token(&self, server_id: &str) -> anyhow::Result<Option<String>> {
        Ok(crate::secrets::read_mcp_secrets(server_id)?
            .env
            .remove(MCP_TOKEN_ENV_KEY))
    }
}

/// Shared by every clone of a `SlackCtx`.
#[derive(Clone)]
pub struct AccountState {
    vault: Arc<dyn TokenVault>,
    /// The latest add / delete; its lock serializes token writes.
    ops: Arc<Mutex<u64>>,
    /// Set once the import was tried in this process.
    imported: Arc<OnceCell<()>>,
}

impl AccountState {
    pub fn new(vault: Arc<dyn TokenVault>) -> Self {
        AccountState {
            vault,
            ops: Arc::default(),
            imported: Arc::default(),
        }
    }

    /// Run `f` on the vault off the async runtime. Storage errors can carry
    /// system details, so only a fixed text goes on.
    async fn vault<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn TokenVault) -> anyhow::Result<T> + Send + 'static,
    ) -> Result<T, CodedError> {
        let vault = self.vault.clone();
        tokio::task::spawn_blocking(move || f(vault.as_ref()).ok())
            .await
            .ok()
            .flatten()
            .ok_or_else(|| CodedError::new("slack_error", STORAGE_UNAVAILABLE))
    }

    pub(super) async fn tokens(&self) -> Result<HashMap<String, String>, CodedError> {
        self.vault(|v| v.tokens()).await
    }

    async fn change(
        &self,
        set: Vec<(String, String)>,
        remove: Vec<String>,
    ) -> Result<(), CodedError> {
        self.vault(move |v| v.change(&set, &remove)).await
    }

    async fn begin(&self) -> u64 {
        let mut latest = self.ops.lock().await;
        *latest += 1;
        *latest
    }

    /// The write lock, unless a newer add / delete started since `begin`.
    async fn commit(&self, generation: u64) -> Result<MutexGuard<'_, u64>, CodedError> {
        let latest = self.ops.lock().await;
        if *latest != generation {
            return Err(superseded());
        }
        Ok(latest)
    }
}

fn superseded() -> CodedError {
    CodedError::new(
        "superseded",
        "a newer token operation replaced this request",
    )
}

fn unknown_account() -> CodedError {
    CodedError::new("not_found", "no such Slack account")
}

/// A workspace as the UI sees it; its token is never part of it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SlackAccount {
    pub id: String,
    /// The MCP server's name until verified.
    pub team_name: String,
    /// Empty until verified.
    pub host: String,
    pub user_name: Option<String>,
    pub is_bot: bool,
    /// `auth.test` has succeeded for it at least once.
    pub verified: bool,
    /// Needed scopes the token lacks; `None` = not checked since the app started.
    pub missing_scopes: Option<Vec<String>>,
}

/// `(id, team_id, team_name, host, user_name, is_bot)`
type AccountRow = (String, Option<String>, String, String, Option<String>, bool);

const ROWS_SQL: &str = "SELECT id, team_id, team_name, host, user_name, is_bot \
     FROM slack_accounts ORDER BY created_at ASC, id ASC";

/// Accounts oldest first, without `missing_scopes`.
pub async fn list_rows(db: &Db) -> Result<Vec<SlackAccount>, sqlx::Error> {
    let rows: Vec<AccountRow> = sqlx::query_as(ROWS_SQL).fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(
            |(id, team_id, team_name, host, user_name, is_bot)| SlackAccount {
                id,
                team_name,
                host,
                user_name,
                is_bot,
                verified: team_id.is_some(),
                missing_scopes: None,
            },
        )
        .collect())
}

/// Write what `auth.test` said to row `id`, created if missing. A row that had
/// the same workspace must be gone already.
async fn save_row(
    db: impl sqlx::SqliteExecutor<'_>,
    id: &str,
    info: &AuthInfo,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO slack_accounts (id, team_id, team_name, host, user_id, user_name, is_bot, \
         created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET \
         team_id = excluded.team_id, team_name = excluded.team_name, host = excluded.host, \
         user_id = excluded.user_id, user_name = excluded.user_name, is_bot = excluded.is_bot",
    )
    .bind(id)
    .bind(&info.team_id)
    .bind(&info.team)
    .bind(&info.host)
    .bind(&info.user_id)
    .bind(&info.user)
    .bind(info.is_bot)
    .bind(timestamp(0))
    .execute(db)
    .await?;
    Ok(())
}

/// Now plus `offset_ms`, in a form that sorts as text.
fn timestamp(offset_ms: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::milliseconds(offset_ms))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

async fn delete_row(db: impl sqlx::SqliteExecutor<'_>, id: &str) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("DELETE FROM slack_accounts WHERE id = ?")
        .bind(id)
        .execute(db)
        .await?
        .rows_affected())
}

impl SlackCtx {
    pub(super) fn client_for(&self, token: &str) -> SlackClient {
        SlackClient::new(
            self.http.clone(),
            self.token_http.clone(),
            token.to_string(),
        )
    }

    // ---- one-time import from the MCP servers ---------------------------------

    /// Copy the tokens of the Slack MCP servers, once. Everything that uses an
    /// account goes through here first, so nothing runs before the copy; what
    /// could not be copied is retried at the next app start.
    pub async fn ensure_imported(&self) {
        self.accounts
            .imported
            .get_or_init(|| async {
                if let Err(e) = self.import_mcp_tokens().await {
                    tracing::warn!(event = "slack_accounts_import_failed", code = %e.code);
                }
            })
            .await;
    }

    async fn import_mcp_tokens(&self) -> Result<(), CodedError> {
        let _ops = self.accounts.ops.lock().await;
        let stored = self.accounts.tokens().await?;
        let ids: HashSet<String> = sqlx::query_scalar("SELECT id FROM slack_accounts")
            .fetch_all(&self.db)
            .await
            .map_err(internal)?
            .into_iter()
            .collect();
        // The token is written before its row, so an app killed in between
        // leaves a token nobody can see.
        let (known, orphans): (Vec<_>, Vec<_>) =
            stored.into_iter().partition(|(id, _)| ids.contains(id));
        if !orphans.is_empty() {
            let orphans = orphans.into_iter().map(|(id, _)| id).collect();
            self.accounts.change(Vec::new(), orphans).await?;
        }
        let done: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM settings WHERE key = ?)")
            .bind(IMPORTED_KEY)
            .fetch_one(&self.db)
            .await
            .map_err(internal)?;
        if done {
            return Ok(());
        }

        // Oldest server first; disabled ones count, as they always have.
        let servers: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT id, name, env_keys FROM mcp_servers ORDER BY created_at ASC, id ASC",
        )
        .fetch_all(&self.db)
        .await
        .map_err(internal)?;
        let servers: Vec<(String, String)> = servers
            .into_iter()
            .filter(|(_, _, keys)| {
                keys.as_deref()
                    .and_then(|k| serde_json::from_str::<Vec<String>>(k).ok())
                    .is_some_and(|k| k.iter().any(|x| x == MCP_TOKEN_ENV_KEY))
            })
            .map(|(id, name, _)| (id, name))
            .collect();
        let copied: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
            .bind(COPIED_SERVERS_KEY)
            .fetch_optional(&self.db)
            .await
            .map_err(internal)?;
        let mut copied: HashSet<String> = copied
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default();
        // One unreadable server does not hold back the others.
        let found = self
            .accounts
            .vault(move |v| {
                let read = servers.into_iter().map(|(id, name)| {
                    let token = v.mcp_token(&id).ok();
                    (id, name, token)
                });
                Ok(read.collect::<Vec<_>>())
            })
            .await?;
        // Tokens of servers copied earlier count as seen even without an
        // account: the user deleted it since.
        let mut seen: HashSet<String> = known.into_iter().map(|(_, token)| token).collect();
        for (_, _, token) in found.iter().filter(|(id, ..)| copied.contains(id)) {
            seen.extend(token.iter().flatten().map(|t| t.trim().to_string()));
        }
        let mut complete = true;
        let mut new: Vec<(String, String, String)> = Vec::new();
        for (server_id, name, token) in found {
            if copied.contains(&server_id) {
                continue;
            }
            let Some(token) = token else {
                complete = false;
                continue;
            };
            copied.insert(server_id);
            let token = token.unwrap_or_default().trim().to_string();
            if looks_like_token(&token) && seen.insert(token.clone()) {
                new.push((Uuid::new_v4().to_string(), name, token));
            }
        }

        let new_ids: Vec<String> = new.iter().map(|(id, _, _)| id.clone()).collect();
        let write = async {
            if !new.is_empty() {
                let tokens = new.iter().map(|(id, _, t)| (id.clone(), t.clone()));
                self.accounts.change(tokens.collect(), Vec::new()).await?;
            }
            let mut tx = self.db.begin().await.map_err(internal)?;
            for (i, (id, name, token)) in new.iter().enumerate() {
                sqlx::query(
                    "INSERT INTO slack_accounts (id, team_name, is_bot, created_at) \
                     VALUES (?, ?, ?, ?)",
                )
                .bind(id)
                .bind(name)
                .bind(token.starts_with("xoxb-"))
                .bind(timestamp(i as i64))
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            }
            let (key, value) = if complete {
                sqlx::query("DELETE FROM settings WHERE key = ?")
                    .bind(COPIED_SERVERS_KEY)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                (IMPORTED_KEY, "true".to_string())
            } else {
                (COPIED_SERVERS_KEY, serde_json::json!(copied).to_string())
            };
            sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
                .bind(key)
                .bind(value)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            tx.commit().await.map_err(internal)
        };
        let result: Result<(), CodedError> = write.await;
        if result.is_err() && !new_ids.is_empty() {
            // A failed Keychain write still changed the in-memory store.
            let _ = self.accounts.change(Vec::new(), new_ids).await;
        }
        result
    }

    /// Check the accounts copied from MCP that Slack was never asked about.
    /// Best effort: they stay unverified (and usable) otherwise.
    pub async fn verify_pending(&self) {
        let Ok(sources) = self.sources().await else {
            return;
        };
        for src in sources.iter().filter(|s| s.host.is_empty()) {
            let _ = self.auth(src).await;
        }
    }

    // ---- what a check of a token tells ----------------------------------------

    /// `auth.test` for `src`, cached for an hour; a fresh answer is saved to
    /// its account.
    pub(super) async fn auth(&self, src: &TokenSource) -> Result<AuthInfo, SlackError> {
        if let Some(info) = self.auth_cache.get(&src.account_id, &src.token) {
            return Ok(info);
        }
        let info = self.client_for(&src.token).auth_test().await?;
        self.auth_cache
            .put(&src.account_id, &src.token, info.clone());
        // The token works whether or not its row could be updated.
        if let Err(e) = self.record_auth(&src.account_id, &src.token, &info).await {
            tracing::info!(event = "slack_account_not_updated", code = %e.code);
        }
        Ok(info)
    }

    /// Save that `token` of account `id` belongs to `info`'s workspace. If
    /// another account already has that workspace, the oldest one with a valid
    /// token stays. Returns the id that is left.
    async fn record_auth(
        &self,
        id: &str,
        token: &str,
        info: &AuthInfo,
    ) -> Result<String, CodedError> {
        if info.team_id.is_empty() {
            return Ok(id.to_string());
        }
        loop {
            let other = self.same_team(id, &info.team_id).await?;
            let mut keep_other = false;
            if let Some((other_id, true, Some(other_token))) = &other {
                match self.client_for(other_token).auth_test().await {
                    Ok(i) => {
                        self.auth_cache.put(other_id, other_token, i);
                        keep_other = true;
                    }
                    Err(e) if auth_error(e.clone()).code == "invalid_auth" => {}
                    // Can't tell which one works: merge at a later check.
                    Err(_) => return Ok(id.to_string()),
                }
            }

            let _ops = self.accounts.ops.lock().await;
            if self.same_team(id, &info.team_id).await? != other {
                continue;
            }
            let exists: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM slack_accounts WHERE id = ?)")
                    .bind(id)
                    .fetch_one(&self.db)
                    .await
                    .map_err(internal)?;
            if !exists {
                return Err(unknown_account());
            }
            if self.accounts.tokens().await?.get(id).map(String::as_str) != Some(token) {
                return Err(superseded());
            }
            let (kept, gone) = match other {
                Some((other, ..)) if keep_other => (other, Some(id.to_string())),
                other => (id.to_string(), other.map(|(other, ..)| other)),
            };
            let mut tx = self.db.begin().await.map_err(internal)?;
            if let Some(gone) = &gone {
                delete_row(&mut *tx, gone).await.map_err(internal)?;
            }
            if kept == id {
                save_row(&mut *tx, id, info).await.map_err(internal)?;
            }
            tx.commit().await.map_err(internal)?;
            if let Some(gone) = gone {
                tracing::info!(event = "slack_accounts_merged", kept = %kept, gone = %gone);
                self.auth_cache.remove(&gone);
                // A token left behind is removed at the next start.
                let _ = self.accounts.change(Vec::new(), vec![gone]).await;
            }
            return Ok(kept);
        }
    }

    /// Another account of `team_id`: its id, whether it is older than `id`, its
    /// token.
    async fn same_team(
        &self,
        id: &str,
        team_id: &str,
    ) -> Result<Option<(String, bool, Option<String>)>, CodedError> {
        let row: Option<(String, bool)> = sqlx::query_as(
            "SELECT o.id, COALESCE((o.created_at, o.id) < (s.created_at, s.id), 1) \
             FROM slack_accounts o LEFT JOIN slack_accounts s ON s.id = ?1 \
             WHERE o.team_id = ?2 AND o.id <> ?1",
        )
        .bind(id)
        .bind(team_id)
        .fetch_optional(&self.db)
        .await
        .map_err(internal)?;
        let Some((other, older)) = row else {
            return Ok(None);
        };
        let token = self.accounts.tokens().await?.remove(&other);
        Ok(Some((other, older, token)))
    }

    // ---- Settings → Slack -----------------------------------------------------

    pub async fn list_accounts(&self) -> Result<Vec<SlackAccount>, CodedError> {
        self.ensure_imported().await;
        let mut out = list_rows(&self.db).await.map_err(internal)?;
        for a in &mut out {
            a.missing_scopes = self.auth_cache.scopes(&a.id).map(|have| {
                let lacks = NEEDED_SCOPES.iter().filter(|s| !have.contains(**s));
                lacks.map(|s| s.to_string()).collect()
            });
        }
        Ok(out)
    }

    async fn account(&self, id: &str) -> Result<SlackAccount, CodedError> {
        let all = self.list_accounts().await?;
        all.into_iter()
            .find(|a| a.id == id)
            .ok_or_else(unknown_account)
    }

    /// Verify `token`, then save it: in its workspace's account if there is
    /// one, else in a new one.
    pub async fn add_account(&self, token: &str) -> Result<SlackAccount, CodedError> {
        self.ensure_imported().await;
        let generation = self.accounts.begin().await;
        let token = token.trim();
        if !looks_like_token(token) || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(CodedError::new(
                "invalid_auth",
                "invalid Slack token format",
            ));
        }
        let info = self
            .client_for(token)
            .auth_test()
            .await
            .map_err(auth_error)?;
        if info.team_id.is_empty() {
            return Err(CodedError::new(
                "slack_error",
                "auth.test named no workspace",
            ));
        }
        // One copied from MCP may turn out to be this workspace.
        self.verify_pending().await;

        let _ops = self.accounts.commit(generation).await?;
        let current: Option<String> =
            sqlx::query_scalar("SELECT id FROM slack_accounts WHERE team_id = ?")
                .bind(&info.team_id)
                .fetch_optional(&self.db)
                .await
                .map_err(internal)?;
        let id = current.unwrap_or_else(|| Uuid::new_v4().to_string());
        let before = self.accounts.tokens().await?.remove(&id);
        let saved = async {
            let set = vec![(id.clone(), token.to_string())];
            self.accounts.change(set, Vec::new()).await?;
            save_row(&self.db, &id, &info).await.map_err(internal)
        };
        if let Err(e) = saved.await {
            let (set, remove) = match before {
                Some(old) => (vec![(id.clone(), old)], Vec::new()),
                None => (Vec::new(), vec![id.clone()]),
            };
            let _ = self.accounts.change(set, remove).await;
            return Err(e);
        }
        self.auth_cache.put(&id, token, info);
        self.account(&id).await
    }

    /// Ask Slack about account `id` again. If it turns out to be a workspace
    /// that is already there, the account that stays is returned.
    pub async fn test_account(&self, id: &str) -> Result<SlackAccount, CodedError> {
        self.account(id).await?;
        let token = self
            .accounts
            .tokens()
            .await?
            .remove(id)
            .ok_or_else(|| CodedError::new("invalid_auth", "no token stored"))?;
        let info = match self.client_for(&token).auth_test().await {
            Ok(info) => info,
            Err(e) => {
                self.auth_cache.remove(id);
                return Err(auth_error(e));
            }
        };
        self.auth_cache.put(id, &token, info.clone());
        let id = self.record_auth(id, &token, &info).await?;
        self.account(&id).await
    }

    /// Forget account `id`. A job already talking to Slack finishes with the
    /// token it has; saved threads stay.
    pub async fn delete_account(&self, id: &str) -> Result<(), CodedError> {
        self.account(id).await?;
        let mut latest = self.accounts.ops.lock().await;
        *latest += 1;
        let token = self.accounts.tokens().await?.remove(id);
        if let Err(e) = self.accounts.change(Vec::new(), vec![id.to_string()]).await {
            // A failed Keychain write still changed the in-memory store.
            let old = token.map(|t| (id.to_string(), t)).into_iter().collect();
            let _ = self.accounts.change(old, Vec::new()).await;
            return Err(e);
        }
        self.auth_cache.remove(id);
        match delete_row(&self.db, id).await.map_err(internal)? {
            0 => Err(unknown_account()),
            _ => Ok(()),
        }
    }
}
