use anyhow::{anyhow, Result};
use keyring::Entry;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard};

const SERVICE_NAME: &str = "vn.papay.devdy";

/// The consolidated item's service. Debug builds (`pnpm dev`, "Devdy Dev") use
/// their own item: two processes sharing one item each keep a cached copy and
/// write the whole store back, so they would overwrite each other's secrets.
#[cfg(debug_assertions)]
const STORE_SERVICE: &str = "vn.papay.devdy.dev";
#[cfg(not(debug_assertions))]
const STORE_SERVICE: &str = SERVICE_NAME;

/// Single consolidated Keychain item that holds ALL PATs (GitHub + GitLab).
///
/// WHY ONE ITEM: on macOS every Keychain item has its own ACL bound to the app's
/// code signature. An ad-hoc / unsigned build gets a NEW signature on each
/// reinstall, so the OS re-prompts ("allow access…") for every item whose ACL no
/// longer matches. With one item per account the user was asked once *per
/// account*. Collapsing everything into ONE item means at most ONE prompt after a
/// reinstall, regardless of how many accounts are stored.
const STORE_KEY: &str = "devdy_secret_store_v1";

/// In-memory view of the consolidated store. Keyed by account id → PAT.
#[derive(Default, Serialize, Deserialize, Clone)]
struct SecretStore {
    /// Discord credentials stay local; never part of backup/sync payloads.
    #[serde(default)]
    discord_bot_token: Option<String>,
    /// Slack tokens by `slack_accounts.id`. Local like the Discord one.
    #[serde(default)]
    slack: HashMap<String, String>,
    #[serde(default)]
    github: HashMap<String, String>,
    #[serde(default)]
    gitlab: HashMap<String, String>,
    /// MCP server secrets, keyed by server_id → env/header VALUEs. Kept in the
    /// SAME consolidated item as PATs so the whole app costs at most ONE Keychain
    /// prompt after a reinstall (see WHY ONE ITEM above).
    #[serde(default)]
    mcp: HashMap<String, McpSecrets>,
    /// Server secrets (SSH private-key passphrase), keyed by server_id. Kept in
    /// the SAME consolidated item as PATs/MCP so the whole app costs at most ONE
    /// Keychain prompt after a reinstall (see WHY ONE ITEM above).
    #[serde(default)]
    servers: HashMap<String, ServerSecrets>,
    /// AWS account secrets, keyed by aws_account_id. Secret Access Key and
    /// Session Token live here; SQLite only stores non-secret metadata.
    #[serde(default)]
    aws: HashMap<String, AwsSecrets>,
    /// Remote Control (C1) secrets: the Host↔relay `auth_token` (SEC-001) and the
    /// per-device pairing `psk` values (SEC-002/BR-003), kept in the SAME
    /// consolidated item so the whole app costs at most ONE Keychain prompt.
    #[serde(default)]
    remote: RemoteSecrets,
    /// Google OAuth client (Drive + Gmail): the user-pasted Desktop-app
    /// client_id/client_secret. Persisted at the APP level and REUSED across
    /// connect/disconnect cycles, so switching accounts never re-prompts for the
    /// credentials — only a fresh consent is needed.
    #[serde(default)]
    google_client: Option<GoogleClientCreds>,
    /// Connected Google accounts, keyed by account id → long-lived refresh_token.
    /// Metadata (label/email/scope/default) lives in the `google_accounts` DB
    /// table; only the secret token is here. Multiple accounts allowed.
    #[serde(default)]
    google_accounts: HashMap<String, String>,
    /// LEGACY single-account field from the pre-multi-account design. Kept only
    /// so an existing connection migrates transparently into `google_accounts`
    /// on first read (see `take_legacy_google`). Never written anymore.
    #[serde(default)]
    google: Option<GoogleTokens>,
    /// Secret notes: sealed data only, never a plaintext title or content (see
    /// `crate::secret_vault`).
    #[serde(default)]
    secret_vault: crate::secret_vault::VaultData,
    /// Device pull sync: the login PSK derived from each source device's
    /// master password (hex), keyed by that device's id, kept after a pull the
    /// user asked to remember so the next pull needs no password. Never the
    /// password itself. (`sync` is taken by the legacy field below.)
    #[serde(default)]
    device_sync_keys: HashMap<String, String>,
    /// Device pull sync: this install's key (hex) for the HMAC of secret-bearing
    /// items in `sync_base`, so SQLite never holds a plain hash of a token.
    #[serde(default)]
    device_sync_hmac_key: Option<String>,
    /// Device pull sync undo: the secret part (JSON) of an item a sync changed,
    /// keyed by its `sync_history_items` id; removed with the history entry.
    #[serde(default)]
    device_sync_undo: HashMap<String, String>,
    /// Two-way sync membership (group key + relay token) written by builds
    /// before sync was removed. Only its presence is recorded — the value is
    /// discarded while parsing — and it is never written back, so the next
    /// persist drops it (see [`drop_legacy_sync`]).
    #[serde(default, rename = "sync", skip_serializing)]
    legacy_sync: Option<serde::de::IgnoredAny>,
    /// Per-process guard: `"<provider>:<account_id>"` keys we already attempted to
    /// migrate from a legacy per-account item. A denied or missing legacy read is
    /// recorded here so it is NEVER retried within the same run — otherwise a
    /// user who clicks "Deny" would be re-prompted on every subsequent git op.
    /// Not persisted (rebuilt each launch).
    #[serde(skip)]
    tried_legacy: std::collections::HashSet<String>,
    /// The Keychain item exists but could not be read (access denied, bad
    /// JSON): this in-memory store is an empty stand-in and must never be
    /// written back, or it would wipe the real item.
    #[serde(skip)]
    unreadable: bool,
}

/// Process-lifetime cache of the decrypted store.
///
/// The FIRST access reads the Keychain (the single possible prompt); every
/// get/set/delete afterwards works purely in memory, so no further prompts appear
/// while the app is running — even if the user clicked "Allow" (not "Always
/// Allow"). Cleared only when the process exits.
///
/// SECURITY: this retains PATs in RAM for the app lifetime. That is an
/// intentional trade-off for the "prompt once per reinstall" UX; the app already
/// forwards these tokens to the broker/shim, so the retention surface is the same
/// class of secret it already handles.
static CACHE: Mutex<Option<SecretStore>> = Mutex::new(None);

/// Serializes the first load so concurrent first callers share ONE Keychain
/// read (one prompt) without anyone holding `CACHE` while it is in flight.
static LOAD: Mutex<()> = Mutex::new(());

/// Version stamped on each snapshot of the store, taken under `CACHE` so the
/// order matches the order of the in-memory changes.
static VERSION: AtomicU64 = AtomicU64::new(0);

/// Version of the last snapshot written to the Keychain. Writes happen after
/// `CACHE` is released, so two writers may race: holding this lock while
/// writing, a snapshot older than the one already written is skipped (the
/// newer one already contains its change). Lock order: `CACHE` → `WRITTEN`.
static WRITTEN: Mutex<u64> = Mutex::new(0);

/// Memoized `legacy_exists` answers, `"<provider>:<account_id>"` → exists.
/// Kept accurate by `take_legacy` / `drop_legacy`, the only code that removes
/// legacy items.
static LEGACY_SEEN: LazyLock<Mutex<HashMap<String, bool>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Legacy migrations in progress (`tried_legacy` markers), so a concurrent
/// caller waits for the read instead of answering "no secret" meanwhile.
/// Never held while taking `CACHE`.
static MIGRATING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
static MIGRATED: Condvar = Condvar::new();

/// Claims a legacy migration (taken under `CACHE`, right after `tried_legacy`
/// records it); releasing it wakes the callers waiting on it.
struct Migrating(String);

impl Migrating {
    fn begin(marker: String) -> Self {
        MIGRATING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(marker.clone());
        Migrating(marker)
    }

