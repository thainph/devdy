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
    lookup: TokenLookup,
    guilds: GuildCache,
}

impl DiscordCtx {
    pub fn new(http: api::DiscordHttp, lookup: TokenLookup) -> Self {
        DiscordCtx {
            cdn: api::cdn_client(&http),
            http: Arc::new(http),
            lookup,
            guilds: GuildCache::default(),
        }
    }

    /// The bot token. The Keychain read may block (first access), keep it off
    /// the runtime.
    pub async fn token(&self) -> Result<Option<String>, String> {
        let lookup = self.lookup.clone();
        tokio::task::spawn_blocking(move || lookup())
            .await
            .unwrap_or_else(|_| Err("credential storage unavailable".into()))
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
struct GuildCache(Arc<Mutex<HashMap<String, CachedNames>>>);

struct CachedNames {
    at: Instant,
    /// Nothing was left out for lack of permission: no need to ask again soon.
    complete: bool,
    names: GuildNames,
}

impl GuildCache {
    fn fresh(&self, guild: &str) -> Option<GuildNames> {
        let map = self.0.lock().ok()?;
        map.get(guild)
            .filter(|c| c.complete && c.at.elapsed() < GUILD_CACHE_MAX_AGE)
            .map(|c| c.names.clone())
    }

    /// What was read last, however old.
    fn last(&self, guild: &str) -> Option<GuildNames> {
        let map = self.0.lock().ok()?;
        map.get(guild).map(|c| c.names.clone())
    }

    fn put(&self, guild: &str, names: GuildNames, complete: bool) {
        if let Ok(mut map) = self.0.lock() {
            let cached = CachedNames {
                at: Instant::now(),
                complete,
                names,
            };
            map.insert(guild.to_string(), cached);
        }
    }
}
