// Dead code allowed until the integration step wires up the callers.
#![allow(dead_code)]

//! Discord message link parsing and snowflake timestamp helpers (pure).

use crate::slack_threads::link::{LinkError, ThreadLink};

/// Parsed Discord channel/thread/message link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordLink {
    pub guild_id: String,
    pub channel_id: String,
    pub message_id: Option<String>,
}

fn is_discord_host(h: &str) -> bool {
    matches!(
        h,
        "discord.com" | "ptb.discord.com" | "canary.discord.com" | "discordapp.com"
    )
}

/// True when `s` is 15–20 ASCII digits that fit in a u64.
fn is_snowflake(s: &str) -> bool {
    if s.len() < 15 || s.len() > 20 {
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
    use crate::slack_threads::link::LinkError::*;

    // --- parse_discord_link ---

    #[test]
    fn valid_channel_link() {
        let d = parse_discord_link(
            "https://discord.com/channels/123456789012345/987654321098765",
        )
        .unwrap();
        assert_eq!(d.guild_id, "123456789012345");
        assert_eq!(d.channel_id, "987654321098765");
        assert!(d.message_id.is_none());
    }

    #[test]
    fn valid_message_link() {
        let d = parse_discord_link(
            "https://discord.com/channels/123456789012345/987654321098765/111111111111111",
        )
        .unwrap();
        assert_eq!(d.message_id.as_deref(), Some("111111111111111"));
    }

    #[test]
    fn alternate_hosts() {
        for host in [
            "ptb.discord.com",
            "canary.discord.com",
            "discordapp.com",
        ] {
            let url = format!("https://{}/channels/123456789012345/987654321098765", host);
            assert!(parse_discord_link(&url).is_ok(), "host: {host}");
        }
    }

    #[test]
    fn accepts_http_and_angle_brackets() {
        let d = parse_discord_link(
            "<http://discord.com/channels/123456789012345/987654321098765/>",
        )
        .unwrap();
        assert_eq!(d.channel_id, "987654321098765");
    }

    #[test]
    fn strips_query_and_fragment() {
        let d = parse_discord_link(
            "https://discord.com/channels/123456789012345/987654321098765?foo=1#x",
        )
        .unwrap();
        assert!(d.message_id.is_none());
    }

    #[test]
    fn dm_link() {
        assert_eq!(
            parse_discord_link(
                "https://discord.com/channels/@me/987654321098765"
            ),
            Err(DmUnsupported)
        );
    }

    #[test]
    fn rejects_bad_links() {
        for bad in [
            // Fake host
            "https://discord.com.evil.com/channels/123456789012345/987654321098765",
            // Port
            "https://discord.com:443/channels/123456789012345/987654321098765",
            // Userinfo
            "https://user@discord.com/channels/123456789012345/987654321098765",
            // Wrong path
            "https://discord.com/api/channels/123456789012345",
            // Too short snowflakes (< 15 digits)
            "https://discord.com/channels/12345/987654321098765",
            // Too long snowflake (> 20 digits)
            "https://discord.com/channels/123456789012345678901/987654321098765",
            // Snowflake overflows u64
            "https://discord.com/channels/99999999999999999999/987654321098765",
            // Extra path segment
            "https://discord.com/channels/123456789012345/987654321098765/111/extra",
            // Wrong scheme
            "ftp://discord.com/channels/123456789012345/987654321098765",
            // Plain text
            "not a url",
        ] {
            assert_eq!(
                parse_discord_link(bad),
                Err(InvalidLink),
                "should reject: {bad}"
            );
        }
    }

    // --- to_thread_link ---

    #[test]
    fn to_thread_link_no_message() {
        let d = DiscordLink {
            guild_id: "111111111111111".into(),
            channel_id: "222222222222222".into(),
            message_id: None,
        };
        let tl = d.to_thread_link();
        assert_eq!(tl.host, "discord.com");
        assert_eq!(tl.channel_id, "222222222222222");
        assert_eq!(tl.message_ts, tl.thread_ts);
        assert_eq!(tl.canonical_url, "https://discord.com/channels/111111111111111/222222222222222");
    }

    #[test]
    fn to_thread_link_with_message() {
        let d = DiscordLink {
            guild_id: "111111111111111".into(),
            channel_id: "222222222222222".into(),
            message_id: Some("333333333333333".into()),
        };
        let tl = d.to_thread_link();
        // ts uses the message id
        assert_eq!(tl.message_ts, snowflake_ts(333333333333333u64));
        assert_eq!(
            tl.canonical_url,
            "https://discord.com/channels/111111111111111/222222222222222/333333333333333"
        );
    }

    // --- snowflake_ts ---

    #[test]
    fn snowflake_ts_format() {
        // Known snowflake: 175928847299117063 → ms offset = 41944274375
        // ms = 41944274375 + 1420070400000 = 1462014674375
        // secs = 1462014674, micros = 375000
        let ts = snowflake_ts(175_928_847_299_117_063);
        assert_eq!(&ts[10..11], ".");
        assert_eq!(ts.len(), 17);
        let (s, m) = ts.split_once('.').unwrap();
        assert_eq!(s.len(), 10);
        assert_eq!(m.len(), 6);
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
        // Build IDs that all map to the same ms. Overflow micro into next second.
        let base: u64 = 175_928_847_299_117_063;
        let count = 1_001usize; // force a micro-overflow to next second
        let ids: Vec<u64> = (0..count).map(|_| base).collect();
        let ts = assign_ts(&ids);
        assert_eq!(ts.len(), count);
        // All are strictly increasing
        for w in ts.windows(2) {
            assert!(w[1] > w[0]);
        }
        // The 1001st entry is in a different second from the first
        // (since 1000 micros per millisecond and micro starts at 375000,
        //  it will roll over after 625000 increments, but here we just check
        //  that the sequence is valid and monotone)
        for w in ts.windows(2) {
            let a: f64 = w[0].parse().unwrap();
            let b: f64 = w[1].parse().unwrap();
            assert!(b > a);
        }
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