    /// Wait until no migration for `marker` is in progress.
    fn wait(marker: &str) {
        let mut busy = MIGRATING.lock().unwrap_or_else(|e| e.into_inner());
        while busy.contains(marker) {
            busy = MIGRATED.wait(busy).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for Migrating {
    fn drop(&mut self) {
        MIGRATING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.0);
        MIGRATED.notify_all();
    }
}

enum Provider {
    Github,
    Gitlab,
}

fn store_entry() -> Result<Entry> {
    Ok(Entry::new(STORE_SERVICE, STORE_KEY)?)
}

/// Legacy per-account key format used before consolidation. Kept only so old
/// installs migrate transparently on first read.
fn legacy_key(provider: &Provider, account_id: &str) -> String {
    match provider {
        Provider::Github => format!("account_{}", account_id),
        Provider::Gitlab => format!("gitlab_account_{}", account_id),
    }
}

fn provider_tag(provider: &Provider) -> &'static str {
    match provider {
        Provider::Github => "github",
        Provider::Gitlab => "gitlab",
    }
}

/// Load the store into the cache if not already loaded. This is the ONLY place
/// that may trigger a Keychain password prompt (besides `loaded_strict`).
///
/// The Keychain read runs WITHOUT `CACHE` held (it can block on a prompt for
/// as long as the user leaves the dialog open); `LOAD` makes concurrent first
/// callers wait for that one read instead of each issuing their own.
fn ensure_loaded() {
    let _load = LOAD.lock().unwrap_or_else(|e| e.into_inner());
    if CACHE.lock().map(|g| g.is_some()).unwrap_or(true) {
        return;
    }
    let mut store = read_store().unwrap_or_else(|_| SecretStore {
        unreadable: true,
        ..Default::default()
    });
    drop_legacy_sync(&mut store);
    if let Ok(mut guard) = CACHE.lock() {
        if guard.is_none() {
            *guard = Some(store);
        }
    }
}

/// Lock the cache with the store loaded (`Some`).
fn lock_loaded() -> Result<MutexGuard<'static, Option<SecretStore>>> {
    {
        let guard = CACHE.lock().map_err(|_| anyhow!("secret cache poisoned"))?;
        if guard.is_some() {
            return Ok(guard);
        }
    }
    ensure_loaded();
    CACHE.lock().map_err(|_| anyhow!("secret cache poisoned"))
}

/// Load the store now, so the one possible Keychain prompt happens up front and
/// later callers (pollers, the broker on async workers) find it in memory.
/// Blocking: call from a blocking thread at startup.
pub fn preload() {
    ensure_loaded();
}

/// Apply `f` to the loaded store and persist the result. The change is made
/// and snapshotted under `CACHE`; the Keychain write happens after it is
/// released (see `WRITTEN` for ordering).
fn update<R>(f: impl FnOnce(&mut SecretStore) -> R) -> Result<R> {
    let (out, pending) = {
        let mut guard = lock_loaded()?;
        let store = guard.as_mut().expect("store loaded");
        let out = f(store);
        (out, snapshot(store)?)
    };
    pending.write()?;
    Ok(out)
}

/// The Keychain item, or an empty store when there is none yet. Fails when it
/// exists but cannot be read or parsed.
fn read_store() -> Result<SecretStore> {
    match store_entry()?.get_password() {
        Ok(json) => Ok(serde_json::from_str(&json)?),
        Err(keyring::Error::NoEntry) => Ok(seed_from_release()),
        Err(e) => Err(anyhow!("keychain unavailable: {e}")),
    }
}

/// A debug build without its own item yet starts from a copy of the release
/// app's (saved under its own service on the first write), so existing
/// accounts keep working in `pnpm dev`. Not the remote session: the dev app
/// would pose as the release one. Never in tests.
#[cfg(all(debug_assertions, not(test)))]
fn seed_from_release() -> SecretStore {
    let mut store: SecretStore = Entry::new(SERVICE_NAME, STORE_KEY)
        .ok()
        .and_then(|e| e.get_password().ok())
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    store.remote.session = None;
    store
}

#[cfg(not(all(debug_assertions, not(test))))]
fn seed_from_release() -> SecretStore {
    SecretStore::default()
}

/// Whether a legacy per-item secret may be moved into the store now. The move
/// deletes the legacy item, so not while the store cannot be written back (the
/// value would be lost), nor from a debug build (those items are the release
/// app's).
fn may_migrate_legacy(store: &SecretStore) -> bool {
    !store.unreadable && !cfg!(debug_assertions)
}

/// A serialized copy of the store, waiting to be written to the Keychain.
#[must_use]
struct Pending {
    version: u64,
    json: String,
}

/// Snapshot the store for writing. Call with `CACHE` held (or before the store
/// is installed) so versions follow the order of the changes.
fn snapshot(store: &SecretStore) -> Result<Pending> {
    if store.unreadable {
        return Err(anyhow!(
            "keychain unavailable: not overwriting an item this run could not read"
        ));
    }
    let json = serde_json::to_string(store)?;
    Ok(Pending {
        version: VERSION.fetch_add(1, Ordering::SeqCst) + 1,
        json,
    })
}

#[cfg(test)]
thread_local! {
    /// Writes to the in-memory store from this test thread fail.
    static TEST_WRITE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test only: the secret store lives in memory, the Keychain is never read or written.
#[cfg(test)]
static TEST_MEMORY_STORE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Test only: use an in-memory secret store (empty unless already loaded) from now on in this
/// test binary — never the Keychain.
#[cfg(test)]
pub(crate) fn use_memory_store_for_tests() {
    TEST_MEMORY_STORE.store(true, Ordering::SeqCst);
    let mut guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    // A test that read the real Keychain first may have cached an unreadable stand-in.
    if guard.as_ref().is_none_or(|s| s.unreadable) {
        *guard = Some(SecretStore::default());
    }
}

impl Pending {
    /// Write the snapshot, unless a newer one was already written.
    fn write(self) -> Result<()> {
        #[cfg(test)]
        if TEST_MEMORY_STORE.load(Ordering::SeqCst) {
            anyhow::ensure!(!TEST_WRITE_FAILS.get(), "write refused");
            return Ok(());
        }
        let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        if *written >= self.version {
            return Ok(());
        }
        store_entry()?.set_password(&self.json)?;
        *written = self.version;
        Ok(())
    }
}

/// Persist the whole store back to the single Keychain item, synchronously.
/// Only for callers that must roll back on failure and so write with `CACHE`
/// held; everything else goes through `update`.
fn persist(store: &SecretStore) -> Result<()> {
    snapshot(store)?.write()
}

/// Rewrite the store without the removed two-way sync membership, so its group
/// key does not linger in the Keychain. Runs right after the store is first
/// loaded (no extra Keychain read); a no-op when there is none. Never fails the
/// caller: errors are logged without any secret value.
fn drop_legacy_sync(store: &mut SecretStore) {
    if store.unreadable || store.legacy_sync.is_none() {
        return;
    }
    store.legacy_sync = None;
    match persist(store) {
        Ok(()) => tracing::info!(event = "legacy_sync_secrets_dropped"),
        Err(e) => tracing::warn!(event = "legacy_sync_secrets_drop_failed", error = %e),
    }
}

fn legacy_marker(provider: &Provider, account_id: &str) -> String {
    format!("{}:{}", provider_tag(provider), account_id)
}

fn note_legacy(provider: &Provider, account_id: &str, exists: bool) {
    if let Ok(mut seen) = LEGACY_SEEN.lock() {
        seen.insert(legacy_marker(provider, account_id), exists);
    }
}

/// Read a legacy per-account item and remove it (one-time migration). Returns the
/// PAT if the legacy item existed. May prompt once per legacy item — unavoidable
/// for pre-consolidation installs, but only happens until every account is moved
/// into the consolidated store.
fn take_legacy(provider: &Provider, account_id: &str) -> Option<String> {
    let entry = Entry::new(SERVICE_NAME, &legacy_key(provider, account_id)).ok()?;
    match entry.get_password() {
        Ok(pat) => {
            let _ = entry.delete_credential();
            note_legacy(provider, account_id, false);
            Some(pat)
        }
        Err(_) => None,
    }
}

/// Delete a legacy per-account item if present (no prompt on delete).
fn drop_legacy(provider: &Provider, account_id: &str) {
    if let Ok(entry) = Entry::new(SERVICE_NAME, &legacy_key(provider, account_id)) {
        let _ = entry.delete_credential();
    }
    note_legacy(provider, account_id, false);
}

/// Whether a legacy per-account item exists — checked via metadata only, which
/// does NOT trigger the macOS confidential-access prompt. Memoized per account
/// (`LEGACY_SEEN`): `has_pat` asks on every account listing.
fn legacy_exists(provider: &Provider, account_id: &str) -> bool {
    let marker = legacy_marker(provider, account_id);
    let known = LEGACY_SEEN
        .lock()
        .ok()
        .and_then(|seen| seen.get(&marker).copied());
    if let Some(known) = known {
        return known;
    }
    let exists = Entry::new(SERVICE_NAME, &legacy_key(provider, account_id))
        .map(|e| e.get_attributes().is_ok())
        .unwrap_or(false);
    note_legacy(provider, account_id, exists);
    exists
}

/// Whether the consolidated store item exists — metadata-only, prompt-free.
fn store_exists() -> bool {
    store_entry()
        .map(|e| e.get_attributes().is_ok())
        .unwrap_or(false)
}

fn map_of<'a>(store: &'a SecretStore, provider: &Provider) -> &'a HashMap<String, String> {
    match provider {
        Provider::Github => &store.github,
        Provider::Gitlab => &store.gitlab,
    }
}

