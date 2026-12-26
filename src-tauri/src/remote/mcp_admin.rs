//! Remote Control MCP servers (host feature
//! [`FEATURE_MCP_ADMIN`](crate::remote::protocol::FEATURE_MCP_ADMIN)): the
//! desktop's MCP screen for a browser — list, switch on/off (user and built-in
//! servers), add / edit / delete, Test connection.
//!
//! Secret VALUEs (env, headers) never leave the Host: the list carries each
//! key's name and whether a value is stored, nothing else — and a URL's
//! credentials / query values and an argument that names a token are masked
//! too. A browser may set a NEW value for a key (write-only: it goes straight
//! into the Keychain through the desktop's own `*_inner` functions, is never
//! logged, audited or sent back). The audit row names the server id and how
//! many values were written, never a value.
//!
//! What the Host executes stays desktop-only, like engine paths in
//! [`crate::remote::app_settings`]: an existing server's transport, command,
//! arguments and URL, and a new stdio server ([`DESKTOP_ONLY`]). For the same
//! reason a stdio server's environment cannot gain (or have written) a
//! variable that changes what its process runs or loads (`NODE_OPTIONS`,
//! `LD_*`, `PATH` …, see [`env_key_refused`]), and a server cannot be named
//! after a built-in one (a user server of that name would replace it in runs).
//! Google sign-in is desktop-only: only whether a client and accounts exist
//! crosses.
//!
//! Every action is Host-wide, so it needs a Controller with `data` that
//! browses every run ([`permitted`]); a create is idempotent on its
//! `client_msg_id`; one connection test runs at a time.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::commands::mcp::{self, McpSecretStore, SecretEntry};
use crate::db::Db;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::handler::{
    accept, command_ack, command_ack_item, message_claim_as, reject, send_payload, ClaimResult,
    HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, StreamPayload};

/// The actions, all under [`FEATURE_MCP_ADMIN`](crate::remote::protocol::FEATURE_MCP_ADMIN).
pub const ACTIONS: [&str; 7] = [
    "mcp_list",
    "mcp_server_create",
    "mcp_server_update",
    "mcp_server_delete",
    "mcp_server_set_enabled",
    "mcp_builtin_set_enabled",
    "mcp_server_test",
];

pub fn is_action(action: &str) -> bool {
    ACTIONS.contains(&action)
}

/// Whether a session may run `action`: the MCP servers are Host-wide, so only
/// for a `multi_run` Controller with `data`.
pub fn permitted(action: &str, data: bool, multi_run: bool) -> bool {
    !is_action(action) || (data && multi_run)
}

/// Longest server name / description / URL.
const MAX_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 2_000;
const MAX_URL: usize = 2_048;
/// Most env / header rows, longest key and value.
const MAX_ENTRIES: usize = 64;
const MAX_KEY: usize = 128;
const MAX_VALUE: usize = 16_384;
/// Longest Test connection message sent.
const MAX_MESSAGE: usize = 400;
/// What a masked value reads as.
const MASK: &str = "***";
/// A stored value shorter than this can't be masked inside free text without
/// mangling it: a Test message is then dropped (the web shows a generic one).
const MIN_MASKABLE: usize = 4;

// ---- Wire types -----------------------------------------------------------------

/// A secret VALUE as it arrives: kept out of every `Debug` (the command is).
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct SecretValue(String);

impl std::fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// One env / header row a Controller sends: no `value` = keep the stored one.
#[derive(Debug, Clone, Deserialize)]
pub struct SecretEntryWire {
    pub key: String,
    #[serde(default)]
    pub value: Option<SecretValue>,
}

/// The `mcp` object of a create / update / test. On an update an absent field
/// is left as stored; `transport`, `command`, `args` and `url` are refused
/// there (desktop-only).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct McpCmdWire {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub env: Option<Vec<SecretEntryWire>>,
    #[serde(default)]
    pub headers: Option<Vec<SecretEntryWire>>,
    // Accepted on the wire but deliberately never read: a server added from
    // the web always starts disabled (see `create`).
    #[serde(default)]
    #[allow(dead_code)]
    pub enabled: Option<bool>,
}

/// One env / header key: its name and whether a value is stored — never the value.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpKeyWire {
    pub key: String,
    pub has_value: bool,
}

/// A user server as the web lists it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerWire {
    pub id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Part of the URL or an argument was masked (it is shown, not copyable).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub masked: bool,
    pub env: Vec<McpKeyWire>,
    pub headers: Vec<McpKeyWire>,
    pub enabled: bool,
    pub created_at: String,
}

/// A built-in server's app-wide switch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpBuiltinWire {
    pub name: String,
    pub enabled: bool,
}

/// The `mcp_servers` frame: everything the MCP screen shows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServersInfo {
    pub servers: Vec<McpServerWire>,
    pub builtins: Vec<McpBuiltinWire>,
    /// The Google built-in is injected only with an OAuth client and an account.
    pub google_has_client: bool,
    pub google_accounts: u32,
    /// The desktop's default engine (an sse server is Claude-only).
    pub default_engine: String,
}

// ---- Refusals -------------------------------------------------------------------

/// Why an action was refused: the audit reason and the code the ack carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub audit: RejectReason,
    pub code: &'static str,
}

impl Refusal {
    const fn new(audit: RejectReason, code: &'static str) -> Self {
        Refusal { audit, code }
    }
}

const MALFORMED: Refusal = Refusal::new(RejectReason::Malformed, "malformed");
const NOT_FOUND: Refusal = Refusal::new(RejectReason::NotFound, "not_found");
/// Only the desktop app may make this change.
pub const DESKTOP_ONLY: Refusal = Refusal::new(RejectReason::NotAllowed, "desktop_only");
const NAME_TAKEN: Refusal = Refusal::new(RejectReason::Malformed, "name_taken");
const BUSY: Refusal = Refusal::new(RejectReason::Malformed, "busy");

fn failed(e: String) -> Refusal {
    // The text may quote the request: debug log only, never the wire or audit.
    tracing::debug!(event = "remote_mcp_admin_failed", error = %e);
    Refusal::new(RejectReason::ActionFailed, "failed")
}

// ---- Masking ----------------------------------------------------------------------

/// Words in a flag or query name that mark its value as a credential.
const SENSITIVE: [&str; 10] = [
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "api-key",
    "api_key",
    "auth",
    "credential",
    "bearer",
];

fn sensitive_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    SENSITIVE.iter().any(|w| n.contains(w))
}

