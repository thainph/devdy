// AWS profile discovery from `~/.aws/config`.
//
// The account-linking UI lets the user pick an existing CLI profile: we scan the
// user's `~/.aws/config`, list the profiles found (each already encodes one SSO
// role via `sso_role_name`), and the chosen profile name is stored as-is. A small
// SSO-login helper refreshes an expired token for a profile.
//
// We intentionally read the canonical `~/.aws/config` (never an inherited
// `AWS_CONFIG_FILE`, which may point at an ephemeral per-run sandbox) so the
// picker surfaces the same profiles the user's own `aws` CLI sees.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

// SSO login opens a browser and blocks until the user finishes the flow.
const SSO_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsProfileInfo {
    pub name: String,
    pub sso_role_name: Option<String>,
    pub sso_account_id: Option<String>,
    pub sso_session: Option<String>,
    pub region: Option<String>,
    /// True when the profile is SSO-based (has a role/session/start URL).
    pub is_sso: bool,
}

// ---------------------------------------------------------------------------
// ~/.aws/config parsing (minimal INI)
// ---------------------------------------------------------------------------

struct ConfigSection {
    kind: String, // "profile" | "sso-session" | "default" | ...
    name: String,
    kv: BTreeMap<String, String>,
}

// Tests point `aws_config_path` at a temp folder for their own thread only, so the
// developer's real `~/.aws` is never read or written and parallel tests don't collide.
#[cfg(test)]
thread_local! {
    static TEST_AWS_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Test only: use `dir` (or the real `~/.aws` again with `None`) on this thread.
#[cfg(test)]
pub(crate) fn set_test_aws_dir(dir: Option<PathBuf>) {
    TEST_AWS_DIR.with(|d| *d.borrow_mut() = dir);
}

#[cfg(test)]
pub(crate) fn test_aws_dir() -> Option<PathBuf> {
    TEST_AWS_DIR.with(|d| d.borrow().clone())
}

pub(crate) fn aws_config_path() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = test_aws_dir() {
        return Some(dir.join("config"));
    }
    // Always target the canonical `~/.aws/config`; ignore any AWS_CONFIG_FILE
    // override (it may be an ephemeral per-run sandbox config).
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".aws").join("config"))
}

fn read_config_text() -> String {
    aws_config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

/// Parse section headers and their `key = value` pairs, following the
/// `configparser` rules the AWS CLI (botocore) uses: a header is `[...]` at the
/// start of a line (anything after the closing `]` is ignored), keys are split
/// on the first `=` or `:` and lowercased, a line indented deeper than the key
/// line continues that key's value (nested sub-settings), and `#` / `;` lines
/// are comments. A quoted
/// section name (`[profile "x"]`) resolves to the same profile as `x`.
fn parse_config(text: &str) -> Vec<ConfigSection> {
    let mut out: Vec<ConfigSection> = Vec::new();
    for (_, line) in classify(text) {
        match line {
            Line::Header(kind, name) => out.push(ConfigSection {
                kind,
                name,
                kv: BTreeMap::new(),
            }),
            Line::Key(k, v) => {
                if let Some(sec) = out.last_mut() {
                    sec.kv.insert(k, v);
                }
            }
            Line::Other | Line::Continuation => {}
        }
    }
    out
}

/// What one line of a config / credentials file is to `configparser`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Line {
    /// Blank, comment, or nothing the parser keeps.
    Other,
    /// Deeper-indented continuation of the previous key's value.
    Continuation,
    /// `[kind name]` (kind == name for `[default]` / a credentials section).
    Header(String, String),
    /// `key = value` inside a section (key lowercased).
    Key(String, String),
}

/// Each line of `text` (with its line ending) and what it is. [`parse_config`] and the
/// section rewriter both read the file through this, so they always agree.
fn classify(text: &str) -> Vec<(&str, Line)> {
    let mut out = Vec::new();
    // Indent of the current key line, while a value may still continue.
    let mut key_indent: Option<usize> = None;
    let mut in_section = false;
    for raw_nl in text.split_inclusive('\n') {
        let raw = raw_nl.strip_suffix('\n').unwrap_or(raw_nl);
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            out.push((raw_nl, Line::Other));
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        if key_indent.is_some_and(|k| indent > k) {
            out.push((raw_nl, Line::Continuation));
            continue;
        }
        key_indent = None;
        if line.starts_with('[') {
            let kind = match line.rfind(']').filter(|&end| end > 1) {
                Some(end) => {
                    let inner = line[1..end].trim();
                    in_section = true;
                    let (kind, name) = match inner.split_once(char::is_whitespace) {
                        Some((k, n)) => (k.trim().to_string(), unquote(n.trim()).to_string()),
                        None => (inner.to_string(), inner.to_string()), // e.g. [default]
                    };
                    Line::Header(kind, name)
                }
                None => Line::Other,
            };
            out.push((raw_nl, kind));
            continue;
        }
        match line.find(['=', ':']) {
            Some(i) if in_section => {
                key_indent = Some(indent);
                out.push((
                    raw_nl,
                    Line::Key(
                        line[..i].trim().to_lowercase(),
                        line[i + 1..].trim().to_string(),
                    ),
                ));
            }
            _ => out.push((raw_nl, Line::Other)),
        }
    }
    out
}

/// Strip one pair of matching surrounding quotes, as botocore's `shlex` split does.
fn unquote(name: &str) -> &str {
    for q in ['"', '\''] {
        if name.len() >= 2 && name.starts_with(q) && name.ends_with(q) {
            return &name[1..name.len() - 1];
        }
    }
    name
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// List the profiles defined in `~/.aws/config`, each with its SSO role/account
/// (when present) so the UI can show what a profile grants.
#[tauri::command]
pub async fn list_aws_profiles() -> Result<Vec<AwsProfileInfo>, String> {
    let sections = parse_config(&read_config_text());
    let mut out: Vec<AwsProfileInfo> = sections
        .iter()
        .filter(|s| s.kind == "profile" || s.kind == "default")
        .map(|s| {
            let sso_role_name = s.kv.get("sso_role_name").cloned();
            let sso_session = s.kv.get("sso_session").cloned();
            let has_start_url = s.kv.contains_key("sso_start_url");
            AwsProfileInfo {
                name: s.name.clone(),
                sso_account_id: s.kv.get("sso_account_id").cloned(),
                region: s.kv.get("region").cloned(),
                is_sso: sso_role_name.is_some() || sso_session.is_some() || has_start_url,
                sso_role_name,
                sso_session,
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(out)
}

/// Run `aws sso login --profile <name>` (browser flow) against the user's real
/// `~/.aws` config and block until it finishes. Shared by the profile picker and
/// profile-based AWS accounts. `kill_on_drop` so a timed-out login doesn't keep
/// an `aws` process waiting on the browser forever.
pub async fn run_sso_login(profile_name: &str) -> Result<(), String> {
    let profile_name = profile_name.trim();
    if profile_name.is_empty() {
        return Err("profile_name is required".to_string());
    }
    let mut cmd = Command::new("aws");
    cmd.arg("sso")
        .arg("login")
        .arg("--profile")
        .arg(profile_name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // GUI launches don't inherit the login-shell PATH; recover it so `aws` resolves.
    crate::runs::sidecar::augment_command_path(&mut cmd);
    cmd.env_remove("AWS_PROFILE");
    cmd.env_remove("AWS_DEFAULT_PROFILE");
    cmd.env_remove("AWS_ACCESS_KEY_ID");
    cmd.env_remove("AWS_SECRET_ACCESS_KEY");
    cmd.env_remove("AWS_SESSION_TOKEN");
    // Use the user's real ~/.aws config, not any inherited per-run override.
    cmd.env_remove("AWS_CONFIG_FILE");
    cmd.env_remove("AWS_SHARED_CREDENTIALS_FILE");

    let output = match tokio::time::timeout(SSO_LOGIN_TIMEOUT, cmd.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => return Err(format!("Failed to run aws CLI: {e}")),
        Err(_) => {
            return Err(format!(
                "AWS SSO login timed out after {}s",
                SSO_LOGIN_TIMEOUT.as_secs()
            ))
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            return Err("AWS SSO login failed.".to_string());
        }
        return Err(format!("AWS SSO login failed: {detail}"));
    }
    Ok(())
}

/// Refresh an SSO token for a `~/.aws/config` profile so a profile whose token
/// expired can be re-validated from the UI.
#[tauri::command]
pub async fn aws_sso_login_profile(profile_name: String) -> Result<(), String> {
    run_sso_login(&profile_name).await
}

// ---------------------------------------------------------------------------
// Profile definitions carried by sync
// ---------------------------------------------------------------------------
//
// Settings backup / device sync carry a profile's definition so a new machine
// gets the same `~/.aws/config` entries: an SSO profile (+ its sso-session, only
// needs `aws sso login`), an access-key profile (keys travel in the sealed
// payload), or a role / credential_process / web-identity profile together with
// the profiles it sources from (`source_profile`, transitively).
//
// Writing appends what is missing. An existing section with other values is a
// conflict and left alone, unless the caller says this machine's Devdy manages
// that profile (`ProfileJob::replace`, a device sync taking the other machine's
// copy of an account): then only the managed keys of the sections that profile
// (and its chain) owns are rewritten in place, after a backup of the file.

/// Region / output: carried for every kind of profile.
const COMMON_KEYS: &[&str] = &["region", "output"];

/// Keys of an SSO profile.
const SSO_PROFILE_KEYS: &[&str] = &[
    "region",
    "output",
    "sso_session",
    "sso_account_id",
    "sso_role_name",
    "sso_start_url",
    "sso_region",
    "sso_registration_scopes",
];

/// Keys of a profile that gets credentials through a role, an external process or
/// a web identity token (never secret: a command line / an ARN / a file path).
const ROLE_PROFILE_KEYS: &[&str] = &[
    "region",
    "output",
    "role_arn",
    "source_profile",
    "credential_source",
    "credential_process",
    "web_identity_token_file",
    "role_session_name",
    "external_id",
    "mfa_serial",
    "duration_seconds",
];

/// Every key a carried profile may hold: what a rewrite of a managed section
/// replaces (any other key in that section is kept).
const MANAGED_PROFILE_KEYS: &[&str] = &[
    "region",
    "output",
    "sso_session",
    "sso_account_id",
    "sso_role_name",
    "sso_start_url",
    "sso_region",
    "sso_registration_scopes",
    "role_arn",
    "source_profile",
    "credential_source",
    "credential_process",
    "web_identity_token_file",
    "role_session_name",
    "external_id",
    "mfa_serial",
    "duration_seconds",
];

/// Keys copied from the `[sso-session Y]` section a profile references.
const SSO_SESSION_KEYS: &[&str] = &["sso_start_url", "sso_region", "sso_registration_scopes"];

/// Comment written above sections appended by sync.
const SYNC_MARKER: &str = "# Added by Devdy sync";

/// Longest `source_profile` chain carried (the CLI itself has no such limit, but a
/// longer one is far more likely a loop or a mistake).
const MAX_CHAIN: usize = 5;

/// A profile's `~/.aws/config` definition: its own keys, the `sso-session`
/// section it points at (named by `profile["sso_session"]`), and for a role
/// profile the profiles of its `source_profile` chain (each without `sources`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsProfileDef {
    pub profile: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sso_session: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, AwsProfileDef>,
}

/// What [`merge_profile_def`] / [`ensure_profiles_at`] did to the config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileMerge {
    /// The profile and/or its sso-session were appended.
    Added,
    /// Sections of a profile this machine's Devdy manages were rewritten with
    /// the carried values (a backup of the previous file is kept).
    Replaced,
    /// Both were already present with the same values.
    Unchanged,
    /// A section with this name exists with different values; nothing written.
    /// Carries the section header, e.g. `sso-session yahagi-admin`.
    Conflict(String),
}

fn pick(kv: &BTreeMap<String, String>, keys: &[&str]) -> BTreeMap<String, String> {
    keys.iter()
        .filter_map(|k| kv.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect()
}

/// Same values, ignoring a trailing `/` on the start URL (the console hands out
/// both spellings).
fn same_values(a: &BTreeMap<String, String>, b: &BTreeMap<String, String>) -> bool {
    let norm = |m: &BTreeMap<String, String>| -> BTreeMap<String, String> {
        m.iter()
            .map(|(k, v)| {
                let v = if k == "sso_start_url" {
                    v.trim_end_matches('/')
                } else {
                    v.as_str()
                };
                (k.clone(), v.to_string())
            })
            .collect()
    };
    norm(a) == norm(b)
}

fn find<'a>(sections: &'a [ConfigSection], kind: &str, name: &str) -> Option<&'a ConfigSection> {
    sections.iter().find(|s| s.kind == kind && s.name == name)
}

/// The config section of profile `name`: `[profile name]`, or for `default` also
/// the bare `[default]` the CLI reads as the same profile.
fn find_profile<'a>(sections: &'a [ConfigSection], name: &str) -> Option<&'a ConfigSection> {
    if name == "default" {
        if let Some(s) = sections
            .iter()
            .find(|s| s.kind == "default" && s.name == "default")
        {
            return Some(s);
        }
    }
    find(sections, "profile", name)
}