fn map_of_mut<'a>(
    store: &'a mut SecretStore,
    provider: &Provider,
) -> &'a mut HashMap<String, String> {
    match provider {
        Provider::Github => &mut store.github,
        Provider::Gitlab => &mut store.gitlab,
    }
}

fn set_pat(provider: Provider, account_id: &str, pat: &str) -> Result<()> {
    update(|store| {
        map_of_mut(store, &provider).insert(account_id.to_string(), pat.to_string());
    })?;
    // Remove any stale legacy item so it can never shadow or re-prompt.
    drop_legacy(&provider, account_id);
    Ok(())
}

fn get_pat(provider: Provider, account_id: &str) -> Result<String> {
    let marker = legacy_marker(&provider, account_id);
    let _migrating = {
        let mut guard = lock_loaded()?;
        let store = guard.as_mut().expect("store loaded");
        if let Some(pat) = map_of(store, &provider).get(account_id) {
            return Ok(pat.clone());
        }
        if !may_migrate_legacy(store) {
            return Err(anyhow!("No PAT stored for account"));
        }
        // Transparent one-time migration from a pre-consolidation install.
        // Attempt at most ONCE per account per process: record the attempt
        // BEFORE reading so a denied/missing legacy read is never retried
        // (which would re-prompt on every git op).
        if !store.tried_legacy.insert(marker.clone()) {
            drop(guard);
            // Already tried — possibly still in flight: wait for it, then
            // answer from the store.
            Migrating::wait(&marker);
            return lock_loaded()?
                .as_ref()
                .and_then(|store| map_of(store, &provider).get(account_id).cloned())
                .ok_or_else(|| anyhow!("No PAT stored for account"));
        }
        Migrating::begin(marker)
    };
    // Keychain I/O with `CACHE` released. `legacy_exists` is metadata-only (no
    // prompt), so a non-existent legacy item costs nothing and never shows a
    // dialog.
    if legacy_exists(&provider, account_id) {
        if let Some(pat) = take_legacy(&provider, account_id) {
            // A PAT set meanwhile wins over the legacy one.
            let pat = update(|store| {
                map_of_mut(store, &provider)
                    .entry(account_id.to_string())
                    .or_insert(pat.clone())
                    .clone()
            })
            .unwrap_or(pat);
            return Ok(pat);
        }
    }
    Err(anyhow!("No PAT stored for account"))
}

fn delete_pat(provider: Provider, account_id: &str) -> Result<()> {
    let _ = update(|store| {
        map_of_mut(store, &provider).remove(account_id);
    });
    drop_legacy(&provider, account_id);
    Ok(())
}

/// Check whether a PAT exists WITHOUT reading its secret value (no prompt).
///
/// Resolution order, all prompt-free:
/// 1. If the store is already cached, answer precisely from memory.
/// 2. Otherwise check the legacy per-account item's metadata.
/// 3. Otherwise fall back to "the consolidated store exists" — accounts are
///    always created together with their PAT, so this is accurate in practice
///    and never triggers a prompt before the first real read.
fn has_pat(provider: Provider, account_id: &str) -> bool {
    let cached = CACHE.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .map(|store| map_of(store, &provider).contains_key(account_id))
    });
    match cached {
        Some(found) => found || legacy_exists(&provider, account_id),
        None => legacy_exists(&provider, account_id) || store_exists(),
    }
}

// ---- Public API (unchanged signatures; callers untouched) ------------------

pub fn set_account_pat(account_id: &str, pat: &str) -> Result<()> {
    set_pat(Provider::Github, account_id, pat)
}

pub fn get_account_pat(account_id: &str) -> Result<String> {
    get_pat(Provider::Github, account_id)
}

pub fn delete_account_pat(account_id: &str) -> Result<()> {
    delete_pat(Provider::Github, account_id)
}

pub fn has_account_pat(account_id: &str) -> bool {
    has_pat(Provider::Github, account_id)
}

pub fn set_gitlab_account_pat(account_id: &str, pat: &str) -> Result<()> {
    set_pat(Provider::Gitlab, account_id, pat)
}

pub fn get_gitlab_account_pat(account_id: &str) -> Result<String> {
    get_pat(Provider::Gitlab, account_id)
}

pub fn delete_gitlab_account_pat(account_id: &str) -> Result<()> {
    delete_pat(Provider::Gitlab, account_id)
}

pub fn has_gitlab_account_pat(account_id: &str) -> bool {
    has_pat(Provider::Gitlab, account_id)
}

// ---- MCP server secrets ----------------------------------------------------
//
// MCP secret VALUEs (`{"env":{KEY:VALUE...},"headers":{KEY:VALUE...}}`) live in
// the SAME consolidated Keychain item as the PATs, keyed by server_id. SQLite
// never holds the VALUEs — only the KEY names, for form rendering.
//
// WHY CONSOLIDATED: previously each server had its OWN item (service
// `devdy-mcp`). On macOS every item has a separate ACL bound to the app's code
// signature, so an ad-hoc/unsigned rebuild re-prompts ("allow access…") once
// PER item — i.e. once per MCP server. Folding the secrets into the single
// store means at most ONE prompt for the whole app, matching the PAT behaviour.
// Legacy per-server items are migrated transparently on first read.

/// Legacy per-server Keychain service, kept only for one-time migration.
const MCP_SERVICE_NAME: &str = "devdy-mcp";

/// Decrypted secret payload for a single MCP server.
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct McpSecrets {
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
}

/// Legacy per-server item (service `devdy-mcp`, account = server_id).
fn legacy_mcp_entry(server_id: &str) -> Result<Entry> {
    Ok(Entry::new(MCP_SERVICE_NAME, server_id)?)
}

/// Read + remove a legacy per-server item (one-time migration). May prompt once
/// per legacy item — unavoidable for pre-consolidation installs, but only until
/// every server is moved into the consolidated store.
fn take_legacy_mcp(server_id: &str) -> Option<McpSecrets> {
    let entry = legacy_mcp_entry(server_id).ok()?;
    match entry.get_password() {
        Ok(json) => {
            let _ = entry.delete_credential();
            Some(serde_json::from_str(&json).unwrap_or_default())
        }
        Err(_) => None,
    }
}

/// Delete a legacy per-server item if present (no prompt on delete).
fn drop_legacy_mcp(server_id: &str) {
    if let Ok(entry) = legacy_mcp_entry(server_id) {
        let _ = entry.delete_credential();
    }
}

/// Whether a legacy per-server item exists — metadata-only, prompt-free.
fn legacy_mcp_exists(server_id: &str) -> bool {
    legacy_mcp_entry(server_id)
        .map(|e| e.get_attributes().is_ok())
        .unwrap_or(false)
}

/// Persist a server's secret env/header VALUEs into the consolidated store.
pub fn set_mcp_secrets(
    server_id: &str,
    env: &HashMap<String, String>,
    headers: &HashMap<String, String>,
) -> Result<()> {
    update(|store| {
        store.mcp.insert(
            server_id.to_string(),
            McpSecrets {
                env: env.clone(),
                headers: headers.clone(),
            },
        );
    })?;
    // Remove any stale legacy item so it can never shadow or re-prompt.
    drop_legacy_mcp(server_id);
    Ok(())
}