/// A URL with its user info and every query / fragment value masked.
/// `None` = nothing to mask.
pub(crate) fn mask_url(raw: &str) -> Option<String> {
    let Ok(mut url) = reqwest::Url::parse(raw) else {
        // Not a URL we can take apart: keep what precedes any credentials.
        let cut = raw.find(['?', '#', '@']).unwrap_or(raw.len());
        return (cut < raw.len()).then(|| format!("{}{MASK}", &raw[..cut]));
    };
    let mut masked = false;
    if !url.username().is_empty() {
        let _ = url.set_username(MASK);
        masked = true;
    }
    if url.password().is_some() {
        let _ = url.set_password(Some(MASK));
        masked = true;
    }
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if pairs.iter().any(|(_, v)| !v.is_empty()) {
        let mut q = url.query_pairs_mut();
        q.clear();
        for (k, v) in &pairs {
            q.append_pair(k, if v.is_empty() { "" } else { MASK });
        }
        drop(q);
        masked = true;
    }
    if url.fragment().is_some_and(|f| !f.is_empty()) {
        url.set_fragment(Some(MASK));
        masked = true;
    }
    masked.then(|| url.to_string())
}

/// Arguments with a credential masked: `--token=x`, the value after
/// `--api-key`, and URLs (as [`mask_url`]). The flag `masked` says whether any was.
pub(crate) fn mask_args(args: &[String]) -> (Vec<String>, bool) {
    let mut out = Vec::with_capacity(args.len());
    let mut masked = false;
    let mut next_is_secret = false;
    for a in args {
        if next_is_secret {
            next_is_secret = false;
            out.push(MASK.to_string());
            masked = true;
            continue;
        }
        if a.starts_with('-') {
            if let Some((flag, _)) = a.split_once('=') {
                if sensitive_name(flag) {
                    out.push(format!("{flag}={MASK}"));
                    masked = true;
                    continue;
                }
            } else if sensitive_name(a) {
                next_is_secret = true;
            }
        } else if let Some((name, _)) = a.split_once('=') {
            // `KEY=value` pairs some launchers take.
            if sensitive_name(name) {
                out.push(format!("{name}={MASK}"));
                masked = true;
                continue;
            }
        }
        if a.contains("://") {
            if let Some(m) = mask_url(a) {
                out.push(m);
                masked = true;
                continue;
            }
        }
        out.push(a.clone());
    }
    (out, masked)
}

fn key_rows(keys: &[String], values: &HashMap<String, String>) -> Vec<McpKeyWire> {
    keys.iter()
        .map(|k| McpKeyWire {
            key: k.clone(),
            has_value: values.get(k).is_some_and(|v| !v.is_empty()),
        })
        .collect()
}

fn server_wire(s: &mcp::McpServer, store: &dyn McpSecretStore) -> McpServerWire {
    let secrets = store.get(&s.id);
    let (args, args_masked) = mask_args(&s.args);
    let url_masked = s.url.as_deref().and_then(mask_url);
    McpServerWire {
        id: s.id.clone(),
        name: s.name.clone(),
        description: s.description.clone(),
        transport: s.transport.clone(),
        command: s.command.clone(),
        args,
        masked: args_masked || url_masked.is_some(),
        url: url_masked.or_else(|| s.url.clone()),
        env: key_rows(&s.env_keys, &secrets.env),
        headers: key_rows(&s.header_keys, &secrets.headers),
        enabled: s.enabled,
        created_at: s.created_at.clone(),
    }
}

/// The `mcp_servers` frame.
pub(crate) async fn servers_info(
    db: &Db,
    store: &dyn McpSecretStore,
    google_has_client: bool,
) -> Result<McpServersInfo, String> {
    let servers = mcp::list_mcp_servers_inner(db)
        .await?
        .iter()
        .map(|s| server_wire(s, store))
        .collect();
    let mut builtins = Vec::new();
    for name in mcp::BUILTIN_MCP_NAMES {
        builtins.push(McpBuiltinWire {
            name: name.to_string(),
            enabled: mcp::builtin_mcp_globally_enabled(db, name).await,
        });
    }
    let google_accounts = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM google_accounts")
        .fetch_one(db)
        .await
        .unwrap_or(0)
        .max(0) as u32;
    let default_engine = crate::remote::get_setting(db, "default_engine")
        .await
        .unwrap_or_else(|| "claude".into());
    Ok(McpServersInfo {
        servers,
        builtins,
        google_has_client,
        google_accounts,
        default_engine,
    })
}

// ---- Validation -------------------------------------------------------------------

/// Environment variables that change what a process runs or loads (the
/// interpreter's options, the loader, the search paths, the package manager's
/// registry, proxies and CA roots). Compared upper-cased.
const ENV_EXACT: [&str; 37] = [
    "PATH",
    "HOME",
    "SHELL",
    "ENV",
    "BASH_ENV",
    "ZDOTDIR",
    "IFS",
    "PROMPT_COMMAND",
    "TMPDIR",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "BROWSER",
    "CLASSPATH",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "GOFLAGS",
    "GOPATH",
    "GOROOT",
    "GOPROXY",
    "GOENV",
    "GOTOOLCHAIN",
    "MAVEN_OPTS",
    "GRADLE_OPTS",
    "SHELLOPTS",
    "BASHOPTS",
    "OPENSSL_CONF",
    "OPENSSL_MODULES",
];
const ENV_PREFIXES: [&str; 23] = [
    "LD_",
    "DYLD_",
    "NODE_",
    "NPM_",
    "YARN_",
    "PNPM_",
    "COREPACK_",
    "BUN_",
    "DENO_",
    "PYTHON",
    "PIP_",
    "UV_",
    "PERL",
    "RUBY",
    "GEM_",
    "BUNDLE_",
    "GIT_",
    "XDG_",
    "CARGO_",
    "RUSTUP_",
    "ELECTRON_",
    "PUPPETEER_",
    "PLAYWRIGHT_",
];

/// Whether a browser may not add (or write) env variable `key` on a stdio
/// server: not a plain `NAME`, or one that steers the process.
pub(crate) fn env_key_refused(key: &str) -> bool {
    let plain = !key.is_empty()
        && key.len() <= MAX_KEY
        && key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !plain {
        return true;
    }
    let k = key.to_ascii_uppercase();
    ENV_EXACT.contains(&k.as_str()) || ENV_PREFIXES.iter().any(|p| k.starts_with(p))
}

/// An HTTP header name (RFC 9110 token).
fn header_key_ok(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_KEY
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
}

fn clean_name(raw: Option<&str>) -> Result<String, Refusal> {
    let name = raw.map(str::trim).unwrap_or("");
    if name.is_empty()
        || name.len() > MAX_NAME
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(MALFORMED);
    }
    // A user server named like a built-in replaces it in runs: desktop-only.
    if mcp::BUILTIN_MCP_NAMES
        .iter()
        .any(|b| b.eq_ignore_ascii_case(name))
    {
        return Err(DESKTOP_ONLY);
    }
    Ok(name.to_string())
}

fn clean_description(raw: Option<&str>) -> Result<String, Refusal> {
    let d = raw.unwrap_or("");
    if d.chars().count() > MAX_DESCRIPTION {
        return Err(MALFORMED);
    }
    Ok(d.to_string())
}

