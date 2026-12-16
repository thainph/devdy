//! Fetch a Discord thread as a `FetchedThread`. Everything is fetched and
//! checked first: an error, a missing permission or the Message Content intent
//! being off (both answer HTTP 200 with nothing in it) leaves the stored thread
//! as it is.

use super::api::{cdn_allowed, cdn_get, AppInfo, DiscordClient, DiscordError, DiscordHttp};
use super::link::{assign_ts, DiscordLink};
use super::markdown::{message_text, MdNames};
use super::{DiscordCtx, GuildChannel, GuildNames};
use crate::slack_threads::fetched::{
    FetchedMessage, FetchedThread, FetchedUser, LateSteps, StoredMessage,
};
use crate::slack_threads::files::{Downloader, RemoteFile};
use crate::slack_threads::job::{coded, Fail, Job, MergeRule, MAX_MESSAGES};
use crate::slack_threads::store::SlackReaction;
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Subtype of a message our own bot posted for the user.
const VIA_BOT: &str = "via_bot";

// Channel types.
const PRIVATE_THREAD: i64 = 12;
const THREADS: [i64; 3] = [10, 11, PRIVATE_THREAD];
const DMS: [i64; 2] = [1, 3];
/// Forum and media: a post's first message is inside its thread.
const FORUMS: [i64; 2] = [15, 16];

// Message types.
const THREAD_STARTER: i64 = 21;
/// Normal, reply, slash command, context menu command. The rest are notices
/// (joined, pinned, renamed, …).
const KEPT_TYPES: [i64; 4] = [0, 19, 20, 23];
/// Message flag: a thread was started from it.
const HAS_THREAD: i64 = 1 << 5;
/// Discord's JSON error code of a message that does not exist.
const UNKNOWN_MESSAGE: i64 = 10008;

fn failed(e: DiscordError, not_found: &str) -> Fail {
    let code = match &e {
        DiscordError::Unauthorized => "invalid_auth",
        DiscordError::Forbidden { .. } => "missing_access",
        DiscordError::NotFound { .. } => not_found,
        DiscordError::RateLimited => "rate_limited",
        DiscordError::Network(_) => "network",
        DiscordError::Http { .. } => "discord_error",
    };
    coded(code, e.to_string())
}

