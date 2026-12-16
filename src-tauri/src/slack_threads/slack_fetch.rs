//! Slack source of a job: every Web API call and its error mapping. Nothing is
//! written here; the `Job::save_*` calls record what must be kept right away.

use super::api::{AuthInfo, SlackClient, SlackError};
use super::fetched::{FetchedMessage, FetchedThread, FetchedUser, LateSteps};
use super::files::{parse_remote_file, Downloader};
use super::job::{coded, Fail, Job, MAX_MESSAGES};
use super::link::{canonical_url, ThreadLink};
use super::store::SlackReaction;
use super::{token, CodedError};
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// Errors any Slack call can surface as fatal: auth, rate limit, network.
fn common_fatal(e: &SlackError) -> Option<CodedError> {
    match e {
        SlackError::Api { code, .. }
            if matches!(
                code.as_str(),
                "invalid_auth"
                    | "not_authed"
                    | "token_revoked"
                    | "token_expired"
                    | "account_inactive"
            ) =>
        {
            Some(CodedError::new("invalid_auth", code.clone()))
        }
        SlackError::RateLimited => Some(CodedError::new("rate_limited", "rate limited by Slack")),
        SlackError::Network(d) => Some(CodedError::new("network", d.clone())),
        _ => None,
    }
}

fn replies_error(e: SlackError) -> CodedError {
    if let Some(c) = common_fatal(&e) {
        return c;
    }
    match e {
        SlackError::Api { code, needed } => match code.as_str() {
            "missing_scope" => {
                let needed = needed.unwrap_or_default();
                if needed.contains("im:") || needed.contains("mpim:") {
                    CodedError::new("dm_unsupported", super::link::DM_UNSUPPORTED_MESSAGE)
                } else {
                    CodedError::new("missing_scope", needed)
                }
            }
            "thread_not_found" | "message_not_found" => CodedError::new("thread_not_found", code),
            "not_in_channel" => CodedError::new("not_in_channel", code),
            "channel_not_found" => CodedError::new("channel_not_found", code),
            _ => CodedError::new("slack_error", code),
        },
        other => CodedError::new("slack_error", other.to_string()),
    }
}