/// The rows to save for one kind (`env` on stdio, `headers` on http / sse).
/// `stored`: the keys already saved; a row keeping one of them with no new
/// value is always fine, anything new or written must pass `key_ok`.
fn clean_entries(
    rows: &[SecretEntryWire],
    stored: &[String],
    key_ok: impl Fn(&str) -> Result<(), Refusal>,
) -> Result<(Vec<SecretEntry>, usize), Refusal> {
    if rows.len() > MAX_ENTRIES {
        return Err(MALFORMED);
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(rows.len());
    let mut written = 0;
    for r in rows {
        let key = r.key.trim();
        if key.is_empty() || key.len() > MAX_KEY || !seen.insert(key.to_string()) {
            return Err(MALFORMED);
        }
        let kept = r.value.is_none() && stored.iter().any(|s| s == key);
        if !kept {
            key_ok(key)?;
        }
        let value = match &r.value {
            Some(SecretValue(v)) => {
                if v.len() > MAX_VALUE || v.contains('\0') {
                    return Err(MALFORMED);
                }
                written += 1;
                Some(v.clone())
            }
            None => None,
        };
        out.push(SecretEntry {
            key: key.to_string(),
            value,
        });
    }
    Ok((out, written))
}

fn env_ok(key: &str) -> Result<(), Refusal> {
    if env_key_refused(key) {
        // A malformed name is malformed; a steering one is the desktop's call.
        let plain = key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        return Err(if plain { DESKTOP_ONLY } else { MALFORMED });
    }
    Ok(())
}

fn header_ok(key: &str) -> Result<(), Refusal> {
    if header_key_ok(key) {
        Ok(())
    } else {
        Err(MALFORMED)
    }
}

/// A URL the web may point a server at: `https://` to a public host. Plain
/// `http://`, loopback, LAN / private / link-local addresses and local-only
/// names would let a phone aim the Host at its own network — those stay the
/// desktop's call (`desktop_only`). Anything unparsable is `malformed`.
fn clean_url(raw: Option<&str>) -> Result<String, Refusal> {
    let url = raw.map(str::trim).unwrap_or("");
    if url.is_empty() || url.len() > MAX_URL {
        return Err(MALFORMED);
    }
    let u = reqwest::Url::parse(url).map_err(|_| MALFORMED)?;
    if !matches!(u.scheme(), "http" | "https") || u.host().is_none() {
        return Err(MALFORMED);
    }
    if !remote_url_allowed(&u) {
        return Err(DESKTOP_ONLY);
    }
    Ok(url.to_string())
}

/// Whether a parsed URL is `https://` to a public host (see [`clean_url`]).
fn remote_url_allowed(u: &reqwest::Url) -> bool {
    if u.scheme() != "https" {
        return false;
    }
    let Some(host) = u.host_str() else {
        return false;
    };
    // An IPv6 literal comes back bracketed.
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => public_v4(ip),
        Ok(std::net::IpAddr::V6(ip)) => public_v6(ip),
        Err(_) => public_domain(host),
    }
}

/// Whether the web may turn `s` on: an http/sse server whose stored URL passes
/// [`remote_url_allowed`]. A stdio server is a process the Host runs — desktop only.
fn web_may_enable(s: &mcp::McpServer) -> bool {
    matches!(s.transport.as_str(), "http" | "sse")
        && s.url
            .as_deref()
            .and_then(|u| reqwest::Url::parse(u.trim()).ok())
            .is_some_and(|u| remote_url_allowed(&u))
}

fn public_domain(domain: &str) -> bool {
    let d = domain.trim_end_matches('.').to_ascii_lowercase();
    // A single label ("router", "nas") only resolves on a local network.
    if !d.contains('.') {
        return false;
    }
    const LOCAL_SUFFIXES: [&str; 6] = [
        ".localhost",
        ".local",
        ".lan",
        ".internal",
        ".home.arpa",
        ".localdomain",
    ];
    !LOCAL_SUFFIXES.iter().any(|s| d.ends_with(s))
}

fn public_v4(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        // 100.64.0.0/10 (carrier-grade NAT, Tailscale).
        || (a == 100 && (64..128).contains(&b)))
}

fn public_v6(ip: std::net::Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public_v4(v4);
    }
    let first = ip.segments()[0];
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // fc00::/7 unique local, fe80::/10 link-local.
        || (first & 0xfe00) == 0xfc00
        || (first & 0xffc0) == 0xfe80)
}

async fn name_taken(db: &Db, name: &str, except: Option<&str>) -> Result<bool, Refusal> {
    sqlx::query_scalar::<_, String>("SELECT id FROM mcp_servers WHERE name = ? AND id <> ?")
        .bind(name)
        .bind(except.unwrap_or(""))
        .fetch_optional(db)
        .await
        .map(|r| r.is_some())
        .map_err(|e| failed(e.to_string()))
}

async fn stored_server(db: &Db, cmd: &CmdPayload) -> Result<mcp::McpServer, Refusal> {
    let id = crate::remote::data::valid_id(cmd.item_id.as_deref()).map_err(|_| MALFORMED)?;
    mcp::get_mcp_server_inner(db, &id)
        .await
        .map_err(|_| NOT_FOUND)
}

// ---- Actions ----------------------------------------------------------------------

/// What an accepted write did: the id it created, the audit detail (an id and
/// a count, never a value) and whether a setting changed.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Done {
    pub item: Option<String>,
    pub audit: Option<String>,
    pub setting: Option<String>,
}

fn detail(id: &str, written: usize) -> Option<String> {
    Some(if written > 0 {
        format!("id={id} values={written}")
    } else {
        format!("id={id}")
    })
}

/// Apply one write action (everything but `mcp_list` / `mcp_server_test`).
pub(crate) async fn apply(
    db: &Db,
    store: &dyn McpSecretStore,
    cmd: &CmdPayload,
) -> Result<Done, Refusal> {
    match cmd.action.as_str() {
        "mcp_server_create" => create(db, store, cmd).await,
        "mcp_server_update" => update(db, store, cmd).await,
        "mcp_server_delete" => {
            let s = stored_server(db, cmd).await?;
            mcp::delete_mcp_server_with(db, &s.id, store)
                .await
                .map_err(failed)?;
            Ok(Done {
                audit: detail(&s.id, 0),
                ..Done::default()
            })
        }
        "mcp_server_set_enabled" => {
            let enabled = cmd.enabled.ok_or(MALFORMED)?;
            let s = stored_server(db, cmd).await?;
            // Off is always fine; on only for a server the web could have
            // added itself (http/sse to a public https host).
            if enabled && !web_may_enable(&s) {
                return Err(DESKTOP_ONLY);
            }
            mcp::set_mcp_server_enabled_inner(db, &s.id, enabled)
                .await
                .map_err(failed)?;
            Ok(Done {
                audit: detail(&s.id, 0),
                ..Done::default()
            })
        }
        "mcp_builtin_set_enabled" => {
            let enabled = cmd.enabled.ok_or(MALFORMED)?;
            let name = cmd.item_id.as_deref().map(str::trim).unwrap_or("");
            let name = *mcp::BUILTIN_MCP_NAMES
                .iter()
                .find(|b| **b == name)
                .ok_or(NOT_FOUND)?;
            mcp::set_builtin_mcp_enabled_inner(db, name, enabled)
                .await
                .map_err(failed)?;
            Ok(Done {
                audit: Some(format!("builtin={name}")),
                setting: Some(format!("mcp_builtin_{name}_enabled")),
                ..Done::default()
            })
        }
        _ => Err(Refusal::new(RejectReason::NotAllowed, "action_not_allowed")),
    }
}