/// Whether `kv` gets credentials through a role / process / web identity.
fn has_role_keys(kv: &BTreeMap<String, String>) -> bool {
    kv.keys().any(|k| OTHER_AUTH_KEYS.contains(&k.as_str()))
}

/// The keys a profile of `def`'s kind carries.
fn kind_keys(def: &AwsProfileDef) -> &'static [&'static str] {
    if is_sso(def) {
        SSO_PROFILE_KEYS
    } else if has_role_keys(&def.profile) {
        ROLE_PROFILE_KEYS
    } else {
        STATIC_PROFILE_KEYS
    }
}

/// SSO profile `name` (+ its session) from parsed sections.
fn sso_def(sections: &[ConfigSection], name: &str) -> Option<AwsProfileDef> {
    let profile = pick(&find_profile(sections, name)?.kv, SSO_PROFILE_KEYS);
    if !profile.contains_key("sso_account_id") || !profile.contains_key("sso_role_name") {
        return None;
    }
    let sso_session = match profile.get("sso_session") {
        Some(session) => Some(pick(
            &find(sections, "sso-session", session)?.kv,
            SSO_SESSION_KEYS,
        )),
        // Legacy profile: start URL / region sit on the profile itself.
        None if profile.contains_key("sso_start_url") => None,
        None => return None,
    };
    Some(AwsProfileDef {
        profile,
        sso_session,
        sources: BTreeMap::new(),
    })
}

/// Role / process / web-identity profile `name` (its own keys only).
fn role_def(sections: &[ConfigSection], name: &str) -> Option<AwsProfileDef> {
    let kv = &find_profile(sections, name)?.kv;
    if kv.keys().any(|k| k.starts_with("sso_")) || !has_role_keys(kv) {
        return None;
    }
    Some(AwsProfileDef {
        profile: pick(kv, ROLE_PROFILE_KEYS),
        sso_session: None,
        sources: BTreeMap::new(),
    })
}

/// Extract the definition of profile `name` from config text: an SSO profile, or
/// a role / process / web-identity profile with its whole `source_profile` chain.
/// `None` when missing, incomplete (a source not found, a loop, too long), or an
/// access-key profile (see [`static_def_from_text`]).
pub fn profile_def_from_text(text: &str, name: &str) -> Option<AwsProfileDef> {
    let sections = parse_config(text);
    if let Some(def) = sso_def(&sections, name) {
        return Some(def);
    }
    let mut def = role_def(&sections, name)?;
    let mut next = def.profile.get("source_profile").cloned();
    while let Some(source) = next {
        if source == name || def.sources.contains_key(&source) || def.sources.len() >= MAX_CHAIN {
            return None;
        }
        let source_def = sso_def(&sections, &source)
            .or_else(|| role_def(&sections, &source))
            .or_else(|| static_def_in(&sections, &source))?;
        next = source_def.profile.get("source_profile").cloned();
        def.sources.insert(source, source_def);
    }
    Some(def)
}

/// Read profile `name` from the canonical `~/.aws/config` for export.
pub fn read_profile_def(name: &str) -> Option<AwsProfileDef> {
    profile_def_from_text(&read_config_text(), name)
}

/// Profile / sso-session names Devdy writes: plain tokens only, so botocore's
/// `shlex` split reads them back unchanged and nothing can break out of a header.
fn valid_name(s: &str) -> bool {
    // First char alphanumeric so `--profile <name>` is never read as an option.
    s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '@'))
}

/// Whether `def` is an SSO profile (else an access-key or role one).
pub fn is_sso(def: &AwsProfileDef) -> bool {
    def.profile.keys().any(|k| k.starts_with("sso_")) || def.sso_session.is_some()
}

/// Whether `def` is a plain access-key profile (its keys live in `credentials`).
pub fn is_static(def: &AwsProfileDef) -> bool {
    !is_sso(def) && !has_role_keys(&def.profile)
}

/// The SSO profile to log in to for `name` / `def`: itself, or the first SSO
/// profile of its `source_profile` chain. `None` when nothing in it is SSO.
pub fn sso_login_profile<'a>(
    name: &'a str,
    def: &'a AwsProfileDef,
) -> Option<(&'a str, &'a AwsProfileDef)> {
    if is_sso(def) {
        return Some((name, def));
    }
    let mut next = def.profile.get("source_profile");
    for _ in 0..=MAX_CHAIN {
        let source = next?;
        let source_def = def.sources.get(source)?;
        if is_sso(source_def) {
            return Some((source.as_str(), source_def));
        }
        next = source_def.profile.get("source_profile");
    }
    None
}

/// The SSO portal of an SSO `def`.
pub fn start_url(def: &AwsProfileDef) -> Option<&String> {
    def.sso_session
        .as_ref()
        .and_then(|s| s.get("sso_start_url"))
        .or_else(|| def.profile.get("sso_start_url"))
}

/// Reject anything that could break out of a section or line when written, or
/// that would not give a usable profile: `def` and every profile of its chain.
#[cfg(test)]
fn validate_def(name: &str, def: &AwsProfileDef) -> Result<(), String> {
    if def.sources.values().any(|d| !d.sources.is_empty()) {
        return Err("invalid source profile".to_string());
    }
    let root = AwsProfileDef {
        sources: BTreeMap::new(),
        ..def.clone()
    };
    let mut entries: Vec<(String, AwsProfileDef)> = def
        .sources
        .iter()
        .map(|(n, d)| (n.clone(), d.clone()))
        .collect();
    entries.push((name.to_string(), root));
    validate_entries(&entries, &BTreeSet::new())
}

/// [`validate_one`] each profile, and every `source_profile` names one of them
/// (or one of `present`, already on this machine).
fn validate_entries(
    entries: &[(String, AwsProfileDef)],
    present: &BTreeSet<String>,
) -> Result<(), String> {
    for (name, def) in entries {
        validate_one(name, def)?;
    }
    for (name, def) in entries {
        if let Some(source) = def.profile.get("source_profile") {
            let known = entries.iter().any(|(n, _)| n == source) || present.contains(source);
            if source == name || !known {
                return Err(format!("source profile '{source}' was not included"));
            }
        }
    }
    Ok(())
}

fn validate_one(name: &str, def: &AwsProfileDef) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!("unsupported profile name '{name}'"));
    }
    // `[profile default]` and `[default]` are the same profile to the CLI.
    if name == "default" {
        return Err("the default profile is never written".to_string());
    }
    let maps = std::iter::once(&def.profile).chain(def.sso_session.iter());
    for map in maps {
        if map.values().any(|v| v.contains(['\n', '\r'])) {
            return Err("invalid profile value".to_string());
        }
    }
    let p = &def.profile;
    if !is_sso(def) {
        if def.sso_session.is_some() {
            return Err("incomplete SSO profile".to_string());
        }
        if has_role_keys(p) {
            // Role / process / web identity: only the keys such a profile carries.
            return match p.keys().all(|k| ROLE_PROFILE_KEYS.contains(&k.as_str())) {
                true => match p.get("source_profile") {
                    Some(s) if !valid_name(s) => Err(format!("unsupported source profile '{s}'")),
                    _ => Ok(()),
                },
                false => Err("unsupported profile keys".to_string()),
            };
        }
        // Access-key profile: the config side only carries region / output.
        return match p.keys().all(|k| STATIC_PROFILE_KEYS.contains(&k.as_str())) {
            true => Ok(()),
            false => Err("incomplete SSO profile".to_string()),
        };
    }
    if !p.contains_key("sso_account_id") || !p.contains_key("sso_role_name") {
        return Err("incomplete SSO profile".to_string());
    }
    match p.get("sso_session") {
        Some(session) if !valid_name(session) => {
            Err(format!("unsupported sso-session name '{session}'"))
        }
        Some(_) => match &def.sso_session {
            Some(kv) if kv.contains_key("sso_start_url") && kv.contains_key("sso_region") => Ok(()),
            _ => Err("sso-session is incomplete".to_string()),
        },
        None if p.contains_key("sso_start_url") && p.contains_key("sso_region") => Ok(()),
        None => Err("SSO start URL / region missing".to_string()),
    }
}

fn render_section(out: &mut String, header: &str, kv: &BTreeMap<String, String>) {
    out.push_str(&format!("[{header}]\n"));
    render_keys(out, kv);
}

fn render_keys(out: &mut String, kv: &BTreeMap<String, String>) {
    for (k, v) in kv {
        out.push_str(&format!("{k} = {v}\n"));
    }
}

/// Rewrite section `[kind name]` of `text` in place: its `managed` keys (and their
/// continuation lines) are replaced by `kv`, written right under the header; any
/// other key, comment and every other section stays byte for byte. `kv: None`
/// removes the section's header and keys (comments stay). Fails when the header
/// is not there exactly once, or the result would not read back as `kv`.
fn rewrite_section(
    text: &str,
    kind: &str,
    name: &str,
    managed: &[&str],
    kv: Option<&BTreeMap<String, String>>,
) -> Result<String, String> {
    let lines = classify(text);
    let is_target = |l: &Line| matches!(l, Line::Header(k, n) if k == kind && n == name);
    if lines.iter().filter(|(_, l)| is_target(l)).count() != 1 {
        return Err(format!(
            "[{kind} {name}] is not there exactly once, left unchanged"
        ));
    }
    let mut out = String::with_capacity(text.len() + 256);
    let mut inside = false;
    let mut dropping = false;
    for (raw, line) in &lines {
        match line {
            Line::Header(..) if is_target(line) => {
                inside = true;
                dropping = false;
                if let Some(kv) = kv {
                    out.push_str(raw);
                    if !raw.ends_with('\n') {
                        out.push('\n');
                    }
                    render_keys(&mut out, kv);
                }
                continue;
            }
            Line::Header(..) => inside = false,
            Line::Key(k, _) if inside => {
                dropping = kv.is_none() || managed.contains(&k.as_str());
                if dropping {
                    continue;
                }
            }
            Line::Continuation if inside && dropping => continue,
            _ => {}
        }
        out.push_str(raw);
    }
    let sections = parse_config(&out);
    let found: Vec<&ConfigSection> = sections
        .iter()
        .filter(|s| s.kind == kind && s.name == name)
        .collect();
    let ok = match kv {
        Some(kv) => found.len() == 1 && same_values(&pick(&found[0].kv, managed), kv),
        None => found.is_empty(),
    };
    if !ok {
        return Err(format!(
            "[{kind} {name}] could not be rewritten, left unchanged"
        ));
    }
    Ok(out)
}

/// Merge profile `name` into config `text`, append-only. Returns the new text
/// when something was appended. Existing sections are never changed: a
/// same-named section with different values is a conflict and nothing is written.
#[cfg(test)]
pub fn merge_profile_def(
    text: &str,
    name: &str,
    def: &AwsProfileDef,
) -> Result<(ProfileMerge, Option<String>), String> {
    validate_def(name, def)?;
    let names = BTreeSet::from([name.to_string()]);
    merge_one(text, name, def, false, &names, &BTreeSet::new())
}

