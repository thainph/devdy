// Dead code allowed until the integration step wires up the callers.
#![allow(dead_code)]

//! Which service a saved thread comes from, derived from its URL.

use serde::{Deserialize, Serialize};

use crate::slack_threads::discord::link::{DiscordLink, parse_discord_link};
use crate::slack_threads::link::{LinkError, ThreadLink, parse_thread_link};

/// Source platform of a saved thread (inferred from `thread_url`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Slack,
    Discord,
}

impl Provider {
    /// Infer the provider from a saved `thread_url`. Defaults to `Slack`.
    ///
    /// Also handles links already stored by the fetch layer (e.g.
    /// `https://discord.com/channels/…`).
    pub fn from_url(url: Option<&str>) -> Provider {
        let Some(url) = url else {
            return Provider::Slack;
        };
        // Strip scheme.
        let after_scheme = url.find("://").map(|i| &url[i + 3..]).unwrap_or(url);
        // Host is everything up to the first `/`, `?`, `#`, or `:`.
        let host = after_scheme
            .split(['/', '?', '#', ':'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            host.as_str(),
            "discord.com" | "ptb.discord.com" | "canary.discord.com" | "discordapp.com"
        ) {
            Provider::Discord
        } else {
            Provider::Slack
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Slack => "slack",
            Provider::Discord => "discord",
        }
    }
}

/// Result of parsing a thread link that may be Slack or Discord.
#[derive(Debug, PartialEq)]
pub struct ParsedLink {
    pub provider: Provider,
    pub link: ThreadLink,
    pub discord: Option<DiscordLink>,
}

/// Parse a Slack or Discord thread link.
///
/// Tries Slack first. A Slack `DmUnsupported` is returned immediately.
/// If the link is not a Slack link, Discord is tried.
pub fn parse_link(input: &str) -> Result<ParsedLink, LinkError> {
    match parse_thread_link(input) {
        Ok(link) => {
            return Ok(ParsedLink {
                provider: Provider::Slack,
                link,
                discord: None,
            })
        }
        Err(LinkError::DmUnsupported) => return Err(LinkError::DmUnsupported),
        Err(LinkError::InvalidLink) => {}
    }
    let discord = parse_discord_link(input)?;
    let link = discord.to_thread_link();
    Ok(ParsedLink {
        provider: Provider::Discord,
        link,
        discord: Some(discord),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_url_discord_hosts() {
        for url in [
            "https://discord.com/channels/111/222",
            "https://ptb.discord.com/channels/111/222",
            "https://canary.discord.com/channels/111/222",
            "https://discordapp.com/channels/111/222",
        ] {
            assert_eq!(
                Provider::from_url(Some(url)),
                Provider::Discord,
                "{url}"
            );
        }
    }

    #[test]
    fn from_url_slack_and_missing() {
        assert_eq!(
            Provider::from_url(Some("https://malme.slack.com/archives/C1/p123")),
            Provider::Slack
        );
        assert_eq!(Provider::from_url(None), Provider::Slack);
        assert_eq!(Provider::from_url(Some("")), Provider::Slack);
    }

    #[test]
    fn from_url_rejects_fake_discord_host() {
        assert_eq!(
            Provider::from_url(Some("https://discord.com.evil.com/channels/111/222")),
            Provider::Slack
        );
    }

    #[test]
    fn parse_link_slack_first() {
        let r = parse_link(
            "https://malme.slack.com/archives/C0B83GHDTFG/p1789877283026359",
        )
        .unwrap();
        assert_eq!(r.provider, Provider::Slack);
        assert!(r.discord.is_none());
    }

    #[test]
    fn parse_link_discord() {
        let r = parse_link(
            "https://discord.com/channels/123456789012345/987654321098765",
        )
        .unwrap();
        assert_eq!(r.provider, Provider::Discord);
        assert!(r.discord.is_some());
        assert_eq!(r.link.host, "discord.com");
    }

    #[test]
    fn parse_link_slack_dm_is_dm_error() {
        assert_eq!(
            parse_link(
                "https://malme.slack.com/archives/D0B83GHDTFG/p1789877283026359"
            ),
            Err(LinkError::DmUnsupported)
        );
    }

    #[test]
    fn parse_link_discord_dm_is_dm_error() {
        assert_eq!(
            parse_link("https://discord.com/channels/@me/987654321098765"),
            Err(LinkError::DmUnsupported)
        );
    }

    #[test]
    fn parse_link_invalid() {
        assert_eq!(parse_link("not a link"), Err(LinkError::InvalidLink));
    }

    #[test]
    fn as_str() {
        assert_eq!(Provider::Slack.as_str(), "slack");
        assert_eq!(Provider::Discord.as_str(), "discord");
    }

    #[test]
    fn serde_round_trip() {
        let s = serde_json::to_string(&Provider::Discord).unwrap();
        assert_eq!(s, r#""discord""#);
        let p: Provider = serde_json::from_str(&s).unwrap();
        assert_eq!(p, Provider::Discord);
        let p: Provider = serde_json::from_str(r#""slack""#).unwrap();
        assert_eq!(p, Provider::Slack);
    }
}