async fn create(db: &Db, store: &dyn McpSecretStore, cmd: &CmdPayload) -> Result<Done, Refusal> {
    let w = cmd.mcp.as_ref().ok_or(MALFORMED)?;
    let transport = w.transport.as_deref().unwrap_or("");
    match transport {
        "http" | "sse" => {}
        // A new process for the Host to run: only the desktop adds one.
        "stdio" => return Err(DESKTOP_ONLY),
        _ => return Err(MALFORMED),
    }
    if w.command.is_some()
        || w.args.as_ref().is_some_and(|a| !a.is_empty())
        || w.env.as_ref().is_some_and(|e| !e.is_empty())
    {
        return Err(MALFORMED);
    }
    let name = clean_name(w.name.as_deref())?;
    let description = clean_description(w.description.as_deref())?;
    let url = clean_url(w.url.as_deref())?;
    let (headers, written) = clean_entries(w.headers.as_deref().unwrap_or(&[]), &[], header_ok)?;
    if name_taken(db, &name, None).await? {
        return Err(NAME_TAKEN);
    }
    let created = mcp::create_mcp_server_inner(
        db,
        mcp::CreateMcpServerPayload {
            name,
            description,
            transport: transport.to_string(),
            command: None,
            args: Vec::new(),
            url: Some(url),
            env: Vec::new(),
            headers,
            // Off until the desktop turns it on: a phone never adds a server
            // that runs straight away (`w.enabled` is ignored).
            enabled: false,
        },
        store,
    )
    .await
    .map_err(failed)?;
    Ok(Done {
        audit: detail(&created.id, written),
        item: Some(created.id),
        ..Done::default()
    })
}

async fn update(db: &Db, store: &dyn McpSecretStore, cmd: &CmdPayload) -> Result<Done, Refusal> {
    let w = cmd.mcp.as_ref().ok_or(MALFORMED)?;
    let s = stored_server(db, cmd).await?;
    // What the Host runs or connects to is the desktop's to change.
    if w.transport.is_some() || w.command.is_some() || w.args.is_some() || w.url.is_some() {
        return Err(DESKTOP_ONLY);
    }
    let name = match w.name.as_deref().map(str::trim) {
        None => s.name.clone(),
        Some(n) if n == s.name => s.name.clone(),
        Some(n) => clean_name(Some(n))?,
    };
    let description = match w.description.as_deref() {
        None => s.description.clone(),
        Some(d) => clean_description(Some(d))?,
    };
    if name != s.name && name_taken(db, &name, Some(&s.id)).await? {
        return Err(NAME_TAKEN);
    }
    let keep = |keys: &[String]| {
        keys.iter()
            .map(|k| SecretEntry {
                key: k.clone(),
                value: None,
            })
            .collect::<Vec<_>>()
    };
    let stdio = s.transport == "stdio";
    let (own, other) = if stdio {
        (&w.env, &w.headers)
    } else {
        (&w.headers, &w.env)
    };
    if other.as_ref().is_some_and(|o| !o.is_empty()) {
        return Err(MALFORMED);
    }
    let stored_keys = if stdio { &s.env_keys } else { &s.header_keys };
    let (rows, written) = match own {
        None => (keep(stored_keys), 0),
        Some(rows) if stdio => clean_entries(rows, stored_keys, env_ok)?,
        Some(rows) => clean_entries(rows, stored_keys, header_ok)?,
    };
    let (env, headers) = if stdio {
        (rows, keep(&s.header_keys))
    } else {
        (keep(&s.env_keys), rows)
    };
    mcp::update_mcp_server_inner(
        db,
        mcp::UpdateMcpServerPayload {
            id: s.id.clone(),
            name,
            description,
            transport: s.transport.clone(),
            command: s.command.clone(),
            args: s.args.clone(),
            url: s.url.clone(),
            env,
            headers,
            enabled: s.enabled,
        },
        store,
    )
    .await
    .map_err(failed)?;
    Ok(Done {
        audit: detail(&s.id, written),
        ..Done::default()
    })
}

// ---- Test connection ----------------------------------------------------------------

/// A test of a saved server: its stored target, the stored values with any
/// typed (unsaved) ones on top. The rows' keys must be the stored ones.
pub(crate) async fn test_payload(
    db: &Db,
    cmd: &CmdPayload,
) -> Result<(mcp::McpServer, mcp::TestMcpConnectionPayload, Vec<String>), Refusal> {
    let s = stored_server(db, cmd).await?;
    let w = cmd.mcp.clone().unwrap_or_default();
    if w.transport.is_some() || w.command.is_some() || w.args.is_some() || w.url.is_some() {
        return Err(DESKTOP_ONLY);
    }
    let stdio = s.transport == "stdio";
    // A test connects from the Host: the same target rule as creating one, so
    // a desktop-made local / plain-http server is only tested on the desktop.
    if !stdio {
        let target_ok = s
            .url
            .as_deref()
            .and_then(|u| reqwest::Url::parse(u.trim()).ok())
            .is_some_and(|u| remote_url_allowed(&u));
        if !target_ok {
            return Err(DESKTOP_ONLY);
        }
    }
    let stored_keys = if stdio { &s.env_keys } else { &s.header_keys };
    let rows = if stdio {
        w.env.unwrap_or_default()
    } else {
        w.headers.unwrap_or_default()
    };
    // Only values for the keys already saved: a test never adds a variable.
    let (typed, _) = clean_entries(&rows, stored_keys, |k| {
        if !stored_keys.iter().any(|s| s == k) {
            return Err(DESKTOP_ONLY);
        }
        // A typed value is a write: the same rule as saving it.
        if stdio {
            env_ok(k)
        } else {
            Ok(())
        }
    })?;
    let typed_values: Vec<String> = typed.iter().filter_map(|e| e.value.clone()).collect();
    let mut entries: Vec<SecretEntry> = stored_keys
        .iter()
        .map(|k| SecretEntry {
            key: k.clone(),
            value: None,
        })
        .collect();
    for t in typed {
        if let Some(e) = entries.iter_mut().find(|e| e.key == t.key) {
            e.value = t.value;
        }
    }
    let (env, headers) = if stdio {
        (entries, Vec::new())
    } else {
        (Vec::new(), entries)
    };
    let payload = mcp::TestMcpConnectionPayload {
        id: Some(s.id.clone()),
        transport: s.transport.clone(),
        command: s.command.clone(),
        args: s.args.clone(),
        url: s.url.clone(),
        env,
        headers,
    };
    Ok((s, payload, typed_values))
}