/// [`merge_profile_def`] for one profile of a job (no chain). `replace`: rewrite
/// this profile's differing sections instead of reporting a conflict — its sso-session only when
/// no profile outside `job` uses it, the profile itself only when no profile outside `job` sources
/// it (`source_profile`) and no other account here uses it (`protected`).
fn merge_one(
    text: &str,
    name: &str,
    def: &AwsProfileDef,
    replace: bool,
    job: &BTreeSet<String>,
    protected: &BTreeSet<String>,
) -> Result<(ProfileMerge, Option<String>), String> {
    let profile = pick(&def.profile, kind_keys(def));
    let sections = parse_config(text);
    let mut out = text.to_string();
    let mut replaced = false;
    let mut append: Vec<(String, BTreeMap<String, String>)> = Vec::new();

    let profile_header = format!("profile {name}");
    match find(&sections, "profile", name) {
        // An access-key profile with no region/output has nothing to add.
        None if profile.is_empty() && is_static(def) => {}
        None => append.push((profile_header, profile.clone())),
        Some(existing) => {
            let current = pick(&existing.kv, MANAGED_PROFILE_KEYS);
            // Append-only: an access-key profile without region/output compares nothing.
            let nothing_to_compare = !replace && profile.is_empty() && is_static(def);
            let inline_keys = existing
                .kv
                .keys()
                .any(|k| INLINE_KEY_KEYS.contains(&k.as_str()));
            // Another profile (outside this chain) or another account here relies on it:
            // rewriting it would silently change those too.
            let used_elsewhere = protected.contains(name)
                || sections.iter().any(|s| {
                    s.kind == "profile"
                        && !job.contains(&s.name)
                        && s.kv.get("source_profile").map(String::as_str) == Some(name)
                });
            if same_values(&current, &profile) || nothing_to_compare {
            } else if replace && !inline_keys && !used_elsewhere {
                out = rewrite_section(&out, "profile", name, MANAGED_PROFILE_KEYS, Some(&profile))?;
                replaced = true;
            } else {
                return Ok((ProfileMerge::Conflict(profile_header), None));
            }
        }
    }
    if let (Some(session), Some(kv)) = (profile.get("sso_session"), &def.sso_session) {
        let kv = pick(kv, SSO_SESSION_KEYS);
        let header = format!("sso-session {session}");
        // A missing session that another existing profile already points at would
        // silently make that (broken) profile log in through the bundle's portal;
        // rewriting one another profile uses would change that profile too.
        let used_elsewhere = sections.iter().any(|s| {
            s.kind == "profile"
                && !job.contains(&s.name)
                && s.kv.get("sso_session").map(String::as_str) == Some(session.as_str())
        });
        match find(&sections, "sso-session", session) {
            Some(existing) if same_values(&pick(&existing.kv, SSO_SESSION_KEYS), &kv) => {}
            Some(_) if replace && !used_elsewhere => {
                out = rewrite_section(&out, "sso-session", session, SSO_SESSION_KEYS, Some(&kv))?;
                replaced = true;
            }
            Some(_) => return Ok((ProfileMerge::Conflict(header), None)),
            None if used_elsewhere => return Ok((ProfileMerge::Conflict(header), None)),
            None => append.push((header, kv)),
        }
    }
    if !append.is_empty() {
        out = append_sections(&out, &append)?;
    }
    Ok(match (replaced, append.is_empty()) {
        (true, _) => (ProfileMerge::Replaced, Some(out)),
        (false, false) => (ProfileMerge::Added, Some(out)),
        (false, true) => (ProfileMerge::Unchanged, None),
    })
}

/// Append `sections` (header, keys) under the sync marker. Fails if any of them
/// would end up twice in the file, which makes it unreadable to the CLI: raw
/// header lines are counted too (any indentation), so a parser mistake fails
/// closed rather than writing that.
fn append_sections(
    text: &str,
    sections: &[(String, BTreeMap<String, String>)],
) -> Result<String, String> {
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(SYNC_MARKER);
    out.push('\n');
    for (header, kv) in sections {
        render_section(&mut out, header, kv);
    }
    let split = |inner: &str| -> (String, String) {
        match inner.split_once(char::is_whitespace) {
            Some((k, n)) => (k.to_string(), unquote(n.trim()).to_string()),
            None => (inner.to_string(), inner.to_string()),
        }
    };
    let merged = parse_config(&out);
    let raw_headers: Vec<(String, String)> = out
        .lines()
        .filter_map(|l| {
            let inner = l.trim().strip_prefix('[')?;
            Some(split(inner[..inner.rfind(']')?].trim()))
        })
        .collect();
    for (header, _) in sections {
        let (kind, name) = split(header);
        let parsed = merged
            .iter()
            .filter(|s| s.kind == kind && s.name == name)
            .count();
        let raw = raw_headers
            .iter()
            .filter(|(k, n)| *k == kind && *n == name)
            .count();
        if parsed != 1 || raw != 1 {
            return Err(format!("[{header}] would be duplicated, left unchanged"));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Access-key profiles (~/.aws/credentials)
// ---------------------------------------------------------------------------

/// Config keys an access-key profile carries (its keys live in `credentials`).
const STATIC_PROFILE_KEYS: &[&str] = COMMON_KEYS;

/// Config keys meaning the profile gets credentials some other way (role chain,
/// external process, web identity): carried as such, never as an access-key profile.
const OTHER_AUTH_KEYS: &[&str] = &[
    "role_arn",
    "source_profile",
    "credential_source",
    "credential_process",
    "web_identity_token_file",
];

/// Keys that put credentials straight into a config / credentials section.
const INLINE_KEY_KEYS: &[&str] = &[
    "aws_access_key_id",
    "aws_secret_access_key",
    "aws_session_token",
    "aws_security_token",
];

/// Long-lived access keys of a profile, from `~/.aws/credentials`. Secret:
/// carried only inside the sealed sync payload, never logged (no `Debug`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsStaticKeys {
    pub access_key_id: String,
    pub secret_access_key: String,
}

/// The `[name]` section of a credentials file (no `profile ` prefix there).
fn credentials_section<'a>(sections: &'a [ConfigSection], name: &str) -> Option<&'a ConfigSection> {
    sections.iter().find(|s| s.kind == name && s.name == name)
}

/// Access keys of profile `name` in credentials `text`. `None` when missing,
/// incomplete, or temporary (a session token expires, so it is not worth syncing).
pub fn static_keys_from_text(text: &str, name: &str) -> Option<AwsStaticKeys> {
    let sections = parse_config(text);
    let kv = &credentials_section(&sections, name)?.kv;
    if kv.contains_key("aws_session_token") || kv.contains_key("aws_security_token") {
        return None;
    }
    let access_key_id = kv.get("aws_access_key_id")?;
    // `ASIA…` ids are temporary STS keys: useless without their token.
    if access_key_id.starts_with("ASIA") {
        return None;
    }
    Some(AwsStaticKeys {
        access_key_id: access_key_id.clone(),
        secret_access_key: kv.get("aws_secret_access_key")?.clone(),
    })
}

/// Config side of access-key profile `name` from parsed sections.
fn static_def_in(sections: &[ConfigSection], name: &str) -> Option<AwsProfileDef> {
    let kv = find_profile(sections, name)
        .map(|s| s.kv.clone())
        .unwrap_or_default();
    let other_auth = kv
        .keys()
        .any(|k| k.starts_with("sso_") || OTHER_AUTH_KEYS.contains(&k.as_str()));
    (!other_auth).then(|| AwsProfileDef {
        profile: pick(&kv, STATIC_PROFILE_KEYS),
        sso_session: None,
        sources: BTreeMap::new(),
    })
}

/// Config side of access-key profile `name`: its region / output (possibly
/// none). `None` when the profile is SSO or gets credentials another way.
/// `default` is read too: the importing machine writes it under another name.
pub fn static_def_from_text(config: &str, name: &str) -> Option<AwsProfileDef> {
    static_def_in(&parse_config(config), name)
}

fn aws_credentials_path() -> Option<PathBuf> {
    // Canonical `~/.aws/credentials`, like `aws_config_path`.
    aws_config_path().map(|p| p.with_file_name("credentials"))
}

fn read_credentials_text() -> Option<String> {
    std::fs::read_to_string(aws_credentials_path()?).ok()
}

/// Read access-key profile `name` from the canonical `~/.aws` files for export.
pub fn read_static_profile(name: &str) -> Option<(AwsProfileDef, AwsStaticKeys)> {
    let creds = read_credentials_text()?;
    let keys = static_keys_from_text(&creds, name)?;
    let def = static_def_from_text(&read_config_text(), name)?;
    Some((def, keys))
}

/// Access keys of the access-key profiles in `def`'s `source_profile` chain, from
/// credentials `text`. `None` when one of them has no usable keys there.
pub fn source_keys_from_text(
    text: &str,
    def: &AwsProfileDef,
) -> Option<BTreeMap<String, AwsStaticKeys>> {
    def.sources
        .iter()
        .filter(|(_, d)| is_static(d))
        .map(|(name, _)| Some((name.clone(), static_keys_from_text(text, name)?)))
        .collect()
}

/// Whether profile `name` is defined in the config at `path` or in the
/// `credentials` file beside it (an access-key profile may be only there).
pub fn profile_present_at(path: &Path, name: &str) -> bool {
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    find_profile(&parse_config(&read(path)), name).is_some()
        || credentials_section(
            &parse_config(&read(&path.with_file_name("credentials"))),
            name,
        )
        .is_some()
}

/// [`source_keys_from_text`] on the canonical `~/.aws/credentials`.
pub fn read_source_keys(def: &AwsProfileDef) -> Option<BTreeMap<String, AwsStaticKeys>> {
    if !def.sources.values().any(is_static) {
        return Some(BTreeMap::new());
    }
    source_keys_from_text(&read_credentials_text()?, def)
}

fn validate_keys(keys: &AwsStaticKeys) -> Result<(), String> {
    // Never echo the values: they are secrets.
    let id_ok = (16..=128).contains(&keys.access_key_id.len())
        && keys
            .access_key_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric());
    let secret_ok = (1..=256).contains(&keys.secret_access_key.len())
        && keys.secret_access_key.chars().all(|c| c.is_ascii_graphic());
    if id_ok && secret_ok {
        Ok(())
    } else {
        Err("invalid access keys".to_string())
    }
}

/// Merge the access keys of profile `name` into credentials `text`, like
/// [`merge_profile_def`]: append when missing, never change an existing section.
#[cfg(test)]
pub fn merge_credentials(
    text: &str,
    name: &str,
    keys: &AwsStaticKeys,
) -> Result<(ProfileMerge, Option<String>), String> {
    merge_credentials_in(text, name, keys, false)
}

/// [`merge_credentials`]; `replace` rewrites a differing `[name]` section's keys
/// (a session token in it goes too: it belonged to the old keys).
fn merge_credentials_in(
    text: &str,
    name: &str,
    keys: &AwsStaticKeys,
    replace: bool,
) -> Result<(ProfileMerge, Option<String>), String> {
    if !valid_name(name) || name == "default" {
        return Err(format!("unsupported profile name '{name}'"));
    }
    validate_keys(keys)?;
    let sections = parse_config(text);
    let kv = BTreeMap::from([
        ("aws_access_key_id".to_string(), keys.access_key_id.clone()),
        (
            "aws_secret_access_key".to_string(),
            keys.secret_access_key.clone(),
        ),
    ]);
    if let Some(existing) = credentials_section(&sections, name) {
        let same = existing.kv.get("aws_access_key_id") == Some(&keys.access_key_id)
            && existing.kv.get("aws_secret_access_key") == Some(&keys.secret_access_key);
        if same {
            return Ok((ProfileMerge::Unchanged, None));
        }
        if !replace {
            return Ok((ProfileMerge::Conflict(format!("credentials {name}")), None));
        }
        let out = rewrite_section(text, name, name, INLINE_KEY_KEYS, Some(&kv))?;
        return Ok((ProfileMerge::Replaced, Some(out)));
    }
    let out = append_sections(text, &[(name.to_string(), kv)])?;
    Ok((ProfileMerge::Added, Some(out)))
}

/// `~/.aws/<file>` for messages (never the content).
fn shown(path: &Path) -> String {
    let file = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    format!("~/.aws/{file}")
}

/// Create a new file that is owner-only from the start (no window where a
/// permissive umask exposes the credentials it is about to hold).
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let f = options.open(path)?;
    #[cfg(unix)]
    {
        // `mode` is masked by the umask, which can only remove bits; pin it anyway.
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(f)
}

fn read_existing(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("read {}: {e}", shown(path))),
    }
}