/// Read a server's secret env/header VALUEs. Fail-closed: returns an empty
/// payload if the item is missing or unreadable (never errors the caller).
pub fn get_mcp_secrets(server_id: &str) -> McpSecrets {
    let _migrating = {
        let mut guard = match lock_loaded() {
            Ok(g) => g,
            Err(_) => return McpSecrets::default(),
        };
        let store = guard.as_mut().expect("store loaded");
        if let Some(secret) = store.mcp.get(server_id) {
            return secret.clone();
        }
        if !may_migrate_legacy(store) {
            return McpSecrets::default();
        }
        // Transparent one-time migration from a pre-consolidation install.
        // Attempt at most ONCE per server per process (recorded BEFORE reading).
        let marker = format!("mcp:{}", server_id);
        if !store.tried_legacy.insert(marker.clone()) {
            drop(guard);
            // Already tried — possibly still in flight: wait for it, then
            // answer from the store.
            Migrating::wait(&marker);
            return lock_loaded()
                .ok()
                .and_then(|g| {
                    g.as_ref()
                        .and_then(|store| store.mcp.get(server_id).cloned())
                })
                .unwrap_or_default();
        }
        Migrating::begin(marker)
    };
    // Keychain I/O with `CACHE` released, and only when the legacy item
    // actually exists — the existence check is metadata-only so a missing item
    // never shows a dialog.
    if legacy_mcp_exists(server_id) {
        if let Some(secret) = take_legacy_mcp(server_id) {
            // Secrets set meanwhile win over the legacy ones.
            return update(|store| {
                store
                    .mcp
                    .entry(server_id.to_string())
                    .or_insert(secret.clone())
                    .clone()
            })
            .unwrap_or(secret);
        }
    }
    McpSecrets::default()
}

/// [`get_mcp_secrets`] for a caller that must tell "no secret" from "can't be
/// read now" (Keychain locked, access denied).
pub fn read_mcp_secrets(server_id: &str) -> Result<McpSecrets> {
    if store_unreadable(lock_loaded()?.as_ref()) {
        return Err(anyhow!("credential storage unavailable"));
    }
    let secrets = get_mcp_secrets(server_id);
    // A debug build never moves legacy items: they are the release app's.
    let refused = secrets.env.is_empty()
        && secrets.headers.is_empty()
        && !cfg!(debug_assertions)
        && legacy_mcp_exists(server_id);
    if refused {
        return Err(anyhow!("credential storage unavailable"));
    }
    Ok(secrets)
}

fn store_unreadable(store: Option<&SecretStore>) -> bool {
    store.is_none_or(|s| s.unreadable)
}

/// Delete a server's secrets from the consolidated store (no-op if absent).
pub fn delete_mcp_secrets(server_id: &str) -> Result<()> {
    let _ = update(|store| {
        store.mcp.remove(server_id);
    });
    drop_legacy_mcp(server_id);
    Ok(())
}

// ---- Google OAuth credentials ----------------------------------------------
//
// Powers the built-in `google` MCP server (Drive + Gmail + Calendar). Two
// layers, both in the consolidated Keychain item:
//   • CLIENT (GoogleClientCreds): the user-pasted OAuth Desktop-app
//     client_id/client_secret. Persisted at the APP level and REUSED across
//     connect/disconnect — switching accounts never re-prompts for these.
//   • ACCOUNT (GoogleTokens): the connected account's long-lived refresh_token
//     + email + scope. Cleared on disconnect. Access tokens are NEVER stored —
//     the MCP servers mint short-lived ones on demand from the refresh_token.

/// The reusable OAuth Desktop-app client credentials (shared by all accounts).
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct GoogleClientCreds {
    pub client_id: String,
    pub client_secret: String,
}

/// Decrypted Google OAuth payload for the connected account. Carries a COPY of
/// the client id/secret so the MCP-server injection has everything it needs in
/// one place.
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct GoogleTokens {
    pub client_id: String,
    pub client_secret: String,
    pub refresh_token: String,
    /// Account email, resolved via the userinfo endpoint at connect time. Shown
    /// in Settings; not a secret but kept alongside for convenience.
    #[serde(default)]
    pub email: String,
    /// Space-delimited scopes actually granted by the consent screen.
    #[serde(default)]
    pub scope: String,
}

/// Persist (or update) the reusable OAuth client credentials.
pub fn set_google_client(client_id: &str, client_secret: &str) -> Result<()> {
    update(|store| {
        store.google_client = Some(GoogleClientCreds {
            client_id: client_id.to_string(),
            client_secret: client_secret.to_string(),
        });
    })?;
    Ok(())
}

/// Read the saved OAuth client credentials, or `None` if never entered.
pub fn get_google_client() -> Option<GoogleClientCreds> {
    let guard = lock_loaded().ok()?;
    guard.as_ref().and_then(|s| s.google_client.clone())
}

/// Whether reusable OAuth client credentials are saved.
pub fn has_google_client() -> bool {
    if let Ok(guard) = CACHE.lock() {
        if let Some(store) = guard.as_ref() {
            return store.google_client.is_some();
        }
    }
    store_exists()
}

/// Forget the saved OAuth client credentials AND every connected account's
/// token (they can no longer be refreshed without the client).
pub fn delete_google_client() -> Result<()> {
    update(|store| {
        store.google_client = None;
        store.google = None;
        store.google_accounts.clear();
    })?;
    Ok(())
}

/// Persist an account's refresh_token (keyed by account id).
pub fn set_google_account_token(id: &str, refresh_token: &str) -> Result<()> {
    update(|store| {
        store
            .google_accounts
            .insert(id.to_string(), refresh_token.to_string());
    })?;
    Ok(())
}

/// Read one account's refresh_token, or `None` if absent.
pub fn get_google_account_token(id: &str) -> Option<String> {
    let guard = lock_loaded().ok()?;
    guard
        .as_ref()
        .and_then(|s| s.google_accounts.get(id).cloned())
}

/// Remove one account's refresh_token (no-op if absent).
pub fn delete_google_account_token(id: &str) -> Result<()> {
    update(|store| {
        store.google_accounts.remove(id);
    })?;
    Ok(())
}

/// Read + clear the LEGACY single-account tokens, for one-time migration into
/// the multi-account map. Returns `None` when there's nothing to migrate.
pub fn take_legacy_google() -> Option<GoogleTokens> {
    // Nothing to migrate (the usual case): no Keychain write.
    let pending = lock_loaded()
        .ok()?
        .as_ref()
        .is_some_and(|s| s.google.is_some());
    if !pending {
        return None;
    }
    let mut legacy = None;
    let _ = update(|store| legacy = store.google.take());
    legacy
}

// ---- VPS/server secrets ----------------------------------------------------
//
// A managed VPS's SSH private-key passphrase (if any) and — for a key Devdy
// manages — the private key itself live in the SAME consolidated Keychain item
// as the PATs/MCP secrets, keyed by server_id. SQLite never holds either; a
// managed key is never written to disk (consumers feed it to a throwaway
// ssh-agent over `ssh-add -`'s stdin).

/// Decrypted secret payload for a single managed server.
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct ServerSecrets {
    #[serde(default)]
    pub passphrase: Option<String>,
    /// The Devdy-managed private key (absent for agent auth / a user key file).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<ManagedKey>,
}

impl ServerSecrets {
    fn is_empty(&self) -> bool {
        self.passphrase.is_none() && self.key.is_none()
    }
}

/// A Devdy-managed SSH private key. No `Debug`: it holds the key bytes.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ManagedKey {
    /// The original file name (cosmetic: shown and used as the name of an exported copy).
    pub file_name: String,
    /// Base64 (standard) of the private key file's bytes.
    pub data_b64: String,
}

impl ManagedKey {
    /// The private key bytes (wiped from memory on drop).
    pub fn bytes(&self) -> Option<zeroize::Zeroizing<Vec<u8>>> {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(self.data_b64.as_bytes())
            .ok()
            .map(zeroize::Zeroizing::new)
    }
}