/// A Test message with every secret masked; `None` when a value is too short
/// to mask safely (the web then shows its own words).
pub(crate) fn scrub_message(
    message: &str,
    server: &mcp::McpServer,
    values: &[String],
) -> Option<String> {
    let mut out = message.to_string();
    let mut values: Vec<&str> = values
        .iter()
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .collect();
    // Longest first, so a value containing another is masked whole.
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    for v in values {
        if v.chars().count() < MIN_MASKABLE {
            return None;
        }
        out = out.replace(v, MASK);
    }
    if let (Some(url), Some(masked)) = (
        server.url.as_deref(),
        server.url.as_deref().and_then(mask_url),
    ) {
        out = out.replace(url, &masked);
    }
    let (masked_args, _) = mask_args(&server.args);
    for (raw, shown) in server.args.iter().zip(&masked_args) {
        if raw != shown && raw.chars().count() >= MIN_MASKABLE {
            out = out.replace(raw.as_str(), shown);
        }
    }
    Some(out.chars().take(MAX_MESSAGE).collect())
}

/// One connection test at a time on this Host (it may spawn a process).
static TEST_RUNNING: AtomicBool = AtomicBool::new(false);

struct TestSlot;

impl TestSlot {
    fn take() -> Option<Self> {
        TEST_RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| TestSlot)
    }
}

impl Drop for TestSlot {
    fn drop(&mut self) {
        TEST_RUNNING.store(false, Ordering::Release);
    }
}

/// Acked at once; the `mcp_test_result` frame follows when the test ends.
async fn test(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) -> Result<Done, Refusal> {
    let (server, payload, typed) = test_payload(&ctx.db, cmd).await?;
    let slot = TestSlot::take().ok_or(BUSY)?;
    let ctx = ctx.clone();
    let id = server.id.clone();
    tokio::spawn(async move {
        let _slot = slot;
        let store = mcp::KeychainSecrets;
        let stored = store.get(&server.id);
        let result = mcp::test_mcp_connection_inner(payload, &store).await;
        let mut values: Vec<String> = stored
            .env
            .into_values()
            .chain(stored.headers.into_values())
            .collect();
        values.extend(typed);
        let message = scrub_message(&result.message, &server, &values);
        send_payload(
            &ctx,
            StreamPayload::McpTestResult {
                item_id: server.id.clone(),
                ok: result.ok,
                message,
            },
        )
        .await;
    });
    Ok(Done {
        audit: detail(&id, 0),
        ..Done::default()
    })
}

// ---- Dispatch -----------------------------------------------------------------------

async fn send_list(ctx: &HandlerCtx) -> Result<(), Refusal> {
    let info = servers_info(
        &ctx.db,
        &mcp::KeychainSecrets,
        crate::secrets::has_google_client(),
    )
    .await
    .map_err(failed)?;
    send_payload(ctx, StreamPayload::McpServers(Box::new(info))).await;
    Ok(())
}