/// Write `text` atomically (temp file + fsync + rename) with owner-only
/// permissions. `target` is the real file (symlinks already resolved).
/// `expected` is the content the merge was based on: if the file changed since,
/// nothing is written and `Ok(false)` asks the caller to merge again.
fn write_config(target: &Path, expected: &str, text: &str) -> Result<bool, String> {
    let dir = target.parent().ok_or("invalid ~/.aws path")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("create ~/.aws: {e}"))?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".config.devdy.{}.{nanos}.tmp", std::process::id()));
    let write_tmp = || -> std::io::Result<()> {
        use std::io::Write;
        let mut f = create_private(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()
    };
    let result = write_tmp()
        .map_err(|e| format!("write {}: {e}", shown(target)))
        .and_then(|()| read_existing(target))
        .and_then(|current| {
            if current != expected {
                return Ok(false);
            }
            std::fs::rename(&tmp, target)
                .map(|()| true)
                .map_err(|e| format!("write {}: {e}", shown(target)))
        });
    if result != Ok(true) {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// One profile to recreate: its name, config definition and, for an
/// access-key profile, the keys for `~/.aws/credentials`.
pub type ProfileItem = (String, AwsProfileDef, Option<AwsStaticKeys>);

/// One account's profile to recreate (see [`ensure_profiles_at`]). No `Debug`:
/// it holds access keys.
#[derive(Clone)]
pub struct ProfileJob {
    pub name: String,
    pub def: AwsProfileDef,
    /// Keys of an access-key profile.
    pub keys: Option<AwsStaticKeys>,
    /// Keys of the access-key profiles in its `source_profile` chain, by name.
    pub source_keys: BTreeMap<String, AwsStaticKeys>,
    /// This machine's Devdy manages this profile (the account already points at it
    /// here) and the other machine's copy is taken: differing sections of it and
    /// its chain are rewritten instead of reported as a conflict.
    pub replace: bool,
    /// Name to write a `default` profile (root or source) under when this
    /// machine's own default is something else: the default is never written.
    pub default_alias: Option<String>,
    /// Profiles other accounts here use: never rewritten by `replace` (a conflict instead).
    pub protected: BTreeSet<String>,
}

impl From<&ProfileItem> for ProfileJob {
    fn from((name, def, keys): &ProfileItem) -> Self {
        Self {
            name: name.clone(),
            def: def.clone(),
            keys: keys.clone(),
            source_keys: BTreeMap::new(),
            replace: false,
            default_alias: None,
            protected: BTreeSet::new(),
        }
    }
}

/// What [`ensure_profiles_at`] did for one job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobOutcome {
    /// The profile name used here (the alias when a `default` profile was renamed).
    pub profile: String,
    pub result: Result<ProfileMerge, String>,
}

/// A Devdy-owned profile name for `label`'s copy of another machine's `default`
/// profile (`devdy-<label>`, reduced to the characters a profile name may hold).
pub fn default_alias_for(label: &str) -> String {
    let mut slug = String::new();
    for c in label.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "devdy-default".to_string()
    } else {
        format!("devdy-{slug}")
    }
}

/// Undo [`ProfileJob::default_alias`] for export: the profile this machine keeps
/// as `alias` is the other machine's `default`, so it travels as `default` again
/// (as the root name the caller sets, a source of `def`'s chain, and references to it).
pub fn unalias_def(def: &mut AwsProfileDef, alias: &str) {
    if let Some(source) = def.sources.remove(alias) {
        def.sources.insert("default".to_string(), source);
    }
    let rename = |d: &mut AwsProfileDef| {
        if let Some(s) = d.profile.get_mut("source_profile") {
            if s == alias {
                *s = "default".to_string();
            }
        }
    };
    rename(def);
    def.sources.values_mut().for_each(rename);
}

/// Whether this machine's own `default` profile already is exactly `def` (+ `keys`).
fn default_matches(
    config: &str,
    credentials: &str,
    def: &AwsProfileDef,
    keys: Option<&AwsStaticKeys>,
) -> bool {
    let sections = parse_config(config);
    let Some(existing) = find_profile(&sections, "default") else {
        return false;
    };
    if !same_values(
        &pick(&existing.kv, MANAGED_PROFILE_KEYS),
        &pick(&def.profile, kind_keys(def)),
    ) {
        return false;
    }
    if let (Some(session), Some(kv)) = (def.profile.get("sso_session"), &def.sso_session) {
        match find(&sections, "sso-session", session) {
            Some(s) if same_values(&pick(&s.kv, SSO_SESSION_KEYS), &pick(kv, SSO_SESSION_KEYS)) => {
            }
            _ => return false,
        }
    }
    if is_static(def) {
        return match keys {
            Some(keys) => static_keys_from_text(credentials, "default").is_some_and(|k| k == *keys),
            None => false,
        };
    }
    true
}

/// The profiles one job writes, `default` resolved: (root name used here, the
/// profiles to write as (name, def without chain, keys)). A `default` that equals
/// this machine's own is not written (it is already there) and keeps its name;
/// any other is renamed to the job's alias, `source_profile` references included.
#[allow(clippy::type_complexity)]
fn resolve_job(
    config: &str,
    credentials: &str,
    job: &ProfileJob,
) -> Result<(String, Vec<(String, AwsProfileDef, Option<AwsStaticKeys>)>), String> {
    if job.def.sources.values().any(|d| !d.sources.is_empty()) {
        return Err("invalid source profile".to_string());
    }
    let keys_of = |name: &str| -> Option<AwsStaticKeys> {
        if name == job.name {
            job.keys.clone()
        } else {
            job.source_keys.get(name).cloned()
        }
    };
    // (name in the bundle, name written here, definition without chain); root last.
    let mut all: Vec<(String, String, AwsProfileDef)> = job
        .def
        .sources
        .iter()
        .map(|(n, d)| (n.clone(), n.clone(), d.clone()))
        .collect();
    let root = AwsProfileDef {
        sources: BTreeMap::new(),
        ..job.def.clone()
    };
    all.push((job.name.clone(), job.name.clone(), root));
    let mut kept = BTreeSet::new();
    let default_def = all
        .iter()
        .find(|(o, ..)| o == "default")
        .map(|(.., d)| d.clone());
    if let Some(def) = default_def {
        if default_matches(config, credentials, &def, keys_of("default").as_ref()) {
            kept.insert("default".to_string());
        } else {
            let alias = job
                .default_alias
                .clone()
                .ok_or("the default profile is never written")?;
            if !valid_name(&alias) || alias == "default" || all.iter().any(|(o, ..)| *o == alias) {
                return Err(format!("unsupported profile name '{alias}'"));
            }
            for (orig, name, def) in all.iter_mut() {
                if orig == "default" {
                    *name = alias.clone();
                }
                if let Some(s) = def.profile.get_mut("source_profile") {
                    if s == "default" {
                        *s = alias.clone();
                    }
                }
            }
        }
    }
    let used_root = all.last().map(|(_, n, _)| n.clone()).unwrap_or_default();
    all.retain(|(o, ..)| !kept.contains(o));
    let entries: Vec<(String, AwsProfileDef)> =
        all.iter().map(|(_, n, d)| (n.clone(), d.clone())).collect();
    validate_entries(&entries, &kept)?;
    Ok((
        used_root,
        all.into_iter()
            .map(|(o, n, d)| (n, d, keys_of(&o)))
            .collect(),
    ))
}

/// Merge one profile (no chain) into both files' text. A conflict or error in
/// either file leaves both untouched for it.
#[allow(clippy::too_many_arguments)]
fn merge_entry(
    config: &mut String,
    credentials: &mut String,
    name: &str,
    def: &AwsProfileDef,
    keys: Option<&AwsStaticKeys>,
    replace: bool,
    job: &BTreeSet<String>,
    protected: &BTreeSet<String>,
) -> Result<ProfileMerge, String> {
    let keys = match (is_static(def), keys) {
        (false, _) => None,
        (true, Some(keys)) => Some(keys),
        (true, None) => return Err("access keys were not included".to_string()),
    };
    if default_section_has_auth(config) {
        return Ok(ProfileMerge::Conflict("DEFAULT".to_string()));
    }
    let (config_outcome, new_config) = merge_one(config, name, def, replace, job, protected)?;
    if let ProfileMerge::Conflict(_) = config_outcome {
        return Ok(config_outcome);
    }
    let config_after = new_config.as_deref().unwrap_or(config.as_str());
    // Never give an existing profile a second way to authenticate: keys appended
    // to `credentials` win over SSO / credential_process in the CLI and SDKs, and
    // an SSO / role section would be shadowed by existing keys.
    if keys.is_some() && has_other_auth(config_after, name) {
        return Ok(ProfileMerge::Conflict(format!("profile {name}")));
    }
    let adds_profile = find(&parse_config(config), "profile", name).is_none()
        && find(&parse_config(config_after), "profile", name).is_some();
    let has_keys_here = credentials_section(&parse_config(credentials), name).is_some();
    let (cred_outcome, new_credentials) = match keys {
        Some(keys) => merge_credentials_in(credentials, name, keys, replace)?,
        // A managed profile that is no longer an access-key one: its old keys would
        // win over the new definition.
        None if has_keys_here && replace => (
            ProfileMerge::Replaced,
            Some(rewrite_section(credentials, name, name, &[], None)?),
        ),
        None if has_keys_here && adds_profile => {
            return Ok(ProfileMerge::Conflict(format!("credentials {name}")))
        }
        None => (ProfileMerge::Unchanged, None),
    };
    if let ProfileMerge::Conflict(_) = cred_outcome {
        return Ok(cred_outcome);
    }
    let outcome = if [&config_outcome, &cred_outcome].contains(&&ProfileMerge::Replaced) {
        ProfileMerge::Replaced
    } else if new_config.is_some() || new_credentials.is_some() {
        ProfileMerge::Added
    } else {
        ProfileMerge::Unchanged
    };
    if let Some(text) = new_config {
        *config = text;
    }
    if let Some(text) = new_credentials {
        *credentials = text;
    }
    Ok(outcome)
}

/// Merge one job (a profile and its chain) into both files' text, all or nothing.
/// Returns the profile name used here with the outcome.
fn merge_job(
    config: &mut String,
    credentials: &mut String,
    job: &ProfileJob,
) -> (String, Result<ProfileMerge, String>) {
    let (root, entries) = match resolve_job(config, credentials, job) {
        Ok(r) => r,
        Err(e) => return (job.name.clone(), Err(e)),
    };
    let names: BTreeSet<String> = entries.iter().map(|(n, ..)| n.clone()).collect();
    let (mut c, mut k) = (config.clone(), credentials.clone());
    let mut outcome = ProfileMerge::Unchanged;
    for (name, def, keys) in &entries {
        match merge_entry(
            &mut c,
            &mut k,
            name,
            def,
            keys.as_ref(),
            job.replace,
            &names,
            &job.protected,
        ) {
            Ok(ProfileMerge::Conflict(section)) => {
                return (root, Ok(ProfileMerge::Conflict(section)))
            }
            Ok(ProfileMerge::Replaced) => outcome = ProfileMerge::Replaced,
            Ok(ProfileMerge::Added) if outcome == ProfileMerge::Unchanged => {
                outcome = ProfileMerge::Added
            }
            Ok(_) => {}
            Err(e) => return (root, Err(e)),
        }
    }
    *config = c;
    *credentials = k;
    (root, Ok(outcome))
}

/// Whether the config's `[profile name]` authenticates some other way (SSO, role,
/// process, web identity, or keys inline in config).
fn has_other_auth(config: &str, name: &str) -> bool {
    let sections = parse_config(config);
    find(&sections, "profile", name).is_some_and(|s| auth_keys(&s.kv))
}

fn auth_keys(kv: &BTreeMap<String, String>) -> bool {
    kv.keys().any(|k| {
        k.starts_with("sso_")
            || OTHER_AUTH_KEYS.contains(&k.as_str())
            || INLINE_KEY_KEYS.contains(&k.as_str())
    })
}

/// `configparser` copies `[DEFAULT]` keys into every section, so an auth key
/// there applies to every profile, including one we would add.
fn default_section_has_auth(config: &str) -> bool {
    parse_config(config)
        .iter()
        .any(|s| s.kind == "DEFAULT" && auth_keys(&s.kv))
}

/// Timestamped backups `<file>.devdy.bak.<UTC>` kept beside `~/.aws/<file>`.
const AWS_BACKUPS_KEPT: usize = 5;