/// Persist a server's SSH private-key passphrase into the consolidated store
/// (the server's managed key, if any, is kept).
pub fn set_server_secret(server_id: &str, passphrase: &str) -> Result<()> {
    update(|store| {
        store
            .servers
            .entry(server_id.to_string())
            .or_default()
            .passphrase = Some(passphrase.to_string());
    })?;
    Ok(())
}

/// Read a server's secret payload. Fail-closed: returns an empty payload if the
/// item is missing or unreadable (never errors the caller).
pub fn get_server_secret(server_id: &str) -> ServerSecrets {
    let mut guard = match lock_loaded() {
        Ok(g) => g,
        Err(_) => return ServerSecrets::default(),
    };
    let store = guard.as_mut().expect("store loaded");
    store.servers.get(server_id).cloned().unwrap_or_default()
}

/// Delete a server's secrets (passphrase AND managed key) from the consolidated
/// store (no-op if absent).
pub fn delete_server_secret(server_id: &str) -> Result<()> {
    update(|store| {
        store.servers.remove(server_id);
    })?;
    Ok(())
}

/// Whether a passphrase is stored for `server_id` WITHOUT reading its value.
///
/// LOW-1 fix (AC-108): answer PRECISELY from the consolidated store instead of
/// the old `store_exists()` fallback, which was a false positive — the store
/// item exists as soon as ANY secret (a PAT, an MCP secret) is written, so a
/// server created without a passphrase would wrongly report `has_passphrase =
/// true`. We `ensure_loaded` (the single existing load path — no NEW Keychain
/// prompt beyond the one already amortized across the app) and read the exact
/// `servers` map entry. Fail-closed to `false` if the cache lock is poisoned.
pub fn has_server_secret(server_id: &str) -> bool {
    let guard = match lock_loaded() {
        Ok(g) => g,
        Err(_) => return false,
    };
    guard
        .as_ref()
        .and_then(|store| store.servers.get(server_id))
        .map(|s| s.passphrase.is_some())
        .unwrap_or(false)
}

/// Store `data` as the server's managed private key (the passphrase is kept).
/// Fails while the Keychain item is unreadable (it is never overwritten then).
pub fn set_server_key(server_id: &str, file_name: &str, data: &[u8]) -> Result<()> {
    use base64::Engine as _;
    let key = ManagedKey {
        file_name: file_name.to_string(),
        data_b64: base64::engine::general_purpose::STANDARD.encode(data),
    };
    update(|store| {
        store.servers.entry(server_id.to_string()).or_default().key = Some(key);
    })
}

/// The server's managed private key, if this machine's Keychain holds one.
pub fn get_server_key(server_id: &str) -> Option<ManagedKey> {
    let guard = lock_loaded().ok()?;
    guard.as_ref()?.servers.get(server_id)?.key.clone()
}

/// Remove the server's managed private key (its passphrase is kept).
pub fn delete_server_key(server_id: &str) -> Result<()> {
    update(|store| {
        if let Some(s) = store.servers.get_mut(server_id) {
            s.key = None;
            if s.is_empty() {
                store.servers.remove(server_id);
            }
        }
    })
}

/// Whether the Keychain holds a managed key for `server_id` (from the cache, no value read).
pub fn has_server_key(server_id: &str) -> bool {
    let Ok(guard) = lock_loaded() else {
        return false;
    };
    guard
        .as_ref()
        .and_then(|store| store.servers.get(server_id))
        .is_some_and(|s| s.key.is_some())
}

/// Whether the consolidated item was read (or does not exist yet) — i.e. it can be written
/// back without wiping secrets this run could not see. Loads it (the one possible prompt).
pub fn store_readable() -> bool {
    lock_loaded().is_ok_and(|g| !store_unreadable(g.as_ref()))
}

// ---- AWS account secrets ---------------------------------------------------
//
// Secret Access Key and optional Session Token for a managed AWS account live in
// the SAME consolidated Keychain item as the PATs/MCP/server secrets, keyed by
// aws_account_id. SQLite never holds these values.

/// Decrypted secret payload for a single AWS account.
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct AwsSecrets {
    #[serde(default)]
    pub secret_access_key: Option<String>,
    #[serde(default)]
    pub session_token: Option<String>,
}

/// Delete an AWS account's secret from the consolidated store (no-op if absent).
pub fn delete_aws_secret(account_id: &str) -> Result<()> {
    update(|store| {
        store.aws.remove(account_id);
    })?;
    Ok(())
}