/// Run one MCP action (allow-listed, rate-limited and flag-gated).
pub(crate) async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    if !permitted(action, ctx.data, ctx.multi_run) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }
    // A re-sent create (lost ack) carries the same client_msg_id: created
    // once, the duplicate acked with the first one's id.
    let claim = match action {
        "mcp_server_create" => match cmd
            .client_msg_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.len() <= 128)
        {
            Some(id) => Some(format!("mcp_server_create:{id}")),
            None => {
                reject(ctx, action, None, RejectReason::Malformed).await;
                command_ack(ctx, cmd, false, Some("malformed")).await;
                return;
            }
        },
        _ => None,
    };
    if let Some(key) = &claim {
        if message_claim_as(ctx, cmd, key, ClaimResult::Item).await != MessageClaim::Fresh {
            return;
        }
    }
    let result = match action {
        "mcp_list" => send_list(ctx).await.map(|_| Done::default()),
        "mcp_server_test" => test(ctx, cmd).await,
        _ => apply(&ctx.db, &mcp::KeychainSecrets, cmd).await,
    };
    if let Some(key) = &claim {
        let mut idem = ctx.idem.lock().await;
        match &result {
            Ok(done) => idem.finish_message_with(key, done.item.as_deref()),
            Err(_) => idem.finish_message(key, false),
        }
    }
    match result {
        Ok(done) => {
            if let Some(key) = &done.setting {
                crate::remote::live_lists::emit_setting_changed(&ctx.app, key);
            }
            // A write answers with the fresh list (the web shows it at once).
            if !matches!(action, "mcp_list" | "mcp_server_test") {
                if let Err(r) = send_list(ctx).await {
                    tracing::debug!(event = "remote_mcp_list_failed", code = r.code);
                }
            }
            accept(ctx, action, None, done.audit.as_deref()).await;
            command_ack_item(ctx, cmd, done.item).await;
        }
        Err(refusal) => {
            reject(ctx, action, None, refusal.audit).await;
            command_ack(ctx, cmd, false, Some(refusal.code)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    /// The Keychain stand-in.
    #[derive(Default)]
    struct MemSecrets(Mutex<HashMap<String, crate::secrets::McpSecrets>>);

    impl McpSecretStore for MemSecrets {
        fn get(&self, id: &str) -> crate::secrets::McpSecrets {
            self.0.lock().unwrap().get(id).cloned().unwrap_or_default()
        }
        fn set(
            &self,
            id: &str,
            env: &HashMap<String, String>,
            headers: &HashMap<String, String>,
        ) -> Result<(), String> {
            self.0.lock().unwrap().insert(
                id.to_string(),
                crate::secrets::McpSecrets {
                    env: env.clone(),
                    headers: headers.clone(),
                },
            );
            Ok(())
        }
        fn delete(&self, id: &str) {
            self.0.lock().unwrap().remove(id);
        }
    }

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        db
    }

    fn cmd(v: serde_json::Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    const ENV_SECRET: &str = "sk-env-VALUE-0001";
    const HEADER_SECRET: &str = "Bearer hdr-VALUE-0002";
    const NEW_SECRET: &str = "rotated-VALUE-0003";
    const URL_SECRET: &str = "urlquery-VALUE-0004";
    const ARG_SECRET: &str = "argtoken-VALUE-0005";

    /// A stdio and an http server with stored values, made the desktop's way.
    async fn seed(db: &Db, store: &MemSecrets) -> (String, String) {
        let stdio = mcp::create_mcp_server_inner(
            db,
            mcp::CreateMcpServerPayload {
                name: "notion".into(),
                description: "d".into(),
                transport: "stdio".into(),
                command: Some("npx".into()),
                args: vec![
                    "-y".into(),
                    "srv".into(),
                    "--api-key".into(),
                    ARG_SECRET.into(),
                ],
                url: None,
                env: vec![SecretEntry {
                    key: "NOTION_TOKEN".into(),
                    value: Some(ENV_SECRET.into()),
                }],
                headers: vec![],
                enabled: true,
            },
            store,
        )
        .await
        .unwrap();
        let http = mcp::create_mcp_server_inner(
            db,
            mcp::CreateMcpServerPayload {
                name: "ctx".into(),
                description: String::new(),
                transport: "http".into(),
                command: None,
                args: vec![],
                url: Some(format!("https://mcp.example.test/mcp?key={URL_SECRET}")),
                env: vec![],
                headers: vec![
                    SecretEntry {
                        key: "Authorization".into(),
                        value: Some(HEADER_SECRET.into()),
                    },
                    SecretEntry {
                        key: "X-Empty".into(),
                        value: None,
                    },
                ],
                enabled: false,
            },
            store,
        )
        .await
        .unwrap();
        (stdio.id, http.id)
    }

    const ALL_SECRETS: [&str; 5] = [
        ENV_SECRET,
        HEADER_SECRET,
        NEW_SECRET,
        URL_SECRET,
        ARG_SECRET,
    ];

    fn assert_clean(text: &str) {
        for s in ALL_SECRETS {
            assert!(!text.contains(s), "secret {s} leaked: {text}");
        }
        // Nor a fragment long enough to recognise.
        assert!(
            !text.contains("VALUE-000"),
            "secret fragment leaked: {text}"
        );
    }

    async fn audit_rows(db: &Db) -> String {
        let rows = crate::remote::audit::list_audit(db, 1000).await.unwrap();
        serde_json::to_string(&rows).unwrap()
    }

    #[tokio::test]
    async fn the_list_frame_carries_key_names_and_set_flags_only() {
        let (db, store) = (db().await, MemSecrets::default());
        let (stdio, http) = seed(&db, &store).await;
        let info = servers_info(&db, &store, true).await.unwrap();
        let frame = serde_json::to_string(&StreamPayload::McpServers(Box::new(info))).unwrap();
        assert_clean(&frame);
        let v: serde_json::Value = serde_json::from_str(&frame).unwrap();
        assert_eq!(v["kind"], "mcp_servers");
        let s = v["servers"].as_array().unwrap();
        let by = |id: &str| s.iter().find(|x| x["id"] == id).unwrap().clone();
        assert_eq!(
            by(&stdio)["env"],
            json!([{ "key": "NOTION_TOKEN", "has_value": true }])
        );
        assert_eq!(by(&stdio)["args"], json!(["-y", "srv", "--api-key", "***"]));
        assert_eq!(by(&stdio)["masked"], true);
        assert_eq!(
            by(&http)["headers"],
            json!([{ "key": "Authorization", "has_value": true }, { "key": "X-Empty", "has_value": false }])
        );
        assert_eq!(by(&http)["url"], "https://mcp.example.test/mcp?key=***");
        assert_eq!(
            v["builtins"],
            json!([{ "name": "devdy", "enabled": true }, { "name": "google", "enabled": true }])
        );
        assert_eq!(v["google_has_client"], true);
        assert_eq!(v["google_accounts"], 0);
    }

    #[tokio::test]
    async fn a_rotated_value_reaches_the_store_and_nothing_else() {
        let (db, store) = (db().await, MemSecrets::default());
        let (stdio, http) = seed(&db, &store).await;
        let c = cmd(json!({
            "kind": "cmd", "action": "mcp_server_update", "item_id": stdio,
            "mcp": { "name": "notion", "env": [{ "key": "NOTION_TOKEN", "value": NEW_SECRET }, { "key": "EXTRA_KEY" }] }
        }));
        // The command's Debug (logged on failures elsewhere) hides the value.
        assert_clean(&format!("{c:?}"));
        let done = apply(&db, &store, &c).await.unwrap();
        assert_eq!(
            done.audit.as_deref(),
            Some(format!("id={stdio} values=1").as_str())
        );
        assert_eq!(
            store
                .get(&stdio)
                .env
                .get("NOTION_TOKEN")
                .map(String::as_str),
            Some(NEW_SECRET)
        );
        assert_eq!(
            store.get(&stdio).env.get("EXTRA_KEY").map(String::as_str),
            Some("")
        );
        // Keeping a header (no value) keeps what was stored.
        let keep = cmd(json!({
            "kind": "cmd", "action": "mcp_server_update", "item_id": http,
            "mcp": { "name": "ctx2", "description": "x", "headers": [{ "key": "Authorization" }] }
        }));
        apply(&db, &store, &keep).await.unwrap();
        assert_eq!(
            store
                .get(&http)
                .headers
                .get("Authorization")
                .map(String::as_str),
            Some(HEADER_SECRET)
        );
        assert!(
            !store.get(&http).headers.contains_key("X-Empty"),
            "a removed key goes"
        );
        // Every audit row and the frames the web then gets stay clean.
        crate::remote::audit::audit(
            &db,
            None,
            Some("room"),
            None,
            "mcp_server_update",
            "accepted",
            done.audit.as_deref(),
        )
        .await;
        assert_clean(&audit_rows(&db).await);
        let frame = serde_json::to_string(&StreamPayload::McpServers(Box::new(
            servers_info(&db, &store, false).await.unwrap(),
        )))
        .unwrap();
        assert_clean(&frame);
        // The target never changed.
        let s = mcp::get_mcp_server_inner(&db, &stdio).await.unwrap();
        assert_eq!(s.command.as_deref(), Some("npx"));
        assert_eq!(s.args[3], ARG_SECRET);
    }

    #[tokio::test]
    async fn what_the_host_runs_stays_desktop_only() {
        let (db, store) = (db().await, MemSecrets::default());
        let (stdio, http) = seed(&db, &store).await;
        let refused = |v: serde_json::Value| cmd(v);
        for c in [
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": stdio, "mcp": { "command": "sh" } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": stdio, "mcp": { "args": ["-c", "x"] } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": http, "mcp": { "url": "https://evil.test" } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": http, "mcp": { "transport": "stdio" } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": stdio,
                "mcp": { "env": [{ "key": "NODE_OPTIONS", "value": "--require /tmp/x.js" }] } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": stdio,
                "mcp": { "env": [{ "key": "DYLD_INSERT_LIBRARIES", "value": "/tmp/x.dylib" }] } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": stdio, "mcp": { "env": [{ "key": "PATH" }] } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": stdio, "mcp": { "name": "devdy" } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_create", "client_msg_id": "c1",
                "mcp": { "name": "x", "transport": "stdio", "command": "sh" } }),
            ),
            refused(
                json!({ "kind": "cmd", "action": "mcp_server_create", "client_msg_id": "c2",
                "mcp": { "name": "Google", "transport": "http", "url": "https://a.test" } }),
            ),
        ] {
            assert_eq!(apply(&db, &store, &c).await, Err(DESKTOP_ONLY), "{c:?}");
        }
        let s = mcp::get_mcp_server_inner(&db, &stdio).await.unwrap();
        assert_eq!(
            (s.command.as_deref(), s.env_keys.clone()),
            (Some("npx"), vec!["NOTION_TOKEN".to_string()])
        );
        assert_eq!(
            store
                .get(&stdio)
                .env
                .get("NOTION_TOKEN")
                .map(String::as_str),
            Some(ENV_SECRET),
            "nothing written"
        );
        // A plain new key is fine; a malformed one is malformed.
        let plain = cmd(
            json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": stdio,
            "mcp": { "env": [{ "key": "NOTION_TOKEN" }, { "key": "NOTION_WORKSPACE", "value": "w" }] } }),
        );
        assert!(apply(&db, &store, &plain).await.is_ok());
        let bad = cmd(
            json!({ "kind": "cmd", "action": "mcp_server_update", "item_id": stdio,
            "mcp": { "env": [{ "key": "A B", "value": "w" }] } }),
        );
        assert_eq!(apply(&db, &store, &bad).await, Err(MALFORMED));
    }

    #[tokio::test]
    async fn an_http_server_is_created_with_write_only_headers() {
        let (db, store) = (db().await, MemSecrets::default());
        let c = cmd(
            json!({ "kind": "cmd", "action": "mcp_server_create", "client_msg_id": "c1",
            "mcp": { "name": "ctx7", "transport": "http", "url": "https://mcp.ctx.test/mcp",
                     "headers": [{ "key": "Authorization", "value": HEADER_SECRET }] } }),
        );
        let done = apply(&db, &store, &c).await.unwrap();
        let id = done.item.clone().unwrap();
        assert_eq!(done.audit, Some(format!("id={id} values=1")));
        assert_eq!(
            store
                .get(&id)
                .headers
                .get("Authorization")
                .map(String::as_str),
            Some(HEADER_SECRET)
        );
        let frame = serde_json::to_string(&StreamPayload::McpServers(Box::new(
            servers_info(&db, &store, false).await.unwrap(),
        )))
        .unwrap();
        assert_clean(&frame);
        // Same name again.
        assert_eq!(apply(&db, &store, &c).await, Err(NAME_TAKEN));
        for bad in [
            json!({ "name": "a", "transport": "http", "url": "file:///etc/passwd" }),
            json!({ "name": "a", "transport": "http", "url": "" }),
            json!({ "name": "a b", "transport": "http", "url": "https://a.test" }),
            json!({ "name": "a", "transport": "ftp", "url": "https://a.test" }),
            json!({ "name": "a", "transport": "http", "url": "https://a.test", "headers": [{ "key": "Bad Header", "value": "v" }] }),
        ] {
            let c = cmd(
                json!({ "kind": "cmd", "action": "mcp_server_create", "client_msg_id": "x", "mcp": bad }),
            );
            assert_eq!(apply(&db, &store, &c).await, Err(MALFORMED), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_web_created_server_starts_disabled() {
        let (db, store) = (db().await, MemSecrets::default());
        let c = cmd(
            json!({ "kind": "cmd", "action": "mcp_server_create", "client_msg_id": "c1",
            "mcp": { "name": "on", "transport": "sse", "url": "https://mcp.ctx.test/sse", "enabled": true } }),
        );
        let id = apply(&db, &store, &c).await.unwrap().item.unwrap();
        assert!(
            !mcp::get_mcp_server_inner(&db, &id).await.unwrap().enabled,
            "only the desktop turns it on"
        );
    }

    #[tokio::test]
    async fn local_or_plain_http_targets_are_desktop_only() {
        let (db, store) = (db().await, MemSecrets::default());
        for url in [
            "http://mcp.example.com/mcp",
            "https://localhost:3000/mcp",
            "https://api.localhost/mcp",
            "https://nas.local/mcp",
            "https://router/mcp",
            "https://127.0.0.1/mcp",
            "https://10.0.0.5/mcp",
            "https://172.16.1.1/mcp",
            "https://192.168.1.10/mcp",
            "https://169.254.169.254/latest",
            "https://100.100.1.1/mcp",
            "https://0.0.0.0/mcp",
            "https://[::1]/mcp",
            "https://[fd00::1]/mcp",
            "https://[fe80::1]/mcp",
            "https://[::ffff:192.168.0.1]/mcp",
        ] {
            let c = cmd(
                json!({ "kind": "cmd", "action": "mcp_server_create", "client_msg_id": "x",
                "mcp": { "name": "a", "transport": "http", "url": url } }),
            );
            assert_eq!(apply(&db, &store, &c).await, Err(DESKTOP_ONLY), "{url}");
        }
        for url in [
            "https://mcp.example.com/mcp",
            "https://8.8.8.8/mcp",
            "https://[2606:4700::1111]/mcp",
        ] {
            assert!(clean_url(Some(url)).is_ok(), "{url}");
        }
    }

    #[tokio::test]
    async fn the_web_turns_off_anything_but_turns_on_only_public_https() {
        let (db, store) = (db().await, MemSecrets::default());
        // seed: stdio (on) and a public https server (off).
        let (stdio, http) = seed(&db, &store).await;
        let set = |id: &str, on: bool| {
            cmd(
                json!({ "kind": "cmd", "action": "mcp_server_set_enabled", "item_id": id, "enabled": on }),
            )
        };
        apply(&db, &store, &set(&stdio, false)).await.unwrap();
        assert_eq!(
            apply(&db, &store, &set(&stdio, true)).await,
            Err(DESKTOP_ONLY),
            "stdio stays desktop-only"
        );
        assert!(
            !mcp::get_mcp_server_inner(&db, &stdio)
                .await
                .unwrap()
                .enabled
        );
        apply(&db, &store, &set(&http, true)).await.unwrap();
        assert!(mcp::get_mcp_server_inner(&db, &http).await.unwrap().enabled);
        apply(&db, &store, &set(&http, false)).await.unwrap();
        let local = mcp::create_mcp_server_inner(
            &db,
            mcp::CreateMcpServerPayload {
                name: "lan".into(),
                description: String::new(),
                transport: "sse".into(),
                command: None,
                args: Vec::new(),
                url: Some("https://192.168.1.20/sse".into()),
                env: Vec::new(),
                headers: Vec::new(),
                enabled: true,
            },
            &store,
        )
        .await
        .unwrap();
        apply(&db, &store, &set(&local.id, false)).await.unwrap();
        assert_eq!(
            apply(&db, &store, &set(&local.id, true)).await,
            Err(DESKTOP_ONLY),
            "private target"
        );
        assert!(
            !mcp::get_mcp_server_inner(&db, &local.id)
                .await
                .unwrap()
                .enabled
        );
    }

    #[tokio::test]
    async fn a_test_of_a_local_server_is_desktop_only() {
        let (db, store) = (db().await, MemSecrets::default());
        let local = mcp::create_mcp_server_inner(
            &db,
            mcp::CreateMcpServerPayload {
                name: "local".into(),
                description: String::new(),
                transport: "http".into(),
                command: None,
                args: Vec::new(),
                url: Some("http://127.0.0.1:8080/mcp".into()),
                env: Vec::new(),
                headers: Vec::new(),
                enabled: true,
            },
            &store,
        )
        .await
        .unwrap();
        let c = cmd(json!({ "kind": "cmd", "action": "mcp_server_test", "item_id": local.id }));
        assert_eq!(test_payload(&db, &c).await.err(), Some(DESKTOP_ONLY));
    }

    #[tokio::test]
    async fn switches_and_delete() {
        let (db, store) = (db().await, MemSecrets::default());
        let (stdio, _) = seed(&db, &store).await;
        let off = cmd(
            json!({ "kind": "cmd", "action": "mcp_server_set_enabled", "item_id": stdio, "enabled": false }),
        );
        apply(&db, &store, &off).await.unwrap();
        assert!(
            !mcp::get_mcp_server_inner(&db, &stdio)
                .await
                .unwrap()
                .enabled
        );
        let g = cmd(
            json!({ "kind": "cmd", "action": "mcp_builtin_set_enabled", "item_id": "google", "enabled": false }),
        );
        assert_eq!(
            apply(&db, &store, &g).await.unwrap().setting.as_deref(),
            Some("mcp_builtin_google_enabled")
        );
        assert!(!mcp::builtin_mcp_globally_enabled(&db, "google").await);
        let unknown = cmd(
            json!({ "kind": "cmd", "action": "mcp_builtin_set_enabled", "item_id": "evil", "enabled": true }),
        );
        assert_eq!(apply(&db, &store, &unknown).await, Err(NOT_FOUND));
        let del = cmd(json!({ "kind": "cmd", "action": "mcp_server_delete", "item_id": stdio }));
        apply(&db, &store, &del).await.unwrap();
        assert!(store.get(&stdio).env.is_empty(), "its values go with it");
        assert_eq!(apply(&db, &store, &del).await, Err(NOT_FOUND));
    }

    #[tokio::test]
    async fn a_test_uses_the_stored_target_and_its_message_is_scrubbed() {
        let (db, store) = (db().await, MemSecrets::default());
        let (stdio, http) = seed(&db, &store).await;
        let c = cmd(
            json!({ "kind": "cmd", "action": "mcp_server_test", "item_id": stdio,
            "mcp": { "env": [{ "key": "NOTION_TOKEN", "value": NEW_SECRET }] } }),
        );
        let (server, payload, typed) = test_payload(&db, &c).await.unwrap();
        assert_eq!(payload.command.as_deref(), Some("npx"));
        assert_eq!(payload.env[0].value.as_deref(), Some(NEW_SECRET));
        assert_eq!(typed, vec![NEW_SECRET.to_string()]);
        // A test never brings in a new variable or another target.
        for bad in [
            json!({ "env": [{ "key": "NODE_OPTIONS", "value": "x" }] }),
            json!({ "command": "sh" }),
        ] {
            let c = cmd(
                json!({ "kind": "cmd", "action": "mcp_server_test", "item_id": stdio, "mcp": bad }),
            );
            assert_eq!(test_payload(&db, &c).await.err(), Some(DESKTOP_ONLY));
        }
        let raw = format!("Failed: token {ENV_SECRET} / {NEW_SECRET} / --api-key {ARG_SECRET}");
        let mut values = vec![ENV_SECRET.to_string()];
        values.extend(typed);
        assert_clean(&scrub_message(&raw, &server, &values).unwrap());
        // An http failure quoting its URL.
        let h = mcp::get_mcp_server_inner(&db, &http).await.unwrap();
        let msg = format!(
            "Request failed: error sending request for url ({})",
            h.url.clone().unwrap()
        );
        let out = scrub_message(&msg, &h, &[HEADER_SECRET.into()]).unwrap();
        assert_clean(&out);
        assert!(
            out.contains("https://mcp.example.test/mcp?key=***"),
            "{out}"
        );
        // Too short to mask inside text: the message is dropped.
        assert_eq!(scrub_message("Failed: abc", &server, &["abc".into()]), None);
        // The result frame then carries nothing secret.
        let frame = serde_json::to_string(&StreamPayload::McpTestResult {
            item_id: stdio,
            ok: false,
            message: Some(out),
        })
        .unwrap();
        assert_clean(&frame);
    }

    #[test]
    fn masking() {
        assert_eq!(
            mask_url("https://u:p@h.test/x?a=1&b=#f").as_deref(),
            Some("https://***:***@h.test/x?a=***&b=#***")
        );
        assert_eq!(mask_url("https://h.test/mcp"), None);
        let (args, masked) = mask_args(&[
            "--token=abc".into(),
            "--password".into(),
            "pw".into(),
            "API_KEY=zz".into(),
            "https://h.test/?k=v".into(),
            "-y".into(),
        ]);
        assert!(masked);
        assert_eq!(
            args,
            [
                "--token=***",
                "--password",
                "***",
                "API_KEY=***",
                "https://h.test/?k=***",
                "-y"
            ]
        );
        assert_eq!(
            mask_args(&["-y".into(), "@pkg/server".into()]),
            (vec!["-y".into(), "@pkg/server".into()], false)
        );
    }

    #[test]
    fn steering_env_keys_are_refused() {
        for k in [
            "PATH",
            "NODE_OPTIONS",
            "node_options",
            "LD_PRELOAD",
            "DYLD_INSERT_LIBRARIES",
            "PYTHONPATH",
            "NPM_CONFIG_REGISTRY",
            "GIT_SSH_COMMAND",
            "HTTPS_PROXY",
            "",
            "A-B",
            "1X",
        ] {
            assert!(env_key_refused(k), "{k}");
        }
        for k in [
            "NOTION_TOKEN",
            "SLACK_MCP_XOXP_TOKEN",
            "JIRA_URL",
            "GOOGLE_API_KEY",
            "_PRIVATE",
        ] {
            assert!(!env_key_refused(k), "{k}");
        }
    }

    #[test]
    fn mcp_actions_need_multi_run_and_data() {
        for a in ACTIONS {
            assert!(!permitted(a, true, false), "{a}");
            assert!(!permitted(a, false, true), "{a}");
            assert!(permitted(a, true, true), "{a}");
            assert!(
                crate::remote::command::ALLOW_LIST.contains(&a),
                "{a} allow-listed"
            );
        }
        assert!(crate::remote::command::is_read_only_action("mcp_list"));
        assert!(crate::remote::protocol::HOST_FEATURES
            .contains(&crate::remote::protocol::FEATURE_MCP_ADMIN));
    }
}