/// Move an existing regular-file backup to `<file>.devdy.bak.<UTC timestamp>` and prune the
/// older timestamped ones beyond [`AWS_BACKUPS_KEPT`]. Best effort: a failure only means fewer
/// old copies, the new backup is still written (or refused) as before.
fn rotate_backup(backup: &Path, file: &str) {
    let is_file = std::fs::symlink_metadata(backup).is_ok_and(|m| m.file_type().is_file());
    if !is_file {
        return;
    }
    let Some(dir) = backup.parent() else { return };
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ").to_string();
    let mut target = dir.join(format!("{file}.devdy.bak.{stamp}"));
    let mut n = 1;
    while std::fs::symlink_metadata(&target).is_ok() {
        target = dir.join(format!("{file}.devdy.bak.{stamp}-{n}"));
        n += 1;
    }
    if std::fs::rename(backup, &target).is_err() {
        return;
    }
    let prefix = format!("{file}.devdy.bak.");
    let mut old: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(&prefix))
        })
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect();
    // Timestamps sort by name; the newest last.
    old.sort();
    let excess = old.len().saturating_sub(AWS_BACKUPS_KEPT);
    for path in old.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Back up `original` beside `link` (in `~/.aws`, even for a symlinked file),
/// owner-only since the credentials backup holds secrets.
fn write_backup(link: &Path, original: &str) -> Result<(), String> {
    let file = link
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let backup = link.with_file_name(format!("{file}.devdy.bak"));
    // The previous backup (a regular file only, never through a link) moves aside under a
    // timestamp, so the original file survives several rewrites; the newest
    // `AWS_BACKUPS_KEPT` of those are kept.
    rotate_backup(&backup, file);
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        // Replace, never write through, whatever sits at the backup path (a planted
        // symlink would otherwise receive the credentials backup).
        match std::fs::remove_file(&backup) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut f = create_private(&backup)?;
        f.write_all(original.as_bytes())
    };
    write().map_err(|e| format!("back up ~/.aws/{file}: {e}"))
}

/// [`ensure_profiles_at`] for plain items (append-only, no chain keys, no alias).
#[cfg(test)]
pub fn ensure_profile_defs_at(
    path: &Path,
    items: &[ProfileItem],
) -> Result<Vec<Result<ProfileMerge, String>>, String> {
    let jobs: Vec<ProfileJob> = items.iter().map(ProfileJob::from).collect();
    Ok(ensure_profiles_at(path, &jobs)?
        .into_iter()
        .map(|o| o.result)
        .collect())
}

