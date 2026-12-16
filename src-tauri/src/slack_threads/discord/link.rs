//! Discord message link parsing and snowflake timestamp helpers (pure).
//!
//! `link_vectors.json` is shared with the frontend check of the same links.

// Nothing calls this yet; the integration step removes the allow.
#![allow(dead_code)]

use crate::slack_threads::link::{LinkError, ThreadLink};

/// Parsed Discord channel/thread/message link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordLink {
    pub guild_id: String,
    pub channel_id: String,
    pub message_id: Option<String>,
}

pub fn is_discord_host(h: &str) -> bool {
    matches!(
        h,
        "discord.com" | "ptb.discord.com" | "canary.discord.com" | "discordapp.com"
    )
}

/// 15–20 ASCII digits that fit in a u64, without a leading zero (one id, one spelling).
fn is_snowflake(s: &str) -> bool {
    if s.len() < 15 || s.len() > 20 || s.starts_with('0') {
        return false;
    }
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    s.parse::<u64>().is_ok()
}

/// Parse a Discord message / channel link.
///
/// Accepts `discord.com`, `ptb.discord.com`, `canary.discord.com`,
/// `discordapp.com`; http or https; optional `<…>` wrapping; strips query,
/// fragment and trailing `/`. Rejects ports, userinfo and fake hosts like
/// `discord.com.evil.com`. `/channels/@me/…` → `DmUnsupported`.
pub fn parse_discord_link(input: &str) -> Result<DiscordLink, LinkError> {
    use LinkError::*;

    let mut s = input.trim();
    if let Some(inner) = s.strip_prefix('<').and_then(|x| x.strip_suffix('>')) {
        s = inner.trim();
    }

    let (scheme, rest) = s.split_once("://").ok_or(InvalidLink)?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return Err(InvalidLink);
    }

    // Strip fragment.
    let rest = rest.split('#').next().unwrap_or(rest);

    // Host ends at first `/` or `?`.
    let host_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let host_part = &rest[..host_end];

    // Reject userinfo.
    if host_part.contains('@') {
        return Err(InvalidLink);
    }
    // Reject port.
    if host_part.contains(':') {
        return Err(InvalidLink);
    }

    let host = host_part.to_ascii_lowercase();
    if !is_discord_host(&host) {
        return Err(InvalidLink);
    }

    let tail = &rest[host_end..];
    let path = tail.split('?').next().unwrap_or(tail);
    let path = path.strip_suffix('/').unwrap_or(path);

    let after = path.strip_prefix("/channels/").ok_or(InvalidLink)?;

    let parts: Vec<&str> = after.split('/').collect();
    match parts.as_slice() {
        ["@me", ..] => Err(DmUnsupported),
        [guild, channel] if is_snowflake(guild) && is_snowflake(channel) => Ok(DiscordLink {
            guild_id: guild.to_string(),
            channel_id: channel.to_string(),
            message_id: None,
        }),
        [guild, channel, message]
            if is_snowflake(guild) && is_snowflake(channel) && is_snowflake(message) =>
        {
            Ok(DiscordLink {
                guild_id: guild.to_string(),
                channel_id: channel.to_string(),
                message_id: Some(message.to_string()),
            })
        }
        _ => Err(InvalidLink),
    }
}

impl DiscordLink {
    /// Convert to the `ThreadLink` shape stored in `slack_threads`.
    ///
    /// `host = "discord.com"`, `channel_id = X`, `message_ts = thread_ts =
    /// snowflake_ts(M if present, else X)`, `canonical_url` retains `/<M>`.
    pub fn to_thread_link(&self) -> ThreadLink {
        let ts_id: u64 = self
            .message_id
            .as_deref()
            .unwrap_or(&self.channel_id)
            .parse()
            .unwrap_or(0);
        let ts = snowflake_ts(ts_id);
        let canonical_url = if let Some(msg) = &self.message_id {
            format!(
                "https://discord.com/channels/{}/{}/{}",
                self.guild_id, self.channel_id, msg
            )
        } else {
            thread_url(&self.guild_id, &self.channel_id)
        };
        ThreadLink {
            host: "discord.com".to_string(),
            channel_id: self.channel_id.clone(),
            message_ts: ts.clone(),
            thread_ts: ts,
            canonical_url,
        }
    }
}

/// `https://discord.com/channels/<guild_id>/<thread_id>`.
pub fn thread_url(guild_id: &str, thread_id: &str) -> String {
    format!("https://discord.com/channels/{}/{}", guild_id, thread_id)
}

/// Discord snowflake → `"ssssssssss.mmmmmm"` (10-digit seconds, 6-digit micros).
///
/// Discord epoch: 2015-01-01T00:00:00Z = 1420070400000 ms since Unix epoch.
/// Formula: `ms = (id >> 22) + 1420070400000`.
pub fn snowflake_ts(id: u64) -> String {
    let ms = (id >> 22).wrapping_add(1_420_070_400_000);
    let secs = ms / 1_000;
    let micros = (ms % 1_000) * 1_000;
    format!("{:010}.{:06}", secs, micros)
}

