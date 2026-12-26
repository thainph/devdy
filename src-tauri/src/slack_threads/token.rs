//! Picking the Slack token for a request: the accounts of Settings → Slack,
//! matched to the thread's workspace via `auth.test`, and the scope list from
//! its `x-oauth-scopes` header.

use super::accounts::STORAGE_UNAVAILABLE;
use super::api::{AuthInfo, SlackClient, SlackError};
use super::store::internal;
use super::{CodedError, SlackCtx};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const AUTH_CACHE_TTL: Duration = Duration::from_secs(3600);

/// A usable token and its account. Not `Debug` on purpose.
#[derive(Clone)]
pub struct TokenSource {
    pub account_id: String,
    pub team_name: String,
    /// Empty until verified.
    pub host: String,
    pub(super) token: String,
}

pub(super) fn looks_like_token(v: &str) -> bool {
    v.starts_with("xoxp-") || v.starts_with("xoxb-")
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TokenSourceInfo {
    pub account_id: String,
    pub team_name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SlackTokenStatus {
    /// `ok` | `none` | `multiple`
    pub state: &'static str,
    pub sources: Vec<TokenSourceInfo>,
}

struct CachedAuth {
    at: Instant,
    token_hash: [u8; 32],
    info: AuthInfo,
}

/// The last `auth.test` answer per account (in memory).
#[derive(Clone, Default)]
pub struct AuthCache(Arc<Mutex<HashMap<String, CachedAuth>>>);

impl AuthCache {
    /// The answer for this very token, if at most an hour old.
    pub(super) fn get(&self, account_id: &str, token: &str) -> Option<AuthInfo> {
        let g = self.0.lock().ok()?;
        g.get(account_id)
            .filter(|c| c.at.elapsed() < AUTH_CACHE_TTL && c.token_hash == hash(token))
            .map(|c| c.info.clone())
    }

    /// The scopes last seen for the account, however old.
    pub(super) fn scopes(&self, account_id: &str) -> Option<HashSet<String>> {
        self.0.lock().ok()?.get(account_id)?.info.scopes.clone()
    }

    pub(super) fn put(&self, account_id: &str, token: &str, info: AuthInfo) {
        if let Ok(mut g) = self.0.lock() {
            let entry = CachedAuth {
                at: Instant::now(),
                token_hash: hash(token),
                info,
            };
            g.insert(account_id.to_string(), entry);
        }
    }

    pub(super) fn remove(&self, account_id: &str) {
        if let Ok(mut g) = self.0.lock() {
            g.remove(account_id);
        }
    }

    #[cfg(test)]
    pub fn clear(&self) {
        if let Ok(mut g) = self.0.lock() {
            g.clear();
        }
    }
}

fn hash(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Fatal mapping for `auth.test` failures.
pub fn auth_error(e: SlackError) -> CodedError {
    match e {
        SlackError::Api { code, .. } => match code.as_str() {
            "invalid_auth" | "not_authed" | "token_revoked" | "token_expired"
            | "account_inactive" => CodedError::new("invalid_auth", code),
            _ => CodedError::new("slack_error", code),
        },
        SlackError::RateLimited => CodedError::new("rate_limited", "rate limited by Slack"),
        SlackError::Network(e) => CodedError::new("network", e),
        SlackError::Http(e) => CodedError::new("slack_error", e),
    }
}

impl SlackCtx {
    /// Every account with a usable token, oldest first. `no_token` when the
    /// Keychain can't be read: jobs retry that one at the next start.
    pub async fn sources(&self) -> Result<Vec<TokenSource>, CodedError> {
        self.ensure_imported().await;
        let rows = super::accounts::list_rows(&self.db)
            .await
            .map_err(internal)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut tokens = self
            .accounts
            .tokens()
            .await
            .map_err(|_| CodedError::new("no_token", STORAGE_UNAVAILABLE))?;
        Ok(rows
            .into_iter()
            .filter_map(|a| {
                let token = tokens.remove(&a.id)?;
                looks_like_token(&token).then_some(TokenSource {
                    account_id: a.id,
                    team_name: a.team_name,
                    host: a.host,
                    token,
                })
            })
            .collect())
    }

    /// Token availability without any network call.
    pub async fn token_status(&self) -> Result<SlackTokenStatus, CodedError> {
        let found = match self.sources().await {
            Err(e) if e.code == "no_token" => Vec::new(),
            r => r?,
        };
        Ok(SlackTokenStatus {
            state: match found.len() {
                0 => "none",
                1 => "ok",
                _ => "multiple",
            },
            sources: found
                .into_iter()
                .map(|s| TokenSourceInfo {
                    account_id: s.account_id,
                    team_name: s.team_name,
                })
                .collect(),
        })
    }

    /// A client for `host`'s workspace plus its `auth.test` info. One token →
    /// used as is; several → the one whose workspace is `host` (the account
    /// known to be it first, then the oldest).
    pub async fn slack_client(&self, host: &str) -> Result<(SlackClient, AuthInfo), CodedError> {
        let mut found = self.sources().await?;
        if found.is_empty() {
            return Err(CodedError::new("no_token", "no Slack token configured"));
        }
        let single = found.len() == 1;
        found.sort_by_key(|s| s.host != host);
        let mut reason = None;
        for src in &found {
            let info = match self.auth(src).await {
                Ok(i) => i,
                Err(e) if single => return Err(auth_error(e)),
                // A failing token of another workspace simply doesn't match.
                Err(e) => {
                    let offline = matches!(e, SlackError::Network(_) | SlackError::RateLimited);
                    if src.host == host || (src.host.is_empty() && offline) {
                        reason.get_or_insert(auth_error(e));
                    }
                    continue;
                }
            };
            if single || info.host == host {
                return Ok((self.client_for(&src.token), info));
            }
        }
        Err(reason.unwrap_or_else(|| {
            CodedError::new(
                "no_token_for_workspace",
                format!("no Slack token for {host}"),
            )
        }))
    }
}