fn str_at(v: &Value, ptr: &str) -> Option<String> {
    v.pointer(ptr)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// A `conversations.replies` message and the `user_profile` embedded in it.
fn parse_message(v: &Value) -> Option<(FetchedMessage, Option<FetchedUser>)> {
    let ts = str_at(v, "/ts")?;
    let subtype = str_at(v, "/subtype");
    if matches!(
        subtype.as_deref(),
        Some("channel_join") | Some("channel_leave")
    ) {
        return None;
    }
    let reactions = v
        .get("reactions")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    Some(SlackReaction {
                        name: str_at(r, "/name")?,
                        count: r.get("count").and_then(Value::as_i64).unwrap_or(1),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let files = v
        .get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|f| parse_remote_file(f, &ts)).collect())
        .unwrap_or_default();
    let user_id = str_at(v, "/user");
    let profile = user_id
        .clone()
        .zip(v.get("user_profile"))
        .map(|(user_id, p)| {
            let real_name = str_at(p, "/real_name");
            FetchedUser {
                user_id,
                display_name: str_at(p, "/display_name").or_else(|| real_name.clone()),
                real_name,
                avatar_url: str_at(p, "/image_72"),
                is_bot: false,
            }
        });
    let message = FetchedMessage {
        user_id,
        bot_id: str_at(v, "/bot_id"),
        author_name: str_at(v, "/username").or_else(|| str_at(v, "/bot_profile/name")),
        author_icon_url: str_at(v, "/bot_profile/icons/image_72")
            .or_else(|| str_at(v, "/icons/image_72")),
        subtype,
        text: v
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        edited_ts: str_at(v, "/edited/ts"),
        reactions,
        files,
        ts,
    };
    Some((message, profile))
}

/// Numeric sort key of a Slack ts.
fn ts_key(ts: &str) -> (u64, u64) {
    let (a, b) = ts.split_once('.').unwrap_or((ts, "0"));
    (a.parse().unwrap_or(0), b.parse().unwrap_or(0))
}

struct SlackSource {
    client: SlackClient,
    auth: AuthInfo,
}

/// Token, channel and messages of `link`'s thread.
pub(super) async fn fetch(
    job: &mut Job<'_>,
    mut link: ThreadLink,
) -> Result<(FetchedThread, Box<dyn LateSteps>), Fail> {
    // 1. Token + auth.test.
    job.set_phase("auth");
    let ctx = job.ctx;
    let found = token::sources(&ctx.db, &ctx.lookup).await?;
    if found.is_empty() {
        return Err(coded("no_token", "no Slack token configured"));
    }
    let (client, auth) = token::resolve(
        &found,
        &link.host,
        &ctx.http,
        &ctx.token_http,
        &ctx.auth_cache,
    )
    .await?;
    job.save_identity(&auth.team_id, &auth.user_id).await;
    let source = SlackSource { client, auth };

    // 2. Channel name + DM guard.
    let channel_name = source.channel_info(job, &link.channel_id).await?;

    // 3. Messages (3b: the link pointed at a reply).
    job.set_phase("messages");
    let (mut raw, mut truncated) = source.replies(&link).await?;
    let root = raw
        .first()
        .and_then(|m| m.get("thread_ts"))
        .and_then(Value::as_str)
        .map(str::to_string);
    if let Some(root) = root.filter(|r| *r != link.thread_ts && super::link::is_slack_ts(r)) {
        link = ThreadLink {
            canonical_url: canonical_url(&link.host, &link.channel_id, &root),
            thread_ts: root,
            ..link
        };
        job.ensure_key(&link).await?;
        (raw, truncated) = source.replies(&link).await?;
    }
    let mut parsed: Vec<_> = raw.iter().filter_map(parse_message).collect();
    parsed.sort_by_key(|(m, _)| ts_key(&m.ts));
    let (messages, profiles): (Vec<_>, Vec<_>) = parsed.into_iter().unzip();

    let auth = &source.auth;
    let thread = FetchedThread {
        team_id: auth.team_id.clone(),
        team_name: auth.team.clone(),
        channel_name,
        link,
        messages,
        // Embedded profiles only fill in when users.info is not available.
        users: if source.users_ok() {
            Vec::new()
        } else {
            profiles.into_iter().flatten().collect()
        },
        files_ok: auth.has_scope("files:read") != Some(false),
        suggested_title: None,
        truncated,
    };
    Ok((thread, Box::new(source)))
}

impl SlackSource {
    fn users_ok(&self) -> bool {
        self.auth.has_scope("users:read") != Some(false)
    }

    async fn replies(&self, link: &ThreadLink) -> Result<(Vec<Value>, bool), CodedError> {
        self.client
            .conversations_replies_all(&link.channel_id, &link.thread_ts, MAX_MESSAGES)
            .await
            .map_err(replies_error)
    }

    async fn channel_info(
        &self,
        job: &mut Job<'_>,
        channel_id: &str,
    ) -> Result<Option<String>, Fail> {
        if self.auth.lacks_all(&["channels:read", "groups:read"]) {
            job.warn("channel_name_unavailable");
            return Ok(None);
        }
        match self.client.conversations_info(channel_id).await {
            Ok(info) => {
                if info.is_im || info.is_mpim {
                    return Err(coded("dm_unsupported", super::link::DM_UNSUPPORTED_MESSAGE));
                }
                job.save_channel(
                    &self.auth.team_id,
                    channel_id,
                    info.name.as_deref(),
                    info.kind(),
                )
                .await?;
                Ok(info.name)
            }
            Err(e) => {
                if let Some(fatal) = common_fatal(&e) {
                    return Err(Fail::Error(fatal));
                }
                match e {
                    SlackError::Api { code, .. } if code == "channel_not_found" => {
                        Err(coded("channel_not_found", code))
                    }
                    _ => {
                        job.warn("channel_name_unavailable");
                        Ok(None)
                    }
                }
            }
        }
    }
}

#[async_trait]
impl LateSteps for SlackSource {
    async fn fetch_users(&self, job: &mut Job<'_>, ids: &[String]) -> Result<(), Fail> {
        if !self.users_ok() {
            job.warn("users_scope");
            return Ok(());
        }
        let team = self.auth.team_id.as_str();
        for (i, uid) in ids.iter().enumerate() {
            match self.client.users_info(uid).await {
                Ok(u) => {
                    let user = FetchedUser {
                        user_id: uid.clone(),
                        display_name: u.display_name.or(u.real_name.clone()).or(u.name),
                        real_name: u.real_name,
                        avatar_url: u.avatar_url,
                        is_bot: u.is_bot,
                    };
                    job.save_user(team, &user).await?;
                }
                Err(SlackError::Api { code, .. }) if code == "missing_scope" => {
                    job.warn("users_scope");
                    break;
                }
                Err(SlackError::Api { code, .. }) if code == "user_not_found" => {
                    let user = FetchedUser {
                        user_id: uid.clone(),
                        display_name: Some(uid.clone()),
                        real_name: None,
                        avatar_url: None,
                        is_bot: false,
                    };
                    job.save_user(team, &user).await?;
                }
                Err(e) => {
                    tracing::warn!(event = "slack_users_info_failed", error = %e);
                }
            }
            job.progress(i + 1, Some(ids.len()));
        }
        Ok(())
    }

    fn can_fetch_channels(&self) -> bool {
        !self.auth.lacks_all(&["channels:read", "groups:read"])
    }

    async fn fetch_channels(&self, job: &mut Job<'_>, ids: &[String]) -> Result<(), Fail> {
        for c in ids {
            if let Ok(info) = self.client.conversations_info(c).await {
                job.save_channel(&self.auth.team_id, c, info.name.as_deref(), info.kind())
                    .await?;
            }
        }
        Ok(())
    }

    fn downloader(&self) -> Arc<dyn Downloader> {
        Arc::new(self.client.clone())
    }
}

/// Slack files need the token, which only ever goes to Slack hosts.
#[async_trait]
impl Downloader for SlackClient {
    fn check_host(&self, url: &str) -> Result<(), &'static str> {
        if self.token_allowed(url) {
            Ok(())
        } else {
            Err("file host is not a Slack host")
        }
    }

    async fn get(&self, url: &str) -> Result<reqwest::Response, String> {
        self.get_download(url).await.map_err(|e| match e {
            SlackError::RateLimited => "rate limited".into(),
            e => e.to_string(),
        })
    }

    fn idle_timeout(&self) -> Duration {
        self.download_idle_timeout()
    }
}