/// Whether a Secret Access Key is stored for `account_id` WITHOUT returning it.
pub fn has_aws_secret(account_id: &str) -> bool {
    let guard = match lock_loaded() {
        Ok(g) => g,
        Err(_) => return false,
    };
    guard
        .as_ref()
        .and_then(|store| store.aws.get(account_id))
        .and_then(|s| s.secret_access_key.as_ref())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

/// Persist the local Discord bot credential.
pub fn set_discord_bot_token(token: &str) -> Result<()> {
    replace_discord_token(Some(token.to_owned()))
}

/// Read the local Discord credential. Never expose this through a command.
pub fn get_discord_bot_token() -> Result<Option<String>> {
    let guard = lock_loaded()?;
    discord_token_from_store(
        guard
            .as_ref()
            .ok_or_else(|| anyhow!("credential storage unavailable"))?,
    )
}

fn discord_token_from_store(store: &SecretStore) -> Result<Option<String>> {
    if store.unreadable {
        return Err(anyhow!("credential storage unavailable"));
    }
    Ok(store
        .discord_bot_token
        .clone()
        .filter(|t| !t.trim().is_empty()))
}

pub fn has_discord_bot_token() -> Result<bool> {
    Ok(get_discord_bot_token()?.is_some())
}

pub fn delete_discord_bot_token() -> Result<()> {
    replace_discord_token(None)
}

/// A failed Keychain write leaves the old token in use, not the new state in
/// memory only.
fn replace_discord_token(token: Option<String>) -> Result<()> {
    let mut old = None;
    let result = update(|store| old = std::mem::replace(&mut store.discord_bot_token, token));
    if result.is_err() {
        let _ = update(|store| store.discord_bot_token = old);
    }
    result
}

/// The Slack tokens by account id. Never expose this through a command.
pub fn slack_tokens() -> Result<HashMap<String, String>> {
    slack_tokens_from_store(lock_loaded()?.as_ref())
}

fn slack_tokens_from_store(store: Option<&SecretStore>) -> Result<HashMap<String, String>> {
    match store {
        Some(s) if !s.unreadable => Ok(s.slack.clone()),
        _ => Err(anyhow!("credential storage unavailable")),
    }
}

/// Store and remove Slack tokens in one Keychain write.
pub fn change_slack_tokens(set: &[(String, String)], remove: &[String]) -> Result<()> {
    update(|store| {
        for id in remove {
            store.slack.remove(id);
        }
        store.slack.extend(set.iter().cloned());
    })
}

// ---- Remote Control (C1) secrets -------------------------------------------
//
// The Host↔relay `auth_token` (SEC-001) and each paired device's pairing `psk`
// (SEC-002/BR-003) live in the SAME consolidated Keychain item, so the whole app
// still costs at most ONE Keychain prompt after a reinstall. SQLite never holds
// either value. No legacy migration path (this feature is new).

/// Remote Control secret material kept in the consolidated store.
#[derive(Default, Serialize, Deserialize, Clone)]
struct RemoteSecrets {
    /// Host→relay auth token (SEC-001). `None` until the Owner enables remote.
    #[serde(default)]
    auth_token: Option<String>,
    /// The single active remote session's reconnect credential. `None` when no
    /// session is bound. Holds the reusable rendezvous code, the Host's E2E
    /// keypair (so the pinned fingerprint stays valid), the `session_secret`
    /// (mixed into the reconnect KDF instead of the OTP) and the sliding idle
    /// expiry.
    #[serde(default)]
    session: Option<RemoteSession>,
    /// Optional owner-chosen master password. When set, a controller may
    /// authenticate with it (mixed into the pairing KDF exactly like the OTP)
    /// instead of reading the per-join one-time code — simpler for a single
    /// owner. `None`/empty falls back to the OTP flow.
    #[serde(default)]
    master_password: Option<String>,
    /// Web Push VAPID private key (P-256 scalar, base64url). Generated once;
    /// the matching public key is what every push subscription is bound to, so
    /// losing it silently invalidates them all.
    #[serde(default)]
    vapid_private_key: Option<String>,
}

/// The single active remote session's durable reconnect credential.
#[derive(Serialize, Deserialize, Clone)]
pub struct RemoteSession {
    /// The single bound run this session controls.
    pub run_id: String,
    /// Reusable relay rendezvous code (bearer routing key) the controller rejoins.
    pub rendezvous_code: String,
    /// Session secret (hex) mixed into the reconnect-KDF in place of the OTP.
    pub session_secret: String,
    /// Host ephemeral X25519 public key (hex) — reused so the fingerprint the
    /// controller pinned still matches on reconnect.
    pub host_pub: String,
    /// Host ephemeral X25519 secret key (hex). Secret — Keychain only.
    pub host_secret: String,
    /// Sliding idle expiry as a Unix timestamp (seconds). Refreshed on each
    /// accepted command; past it the session must re-authenticate with the OTP.
    pub idle_expires_at: u64,
    /// The session's link secret (hex). Both sides key the reconnect KDF with
    /// it, so a rehydrated session needs it to accept a token reconnect, and
    /// password login hands it to a Controller that lost its link. Older
    /// credentials lack it (empty).
    #[serde(default)]
    pub link_secret: String,
}

/// Persist the Host↔relay auth token.
pub fn set_remote_auth_token(token: &str) -> Result<()> {
    update(|store| {
        store.remote.auth_token = Some(token.to_string());
    })
}

/// Read the Host↔relay auth token, if any.
pub fn get_remote_auth_token() -> Option<String> {
    let guard = lock_loaded().ok()?;
    guard
        .as_ref()
        .and_then(|store| store.remote.auth_token.clone())
        .filter(|t| !t.trim().is_empty())
}

/// Whether a non-empty auth token is stored WITHOUT returning its value.
pub fn has_remote_auth_token() -> bool {
    get_remote_auth_token().is_some()
}

/// Delete the Host↔relay auth token (no-op if absent). Part of the Remote
/// Control secret API surface (used when the Owner clears remote config).
#[allow(dead_code)]
pub fn delete_remote_auth_token() -> Result<()> {
    update(|store| {
        store.remote.auth_token = None;
    })
}

/// Persist (or clear) the owner's remote master password. An empty string
/// clears it (falls back to the OTP flow).
pub fn set_remote_master_password(password: &str) -> Result<()> {
    update(|store| {
        store.remote.master_password = if password.trim().is_empty() {
            None
        } else {
            Some(password.to_string())
        };
    })
}

/// Read the owner's remote master password, if a non-empty one is stored.
pub fn get_remote_master_password() -> Option<String> {
    let guard = lock_loaded().ok()?;
    guard
        .as_ref()
        .and_then(|store| store.remote.master_password.clone())
        .filter(|p| !p.trim().is_empty())
}

/// Whether a non-empty master password is stored WITHOUT returning its value.
pub fn has_remote_master_password() -> bool {
    get_remote_master_password().is_some()
}

/// Remember the login PSK of `device_id`'s master password for device sync.
pub fn set_device_sync_key(device_id: &str, psk: &[u8; 32]) -> Result<()> {
    let hex = crate::remote::pairing_hex(psk);
    update(|store| {
        store.device_sync_keys.insert(device_id.to_string(), hex);
    })
}

/// The remembered login PSK of `device_id`, if any.
pub fn get_device_sync_key(device_id: &str) -> Option<[u8; 32]> {
    let guard = lock_loaded().ok()?;
    let hex = guard.as_ref()?.device_sync_keys.get(device_id)?.clone();
    crate::remote::pairing_unhex(&hex)?.try_into().ok()
}

/// Ids of the devices with a remembered key (no values).
pub fn device_sync_key_ids() -> Vec<String> {
    let Ok(guard) = lock_loaded() else {
        return Vec::new();
    };
    let mut ids: Vec<String> = guard
        .as_ref()
        .map(|store| store.device_sync_keys.keys().cloned().collect())
        .unwrap_or_default();
    ids.sort();
    ids
}

/// Forget the remembered key of `device_id` (no-op if absent; no write then).
pub fn delete_device_sync_key(device_id: &str) -> Result<()> {
    if !device_sync_key_ids().iter().any(|id| id == device_id) {
        return Ok(());
    }
    update(|store| {
        store.device_sync_keys.remove(device_id);
    })
}

/// This install's device sync HMAC key, created on first use.
pub fn get_or_create_device_sync_hmac_key() -> Result<[u8; 32]> {
    let mut guard = lock_loaded()?;
    let store = guard.as_mut().expect("store loaded");
    if let Some(key) = store
        .device_sync_hmac_key
        .as_deref()
        .and_then(crate::remote::pairing_unhex)
        .and_then(|k| <[u8; 32]>::try_from(k).ok())
    {
        return Ok(key);
    }
    let mut key = [0u8; 32];
    dryoc::rng::copy_randombytes(&mut key);
    store.device_sync_hmac_key = Some(crate::remote::pairing_hex(&key));
    // Written with `CACHE` held: a failed write must not leave a key that
    // would change on the next launch (every base hash would then differ).
    if let Err(e) = persist(store) {
        store.device_sync_hmac_key = None;
        return Err(e);
    }
    Ok(key)
}

/// Keep the secret part of a history item for undo.
pub fn set_device_sync_undo(items: &[(String, String)]) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    update(|store| {
        for (id, json) in items {
            store.device_sync_undo.insert(id.clone(), json.clone());
        }
    })
}

/// The secret part kept for history item `id`.
pub fn get_device_sync_undo(id: &str) -> Option<String> {
    let guard = lock_loaded().ok()?;
    guard.as_ref()?.device_sync_undo.get(id).cloned()
}

/// Forget the secret parts of pruned history items (no write when none is kept).
pub fn delete_device_sync_undo(ids: &[String]) -> Result<()> {
    {
        let guard = lock_loaded()?;
        let kept = guard.as_ref().map(|s| &s.device_sync_undo);
        if !ids
            .iter()
            .any(|id| kept.is_some_and(|k| k.contains_key(id)))
        {
            return Ok(());
        }
    }
    update(|store| {
        for id in ids {
            store.device_sync_undo.remove(id);
        }
    })
}

/// A secret a device sync replaces with compare-and-swap (see [`compare_and_swap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretSlot {
    GithubPat,
    GitlabPat,
    GoogleToken,
    /// MCP env / header VALUEs (`{"env": {...}, "headers": {...}}`; empty = none).
    Mcp,
    /// A VPS server's SSH secrets, in the settings-backup / device-sync wire form
    /// `{"passphrase", "key_file_name", "key_data"}` (`key_data`: base64 of a Devdy-managed
    /// private key; `null` fields = none).
    ServerKey,
    /// The Google OAuth client (`{"client_id", "client_secret"}`; `id` unused).
    GoogleClient,
    /// A Slack workspace token (`xoxp-` / `xoxb-`), keyed by `slack_accounts.id`.
    SlackToken,
}

/// The slot's current value as JSON (`None`: no secret).
fn slot_value(store: &SecretStore, slot: SecretSlot, id: &str) -> Option<serde_json::Value> {
    use serde_json::json;
    match slot {
        SecretSlot::GithubPat => store.github.get(id).map(|v| json!(v)),
        SecretSlot::GitlabPat => store.gitlab.get(id).map(|v| json!(v)),
        SecretSlot::GoogleToken => store.google_accounts.get(id).map(|v| json!(v)),
        SecretSlot::Mcp => store
            .mcp
            .get(id)
            .filter(|m| !m.env.is_empty() || !m.headers.is_empty())
            .and_then(|m| serde_json::to_value(m).ok()),
        SecretSlot::ServerKey => store.servers.get(id).filter(|s| !s.is_empty()).map(|s| {
            json!({
                "passphrase": s.passphrase,
                "key_file_name": s.key.as_ref().map(|k| &k.file_name),
                "key_data": s.key.as_ref().map(|k| &k.data_b64),
            })
        }),
        SecretSlot::GoogleClient => store
            .google_client
            .as_ref()
            .and_then(|c| serde_json::to_value(c).ok()),
        SecretSlot::SlackToken => store.slack.get(id).map(|v| json!(v)),
    }
}