/// Make sure each job's profile (and its chain) exists in the config at `path`
/// (`~/.aws/config` in the app), and access-key profiles' keys in the
/// `credentials` file beside it, in one write per file. Appends what is missing;
/// changes an existing section only for a `replace` job (only that profile's
/// managed keys); never touches unrelated sections. Before changing a file its
/// previous content is kept as `<file>.devdy.bak` beside it (older backups rotated to
/// `<file>.devdy.bak.<UTC>`, the last five kept). One outcome per job,
/// in order.
pub fn ensure_profiles_at(path: &Path, jobs: &[ProfileJob]) -> Result<Vec<JobOutcome>, String> {
    let cred_path = path.with_file_name("credentials");
    // Write through symlinked files (e.g. dotfiles) instead of replacing the link.
    let resolve = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let (config_target, cred_target) = (resolve(path), resolve(&cred_path));
    // Jobs whose keys an earlier attempt already wrote (a retry sees them as
    // present and would otherwise report "unchanged").
    let mut written = vec![false; jobs.len()];
    for _ in 0..3 {
        let original_config = read_existing(&config_target)?;
        let original_cred = read_existing(&cred_target)?;
        let (mut config, mut cred) = (original_config.clone(), original_cred.clone());
        // Per job: (profile used, result, whether it changed `credentials`).
        let results: Vec<(String, Result<ProfileMerge, String>, bool)> = jobs
            .iter()
            .map(|job| {
                let before = cred.clone();
                let (profile, result) = merge_job(&mut config, &mut cred, job);
                (profile, result, cred != before)
            })
            .collect();
        let files = [
            (
                cred_path.as_path(),
                cred_target.as_path(),
                &original_cred,
                &cred,
            ),
            (path, config_target.as_path(), &original_config, &config),
        ];
        let mut done = true;
        // Credentials first: a profile in config without its keys would fail, keys
        // without the config entry still work.
        for (index, (link, target, original, text)) in files.into_iter().enumerate() {
            if text == original {
                continue;
            }
            let step = (|| {
                if !original.is_empty() {
                    write_backup(link, original)?;
                }
                write_config(target, original, text)
            })();
            match step {
                Ok(true) => {
                    if index == 0 {
                        for (w, (_, _, touched)) in written.iter_mut().zip(&results) {
                            *w |= *touched;
                        }
                    }
                }
                Ok(false) => {
                    done = false;
                    break;
                }
                // Keys already written (this or an earlier attempt) but a later write
                // failed: say exactly that, keep conflicts / unchanged as they are.
                Err(e) if written.iter().any(|w| *w) => {
                    return Ok(results
                        .into_iter()
                        .zip(&written)
                        .map(|((profile, r, _), &w)| JobOutcome {
                            profile,
                            result: match r {
                                _ if w => Err(format!(
                                    "access keys written to ~/.aws/credentials, ~/.aws/config not updated: {e}"
                                )),
                                Ok(ProfileMerge::Added | ProfileMerge::Replaced) => Err(e.clone()),
                                r => r,
                            },
                        })
                        .collect());
                }
                Err(e) => return Err(e),
            }
        }
        if done {
            return Ok(results
                .into_iter()
                .zip(&written)
                .map(|((profile, r, _), &w)| JobOutcome {
                    profile,
                    result: match r {
                        Ok(ProfileMerge::Unchanged) if w => Ok(ProfileMerge::Added),
                        r => r,
                    },
                })
                .collect());
        }
    }
    Err("~/.aws kept changing while writing, left unchanged".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = "\
[profile malme]
region = ap-northeast-1
[profile yahagi-admin]
sso_session = yahagi
sso_account_id = 229015218011
sso_role_name = malme-sso-ps-admin
[sso-session yahagi]
sso_start_url = https://d-1.awsapps.com/start/
sso_region = ap-northeast-1
sso_registration_scopes = sso:account:access
";

    fn def() -> AwsProfileDef {
        profile_def_from_text(SOURCE, "yahagi-admin").expect("sso profile")
    }

    #[test]
    fn extracts_sso_profile_with_its_session() {
        let d = def();
        assert_eq!(
            d.profile.get("sso_role_name").unwrap(),
            "malme-sso-ps-admin"
        );
        assert_eq!(
            d.sso_session.unwrap().get("sso_start_url").unwrap(),
            "https://d-1.awsapps.com/start/"
        );
    }

    #[test]
    fn static_and_missing_profiles_are_not_exported() {
        assert!(profile_def_from_text(SOURCE, "malme").is_none());
        assert!(profile_def_from_text(SOURCE, "nope").is_none());
        // Session section missing → incomplete, skip.
        let text = "[profile x]\nsso_session = s\nsso_account_id = 1\nsso_role_name = r\n";
        assert!(profile_def_from_text(text, "x").is_none());
    }

    #[test]
    fn appends_profile_and_session_to_existing_config() {
        let target = "[profile malme]\nregion = ap-northeast-1";
        let (outcome, text) = merge_profile_def(target, "yahagi-admin", &def()).unwrap();
        assert_eq!(outcome, ProfileMerge::Added);
        let text = text.unwrap();
        assert!(
            text.starts_with("[profile malme]\nregion = ap-northeast-1\n# Added by Devdy sync\n")
        );
        assert_eq!(profile_def_from_text(&text, "yahagi-admin"), Some(def()));
        assert!(profile_def_from_text(&text, "malme").is_none());
    }

    #[test]
    fn writes_into_an_empty_config() {
        let (outcome, text) = merge_profile_def("", "yahagi-admin", &def()).unwrap();
        assert_eq!(outcome, ProfileMerge::Added);
        assert_eq!(
            profile_def_from_text(&text.unwrap(), "yahagi-admin"),
            Some(def())
        );
    }

    #[test]
    fn identical_entries_are_left_alone() {
        let (outcome, text) = merge_profile_def(SOURCE, "yahagi-admin", &def()).unwrap();
        assert_eq!(outcome, ProfileMerge::Unchanged);
        assert!(text.is_none());
        // Trailing-slash difference on the start URL still counts as the same.
        let target = SOURCE.replace("/start/", "/start");
        assert_eq!(
            merge_profile_def(&target, "yahagi-admin", &def())
                .unwrap()
                .0,
            ProfileMerge::Unchanged
        );
    }

    #[test]
    fn shared_session_is_written_once() {
        let mut other = def();
        other
            .profile
            .insert("sso_role_name".into(), "ReadOnly".into());
        let (outcome, text) = merge_profile_def(SOURCE, "yahagi-ro", &other).unwrap();
        assert_eq!(outcome, ProfileMerge::Added);
        let text = text.unwrap();
        assert_eq!(text.matches("[sso-session yahagi]").count(), 1);
        assert!(text.contains("[profile yahagi-ro]"));
    }

    /// A profile another account or another profile here (`source_profile`) relies on is never
    /// rewritten in place, even when the sync may replace: a conflict instead.
    #[test]
    fn a_profile_used_elsewhere_is_not_rewritten() {
        let target = SOURCE.replace("malme-sso-ps-admin", "AdministratorAccess");
        let job: BTreeSet<String> = ["yahagi-admin".to_string()].into();
        let none = BTreeSet::new();
        let (outcome, _) = merge_one(&target, "yahagi-admin", &def(), true, &job, &none).unwrap();
        assert_eq!(outcome, ProfileMerge::Replaced);
        // Another Devdy account here points at it.
        let (outcome, text) = merge_one(&target, "yahagi-admin", &def(), true, &job, &job).unwrap();
        assert_eq!(
            outcome,
            ProfileMerge::Conflict("profile yahagi-admin".into())
        );
        assert!(text.is_none());
        // Another profile outside the job sources it.
        let chained = format!("{target}[profile child]\nsource_profile = yahagi-admin\nrole_arn = arn:aws:iam::1:role/x\n");
        let (outcome, _) = merge_one(&chained, "yahagi-admin", &def(), true, &job, &none).unwrap();
        assert_eq!(
            outcome,
            ProfileMerge::Conflict("profile yahagi-admin".into())
        );
    }

    /// Each rewrite keeps the previous backup under a timestamp; only the newest 5 stay.
    #[test]
    fn backups_rotate_and_keep_the_last_five() {
        let dir = std::env::temp_dir().join(format!("devdy-aws-bak-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("config");
        write_backup(&link, "v0").unwrap();
        write_backup(&link, "v1").unwrap();
        let stamped = || -> Vec<PathBuf> {
            let mut v: Vec<PathBuf> = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .starts_with("config.devdy.bak.")
                })
                .collect();
            v.sort();
            v
        };
        assert_eq!(
            std::fs::read_to_string(dir.join("config.devdy.bak")).unwrap(),
            "v1"
        );
        assert_eq!(stamped().len(), 1);
        assert_eq!(
            std::fs::read_to_string(&stamped()[0]).unwrap(),
            "v0",
            "the original survives"
        );
        for i in 2..10 {
            write_backup(&link, &format!("v{i}")).unwrap();
        }
        let left = stamped();
        assert_eq!(left.len(), AWS_BACKUPS_KEPT);
        assert_eq!(std::fs::read_to_string(left.last().unwrap()).unwrap(), "v8");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn conflicting_entries_are_never_overwritten() {
        let target = SOURCE.replace("malme-sso-ps-admin", "AdministratorAccess");
        let (outcome, text) = merge_profile_def(&target, "yahagi-admin", &def()).unwrap();
        assert_eq!(
            outcome,
            ProfileMerge::Conflict("profile yahagi-admin".into())
        );
        assert!(text.is_none());

        let target = "[sso-session yahagi]\nsso_start_url = https://other/start\n";
        let (outcome, text) = merge_profile_def(target, "yahagi-admin", &def()).unwrap();
        assert_eq!(outcome, ProfileMerge::Conflict("sso-session yahagi".into()));
        assert!(text.is_none());
    }

    #[test]
    fn rejects_values_that_would_inject_sections() {
        let mut bad = def();
        bad.profile
            .insert("region".into(), "x\n[profile evil]".into());
        assert!(merge_profile_def("", "yahagi-admin", &bad).is_err());
        assert!(merge_profile_def("", "a]\n[b", &def()).is_err());
    }

    /// A throwaway `<tmp>/.aws/config` path; never the developer's real `~/.aws`.
    fn scratch_config(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "devdy-aws-sso-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        dir.join(".aws").join("config")
    }

    fn one(path: &Path) -> ProfileMerge {
        let mut results =
            ensure_profile_defs_at(path, &[("yahagi-admin".to_string(), def(), None)]).unwrap();
        results.remove(0).unwrap()
    }

    #[test]
    fn ensure_creates_missing_aws_dir_with_private_file() {
        let path = scratch_config("create");
        assert_eq!(one(&path), ProfileMerge::Added);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(profile_def_from_text(&text, "yahagi-admin"), Some(def()));
        // No backup when there was nothing to back up.
        assert!(!path.with_file_name("config.devdy.bak").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Second run is a no-op and leaves no temp files behind.
        assert_eq!(one(&path), ProfileMerge::Unchanged);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn ensure_keeps_existing_content_byte_for_byte_and_backs_it_up() {
        let path = scratch_config("append");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = "# my notes\n[default]\nregion = us-east-1\n\n[profile malme]\nregion = ap-northeast-1\ns3 =\n  max_concurrent_requests = 10\n";
        std::fs::write(&path, original).unwrap();
        assert_eq!(one(&path), ProfileMerge::Added);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with(original),
            "existing content changed:\n{text}"
        );
        assert_eq!(
            std::fs::read_to_string(path.with_file_name("config.devdy.bak")).unwrap(),
            original
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn ensure_conflict_leaves_the_file_untouched() {
        let path = scratch_config("conflict");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = SOURCE.replace("malme-sso-ps-admin", "AdministratorAccess");
        std::fs::write(&path, &original).unwrap();
        assert!(matches!(one(&path), ProfileMerge::Conflict(_)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert!(!path.with_file_name("config.devdy.bak").exists());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn profile_def_survives_a_json_round_trip() {
        let json = serde_json::to_string(&def()).unwrap();
        let back: AwsProfileDef = serde_json::from_str(&json).unwrap();
        assert_eq!(back, def());
        // Legacy profile: no session section, field omitted.
        let legacy = AwsProfileDef {
            profile: def().profile,
            sso_session: None,
            sources: BTreeMap::new(),
        };
        assert!(!serde_json::to_string(&legacy)
            .unwrap()
            .contains("ssoSession"));
    }

    // Review findings: the parser must see what the AWS CLI sees.

    #[test]
    fn header_with_trailing_comment_is_recognised() {
        let target = SOURCE
            .replace("[profile yahagi-admin]", "[profile yahagi-admin] # prod")
            .replace("[sso-session yahagi]", "[sso-session yahagi] ; shared");
        let (outcome, text) = merge_profile_def(&target, "yahagi-admin", &def()).unwrap();
        assert_eq!(outcome, ProfileMerge::Unchanged);
        assert!(text.is_none());
    }

    #[test]
    fn quoted_colon_and_uppercase_forms_match_existing_sections() {
        let target = "\
[profile \"yahagi-admin\"]
SSO_Session: yahagi
sso_account_id = 229015218011
sso_role_name = malme-sso-ps-admin
[sso-session 'yahagi']
sso_start_url = https://d-1.awsapps.com/start/
sso_region = ap-northeast-1
sso_registration_scopes = sso:account:access
";
        assert_eq!(
            merge_profile_def(target, "yahagi-admin", &def()).unwrap().0,
            ProfileMerge::Unchanged
        );
    }

    #[test]
    fn indented_sub_settings_are_not_headers_or_keys() {
        let target =
            "[profile malme]\nregion = ap-northeast-1\ns3 =\n  max_concurrent_requests = 10\n";
        let (outcome, text) = merge_profile_def(target, "yahagi-admin", &def()).unwrap();
        assert_eq!(outcome, ProfileMerge::Added);
        assert!(text.unwrap().starts_with(target));
        let sections = parse_config(target);
        assert_eq!(sections.len(), 1);
        assert!(!sections[0].kv.contains_key("max_concurrent_requests"));
        // A header-looking line inside a value is ambiguous: refuse rather than risk
        // a duplicate section.
        let odd = format!("{target}  [profile yahagi-admin]\n");
        assert!(merge_profile_def(&odd, "yahagi-admin", &def()).is_err());
    }

    #[test]
    fn default_profile_is_never_written() {
        assert!(merge_profile_def("[default]\nregion = x\n", "default", &def()).is_err());
        assert!(merge_profile_def("", "default", &def()).is_err());
    }

    #[test]
    fn names_the_cli_would_misread_are_rejected() {
        for name in ["a b", "a\"b", "a'b", "", "a]b", "x\n[y"] {
            assert!(merge_profile_def("", name, &def()).is_err(), "{name:?}");
        }
        let mut bad = def();
        bad.profile.insert("sso_session".into(), "x\"y".into());
        assert!(merge_profile_def("", "yahagi-admin", &bad).is_err());
    }

    #[test]
    fn incomplete_definitions_are_rejected() {
        // Profile points at a session the bundle didn't carry.
        let mut no_session = def();
        no_session.sso_session = None;
        assert!(merge_profile_def("", "yahagi-admin", &no_session).is_err());
        // Session without a start URL.
        let mut no_url = def();
        no_url.sso_session.as_mut().unwrap().remove("sso_start_url");
        assert!(merge_profile_def("", "yahagi-admin", &no_url).is_err());
        // Not SSO at all.
        let mut no_role = def();
        no_role.profile.remove("sso_role_name");
        assert!(merge_profile_def("", "yahagi-admin", &no_role).is_err());
    }

    #[test]
    fn keys_outside_the_whitelist_are_dropped() {
        let mut evil = def();
        evil.profile
            .insert("credential_process".into(), "/bin/sh -c id".into());
        evil.sso_session
            .as_mut()
            .unwrap()
            .insert("credential_process".into(), "/bin/sh".into());
        let (_, text) = merge_profile_def("", "yahagi-admin", &evil).unwrap();
        assert!(!text.unwrap().contains("credential_process"));
    }

    #[test]
    fn several_profiles_are_written_once_with_the_pre_sync_backup() {
        let path = scratch_config("batch");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = "[profile malme]\nregion = ap-northeast-1\n";
        std::fs::write(&path, original).unwrap();
        let mut other = def();
        other
            .profile
            .insert("sso_role_name".into(), "ReadOnly".into());
        let mut bad = def();
        bad.sso_session = None;
        let results = ensure_profile_defs_at(
            &path,
            &[
                ("yahagi-admin".to_string(), def(), None),
                ("broken".to_string(), bad, None),
                ("yahagi-ro".to_string(), other, None),
            ],
        )
        .unwrap();
        assert_eq!(results[0], Ok(ProfileMerge::Added));
        assert!(results[1].is_err());
        assert_eq!(results[2], Ok(ProfileMerge::Added));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[profile yahagi-admin]") && text.contains("[profile yahagi-ro]"));
        assert!(!text.contains("broken"));
        assert_eq!(text.matches("[sso-session yahagi]").count(), 1);
        // The backup is the state before this sync, not after the first profile.
        assert_eq!(
            std::fs::read_to_string(path.with_file_name("config.devdy.bak")).unwrap(),
            original
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_config_is_written_through() {
        let path = scratch_config("symlink");
        let aws = path.parent().unwrap();
        std::fs::create_dir_all(aws).unwrap();
        let real = aws.join("dotfiles-config");
        std::fs::write(&real, "[profile malme]\nregion = x\n").unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();
        assert_eq!(one(&path), ProfileMerge::Added);
        assert!(std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(std::fs::read_to_string(&real)
            .unwrap()
            .contains("[profile yahagi-admin]"));
        assert!(path.with_file_name("config.devdy.bak").exists());
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    #[test]
    fn write_aborts_when_the_file_changed_underneath() {
        let path = scratch_config("race");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "[profile malme]\n").unwrap();
        // Merge was based on different content than what is on disk now.
        assert_eq!(write_config(&path, "stale", "new"), Ok(false));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[profile malme]\n");
        let tmp_left = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"));
        assert!(!tmp_left);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn indentation_follows_configparser() {
        // An indented header after a same-level key is still a header to the CLI.
        let target =
            "[profile q]\n  region = x\n  [profile yahagi-admin]\n  sso_session = yahagi\n";
        let names: Vec<_> = parse_config(target).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["q", "yahagi-admin"]);
        assert!(merge_profile_def(target, "yahagi-admin", &def())
            .unwrap()
            .1
            .is_none());
        // Same-indented keys are all keys; deeper lines continue the value.
        let target = "[profile p]\n  region = x\n  output = json\n  s3 =\n    max = 1\n";
        let kv = &parse_config(target)[0].kv;
        assert_eq!(kv.get("output").map(String::as_str), Some("json"));
        assert!(!kv.contains_key("max"));
    }

    #[test]
    fn names_starting_with_a_dash_are_rejected() {
        assert!(merge_profile_def("", "-p", &def()).is_err());
        let mut bad = def();
        bad.profile.insert("sso_session".into(), "-s".into());
        assert!(merge_profile_def("", "yahagi-admin", &bad).is_err());
    }

    // Access-key profiles.

    const CREDS: &str = "\
[malme]
aws_access_key_id = AKIAEXAMPLEMALME0001
aws_secret_access_key = s3cr3t/Malme+Key
[temp]
aws_access_key_id = ASIAEXAMPLETEMP00001
aws_secret_access_key = x
aws_session_token = tok
";

    fn keys() -> AwsStaticKeys {
        static_keys_from_text(CREDS, "malme").expect("keys")
    }

    fn static_def() -> AwsProfileDef {
        static_def_from_text(SOURCE, "malme").expect("static profile")
    }

    #[test]
    fn reads_static_keys_and_config_side() {
        assert_eq!(keys().access_key_id, "AKIAEXAMPLEMALME0001");
        // Session tokens expire: not synced.
        assert!(static_keys_from_text(CREDS, "temp").is_none());
        assert!(static_keys_from_text(CREDS, "nope").is_none());
        let d = static_def();
        assert!(!is_sso(&d));
        assert_eq!(d.profile.get("region").unwrap(), "ap-northeast-1");
        // A profile only in credentials has an empty config side.
        assert!(static_def_from_text("", "cfk").unwrap().profile.is_empty());
        // SSO / role / process profiles are not access-key profiles.
        assert!(static_def_from_text(SOURCE, "yahagi-admin").is_none());
        for key in ["role_arn", "source_profile", "credential_process"] {
            let text = format!("[profile r]\n{key} = x\n");
            assert!(static_def_from_text(&text, "r").is_none(), "{key}");
        }
    }

    #[test]
    fn credentials_are_appended_never_overwritten() {
        let (outcome, text) =
            merge_credentials("[other]\naws_access_key_id = A\n", "malme", &keys()).unwrap();
        assert_eq!(outcome, ProfileMerge::Added);
        let text = text.unwrap();
        assert!(
            text.starts_with("[other]\naws_access_key_id = A\n# Added by Devdy sync\n[malme]\n")
        );
        assert!(static_keys_from_text(&text, "malme") == Some(keys()));

        let (outcome, text) = merge_credentials(CREDS, "malme", &keys()).unwrap();
        assert_eq!(outcome, ProfileMerge::Unchanged);
        assert!(text.is_none());

        let mut other = keys();
        other.secret_access_key = "different".into();
        let (outcome, text) = merge_credentials(CREDS, "malme", &other).unwrap();
        assert_eq!(outcome, ProfileMerge::Conflict("credentials malme".into()));
        assert!(text.is_none());
    }

    #[test]
    fn invalid_keys_are_rejected_without_echoing_them() {
        for (id, secret) in [
            ("AKIA\nEVIL", "Zq9SecretMark1"),
            ("short", "Zq9SecretMark2"),
            ("AKIAEXAMPLEMALME0001", "Zq9 SecretMark3"),
            ("AKIAEXAMPLEMALME0001", "Zq9SecretMark4\n[evil]"),
            ("AKIAEXAMPLEMALME0001", ""),
        ] {
            let k = AwsStaticKeys {
                access_key_id: id.into(),
                secret_access_key: secret.into(),
            };
            let err = merge_credentials("", "malme", &k).err().expect("rejected");
            assert!(secret.is_empty() || !err.contains("Zq9"), "{err}");
            assert!(!err.contains(id), "{err}");
        }
        assert!(merge_credentials("", "default", &keys()).is_err());
    }

    #[test]
    fn static_profile_writes_both_files_privately() {
        let path = scratch_config("static");
        let aws = path.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&aws).unwrap();
        std::fs::write(aws.join("credentials"), "[bimcim]\naws_access_key_id = B\n").unwrap();
        let results = ensure_profile_defs_at(
            &path,
            &[
                ("malme".to_string(), static_def(), Some(keys())),
                (
                    "cfk".to_string(),
                    static_def_from_text("", "cfk").unwrap(),
                    Some(keys()),
                ),
                // Keys missing from the payload: nothing written for it.
                ("nokeys".to_string(), static_def(), None),
            ],
        )
        .unwrap();
        assert_eq!(results[0], Ok(ProfileMerge::Added));
        assert_eq!(results[1], Ok(ProfileMerge::Added));
        assert!(results[2].is_err());
        let config = std::fs::read_to_string(&path).unwrap();
        assert!(config.contains("[profile malme]\nregion = ap-northeast-1\n"));
        // Nothing to say about cfk in config.
        assert!(!config.contains("cfk") && !config.contains("nokeys"));
        let creds = std::fs::read_to_string(aws.join("credentials")).unwrap();
        assert!(creds.starts_with("[bimcim]\naws_access_key_id = B\n"));
        assert!(static_keys_from_text(&creds, "malme") == Some(keys()));
        assert!(static_keys_from_text(&creds, "cfk") == Some(keys()));
        assert!(!creds.contains("nokeys"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in ["credentials", "credentials.devdy.bak", "config"] {
                let mode = std::fs::metadata(aws.join(f)).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{f}");
            }
        }
        assert_eq!(
            std::fs::read_to_string(aws.join("credentials.devdy.bak")).unwrap(),
            "[bimcim]\naws_access_key_id = B\n"
        );
        // Re-import is a no-op.
        let again =
            ensure_profile_defs_at(&path, &[("malme".to_string(), static_def(), Some(keys()))])
                .unwrap();
        assert_eq!(again[0], Ok(ProfileMerge::Unchanged));
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    #[test]
    fn a_conflict_in_either_file_writes_neither() {
        let path = scratch_config("static-conflict");
        let aws = path.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&aws).unwrap();
        // Credentials differ → the config entry is not added either.
        std::fs::write(
            aws.join("credentials"),
            "[malme]\naws_access_key_id = OTHER\n",
        )
        .unwrap();
        let r = ensure_profile_defs_at(&path, &[("malme".to_string(), static_def(), Some(keys()))])
            .unwrap();
        assert_eq!(r[0], Ok(ProfileMerge::Conflict("credentials malme".into())));
        assert!(!path.exists());
        // Config differs (an SSO profile of that name) → keys are not written.
        let _ = std::fs::remove_file(aws.join("credentials"));
        std::fs::write(
            &path,
            SOURCE.replace("yahagi-admin", "malme2").replace(
                "[profile malme]\nregion = ap-northeast-1\n",
                "[profile malme]\nregion = us-east-1\n",
            ),
        )
        .unwrap();
        let r = ensure_profile_defs_at(&path, &[("malme".to_string(), static_def(), Some(keys()))])
            .unwrap();
        assert_eq!(r[0], Ok(ProfileMerge::Conflict("profile malme".into())));
        assert!(!aws.join("credentials").exists());
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    #[test]
    fn sso_profiles_ignore_any_carried_keys() {
        let path = scratch_config("sso-keys");
        let r = ensure_profile_defs_at(&path, &[("yahagi-admin".to_string(), def(), Some(keys()))])
            .unwrap();
        assert_eq!(r[0], Ok(ProfileMerge::Added));
        assert!(!path.with_file_name("credentials").exists());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    // Review round 3.

    fn scratch_aws(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let path = scratch_config(tag);
        let aws = path.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&aws).unwrap();
        (path, aws)
    }

    #[test]
    fn keys_never_give_an_existing_profile_a_second_auth() {
        // Bundle profile exists only in credentials (empty config side), target has
        // an SSO / process / role profile of that name: conflict, nothing written.
        for existing in [
            "[profile prod]\nsso_session = s\nsso_account_id = 1\nsso_role_name = r\n",
            "[profile prod]\nregion = ap-northeast-1\ncredential_process = /bin/get\n",
            "[profile prod]\nregion = ap-northeast-1\nrole_arn = arn:x\nsource_profile = base\n",
            "[profile prod]\naws_access_key_id = AKIAINLINE0000000000\n",
        ] {
            let (path, aws) = scratch_aws("second-auth");
            std::fs::write(&path, existing).unwrap();
            let empty = static_def_from_text("", "prod").unwrap();
            let regioned =
                static_def_from_text("[profile prod]\nregion = ap-northeast-1\n", "prod").unwrap();
            for def in [empty, regioned] {
                let r = ensure_profile_defs_at(&path, &[("prod".to_string(), def, Some(keys()))])
                    .unwrap();
                assert_eq!(
                    r[0],
                    Ok(ProfileMerge::Conflict("profile prod".into())),
                    "{existing}"
                );
            }
            assert!(!aws.join("credentials").exists(), "{existing}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), existing);
            let _ = std::fs::remove_dir_all(aws.parent().unwrap());
        }
    }

    #[test]
    fn sso_profile_never_shadows_existing_keys() {
        let (path, aws) = scratch_aws("shadow");
        std::fs::write(
            aws.join("credentials"),
            CREDS.replace("malme", "yahagi-admin"),
        )
        .unwrap();
        let r =
            ensure_profile_defs_at(&path, &[("yahagi-admin".to_string(), def(), None)]).unwrap();
        assert_eq!(
            r[0],
            Ok(ProfileMerge::Conflict("credentials yahagi-admin".into()))
        );
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    #[test]
    fn temporary_and_default_keys_are_not_exported() {
        let legacy = "[t]\naws_access_key_id = AKIAEXAMPLETEMP00002\naws_secret_access_key = x\naws_security_token = tok\n";
        assert!(static_keys_from_text(legacy, "t").is_none());
        let asia = "[t]\naws_access_key_id = ASIAEXAMPLETEMP00003\naws_secret_access_key = x\n";
        assert!(static_keys_from_text(asia, "t").is_none());
        // The default profile is read (the importing machine writes it under another name).
        let d = static_def_from_text("[default]\nregion = x\n", "default").unwrap();
        assert_eq!(d.profile.get("region").map(String::as_str), Some("x"));
    }

    #[cfg(unix)]
    #[test]
    fn backup_replaces_a_planted_symlink_instead_of_following_it() {
        let (path, aws) = scratch_aws("bak-link");
        std::fs::write(aws.join("credentials"), "[bimcim]\naws_access_key_id = B\n").unwrap();
        let elsewhere = aws.parent().unwrap().join("stolen");
        std::fs::write(&elsewhere, "untouched").unwrap();
        std::os::unix::fs::symlink(&elsewhere, aws.join("credentials.devdy.bak")).unwrap();
        let r = ensure_profile_defs_at(&path, &[("malme".to_string(), static_def(), Some(keys()))])
            .unwrap();
        assert_eq!(r[0], Ok(ProfileMerge::Added));
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "untouched");
        let bak = aws.join("credentials.devdy.bak");
        assert!(!std::fs::symlink_metadata(&bak)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            std::fs::read_to_string(&bak).unwrap(),
            "[bimcim]\naws_access_key_id = B\n"
        );
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    #[test]
    fn keys_written_but_config_failed_is_reported_as_such() {
        let (path, aws) = scratch_aws("partial");
        std::fs::write(&path, "[profile other]\nregion = x\n").unwrap();
        // The config backup can't be written (a non-empty directory sits there).
        std::fs::create_dir_all(aws.join("config.devdy.bak").join("x")).unwrap();
        let r = ensure_profile_defs_at(
            &path,
            &[
                ("malme".to_string(), static_def(), Some(keys())),
                ("yahagi-admin".to_string(), def(), None),
            ],
        )
        .unwrap();
        let err = r[0].clone().unwrap_err();
        assert!(
            err.starts_with("access keys written to ~/.aws/credentials"),
            "{err}"
        );
        assert!(!err.contains("s3cr3t"));
        assert!(r[1].is_err());
        assert!(
            static_keys_from_text(
                &std::fs::read_to_string(aws.join("credentials")).unwrap(),
                "malme"
            ) == Some(keys())
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[profile other]\nregion = x\n"
        );
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    #[test]
    fn identical_sso_profile_with_same_named_keys_stays_unchanged() {
        let (path, aws) = scratch_aws("same-sso");
        std::fs::write(&path, SOURCE).unwrap();
        std::fs::write(
            aws.join("credentials"),
            CREDS.replace("malme", "yahagi-admin"),
        )
        .unwrap();
        let r =
            ensure_profile_defs_at(&path, &[("yahagi-admin".to_string(), def(), None)]).unwrap();
        assert_eq!(r[0], Ok(ProfileMerge::Unchanged));
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    #[test]
    fn partial_failure_keeps_other_items_outcomes() {
        let (path, aws) = scratch_aws("partial-mixed");
        std::fs::write(&path, "[profile malme2]\nregion = us-east-1\n").unwrap();
        std::fs::create_dir_all(aws.join("config.devdy.bak").join("x")).unwrap();
        let r = ensure_profile_defs_at(
            &path,
            &[
                ("malme".to_string(), static_def(), Some(keys())),
                ("malme2".to_string(), static_def(), Some(keys())),
            ],
        )
        .unwrap();
        assert!(r[0].clone().unwrap_err().starts_with("access keys written"));
        assert_eq!(r[1], Ok(ProfileMerge::Conflict("profile malme2".into())));
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    // Codex review.

    #[test]
    fn default_section_auth_blocks_every_write() {
        let config = "[DEFAULT]\ncredential_process = /bin/get\n[profile other]\nregion = x\n";
        let (path, aws) = scratch_aws("default-inherit");
        std::fs::write(&path, config).unwrap();
        let r = ensure_profile_defs_at(
            &path,
            &[
                ("malme".to_string(), static_def(), Some(keys())),
                ("yahagi-admin".to_string(), def(), None),
            ],
        )
        .unwrap();
        assert_eq!(r[0], Ok(ProfileMerge::Conflict("DEFAULT".into())));
        assert_eq!(r[1], Ok(ProfileMerge::Conflict("DEFAULT".into())));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), config);
        assert!(!aws.join("credentials").exists());
        // A harmless DEFAULT (region only) is fine.
        std::fs::write(&path, "[DEFAULT]\nregion = x\n").unwrap();
        let r =
            ensure_profile_defs_at(&path, &[("yahagi-admin".to_string(), def(), None)]).unwrap();
        assert_eq!(r[0], Ok(ProfileMerge::Added));
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    #[test]
    fn missing_session_used_by_another_profile_is_a_conflict() {
        let target = "[profile old]\nsso_session = yahagi\nsso_account_id = 9\nsso_role_name = r\n";
        let (outcome, text) = merge_profile_def(target, "yahagi-admin", &def()).unwrap();
        assert_eq!(outcome, ProfileMerge::Conflict("sso-session yahagi".into()));
        assert!(text.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn secret_files_are_private_even_with_an_open_umask() {
        use std::os::unix::fs::PermissionsExt;
        let (path, aws) = scratch_aws("umask");
        let f = aws.join("probe");
        drop(create_private(&f).unwrap());
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Refuses to reuse an existing path (no write-through to whatever is there).
        assert!(create_private(&f).is_err());
        let _ = path;
        let _ = std::fs::remove_dir_all(aws.parent().unwrap());
    }

    // ---- Role chains, managed rewrites, the default profile ----

    const CHAIN: &str = "\
[profile admin]
role_arn = arn:aws:iam::111122223333:role/Admin
source_profile = base
region = eu-west-1
mfa_serial = arn:aws:iam::999999999999:mfa/me
[profile base]
region = eu-west-1
[profile proc]
credential_process = /usr/local/bin/creds --profile x
[profile via-sso]
role_arn = arn:aws:iam::111122223333:role/Deploy
source_profile = yahagi-admin
[profile yahagi-admin]
sso_session = yahagi
sso_account_id = 229015218011
sso_role_name = malme-sso-ps-admin
[sso-session yahagi]
sso_start_url = https://d-1.awsapps.com/start/
sso_region = ap-northeast-1
[profile loop-a]
role_arn = arn:aws:iam::1:role/A
source_profile = loop-b
[profile loop-b]
role_arn = arn:aws:iam::1:role/B
source_profile = loop-a
[profile dangling]
role_arn = arn:aws:iam::1:role/D
source_profile = nowhere
";

    const BASE_CREDS: &str =
        "[base]\naws_access_key_id = AKIAEXAMPLEBASE00001\naws_secret_access_key = base/Secret\n";

    fn job(name: &str, def: AwsProfileDef) -> ProfileJob {
        ProfileJob {
            name: name.to_string(),
            def,
            keys: None,
            source_keys: BTreeMap::new(),
            replace: false,
            default_alias: None,
            protected: BTreeSet::new(),
        }
    }

    fn run(path: &Path, jobs: &[ProfileJob]) -> Vec<JobOutcome> {
        ensure_profiles_at(path, jobs).unwrap()
    }

    #[test]
    fn role_and_process_profiles_are_exported_with_their_chain() {
        let admin = profile_def_from_text(CHAIN, "admin").expect("role profile");
        assert_eq!(
            admin.profile.get("mfa_serial").map(String::as_str),
            Some("arn:aws:iam::999999999999:mfa/me")
        );
        assert_eq!(admin.sources.keys().collect::<Vec<_>>(), ["base"]);
        assert!(
            is_static(&admin.sources["base"])
                && !is_sso(&admin)
                && sso_login_profile("admin", &admin).is_none()
        );
        let keys = source_keys_from_text(BASE_CREDS, &admin).expect("source keys");
        assert_eq!(keys["base"].access_key_id, "AKIAEXAMPLEBASE00001");
        assert!(source_keys_from_text("", &admin).is_none());

        let proc_def = profile_def_from_text(CHAIN, "proc").expect("process profile");
        assert!(proc_def.sources.is_empty());
        assert_eq!(
            proc_def
                .profile
                .get("credential_process")
                .map(String::as_str),
            Some("/usr/local/bin/creds --profile x")
        );

        // A role sourcing from an SSO profile: log in through the SSO one.
        let via = profile_def_from_text(CHAIN, "via-sso").expect("role via sso");
        let (login, login_def) = sso_login_profile("via-sso", &via).unwrap();
        assert_eq!(login, "yahagi-admin");
        assert_eq!(
            start_url(login_def).map(String::as_str),
            Some("https://d-1.awsapps.com/start/")
        );

        // Loops and missing sources are not carried.
        assert!(profile_def_from_text(CHAIN, "loop-a").is_none());
        // A source with no config section may be an access-key profile only in `credentials`:
        // carried only when its keys are found there.
        let dangling = profile_def_from_text(CHAIN, "dangling").unwrap();
        assert!(source_keys_from_text(BASE_CREDS, &dangling).is_none());
        // Plain access-key profiles still go the access-key way.
        assert!(profile_def_from_text(CHAIN, "base").is_none());
        // JSON round trip (as the bundle carries it).
        let back: AwsProfileDef =
            serde_json::from_str(&serde_json::to_string(&via).unwrap()).unwrap();
        assert_eq!(back, via);
    }

    #[test]
    fn role_chain_is_written_whole_or_not_at_all() {
        let path = scratch_config("chain");
        let admin = profile_def_from_text(CHAIN, "admin").unwrap();
        // The source's keys are missing: nothing written.
        let out = run(&path, &[job("admin", admin.clone())]);
        assert!(out[0].result.is_err());
        assert!(!path.exists());
        let mut with_keys = job("admin", admin.clone());
        with_keys.source_keys = source_keys_from_text(BASE_CREDS, &admin).unwrap();
        assert_eq!(
            run(&path, &[with_keys.clone()])[0].result,
            Ok(ProfileMerge::Added)
        );
        let config = std::fs::read_to_string(&path).unwrap();
        assert_eq!(profile_def_from_text(&config, "admin"), Some(admin.clone()));
        let creds = std::fs::read_to_string(path.with_file_name("credentials")).unwrap();
        assert_eq!(
            static_keys_from_text(&creds, "base").map(|k| k.access_key_id),
            Some("AKIAEXAMPLEBASE00001".into())
        );
        assert_eq!(
            run(&path, &[with_keys])[0].result,
            Ok(ProfileMerge::Unchanged)
        );

        // SSO source + its session, and a process profile.
        let via = profile_def_from_text(CHAIN, "via-sso").unwrap();
        let proc_def = profile_def_from_text(CHAIN, "proc").unwrap();
        let out = run(
            &path,
            &[job("via-sso", via.clone()), job("proc", proc_def.clone())],
        );
        assert_eq!(
            (&out[0].result, &out[1].result),
            (&Ok(ProfileMerge::Added), &Ok(ProfileMerge::Added))
        );
        let config = std::fs::read_to_string(&path).unwrap();
        assert_eq!(profile_def_from_text(&config, "via-sso"), Some(via));
        assert_eq!(profile_def_from_text(&config, "proc"), Some(proc_def));

        // A chain whose source is not included, or whose values could break out, is refused.
        let mut broken = admin.clone();
        broken.sources.clear();
        assert!(merge_profile_def("", "admin", &broken).is_err());
        let mut evil = admin;
        evil.profile
            .insert("credential_process".into(), "x\n[profile evil]".into());
        assert!(merge_profile_def("", "admin", &evil).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn a_managed_profile_is_rewritten_in_place_and_nothing_else() {
        let path = scratch_config("replace");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = "\
# my notes
[profile other]
region = us-east-1
[profile yahagi-admin] # prod
sso_session = yahagi
sso_account_id = 229015218011
sso_role_name = OldRole
cli_pager =
s3 =
  max_concurrent_requests = 10
[sso-session yahagi]
sso_start_url = https://d-1.awsapps.com/start/
sso_region = ap-northeast-1
sso_registration_scopes = sso:account:access
";
        std::fs::write(&path, original).unwrap();
        // Append-only (not managed here): a conflict, nothing written.
        assert!(matches!(
            run(&path, &[job("yahagi-admin", def())])[0].result,
            Ok(ProfileMerge::Conflict(_))
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        // Managed: rewritten, other keys / comments / sections untouched, backup kept.
        let mut managed = job("yahagi-admin", def());
        managed.replace = true;
        assert_eq!(
            run(&path, &[managed.clone()])[0].result,
            Ok(ProfileMerge::Replaced)
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(profile_def_from_text(&text, "yahagi-admin"), Some(def()));
        assert!(
            text.starts_with(
                "# my notes\n[profile other]\nregion = us-east-1\n[profile yahagi-admin] # prod\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("cli_pager =\ns3 =\n  max_concurrent_requests = 10\n"),
            "{text}"
        );
        assert!(
            !text.contains("OldRole") && !text.contains(SYNC_MARKER),
            "{text}"
        );
        assert_eq!(
            std::fs::read_to_string(path.with_file_name("config.devdy.bak")).unwrap(),
            original
        );
        assert_eq!(
            run(&path, &[managed])[0].result,
            Ok(ProfileMerge::Unchanged)
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn rotated_access_keys_replace_the_managed_ones() {
        let (path, aws) = scratch_aws("rotate");
        let cred_path = aws.join("credentials");
        let old_creds = "[other]\naws_access_key_id = AKIAEXAMPLEOTHER0001\naws_secret_access_key = o\n[malme]\naws_access_key_id = AKIAEXAMPLEOLDKEY001\naws_secret_access_key = old\naws_session_token = stale\n";
        std::fs::write(&cred_path, old_creds).unwrap();
        std::fs::write(&path, "[profile malme]\nregion = ap-northeast-1\n").unwrap();
        let mut rotated = ProfileJob::from(&("malme".to_string(), static_def(), Some(keys())));
        // Not managed here: left alone.
        assert_eq!(
            run(&path, &[rotated.clone()])[0].result,
            Ok(ProfileMerge::Conflict("credentials malme".into()))
        );
        rotated.replace = true;
        assert_eq!(
            run(&path, &[rotated.clone()])[0].result,
            Ok(ProfileMerge::Replaced)
        );
        let creds = std::fs::read_to_string(&cred_path).unwrap();
        assert!(creds.starts_with("[other]\naws_access_key_id = AKIAEXAMPLEOTHER0001\naws_secret_access_key = o\n[malme]\n"));
        assert!(static_keys_from_text(&creds, "malme") == Some(keys()));
        assert!(!creds.contains("stale"));
        assert_eq!(
            std::fs::read_to_string(cred_path.with_file_name("credentials.devdy.bak")).unwrap(),
            old_creds
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&cred_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        // A managed profile that became SSO there: the old keys go (they would win over SSO).
        let mut to_sso = job("malme", def());
        to_sso.replace = true;
        assert_eq!(run(&path, &[to_sso])[0].result, Ok(ProfileMerge::Replaced));
        let creds = std::fs::read_to_string(&cred_path).unwrap();
        assert!(
            !creds.contains("[malme]") && creds.contains("[other]"),
            "{creds}"
        );
        let config = std::fs::read_to_string(&path).unwrap();
        assert_eq!(profile_def_from_text(&config, "malme"), Some(def()));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn a_session_another_profile_uses_is_never_rewritten() {
        let path = scratch_config("shared-session");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = format!(
            "{}[profile someone-else]\nsso_session = yahagi\nsso_account_id = 1\nsso_role_name = R\n",
            SOURCE.replace("https://d-1.awsapps.com/start/", "https://old.awsapps.com/start/")
        );
        std::fs::write(&path, &original).unwrap();
        let mut managed = job("yahagi-admin", def());
        managed.replace = true;
        assert_eq!(
            run(&path, &[managed])[0].result,
            Ok(ProfileMerge::Conflict("sso-session yahagi".into()))
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn rewrite_keeps_everything_but_the_managed_keys() {
        let text = "[a]\nregion = x\n[profile p]\nrole_arn = old\n  continued\nkeep = 1\n; note\n[b]\nk = v";
        let kv = BTreeMap::from([("region".to_string(), "eu".to_string())]);
        let out = rewrite_section(text, "profile", "p", MANAGED_PROFILE_KEYS, Some(&kv)).unwrap();
        assert_eq!(
            out,
            "[a]\nregion = x\n[profile p]\nregion = eu\nkeep = 1\n; note\n[b]\nk = v"
        );
        let removed = rewrite_section(text, "profile", "p", &[], None).unwrap();
        assert_eq!(removed, "[a]\nregion = x\n; note\n[b]\nk = v");
        // Twice in the file: refused.
        assert!(
            rewrite_section("[profile p]\n[profile p]\n", "profile", "p", &[], Some(&kv)).is_err()
        );
    }

    #[test]
    fn default_profile_goes_under_its_alias_unless_it_is_already_this_machines() {
        let path = scratch_config("alias");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "[default]\nregion = us-east-1\n").unwrap();
        let theirs = profile_def_from_text(
            &SOURCE.replace("profile yahagi-admin", "default"),
            "default",
        )
        .expect("default sso");
        // No alias: never written.
        assert!(run(&path, &[job("default", theirs.clone())])[0]
            .result
            .is_err());
        let mut j = job("default", theirs.clone());
        j.default_alias = Some(default_alias_for("Yahagi / Admin"));
        let out = run(&path, &[j.clone()]);
        assert_eq!(
            out[0],
            JobOutcome {
                profile: "devdy-yahagi-admin".into(),
                result: Ok(ProfileMerge::Added)
            }
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("[default]\nregion = us-east-1\n"));
        assert_eq!(
            profile_def_from_text(&text, "devdy-yahagi-admin"),
            Some(theirs.clone())
        );

        // A role sourcing from `default`: the reference follows the alias.
        let role = AwsProfileDef {
            profile: BTreeMap::from([
                ("role_arn".to_string(), "arn:aws:iam::1:role/R".to_string()),
                ("source_profile".to_string(), "default".to_string()),
            ]),
            sso_session: None,
            sources: BTreeMap::from([("default".to_string(), theirs.clone())]),
        };
        let mut r = job("deploy", role);
        r.default_alias = Some("devdy-yahagi-admin".into());
        assert_eq!(run(&path, &[r])[0].result, Ok(ProfileMerge::Added));
        let text = std::fs::read_to_string(&path).unwrap();
        let deploy = profile_def_from_text(&text, "deploy").unwrap();
        assert_eq!(
            deploy.profile.get("source_profile").map(String::as_str),
            Some("devdy-yahagi-admin")
        );

        // This machine's default is exactly theirs: kept as `default`, nothing written.
        let same = SOURCE.replace("profile yahagi-admin", "default");
        std::fs::write(&path, &same).unwrap();
        assert_eq!(
            run(&path, &[j])[0],
            JobOutcome {
                profile: "default".into(),
                result: Ok(ProfileMerge::Unchanged)
            }
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), same);
        assert_eq!(default_alias_for("  "), "devdy-default");
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }
}