/// Assign strictly-increasing `ts` values to a slice of snowflake IDs (assumed
/// sorted ascending). When a raw `ts` would not be strictly greater than the
/// previous one, one microsecond is added, with carry into seconds.
pub fn assign_ts(sorted_ids: &[u64]) -> Vec<String> {
    let mut out = Vec::with_capacity(sorted_ids.len());
    let mut prev_secs: u64 = 0;
    let mut prev_micros: u64 = 0;
    let mut started = false;

    for &id in sorted_ids {
        let ms = (id >> 22).wrapping_add(1_420_070_400_000);
        let raw_secs = ms / 1_000;
        let raw_micros = (ms % 1_000) * 1_000;

        let (secs, micros) = if !started
            || raw_secs > prev_secs
            || (raw_secs == prev_secs && raw_micros > prev_micros)
        {
            (raw_secs, raw_micros)
        } else {
            let next = prev_micros + 1;
            if next >= 1_000_000 {
                (prev_secs + 1, 0)
            } else {
                (prev_secs, next)
            }
        };

        started = true;
        prev_secs = secs;
        prev_micros = micros;
        out.push(format!("{:010}.{:06}", secs, micros));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Vector {
        input: String,
        error: Option<String>,
        guild_id: Option<String>,
        channel_id: Option<String>,
        message_id: Option<String>,
        ts: Option<String>,
        url: Option<String>,
    }

    #[test]
    fn shared_vectors() {
        let vectors: Vec<Vector> = serde_json::from_str(include_str!("link_vectors.json")).unwrap();
        assert!(vectors.len() > 35);
        for v in vectors {
            match parse_discord_link(&v.input) {
                Err(e) => assert_eq!(Some(e.code()), v.error.as_deref(), "{}", v.input),
                Ok(d) => {
                    assert_eq!(v.error, None, "{}", v.input);
                    let link = d.to_thread_link();
                    assert_eq!(link.host, "discord.com");
                    assert_eq!(Some(&link.channel_id), v.channel_id.as_ref());
                    assert_eq!(Some(&link.message_ts), v.ts.as_ref(), "{}", v.input);
                    assert_eq!(link.thread_ts, link.message_ts);
                    assert_eq!(Some(&link.canonical_url), v.url.as_ref());
                    assert_eq!(Some(d.guild_id), v.guild_id);
                    assert_eq!(Some(d.channel_id), v.channel_id);
                    assert_eq!(d.message_id, v.message_id);
                }
            }
        }
    }

    // --- snowflake_ts ---

    #[test]
    fn snowflake_ts_known_value() {
        // The example of the Discord API docs: 2016-04-30 11:18:25.796 UTC.
        assert_eq!(snowflake_ts(175_928_847_299_117_063), "1462015105.796000");
        assert_eq!(snowflake_ts(u64::MAX).len(), 17);
    }

    #[test]
    fn snowflake_ts_zero() {
        // id=0 → ms = 1420070400000 → secs=1420070400, micros=0
        assert_eq!(snowflake_ts(0), "1420070400.000000");
    }

    // --- assign_ts ---

    #[test]
    fn assign_ts_strictly_increasing() {
        // Three IDs with the same millisecond bucket (same top 42 bits).
        let base: u64 = 175_928_847_299_117_063;
        let ids = vec![base, base, base];
        let ts = assign_ts(&ids);
        assert_eq!(ts.len(), 3);
        assert!(ts[1] > ts[0], "second must be strictly greater");
        assert!(ts[2] > ts[1], "third must be strictly greater");
    }

    #[test]
    fn assign_ts_micro_overflow() {
        // Millisecond 999 leaves 1000 slots before the next second.
        let mut ids = vec![999 << 22; 1_001];
        // Already passed by the carried value, so it is bumped as well.
        ids.push(1_000 << 22);
        ids.push(1_001 << 22);
        let ts = assign_ts(&ids);
        assert_eq!(ts[0], "1420070400.999000");
        assert_eq!(ts[999], "1420070400.999999");
        assert_eq!(ts[1_000], "1420070401.000000");
        assert_eq!(ts[1_001], "1420070401.000001");
        assert_eq!(ts[1_002], "1420070401.001000");
        assert!(ts.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn assign_ts_already_ascending() {
        // IDs with distinct milliseconds should produce ts values that
        // match raw snowflake_ts values directly.
        let ids = vec![
            175_928_847_299_117_063u64,
            175_928_847_299_117_063u64 + (1 << 22), // +1 ms
        ];
        let ts = assign_ts(&ids);
        assert_eq!(ts[0], snowflake_ts(ids[0]));
        assert_eq!(ts[1], snowflake_ts(ids[1]));
    }

    #[test]
    fn assign_ts_empty() {
        assert!(assign_ts(&[]).is_empty());
    }
}