/// Replace the slot's value with `new` (`None`: remove it) only if it currently is `expected`.
/// Returns whether it matched; on a mismatch nothing changes.
fn cas_in(
    store: &mut SecretStore,
    slot: SecretSlot,
    id: &str,
    expected: Option<&serde_json::Value>,
    new: Option<&serde_json::Value>,
) -> std::result::Result<bool, String> {
    if slot_value(store, slot, id).as_ref() != expected {
        return Ok(false);
    }
    let text = |v: &serde_json::Value| {
        v.as_str()
            .map(str::to_string)
            .ok_or_else(|| "bad secret".to_string())
    };
    let id = id.to_string();
    match (slot, new) {
        (SecretSlot::GithubPat, Some(v)) => {
            store.github.insert(id, text(v)?);
        }
        (SecretSlot::GithubPat, None) => {
            store.github.remove(&id);
        }
        (SecretSlot::GitlabPat, Some(v)) => {
            store.gitlab.insert(id, text(v)?);
        }
        (SecretSlot::GitlabPat, None) => {
            store.gitlab.remove(&id);
        }
        (SecretSlot::GoogleToken, Some(v)) => {
            store.google_accounts.insert(id, text(v)?);
        }
        (SecretSlot::GoogleToken, None) => {
            store.google_accounts.remove(&id);
        }
        (SecretSlot::Mcp, Some(v)) => {
            let m: McpSecrets = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
            store.mcp.insert(id, m);
        }
        (SecretSlot::Mcp, None) => {
            store.mcp.remove(&id);
        }
        (SecretSlot::ServerKey, Some(v)) => {
            let secrets = server_secrets_from_wire(v)?;
            if secrets.is_empty() {
                store.servers.remove(&id);
            } else {
                store.servers.insert(id, secrets);
            }
        }
        (SecretSlot::ServerKey, None) => {
            store.servers.remove(&id);
        }
        (SecretSlot::GoogleClient, Some(v)) => {
            store.google_client =
                Some(serde_json::from_value(v.clone()).map_err(|e| e.to_string())?);
        }
        (SecretSlot::GoogleClient, None) => store.google_client = None,
        (SecretSlot::SlackToken, Some(v)) => {
            store.slack.insert(id, text(v)?);
        }
        (SecretSlot::SlackToken, None) => {
            store.slack.remove(&id);
        }
    }
    Ok(true)
}

/// [`ServerSecrets`] from the wire form `{"passphrase", "key_file_name", "key_data"}`.
fn server_secrets_from_wire(v: &serde_json::Value) -> std::result::Result<ServerSecrets, String> {
    use base64::Engine as _;
    let field = |k: &str| match v.get(k) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err("bad secret".to_string()),
    };
    if !v.is_object() {
        return Err("bad secret".to_string());
    }
    let passphrase = field("passphrase")?.filter(|p| !p.is_empty());
    let key = match field("key_data")? {
        Some(data) => {
            // Keep the value exactly as sent (a later compare-and-swap compares it), but only
            // if it decodes.
            base64::engine::general_purpose::STANDARD
                .decode(data.as_bytes())
                .map_err(|_| "corrupted private key".to_string())?;
            let file_name = field("key_file_name")?
                .filter(|f| !f.is_empty())
                .unwrap_or_else(|| "id_key".to_string());
            Some(ManagedKey {
                file_name,
                data_b64: data,
            })
        }
        None => None,
    };
    Ok(ServerSecrets { passphrase, key })
}

/// Whether the slot's current value is `expected` (a read-only check run before any side effect;
/// the write itself is [`compare_and_swap`]).
pub fn slot_matches(
    slot: SecretSlot,
    id: &str,
    expected: Option<&serde_json::Value>,
) -> Result<bool> {
    let guard = lock_loaded()?;
    let store = guard.as_ref().expect("store loaded");
    Ok(slot_value(store, slot, id).as_ref() == expected)
}

/// History item ids with a kept undo secret (no values).
pub fn device_sync_undo_ids() -> Vec<String> {
    let Ok(guard) = lock_loaded() else {
        return Vec::new();
    };
    guard
        .as_ref()
        .map(|s| s.device_sync_undo.keys().cloned().collect())
        .unwrap_or_default()
}

/// Compare-and-swap of one secret, checked and replaced under ONE hold of the store lock, so a
/// change made in between (by this app) is never overwritten: `Ok(false)` when the current value
/// is not `expected`. Written to the Keychain only when it changed.
pub fn compare_and_swap(
    slot: SecretSlot,
    id: &str,
    expected: Option<&serde_json::Value>,
    new: Option<&serde_json::Value>,
) -> Result<bool> {
    let pending = {
        let mut guard = lock_loaded()?;
        let store = guard.as_mut().expect("store loaded");
        if !cas_in(store, slot, id, expected, new).map_err(|e| anyhow!(e))? {
            return Ok(false);
        }
        snapshot(store)?
    };
    pending.write()?;
    Ok(true)
}

/// Read the Web Push VAPID private key (base64url), if one was generated.
pub fn get_remote_vapid_key() -> Option<String> {
    let guard = lock_loaded().ok()?;
    guard
        .as_ref()
        .and_then(|store| store.remote.vapid_private_key.clone())
        .filter(|k| !k.trim().is_empty())
}

/// The Web Push VAPID private key (base64url), minted with `generate` and
/// stored if there is none yet. Read-or-create happens under one lock, so two
/// callers racing on first use cannot each keep a different key.
pub fn get_or_create_remote_vapid_key(generate: impl FnOnce() -> String) -> Result<String> {
    let mut guard = lock_loaded()?;
    let store = guard.as_mut().expect("store loaded");
    if let Some(k) = store
        .remote
        .vapid_private_key
        .clone()
        .filter(|k| !k.trim().is_empty())
    {
        return Ok(k);
    }
    let key = generate();
    store.remote.vapid_private_key = Some(key.clone());
    // Written with `CACHE` held (rare, one-time): a failure must roll back
    // before anyone can read the key.
    if let Err(e) = persist(store) {
        // Not kept: a later attempt mints again rather than trusting a key
        // that would vanish with this process.
        store.remote.vapid_private_key = None;
        return Err(e);
    }
    Ok(key)
}

/// Persist (or replace) the single remote session's reconnect credential.
pub fn set_remote_session(session: &RemoteSession) -> Result<()> {
    update(|store| {
        store.remote.session = Some(session.clone());
    })
}

/// Read the single remote session's reconnect credential, if any.
pub fn get_remote_session() -> Option<RemoteSession> {
    let guard = lock_loaded().ok()?;
    guard
        .as_ref()
        .and_then(|store| store.remote.session.clone())
}

/// Delete the remote session credential (end-session / idle expiry). No-op if
/// absent.
pub fn delete_remote_session() -> Result<()> {
    update(|store| {
        store.remote.session = None;
    })
}

// ---- Secret notes vault -------------------------------------------------------

/// Load the store, failing (instead of defaulting to empty) when the Keychain
/// item exists but cannot be read.
/// An earlier read that failed is retried here (an explicit user action),
/// never answered from the empty stand-in.
fn loaded_strict(guard: &mut Option<SecretStore>) -> Result<&mut SecretStore> {
    if guard.as_ref().is_none_or(|s| s.unreadable) {
        let mut store = read_store()?;
        drop_legacy_sync(&mut store);
        if let Some(old) = guard.as_ref() {
            store.tried_legacy = old.tried_legacy.clone();
        }
        *guard = Some(store);
    }
    Ok(guard.as_mut().expect("store loaded"))
}

