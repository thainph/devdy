//! Discord source of the saved threads: link parsing, REST client and the
//! conversion of Discord messages to the Slack shape the `slack_*` tables hold.

pub mod api;
pub(super) mod fetch;
pub mod link;
pub mod markdown;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Reads the bot token. `Err` = the credential storage can't be read.
pub type TokenLookup = Arc<dyn Fn() -> Result<Option<String>, String> + Send + Sync>;

/// Production lookup: the OS Keychain.
pub fn keychain_token() -> TokenLookup {
    Arc::new(|| {
        crate::secrets::get_discord_bot_token()
            .map_err(|_| "credential storage unavailable".to_string())
    })
}

/// What a Discord fetch needs (cheap to clone). The default has no token.
#[derive(Clone)]
pub struct DiscordCtx {
    pub http: Arc<api::DiscordHttp>,
    /// Token-less client for files and avatars.
    pub cdn: reqwest::Client,
    pub token: TokenLookup,
    guilds: GuildCache,
}

impl DiscordCtx {
    pub fn new(http: api::DiscordHttp, token: TokenLookup) -> Self {
        DiscordCtx {
            cdn: api::cdn_client(&http),
            http: Arc::new(http),
            token,
            guilds: GuildCache::default(),
        }
    }
}

impl Default for DiscordCtx {
    fn default() -> Self {
        DiscordCtx::new(api::DiscordHttp::default(), Arc::new(|| Ok(None)))
    }
}

/// Names of a server, its channels and roles.
#[derive(Clone, Default)]
struct GuildNames {
    name: Option<String>,
    channels: HashMap<String, GuildChannel>,
    roles: HashMap<String, String>,
}

#[derive(Clone)]
struct GuildChannel {
    name: String,
    kind: i64,
}

const GUILD_CACHE_MAX_AGE: Duration = Duration::from_secs(10 * 60);

/// Guild names by guild id, in memory only.
#[derive(Clone, Default)]
struct GuildCache(Arc<Mutex<HashMap<String, (Instant, GuildNames)>>>);

impl GuildCache {
    fn get(&self, guild: &str) -> Option<GuildNames> {
        let map = self.0.lock().ok()?;
        map.get(guild)
            .filter(|(at, _)| at.elapsed() < GUILD_CACHE_MAX_AGE)
            .map(|(_, names)| names.clone())
    }

    fn put(&self, guild: &str, names: GuildNames) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(guild.to_string(), (Instant::now(), names));
        }
    }
}