fn intent_off() -> Fail {
    coded(
        "content_intent_off",
        "the bot's Message Content Intent is off",
    )
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn number(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(Value::as_i64).unwrap_or(0)
}

fn items<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// Ids of API objects are validated by `api`.
fn snowflake(v: &Value) -> u64 {
    v.get("id")
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn same_ms(a: u64, b: u64) -> bool {
    a >> 22 == b >> 22
}

fn avatar_url(user: &Value) -> Option<String> {
    let (id, hash) = (text(user, "id")?, text(user, "avatar")?);
    let ok = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (ok(&id) && ok(&hash)).then(|| format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png"))
}

fn user_name(user: &Value) -> Option<String> {
    text(user, "global_name").or_else(|| text(user, "username"))
}

pub(in crate::slack_threads) async fn fetch(
    job: &mut Job<'_>,
    link: DiscordLink,
) -> Result<(FetchedThread, Box<dyn LateSteps>), Fail> {
    job.set_phase("auth");
    let ctx = job.ctx.discord.clone();
    let token = ctx
        .token()
        .await
        .map_err(|e| coded("discord_error", e))?
        .ok_or_else(|| coded("no_token", "no Discord bot token configured"))?;
    let client = DiscordClient::new(ctx.http.clone(), token);
    let app = client
        .application()
        .await
        .map_err(|e| failed(e, "discord_error"))?;
    if !app.content_intent {
        return Err(intent_off());
    }

    job.set_phase("messages");
    let channel = resolve_thread(&client, &link).await?;
    let thread_id = text(&channel, "id").unwrap_or_default();
    let guild_id = text(&channel, "guild_id").unwrap_or(link.guild_id);
    let window = newest_messages(job, &client, &thread_id).await?;
    let names = guild_names(&ctx, &client, &guild_id).await?;
    let parent = text(&channel, "parent_id");
    let parent_info = parent.as_ref().and_then(|p| names.channels.get(p));
    let root = match window.root {
        Some(root) => Some(root),
        None if number(&channel, "type") == PRIVATE_THREAD => None,
        None => fetch_root(&client, &thread_id, parent.as_deref(), parent_info).await?,
    };
    let has_root = root.is_some();
    let raw: Vec<Value> = root.into_iter().chain(window.messages).collect();
    if raw.is_empty() {
        return Err(coded("missing_history", "Discord returned no messages"));
    }
    job.check_alive().await?;

    let ids: Vec<u64> = raw.iter().map(snowflake).collect();
    let ts = assign_ts(&ids);
    if lost_content(&job.stored_messages().await?, &ts, &raw, &app.bot_user_id) {
        return Err(intent_off());
    }
    // The intent may have been switched off while the messages were fetched.
    if !client
        .content_intent()
        .await
        .map_err(|e| failed(e, "discord_error"))?
    {
        return Err(intent_off());
    }

    // From here on the data is good. A duplicate row is merged away only now.
    let link = DiscordLink {
        guild_id: guild_id.clone(),
        channel_id: thread_id.clone(),
        message_id: None,
    }
    .to_thread_link();
    job.ensure_key(&link, MergeRule::WithMessages).await?;
    let me = app.owner_id.as_ref().map(|id| format!("U{id}"));
    job.save_identity(&guild_id, me.as_deref().unwrap_or(""))
        .await;

    let title = text(&channel, "name");
    let md = md_names(&raw, &names, &thread_id, title.as_deref());
    let messages = raw
        .iter()
        .zip(&ts)
        .map(|(m, ts)| {
            to_message(
                m,
                ts,
                &app.bot_user_id,
                me.as_deref(),
                &md,
                &link.canonical_url,
            )
        })
        .collect();
    let thread = FetchedThread {
        team_id: guild_id,
        team_name: names.name.clone(),
        channel_name: parent_info.map(|c| c.name.clone()),
        messages,
        users: users(&raw, &app),
        users_always: true,
        files_ok: true,
        suggested_title: title,
        keep_before: window
            .truncated
            .then(|| ts.get(has_root as usize).cloned())
            .flatten(),
        truncated: window.truncated,
        link,
    };
    let late = Cdn {
        http: ctx.http,
        client: ctx.cdn,
    };
    Ok((thread, Box::new(late)))
}

/// The thread channel behind a link: X itself, or the thread started from
/// message M of channel X.
async fn resolve_thread(client: &DiscordClient, link: &DiscordLink) -> Result<Value, Fail> {
    let channel = client
        .channel(&link.channel_id)
        .await
        .map_err(|e| failed(e, "channel_not_found"))?;
    let kind = number(&channel, "type");
    if THREADS.contains(&kind) {
        return Ok(channel);
    }
    if DMS.contains(&kind) {
        return Err(coded(
            "dm_unsupported",
            crate::slack_threads::link::DM_UNSUPPORTED_MESSAGE,
        ));
    }
    let Some(message_id) = &link.message_id else {
        return Err(coded("not_a_thread", "the link is a channel, not a thread"));
    };
    // A deleted message can leave its thread behind, under the same id.
    let thread_id = if FORUMS.contains(&kind) {
        message_id.clone()
    } else {
        match client.message(&link.channel_id, message_id).await {
            Ok(m) => match m.get("thread").and_then(|t| text(t, "id")) {
                Some(id) => id,
                None if number(&m, "flags") & HAS_THREAD != 0 => message_id.clone(),
                None => return Err(coded("no_thread", "the message has no thread")),
            },
            Err(DiscordError::NotFound { .. }) => message_id.clone(),
            Err(e) => return Err(failed(e, "thread_not_found")),
        }
    };
    let thread = client
        .channel(&thread_id)
        .await
        .map_err(|e| failed(e, "thread_not_found"))?;
    if !THREADS.contains(&number(&thread, "type")) {
        return Err(coded("no_thread", "the message has no thread"));
    }
    Ok(thread)
}

/// Messages of a thread without its root, oldest first.
#[derive(Debug, Default)]
struct Window {
    /// The thread's first message, when it came along.
    root: Option<Value>,
    messages: Vec<Value>,
    truncated: bool,
}

/// The newest [`MAX_MESSAGES`] messages. Any failing page fails the fetch.
async fn newest_messages(
    job: &Job<'_>,
    client: &DiscordClient,
    thread_id: &str,
) -> Result<Window, Fail> {
    let mut window = Window::default();
    let mut oldest: Option<u64> = None;
    // One more than is kept, to know the neighbour of the oldest one.
    while window.messages.len() <= MAX_MESSAGES {
        job.check_alive().await?;
        // Each page starts with the oldest message known so far. A bot that can't
        // read the history (any more) gets an empty page too, so emptiness never
        // proves the end; a page with that message and nothing older does.
        let before = oldest.map(|id| id.saturating_add(1).to_string());
        let page = client
            .messages_before(thread_id, before.as_deref())
            .await
            .map_err(|e| failed(e, "thread_not_found"))?;
        let Some(last) = page.last().map(snowflake) else {
            return Err(coded("missing_history", "Discord returned no messages"));
        };
        if oldest == Some(last) {
            break;
        }
        let known = oldest.replace(last);
        for m in page {
            if known == Some(snowflake(&m)) {
                continue;
            }
            if text(&m, "id").as_deref() == Some(thread_id) {
                window.root = Some(m);
            } else if number(&m, "type") == THREAD_STARTER {
                let root = m.get("referenced_message").filter(|r| {
                    r.get("author").is_some() && text(r, "id").as_deref() == Some(thread_id)
                });
                window.root = window.root.or_else(|| root.cloned());
            } else if KEPT_TYPES.contains(&number(&m, "type")) {
                window.messages.push(m);
            }
        }
        job.progress(window.messages.len().min(MAX_MESSAGES), None);
        if last.to_string() == thread_id {
            break; // Nothing is older than the thread itself.
        }
    }
    if window.messages.len() > MAX_MESSAGES {
        window.truncated = true;
        let neighbour = snowflake(&window.messages[MAX_MESSAGES]);
        window.messages.truncate(MAX_MESSAGES);
        // `assign_ts` tells messages of the same millisecond apart by their
        // order, which a cut between them would change: leave them to the
        // stored copy.
        while window
            .messages
            .last()
            .is_some_and(|m| same_ms(snowflake(m), neighbour))
        {
            window.messages.pop();
        }
    }
    window.messages.reverse();
    Ok(window)
}

/// The first message of a public thread: in the thread itself for a forum or
/// media post, else in the parent channel, with the thread's id. Only
/// "Unknown Message" means there is none: giving up on any other error would
/// delete the stored one.
async fn fetch_root(
    client: &DiscordClient,
    thread_id: &str,
    parent: Option<&str>,
    parent_info: Option<&GuildChannel>,
) -> Result<Option<Value>, Fail> {
    let is_forum = parent_info.map(|p| FORUMS.contains(&p.kind));
    let in_thread = (is_forum != Some(false)).then_some(thread_id);
    let in_parent = parent.filter(|_| is_forum != Some(true));
    for channel in in_thread.into_iter().chain(in_parent) {
        match client.message(channel, thread_id).await {
            Ok(m) => return Ok(Some(m)),
            Err(DiscordError::NotFound {
                code: UNKNOWN_MESSAGE,
            }) => {}
            Err(e) => return Err(failed(e, "channel_not_found")),
        }
    }
    Ok(None)
}

/// Names that can't be read stay as last known: ids in their place would change
/// the text of stored messages and drop its translation. Without known names,
/// those the bot may not read show as ids and any other failure fails the fetch.
async fn guild_names(
    ctx: &DiscordCtx,
    client: &DiscordClient,
    guild: &str,
) -> Result<GuildNames, Fail> {
    if let Some(names) = ctx.guilds.fresh(guild) {
        return Ok(names);
    }
    let last = ctx.guilds.last(guild);
    match load_guild_names(client, guild, last.clone().unwrap_or_default()).await {
        Ok((names, complete)) => {
            ctx.guilds.put(guild, names.clone(), complete);
            Ok(names)
        }
        Err(e) => last.ok_or_else(|| failed(e, "discord_error")),
    }
}

/// `false` = some names may not be read, those of `last` are kept.
async fn load_guild_names(
    client: &DiscordClient,
    guild: &str,
    last: GuildNames,
) -> Result<(GuildNames, bool), DiscordError> {
    fn readable<T>(r: Result<T, DiscordError>) -> Result<Option<T>, DiscordError> {
        match r {
            Err(DiscordError::Forbidden { .. } | DiscordError::NotFound { .. }) => Ok(None),
            r => r.map(Some),
        }
    }
    let info = readable(client.guild(guild).await)?;
    let channels = readable(client.guild_channels(guild).await)?;
    let roles = readable(client.guild_roles(guild).await)?;
    let complete = info.is_some() && channels.is_some() && roles.is_some();
    let named = |v: &Value| Some((text(v, "id")?, text(v, "name")?));
    let channel = |c: &Value| {
        let (id, name) = named(c)?;
        let kind = number(c, "type");
        Some((id, GuildChannel { name, kind }))
    };
    let names = GuildNames {
        name: info.map_or(last.name, |g| text(&g, "name")),
        channels: channels.map_or(last.channels, |l| l.iter().filter_map(channel).collect()),
        roles: roles.map_or(last.roles, |l| l.iter().filter_map(named).collect()),
    };
    Ok((names, complete))
}

/// Second guard against a switched-off intent, on Discord's own fields: other
/// people's messages that had text or files and are all blank now. Messages
/// mentioning the bot keep their content, and stickers / forwards have none.
fn lost_content(
    stored: &HashMap<String, StoredMessage>,
    ts: &[String],
    raw: &[Value],
    bot_id: &str,
) -> bool {
    let is_bot = |u: &Value| text(u, "id").as_deref() == Some(bot_id);
    let mut had_content = raw
        .iter()
        .zip(ts)
        .filter(|(m, ts)| {
            stored
                .get(*ts)
                .is_some_and(|s| !s.text_raw.is_empty() || !s.file_ids.is_empty())
                && !m.get("author").is_some_and(is_bot)
                && !items(m, "mentions").iter().any(is_bot)
                && items(m, "sticker_items").is_empty()
                && items(m, "message_snapshots").is_empty()
        })
        .map(|(m, _)| m)
        .peekable();
    had_content.peek().is_some()
        && had_content.all(|m| {
            text(m, "content").is_none()
                && ["embeds", "attachments", "components"]
                    .iter()
                    .all(|k| items(m, k).is_empty())
                && m.get("poll").is_none_or(Value::is_null)
        })
}

fn md_names(raw: &[Value], guild: &GuildNames, thread_id: &str, title: Option<&str>) -> MdNames {
    let mut names = MdNames::default();
    for u in raw.iter().flat_map(|m| items(m, "mentions")) {
        if let (Some(id), Some(name)) = (text(u, "id"), user_name(u)) {
            names.users.insert(id, name);
        }
    }
    names.roles = guild.roles.clone();
    for (id, c) in &guild.channels {
        names.channels.insert(id.clone(), c.name.clone());
    }
    if let Some(title) = title {
        names.channels.insert(thread_id.into(), title.into());
    }
    names
}

/// Who a message is from, besides our own bot: a person is a user; webhooks and
/// other bots carry their own name and icon.
fn is_person(m: &Value) -> bool {
    let bot = m.pointer("/author/bot").and_then(Value::as_bool);
    bot != Some(true) && text(m, "webhook_id").is_none()
}

fn to_message(
    m: &Value,
    ts: &str,
    bot_id: &str,
    me: Option<&str>,
    names: &MdNames,
    permalink: &str,
) -> FetchedMessage {
    let author = m.get("author").unwrap_or(&Value::Null);
    let author_id = text(author, "id");
    let via_bot = author_id.as_deref() == Some(bot_id);
    let user_id = match me {
        Some(me) if via_bot => Some(me.to_string()),
        _ if is_person(m) => author_id.as_ref().map(|id| format!("U{id}")),
        _ => None,
    };
    let is_user = user_id.is_some();
    FetchedMessage {
        ts: ts.to_string(),
        bot_id: author_id.filter(|_| !is_user).map(|id| format!("B{id}")),
        author_name: user_name(author).filter(|_| !is_user),
        author_icon_url: avatar_url(author).filter(|_| !is_user),
        user_id,
        subtype: via_bot.then(|| VIA_BOT.to_string()),
        text: message_text(m, names),
        edited_ts: text(m, "edited_timestamp")
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
            .map(|t| format!("{:010}.{:06}", t.timestamp(), t.timestamp_subsec_micros())),
        reactions: items(m, "reactions")
            .iter()
            .filter_map(|r| {
                Some(SlackReaction {
                    name: text(r.get("emoji")?, "name")?,
                    count: number(r, "count").max(1),
                })
            })
            .collect(),
        files: items(m, "attachments")
            .iter()
            .filter_map(|a| to_file(a, ts, permalink))
            .collect(),
    }
}

/// `url` is signed and expires: it stays in memory, never in the DB.
fn to_file(a: &Value, ts: &str, permalink: &str) -> Option<RemoteFile> {
    let id = text(a, "id")?;
    let name = text(a, "filename").unwrap_or_else(|| id.clone());
    let filetype = name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    Some(RemoteFile {
        slack_file_id: id,
        message_ts: ts.to_string(),
        title: text(a, "title"),
        mime: text(a, "content_type"),
        filetype,
        size: number(a, "size"),
        remote_updated: None,
        permalink: Some(permalink.to_string()),
        width: a.get("width").and_then(Value::as_i64),
        height: a.get("height").and_then(Value::as_i64),
        mode: None,
        url: text(a, "url"),
        name,
    })
}

/// The owner, the authors and everyone mentioned. The owner comes first with
/// `is_bot = false`: messages posted by the bot are stored as theirs.
fn users(raw: &[Value], app: &AppInfo) -> Vec<FetchedUser> {
    let mut out: Vec<FetchedUser> = Vec::new();
    let mut add = |user: FetchedUser| {
        if !out.iter().any(|u| u.user_id == user.user_id) {
            out.push(user);
        }
    };
    let authors = raw.iter().filter(|m| is_person(m)).map(|m| &m["author"]);
    let mentioned = raw.iter().flat_map(|m| items(m, "mentions"));
    let seen: Vec<&Value> = authors.chain(mentioned).collect();
    if let Some(id) = &app.owner_id {
        // A team's owner may come without a profile.
        let owner = seen.iter().find(|u| text(u, "id").as_ref() == Some(id));
        add(FetchedUser {
            user_id: format!("U{id}"),
            display_name: app
                .owner_name
                .clone()
                .or_else(|| owner.and_then(|u| user_name(u))),
            real_name: owner.and_then(|u| text(u, "username")),
            avatar_url: app
                .owner_avatar_url
                .clone()
                .or_else(|| owner.and_then(|u| avatar_url(u))),
            is_bot: false,
        });
    }
    for u in seen {
        let Some(id) = text(u, "id") else { continue };
        add(FetchedUser {
            user_id: format!("U{id}"),
            display_name: user_name(u),
            real_name: text(u, "username"),
            avatar_url: avatar_url(u),
            is_bot: u.get("bot").and_then(Value::as_bool) == Some(true),
        });
    }
    out
}

/// Everything but the files came with the messages.
#[derive(Clone)]
struct Cdn {
    http: Arc<DiscordHttp>,
    client: reqwest::Client,
}

impl LateSteps for Cdn {
    fn downloader(&self) -> Arc<dyn Downloader> {
        Arc::new(self.clone())
    }
}

/// Discord files need no token; only its CDN hosts are asked.
#[async_trait]
impl Downloader for Cdn {
    fn check_host(&self, url: &str) -> Result<(), &'static str> {
        if cdn_allowed(&self.http, url) {
            Ok(())
        } else {
            Err("file host is not a Discord CDN host")
        }
    }

    async fn get(&self, url: &str) -> Result<reqwest::Response, String> {
        cdn_get(&self.http, &self.client, url)
            .await
            .map_err(|e| e.to_string())
    }

    fn idle_timeout(&self) -> Duration {
        self.http.download_idle_timeout
    }
}

#[cfg(test)]
#[path = "fetch_tests.rs"]
mod tests;