/// Run `f` on the vault data. With `write`, the result is persisted only when `f`
/// succeeds. Fails (rather than starting from an empty store) when the Keychain
/// item exists but cannot be read, so a write can never wipe it.
pub fn with_vault<R>(
    write: bool,
    f: impl FnOnce(&mut crate::secret_vault::VaultData) -> Result<R, String>,
) -> Result<R, String> {
    let mut guard = CACHE
        .lock()
        .map_err(|_| "secret cache poisoned".to_string())?;
    let store = loaded_strict(&mut guard).map_err(|e| e.to_string())?;
    if !write {
        let mut data = store.secret_vault.clone();
        return f(&mut data);
    }
    let mut data = store.secret_vault.clone();
    let out = f(&mut data)?;
    let previous = std::mem::replace(&mut store.secret_vault, data);
    if let Err(e) = persist(store) {
        store.secret_vault = previous;
        return Err(format!("keychain write failed: {e}"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discord_read_distinguishes_missing_from_unreadable() {
        assert_eq!(
            discord_token_from_store(&SecretStore::default()).unwrap(),
            None
        );
        let store = SecretStore {
            unreadable: true,
            ..Default::default()
        };
        assert!(discord_token_from_store(&store).is_err());
    }

    #[test]
    fn discord_token_is_local_and_old_stores_remain_compatible() {
        let mut store: SecretStore = serde_json::from_str(r#"{"github":{"a":"pat"}}"#).unwrap();
        assert!(store.discord_bot_token.is_none());
        store.discord_bot_token = Some("discord-local-only".into());
        let local = serde_json::to_string(&store).unwrap();
        assert!(local.contains("discord-local-only"));
        // Backup and device sync share SecretPayload, never SecretStore.
        let exported: crate::commands::settings_backup::SecretPayload =
            serde_json::from_str(&local).unwrap();
        let exported = serde_json::to_string(&exported).unwrap();
        assert!(!exported.contains("discord-local-only"));
        assert!(!exported.contains("discord_bot_token"));
    }

    #[test]
    fn failed_discord_write_keeps_the_old_token() {
        use_memory_store_for_tests();
        set_discord_bot_token("old").unwrap();
        TEST_WRITE_FAILS.set(true);
        assert!(delete_discord_bot_token().is_err());
        assert_eq!(get_discord_bot_token().unwrap().as_deref(), Some("old"));
        assert!(set_discord_bot_token("new").is_err());
        assert_eq!(get_discord_bot_token().unwrap().as_deref(), Some("old"));
        TEST_WRITE_FAILS.set(false);
        delete_discord_bot_token().unwrap();
        assert_eq!(get_discord_bot_token().unwrap(), None);
    }

    #[test]
    fn slack_tokens_travel_sealed_and_an_unreadable_store_is_an_error() {
        let mut store: SecretStore = serde_json::from_str(r#"{"github":{"a":"pat"}}"#).unwrap();
        assert!(slack_tokens_from_store(Some(&store)).unwrap().is_empty());
        store.slack.insert("acc1".into(), "xoxp-local-only".into());
        let local = serde_json::to_string(&store).unwrap();
        let back: SecretStore = serde_json::from_str(&local).unwrap();
        assert_eq!(
            slack_tokens_from_store(Some(&back)).unwrap()["acc1"],
            "xoxp-local-only"
        );
        // Device sync carries them in the sealed SecretPayload (`slack`), by account id.
        let exported: crate::commands::settings_backup::SecretPayload =
            serde_json::from_str(&local).unwrap();
        assert_eq!(
            exported.slack.get("acc1").map(String::as_str),
            Some("xoxp-local-only")
        );
        store.unreadable = true;
        assert!(slack_tokens_from_store(Some(&store)).is_err());
        assert!(store_unreadable(Some(&store)) && store_unreadable(None));
    }

    #[test]
    fn compare_and_swap_only_replaces_the_expected_value() {
        use serde_json::json;
        let mut store = SecretStore::default();
        store.github.insert("g1".into(), "old".into());
        // A local change since the check: nothing is replaced.
        assert_eq!(
            cas_in(
                &mut store,
                SecretSlot::GithubPat,
                "g1",
                Some(&json!("stale")),
                Some(&json!("new"))
            ),
            Ok(false)
        );
        assert_eq!(store.github.get("g1").map(String::as_str), Some("old"));
        assert_eq!(
            cas_in(
                &mut store,
                SecretSlot::GithubPat,
                "g1",
                Some(&json!("old")),
                Some(&json!("new"))
            ),
            Ok(true)
        );
        assert_eq!(store.github.get("g1").map(String::as_str), Some("new"));
        // Restore to "no secret" removes it, only if still the expected one.
        assert_eq!(
            cas_in(
                &mut store,
                SecretSlot::GithubPat,
                "g1",
                Some(&json!("new")),
                None
            ),
            Ok(true)
        );
        assert!(!store.github.contains_key("g1"));
        // An empty MCP entry counts as none.
        store.mcp.insert("m".into(), McpSecrets::default());
        let v = json!({ "env": { "K": "V" }, "headers": {} });
        assert_eq!(
            cas_in(&mut store, SecretSlot::Mcp, "m", None, Some(&v)),
            Ok(true)
        );
        assert_eq!(
            cas_in(&mut store, SecretSlot::Mcp, "m", None, None),
            Ok(false)
        );
        let server = json!({ "passphrase": "pw", "key_file_name": null, "key_data": null });
        assert_eq!(
            cas_in(&mut store, SecretSlot::ServerKey, "s", None, Some(&server)),
            Ok(true)
        );
        assert_eq!(
            slot_value(&store, SecretSlot::ServerKey, "s"),
            Some(server.clone())
        );
    }

    #[test]
    fn server_key_slot_carries_passphrase_and_key_in_the_backup_wire_form() {
        use serde_json::json;
        let mut store = SecretStore::default();
        // The wire form a settings backup / device sync bundle carries (old peers too).
        let with_key = json!({ "passphrase": "pw", "key_file_name": "id_ed25519", "key_data": "a2V5LWJ5dGVz" });
        assert_eq!(
            cas_in(
                &mut store,
                SecretSlot::ServerKey,
                "s",
                None,
                Some(&with_key)
            ),
            Ok(true)
        );
        let s = store.servers.get("s").unwrap();
        assert_eq!(s.passphrase.as_deref(), Some("pw"));
        let key = s.key.as_ref().unwrap();
        assert_eq!(key.file_name, "id_ed25519");
        assert_eq!(key.bytes().unwrap().as_slice(), b"key-bytes");
        // Read back exactly as written, so a later compare-and-swap of the same copy matches.
        assert_eq!(
            slot_value(&store, SecretSlot::ServerKey, "s"),
            Some(with_key.clone())
        );
        // A stale expectation changes nothing.
        let other = json!({ "passphrase": null, "key_file_name": "k", "key_data": "b3RoZXI=" });
        assert_eq!(
            cas_in(&mut store, SecretSlot::ServerKey, "s", None, Some(&other)),
            Ok(false)
        );
        assert_eq!(
            cas_in(
                &mut store,
                SecretSlot::ServerKey,
                "s",
                Some(&with_key),
                Some(&other)
            ),
            Ok(true)
        );
        assert!(store.servers.get("s").unwrap().passphrase.is_none());
        // Removing it removes passphrase and key; a corrupted key is refused.
        assert_eq!(
            cas_in(&mut store, SecretSlot::ServerKey, "s", Some(&other), None),
            Ok(true)
        );
        assert!(!store.servers.contains_key("s"));
        let bad = json!({ "passphrase": null, "key_file_name": "k", "key_data": "%%%" });
        assert!(cas_in(&mut store, SecretSlot::ServerKey, "s", None, Some(&bad)).is_err());
        // An old store without `key` still parses; a passphrase-only entry serializes without it.
        let old: ServerSecrets = serde_json::from_str(r#"{"passphrase":"x"}"#).unwrap();
        assert!(old.key.is_none());
        assert_eq!(
            serde_json::to_string(&old).unwrap(),
            r#"{"passphrase":"x"}"#
        );
    }

    #[test]
    fn a_legacy_sync_membership_is_noticed_and_never_written_back() {
        let json = r#"{"github":{"a1":"pat"},"sync":{"group_id":"g","group_key":"k","device_token":"t","device_id":"d"}}"#;
        let store: SecretStore = serde_json::from_str(json).unwrap();
        assert!(store.legacy_sync.is_some());
        let out = serde_json::to_string(&store).unwrap();
        assert!(
            !out.contains("\"sync\"") && !out.contains("group_key"),
            "{out}"
        );
        assert_eq!(store.github.get("a1").map(String::as_str), Some("pat"));

        let clean: SecretStore = serde_json::from_str(&out).unwrap();
        assert!(clean.legacy_sync.is_none());
    }
}
