//! Export / import of the whole Devdy configuration as one file, to carry a setup to another
//! machine.
//!
//! The file is JSON (`*.devdy-backup`). It holds the portable app settings, the Skills / Rules
//! library (file contents included) with their groups, MCP servers, VPS servers, account metadata
//! (GitHub, GitLab, AWS, Azure, Cloudflare, Google, Claude), notes / todos and Slack threads (messages and
//! translations; attachments are re-downloaded) and projects with their repos, enabled
//! Skills / Rules / groups / MCP / VPS servers, account links. Sessions and
//! usage history stay on the machine.
//!
//! Secrets (PATs, MCP env/header VALUEs, Google OAuth client + refresh tokens, SSH passphrases and
//! Devdy-managed private key files) are only exported when the user gives a password: they are
//! sealed with XChaCha20-Poly1305 under an Argon2id key derived from it. Without a password the
//! file carries no secret at all and the accounts must be re-authenticated after import.
//!
//! Import merges by name: an item whose name/label exists locally is overwritten with the
//! imported version, a new one is created, and nothing local is ever deleted. Notes and todos
//! match by id, Slack threads by channel + thread ts, projects by path then name (paths under the
//! exporting machine's home are moved under this one's; a missing project folder is created only
//! when the user allows it). Library files replaced by an import are moved to the legacy backups
//! first.

use crate::commands::aws_sso::{AwsStaticKeys, ProfileMerge};
use crate::commands::groups::{set_group_members_inner, GroupKind};
use crate::commands::mcp::McpServer;
use crate::commands::settings::PORTABLE_SETTING_KEYS;
use crate::commands::{mcp, rules, skills, vps_servers};
use crate::db::Db;
use crate::runs::ssh_access::KeyRef;
use crate::secrets::{self, GoogleClientCreds, McpSecrets};
use crate::slack_threads::{store as slack_store, SlackThreadsState};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use dryoc::classic::crypto_aead_xchacha20poly1305_ietf::{
    crypto_aead_xchacha20poly1305_ietf_decrypt, crypto_aead_xchacha20poly1305_ietf_encrypt, Key,
    Nonce,
};
use dryoc::classic::crypto_pwhash::{crypto_pwhash, PasswordHashAlgorithm};
use dryoc::rng::copy_randombytes;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

const FORMAT: &str = "devdy-settings-backup";
const VERSION: u32 = 1;
/// Bound into the AEAD tag so a sealed blob can't be replayed into another format/version.
const AAD: &[u8] = b"devdy-settings-backup:v1";
const KDF_NAME: &str = "argon2id13";
const KDF_OPSLIMIT: u64 = 3;
const KDF_MEMLIMIT: usize = 64 * 1024 * 1024;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const MIN_PASSWORD_LEN: usize = 8;

/// Outcome of upserting one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upsert {
    Created,
    Updated,
    Unchanged,
}

// ---- File format -------------------------------------------------------------

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Bundle {
    pub(crate) format: String,
    pub(crate) version: u32,
    pub(crate) exported_at: String,
    #[serde(default)]
    pub(crate) app_version: String,
    #[serde(default)]
    pub(crate) settings: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) skills: Vec<SkillEntry>,
    #[serde(default)]
    pub(crate) rules: Vec<RuleEntry>,
    #[serde(default)]
    pub(crate) skill_groups: Vec<GroupEntry>,
    #[serde(default)]
    pub(crate) rule_groups: Vec<GroupEntry>,
    #[serde(default)]
    pub(crate) mcp_servers: Vec<McpServer>,
    #[serde(default)]
    pub(crate) vps_servers: Vec<VpsEntry>,
    #[serde(default)]
    pub(crate) github_accounts: Vec<GithubEntry>,
    #[serde(default)]
    pub(crate) gitlab_accounts: Vec<GitlabEntry>,
    #[serde(default)]
    pub(crate) aws_accounts: Vec<AwsEntry>,
    #[serde(default)]
    pub(crate) azure_accounts: Vec<AzureEntry>,
    #[serde(default)]
    pub(crate) cloudflare_accounts: Vec<CloudflareEntry>,
    #[serde(default)]
    pub(crate) google_accounts: Vec<GoogleEntry>,
    #[serde(default)]
    pub(crate) claude_accounts: Vec<ClaudeEntry>,
    #[serde(default)]
    pub(crate) codex_accounts: Vec<CodexEntry>,
    #[serde(default)]
    pub(crate) notes: Vec<NoteEntry>,
    #[serde(default)]
    pub(crate) todos: Vec<TodoEntry>,
    #[serde(default)]
    pub(crate) slack_threads: Vec<SlackThreadEntry>,
    #[serde(default)]
    pub(crate) slack_users: Vec<SlackUserEntry>,
    #[serde(default)]
    pub(crate) slack_channels: Vec<SlackChannelEntry>,
    #[serde(default)]
    pub(crate) slack_accounts: Vec<SlackAccountEntry>,
    #[serde(default)]
    pub(crate) slack_customers: Vec<SlackCustomerEntry>,
    #[serde(default)]
    pub(crate) projects: Vec<ProjectEntry>,
    /// `$HOME` of the exporting machine: project paths under it are moved under this machine's.
    #[serde(default)]
    pub(crate) home_dir: Option<String>,
    #[serde(default)]
    pub(crate) secrets: Option<SealedSecrets>,
}

/// A project with its repos and everything it is linked to. Links travel by NAME / LABEL (ids
/// differ between machines); sessions and usage history stay on the machine.
#[derive(Serialize, Deserialize)]
pub(crate) struct ProjectEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) github_owner: Option<String>,
    #[serde(default)]
    pub(crate) github_repo: Option<String>,
    pub(crate) default_engine: String,
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) position: i64,
    #[serde(default)]
    pub(crate) github_project_board_url: Option<String>,
    #[serde(default)]
    pub(crate) github_project_field_mappings: Option<String>,
    /// GitHub account (label) the enabled board is configured under; older backups
    /// leave it empty and the board lands under the project's default account.
    #[serde(default)]
    pub(crate) github_board_account: Option<String>,
    /// Default GitHub account (label).
    #[serde(default)]
    pub(crate) github_account: Option<String>,
    /// Retired reviewer account of older backups; imported as an enabled account.
    #[serde(default, skip_serializing)]
    pub(crate) github_reviewer_account: Option<String>,
    /// Default GitLab account (label).
    #[serde(default)]
    pub(crate) gitlab_account: Option<String>,
    /// Every GitHub / GitLab account enabled for the project (labels).
    #[serde(default)]
    pub(crate) github_accounts: Vec<String>,
    #[serde(default)]
    pub(crate) gitlab_accounts: Vec<String>,
    /// Every AWS / Azure / Cloudflare account enabled for the project (labels).
    #[serde(default)]
    pub(crate) aws_accounts: Vec<String>,
    #[serde(default)]
    pub(crate) azure_accounts: Vec<String>,
    #[serde(default)]
    pub(crate) cloudflare_accounts: Vec<String>,
    #[serde(default)]
    pub(crate) aws_account: Option<String>,
    #[serde(default)]
    pub(crate) azure_account: Option<String>,
    #[serde(default)]
    pub(crate) cloudflare_account: Option<String>,
    #[serde(default)]
    pub(crate) claude_account: Option<String>,
    /// Default Codex account (label). Omitted when empty, like the fields below, so the device
    /// sync hashes of projects without them stay what older builds recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) codex_account: Option<String>,
    /// Worktree defaults (base branch, setup command run in a new worktree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) worktree_base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) worktree_setup_cmd: Option<String>,
    /// The project's own claude.ai connector levels (no entry = the app-wide level).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) claude_connectors: Vec<ProjectConnectorEntry>,
    /// Written by a build that lists every field: an empty one means "cleared there", not "not
    /// exported" (older exports lack the newer fields, which then keep the local values).
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) complete: bool,
    #[serde(default)]
    pub(crate) repos: Vec<RepoEntry>,
    #[serde(default)]
    pub(crate) skills: Vec<LinkedItem>,
    #[serde(default)]
    pub(crate) rules: Vec<LinkedItem>,
    #[serde(default)]
    pub(crate) skill_groups: Vec<String>,
    #[serde(default)]
    pub(crate) rule_groups: Vec<String>,
    #[serde(default)]
    pub(crate) mcp_servers: Vec<String>,
    #[serde(default)]
    pub(crate) servers: Vec<ProjectServerEntry>,
    /// Device sync only: the source's normalized repo keys (`device_sync::project_match`), so the
    /// puller can match the project by repo. Older bundles lack it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) repo_keys: Vec<String>,
    /// Device sync only, set by the PULLING side's matcher (never trusted from the source): the
    /// local project this entry applies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) local_id: Option<String>,
    /// The source's name before the matcher put the local one in its place (in memory only).
    #[serde(skip)]
    pub(crate) orig_name: Option<String>,
    /// The matcher found no local project for it (in memory only).
    #[serde(skip)]
    pub(crate) unmatched: bool,
    /// Device sync only, set by the PULLING side's matcher: no local project is this one, create
    /// it here (its path moved under this machine's home).
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) create: bool,
    /// The name the matched local project carries once synced (the source's, unless another
    /// local project already has it). In memory only.
    #[serde(skip)]
    pub(crate) sync_name: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A claude.ai connector's level for one project.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub(crate) struct ProjectConnectorEntry {
    /// `mcpsrv_…`, the same on every account and machine.
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) name: String,
    /// `off` / `read` / `full`.
    pub(crate) access: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RepoEntry {
    pub(crate) name: String,
    pub(crate) path: String,
    #[serde(default)]
    pub(crate) github_owner: Option<String>,
    #[serde(default)]
    pub(crate) github_repo: Option<String>,
    #[serde(default)]
    pub(crate) provider: String,
    #[serde(default)]
    pub(crate) gitlab_project_path: Option<String>,
    #[serde(default)]
    pub(crate) gitlab_project_id: Option<i64>,
    pub(crate) created_at: String,
}

/// A skill / rule switched on for the project; `manual = false` when a group brought it in.
#[derive(Serialize, Deserialize)]
pub(crate) struct LinkedItem {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) manual: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ProjectServerEntry {
    /// VPS server label.
    pub(crate) server: String,
    pub(crate) role: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SkillEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) target: String,
    pub(crate) files: Vec<FileEntry>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct FileEntry {
    /// `/`-separated path relative to the skill folder.
    pub(crate) path: String,
    /// Base64 file contents.
    pub(crate) data: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RuleEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) target: String,
    pub(crate) content: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct GroupEntry {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) color: Option<String>,
    /// Member skill / rule NAMES (ids differ between machines).
    #[serde(default)]
    pub(crate) members: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct VpsEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) host: String,
    pub(crate) port: i64,
    pub(crate) username: String,
    pub(crate) auth_method: String,
    /// A user path such as `~/.ssh/id_ed25519`; `None` for a Devdy-managed key.
    #[serde(default)]
    pub(crate) private_key_path: Option<String>,
    /// The key was copied into Devdy's key store; its contents travel in the sealed secrets.
    #[serde(default)]
    pub(crate) managed_key: bool,
    #[serde(default)]
    pub(crate) tags: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct GithubEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) username: Option<String>,
    #[serde(default)]
    pub(crate) scopes: Option<String>,
    /// Project V2 boards configured under the account.
    #[serde(default)]
    pub(crate) boards: Vec<GithubBoardEntry>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct GithubBoardEntry {
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) title: String,
    pub(crate) field_mappings: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct GitlabEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) username: Option<String>,
    #[serde(default)]
    pub(crate) host: Option<String>,
    #[serde(default)]
    pub(crate) email: Option<String>,
    #[serde(default)]
    pub(crate) scopes: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct AwsEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) auth_method: String,
    #[serde(default)]
    pub(crate) account_id: Option<String>,
    #[serde(default)]
    pub(crate) arn: Option<String>,
    pub(crate) region: String,
    #[serde(default)]
    pub(crate) profile_name: Option<String>,
    #[serde(default)]
    pub(crate) tags: Option<String>,
    /// The SSO profile's `~/.aws/config` definition (no credentials), so the
    /// importing machine can recreate it and only needs `aws sso login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) profile_config: Option<crate::commands::aws_sso::AwsProfileDef>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct AzureEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) tenant: Option<String>,
    #[serde(default)]
    pub(crate) subscription_id: Option<String>,
    #[serde(default)]
    pub(crate) subscription_name: Option<String>,
    #[serde(default)]
    pub(crate) tags: Option<String>,
}

/// Cloudflare account metadata only: the wrangler OAuth session (refresh token) lives in the
/// account dir and never leaves the machine; the imported account arrives signed out.
#[derive(Serialize, Deserialize)]
pub(crate) struct CloudflareEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    /// The Cloudflare account the runs target (re-checked against the next sign-in).
    #[serde(default)]
    pub(crate) cf_account_id: Option<String>,
    #[serde(default)]
    pub(crate) cf_account_name: Option<String>,
    #[serde(default)]
    pub(crate) tags: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct GoogleEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) email: Option<String>,
    #[serde(default)]
    pub(crate) scope: Option<String>,
    #[serde(default)]
    pub(crate) is_default: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ClaudeEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    /// The exporting machine's default account: becomes the default here when this
    /// machine has none yet (new account) or when its copy is taken (existing one).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) is_default: bool,
    /// What `claude auth status` reported there; only fills a value this machine has
    /// not detected yet (its own check overwrites it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) api_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) auth_method: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct CodexEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    /// See [`ClaudeEntry::is_default`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) is_default: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub(crate) struct ProjectRef {
    pub(crate) name: String,
    pub(crate) path: String,
    /// Device sync only: the source project's id and normalized repo keys, so the puller can
    /// match it without the Projects category (`device_sync::project_match`). Older bundles
    /// lack them and match by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) repo_keys: Vec<String>,
    /// Device sync only, set by the PULLING side's matcher (never trusted from the source): the
    /// local project it resolved to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) local_id: Option<String>,
    /// Device sync only, set by the PULLING side's matcher: the source project id of a project
    /// this sync creates here (it resolves once that project exists).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) create: Option<String>,
    /// The source's name before the matcher put the local one in its place (in memory only).
    #[serde(skip)]
    pub(crate) orig_name: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct NoteEntry {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) content: String,
    pub(crate) position: i64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    #[serde(default)]
    pub(crate) project: Option<ProjectRef>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct TodoEntry {
    pub(crate) id: String,
    pub(crate) text: String,
    pub(crate) done: bool,
    pub(crate) position: i64,
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) due_date: Option<String>,
    #[serde(default)]
    pub(crate) project: Option<ProjectRef>,
    /// Focus columns (`TODO_FOCUS_COLS`), nulls left out.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub(crate) focus: serde_json::Map<String, serde_json::Value>,
}

/// Focus columns of `todos` (migration 0067) carried by a backup.
const TODO_FOCUS_COLS: [&str; 16] = [
    "due_time",
    "priority",
    "estimate_min",
    "estimate_source",
    "status",
    "snoozed_until",
    "remind_at",
    "source_type",
    "source_ref",
    "source_url",
    "started_at",
    "completed_at",
    "actual_min",
    "ai_plan",
    "ai_analyzed_at",
    "updated_at",
];

/// `json_object(...)` of the Focus columns of todo row `t`.
fn todo_focus_sql() -> String {
    let args: Vec<String> = TODO_FOCUS_COLS
        .iter()
        .map(|c| format!("'{c}', t.{c}"))
        .collect();
    format!("json_object({})", args.join(", "))
}

fn todo_focus_of(json: &str) -> serde_json::Map<String, serde_json::Value> {
    let mut m: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(json).unwrap_or_default();
    m.retain(|_, v| !v.is_null());
    m
}

/// A fetched Slack thread with its messages (original + Vietnamese) and file metadata. File
/// contents are not carried: an imported thread is re-fetched, which downloads them again.
#[derive(Serialize, Deserialize)]
pub(crate) struct SlackThreadEntry {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) title_custom: bool,
    pub(crate) position: i64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    #[serde(default)]
    pub(crate) workspace_domain: Option<String>,
    #[serde(default)]
    pub(crate) team_id: Option<String>,
    #[serde(default)]
    pub(crate) workspace: Option<String>,
    #[serde(default)]
    pub(crate) channel_id: Option<String>,
    #[serde(default)]
    pub(crate) channel: Option<String>,
    #[serde(default)]
    pub(crate) thread_ts: Option<String>,
    #[serde(default)]
    pub(crate) thread_url: Option<String>,
    #[serde(default)]
    pub(crate) fetched_at: Option<String>,
    #[serde(default)]
    pub(crate) reply_count: i64,
    #[serde(default)]
    pub(crate) last_reply_ts: Option<String>,
    #[serde(default)]
    pub(crate) last_seen_ts: Option<String>,
    #[serde(default)]
    pub(crate) search_text: String,
    #[serde(default)]
    pub(crate) legacy: bool,
    #[serde(default)]
    pub(crate) legacy_content: Option<String>,
    #[serde(default)]
    pub(crate) project: Option<ProjectRef>,
    #[serde(default)]
    pub(crate) messages: Vec<SlackMessageEntry>,
    #[serde(default)]
    pub(crate) files: Vec<SlackFileEntry>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SlackMessageEntry {
    pub(crate) ts: String,
    pub(crate) seq: i64,
    #[serde(default)]
    pub(crate) user_id: Option<String>,
    #[serde(default)]
    pub(crate) bot_id: Option<String>,
    #[serde(default)]
    pub(crate) author_name: Option<String>,
    #[serde(default)]
    pub(crate) author_icon_url: Option<String>,
    #[serde(default)]
    pub(crate) subtype: Option<String>,
    pub(crate) text_raw: String,
    #[serde(default)]
    pub(crate) text_vi: Option<String>,
    pub(crate) src_hash: String,
    pub(crate) translate_status: String,
    #[serde(default)]
    pub(crate) edited_ts: Option<String>,
    /// JSON, as stored.
    #[serde(default)]
    pub(crate) reactions: String,
    /// JSON array of the EXPORTED `files[].id`.
    #[serde(default)]
    pub(crate) file_ids: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SlackFileEntry {
    pub(crate) id: String,
    pub(crate) slack_file_id: String,
    #[serde(default)]
    pub(crate) message_ts: Option<String>,
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) mime: Option<String>,
    #[serde(default)]
    pub(crate) filetype: Option<String>,
    #[serde(default)]
    pub(crate) size: i64,
    #[serde(default)]
    pub(crate) remote_updated: Option<i64>,
    #[serde(default)]
    pub(crate) permalink: Option<String>,
    #[serde(default)]
    pub(crate) width: Option<i64>,
    #[serde(default)]
    pub(crate) height: Option<i64>,
}

/// Cached Slack user names, so imported messages show authors before the first re-fetch.
#[derive(Serialize, Deserialize)]
pub(crate) struct SlackUserEntry {
    pub(crate) team_id: String,
    pub(crate) user_id: String,
    #[serde(default)]
    pub(crate) display_name: Option<String>,
    #[serde(default)]
    pub(crate) real_name: Option<String>,
    #[serde(default)]
    pub(crate) avatar_url: Option<String>,
    #[serde(default)]
    pub(crate) is_bot: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SlackChannelEntry {
    pub(crate) team_id: String,
    pub(crate) channel_id: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) kind: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SlackAccountEntry {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) team_id: Option<String>,
    pub(crate) team_name: String,
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) user_name: Option<String>,
    pub(crate) is_bot: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SlackCustomerEntry {
    pub(crate) team_id: String,
    pub(crate) user_id: String,
    /// The project's name (older bundles carry only this).
    #[serde(default)]
    pub(crate) project_name: Option<String>,
    /// The project, matched like a note's / todo's (`device_sync::project_match`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) project: Option<ProjectRef>,
    pub(crate) note: String,
    pub(crate) created_at: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SealedSecrets {
    pub(crate) kdf: String,
    pub(crate) opslimit: u64,
    pub(crate) memlimit: usize,
    pub(crate) salt: String,
    pub(crate) nonce: String,
    pub(crate) ciphertext: String,
}

/// Plaintext of the sealed secrets, keyed by the EXPORTED item ids. No `Debug`: it holds secrets.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SecretPayload {
    #[serde(default)]
    pub(crate) github: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) gitlab: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) mcp: BTreeMap<String, McpSecrets>,
    #[serde(default)]
    pub(crate) servers: BTreeMap<String, ServerSecretEntry>,
    #[serde(default)]
    pub(crate) google_client: Option<GoogleClientCreds>,
    #[serde(default)]
    pub(crate) google_accounts: BTreeMap<String, String>,
    /// Access keys of access-key AWS profiles (from `~/.aws/credentials`), by AWS account id.
    #[serde(default)]
    pub(crate) aws_keys: BTreeMap<String, AwsStaticKeys>,
    /// Access keys of the access-key profiles a role profile sources from
    /// (`source_profile` chain), by AWS account id, then profile name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) aws_source_keys: BTreeMap<String, BTreeMap<String, AwsStaticKeys>>,
    /// The secret notes vault as the Keychain holds it: already sealed under the vault
    /// password, so it needs that password too once imported.
    #[serde(default)]
    pub(crate) secret_vault: Option<crate::secret_vault::VaultData>,
    /// Slack tokens by exported slack_accounts.id.
    #[serde(default)]
    pub(crate) slack: BTreeMap<String, String>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct ServerSecretEntry {
    #[serde(default)]
    pub(crate) passphrase: Option<String>,
    #[serde(default)]
    pub(crate) key_file_name: Option<String>,
    /// Base64 contents of a Devdy-managed private key file.
    #[serde(default)]
    pub(crate) key_data: Option<String>,
}

// ---- Wire types for the UI ---------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupInfo {
    pub exported_at: String,
    pub app_version: String,
    pub has_secrets: bool,
    /// Item count per section (`skills`, `rules`, `githubAccounts`…).
    pub counts: BTreeMap<String, usize>,
}

#[derive(Debug, Serialize, Default, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct Counts {
    pub created: usize,
    pub updated: usize,
    pub unchanged: usize,
}

#[derive(Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub counts: BTreeMap<String, Counts>,
    pub secrets_imported: bool,
    /// Per-item problems; the rest of the import still went through.
    pub warnings: Vec<String>,
}

impl ImportReport {
    pub(crate) fn tally(&mut self, section: &str, outcome: Upsert) {
        let c = self.counts.entry(section.to_string()).or_default();
        match outcome {
            Upsert::Created => c.created += 1,
            Upsert::Updated => c.updated += 1,
            Upsert::Unchanged => c.unchanged += 1,
        }
    }

    pub(crate) fn record(&mut self, section: &str, label: &str, result: Result<Upsert, String>) {
        match result {
            Ok(outcome) => self.tally(section, outcome),
            Err(e) => self.warnings.push(format!("{section} '{label}': {e}")),
        }
    }
}

impl Bundle {
    fn info(&self) -> BackupInfo {
        let counts = [
            ("settings", self.settings.len()),
            ("skills", self.skills.len()),
            ("rules", self.rules.len()),
            ("skillGroups", self.skill_groups.len()),
            ("ruleGroups", self.rule_groups.len()),
            ("mcpServers", self.mcp_servers.len()),
            ("vpsServers", self.vps_servers.len()),
            ("githubAccounts", self.github_accounts.len()),
            ("gitlabAccounts", self.gitlab_accounts.len()),
            ("awsAccounts", self.aws_accounts.len()),
            ("azureAccounts", self.azure_accounts.len()),
            ("cloudflareAccounts", self.cloudflare_accounts.len()),
            ("googleAccounts", self.google_accounts.len()),
            ("claudeAccounts", self.claude_accounts.len()),
            ("codexAccounts", self.codex_accounts.len()),
            ("notes", self.notes.len()),
            ("todos", self.todos.len()),
            ("slackAccounts", self.slack_accounts.len()),
            ("slackThreads", self.slack_threads.len()),
            ("slackCustomers", self.slack_customers.len()),
            ("projects", self.projects.len()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        BackupInfo {
            exported_at: self.exported_at.clone(),
            app_version: self.app_version.clone(),
            has_secrets: self.secrets.is_some(),
            counts,
        }
    }
}

// ---- Crypto ------------------------------------------------------------------

fn derive_key(password: &str, salt: &[u8], opslimit: u64, memlimit: usize) -> Result<Key, String> {
    let mut key: Key = [0u8; 32];
    crypto_pwhash(
        &mut key,
        password.as_bytes(),
        salt,
        opslimit,
        memlimit,
        PasswordHashAlgorithm::Argon2id13,
    )
    .map_err(|_| "Could not derive the encryption key".to_string())?;
    Ok(key)
}

fn seal(payload: &SecretPayload, password: &str) -> Result<SealedSecrets, String> {
    let plain = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let mut salt = [0u8; SALT_LEN];
    copy_randombytes(&mut salt);
    let mut nonce: Nonce = [0u8; NONCE_LEN];
    copy_randombytes(&mut nonce);
    let key = derive_key(password, &salt, KDF_OPSLIMIT, KDF_MEMLIMIT)?;
    let mut cipher = vec![0u8; plain.len() + TAG_LEN];
    crypto_aead_xchacha20poly1305_ietf_encrypt(&mut cipher, &plain, Some(AAD), &nonce, &key)
        .map_err(|_| "Could not encrypt the secrets".to_string())?;
    Ok(SealedSecrets {
        kdf: KDF_NAME.to_string(),
        opslimit: KDF_OPSLIMIT,
        memlimit: KDF_MEMLIMIT,
        salt: B64.encode(salt),
        nonce: B64.encode(nonce),
        ciphertext: B64.encode(cipher),
    })
}

fn open_sealed(sealed: &SealedSecrets, password: &str) -> Result<SecretPayload, String> {
    // The parameters come from the file: bound them so a crafted file can't make us burn
    // gigabytes of RAM or minutes of CPU.
    if sealed.kdf != KDF_NAME
        || !(1..=10).contains(&sealed.opslimit)
        || !(8 * 1024..=1024 * 1024 * 1024).contains(&sealed.memlimit)
    {
        return Err("Unsupported encryption parameters in the backup file".to_string());
    }
    let salt = B64
        .decode(&sealed.salt)
        .map_err(|_| "Corrupted backup file (salt)".to_string())?;
    let nonce: Nonce = B64
        .decode(&sealed.nonce)
        .ok()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(|| "Corrupted backup file (nonce)".to_string())?;
    let cipher = B64
        .decode(&sealed.ciphertext)
        .map_err(|_| "Corrupted backup file (ciphertext)".to_string())?;
    if cipher.len() < TAG_LEN || salt.len() < 8 {
        return Err("Corrupted backup file".to_string());
    }
    let key = derive_key(password, &salt, sealed.opslimit, sealed.memlimit)?;
    let mut plain = vec![0u8; cipher.len() - TAG_LEN];
    crypto_aead_xchacha20poly1305_ietf_decrypt(&mut plain, &cipher, Some(AAD), &nonce, &key)
        .map_err(|_| "Wrong password, or the backup file is corrupted".to_string())?;
    serde_json::from_slice(&plain).map_err(|_| "Corrupted secrets in the backup file".to_string())
}

// ---- Helpers -----------------------------------------------------------------

/// A relative path made only of normal components (no `..`, no root) — so an imported skill can
/// never write outside its own folder.
fn safe_rel_path(raw: &str) -> Option<PathBuf> {
    let path = Path::new(raw);
    if raw.is_empty() || path.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => out.push(part),
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn rel_path_string(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The exported id when it is still free locally, a fresh one otherwise. Keeping ids stable lets
/// a later round-trip (A → B → A) line up with the same rows. `table` is always a literal.
async fn free_id(db: &Db, table: &str, hint: &str) -> String {
    if hint.is_empty() {
        return Uuid::new_v4().to_string();
    }
    let taken = sqlx::query(&format!("SELECT 1 FROM {table} WHERE id = ?"))
        .bind(hint)
        .fetch_optional(db)
        .await
        .map(|r| r.is_some())
        .unwrap_or(true);
    if taken {
        Uuid::new_v4().to_string()
    } else {
        hint.to_string()
    }
}

pub(crate) async fn id_by(
    db: &Db,
    table: &str,
    column: &str,
    value: &str,
) -> Result<Option<String>, String> {
    // Cloudflare labels are unique case- and space-insensitively
    // (`lower(trim(label))` index): match the same way, or an import of "Edge"
    // next to a local "edge" would INSERT into that index and fail.
    let sql = if table == "cloudflare_accounts" && column == "label" {
        format!("SELECT id FROM {table} WHERE lower(trim({column})) = lower(trim(?)) LIMIT 1")
    } else {
        format!("SELECT id FROM {table} WHERE {column} = ? LIMIT 1")
    };
    sqlx::query_scalar::<_, String>(&sql)
        .bind(value)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())
}

/// How an imported item finds its local project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectMatch {
    /// A backup file: same path first, then same name.
    PathThenName,
    /// A device sync: the project the pulling side's matcher resolved (`local_id`, see
    /// `device_sync::project_match`); none resolved → no project.
    Resolved,
}

/// Find the local project an exported note/todo/thread belonged to.
pub(crate) async fn resolve_project(
    db: &Db,
    project: &Option<ProjectRef>,
    how: ProjectMatch,
) -> Option<String> {
    let project = project.as_ref()?;
    if how == ProjectMatch::Resolved {
        let id = project.local_id.as_deref()?;
        return id_by(db, "projects", "id", id).await.ok().flatten();
    }
    if let Ok(Some(id)) = id_by(db, "projects", "path", &project.path).await {
        return Some(id);
    }
    id_by(db, "projects", "name", &project.name)
        .await
        .ok()
        .flatten()
}

fn write_private_file(path: &str, data: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| format!("{path}: {e}"))?;
    file.write_all(data).map_err(|e| format!("{path}: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn read_bundle(path: &str) -> Result<Bundle, String> {
    let raw = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let bundle: Bundle =
        serde_json::from_slice(&raw).map_err(|_| "Not a Devdy settings backup file".to_string())?;
    check_bundle(&bundle)?;
    Ok(bundle)
}

fn check_bundle(bundle: &Bundle) -> Result<(), String> {
    if bundle.format != FORMAT {
        return Err("Not a Devdy settings backup file".to_string());
    }
    if bundle.version > VERSION {
        return Err(format!(
            "This backup was made by a newer Devdy (format v{}); update Devdy first",
            bundle.version
        ));
    }
    Ok(())
}

// ---- Export ------------------------------------------------------------------

/// Which parts of the configuration `collect_sections` gathers. A backup takes everything; a
/// device sync only what the user ticked (so a skipped section never touches the Keychain).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sections {
    pub settings: bool,
    /// Skills, rules and their groups (with the files).
    pub library: bool,
    pub mcp_servers: bool,
    pub vps_servers: bool,
    /// GitHub, GitLab, AWS, Azure, Google (+ OAuth client), Claude.
    pub accounts: bool,
    pub notes: bool,
    pub todos: bool,
    pub slack: bool,
    pub projects: bool,
    /// The secret notes vault (only ever read together with the other secrets).
    pub secret_vault: bool,
    /// Leave out a skill / rule whose files can't be read instead of failing (a device sync
    /// looking at this machine's own copies).
    pub lenient: bool,
    /// With secrets, carry the bytes of a VPS server's own key file (outside Devdy's store) as a
    /// managed key; off: only its path travels.
    pub carry_user_ssh_keys: bool,
}

impl Sections {
    pub const ALL: Sections = Sections {
        settings: true,
        library: true,
        mcp_servers: true,
        vps_servers: true,
        accounts: true,
        notes: true,
        todos: true,
        slack: true,
        projects: true,
        secret_vault: true,
        lenient: false,
        carry_user_ssh_keys: true,
    };
}

/// Account metadata (+ GitHub / GitLab / Google tokens, the Google OAuth client and
/// access-key AWS profiles' keys when `with_secrets`). AWS SSO profiles carry their
/// `~/.aws/config` definition, no token. Claude, Azure and Cloudflare carry metadata only:
/// their logins live in per-account CLI config and never leave the machine.
pub(crate) struct AccountsPart {
    pub github: Vec<GithubEntry>,
    pub gitlab: Vec<GitlabEntry>,
    pub aws: Vec<AwsEntry>,
    pub azure: Vec<AzureEntry>,
    pub cloudflare: Vec<CloudflareEntry>,
    pub google: Vec<GoogleEntry>,
    pub claude: Vec<ClaudeEntry>,
    pub codex: Vec<CodexEntry>,
}

pub(crate) async fn collect_sections(
    app: &AppHandle,
    db: &Db,
    with_secrets: bool,
    sections: Sections,
) -> Result<(Bundle, SecretPayload), String> {
    let app_data = app.path().app_data_dir().ok();
    let version = app.package_info().version.to_string();
    collect_sections_in(db, app_data.as_deref(), &version, with_secrets, sections).await
}

/// [`collect_sections`] without the app: `app_data` locates Devdy-managed VPS keys. Secrets
/// (Keychain) are only read `with_secrets`.
pub(crate) async fn collect_sections_in(
    db: &Db,
    app_data: Option<&Path>,
    app_version: &str,
    with_secrets: bool,
    sections: Sections,
) -> Result<(Bundle, SecretPayload), String> {
    let mut secret = SecretPayload::default();
    let err = |e: sqlx::Error| e.to_string();
    let mut bundle = Bundle {
        format: FORMAT.to_string(),
        version: VERSION,
        exported_at: chrono::Utc::now().to_rfc3339(),
        app_version: app_version.to_string(),
        home_dir: std::env::var("HOME").ok().filter(|h| !h.is_empty()),
        ..Default::default()
    };

    if sections.settings {
        for row in sqlx::query("SELECT key, value FROM settings")
            .fetch_all(db)
            .await
            .map_err(err)?
        {
            let key: String = row.get("key");
            if PORTABLE_SETTING_KEYS.contains(&key.as_str()) {
                bundle.settings.insert(key, row.get("value"));
            }
        }
    }

    if sections.library {
        let (skills, rules, skill_groups, rule_groups) =
            collect_library(db, sections.lenient, None).await?;
        bundle.skills = skills;
        bundle.rules = rules;
        bundle.skill_groups = skill_groups;
        bundle.rule_groups = rule_groups;
    }

    if sections.mcp_servers {
        for id in sqlx::query_scalar::<_, String>("SELECT id FROM mcp_servers ORDER BY name")
            .fetch_all(db)
            .await
            .map_err(err)?
        {
            let server = mcp::get_mcp_server_inner(db, &id).await?;
            if with_secrets {
                let s = secrets::get_mcp_secrets(&id);
                if !s.env.is_empty() || !s.headers.is_empty() {
                    secret.mcp.insert(id, s);
                }
            }
            bundle.mcp_servers.push(server);
        }
    }

    if sections.vps_servers {
        bundle.vps_servers = collect_vps(
            app_data,
            db,
            with_secrets && sections.carry_user_ssh_keys,
            with_secrets,
            &mut secret,
        )
        .await?;
    }

    if sections.accounts {
        let accounts = collect_accounts(db, with_secrets, &mut secret).await?;
        bundle.github_accounts = accounts.github;
        bundle.gitlab_accounts = accounts.gitlab;
        bundle.aws_accounts = accounts.aws;
        bundle.azure_accounts = accounts.azure;
        bundle.cloudflare_accounts = accounts.cloudflare;
        bundle.google_accounts = accounts.google;
        bundle.claude_accounts = accounts.claude;
        bundle.codex_accounts = accounts.codex;
    }
    if with_secrets && sections.secret_vault {
        secret.secret_vault = secrets::with_vault(false, |v| Ok(v.clone()))
            .ok()
            .filter(|v| v.header.is_some() || !v.old_headers.is_empty());
    }

    if sections.notes {
        bundle.notes = collect_notes(db, None).await?;
    }
    if sections.todos {
        bundle.todos = collect_todos(db, None).await?;
    }
    if sections.slack {
        let (threads, users, channels) = collect_slack(db, None).await?;
        bundle.slack_threads = threads;
        bundle.slack_users = users;
        bundle.slack_channels = channels;
        bundle.slack_accounts = collect_slack_accounts(db, with_secrets, &mut secret).await?;
        bundle.slack_customers = collect_slack_customers(db).await?;
    }
    if sections.projects {
        bundle.projects = collect_projects(db).await?;
    }
    Ok((bundle, secret))
}

#[allow(clippy::type_complexity)]
/// `only`: just the skill / rule of that name (groups are always all).
pub(crate) async fn collect_library(
    db: &Db,
    lenient: bool,
    only: Option<&str>,
) -> Result<
    (
        Vec<SkillEntry>,
        Vec<RuleEntry>,
        Vec<GroupEntry>,
        Vec<GroupEntry>,
    ),
    String,
> {
    let err = |e: sqlx::Error| e.to_string();
    let mut skill_entries = Vec::new();
    for row in
        sqlx::query("SELECT id, name, description, target, source_path FROM skills WHERE (? IS NULL OR name = ?) ORDER BY name")
            .bind(only)
            .bind(only)
            .fetch_all(db)
            .await
            .map_err(err)?
    {
        let source: String = row.get("source_path");
        let tree = match skills::read_skill_tree(Path::new(&source)) {
            Ok(tree) => tree,
            Err(_) if lenient => continue,
            Err(e) => return Err(e),
        };
        let files = tree
            .into_iter()
            .map(|(rel, data)| FileEntry {
                path: rel_path_string(&rel),
                data: B64.encode(data),
            })
            .collect();
        skill_entries.push(SkillEntry {
            id: row.get("id"),
            name: row.get("name"),
            description: row.get("description"),
            target: row.get("target"),
            files,
        });
    }

    let mut rule_entries = Vec::new();
    for row in
        sqlx::query("SELECT id, name, description, target, source_path FROM rules WHERE (? IS NULL OR name = ?) ORDER BY name")
            .bind(only)
            .bind(only)
            .fetch_all(db)
            .await
            .map_err(err)?
    {
        let source: String = row.get("source_path");
        let name: String = row.get("name");
        let content = match std::fs::read_to_string(&source) {
            Ok(c) => c,
            Err(_) if lenient => continue,
            Err(e) => return Err(format!("rule '{name}': {e}")),
        };
        rule_entries.push(RuleEntry {
            id: row.get("id"),
            name,
            description: row.get("description"),
            target: row.get("target"),
            content,
        });
    }

    let skill_groups = collect_groups(
        db,
        "skill_groups",
        "skill_group_members",
        "skill_id",
        "skills",
    )
    .await?;
    let rule_groups =
        collect_groups(db, "rule_groups", "rule_group_members", "rule_id", "rules").await?;
    Ok((skill_entries, rule_entries, skill_groups, rule_groups))
}

/// `carry_user_keys`: read the user's own key files (with secrets only) to carry as managed keys.
async fn collect_vps(
    app_data: Option<&Path>,
    db: &Db,
    carry_user_keys: bool,
    with_secrets: bool,
    secret: &mut SecretPayload,
) -> Result<Vec<VpsEntry>, String> {
    let err = |e: sqlx::Error| e.to_string();
    let mut vps_entries = Vec::new();
    for row in sqlx::query(
        "SELECT id, label, host, port, username, auth_method, private_key_path, tags, key_storage \
         FROM servers ORDER BY label",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    {
        let id: String = row.get("id");
        let key_path: Option<String> = row.get("private_key_path");
        let auth_method: String = row.get("auth_method");
        let storage: Option<String> = row.get("key_storage");
        let in_keychain = storage.as_deref() == Some("keychain");
        // A key file an older Devdy copied into its key store and the startup migration has
        // not moved into the Keychain yet travels like a Keychain key.
        let managed_file = key_path
            .as_deref()
            .filter(|_| !in_keychain)
            .filter(|p| app_data.is_some_and(|dir| vps_servers::is_managed_key_path_in(dir, p)));
        let managed = in_keychain || managed_file.is_some();

        // The user's own key file (not in Devdy's store): when exporting with secrets and the
        // file is readable, carry its bytes as a managed key, so the importing machine keeps it
        // in its Keychain without needing the same path. If not readable, the path goes as-is
        // (the recipient may still have a key there).
        let user_key_data: Option<(Vec<u8>, String)> =
            if carry_user_keys && with_secrets && !managed && auth_method == "key" {
                key_path.as_deref().and_then(|p| {
                    std::fs::read(p).ok().map(|data| {
                        let file = Path::new(p)
                            .file_name()
                            .and_then(|f| f.to_str())
                            .unwrap_or("id_key")
                            .to_string();
                        (data, file)
                    })
                })
            } else {
                None
            };
        // Effective managed flag for the export entry.
        let effective_managed = managed || user_key_data.is_some();
        if with_secrets {
            let stored = secrets::get_server_secret(&id);
            let mut entry = ServerSecretEntry {
                passphrase: stored.passphrase,
                ..Default::default()
            };
            if in_keychain {
                if let Some(key) = stored.key {
                    entry.key_file_name = Some(key.file_name);
                    entry.key_data = Some(key.data_b64);
                }
            } else if let Some(path) = managed_file {
                if let Ok(data) = std::fs::read(path) {
                    // Strip the "<uuid>-" prefix Devdy adds when it copies a key in.
                    let file = Path::new(path)
                        .file_name()
                        .map(|f| f.to_string_lossy().into_owned());
                    entry.key_file_name = file.map(|f| {
                        f.get(37..)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(f.as_str())
                            .to_string()
                    });
                    entry.key_data = Some(B64.encode(data));
                }
            } else if let Some((data, file)) = &user_key_data {
                entry.key_file_name = Some(file.clone());
                entry.key_data = Some(B64.encode(data));
            }
            if entry.passphrase.is_some() || entry.key_data.is_some() {
                secret.servers.insert(id.clone(), entry);
            }
        }
        vps_entries.push(VpsEntry {
            id,
            label: row.get("label"),
            host: row.get("host"),
            port: row.get("port"),
            username: row.get("username"),
            auth_method,
            private_key_path: if effective_managed { None } else { key_path },
            managed_key: effective_managed,
            tags: row.get("tags"),
        });
    }
    Ok(vps_entries)
}

pub(crate) async fn collect_accounts(
    db: &Db,
    with_secrets: bool,
    secret: &mut SecretPayload,
) -> Result<AccountsPart, String> {
    let err = |e: sqlx::Error| e.to_string();
    let mut github_accounts = Vec::new();
    for row in sqlx::query("SELECT id, label, username, scopes FROM github_accounts ORDER BY label")
        .fetch_all(db)
        .await
        .map_err(err)?
    {
        let id: String = row.get("id");
        if with_secrets {
            if let Ok(pat) = secrets::get_account_pat(&id) {
                secret.github.insert(id.clone(), pat);
            }
        }
        let boards = sqlx::query(
            "SELECT url, title, field_mappings FROM github_boards WHERE account_id = ? ORDER BY url",
        )
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(err)?
        .iter()
        .map(|b| GithubBoardEntry {
            url: b.get("url"),
            title: b.get("title"),
            field_mappings: b.get("field_mappings"),
        })
        .collect();
        github_accounts.push(GithubEntry {
            id,
            label: row.get("label"),
            username: row.get("username"),
            scopes: row.get("scopes"),
            boards,
        });
    }

    let mut gitlab_accounts = Vec::new();
    for row in sqlx::query(
        "SELECT id, label, username, host, email, scopes FROM gitlab_accounts ORDER BY label",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    {
        let id: String = row.get("id");
        if with_secrets {
            if let Ok(pat) = secrets::get_gitlab_account_pat(&id) {
                secret.gitlab.insert(id.clone(), pat);
            }
        }
        gitlab_accounts.push(GitlabEntry {
            id,
            label: row.get("label"),
            username: row.get("username"),
            host: row.get("host"),
            email: row.get("email"),
            scopes: row.get("scopes"),
        });
    }

    let aws_accounts = sqlx::query(
        "SELECT id, label, auth_method, account_id, arn, region, profile_name, tags FROM aws_accounts ORDER BY label",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    .iter()
    .map(|row| AwsEntry {
        id: row.get("id"),
        label: row.get("label"),
        auth_method: row.get("auth_method"),
        account_id: row.get("account_id"),
        arn: row.get("arn"),
        region: row.get("region"),
        profile_name: row.get("profile_name"),
        tags: row.get("tags"),
        profile_config: None,
    })
    .map(|mut entry: AwsEntry| {
        if entry.auth_method != "profile" {
            return entry;
        }
        let Some(name) = entry.profile_name.clone() else {
            return entry;
        };
        entry.profile_config = crate::commands::aws_sso::read_profile_def(&name);
        // Another machine's `default` profile kept here under a Devdy name travels as
        // `default` again (the name here is a local detail; see `ProfileJob::default_alias`).
        let alias = crate::commands::aws_sso::default_alias_for(&entry.label);
        if name == alias {
            entry.profile_name = Some("default".to_string());
        }
        // A role profile sourcing from access-key profiles needs their keys too:
        // only in the sealed payload, so without secrets it is not carried (the
        // importing machine says so).
        if let Some(mut def) = entry.profile_config.take() {
            if def.sources.values().any(crate::commands::aws_sso::is_static) {
                match crate::commands::aws_sso::read_source_keys(&def).filter(|_| with_secrets) {
                    Some(mut keys) => {
                        if let Some(k) = keys.remove(&alias) {
                            keys.insert("default".to_string(), k);
                        }
                        secret.aws_source_keys.insert(entry.id.clone(), keys);
                    }
                    None => return entry,
                }
            }
            crate::commands::aws_sso::unalias_def(&mut def, &alias);
            entry.profile_config = Some(def);
            return entry;
        }
        // Access-key profile: its keys go only into the sealed payload, so only
        // when secrets are exported at all.
        if with_secrets {
            if let Some((def, keys)) = crate::commands::aws_sso::read_static_profile(&name) {
                entry.profile_config = Some(def);
                secret.aws_keys.insert(entry.id.clone(), keys);
            }
        }
        entry
    })
    .collect();

    let azure_accounts = sqlx::query(
        "SELECT id, label, tenant, subscription_id, subscription_name, tags FROM azure_accounts ORDER BY label",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    .iter()
    .map(|row| AzureEntry {
        id: row.get("id"),
        label: row.get("label"),
        tenant: row.get("tenant"),
        subscription_id: row.get("subscription_id"),
        subscription_name: row.get("subscription_name"),
        tags: row.get("tags"),
    })
    .collect();

    // Never the account dir (refresh token), nor the signed-in user / scopes / validation
    // state: those belong to this machine's session.
    let cloudflare_accounts = sqlx::query(
        "SELECT id, label, cf_account_id, cf_account_name, tags FROM cloudflare_accounts ORDER BY label",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    .iter()
    .map(|row| CloudflareEntry {
        id: row.get("id"),
        label: row.get("label"),
        cf_account_id: row.get("cf_account_id"),
        cf_account_name: row.get("cf_account_name"),
        tags: row.get("tags"),
    })
    .collect();

    let mut google_accounts = Vec::new();
    for row in sqlx::query(
        "SELECT id, label, email, scope, is_default FROM google_accounts ORDER BY label",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    {
        let id: String = row.get("id");
        if with_secrets {
            if let Some(token) = secrets::get_google_account_token(&id) {
                secret.google_accounts.insert(id.clone(), token);
            }
        }
        google_accounts.push(GoogleEntry {
            id,
            label: row.get("label"),
            email: row.get("email"),
            scope: row.get("scope"),
            is_default: row.get::<i64, _>("is_default") != 0,
        });
    }
    if with_secrets {
        secret.google_client = secrets::get_google_client();
    }

    let claude_accounts = sqlx::query(
        "SELECT id, label, is_default, api_provider, auth_method FROM claude_accounts ORDER BY label",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    .iter()
    .map(|row| ClaudeEntry {
        id: row.get("id"),
        label: row.get("label"),
        is_default: row.get::<i64, _>("is_default") != 0,
        api_provider: row.get("api_provider"),
        auth_method: row.get("auth_method"),
    })
    .collect();
    let codex_accounts =
        sqlx::query("SELECT id, label, is_default FROM codex_accounts ORDER BY label")
            .fetch_all(db)
            .await
            .map_err(err)?
            .iter()
            .map(|row| CodexEntry {
                id: row.get("id"),
                label: row.get("label"),
                is_default: row.get::<i64, _>("is_default") != 0,
            })
            .collect();
    Ok(AccountsPart {
        github: github_accounts,
        gitlab: gitlab_accounts,
        aws: aws_accounts,
        azure: azure_accounts,
        cloudflare: cloudflare_accounts,
        google: google_accounts,
        claude: claude_accounts,
        codex: codex_accounts,
    })
}

fn project_of(row: &sqlx::sqlite::SqliteRow) -> Option<ProjectRef> {
    let name: Option<String> = row.get("project_name");
    let path: Option<String> = row.get("project_path");
    Some(ProjectRef {
        name: name?,
        path: path?,
        ..Default::default()
    })
}

/// Every note, or only note `only`.
pub(crate) async fn collect_notes(db: &Db, only: Option<&str>) -> Result<Vec<NoteEntry>, String> {
    Ok(sqlx::query(
        "SELECT n.id, n.title, n.content, n.position, n.created_at, n.updated_at, \
                p.name AS project_name, p.path AS project_path \
         FROM notes n LEFT JOIN projects p ON p.id = n.project_id \
         WHERE (? IS NULL OR n.id = ?) ORDER BY n.position",
    )
    .bind(only)
    .bind(only)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?
    .iter()
    .map(|row| NoteEntry {
        id: row.get("id"),
        title: row.get("title"),
        content: row.get("content"),
        position: row.get("position"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
        project: project_of(row),
    })
    .collect())
}

/// Every todo, or only todo `only`.
pub(crate) async fn collect_todos(db: &Db, only: Option<&str>) -> Result<Vec<TodoEntry>, String> {
    Ok(sqlx::query(&format!(
        "SELECT t.id, t.text, t.done, t.position, t.created_at, t.due_date, \
                {} AS focus_json, p.name AS project_name, p.path AS project_path \
         FROM todos t LEFT JOIN projects p ON p.id = t.project_id \
         WHERE (? IS NULL OR t.id = ?) ORDER BY t.position",
        todo_focus_sql()
    ))
    .bind(only)
    .bind(only)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?
    .iter()
    .map(|row| TodoEntry {
        id: row.get("id"),
        text: row.get("text"),
        done: row.get::<i64, _>("done") != 0,
        position: row.get("position"),
        created_at: row.get("created_at"),
        due_date: row.get("due_date"),
        project: project_of(row),
        focus: todo_focus_of(row.get("focus_json")),
    })
    .collect())
}

pub(crate) async fn collect_projects(db: &Db) -> Result<Vec<ProjectEntry>, String> {
    let err = |e: sqlx::Error| e.to_string();
    let mut out = Vec::new();
    for row in sqlx::query(
        "SELECT p.id, p.name, p.path, p.github_owner, p.github_repo, p.default_engine, p.created_at, \
                p.position, b.url AS github_project_board_url, b.field_mappings AS github_project_field_mappings, \
                bgh.label AS github_board_account, gh.label AS github_account, gl.label AS gitlab_account, aws.label AS aws_account, az.label AS azure_account, \
                cf.label AS cloudflare_account, cl.label AS claude_account, cx.label AS codex_account, \
                p.worktree_base_branch, p.worktree_setup_cmd \
         FROM projects p \
         LEFT JOIN github_boards b ON b.id = p.github_board_id \
         LEFT JOIN github_accounts bgh ON bgh.id = b.account_id \
         LEFT JOIN github_accounts gh ON gh.id = p.github_account_id \
         LEFT JOIN gitlab_accounts gl ON gl.id = p.gitlab_account_id \
         LEFT JOIN aws_accounts aws ON aws.id = p.aws_account_id \
         LEFT JOIN azure_accounts az ON az.id = p.azure_account_id \
         LEFT JOIN cloudflare_accounts cf ON cf.id = p.cloudflare_account_id \
         LEFT JOIN claude_accounts cl ON cl.id = p.claude_account_id \
         LEFT JOIN codex_accounts cx ON cx.id = p.codex_account_id \
         ORDER BY p.position, p.name",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    {
        let id: String = row.get("id");
        let repos = sqlx::query(
            "SELECT name, path, github_owner, github_repo, provider, gitlab_project_path, \
                    gitlab_project_id, created_at FROM repos WHERE project_id = ? ORDER BY created_at",
        )
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(err)?
        .iter()
        .map(|r| RepoEntry {
            name: r.get("name"),
            path: r.get("path"),
            github_owner: r.get("github_owner"),
            github_repo: r.get("github_repo"),
            provider: r.get("provider"),
            gitlab_project_path: r.get("gitlab_project_path"),
            gitlab_project_id: r.get("gitlab_project_id"),
            created_at: r.get("created_at"),
        })
        .collect();
        let linked = |sql: &'static str| {
            let id = id.clone();
            async move {
                sqlx::query(sql)
                    .bind(&id)
                    .fetch_all(db)
                    .await
                    .map(|rows| {
                        rows.iter()
                            .map(|r| LinkedItem {
                                name: r.get("name"),
                                manual: r.get::<i64, _>("manual") != 0,
                            })
                            .collect::<Vec<_>>()
                    })
                    .map_err(|e| e.to_string())
            }
        };
        let skills = linked(
            "SELECT s.name, ps.manual FROM project_skills ps JOIN skills s ON s.id = ps.skill_id \
             WHERE ps.project_id = ? ORDER BY s.name",
        )
        .await?;
        let rules = linked(
            "SELECT r.name, pr.manual FROM project_rules pr JOIN rules r ON r.id = pr.rule_id \
             WHERE pr.project_id = ? ORDER BY r.name",
        )
        .await?;
        let names = |sql: &'static str| {
            let id = id.clone();
            async move {
                sqlx::query_scalar::<_, String>(sql)
                    .bind(&id)
                    .fetch_all(db)
                    .await
                    .map_err(|e| e.to_string())
            }
        };
        let skill_groups = names(
            "SELECT g.name FROM project_skill_groups pg JOIN skill_groups g ON g.id = pg.group_id \
             WHERE pg.project_id = ? ORDER BY g.name",
        )
        .await?;
        let rule_groups = names(
            "SELECT g.name FROM project_rule_groups pg JOIN rule_groups g ON g.id = pg.group_id \
             WHERE pg.project_id = ? ORDER BY g.name",
        )
        .await?;
        let mcp_servers = names(
            "SELECT m.name FROM project_mcp_servers pm JOIN mcp_servers m ON m.id = pm.server_id \
             WHERE pm.project_id = ? ORDER BY m.name",
        )
        .await?;
        let github_accounts = names(
            "SELECT a.label FROM project_github_accounts pa JOIN github_accounts a ON a.id = pa.account_id \
             WHERE pa.project_id = ? ORDER BY a.label",
        )
        .await?;
        let gitlab_accounts = names(
            "SELECT a.label FROM project_gitlab_accounts pa JOIN gitlab_accounts a ON a.id = pa.account_id \
             WHERE pa.project_id = ? ORDER BY a.label",
        )
        .await?;
        let aws_accounts = names(
            "SELECT a.label FROM project_aws_accounts pa JOIN aws_accounts a ON a.id = pa.account_id \
             WHERE pa.project_id = ? ORDER BY a.label",
        )
        .await?;
        let azure_accounts = names(
            "SELECT a.label FROM project_azure_accounts pa JOIN azure_accounts a ON a.id = pa.account_id \
             WHERE pa.project_id = ? ORDER BY a.label",
        )
        .await?;
        let cloudflare_accounts = names(
            "SELECT a.label FROM project_cloudflare_accounts pa JOIN cloudflare_accounts a ON a.id = pa.account_id \
             WHERE pa.project_id = ? ORDER BY a.label",
        )
        .await?;
        let servers = sqlx::query(
            "SELECT s.label, ps.role FROM project_servers ps JOIN servers s ON s.id = ps.server_id \
             WHERE ps.project_id = ? ORDER BY ps.role, s.label",
        )
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(err)?
        .iter()
        .map(|r| ProjectServerEntry {
            server: r.get("label"),
            role: r.get("role"),
        })
        .collect();
        let claude_connectors = sqlx::query(
            "SELECT pc.connector_id, c.name, pc.access FROM project_claude_connectors pc \
             JOIN claude_connectors c ON c.id = pc.connector_id \
             WHERE pc.project_id = ? ORDER BY pc.connector_id",
        )
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(err)?
        .iter()
        .map(|r| ProjectConnectorEntry {
            id: r.get("connector_id"),
            name: r.get("name"),
            access: r.get("access"),
        })
        .collect();
        out.push(ProjectEntry {
            id,
            name: row.get("name"),
            path: row.get("path"),
            github_owner: row.get("github_owner"),
            github_repo: row.get("github_repo"),
            default_engine: row.get("default_engine"),
            created_at: row.get("created_at"),
            position: row.get("position"),
            github_project_board_url: row.get("github_project_board_url"),
            github_project_field_mappings: row.get("github_project_field_mappings"),
            github_board_account: row.get("github_board_account"),
            github_account: row.get("github_account"),
            github_reviewer_account: None,
            gitlab_account: row.get("gitlab_account"),
            github_accounts,
            gitlab_accounts,
            aws_accounts,
            azure_accounts,
            cloudflare_accounts,
            aws_account: row.get("aws_account"),
            azure_account: row.get("azure_account"),
            cloudflare_account: row.get("cloudflare_account"),
            claude_account: row.get("claude_account"),
            codex_account: row.get("codex_account"),
            worktree_base_branch: row.get("worktree_base_branch"),
            worktree_setup_cmd: row.get("worktree_setup_cmd"),
            claude_connectors,
            complete: true,
            repos,
            skills,
            rules,
            skill_groups,
            rule_groups,
            mcp_servers,
            servers,
            repo_keys: Vec::new(),
            local_id: None,
            orig_name: None,
            unmatched: false,
            create: false,
            sync_name: None,
        });
    }
    Ok(out)
}

/// Every Slack thread (or only thread id `only`) with the user / channel caches.
pub(crate) async fn collect_slack(
    db: &Db,
    only: Option<&str>,
) -> Result<
    (
        Vec<SlackThreadEntry>,
        Vec<SlackUserEntry>,
        Vec<SlackChannelEntry>,
    ),
    String,
> {
    let err = |e: sqlx::Error| e.to_string();
    let mut threads = Vec::new();
    for row in sqlx::query(
        "SELECT t.id, t.title, t.title_custom, t.position, t.created_at, t.updated_at, \
                t.workspace_domain, t.team_id, t.workspace, t.channel_id, t.channel, t.thread_ts, \
                t.thread_url, t.fetched_at, t.reply_count, t.last_reply_ts, t.last_seen_ts, \
                t.search_text, t.legacy, t.legacy_content, \
                p.name AS project_name, p.path AS project_path \
         FROM slack_threads t LEFT JOIN projects p ON p.id = t.project_id \
         WHERE (? IS NULL OR t.id = ?) ORDER BY t.position",
    )
    .bind(only)
    .bind(only)
    .fetch_all(db)
    .await
    .map_err(err)?
    {
        let id: String = row.get("id");
        let messages = sqlx::query(
            "SELECT ts, seq, user_id, bot_id, author_name, author_icon_url, subtype, text_raw, \
                    text_vi, src_hash, translate_status, edited_ts, reactions, file_ids \
             FROM slack_messages WHERE thread_id = ? ORDER BY seq",
        )
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(err)?
        .iter()
        .map(|m| SlackMessageEntry {
            ts: m.get("ts"),
            seq: m.get("seq"),
            user_id: m.get("user_id"),
            bot_id: m.get("bot_id"),
            author_name: m.get("author_name"),
            author_icon_url: m.get("author_icon_url"),
            subtype: m.get("subtype"),
            text_raw: m.get("text_raw"),
            text_vi: m.get("text_vi"),
            src_hash: m.get("src_hash"),
            translate_status: m.get("translate_status"),
            edited_ts: m.get("edited_ts"),
            reactions: m.get("reactions"),
            file_ids: m.get("file_ids"),
        })
        .collect();
        // Legacy zip files (no Slack file id) can't be fetched again, so they are left out.
        let files = sqlx::query(
            "SELECT id, slack_file_id, message_ts, name, title, mime, filetype, size, \
                    remote_updated, permalink, width, height \
             FROM slack_files WHERE thread_id = ? AND slack_file_id IS NOT NULL ORDER BY created_at",
        )
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(err)?
        .iter()
        .map(|f| SlackFileEntry {
            id: f.get("id"),
            slack_file_id: f.get("slack_file_id"),
            message_ts: f.get("message_ts"),
            name: f.get("name"),
            title: f.get("title"),
            mime: f.get("mime"),
            filetype: f.get("filetype"),
            size: f.get("size"),
            remote_updated: f.get("remote_updated"),
            permalink: f.get("permalink"),
            width: f.get("width"),
            height: f.get("height"),
        })
        .collect();
        let name: Option<String> = row.get("project_name");
        let path: Option<String> = row.get("project_path");
        threads.push(SlackThreadEntry {
            id,
            title: row.get("title"),
            title_custom: row.get::<i64, _>("title_custom") != 0,
            position: row.get("position"),
            created_at: row.get("created_at"),
            updated_at: row.get("updated_at"),
            workspace_domain: row.get("workspace_domain"),
            team_id: row.get("team_id"),
            workspace: row.get("workspace"),
            channel_id: row.get("channel_id"),
            channel: row.get("channel"),
            thread_ts: row.get("thread_ts"),
            thread_url: row.get("thread_url"),
            fetched_at: row.get("fetched_at"),
            reply_count: row.get("reply_count"),
            last_reply_ts: row.get("last_reply_ts"),
            last_seen_ts: row.get("last_seen_ts"),
            search_text: row.get("search_text"),
            legacy: row.get::<i64, _>("legacy") != 0,
            legacy_content: row.get("legacy_content"),
            project: name.zip(path).map(|(name, path)| ProjectRef {
                name,
                path,
                ..Default::default()
            }),
            messages,
            files,
        });
    }

    let users = sqlx::query(
        "SELECT team_id, user_id, display_name, real_name, avatar_url, is_bot FROM slack_users \
         ORDER BY team_id, user_id",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    .iter()
    .map(|row| SlackUserEntry {
        team_id: row.get("team_id"),
        user_id: row.get("user_id"),
        display_name: row.get("display_name"),
        real_name: row.get("real_name"),
        avatar_url: row.get("avatar_url"),
        is_bot: row.get::<i64, _>("is_bot") != 0,
    })
    .collect();
    let channels = sqlx::query(
        "SELECT team_id, channel_id, name, kind FROM slack_channels ORDER BY team_id, channel_id",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    .iter()
    .map(|row| SlackChannelEntry {
        team_id: row.get("team_id"),
        channel_id: row.get("channel_id"),
        name: row.get("name"),
        kind: row.get("kind"),
    })
    .collect();
    Ok((threads, users, channels))
}

/// Slack accounts and their tokens (when `with_secrets`).
pub(crate) async fn collect_slack_accounts(
    db: &Db,
    with_secrets: bool,
    secret: &mut SecretPayload,
) -> Result<Vec<SlackAccountEntry>, String> {
    let err = |e: sqlx::Error| e.to_string();
    let tokens = if with_secrets {
        crate::secrets::slack_tokens().ok().unwrap_or_default()
    } else {
        Default::default()
    };
    let mut accounts = Vec::new();
    for row in sqlx::query(
        "SELECT id, team_id, team_name, host, user_name, is_bot \
         FROM slack_accounts ORDER BY created_at ASC, id ASC",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    {
        let id: String = row.get("id");
        if let Some(tok) = tokens.get(&id) {
            secret.slack.insert(id.clone(), tok.clone());
        }
        accounts.push(SlackAccountEntry {
            id,
            team_id: row.get("team_id"),
            team_name: row.get("team_name"),
            host: row.get("host"),
            user_name: row.get("user_name"),
            is_bot: row.get::<i64, _>("is_bot") != 0,
        });
    }
    Ok(accounts)
}

pub(crate) async fn collect_slack_customers(db: &Db) -> Result<Vec<SlackCustomerEntry>, String> {
    let err = |e: sqlx::Error| e.to_string();
    Ok(sqlx::query(
        "SELECT c.team_id, c.user_id, c.note, c.created_at, p.name AS project_name, p.path AS project_path \
         FROM slack_customers c LEFT JOIN projects p ON p.id = c.project_id \
         ORDER BY c.team_id, c.user_id",
    )
    .fetch_all(db)
    .await
    .map_err(err)?
    .iter()
    .map(|row| SlackCustomerEntry {
        team_id: row.get("team_id"),
        user_id: row.get("user_id"),
        project_name: row.get("project_name"),
        project: project_of(row),
        note: row.get("note"),
        created_at: row.get("created_at"),
    })
    .collect())
}

pub(crate) async fn import_slack_account(
    db: &Db,
    entry: &SlackAccountEntry,
    token: Option<&String>,
) -> Result<Upsert, String> {
    let err = |e: sqlx::Error| e.to_string();
    let (id, outcome) = if let Some(ref team_id) = entry.team_id {
        match sqlx::query_scalar::<_, String>(
            "SELECT id FROM slack_accounts WHERE team_id = ? LIMIT 1",
        )
        .bind(team_id)
        .fetch_optional(db)
        .await
        .map_err(err)?
        {
            Some(id) => {
                let changed = sqlx::query(
                    "UPDATE slack_accounts SET team_name = ?, host = ?, user_name = ?, is_bot = ? \
                     WHERE id = ? AND (team_name IS NOT ? OR host IS NOT ? OR user_name IS NOT ? OR is_bot IS NOT ?)",
                )
                .bind(&entry.team_name)
                .bind(&entry.host)
                .bind(&entry.user_name)
                .bind(entry.is_bot)
                .bind(&id)
                .bind(&entry.team_name)
                .bind(&entry.host)
                .bind(&entry.user_name)
                .bind(entry.is_bot)
                .execute(db)
                .await
                .map_err(err)?
                .rows_affected()
                    > 0;
                (
                    id,
                    if changed {
                        Upsert::Updated
                    } else {
                        Upsert::Unchanged
                    },
                )
            }
            None => {
                let id = free_id(db, "slack_accounts", &entry.id).await;
                sqlx::query(
                    "INSERT INTO slack_accounts \
                     (id, team_id, team_name, host, user_name, is_bot, created_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(team_id)
                .bind(&entry.team_name)
                .bind(&entry.host)
                .bind(&entry.user_name)
                .bind(entry.is_bot)
                .bind(chrono::Utc::now().to_rfc3339())
                .execute(db)
                .await
                .map_err(err)?;
                (id, Upsert::Created)
            }
        }
    } else {
        match id_by(db, "slack_accounts", "id", &entry.id).await? {
            Some(id) => {
                let changed = sqlx::query(
                    "UPDATE slack_accounts SET team_name = ?, host = ?, user_name = ?, is_bot = ? \
                     WHERE id = ? AND (team_name IS NOT ? OR host IS NOT ? OR user_name IS NOT ? OR is_bot IS NOT ?)",
                )
                .bind(&entry.team_name)
                .bind(&entry.host)
                .bind(&entry.user_name)
                .bind(entry.is_bot)
                .bind(&id)
                .bind(&entry.team_name)
                .bind(&entry.host)
                .bind(&entry.user_name)
                .bind(entry.is_bot)
                .execute(db)
                .await
                .map_err(err)?
                .rows_affected()
                    > 0;
                (
                    id,
                    if changed {
                        Upsert::Updated
                    } else {
                        Upsert::Unchanged
                    },
                )
            }
            None => {
                let id = free_id(db, "slack_accounts", &entry.id).await;
                sqlx::query(
                    "INSERT INTO slack_accounts \
                     (id, team_id, team_name, host, user_name, is_bot, created_at) \
                     VALUES (?, NULL, ?, ?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(&entry.team_name)
                .bind(&entry.host)
                .bind(&entry.user_name)
                .bind(entry.is_bot)
                .bind(chrono::Utc::now().to_rfc3339())
                .execute(db)
                .await
                .map_err(err)?;
                (id, Upsert::Created)
            }
        }
    };
    apply_token(
        outcome,
        token,
        || crate::secrets::slack_tokens().ok()?.remove(&id),
        |t| crate::secrets::change_slack_tokens(&[(id.clone(), t.to_string())], &[]),
    )
}

/// The customer's project for a backup import: by path then name (an older bundle: by name).
/// `None`: it names a project that is not here — the local link stays.
pub(crate) async fn slack_customer_project(
    db: &Db,
    entry: &SlackCustomerEntry,
) -> Result<Option<Option<String>>, String> {
    Ok(match (&entry.project, &entry.project_name) {
        (Some(_), _) => resolve_project(db, &entry.project, ProjectMatch::PathThenName)
            .await
            .map(Some),
        (None, Some(name)) => id_by(db, "projects", "name", name).await?.map(Some),
        (None, None) => Some(None),
    })
}

/// Upsert a Slack customer. `project_id`: `Some(id)` sets it (`Some(None)` clears it); `None`
/// keeps an existing customer's project (its reference did not resolve here).
pub(crate) async fn import_slack_customer(
    db: &Db,
    entry: &SlackCustomerEntry,
    project_id: Option<Option<String>>,
) -> Result<Upsert, String> {
    let err = |e: sqlx::Error| e.to_string();
    let local: Option<Option<String>> = sqlx::query_scalar(
        "SELECT project_id FROM slack_customers WHERE team_id = ? AND user_id = ?",
    )
    .bind(&entry.team_id)
    .bind(&entry.user_id)
    .fetch_optional(db)
    .await
    .map_err(err)?;
    let exists = local.is_some();
    let project_id: Option<String> = match project_id {
        Some(id) => id,
        None => local.flatten(),
    };
    if exists {
        let changed = sqlx::query(
            "UPDATE slack_customers SET project_id = ?, note = ? \
             WHERE team_id = ? AND user_id = ? \
             AND (project_id IS NOT ? OR note IS NOT ?)",
        )
        .bind(&project_id)
        .bind(&entry.note)
        .bind(&entry.team_id)
        .bind(&entry.user_id)
        .bind(&project_id)
        .bind(&entry.note)
        .execute(db)
        .await
        .map_err(err)?
        .rows_affected()
            > 0;
        Ok(if changed {
            Upsert::Updated
        } else {
            Upsert::Unchanged
        })
    } else {
        sqlx::query(
            "INSERT INTO slack_customers (team_id, user_id, project_id, note, created_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&entry.team_id)
        .bind(&entry.user_id)
        .bind(&project_id)
        .bind(&entry.note)
        .bind(&entry.created_at)
        .execute(db)
        .await
        .map_err(err)?;
        Ok(Upsert::Created)
    }
}

/// Table / column names are literals from the callers, never user input.
async fn collect_groups(
    db: &Db,
    groups_table: &str,
    members_table: &str,
    item_col: &str,
    items_table: &str,
) -> Result<Vec<GroupEntry>, String> {
    let mut out = Vec::new();
    for row in sqlx::query(&format!(
        "SELECT id, name, description, color FROM {groups_table} ORDER BY position, name"
    ))
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?
    {
        let id: String = row.get("id");
        let members = sqlx::query_scalar::<_, String>(&format!(
            "SELECT i.name FROM {members_table} m JOIN {items_table} i ON i.id = m.{item_col} \
             WHERE m.group_id = ? ORDER BY m.position"
        ))
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
        out.push(GroupEntry {
            name: row.get("name"),
            description: row.get("description"),
            color: row.get("color"),
            members,
        });
    }
    Ok(out)
}

#[tauri::command]
pub async fn export_settings_backup(
    app: AppHandle,
    db: State<'_, Db>,
    path: String,
    password: Option<String>,
    // Carry VPS servers' own SSH key files (with a password only). Absent: carried.
    carry_ssh_keys: Option<bool>,
) -> Result<BackupInfo, String> {
    let password = password.filter(|p| !p.is_empty());
    if password
        .as_ref()
        .is_some_and(|p| p.chars().count() < MIN_PASSWORD_LEN)
    {
        return Err(format!(
            "The password must be at least {MIN_PASSWORD_LEN} characters"
        ));
    }
    let (mut bundle, payload) = collect_sections(
        &app,
        db.inner(),
        password.is_some(),
        Sections {
            carry_user_ssh_keys: carry_ssh_keys.unwrap_or(true),
            ..Sections::ALL
        },
    )
    .await?;
    if let Some(password) = password {
        let sealed = tokio::task::spawn_blocking(move || seal(&payload, &password))
            .await
            .map_err(|e| e.to_string())??;
        bundle.secrets = Some(sealed);
    }
    let json = serde_json::to_vec_pretty(&bundle).map_err(|e| e.to_string())?;
    write_private_file(&path, &json)?;
    Ok(bundle.info())
}

// ---- Import ------------------------------------------------------------------

#[tauri::command]
pub async fn inspect_settings_backup(path: String) -> Result<BackupInfo, String> {
    Ok(read_bundle(&path)?.info())
}

#[tauri::command]
pub async fn import_settings_backup(
    app: AppHandle,
    db: State<'_, Db>,
    path: String,
    password: Option<String>,
    create_missing_dirs: Option<bool>,
) -> Result<ImportReport, String> {
    let _sync = crate::sync_freeze::shared().await?;
    let bundle = read_bundle(&path)?;
    let password = password.filter(|p| !p.is_empty());
    let mut report = ImportReport::default();

    // Decrypt first: a wrong password must stop the import before anything is written.
    let secret = match (&bundle.secrets, password) {
        (Some(sealed), Some(password)) => {
            let sealed = sealed.clone();
            let payload = tokio::task::spawn_blocking(move || open_sealed(&sealed, &password))
                .await
                .map_err(|e| e.to_string())??;
            report.secrets_imported = true;
            Some(payload)
        }
        (Some(_), None) => {
            report.warnings.push(
                "Secrets were skipped (no password given): re-enter tokens and log in again"
                    .to_string(),
            );
            None
        }
        (None, _) => None,
    };
    Ok(apply_bundle(
        &app,
        db.inner(),
        bundle,
        secret.unwrap_or_default(),
        create_missing_dirs.unwrap_or(false),
        report,
    )
    .await)
}

/// Merge `bundle` into this machine.
async fn apply_bundle(
    app: &AppHandle,
    db: &Db,
    mut bundle: Bundle,
    secret: SecretPayload,
    create_missing_dirs: bool,
    mut report: ImportReport,
) -> ImportReport {
    remap_bundle_paths(&mut bundle, std::env::var("HOME").ok().as_deref());

    import_settings(db, &bundle, &mut report).await;
    crate::remote::live_lists::emit_appearance_changed(app);
    crate::browser::reload_settings(db).await;

    for entry in &bundle.skills {
        let result = import_skill(app, db, entry).await;
        record_with_sync(&mut report, "skills", &entry.name, result);
    }
    for entry in &bundle.rules {
        let result = rules::import_backup_rule(
            app,
            db,
            &entry.id,
            &entry.name,
            &entry.description,
            &entry.target,
            &entry.content,
        )
        .await;
        record_with_sync(&mut report, "rules", &entry.name, result);
    }
    for entry in &bundle.skill_groups {
        let result = import_group(db, GroupKind::Skill, entry).await;
        report.record("skillGroups", &entry.name, result);
    }
    for entry in &bundle.rule_groups {
        let result = import_group(db, GroupKind::Rule, entry).await;
        report.record("ruleGroups", &entry.name, result);
    }
    for server in &bundle.mcp_servers {
        let result =
            mcp::import_backup_mcp(db, &server.id, server, secret.mcp.get(&server.id)).await;
        report.record("mcpServers", &server.name, result);
    }
    for entry in &bundle.vps_servers {
        let result = import_vps(db, entry, secret.servers.get(&entry.id), true).await;
        report.record("vpsServers", &entry.label, result);
    }
    for entry in &bundle.github_accounts {
        let result = import_github(db, entry, secret.github.get(&entry.id)).await;
        report.record("githubAccounts", &entry.label, result);
    }
    for entry in &bundle.gitlab_accounts {
        let result = import_gitlab(db, entry, secret.gitlab.get(&entry.id)).await;
        report.record("gitlabAccounts", &entry.label, result);
    }
    let mut imported_aws: Vec<&AwsEntry> = Vec::new();
    for entry in &bundle.aws_accounts {
        let result = import_aws(db, entry).await;
        if result.is_ok() {
            imported_aws.push(entry);
        }
        report.record("awsAccounts", &entry.label, result);
    }
    let inputs: Vec<AwsProfileInput> = imported_aws
        .iter()
        .map(|e| AwsProfileInput::from_payload(e, &secret))
        .collect();
    let aws_outcomes = ensure_aws_profiles(&inputs);
    if let Err(e) = apply_aws_profile_renames(db, &aws_outcomes).await {
        report.warnings.push(format!("AWS accounts: {e}"));
    }
    for o in aws_outcomes {
        let profile = &o.profile;
        if o.not_carried {
            report.warnings.push(format!(
                "AWS profile '{profile}' (account '{}') was not in the backup and is not in ~/.aws/config: set it up on this machine",
                o.account
            ));
            continue;
        }
        if let Some(from) = &o.renamed_from {
            report.warnings.push(format!(
                "AWS profile '{from}' of account '{}' was added as '{profile}' (this machine keeps its own default profile)",
                o.account
            ));
        }
        match o.result {
            Ok(ProfileMerge::Added | ProfileMerge::Replaced) if o.needs_login => {
                report.warnings.push(format!(
                    "AWS profile '{profile}' added to ~/.aws/config: log in to use it"
                ))
            }
            Ok(ProfileMerge::Added | ProfileMerge::Replaced) if o.has_keys => report.warnings.push(
                format!("AWS profile '{profile}' and its access keys added to ~/.aws"),
            ),
            Ok(ProfileMerge::Added | ProfileMerge::Replaced) => report
                .warnings
                .push(format!("AWS profile '{profile}' added to ~/.aws/config")),
            Ok(ProfileMerge::Conflict(section)) => report.warnings.push(format!(
                "AWS profile '{profile}': [{section}] in ~/.aws differs, left unchanged"
            )),
            Err(e) => report
                .warnings
                .push(format!("AWS profile '{profile}': {e}")),
            Ok(ProfileMerge::Unchanged) => {}
        }
    }
    let app_data = app.path().app_data_dir().ok();
    for entry in &bundle.azure_accounts {
        let result = import_azure(app_data.as_deref(), db, entry).await;
        report.record("azureAccounts", &entry.label, result);
    }
    for entry in &bundle.cloudflare_accounts {
        let result = import_cloudflare(app_data.as_deref(), db, entry).await;
        report.record("cloudflareAccounts", &entry.label, result);
    }
    if let Some(vault) = secret.secret_vault.clone() {
        match secrets::with_vault(true, |local| Ok(crate::secret_vault::import(local, vault))) {
            Ok(n) => {
                report
                    .counts
                    .entry("secretNotes".to_string())
                    .or_default()
                    .created += n
            }
            Err(e) => report.warnings.push(format!("Secret notes: {e}")),
        }
    }
    if let Some(client) = &secret.google_client {
        let same = secrets::get_google_client().is_some_and(|c| {
            c.client_id == client.client_id && c.client_secret == client.client_secret
        });
        if !same {
            if let Err(e) = secrets::set_google_client(&client.client_id, &client.client_secret) {
                report.warnings.push(format!("Google OAuth client: {e}"));
            }
        }
    }
    for entry in &bundle.google_accounts {
        let result = import_google(db, entry, secret.google_accounts.get(&entry.id)).await;
        report.record("googleAccounts", &entry.label, result);
    }
    for entry in &bundle.claude_accounts {
        let result = import_claude(app_data.as_deref(), db, entry).await;
        report.record("claudeAccounts", &entry.label, result);
    }
    for entry in &bundle.codex_accounts {
        let result = import_codex(app_data.as_deref(), db, entry).await;
        report.record("codexAccounts", &entry.label, result);
    }
    for entry in &bundle.slack_accounts {
        let token = secret.slack.get(&entry.id);
        let result = import_slack_account(db, entry, token).await;
        report.record("slackAccounts", &entry.team_name, result);
    }
    // Projects before notes / todos / threads so those can re-link to them.
    let mut project_ids: Vec<(usize, String)> = Vec::new();
    for (index, entry) in bundle.projects.iter().enumerate() {
        match import_project(db, entry, create_missing_dirs).await {
            Ok((outcome, id, warnings)) => {
                report.tally("projects", outcome);
                for warning in warnings {
                    report
                        .warnings
                        .push(format!("projects '{}': {warning}", entry.name));
                }
                if let Some(dir) = &app_data {
                    crate::aws_sandbox::write_project_aws_config(db, dir, &id).await;
                }
                project_ids.push((index, id));
            }
            Err(e) => report
                .warnings
                .push(format!("projects '{}': {e}", entry.name)),
        }
    }

    for entry in &bundle.slack_customers {
        let result = match slack_customer_project(db, entry).await {
            Ok(project_id) => import_slack_customer(db, entry, project_id).await,
            Err(e) => Err(e),
        };
        report.record(
            "slackCustomers",
            &format!("{}/{}", entry.team_id, entry.user_id),
            result,
        );
    }
    for entry in &bundle.notes {
        let result = import_note(db, entry).await;
        report.record("notes", &entry.title, result);
    }
    for entry in &bundle.todos {
        let result = import_todo(db, entry).await;
        report.record("todos", &entry.text, result);
    }

    if !bundle.slack_threads.is_empty() {
        import_slack_caches(db, &bundle, &mut report).await;
        let mut created = Vec::new();
        for entry in &bundle.slack_threads {
            let result = import_slack_thread(db, entry).await.map(|(outcome, id)| {
                if outcome == Upsert::Created {
                    created.push(id);
                }
                outcome
            });
            report.record("slackThreads", &entry.title, result);
        }
        // New threads are `pending`: the fetch job pulls them again (files, new replies) and
        // keeps the imported translations of unchanged messages.
        if let Some(state) = app.try_state::<SlackThreadsState>() {
            for id in &created {
                state.enqueue(id, false);
            }
        }
        crate::slack_threads::emit_all_changed(app);
    }

    report
}

/// `path` moved from the exporting machine's home to this one's (`/Users/a/x` → `/Users/b/x`).
pub(crate) fn remap_home(path: &str, from: Option<&str>, to: Option<&str>) -> String {
    let (Some(from), Some(to)) = (from, to) else {
        return path.to_string();
    };
    let from = from.trim_end_matches('/');
    let to = to.trim_end_matches('/');
    if from.is_empty() || to.is_empty() || from == to {
        return path.to_string();
    }
    match path.strip_prefix(from) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{to}{rest}"),
        _ => path.to_string(),
    }
}

/// Rewrite every project path (and stdio MCP server command / args) of the bundle for this
/// machine's home directory.
pub(crate) fn remap_bundle_paths(bundle: &mut Bundle, local_home: Option<&str>) {
    let from = bundle.home_dir.clone();
    let remap = |p: &mut String| *p = remap_home(p, from.as_deref(), local_home);
    for project in &mut bundle.projects {
        remap(&mut project.path);
        for repo in &mut project.repos {
            remap(&mut repo.path);
        }
    }
    let refs = bundle
        .notes
        .iter_mut()
        .filter_map(|n| n.project.as_mut())
        .chain(bundle.todos.iter_mut().filter_map(|t| t.project.as_mut()))
        .chain(
            bundle
                .slack_threads
                .iter_mut()
                .filter_map(|t| t.project.as_mut()),
        )
        .chain(
            bundle
                .slack_customers
                .iter_mut()
                .filter_map(|c| c.project.as_mut()),
        );
    for project in refs {
        remap(&mut project.path);
    }
    // A stdio MCP server's command / args under the exporting home (`~/.local/bin/x`, a script
    // in a checkout) point at the same place under this machine's home.
    for server in bundle
        .mcp_servers
        .iter_mut()
        .filter(|s| s.transport == "stdio")
    {
        if let Some(cmd) = server.command.as_mut() {
            remap(cmd);
        }
        for arg in &mut server.args {
            remap(arg);
        }
    }
}

/// Record a skill/rule upsert, surfacing per-project sync failures as warnings.
pub(crate) fn record_with_sync(
    report: &mut ImportReport,
    section: &str,
    name: &str,
    result: Result<(Upsert, Vec<String>), String>,
) {
    match result {
        Ok((outcome, failures)) => {
            report.tally(section, outcome);
            for failure in failures {
                report
                    .warnings
                    .push(format!("{section} '{name}': sync failed for {failure}"));
            }
        }
        Err(e) => report.warnings.push(format!("{section} '{name}': {e}")),
    }
}

pub(crate) async fn import_settings(db: &Db, bundle: &Bundle, report: &mut ImportReport) {
    for (key, value) in &bundle.settings {
        if !PORTABLE_SETTING_KEYS.contains(&key.as_str()) {
            continue;
        }
        let current: Option<String> =
            sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
                .bind(key)
                .fetch_optional(db)
                .await
                .ok()
                .flatten();
        if current.as_ref() == Some(value) {
            report.tally("settings", Upsert::Unchanged);
            continue;
        }
        let result = sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
            .bind(key)
            .bind(value)
            .execute(db)
            .await
            .map(|_| {
                if current.is_some() {
                    Upsert::Updated
                } else {
                    Upsert::Created
                }
            })
            .map_err(|e| e.to_string());
        report.record("settings", key, result);
    }
}

pub(crate) async fn import_skill(
    app: &AppHandle,
    db: &Db,
    entry: &SkillEntry,
) -> Result<(Upsert, Vec<String>), String> {
    let mut files = Vec::with_capacity(entry.files.len());
    for file in &entry.files {
        let rel =
            safe_rel_path(&file.path).ok_or_else(|| format!("unsafe file path '{}'", file.path))?;
        let data = B64
            .decode(&file.data)
            .map_err(|_| format!("corrupted file '{}'", file.path))?;
        files.push((rel, data));
    }
    if !files.iter().any(|(p, _)| p == Path::new("SKILL.md")) {
        return Err("SKILL.md is missing".to_string());
    }
    skills::import_backup_skill(
        app,
        db,
        &entry.id,
        &entry.name,
        &entry.description,
        &entry.target,
        &files,
    )
    .await
}

pub(crate) async fn import_group(
    db: &Db,
    kind: GroupKind,
    entry: &GroupEntry,
) -> Result<Upsert, String> {
    let (groups_table, members_table, item_col, items_table) = match kind {
        GroupKind::Skill => ("skill_groups", "skill_group_members", "skill_id", "skills"),
        GroupKind::Rule => ("rule_groups", "rule_group_members", "rule_id", "rules"),
    };
    let name = entry.name.trim();
    if name.is_empty() {
        return Err("empty group name".to_string());
    }
    let now = chrono::Utc::now().to_rfc3339();
    let (group_id, mut outcome) = match id_by(db, groups_table, "name", name).await? {
        Some(id) => {
            let changed = sqlx::query(&format!(
                "UPDATE {groups_table} SET description = ?, color = ?, updated_at = ? \
                 WHERE id = ? AND (description IS NOT ? OR color IS NOT ?)"
            ))
            .bind(&entry.description)
            .bind(&entry.color)
            .bind(&now)
            .bind(&id)
            .bind(&entry.description)
            .bind(&entry.color)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected()
                > 0;
            (
                id,
                if changed {
                    Upsert::Updated
                } else {
                    Upsert::Unchanged
                },
            )
        }
        None => {
            let id = Uuid::new_v4().to_string();
            let position: i64 = sqlx::query_scalar(&format!(
                "SELECT COALESCE(MAX(position), -1) + 1 FROM {groups_table}"
            ))
            .fetch_one(db)
            .await
            .map_err(|e| e.to_string())?;
            sqlx::query(&format!(
                "INSERT INTO {groups_table} (id, name, description, color, position, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)"
            ))
            .bind(&id)
            .bind(name)
            .bind(&entry.description)
            .bind(&entry.color)
            .bind(position)
            .bind(&now)
            .bind(&now)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            (id, Upsert::Created)
        }
    };

    // Members are merged (current ∪ imported), never dropped: dropping one would also pull it out
    // of every project that enabled the group.
    let mut members = sqlx::query_scalar::<_, String>(&format!(
        "SELECT {item_col} FROM {members_table} WHERE group_id = ? ORDER BY position"
    ))
    .bind(&group_id)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let before = members.len();
    for member in &entry.members {
        if let Some(item_id) = id_by(db, items_table, "name", member).await? {
            if !members.contains(&item_id) {
                members.push(item_id);
            }
        }
    }
    if members.len() != before {
        let applied = set_group_members_inner(db, kind, &group_id, members).await?;
        if !applied.failures.is_empty() {
            // One failure per (project, member): name each member once, with its first error.
            let mut seen = std::collections::BTreeSet::new();
            let failures: Vec<String> = applied
                .failures
                .into_iter()
                .filter(|f| seen.insert(f.item_name.clone()))
                .map(|f| format!("{} ({})", f.item_name, f.error))
                .collect();
            return Err(format!(
                "members saved, but could not apply to projects: {}",
                failures.join(", ")
            ));
        }
        if outcome == Upsert::Unchanged {
            outcome = Upsert::Updated;
        }
    }
    Ok(outcome)
}

pub(crate) async fn import_vps(
    db: &Db,
    entry: &VpsEntry,
    secret: Option<&ServerSecretEntry>,
    // Settings backup: store the passphrase / managed key here. Device sync: `false` — they go
    // by compare-and-swap after the row is written.
    write_secrets: bool,
) -> Result<Upsert, String> {
    if !matches!(entry.auth_method.as_str(), "agent" | "key") {
        return Err("unknown auth method".to_string());
    }
    let local = sqlx::query(
        "SELECT id, private_key_path, key_storage, public_key FROM servers WHERE label = ? LIMIT 1",
    )
    .bind(&entry.label)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;
    let (id, local_key, created) = match local {
        Some(row) => (
            row.get::<String, _>("id"),
            KeyRef {
                key_storage: row.get("key_storage"),
                private_key_path: row.get("private_key_path"),
                public_key: row.get("public_key"),
            },
            false,
        ),
        None => (
            free_id(db, "servers", &entry.id).await,
            KeyRef::default(),
            true,
        ),
    };
    let local_in_keychain = local_key.key_storage.as_deref() == Some("keychain");

    // A managed key lives in the Keychain (from the secrets, or whatever this machine already
    // has); a user key file is a plain path.
    let key_data = secret
        .and_then(|s| s.key_data.as_deref())
        .map(|data| {
            B64.decode(data)
                .map(zeroize::Zeroizing::new)
                .map_err(|_| "corrupted private key".to_string())
        })
        .transpose()?;
    let mut new_key: Option<(&str, &[u8])> = None;
    let (key_storage, key_path, public_key): (Option<&str>, Option<String>, Option<String>) =
        if entry.auth_method != "key" {
            (None, None, None)
        } else if entry.managed_key {
            match &key_data {
                Some(data) => {
                    let same = local_in_keychain
                        && secrets::get_server_key(&id)
                            .and_then(|k| k.bytes())
                            .is_some_and(|cur| cur.as_slice() == data.as_slice());
                    let public = crate::ssh_keys::inspect(data)
                        .ok()
                        .and_then(|i| i.public_key)
                        .or_else(|| local_key.public_key.clone().filter(|_| same));
                    if !same {
                        let file = secret
                            .and_then(|s| s.key_file_name.as_deref())
                            .filter(|f| !f.is_empty())
                            .unwrap_or("id_key");
                        new_key = Some((file, data.as_slice()));
                    }
                    (Some("keychain"), None, public)
                }
                None if local_in_keychain => (Some("keychain"), None, local_key.public_key.clone()),
                // A key file an older Devdy kept here (not moved yet): keep using it.
                None if local_key.private_key_path.is_some() => (
                    Some("file"),
                    local_key.private_key_path.clone(),
                    local_key.public_key.clone(),
                ),
                None => (Some("keychain"), None, None),
            }
        } else if local_in_keychain && !created && secrets::has_server_key(&id) {
            // The other side could not carry its key (its file unreadable, or no secrets): the
            // key this Keychain already holds stays in use rather than a path that is not here.
            (Some("keychain"), None, local_key.public_key.clone())
        } else {
            let public = local_key
                .public_key
                .clone()
                .filter(|_| local_key.private_key_path == entry.private_key_path);
            (Some("file"), entry.private_key_path.clone(), public)
        };

    // Secrets before the row, so a row never points at a key that failed to store.
    let mut secrets_changed = false;
    if write_secrets {
        if let Some(pass) = secret
            .and_then(|s| s.passphrase.as_deref())
            .filter(|p| !p.is_empty())
        {
            if secrets::get_server_secret(&id).passphrase.as_deref() != Some(pass) {
                secrets::set_server_secret(&id, pass)
                    .map_err(|e| format!("Failed to store passphrase: {e}"))?;
                secrets_changed = true;
            }
        }
        if let Some((file, data)) = new_key {
            secrets::set_server_key(&id, file, data)
                .map_err(|e| format!("Failed to store the private key in the Keychain: {e}"))?;
            secrets_changed = true;
        }
    }

    let mut outcome = if created {
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, \
             tags, status, last_checked_at, created_at, key_storage, public_key) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&entry.label)
        .bind(&entry.host)
        .bind(entry.port)
        .bind(&entry.username)
        .bind(&entry.auth_method)
        .bind(&key_path)
        .bind(&entry.tags)
        .bind(chrono::Utc::now().to_rfc3339())
        .bind(key_storage)
        .bind(&public_key)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
        Upsert::Created
    } else {
        let changed = sqlx::query(
            "UPDATE servers SET host = ?, port = ?, username = ?, auth_method = ?, private_key_path = ?, tags = ?, \
             key_storage = ?, public_key = ? \
             WHERE id = ? AND (host IS NOT ? OR port IS NOT ? OR username IS NOT ? OR auth_method IS NOT ? \
             OR private_key_path IS NOT ? OR tags IS NOT ? OR key_storage IS NOT ? OR public_key IS NOT ?)",
        )
        .bind(&entry.host)
        .bind(entry.port)
        .bind(&entry.username)
        .bind(&entry.auth_method)
        .bind(&key_path)
        .bind(&entry.tags)
        .bind(key_storage)
        .bind(&public_key)
        .bind(&id)
        .bind(&entry.host)
        .bind(entry.port)
        .bind(&entry.username)
        .bind(&entry.auth_method)
        .bind(&key_path)
        .bind(&entry.tags)
        .bind(key_storage)
        .bind(&public_key)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected()
            > 0;
        if changed {
            Upsert::Updated
        } else {
            Upsert::Unchanged
        }
    };
    if secrets_changed && outcome == Upsert::Unchanged {
        outcome = Upsert::Updated;
    }
    // The Keychain copy of a key this server no longer uses goes (settings backup only:
    // device sync replaces secrets by compare-and-swap).
    if write_secrets && local_in_keychain && key_storage != Some("keychain") {
        let _ = secrets::delete_server_key(&id);
    }
    Ok(outcome)
}

/// Store an imported token when it differs from the local one; bumps `Unchanged` to `Updated`.
fn apply_token(
    outcome: Upsert,
    token: Option<&String>,
    current: impl FnOnce() -> Option<String>,
    store: impl FnOnce(&str) -> anyhow::Result<()>,
) -> Result<Upsert, String> {
    // Only touch the Keychain when the file actually carries a token.
    let Some(token) = token.filter(|t| !t.is_empty()) else {
        return Ok(outcome);
    };
    if current().as_ref() == Some(token) {
        return Ok(outcome);
    }
    store(token).map_err(|e| format!("Failed to store token: {e}"))?;
    Ok(if outcome == Upsert::Unchanged {
        Upsert::Updated
    } else {
        outcome
    })
}

pub(crate) async fn import_github(
    db: &Db,
    entry: &GithubEntry,
    pat: Option<&String>,
) -> Result<Upsert, String> {
    let (id, outcome) = match id_by(db, "github_accounts", "label", &entry.label).await? {
        Some(id) => {
            let changed = sqlx::query(
                "UPDATE github_accounts SET username = ?, scopes = ? \
                 WHERE id = ? AND (username IS NOT ? OR scopes IS NOT ?)",
            )
            .bind(&entry.username)
            .bind(&entry.scopes)
            .bind(&id)
            .bind(&entry.username)
            .bind(&entry.scopes)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected()
                > 0;
            (
                id,
                if changed {
                    Upsert::Updated
                } else {
                    Upsert::Unchanged
                },
            )
        }
        None => {
            let id = free_id(db, "github_accounts", &entry.id).await;
            sqlx::query(
                "INSERT INTO github_accounts (id, label, username, scopes, created_at) VALUES (?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&entry.label)
            .bind(&entry.username)
            .bind(&entry.scopes)
            .bind(chrono::Utc::now().to_rfc3339())
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            (id, Upsert::Created)
        }
    };
    let mut outcome = outcome;
    for board in &entry.boards {
        let (_, changed) = super::github_boards::upsert_board(
            db,
            &id,
            &board.url,
            &board.title,
            &board.field_mappings,
        )
        .await?;
        if changed && outcome == Upsert::Unchanged {
            outcome = Upsert::Updated;
        }
    }
    apply_token(
        outcome,
        pat,
        || secrets::get_account_pat(&id).ok(),
        |t| secrets::set_account_pat(&id, t),
    )
}

pub(crate) async fn import_gitlab(
    db: &Db,
    entry: &GitlabEntry,
    pat: Option<&String>,
) -> Result<Upsert, String> {
    let (id, outcome) = match id_by(db, "gitlab_accounts", "label", &entry.label).await? {
        Some(id) => {
            let changed = sqlx::query(
                "UPDATE gitlab_accounts SET username = ?, host = ?, email = ?, scopes = ? \
                 WHERE id = ? AND (username IS NOT ? OR host IS NOT ? OR email IS NOT ? OR scopes IS NOT ?)",
            )
            .bind(&entry.username)
            .bind(&entry.host)
            .bind(&entry.email)
            .bind(&entry.scopes)
            .bind(&id)
            .bind(&entry.username)
            .bind(&entry.host)
            .bind(&entry.email)
            .bind(&entry.scopes)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected()
                > 0;
            (
                id,
                if changed {
                    Upsert::Updated
                } else {
                    Upsert::Unchanged
                },
            )
        }
        None => {
            let id = free_id(db, "gitlab_accounts", &entry.id).await;
            sqlx::query(
                "INSERT INTO gitlab_accounts (id, label, username, host, email, scopes, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&entry.label)
            .bind(&entry.username)
            .bind(&entry.host)
            .bind(&entry.email)
            .bind(&entry.scopes)
            .bind(chrono::Utc::now().to_rfc3339())
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            (id, Upsert::Created)
        }
    };
    apply_token(
        outcome,
        pat,
        || secrets::get_gitlab_account_pat(&id).ok(),
        |t| secrets::set_gitlab_account_pat(&id, t),
    )
}

/// What happened to one imported account's profile in `~/.aws`.
pub(crate) struct AwsProfileOutcome {
    pub(crate) account: String,
    /// The profile name used on this machine.
    pub(crate) profile: String,
    /// The bundle's name when the profile was written under another one (another
    /// machine's `default`, which is never written here): the account must point
    /// at [`Self::profile`] instead.
    pub(crate) renamed_from: Option<String>,
    /// SSO portal the profile (or its chain) logs in to, shown next to the login button.
    pub(crate) start_url: String,
    /// The profile to run `aws sso login` for (itself, or the SSO profile it sources from).
    pub(crate) login_profile: String,
    /// Something in it is SSO (needs `aws sso login`).
    pub(crate) needs_login: bool,
    /// An access-key profile (its keys were carried).
    pub(crate) has_keys: bool,
    /// The bundle carried no definition (a profile kind that is not synced, or its
    /// keys were not sent) and this machine has no such profile.
    pub(crate) not_carried: bool,
    pub(crate) result: Result<ProfileMerge, String>,
}

/// One account whose profile to recreate, with what travels for it in the sealed payload.
pub(crate) struct AwsProfileInput<'a> {
    pub(crate) entry: &'a AwsEntry,
    pub(crate) keys: Option<AwsStaticKeys>,
    pub(crate) source_keys: BTreeMap<String, AwsStaticKeys>,
    /// This machine's Devdy already manages the profile (see [`aws_sso::ProfileJob::replace`]).
    pub(crate) replace: bool,
    /// Profiles other AWS accounts here use (see [`aws_sso::ProfileJob::protected`]).
    pub(crate) protected: BTreeSet<String>,
}

impl<'a> AwsProfileInput<'a> {
    /// Append-only input from an import's sealed payload.
    pub(crate) fn from_payload(entry: &'a AwsEntry, secret: &SecretPayload) -> Self {
        Self {
            entry,
            keys: secret.aws_keys.get(&entry.id).cloned(),
            source_keys: secret
                .aws_source_keys
                .get(&entry.id)
                .cloned()
                .unwrap_or_default(),
            replace: false,
            protected: BTreeSet::new(),
        }
    }
}

/// Recreate imported accounts' profiles in `~/.aws/config` (+ access-key profiles'
/// keys from the sealed payload in `~/.aws/credentials`), one write per file.
/// Entries without a carried definition are reported when this machine lacks the profile.
pub(crate) fn ensure_aws_profiles(inputs: &[AwsProfileInput]) -> Vec<AwsProfileOutcome> {
    // Tests must never write the developer's real ~/.aws: only a per-thread test folder.
    #[cfg(test)]
    if crate::commands::aws_sso::test_aws_dir().is_none() {
        return Vec::new();
    }
    match crate::commands::aws_sso::aws_config_path() {
        Some(path) => ensure_aws_profiles_at(&path, inputs),
        None => Vec::new(),
    }
}

pub(crate) fn ensure_aws_profiles_at(
    path: &Path,
    inputs: &[AwsProfileInput],
) -> Vec<AwsProfileOutcome> {
    use crate::commands::aws_sso;
    let mut outcomes = Vec::new();
    // Profiles that were not carried and are not here, reported after the written ones.
    let mut not_carried = Vec::new();
    let mut jobs: Vec<(&AwsEntry, aws_sso::ProfileJob)> = Vec::new();
    for input in inputs {
        let e = input.entry;
        let Some(name) = e
            .profile_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        if e.auth_method != "profile" {
            continue;
        }
        let Some(def) = e.profile_config.clone() else {
            if !aws_sso::profile_present_at(path, name) {
                not_carried.push(AwsProfileOutcome {
                    account: e.label.clone(),
                    profile: name.to_string(),
                    renamed_from: None,
                    start_url: String::new(),
                    login_profile: name.to_string(),
                    needs_login: false,
                    has_keys: false,
                    not_carried: true,
                    result: Ok(ProfileMerge::Unchanged),
                });
            }
            continue;
        };
        jobs.push((
            e,
            aws_sso::ProfileJob {
                name: name.to_string(),
                def,
                keys: input.keys.clone(),
                source_keys: input.source_keys.clone(),
                replace: input.replace,
                default_alias: Some(aws_sso::default_alias_for(&e.label)),
                protected: input.protected.clone(),
            },
        ));
    }
    if jobs.is_empty() {
        return not_carried;
    }
    let plain: Vec<aws_sso::ProfileJob> = jobs.iter().map(|(_, j)| j.clone()).collect();
    let results = aws_sso::ensure_profiles_at(path, &plain).unwrap_or_else(|e| {
        plain
            .iter()
            .map(|j| aws_sso::JobOutcome {
                profile: j.name.clone(),
                result: Err(e.clone()),
            })
            .collect()
    });
    for ((entry, job), r) in jobs.into_iter().zip(results) {
        let login = aws_sso::sso_login_profile(&job.name, &job.def);
        // The login profile was renamed with the root when it is the root.
        let login_profile = match login {
            Some((n, _)) if n == job.name => r.profile.clone(),
            Some((n, _)) => n.to_string(),
            None => r.profile.clone(),
        };
        outcomes.push(AwsProfileOutcome {
            account: entry.label.clone(),
            renamed_from: (r.profile != job.name).then(|| job.name.clone()),
            start_url: login
                .and_then(|(_, d)| aws_sso::start_url(d))
                .cloned()
                .unwrap_or_default(),
            needs_login: login.is_some(),
            has_keys: aws_sso::is_static(&job.def),
            not_carried: false,
            login_profile,
            profile: r.profile,
            result: r.result,
        });
    }
    outcomes.extend(not_carried);
    outcomes
}

/// Point imported accounts at the profile name used here when a profile was
/// written under another one (see [`AwsProfileOutcome::renamed_from`]).
pub(crate) async fn apply_aws_profile_renames(
    db: &Db,
    outcomes: &[AwsProfileOutcome],
) -> Result<(), String> {
    for o in outcomes {
        let ok = matches!(
            o.result,
            Ok(ProfileMerge::Added | ProfileMerge::Replaced | ProfileMerge::Unchanged)
        );
        if let (Some(from), true) = (&o.renamed_from, ok) {
            sqlx::query(
                "UPDATE aws_accounts SET profile_name = ? WHERE label = ? AND profile_name = ?",
            )
            .bind(&o.profile)
            .bind(&o.account)
            .bind(from)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub(crate) async fn import_aws(db: &Db, entry: &AwsEntry) -> Result<Upsert, String> {
    match id_by(db, "aws_accounts", "label", &entry.label).await? {
        Some(id) => {
            let changed = sqlx::query(
                "UPDATE aws_accounts SET auth_method = ?, region = ?, profile_name = ?, tags = ? \
                 WHERE id = ? AND (auth_method IS NOT ? OR region IS NOT ? OR profile_name IS NOT ? OR tags IS NOT ?)",
            )
            .bind(&entry.auth_method)
            .bind(&entry.region)
            .bind(&entry.profile_name)
            .bind(&entry.tags)
            .bind(&id)
            .bind(&entry.auth_method)
            .bind(&entry.region)
            .bind(&entry.profile_name)
            .bind(&entry.tags)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected()
                > 0;
            Ok(if changed {
                Upsert::Updated
            } else {
                Upsert::Unchanged
            })
        }
        None => {
            // Not validated on this machine yet: the profile must exist in its ~/.aws/config.
            sqlx::query(
                "INSERT INTO aws_accounts (id, label, auth_method, account_id, arn, region, access_key_id, \
                 profile_name, tags, last_validated_at, created_at) VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, NULL, ?)",
            )
            .bind(free_id(db, "aws_accounts", &entry.id).await)
            .bind(&entry.label)
            .bind(&entry.auth_method)
            .bind(&entry.account_id)
            .bind(&entry.arn)
            .bind(&entry.region)
            .bind(&entry.profile_name)
            .bind(&entry.tags)
            .bind(chrono::Utc::now().to_rfc3339())
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            Ok(Upsert::Created)
        }
    }
}

pub(crate) async fn import_azure(
    app_data: Option<&Path>,
    db: &Db,
    entry: &AzureEntry,
) -> Result<Upsert, String> {
    match id_by(db, "azure_accounts", "label", &entry.label).await? {
        Some(id) => {
            let changed = sqlx::query(
                "UPDATE azure_accounts SET tenant = ?, tags = ? WHERE id = ? AND (tenant IS NOT ? OR tags IS NOT ?)",
            )
            .bind(&entry.tenant)
            .bind(&entry.tags)
            .bind(&id)
            .bind(&entry.tenant)
            .bind(&entry.tags)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected()
                > 0;
            Ok(if changed {
                Upsert::Updated
            } else {
                Upsert::Unchanged
            })
        }
        None => {
            // The az login session lives in a per-account config dir and is not portable: the
            // account arrives logged out, with its subscription pinned for the next login.
            let id = free_id(db, "azure_accounts", &entry.id).await;
            let root = app_data.ok_or_else(|| "app data folder unavailable".to_string())?;
            let dir = crate::azure_sandbox::account_dir(root, &id)
                .ok_or_else(|| "invalid account id".to_string())?;
            crate::azure_sandbox::create_account_dir(&dir)
                .map_err(|e| format!("Failed to create Azure config dir: {e}"))?;
            sqlx::query(
                "INSERT INTO azure_accounts (id, label, tenant, subscription_id, subscription_name, tags, created_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&entry.label)
            .bind(&entry.tenant)
            .bind(&entry.subscription_id)
            .bind(&entry.subscription_name)
            .bind(&entry.tags)
            .bind(chrono::Utc::now().to_rfc3339())
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            Ok(Upsert::Created)
        }
    }
}

/// Import one Cloudflare account (metadata only). A new account gets a fresh account dir (0700,
/// signed out); either way the broker's cached token for the resulting id is dropped, so a
/// token cached for an earlier account with the same id is never reused.
pub(crate) async fn import_cloudflare(
    app_data: Option<&Path>,
    db: &Db,
    entry: &CloudflareEntry,
) -> Result<Upsert, String> {
    match id_by(db, "cloudflare_accounts", "label", &entry.label).await? {
        Some(id) => {
            // The target (cf_account_id) stays this machine's choice, validated by its own sign-in.
            let lock = crate::cloudflare_sandbox::account_lock(&id);
            let _guard = lock.lock().await;
            crate::cloudflare::token::invalidate(&id);
            let changed = sqlx::query(
                "UPDATE cloudflare_accounts SET tags = ? WHERE id = ? AND tags IS NOT ?",
            )
            .bind(&entry.tags)
            .bind(&id)
            .bind(&entry.tags)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected()
                > 0;
            Ok(if changed {
                Upsert::Updated
            } else {
                Upsert::Unchanged
            })
        }
        None => {
            let id = free_id(db, "cloudflare_accounts", &entry.id).await;
            let root = app_data.ok_or_else(|| "app data folder unavailable".to_string())?;
            let dir = crate::cloudflare_sandbox::account_dir(root, &id)
                .ok_or_else(|| "invalid account id".to_string())?;
            let lock = crate::cloudflare_sandbox::account_lock(&id);
            let _guard = lock.lock().await;
            crate::cloudflare::token::invalidate(&id);
            // Row first, dir after: a failed INSERT leaves nothing on disk.
            sqlx::query(
                "INSERT INTO cloudflare_accounts (id, label, auth_method, cf_account_id, cf_account_name, tags, created_at) \
                 VALUES (?, ?, 'oauth', ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&entry.label)
            .bind(&entry.cf_account_id)
            .bind(&entry.cf_account_name)
            .bind(&entry.tags)
            .bind(chrono::Utc::now().to_rfc3339())
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            if let Err(e) = crate::cloudflare_sandbox::create_account_dir(&dir) {
                let _ = sqlx::query("DELETE FROM cloudflare_accounts WHERE id = ?")
                    .bind(&id)
                    .execute(db)
                    .await;
                crate::cloudflare_sandbox::remove_account_dir(&dir);
                return Err(format!("Failed to create Cloudflare account dir: {e}"));
            }
            Ok(Upsert::Created)
        }
    }
}

pub(crate) async fn import_google(
    db: &Db,
    entry: &GoogleEntry,
    token: Option<&String>,
) -> Result<Upsert, String> {
    let (id, outcome) = match id_by(db, "google_accounts", "label", &entry.label).await? {
        Some(id) => {
            let mut changed = sqlx::query(
                "UPDATE google_accounts SET email = ?, scope = ? WHERE id = ? AND (email IS NOT ? OR scope IS NOT ?)",
            )
            .bind(&entry.email)
            .bind(&entry.scope)
            .bind(&id)
            .bind(&entry.email)
            .bind(&entry.scope)
            .execute(db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected()
                > 0;
            // The other machine's default is taken with its copy (never cleared: another
            // account taking it over does that).
            if entry.is_default {
                changed |= make_default(db, AccountTable::Google, &id).await?;
            }
            (
                id,
                if changed {
                    Upsert::Updated
                } else {
                    Upsert::Unchanged
                },
            )
        }
        None => {
            let id = free_id(db, "google_accounts", &entry.id).await;
            // Only take over "default" when this machine has none yet.
            let has_default: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM google_accounts WHERE is_default = 1")
                    .fetch_one(db)
                    .await
                    .map_err(|e| e.to_string())?;
            sqlx::query(
                "INSERT INTO google_accounts (id, label, email, scope, is_default, created_at) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(&entry.label)
            .bind(&entry.email)
            .bind(&entry.scope)
            .bind((entry.is_default && has_default == 0) as i64)
            .bind(chrono::Utc::now().to_rfc3339())
            .execute(db)
            .await
            .map_err(|e| e.to_string())?;
            (id, Upsert::Created)
        }
    };
    apply_token(
        outcome,
        token,
        || secrets::get_google_account_token(&id),
        |t| secrets::set_google_account_token(&id, t),
    )
}

pub(crate) async fn import_claude(
    app_data: Option<&Path>,
    db: &Db,
    entry: &ClaudeEntry,
) -> Result<Upsert, String> {
    if let Some(id) = id_by(db, "claude_accounts", "label", &entry.label).await? {
        // The login (and so the detected provider / method) stays this machine's: only a
        // value it has not detected yet is filled.
        let mut changed = sqlx::query(
            "UPDATE claude_accounts SET api_provider = COALESCE(api_provider, ?), \
             auth_method = COALESCE(auth_method, ?) WHERE id = ? \
             AND ((api_provider IS NULL AND ? IS NOT NULL) OR (auth_method IS NULL AND ? IS NOT NULL))",
        )
        .bind(&entry.api_provider)
        .bind(&entry.auth_method)
        .bind(&id)
        .bind(&entry.api_provider)
        .bind(&entry.auth_method)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected()
            > 0;
        if entry.is_default {
            changed |= make_default(db, AccountTable::Claude, &id).await?;
        }
        return Ok(if changed {
            Upsert::Updated
        } else {
            Upsert::Unchanged
        });
    }
    // The id names the account's directory: anything but a UUID is refused.
    if !account_id_ok(&entry.id) {
        tracing::warn!(
            kind = "claude",
            "skipped an imported account with an invalid id"
        );
        return Ok(Upsert::Unchanged);
    }
    // Claude Code keeps the OAuth login in its own store for the config dir, so the account
    // arrives logged out (status unknown). It becomes the default only when it was the
    // default there and this machine has none yet (its runs then ask for the login).
    let id = free_id(db, "claude_accounts", &entry.id).await;
    let dir = app_data
        .ok_or_else(|| "app data folder unavailable".to_string())?
        .join("claude-accounts")
        .join(&id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO claude_accounts (id, label, config_dir, status, is_default, api_provider, auth_method, created_at) \
         VALUES (?, ?, ?, 'unknown', ? AND NOT EXISTS (SELECT 1 FROM claude_accounts WHERE is_default = 1), ?, ?, ?)",
    )
    .bind(&id)
    .bind(&entry.label)
    .bind(dir.to_string_lossy().as_ref())
    .bind(entry.is_default)
    .bind(&entry.api_provider)
    .bind(&entry.auth_method)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(Upsert::Created)
}

pub(crate) async fn import_codex(
    app_data: Option<&Path>,
    db: &Db,
    entry: &CodexEntry,
) -> Result<Upsert, String> {
    if let Some(id) = id_by(db, "codex_accounts", "label", &entry.label).await? {
        let changed = entry.is_default && make_default(db, AccountTable::Codex, &id).await?;
        return Ok(if changed {
            Upsert::Updated
        } else {
            Upsert::Unchanged
        });
    }
    // The id names the account's home: anything but a UUID is refused.
    if !account_id_ok(&entry.id) {
        tracing::warn!(
            kind = "codex",
            "skipped an imported account with an invalid id"
        );
        return Ok(Upsert::Unchanged);
    }
    // The account arrives without auth.json (never synced/backed up), ready to be logged in.
    // A home this machine kept for the same id (a device-sync delete keeps it) is adopted
    // as is, login included — the row comes back `unknown` until the next check.
    let id = free_id(db, "codex_accounts", &entry.id).await;
    let dir = app_data
        .ok_or_else(|| "app data folder unavailable".to_string())?
        .join("codex-accounts")
        .join(&id);
    crate::commands::codex_accounts::prepare_home(&dir)?;
    sqlx::query(
        "INSERT INTO codex_accounts (id, label, codex_home, status, is_default, created_at) \
         VALUES (?, ?, ?, 'unknown', ? AND NOT EXISTS (SELECT 1 FROM codex_accounts WHERE is_default = 1), ?)",
    )
    .bind(&id)
    .bind(&entry.label)
    .bind(dir.to_string_lossy().as_ref())
    .bind(entry.is_default)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    crate::runs::session_watcher::refresh_codex_watch(db.clone());
    Ok(Upsert::Created)
}

/// Account tables with a single default account.
#[derive(Clone, Copy)]
pub(crate) enum AccountTable {
    Claude,
    Codex,
    Google,
}

/// Make `id` the default of `table` (clear first: Codex backs "one default" with a
/// partial unique index). `Ok(false)` when it already was. A new Claude / Codex
/// default releases warm sidecars, which run on the account they started with.
pub(crate) async fn make_default(db: &Db, table: AccountTable, id: &str) -> Result<bool, String> {
    let (is_default, clear, set) = match table {
        AccountTable::Claude => (
            "SELECT is_default FROM claude_accounts WHERE id = ?",
            "UPDATE claude_accounts SET is_default = 0 WHERE is_default = 1 AND id <> ?",
            "UPDATE claude_accounts SET is_default = 1 WHERE id = ?",
        ),
        AccountTable::Codex => (
            "SELECT is_default FROM codex_accounts WHERE id = ?",
            "UPDATE codex_accounts SET is_default = 0 WHERE is_default = 1 AND id <> ?",
            "UPDATE codex_accounts SET is_default = 1 WHERE id = ?",
        ),
        AccountTable::Google => (
            "SELECT is_default FROM google_accounts WHERE id = ?",
            "UPDATE google_accounts SET is_default = 0 WHERE is_default = 1 AND id <> ?",
            "UPDATE google_accounts SET is_default = 1 WHERE id = ?",
        ),
    };
    let current: Option<i64> = sqlx::query_scalar(is_default)
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    if current.is_none_or(|d| d != 0) {
        return Ok(false);
    }
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    for sql in [clear, set] {
        sqlx::query(sql)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    if !matches!(table, AccountTable::Google) {
        crate::runs::warm::release_all();
    }
    Ok(true)
}

/// An imported Claude / Codex account id: empty (a new one is minted) or a
/// UUID — never something that could step out of its accounts folder.
fn account_id_ok(id: &str) -> bool {
    id.is_empty()
        || Uuid::parse_str(id).is_ok_and(|u| u.hyphenated().to_string() == id.to_ascii_lowercase())
}

pub(crate) async fn import_note(db: &Db, entry: &NoteEntry) -> Result<Upsert, String> {
    import_note_matching(db, entry, ProjectMatch::PathThenName).await
}

/// [`import_note`] with the project found by `how`.
pub(crate) async fn import_note_matching(
    db: &Db,
    entry: &NoteEntry,
    how: ProjectMatch,
) -> Result<Upsert, String> {
    let project_id = resolve_project(db, &entry.project, how).await;
    let exists = id_by(db, "notes", "id", &entry.id).await?.is_some();
    if exists {
        // An unresolvable project keeps the note's current local project.
        let changed = sqlx::query(
            "UPDATE notes SET title = ?, content = ?, position = ?, updated_at = ?, \
             project_id = COALESCE(?, project_id) \
             WHERE id = ? AND (title IS NOT ? OR content IS NOT ? OR position IS NOT ? \
             OR (? IS NOT NULL AND project_id IS NOT ?))",
        )
        .bind(&entry.title)
        .bind(&entry.content)
        .bind(entry.position)
        .bind(&entry.updated_at)
        .bind(&project_id)
        .bind(&entry.id)
        .bind(&entry.title)
        .bind(&entry.content)
        .bind(entry.position)
        .bind(&project_id)
        .bind(&project_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected()
            > 0;
        return Ok(if changed {
            Upsert::Updated
        } else {
            Upsert::Unchanged
        });
    }
    sqlx::query(
        "INSERT INTO notes (id, title, content, project_id, position, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&entry.id)
    .bind(&entry.title)
    .bind(&entry.content)
    .bind(&project_id)
    .bind(entry.position)
    .bind(&entry.created_at)
    .bind(&entry.updated_at)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(Upsert::Created)
}

/// Write the backup's Focus columns over todo `id` (missing keys = column
/// default / null). A backup from before Focus (no columns) leaves the row
/// alone. Returns whether anything changed.
async fn import_todo_focus(
    db: &Db,
    id: &str,
    focus: &serde_json::Map<String, serde_json::Value>,
) -> Result<bool, String> {
    if focus.is_empty() {
        return Ok(false);
    }
    let before: String = sqlx::query_scalar(&format!(
        "SELECT {} FROM todos t WHERE t.id = ?",
        todo_focus_sql()
    ))
    .bind(id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    let mut want = focus.clone();
    want.retain(|k, v| TODO_FOCUS_COLS.contains(&k.as_str()) && !v.is_null());
    want.entry("priority").or_insert(2.into());
    want.entry("status").or_insert("todo".into());
    if todo_focus_of(&before) == want {
        return Ok(false);
    }
    let sets: Vec<String> = TODO_FOCUS_COLS.iter().map(|c| format!("{c} = ?")).collect();
    let sql = format!("UPDATE todos SET {} WHERE id = ?", sets.join(", "));
    let mut q = sqlx::query(&sql);
    for c in TODO_FOCUS_COLS {
        q = match want.get(c) {
            Some(serde_json::Value::Number(n)) => q.bind(n.as_i64()),
            Some(serde_json::Value::String(v)) => q.bind(v.clone()),
            Some(v) => q.bind(v.to_string()),
            None => q.bind(None::<String>),
        };
    }
    q.bind(id).execute(db).await.map_err(|e| e.to_string())?;
    Ok(true)
}

async fn import_todo(db: &Db, entry: &TodoEntry) -> Result<Upsert, String> {
    let project_id = resolve_project(db, &entry.project, ProjectMatch::PathThenName).await;
    write_todo(db, entry, project_id, false).await
}

/// Upsert todo `entry` by id. With `exact_project` the project link is set to `project_id` even
/// when it is `None` (device sync copies the source's link); otherwise `None` keeps the local one.
pub(crate) async fn write_todo(
    db: &Db,
    entry: &TodoEntry,
    project_id: Option<String>,
    exact_project: bool,
) -> Result<Upsert, String> {
    let exists = id_by(db, "todos", "id", &entry.id).await?.is_some();
    if exists {
        let (project_set, project_changed) = if exact_project {
            ("?", "project_id IS NOT ?")
        } else {
            (
                "COALESCE(?, project_id)",
                "(? IS NOT NULL AND project_id IS NOT ?)",
            )
        };
        let sql = format!(
            "UPDATE todos SET text = ?, done = ?, position = ?, due_date = ?, \
             project_id = {project_set} \
             WHERE id = ? AND (text IS NOT ? OR done IS NOT ? OR position IS NOT ? \
             OR due_date IS NOT ? OR {project_changed})"
        );
        let mut q = sqlx::query(&sql)
            .bind(&entry.text)
            .bind(entry.done as i64)
            .bind(entry.position)
            .bind(&entry.due_date)
            .bind(&project_id)
            .bind(&entry.id)
            .bind(&entry.text)
            .bind(entry.done as i64)
            .bind(entry.position)
            .bind(&entry.due_date)
            .bind(&project_id);
        if !exact_project {
            q = q.bind(&project_id);
        }
        let changed = q
            .execute(db)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected()
            > 0;
        let focus_changed = import_todo_focus(db, &entry.id, &entry.focus).await?;
        return Ok(if changed || focus_changed {
            Upsert::Updated
        } else {
            Upsert::Unchanged
        });
    }
    sqlx::query(
        "INSERT INTO todos (id, text, done, position, created_at, due_date, project_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&entry.id)
    .bind(&entry.text)
    .bind(entry.done as i64)
    .bind(entry.position)
    .bind(&entry.created_at)
    .bind(&entry.due_date)
    .bind(&project_id)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    import_todo_focus(db, &entry.id, &entry.focus).await?;
    Ok(Upsert::Created)
}

/// Slack user / channel name caches; local rows win. Imported users are marked stale so the
/// next fetch refreshes them (and downloads their avatars).
pub(crate) async fn import_slack_caches(db: &Db, bundle: &Bundle, report: &mut ImportReport) {
    const STALE: &str = "1970-01-01T00:00:00Z";
    for user in &bundle.slack_users {
        if let Err(e) = sqlx::query(
            "INSERT INTO slack_users (team_id, user_id, display_name, real_name, avatar_url, \
             avatar_path, is_bot, fetched_at) VALUES (?, ?, ?, ?, ?, NULL, ?, ?) \
             ON CONFLICT(team_id, user_id) DO NOTHING",
        )
        .bind(&user.team_id)
        .bind(&user.user_id)
        .bind(&user.display_name)
        .bind(&user.real_name)
        .bind(&user.avatar_url)
        .bind(user.is_bot as i64)
        .bind(STALE)
        .execute(db)
        .await
        {
            report
                .warnings
                .push(format!("slackUsers '{}': {e}", user.user_id));
        }
    }
    for channel in &bundle.slack_channels {
        if let Err(e) = sqlx::query(
            "INSERT INTO slack_channels (team_id, channel_id, name, kind, fetched_at) \
             VALUES (?, ?, ?, ?, ?) ON CONFLICT(team_id, channel_id) DO NOTHING",
        )
        .bind(&channel.team_id)
        .bind(&channel.channel_id)
        .bind(&channel.name)
        .bind(&channel.kind)
        .bind(STALE)
        .execute(db)
        .await
        {
            report
                .warnings
                .push(format!("slackChannels '{}': {e}", channel.channel_id));
        }
    }
}

/// Match by Slack key (channel + thread ts), else by id. An existing thread keeps its own
/// messages (the local fetch is newer); it only gains the project link, a custom title and
/// translations it is missing. A new thread is inserted `pending` with its file rows
/// undownloaded. Returns the local thread id.
pub(crate) async fn import_slack_thread(
    db: &Db,
    entry: &SlackThreadEntry,
) -> Result<(Upsert, String), String> {
    import_slack_thread_matching(db, entry, ProjectMatch::PathThenName).await
}

/// [`import_slack_thread`] with the project found by `how`.
pub(crate) async fn import_slack_thread_matching(
    db: &Db,
    entry: &SlackThreadEntry,
    how: ProjectMatch,
) -> Result<(Upsert, String), String> {
    let err = |e: sqlx::Error| e.to_string();
    let local: Option<String> = match (&entry.channel_id, &entry.thread_ts) {
        (Some(channel), Some(ts)) => sqlx::query_scalar(
            "SELECT id FROM slack_threads WHERE channel_id = ? AND thread_ts = ? LIMIT 1",
        )
        .bind(channel)
        .bind(ts)
        .fetch_optional(db)
        .await
        .map_err(err)?,
        _ => id_by(db, "slack_threads", "id", &entry.id).await?,
    };
    let project_id = resolve_project(db, &entry.project, how).await;

    if let Some(id) = local {
        let mut changed = sqlx::query(
            "UPDATE slack_threads SET project_id = ? WHERE id = ? AND ? IS NOT NULL AND project_id IS NOT ?",
        )
        .bind(&project_id)
        .bind(&id)
        .bind(&project_id)
        .bind(&project_id)
        .execute(db)
        .await
        .map_err(err)?
        .rows_affected()
            > 0;
        if entry.title_custom {
            changed |= sqlx::query(
                "UPDATE slack_threads SET title = ?, title_custom = 1 \
                 WHERE id = ? AND (title IS NOT ? OR title_custom = 0)",
            )
            .bind(&entry.title)
            .bind(&id)
            .bind(&entry.title)
            .execute(db)
            .await
            .map_err(err)?
            .rows_affected()
                > 0;
        }
        for m in &entry.messages {
            let Some(vi) = m.text_vi.as_deref() else {
                continue;
            };
            changed |= sqlx::query(
                "UPDATE slack_messages SET text_vi = ?, translate_status = ?, translate_error = NULL \
                 WHERE thread_id = ? AND ts = ? AND src_hash = ? AND text_vi IS NULL",
            )
            .bind(vi)
            .bind(&m.translate_status)
            .bind(&id)
            .bind(&m.ts)
            .bind(&m.src_hash)
            .execute(db)
            .await
            .map_err(err)?
            .rows_affected()
                > 0;
        }
        let outcome = if changed {
            Upsert::Updated
        } else {
            Upsert::Unchanged
        };
        return Ok((outcome, id));
    }

    // Ids end up in filesystem paths: only reuse safe ones.
    let hint = if slack_store::is_safe_id(&entry.id) {
        entry.id.as_str()
    } else {
        ""
    };
    let id = free_id(db, "slack_threads", hint).await;
    let mut file_ids: BTreeMap<&str, String> = BTreeMap::new();
    for f in &entry.files {
        if crate::slack_threads::files::is_safe_file_id(&f.slack_file_id) {
            file_ids.insert(f.id.as_str(), free_id(db, "slack_files", &f.id).await);
        }
    }

    let now = chrono::Utc::now().to_rfc3339();
    let mut tx = db.begin().await.map_err(err)?;
    sqlx::query(
        "INSERT INTO slack_threads (id, title, title_custom, project_id, position, created_at, \
         updated_at, workspace_domain, team_id, workspace, channel_id, channel, thread_ts, \
         thread_url, fetch_status, fetched_at, reply_count, last_reply_ts, last_seen_ts, \
         warnings, search_text, legacy, legacy_content) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, '[]', ?, ?, ?)",
    )
    .bind(&id)
    .bind(&entry.title)
    .bind(entry.title_custom as i64)
    .bind(&project_id)
    .bind(entry.position)
    .bind(&entry.created_at)
    .bind(&entry.updated_at)
    .bind(&entry.workspace_domain)
    .bind(&entry.team_id)
    .bind(&entry.workspace)
    .bind(&entry.channel_id)
    .bind(&entry.channel)
    .bind(&entry.thread_ts)
    .bind(&entry.thread_url)
    .bind(&entry.fetched_at)
    .bind(entry.reply_count)
    .bind(&entry.last_reply_ts)
    .bind(&entry.last_seen_ts)
    .bind(&entry.search_text)
    .bind(entry.legacy as i64)
    .bind(&entry.legacy_content)
    .execute(&mut *tx)
    .await
    .map_err(err)?;
    for f in &entry.files {
        let Some(file_id) = file_ids.get(f.id.as_str()) else {
            continue;
        };
        sqlx::query(
            "INSERT INTO slack_files (id, thread_id, slack_file_id, message_ts, name, title, mime, \
             filetype, size, file_path, remote_updated, permalink, width, height, download_status, \
             created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?, 'pending', ?)",
        )
        .bind(file_id)
        .bind(&id)
        .bind(&f.slack_file_id)
        .bind(&f.message_ts)
        .bind(&f.name)
        .bind(&f.title)
        .bind(&f.mime)
        .bind(&f.filetype)
        .bind(f.size)
        .bind(f.remote_updated)
        .bind(&f.permalink)
        .bind(f.width)
        .bind(f.height)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .map_err(err)?;
    }
    for m in &entry.messages {
        let mapped: Vec<&str> = serde_json::from_str::<Vec<String>>(&m.file_ids)
            .unwrap_or_default()
            .iter()
            .filter_map(|old| file_ids.get(old.as_str()).map(String::as_str))
            .collect();
        let reactions = if m.reactions.is_empty() {
            "[]"
        } else {
            m.reactions.as_str()
        };
        sqlx::query(
            "INSERT INTO slack_messages (thread_id, ts, seq, user_id, bot_id, author_name, \
             author_icon_url, subtype, text_raw, text_vi, src_hash, translate_status, \
             translate_error, edited_ts, reactions, file_ids) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?)",
        )
        .bind(&id)
        .bind(&m.ts)
        .bind(m.seq)
        .bind(&m.user_id)
        .bind(&m.bot_id)
        .bind(&m.author_name)
        .bind(&m.author_icon_url)
        .bind(&m.subtype)
        .bind(&m.text_raw)
        .bind(&m.text_vi)
        .bind(&m.src_hash)
        .bind(&m.translate_status)
        .bind(&m.edited_ts)
        .bind(reactions)
        .bind(serde_json::to_string(&mapped).unwrap_or_else(|_| "[]".into()))
        .execute(&mut *tx)
        .await
        .map_err(err)?;
    }
    tx.commit().await.map_err(err)?;
    Ok((Upsert::Created, id))
}

/// Id of the row of `table` whose `label` matches; `None` for no label or no match.
pub(crate) async fn id_by_label(
    db: &Db,
    table: &str,
    label: &Option<String>,
) -> Result<Option<String>, String> {
    match label {
        Some(label) => id_by(db, table, "label", label).await,
        None => Ok(None),
    }
}

/// Match a project by path, then by name. A new project needs its folder: it is created when
/// `create_missing_dirs` is set, the project is skipped otherwise. Links (skills, rules, groups,
/// MCP / VPS servers) are added, never removed. Returns the local project id and
/// per-link problems.
async fn import_project(
    db: &Db,
    entry: &ProjectEntry,
    create_missing_dirs: bool,
) -> Result<(Upsert, String, Vec<String>), String> {
    let err = |e: sqlx::Error| e.to_string();
    let mut warnings = Vec::new();
    let local = match id_by(db, "projects", "path", &entry.path).await? {
        Some(id) => Some(id),
        None => id_by(db, "projects", "name", &entry.name).await?,
    };
    let path = match &local {
        Some(id) => sqlx::query_scalar::<_, String>("SELECT path FROM projects WHERE id = ?")
            .bind(id)
            .fetch_one(db)
            .await
            .map_err(err)?,
        None => entry.path.clone(),
    };
    if !Path::new(&path).is_dir() {
        if !create_missing_dirs {
            if local.is_none() {
                return Err(format!(
                    "folder {path} does not exist on this machine (turn on \"create missing project folders\")"
                ));
            }
            warnings.push(format!("folder {path} does not exist"));
        } else {
            std::fs::create_dir_all(&path).map_err(|e| format!("could not create {path}: {e}"))?;
        }
    }

    let (id, mut outcome) = match local {
        Some(id) => {
            let changed = update_project_row(db, &id, entry, ProjectApply::Merge).await?;
            (
                id,
                if changed {
                    Upsert::Updated
                } else {
                    Upsert::Unchanged
                },
            )
        }
        None => {
            let id = insert_project_row(db, entry, &path).await?;
            update_project_row(db, &id, entry, ProjectApply::Merge).await?;
            (id, Upsert::Created)
        }
    };
    let mut touched = apply_project_repos(db, &id, entry, ProjectApply::Merge).await?;

    let mut links = Vec::new();
    touched |= apply_project_links(db, &id, entry, ProjectApply::Merge, &mut links).await?;
    warnings.extend(links.iter().map(ToString::to_string));

    if touched && outcome == Upsert::Unchanged {
        outcome = Upsert::Updated;
    }
    Ok((outcome, id, warnings))
}

/// How a project entry lands on a local project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectApply {
    /// Backup import: adds, never removes; a value the export left empty keeps the local one.
    Merge,
    /// Device sync: exactly the source's name, settings, links and repos. A value cleared there
    /// is cleared here when the entry lists every field (`complete`); an account / board not on
    /// this machine keeps the local one.
    Exact,
}

/// Insert a bare project row for `entry` at `path` (its settings and links come after, from
/// [`update_project_row`] / [`apply_project_links`]). Its id is the entry's when free here. A
/// path another project already has here is refused (paths are unique).
pub(crate) async fn insert_project_row(
    db: &Db,
    entry: &ProjectEntry,
    path: &str,
) -> Result<String, String> {
    let err = |e: sqlx::Error| e.to_string();
    if let Some(other) = id_by(db, "projects", "path", path).await? {
        let name: String = sqlx::query_scalar("SELECT name FROM projects WHERE id = ?")
            .bind(&other)
            .fetch_one(db)
            .await
            .map_err(err)?;
        return Err(format!("folder {path} is already project '{name}' here"));
    }
    let id = free_id(db, "projects", &entry.id).await;
    let position: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(position), -1) + 1 FROM projects")
        .fetch_one(db)
        .await
        .map_err(err)?;
    let created_at = if entry.created_at.is_empty() {
        chrono::Utc::now().to_rfc3339()
    } else {
        entry.created_at.clone()
    };
    sqlx::query(
        "INSERT INTO projects (id, name, path, default_engine, created_at, position) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&entry.name)
    .bind(path)
    .bind(&entry.default_engine)
    .bind(&created_at)
    .bind(position)
    .execute(db)
    .await
    .map_err(err)?;
    Ok(id)
}

/// Overwrite the project row's settings (engine, GitHub repo / board, default accounts, worktree
/// defaults; with [`ProjectApply::Exact`] also its name) with `entry`. Accounts unknown here keep
/// the local ones; how an empty value lands depends on `mode`. Returns whether anything changed.
pub(crate) async fn update_project_row(
    db: &Db,
    id: &str,
    entry: &ProjectEntry,
    mode: ProjectApply,
) -> Result<bool, String> {
    let err = |e: sqlx::Error| e.to_string();
    let exact = mode == ProjectApply::Exact;
    let clears = exact && entry.complete;
    // (column, None = keep the local value | Some(value) = set it).
    let mut sets: Vec<(&str, Option<Option<String>>)> =
        vec![("default_engine", Some(Some(entry.default_engine.clone())))];
    if exact && !entry.name.trim().is_empty() {
        sets.push(("name", Some(Some(entry.name.clone()))));
    }
    let plain = |v: &Option<String>| (v.is_some() || clears).then(|| v.clone());
    sets.push(("github_owner", plain(&entry.github_owner)));
    sets.push(("github_repo", plain(&entry.github_repo)));
    sets.push(("worktree_base_branch", plain(&entry.worktree_base_branch)));
    sets.push(("worktree_setup_cmd", plain(&entry.worktree_setup_cmd)));
    for (col, table, label) in [
        (
            "github_account_id",
            "github_accounts",
            &entry.github_account,
        ),
        (
            "gitlab_account_id",
            "gitlab_accounts",
            &entry.gitlab_account,
        ),
        ("aws_account_id", "aws_accounts", &entry.aws_account),
        ("azure_account_id", "azure_accounts", &entry.azure_account),
        (
            "cloudflare_account_id",
            "cloudflare_accounts",
            &entry.cloudflare_account,
        ),
        (
            "claude_account_id",
            "claude_accounts",
            &entry.claude_account,
        ),
        ("codex_account_id", "codex_accounts", &entry.codex_account),
    ] {
        let value = match label {
            None if clears => Some(None),
            None => None,
            // An account not on this machine keeps the local link.
            Some(label) => id_by(db, table, "label", label).await?.map(Some),
        };
        sets.push((col, value));
    }
    let mut changed = false;
    for (col, value) in sets {
        let Some(value) = value else { continue };
        changed |= sqlx::query(&format!(
            "UPDATE projects SET {col} = ? WHERE id = ? AND {col} IS NOT ?"
        ))
        .bind(&value)
        .bind(id)
        .bind(&value)
        .execute(db)
        .await
        .map_err(err)?
        .rows_affected()
            > 0;
    }
    let no_board = entry
        .github_project_board_url
        .as_deref()
        .is_none_or(str::is_empty);
    let board = if clears && no_board {
        sqlx::query("UPDATE projects SET github_board_id = NULL WHERE id = ? AND github_board_id IS NOT NULL")
            .bind(id)
            .execute(db)
            .await
            .map_err(err)?
            .rows_affected()
            > 0
    } else {
        link_project_board(db, id, entry).await?
    };
    Ok(board || changed)
}

/// A repo's identity across machines: its GitHub / GitLab repo key, else its name.
pub(crate) fn repo_identity(r: &RepoEntry) -> String {
    let src = crate::device_sync::project_match::RepoKeySource::from(r);
    crate::device_sync::project_match::repo_keys_of(None, None, &[src], "")
        .into_iter()
        .next()
        .unwrap_or_else(|| format!("name:{}", r.name.trim().to_lowercase()))
}

/// Give project `id` the entry's repos. [`ProjectApply::Merge`] adds the missing ones (matched
/// by path or name). [`ProjectApply::Exact`] matches them by repo key (else name): a matched
/// repo keeps its local path and takes the source's name / provider fields, a missing one is
/// added at the entry's path, and a local repo the entry doesn't have is removed. Returns
/// whether anything changed.
pub(crate) async fn apply_project_repos(
    db: &Db,
    id: &str,
    entry: &ProjectEntry,
    mode: ProjectApply,
) -> Result<bool, String> {
    let err = |e: sqlx::Error| e.to_string();
    let mut touched = false;
    let insert = |repo: &RepoEntry| {
        let provider = if repo.provider.is_empty() {
            "github"
        } else {
            repo.provider.as_str()
        };
        sqlx::query(
            "INSERT INTO repos (id, project_id, name, path, github_owner, github_repo, created_at, \
             provider, gitlab_project_path, gitlab_project_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(id.to_string())
        .bind(repo.name.clone())
        .bind(repo.path.clone())
        .bind(repo.github_owner.clone())
        .bind(repo.github_repo.clone())
        .bind(repo.created_at.clone())
        .bind(provider.to_string())
        .bind(repo.gitlab_project_path.clone())
        .bind(repo.gitlab_project_id)
    };
    if mode == ProjectApply::Merge {
        for repo in &entry.repos {
            let exists: Option<String> = sqlx::query_scalar(
                "SELECT id FROM repos WHERE project_id = ? AND (path = ? OR name = ?) LIMIT 1",
            )
            .bind(id)
            .bind(&repo.path)
            .bind(&repo.name)
            .fetch_optional(db)
            .await
            .map_err(err)?;
            if exists.is_none() {
                insert(repo).execute(db).await.map_err(err)?;
                touched = true;
            }
        }
        return Ok(touched);
    }
    let local: Vec<(String, RepoEntry)> = sqlx::query(
        "SELECT id, name, path, github_owner, github_repo, provider, gitlab_project_path, gitlab_project_id, created_at \
         FROM repos WHERE project_id = ? ORDER BY created_at, id",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .map_err(err)?
    .iter()
    .map(|r| {
        (
            r.get("id"),
            RepoEntry {
                name: r.get("name"),
                path: r.get("path"),
                github_owner: r.get("github_owner"),
                github_repo: r.get("github_repo"),
                provider: r.get("provider"),
                gitlab_project_path: r.get("gitlab_project_path"),
                gitlab_project_id: r.get("gitlab_project_id"),
                created_at: r.get("created_at"),
            },
        )
    })
    .collect();
    let mut kept: Vec<&str> = Vec::new();
    for repo in &entry.repos {
        let key = repo_identity(repo);
        let free = |l: &&(String, RepoEntry)| !kept.contains(&l.0.as_str());
        let found = local
            .iter()
            .filter(free)
            .find(|(_, l)| repo_identity(l) == key)
            .or_else(|| local.iter().filter(free).find(|(_, l)| l.name == repo.name));
        match found {
            Some((rid, _)) => {
                kept.push(rid);
                let provider = if repo.provider.is_empty() {
                    "github"
                } else {
                    repo.provider.as_str()
                };
                touched |= sqlx::query(
                    "UPDATE repos SET name = ?, provider = ?, github_owner = ?, github_repo = ?, \
                     gitlab_project_path = ?, gitlab_project_id = ? WHERE id = ? AND (name IS NOT ? OR \
                     provider IS NOT ? OR github_owner IS NOT ? OR github_repo IS NOT ? OR \
                     gitlab_project_path IS NOT ? OR gitlab_project_id IS NOT ?)",
                )
                .bind(&repo.name)
                .bind(provider)
                .bind(&repo.github_owner)
                .bind(&repo.github_repo)
                .bind(&repo.gitlab_project_path)
                .bind(repo.gitlab_project_id)
                .bind(rid)
                .bind(&repo.name)
                .bind(provider)
                .bind(&repo.github_owner)
                .bind(&repo.github_repo)
                .bind(&repo.gitlab_project_path)
                .bind(repo.gitlab_project_id)
                .execute(db)
                .await
                .map_err(err)?
                .rows_affected()
                    > 0;
            }
            None => {
                insert(repo).execute(db).await.map_err(err)?;
                touched = true;
            }
        }
    }
    for (rid, _) in local
        .iter()
        .filter(|(rid, _)| !kept.contains(&rid.as_str()))
    {
        super::projects::remove_repo_inner(db, rid).await?;
        touched = true;
    }
    Ok(touched)
}

/// Enable the entry's board on the project: the board of that URL under the board's
/// account (else the project's default account), created from the entry's mapping
/// when missing. No board in the entry, or no such account here, keeps the local
/// one. Returns whether the project's board changed.
async fn link_project_board(db: &Db, id: &str, entry: &ProjectEntry) -> Result<bool, String> {
    let err = |e: sqlx::Error| e.to_string();
    let Some(url) = entry
        .github_project_board_url
        .as_deref()
        .filter(|u| !u.is_empty())
    else {
        return Ok(false);
    };
    let account = match id_by_label(db, "github_accounts", &entry.github_board_account).await? {
        Some(a) => Some(a),
        None => id_by_label(db, "github_accounts", &entry.github_account).await?,
    };
    let Some(account) = account else {
        return Ok(false);
    };
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM github_boards WHERE account_id = ? AND url = ?")
            .bind(&account)
            .bind(url)
            .fetch_optional(db)
            .await
            .map_err(err)?;
    let board = match (existing, &entry.github_project_field_mappings) {
        (Some(b), _) => b,
        (None, Some(m)) => {
            super::github_boards::upsert_board(db, &account, url, "", m)
                .await?
                .0
        }
        (None, None) => return Ok(false),
    };
    Ok(sqlx::query(
        "UPDATE projects SET github_board_id = ? WHERE id = ? AND github_board_id IS NOT ?",
    )
    .bind(&board)
    .bind(id)
    .bind(&board)
    .execute(db)
    .await
    .map_err(err)?
    .rows_affected()
        > 0)
}

/// A project link `apply_project_links` could not switch on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkWarning {
    /// `mcpServer`, `vpsServer`, `githubAccount`, `skillGroup`, `skill`, `rule`…; empty for a
    /// failure applying an item that exists.
    pub kind: &'static str,
    pub name: String,
    /// `None`: the linked item doesn't exist here.
    pub error: Option<String>,
}

impl LinkWarning {
    fn missing(kind: &'static str, name: &str) -> Self {
        Self {
            kind,
            name: name.to_string(),
            error: None,
        }
    }

    fn failed(name: &str, error: String) -> Self {
        Self {
            kind: "",
            name: name.to_string(),
            error: Some(error),
        }
    }
}

impl std::fmt::Display for LinkWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.error {
            None => write!(f, "{} '{}' not found", self.kind, self.name),
            Some(e) => write!(f, "'{}': {e}", self.name),
        }
    }
}

/// Switch on for project `id` everything `entry` links to (MCP / VPS servers, git and cloud
/// accounts, skill / rule groups, skills, rules, claude.ai connector levels), matched by name /
/// label. [`ProjectApply::Merge`] only adds; [`ProjectApply::Exact`] also removes what the entry
/// doesn't list (VPS roles included), so the project ends up with exactly the entry's links —
/// minus the ones whose target isn't here. A link to something missing here becomes a warning.
/// Returns whether anything changed.
pub(crate) async fn apply_project_links(
    db: &Db,
    id: &str,
    entry: &ProjectEntry,
    mode: ProjectApply,
    warnings: &mut Vec<LinkWarning>,
) -> Result<bool, String> {
    let err = |e: sqlx::Error| e.to_string();
    let exact = mode == ProjectApply::Exact;
    let id = id.to_string();
    let mut touched = false;
    let now = chrono::Utc::now().to_rfc3339();
    let mut want_mcp: Vec<String> = Vec::new();
    for name in &entry.mcp_servers {
        match id_by(db, "mcp_servers", "name", name).await? {
            Some(server_id) => {
                touched |= sqlx::query(
                    "INSERT OR IGNORE INTO project_mcp_servers (project_id, server_id, enabled_at) \
                     VALUES (?, ?, ?)",
                )
                .bind(&id)
                .bind(&server_id)
                .bind(&now)
                .execute(db)
                .await
                .map_err(err)?
                .rows_affected()
                    > 0;
                want_mcp.push(server_id);
            }
            None => warnings.push(LinkWarning::missing("mcpServer", name)),
        }
    }
    if exact {
        let have: Vec<String> =
            sqlx::query_scalar("SELECT server_id FROM project_mcp_servers WHERE project_id = ?")
                .bind(&id)
                .fetch_all(db)
                .await
                .map_err(err)?;
        for server_id in have.iter().filter(|h| !want_mcp.contains(h)) {
            sqlx::query("DELETE FROM project_mcp_servers WHERE project_id = ? AND server_id = ?")
                .bind(&id)
                .bind(server_id)
                .execute(db)
                .await
                .map_err(err)?;
            touched = true;
        }
    }

    let mut want_servers: Vec<(String, String)> = Vec::new();
    for link in &entry.servers {
        match id_by(db, "servers", "label", &link.server).await? {
            Some(server_id) => {
                touched |= sqlx::query(
                    "INSERT OR IGNORE INTO project_servers (project_id, server_id, role, created_at) \
                     VALUES (?, ?, ?, ?)",
                )
                .bind(&id)
                .bind(&server_id)
                .bind(&link.role)
                .bind(&now)
                .execute(db)
                .await
                .map_err(err)?
                .rows_affected()
                    > 0;
                want_servers.push((server_id, link.role.clone()));
            }
            None => warnings.push(LinkWarning::missing("vpsServer", &link.server)),
        }
    }
    if exact {
        let have: Vec<(String, String)> =
            sqlx::query_as("SELECT server_id, role FROM project_servers WHERE project_id = ?")
                .bind(&id)
                .fetch_all(db)
                .await
                .map_err(err)?;
        // A role changed there: the old (server, role) row goes, the new one was added above.
        for (server_id, role) in have.iter().filter(|h| !want_servers.contains(h)) {
            sqlx::query(
                "DELETE FROM project_servers WHERE project_id = ? AND server_id = ? AND role = ?",
            )
            .bind(&id)
            .bind(server_id)
            .bind(role)
            .execute(db)
            .await
            .map_err(err)?;
            touched = true;
        }
    }

    // Enabled git / cloud accounts: the listed ones plus the default (and an old
    // backup's reviewer), so the default stays inside the enabled set.
    for (provider, table, labels) in [
        (
            super::project_git_accounts::GITHUB,
            "github_accounts",
            entry
                .github_accounts
                .iter()
                .chain(&entry.github_account)
                .chain(&entry.github_reviewer_account)
                .collect::<Vec<_>>(),
        ),
        (
            super::project_git_accounts::GITLAB,
            "gitlab_accounts",
            entry
                .gitlab_accounts
                .iter()
                .chain(&entry.gitlab_account)
                .collect(),
        ),
        (
            super::project_git_accounts::AWS,
            "aws_accounts",
            entry
                .aws_accounts
                .iter()
                .chain(&entry.aws_account)
                .collect(),
        ),
        (
            super::project_git_accounts::AZURE,
            "azure_accounts",
            entry
                .azure_accounts
                .iter()
                .chain(&entry.azure_account)
                .collect(),
        ),
        (
            super::project_git_accounts::CLOUDFLARE,
            "cloudflare_accounts",
            entry
                .cloudflare_accounts
                .iter()
                .chain(&entry.cloudflare_account)
                .collect(),
        ),
    ] {
        let mut labels = labels;
        labels.sort();
        labels.dedup();
        let kind = match table {
            "github_accounts" => "githubAccount",
            "gitlab_accounts" => "gitlabAccount",
            "aws_accounts" => "awsAccount",
            "azure_accounts" => "azureAccount",
            _ => "cloudflareAccount",
        };
        let mut want: Vec<String> = Vec::new();
        for label in labels {
            match id_by(db, table, "label", label).await? {
                Some(account_id) => {
                    touched |=
                        super::project_git_accounts::enable(db, provider, &id, &account_id).await?;
                    want.push(account_id);
                }
                None => warnings.push(LinkWarning::missing(kind, label)),
            }
        }
        if exact {
            let have: Vec<String> = sqlx::query_scalar(&format!(
                "SELECT account_id FROM project_{table} WHERE project_id = ?"
            ))
            .bind(&id)
            .fetch_all(db)
            .await
            .map_err(err)?;
            for account_id in have.iter().filter(|h| !want.contains(h)) {
                super::project_git_accounts::set_enabled(db, provider, &id, account_id, false)
                    .await?;
                touched = true;
            }
        }
        super::project_git_accounts::repair_defaults(db, provider, Some(&id)).await?;
    }

    // Groups first: enabling one applies its members (as group-owned, not manual); disabling one
    // removes the members nothing else keeps.
    for (kind, names) in [
        (GroupKind::Skill, &entry.skill_groups),
        (GroupKind::Rule, &entry.rule_groups),
    ] {
        let (groups_table, link_table, missing_kind) = match kind {
            GroupKind::Skill => ("skill_groups", "project_skill_groups", "skillGroup"),
            GroupKind::Rule => ("rule_groups", "project_rule_groups", "ruleGroup"),
        };
        let mut want: Vec<String> = Vec::new();
        for name in names {
            match id_by(db, groups_table, "name", name).await? {
                Some(group_id) => want.push(group_id),
                None => warnings.push(LinkWarning::missing(missing_kind, name)),
            }
        }
        if exact {
            let have: Vec<String> = sqlx::query_scalar(&format!(
                "SELECT group_id FROM {link_table} WHERE project_id = ?"
            ))
            .bind(&id)
            .fetch_all(db)
            .await
            .map_err(err)?;
            for group_id in have.iter().filter(|h| !want.contains(h)) {
                let out = crate::commands::groups::disable_group_for_project_inner(
                    db, kind, &id, group_id,
                )
                .await?;
                for failure in out.failures {
                    warnings.push(LinkWarning::failed(&failure.item_name, failure.error));
                }
                touched = true;
            }
        }
        for group_id in &want {
            let enabled: Option<i64> = sqlx::query_scalar(&format!(
                "SELECT 1 FROM {link_table} WHERE project_id = ? AND group_id = ?"
            ))
            .bind(&id)
            .bind(group_id)
            .fetch_optional(db)
            .await
            .map_err(err)?;
            if enabled.is_some() {
                continue;
            }
            let applied = crate::commands::groups::enable_group(db, kind, &id, group_id).await?;
            for failure in applied.failures {
                warnings.push(LinkWarning::failed(&failure.item_name, failure.error));
            }
            touched = true;
        }
    }

    for (is_skill, items) in [(true, &entry.skills), (false, &entry.rules)] {
        let (items_table, link_table, item_col, missing_kind, group_kind) = if is_skill {
            (
                "skills",
                "project_skills",
                "skill_id",
                "skill",
                GroupKind::Skill,
            )
        } else {
            ("rules", "project_rules", "rule_id", "rule", GroupKind::Rule)
        };
        for item in items {
            let Some(item_id) = id_by(db, items_table, "name", &item.name).await? else {
                warnings.push(LinkWarning::missing(missing_kind, &item.name));
                continue;
            };
            let manual: Option<i64> = sqlx::query_scalar(&format!(
                "SELECT manual FROM {link_table} WHERE project_id = ? AND {item_col} = ?"
            ))
            .bind(&id)
            .bind(&item_id)
            .fetch_optional(db)
            .await
            .map_err(err)?;
            // Already applied (and at least as "manual" as the export says).
            if manual.is_some_and(|m| m != 0 || !item.manual) {
                // Exact: hand-picked here but only group-owned there — drop the manual flag when
                // an enabled group still keeps it.
                if exact
                    && manual == Some(1)
                    && !item.manual
                    && crate::commands::groups::claimed_by_enabled_group(
                        db, group_kind, &id, &item_id,
                    )
                    .await?
                {
                    sqlx::query(&format!("UPDATE {link_table} SET manual = 0 WHERE project_id = ? AND {item_col} = ?"))
                        .bind(&id)
                        .bind(&item_id)
                        .execute(db)
                        .await
                        .map_err(err)?;
                    touched = true;
                }
                continue;
            }
            let applied = if is_skill {
                crate::commands::projects::apply_skill_to_project(db, &id, &item_id, item.manual)
                    .await
            } else {
                rules::apply_rule_to_project(db, &id, &item_id, item.manual).await
            };
            match applied {
                Ok(()) => touched = true,
                Err(e) => warnings.push(LinkWarning::failed(&item.name, e)),
            }
        }
        if exact {
            let have: Vec<(String, String)> = sqlx::query_as(&format!(
                "SELECT l.{item_col}, i.name FROM {link_table} l JOIN {items_table} i ON i.id = l.{item_col} WHERE l.project_id = ?"
            ))
            .bind(&id)
            .fetch_all(db)
            .await
            .map_err(err)?;
            for (item_id, name) in have
                .iter()
                .filter(|(_, n)| !items.iter().any(|i| &i.name == n))
            {
                let r = if is_skill {
                    crate::commands::projects::unlink_skill_from_project(db, &id, item_id).await
                } else {
                    rules::unlink_rule_from_project(db, &id, item_id).await
                };
                match r {
                    Ok(()) => touched = true,
                    Err(e) => warnings.push(LinkWarning::failed(name, e)),
                }
            }
        }
    }

    // claude.ai connector levels: only for connectors this machine knows (seen on one of its
    // Claude accounts); the others wait until they show up here.
    let mut want_conn: Vec<&str> = Vec::new();
    for c in &entry.claude_connectors {
        if !matches!(c.access.as_str(), "off" | "read" | "full") {
            continue;
        }
        if id_by(db, "claude_connectors", "id", &c.id).await?.is_none() {
            let name = if c.name.is_empty() { &c.id } else { &c.name };
            warnings.push(LinkWarning::missing("claudeConnector", name));
            continue;
        }
        want_conn.push(&c.id);
        let sql = if exact {
            "INSERT INTO project_claude_connectors (project_id, connector_id, access) VALUES (?, ?, ?) \
             ON CONFLICT (project_id, connector_id) DO UPDATE SET access = excluded.access \
             WHERE project_claude_connectors.access IS NOT excluded.access"
        } else {
            "INSERT OR IGNORE INTO project_claude_connectors (project_id, connector_id, access) VALUES (?, ?, ?)"
        };
        touched |= sqlx::query(sql)
            .bind(&id)
            .bind(&c.id)
            .bind(&c.access)
            .execute(db)
            .await
            .map_err(err)?
            .rows_affected()
            > 0;
    }
    // An older peer doesn't send them: its silence clears nothing.
    if exact && entry.complete {
        let have: Vec<String> = sqlx::query_scalar(
            "SELECT connector_id FROM project_claude_connectors WHERE project_id = ?",
        )
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(err)?;
        for cid in have.iter().filter(|h| !want_conn.contains(&h.as_str())) {
            sqlx::query(
                "DELETE FROM project_claude_connectors WHERE project_id = ? AND connector_id = ?",
            )
            .bind(&id)
            .bind(cid)
            .execute(db)
            .await
            .map_err(err)?;
            touched = true;
        }
    }

    Ok(touched)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs<'a>(entries: &[&'a AwsEntry], payload: &SecretPayload) -> Vec<AwsProfileInput<'a>> {
        entries
            .iter()
            .map(|e| AwsProfileInput::from_payload(e, payload))
            .collect()
    }

    fn scratch_aws(tag: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!(
                "devdy-aws-{tag}-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
            ))
            .join(".aws")
            .join("config")
    }

    fn aws_entry(v: serde_json::Value) -> AwsEntry {
        serde_json::from_value(v).unwrap()
    }

    /// A role profile sourcing from an access-key profile travels with the source's keys
    /// (sealed payload, `aws_source_keys`) and is recreated whole.
    #[test]
    fn role_chain_profiles_are_recreated_with_their_source_keys() {
        let path = scratch_aws("role-chain");
        let entry = aws_entry(serde_json::json!({
            "id": "r1", "label": "prod", "auth_method": "profile", "region": "eu-west-1",
            "profile_name": "prod-admin",
            "profile_config": {
                "profile": { "role_arn": "arn:aws:iam::111122223333:role/Admin", "source_profile": "base", "region": "eu-west-1" },
                "sources": { "base": { "profile": { "region": "eu-west-1" } } }
            }
        }));
        let payload: SecretPayload = serde_json::from_value(serde_json::json!({
            "aws_source_keys": { "r1": { "base": { "accessKeyId": "AKIAEXAMPLEBASE00001", "secretAccessKey": "base/Secret" } } }
        }))
        .unwrap();
        // Without the source's keys nothing is written.
        let out = ensure_aws_profiles_at(&path, &inputs(&[&entry], &SecretPayload::default()));
        assert!(out[0].result.is_err(), "{:?}", out[0].result);
        assert!(!path.exists());
        let out = ensure_aws_profiles_at(&path, &inputs(&[&entry], &payload));
        assert_eq!(out[0].result, Ok(ProfileMerge::Added));
        assert!(!out[0].needs_login && !out[0].has_keys && !out[0].not_carried);
        let config = std::fs::read_to_string(&path).unwrap();
        let back = crate::commands::aws_sso::profile_def_from_text(&config, "prod-admin").unwrap();
        assert_eq!(Some(back), entry.profile_config);
        let creds = std::fs::read_to_string(path.with_file_name("credentials")).unwrap();
        assert!(creds.contains("[base]\naws_access_key_id = AKIAEXAMPLEBASE00001\n"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    /// Another machine's `default` profile is written under a Devdy name (this machine keeps
    /// its own default) and the account is pointed at it.
    #[tokio::test]
    async fn a_default_profile_is_written_under_a_devdy_name() {
        let path = scratch_aws("default");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mine = "[default]\nregion = us-east-1\n";
        std::fs::write(&path, mine).unwrap();
        let entry = aws_entry(serde_json::json!({
            "id": "d1", "label": "Team Prod", "auth_method": "profile", "region": "eu-west-1",
            "profile_name": "default",
            "profile_config": { "profile": {
                "sso_start_url": "https://corp.awsapps.com/start", "sso_region": "eu-west-1",
                "sso_account_id": "111122223333", "sso_role_name": "Admin"
            } }
        }));
        let out = ensure_aws_profiles_at(&path, &inputs(&[&entry], &SecretPayload::default()));
        assert_eq!(out[0].result, Ok(ProfileMerge::Added));
        assert_eq!(out[0].profile, "devdy-team-prod");
        assert_eq!(out[0].renamed_from.as_deref(), Some("default"));
        assert_eq!(out[0].login_profile, "devdy-team-prod");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with(mine) && text.contains("[profile devdy-team-prod]"),
            "{text}"
        );

        let db = test_db().await;
        sqlx::query("INSERT INTO aws_accounts (id, label, auth_method, region, profile_name, created_at) VALUES ('x', 'Team Prod', 'profile', 'eu-west-1', 'default', 'c')")
            .execute(&db)
            .await
            .unwrap();
        apply_aws_profile_renames(&db, &out).await.unwrap();
        let name: String =
            sqlx::query_scalar("SELECT profile_name FROM aws_accounts WHERE id = 'x'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(name, "devdy-team-prod");

        // This machine's default already is that profile: kept, nothing renamed.
        let same = "[default]\nsso_start_url = https://corp.awsapps.com/start\nsso_region = eu-west-1\nsso_account_id = 111122223333\nsso_role_name = Admin\n";
        std::fs::write(&path, same).unwrap();
        let out = ensure_aws_profiles_at(&path, &inputs(&[&entry], &SecretPayload::default()));
        assert_eq!(
            (out[0].profile.as_str(), &out[0].result),
            ("default", &Ok(ProfileMerge::Unchanged))
        );
        assert!(out[0].renamed_from.is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    /// Import path for an access-key profile: keys come from the sealed payload
    /// (`aws_keys`, keyed by the exported account id) and land in `credentials`.
    #[test]
    fn imported_access_key_profiles_get_their_keys() {
        let dir = std::env::temp_dir().join(format!(
            "devdy-aws-keys-import-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let path = dir.join(".aws").join("config");
        let entry: AwsEntry = serde_json::from_value(serde_json::json!({
            "id": "m1", "label": "malme", "auth_method": "profile",
            "region": "ap-northeast-1", "profile_name": "malme",
            "profile_config": { "profile": { "region": "ap-northeast-1" } }
        }))
        .unwrap();
        // Sealed payload as it travels: JSON, older payloads have no aws_keys.
        let old: SecretPayload = serde_json::from_str("{}").unwrap();
        assert!(old.aws_keys.is_empty());
        let payload: SecretPayload = serde_json::from_value(serde_json::json!({
            "aws_keys": { "m1": {
                "accessKeyId": "AKIAEXAMPLEMALME0001",
                "secretAccessKey": "s3cr3t/Malme+Key"
            } }
        }))
        .unwrap();

        // Without the keys nothing is written for it.
        let out = ensure_aws_profiles_at(&path, &inputs(&[&entry], &old));
        assert!(out[0].result.is_err());
        assert!(!path.exists());

        let out = ensure_aws_profiles_at(&path, &inputs(&[&entry], &payload));
        assert_eq!(out[0].result, Ok(ProfileMerge::Added));
        assert!(!out[0].needs_login);
        let creds = std::fs::read_to_string(path.with_file_name("credentials")).unwrap();
        assert!(creds.contains("[malme]\naws_access_key_id = AKIAEXAMPLEMALME0001\naws_secret_access_key = s3cr3t/Malme+Key\n"));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("[profile malme]\nregion = ap-northeast-1\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Import path: an exported AWS entry (as JSON) recreates its SSO profile in a
    /// scratch config; key-based accounts and entries without a definition are skipped.
    #[test]
    fn imported_aws_entries_recreate_their_sso_profiles() {
        let dir = std::env::temp_dir().join(format!(
            "devdy-aws-import-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let path = dir.join(".aws").join("config");
        let entry: AwsEntry = serde_json::from_value(serde_json::json!({
            "id": "a1", "label": "yahagi-admin", "auth_method": "profile",
            "region": "ap-northeast-1", "profile_name": "malme-sso-ps-admin-229015218011",
            "profile_config": {
                "profile": {
                    "sso_session": "yahagi-admin", "sso_account_id": "229015218011",
                    "sso_role_name": "malme-sso-ps-admin"
                },
                "ssoSession": {
                    "sso_start_url": "https://d-956795daf5.awsapps.com/start/",
                    "sso_region": "ap-northeast-1",
                    "sso_registration_scopes": "sso:account:access"
                }
            }
        }))
        .unwrap();
        // An older bundle: no profile_config at all.
        let legacy: AwsEntry = serde_json::from_value(serde_json::json!({
            "id": "a2", "label": "malme", "auth_method": "profile",
            "region": "ap-northeast-1", "profile_name": "malme"
        }))
        .unwrap();
        assert!(legacy.profile_config.is_none());

        let none = SecretPayload::default();
        let out = ensure_aws_profiles_at(&path, &inputs(&[&entry, &legacy], &none));
        // The legacy entry carried no definition and this machine lacks the profile: said so.
        assert_eq!(out.len(), 2);
        assert!(out[1].not_carried && out[1].profile == "malme" && out[1].account == "malme");
        assert_eq!(out[0].account, "yahagi-admin");
        assert_eq!(out[0].profile, "malme-sso-ps-admin-229015218011");
        assert_eq!(out[0].start_url, "https://d-956795daf5.awsapps.com/start/");
        assert_eq!(out[0].result, Ok(ProfileMerge::Added));
        assert!(out[0].needs_login);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[profile malme-sso-ps-admin-229015218011]"));
        assert!(text.contains("[sso-session yahagi-admin]"));
        // Importing again changes nothing.
        let again = ensure_aws_profiles_at(&path, &inputs(&[&entry], &none));
        assert_eq!(again[0].result, Ok(ProfileMerge::Unchanged));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_rel_path_rejects_escapes() {
        assert_eq!(safe_rel_path("SKILL.md"), Some(PathBuf::from("SKILL.md")));
        assert_eq!(safe_rel_path("refs/a.md"), Some(PathBuf::from("refs/a.md")));
        assert_eq!(safe_rel_path("../evil"), None);
        assert_eq!(safe_rel_path("a/../../evil"), None);
        assert_eq!(safe_rel_path("/etc/passwd"), None);
        assert_eq!(safe_rel_path(""), None);
    }

    #[test]
    fn seal_round_trips_and_rejects_wrong_password() {
        let mut payload = SecretPayload::default();
        payload.github.insert("acc".into(), "ghp_secret".into());
        let sealed = seal(&payload, "correct horse").unwrap();
        assert!(!sealed.ciphertext.contains("ghp_secret"));
        let opened = open_sealed(&sealed, "correct horse").unwrap();
        assert_eq!(
            opened.github.get("acc").map(String::as_str),
            Some("ghp_secret")
        );
        assert!(open_sealed(&sealed, "wrong password").is_err());
    }

    async fn test_db() -> Db {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        pool
    }

    /// The default Claude / Codex / Google account follows the bundle: a new one only when this
    /// machine has none, an existing one when its copy is taken. Claude's provider / auth method
    /// only fill what this machine has not detected.
    #[tokio::test]
    async fn default_accounts_follow_the_bundle() {
        let db = test_db().await;
        let app_data = std::env::temp_dir().join(format!("devdy-acct-default-{}", Uuid::new_v4()));
        let default_of = |table: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, String>(&format!(
                    "SELECT label FROM {table} WHERE is_default = 1"
                ))
                .fetch_all(&db)
                .await
                .unwrap()
            }
        };
        sqlx::query(
            "INSERT INTO claude_accounts (id, label, config_dir, status, is_default, auth_method, created_at) \
             VALUES ('11111111-1111-4111-8111-111111111111', 'home', '/x/home', 'ok', 1, 'oauth_token', 'c')",
        )
        .execute(&db)
        .await
        .unwrap();
        let work = |is_default| ClaudeEntry {
            id: "22222222-2222-4222-8222-222222222222".into(),
            label: "work".into(),
            is_default,
            api_provider: Some("firstParty".into()),
            auth_method: Some("claude.ai".into()),
        };
        // New, default there, but this machine has a default: it stays.
        assert!(matches!(
            import_claude(Some(&app_data), &db, &work(true)).await,
            Ok(Upsert::Created)
        ));
        assert_eq!(default_of("claude_accounts").await, ["home"]);
        let provider: Option<String> =
            sqlx::query_scalar("SELECT api_provider FROM claude_accounts WHERE label = 'work'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(provider.as_deref(), Some("firstParty"));
        // Taken again (existing): the default moves.
        assert!(matches!(
            import_claude(Some(&app_data), &db, &work(true)).await,
            Ok(Upsert::Updated)
        ));
        assert_eq!(default_of("claude_accounts").await, ["work"]);
        assert!(matches!(
            import_claude(Some(&app_data), &db, &work(true)).await,
            Ok(Upsert::Unchanged)
        ));
        // Not the default there: never clears it here.
        assert!(matches!(
            import_claude(Some(&app_data), &db, &work(false)).await,
            Ok(Upsert::Unchanged)
        ));
        assert_eq!(default_of("claude_accounts").await, ["work"]);
        // A detected value is never overwritten; a missing one is filled.
        let home = ClaudeEntry {
            id: "11111111-1111-4111-8111-111111111111".into(),
            label: "home".into(),
            is_default: false,
            api_provider: Some("bedrock".into()),
            auth_method: Some("api_key".into()),
        };
        assert!(matches!(
            import_claude(Some(&app_data), &db, &home).await,
            Ok(Upsert::Updated)
        ));
        let (provider, method): (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT api_provider, auth_method FROM claude_accounts WHERE label = 'home'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(
            (provider.as_deref(), method.as_deref()),
            (Some("bedrock"), Some("oauth_token"))
        );

        // Codex: no default here yet → the new default one takes it; a second one doesn't.
        let codex = |id: &str, label: &str, is_default| CodexEntry {
            id: id.into(),
            label: label.into(),
            is_default,
        };
        let a = codex("33333333-3333-4333-8333-333333333333", "a", true);
        let b = codex("44444444-4444-4444-8444-444444444444", "b", true);
        assert!(matches!(
            import_codex(Some(&app_data), &db, &a).await,
            Ok(Upsert::Created)
        ));
        assert!(matches!(
            import_codex(Some(&app_data), &db, &b).await,
            Ok(Upsert::Created)
        ));
        assert_eq!(default_of("codex_accounts").await, ["a"]);
        assert!(matches!(
            import_codex(Some(&app_data), &db, &b).await,
            Ok(Upsert::Updated)
        ));
        assert_eq!(default_of("codex_accounts").await, ["b"]);

        // Google: an existing account taken as the default there becomes it here.
        sqlx::query(
            "INSERT INTO google_accounts (id, label, email, is_default, created_at) VALUES \
             ('g1', 'one', 'one@example.com', 1, 'c'), ('g2', 'two', 'two@example.com', 0, 'c')",
        )
        .execute(&db)
        .await
        .unwrap();
        let two = GoogleEntry {
            id: "g2".into(),
            label: "two".into(),
            email: Some("two@example.com".into()),
            scope: None,
            is_default: true,
        };
        assert!(matches!(
            import_google(&db, &two, None).await,
            Ok(Upsert::Updated)
        ));
        assert_eq!(default_of("google_accounts").await, ["two"]);
        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[tokio::test]
    async fn account_imports_only_take_uuid_ids() {
        let db = test_db().await;
        let app_data = std::env::temp_dir().join(format!("devdy-acct-import-{}", Uuid::new_v4()));
        for bad in ["../../etc", "c1", "a/b", "00000000000040008000000000000001"] {
            let claude = ClaudeEntry {
                id: bad.into(),
                label: format!("cl {bad}"),
                is_default: false,
                api_provider: None,
                auth_method: None,
            };
            let codex = CodexEntry {
                id: bad.into(),
                label: format!("cx {bad}"),
                is_default: false,
            };
            assert!(matches!(
                import_claude(Some(&app_data), &db, &claude).await,
                Ok(Upsert::Unchanged)
            ));
            assert!(matches!(
                import_codex(Some(&app_data), &db, &codex).await,
                Ok(Upsert::Unchanged)
            ));
        }
        let n: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM claude_accounts) + (SELECT COUNT(*) FROM codex_accounts)",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(n, 0);
        assert!(!app_data.join("etc").exists());

        let id = Uuid::new_v4().to_string();
        let ok = CodexEntry {
            id: id.clone(),
            label: "Work".into(),
            is_default: false,
        };
        assert!(matches!(
            import_codex(Some(&app_data), &db, &ok).await,
            Ok(Upsert::Created)
        ));
        assert!(app_data
            .join("codex-accounts")
            .join(&id)
            .join("config.toml")
            .exists());
        let claude = ClaudeEntry {
            id: String::new(),
            label: "Fresh".into(),
            is_default: false,
            api_provider: None,
            auth_method: None,
        };
        assert!(matches!(
            import_claude(Some(&app_data), &db, &claude).await,
            Ok(Upsert::Created)
        ));
        let _ = std::fs::remove_dir_all(&app_data);
    }

    #[tokio::test]
    async fn notes_and_todos_merge_by_id_and_relink_projects() {
        let db = test_db().await;
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p-local', 'devdy', '/x/devdy', 'now')")
            .execute(&db)
            .await
            .unwrap();
        let mut note = NoteEntry {
            id: "n1".into(),
            title: "T".into(),
            content: "body".into(),
            position: 0,
            created_at: "c".into(),
            updated_at: "u".into(),
            // Same name, different path on the other machine → matched by name.
            project: Some(ProjectRef {
                name: "devdy".into(),
                path: "/other/devdy".into(),
                ..Default::default()
            }),
        };
        assert_eq!(import_note(&db, &note).await.unwrap(), Upsert::Created);
        assert_eq!(import_note(&db, &note).await.unwrap(), Upsert::Unchanged);
        note.content = "edited".into();
        note.project = None;
        assert_eq!(import_note(&db, &note).await.unwrap(), Upsert::Updated);
        let (content, project): (String, Option<String>) =
            sqlx::query_as("SELECT content, project_id FROM notes WHERE id = 'n1'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(content, "edited");
        // An unresolvable project keeps the local link.
        assert_eq!(project.as_deref(), Some("p-local"));

        let todo = TodoEntry {
            id: "t1".into(),
            text: "do".into(),
            done: true,
            position: 3,
            created_at: "c".into(),
            due_date: Some("2026-11-05".into()),
            project: None,
            focus: serde_json::json!({ "due_time": "15:00", "priority": 1, "estimate_min": 90 })
                .as_object()
                .unwrap()
                .clone(),
        };
        assert_eq!(import_todo(&db, &todo).await.unwrap(), Upsert::Created);
        assert_eq!(import_todo(&db, &todo).await.unwrap(), Upsert::Unchanged);
        let row: (Option<String>, i64, Option<i64>, String) = sqlx::query_as(
            "SELECT due_time, priority, estimate_min, status FROM todos WHERE id = 't1'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(row, (Some("15:00".into()), 1, Some(90), "todo".into()));
        let mut edited = todo;
        edited.focus.insert("priority".into(), 3.into());
        assert_eq!(import_todo(&db, &edited).await.unwrap(), Upsert::Updated);
    }

    #[tokio::test]
    async fn accounts_merge_by_label_without_touching_keychain() {
        let db = test_db().await;
        let entry = GithubEntry {
            id: "gh-1".into(),
            label: "work".into(),
            username: Some("me".into()),
            scopes: Some("repo".into()),
            boards: vec![],
        };
        assert_eq!(
            import_github(&db, &entry, None).await.unwrap(),
            Upsert::Created
        );
        assert_eq!(
            import_github(&db, &entry, None).await.unwrap(),
            Upsert::Unchanged
        );
        let renamed = GithubEntry {
            id: "gh-other".into(),
            username: Some("me2".into()),
            ..entry
        };
        assert_eq!(
            import_github(&db, &renamed, None).await.unwrap(),
            Upsert::Updated
        );
        let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM github_accounts")
            .fetch_all(&db)
            .await
            .unwrap();
        // Matched by label, so still one row, keeping the first id.
        assert_eq!(ids, vec!["gh-1".to_string()]);
    }

    #[tokio::test]
    async fn groups_merge_members_by_name() {
        let db = test_db().await;
        for (id, name) in [("s1", "alpha"), ("s2", "beta")] {
            sqlx::query("INSERT INTO skills (id, name, description, target, source_path, updated_at) VALUES (?, ?, 'd', 'claude', '/nowhere', 'now')")
                .bind(id)
                .bind(name)
                .execute(&db)
                .await
                .unwrap();
        }
        let group = GroupEntry {
            name: "core".into(),
            description: String::new(),
            color: None,
            members: vec!["alpha".into(), "missing".into()],
        };
        assert_eq!(
            import_group(&db, GroupKind::Skill, &group).await.unwrap(),
            Upsert::Created
        );
        let more = GroupEntry {
            members: vec!["beta".into()],
            ..group
        };
        assert_eq!(
            import_group(&db, GroupKind::Skill, &more).await.unwrap(),
            Upsert::Updated
        );
        let members: Vec<String> = sqlx::query_scalar(
            "SELECT m.skill_id FROM skill_group_members m JOIN skill_groups g ON g.id = m.group_id ORDER BY m.position",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        // Union: alpha kept, beta added, unknown names skipped.
        assert_eq!(members, vec!["s1".to_string(), "s2".to_string()]);
    }

    #[tokio::test]
    async fn slack_threads_round_trip_and_merge_by_key() {
        let source = test_db().await;
        sqlx::query(
            "INSERT INTO slack_threads (id, title, title_custom, position, created_at, updated_at, \
             team_id, channel_id, channel, thread_ts, fetch_status, reply_count, search_text) \
             VALUES ('th-1', 'Deploy', 1, 0, 'c', 'u', 'T1', 'C123', 'ops', '1700000000.000100', \
             'ready', 1, 'hello')",
        )
        .execute(&source)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO slack_files (id, thread_id, slack_file_id, message_ts, name, size, \
             file_path, download_status, created_at) VALUES ('f-1', 'th-1', 'F1', \
             '1700000000.000100', 'shot.png', 10, 'slack-threads/th-1/files/F1/shot.png', 'done', 'c')",
        )
        .execute(&source)
        .await
        .unwrap();
        for (ts, seq, vi, files) in [
            ("1700000000.000100", 0, Some("xin chào"), r#"["f-1"]"#),
            ("1700000000.000200", 1, None, "[]"),
        ] {
            sqlx::query(
                "INSERT INTO slack_messages (thread_id, ts, seq, user_id, text_raw, text_vi, src_hash, \
                 translate_status, file_ids) VALUES ('th-1', ?, ?, 'U1', 'hello', ?, 'h', ?, ?)",
            )
            .bind(ts)
            .bind(seq)
            .bind(vi)
            .bind(if vi.is_some() { "done" } else { "pending" })
            .bind(files)
            .execute(&source)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO slack_users (team_id, user_id, display_name, fetched_at) VALUES ('T1', 'U1', 'An', 'now')",
        )
        .execute(&source)
        .await
        .unwrap();

        let (threads, users, channels) = collect_slack(&source, None).await.unwrap();
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].messages.len(), 2);
        assert_eq!(threads[0].files.len(), 1);

        let target = test_db().await;
        let bundle = Bundle {
            format: FORMAT.into(),
            version: VERSION,
            exported_at: String::new(),
            app_version: String::new(),
            settings: BTreeMap::new(),
            skills: vec![],
            rules: vec![],
            skill_groups: vec![],
            rule_groups: vec![],
            mcp_servers: vec![],
            vps_servers: vec![],
            github_accounts: vec![],
            gitlab_accounts: vec![],
            aws_accounts: vec![],
            azure_accounts: vec![],
            cloudflare_accounts: vec![],
            google_accounts: vec![],
            claude_accounts: vec![],
            codex_accounts: vec![],
            notes: vec![],
            todos: vec![],
            slack_threads: threads,
            slack_users: users,
            slack_channels: channels,
            slack_accounts: vec![],
            slack_customers: vec![],
            projects: vec![],
            home_dir: None,
            secrets: None,
        };
        let mut report = ImportReport::default();
        import_slack_caches(&target, &bundle, &mut report).await;
        assert!(report.warnings.is_empty());
        let entry = &bundle.slack_threads[0];
        let (outcome, id) = import_slack_thread(&target, entry).await.unwrap();
        assert_eq!(outcome, Upsert::Created);
        assert_eq!(id, "th-1");

        let (status, title): (String, String) =
            sqlx::query_as("SELECT fetch_status, title FROM slack_threads WHERE id = 'th-1'")
                .fetch_one(&target)
                .await
                .unwrap();
        // Re-fetched after import so the attachments are downloaded again.
        assert_eq!((status.as_str(), title.as_str()), ("pending", "Deploy"));
        let (path, dl): (Option<String>, String) =
            sqlx::query_as("SELECT file_path, download_status FROM slack_files WHERE id = 'f-1'")
                .fetch_one(&target)
                .await
                .unwrap();
        assert_eq!((path, dl.as_str()), (None, "pending"));
        let file_ids: String =
            sqlx::query_scalar("SELECT file_ids FROM slack_messages WHERE seq = 0")
                .fetch_one(&target)
                .await
                .unwrap();
        assert_eq!(file_ids, r#"["f-1"]"#);

        // Same key again: nothing new.
        assert_eq!(
            import_slack_thread(&target, entry).await.unwrap().0,
            Upsert::Unchanged
        );
        // A local thread missing a translation gains it.
        sqlx::query(
            "UPDATE slack_messages SET text_vi = NULL, translate_status = 'pending' WHERE seq = 0",
        )
        .execute(&target)
        .await
        .unwrap();
        let (outcome, id) = import_slack_thread(&target, entry).await.unwrap();
        assert_eq!(outcome, Upsert::Updated);
        let vi: Option<String> = sqlx::query_scalar(
            "SELECT text_vi FROM slack_messages WHERE thread_id = ? AND seq = 0",
        )
        .bind(&id)
        .fetch_one(&target)
        .await
        .unwrap();
        assert_eq!(vi.as_deref(), Some("xin chào"));
    }

    #[test]
    fn remap_home_moves_paths_under_the_new_home() {
        let (a, b) = (Some("/Users/a"), Some("/Users/b"));
        assert_eq!(remap_home("/Users/a/work/x", a, b), "/Users/b/work/x");
        assert_eq!(remap_home("/Users/a", a, b), "/Users/b");
        // Only whole path components.
        assert_eq!(remap_home("/Users/ab/x", a, b), "/Users/ab/x");
        assert_eq!(remap_home("/opt/x", a, b), "/opt/x");
        assert_eq!(remap_home("/Users/a/x", a, None), "/Users/a/x");
    }

    #[tokio::test]
    async fn projects_round_trip_with_links_and_missing_folder() {
        let source = test_db().await;
        for sql in [
            "INSERT INTO github_accounts (id, label, created_at) VALUES ('gh1', 'work', 'c')",
            "INSERT INTO github_boards (id, account_id, url, title, field_mappings, created_at) \
             VALUES ('b1', 'gh1', 'https://board', 'Board', '{}', 'c')",
            "INSERT INTO projects (id, name, path, default_engine, created_at, github_board_id) \
             VALUES ('p1', 'shop', '/old/home/shop', 'codex', 'c', 'b1')",
            "INSERT INTO repos (id, project_id, name, path, created_at, provider) \
             VALUES ('r1', 'p1', 'api', '/old/home/shop/api', 'c', 'gitlab')",
            "INSERT INTO mcp_servers (id, name, transport, created_at) VALUES ('m1', 'slack', 'stdio', 'c')",
            "INSERT INTO project_mcp_servers (project_id, server_id, enabled_at) VALUES ('p1', 'm1', 'c')",
            "INSERT INTO servers (id, label, host, username, auth_method, created_at) \
             VALUES ('s1', 'prod', 'h', 'root', 'agent', 'c')",
            "INSERT INTO project_servers (project_id, server_id, role, created_at) VALUES ('p1', 's1', 'production', 'c')",
        ] {
            sqlx::query(sql).execute(&source).await.unwrap();
        }
        let mut projects = collect_projects(&source).await.unwrap();
        assert_eq!(projects.len(), 1);
        let home = std::env::temp_dir().join(format!("devdy-backup-{}", Uuid::new_v4()));
        let new_path = home.join("shop");
        projects[0].path = new_path.to_string_lossy().into_owned();

        let target = test_db().await;
        for sql in [
            "INSERT INTO github_accounts (id, label, created_at) VALUES ('gh9', 'work', 'c')",
            "INSERT INTO mcp_servers (id, name, transport, created_at) VALUES ('m9', 'slack', 'stdio', 'c')",
            "INSERT INTO servers (id, label, host, username, auth_method, created_at) \
             VALUES ('s9', 'prod', 'h', 'root', 'agent', 'c')",
        ] {
            sqlx::query(sql).execute(&target).await.unwrap();
        }
        let entry = &projects[0];
        // Missing folder without permission to create it: skipped.
        assert!(import_project(&target, entry, false).await.is_err());
        let (outcome, id, warnings) = import_project(&target, entry, true).await.unwrap();
        assert_eq!(outcome, Upsert::Created);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(new_path.is_dir());

        // The board is recreated under the board account of the same label.
        let (engine, board): (String, Option<String>) = sqlx::query_as(
            "SELECT p.default_engine, b.url FROM projects p \
             LEFT JOIN github_boards b ON b.id = p.github_board_id AND b.account_id = 'gh9' \
             WHERE p.id = ?",
        )
        .bind(&id)
        .fetch_one(&target)
        .await
        .unwrap();
        assert_eq!(
            (engine.as_str(), board.as_deref()),
            ("codex", Some("https://board"))
        );
        let links: (i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM repos WHERE project_id = ?1 AND provider = 'gitlab'), \
                    (SELECT COUNT(*) FROM project_mcp_servers WHERE project_id = ?1 AND server_id = 'm9'), \
                    (SELECT COUNT(*) FROM project_servers WHERE project_id = ?1 AND server_id = 's9')",
        )
        .bind(&id)
        .fetch_one(&target)
        .await
        .unwrap();
        assert_eq!(links, (1, 1, 1));

        // Second import: matched by path, nothing new.
        let (outcome, again, _) = import_project(&target, entry, false).await.unwrap();
        assert_eq!((outcome, again), (Upsert::Unchanged, id));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Cloudflare labels match case- and space-insensitively (import, device
    /// sync, project links), as the unique index does.
    #[tokio::test]
    async fn cloudflare_import_matches_labels_like_the_unique_index() {
        let db = test_db().await;
        let app_data = std::env::temp_dir().join(format!("devdy-cf-case-{}", Uuid::new_v4()));
        sqlx::query("INSERT INTO cloudflare_accounts (id, label, tags, created_at) VALUES ('local', 'edge', 'old', 'c')")
            .execute(&db)
            .await
            .unwrap();
        let entry = CloudflareEntry {
            id: "remote-id".into(),
            label: " Edge ".into(),
            cf_account_id: None,
            cf_account_name: None,
            tags: Some("new".into()),
        };
        // Lands on the local account instead of failing the label index.
        assert_eq!(
            import_cloudflare(Some(&app_data), &db, &entry)
                .await
                .unwrap(),
            Upsert::Updated
        );
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cloudflare_accounts")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(n, 1);
        assert!(
            crate::cloudflare_sandbox::account_dir(&app_data, "remote-id")
                .is_none_or(|d| !d.exists()),
            "no stray dir"
        );
        assert_eq!(
            id_by_label(&db, "cloudflare_accounts", &Some("EDGE".into()))
                .await
                .unwrap()
                .as_deref(),
            Some("local")
        );
        assert_eq!(
            crate::device_sync::apply::local_id(&db, "cloudflareAccounts", "Edge")
                .await
                .unwrap()
                .as_deref(),
            Some("local")
        );
        // Other tables keep the exact match.
        assert_eq!(
            id_by(&db, "cloudflare_accounts", "id", "LOCAL")
                .await
                .unwrap(),
            None
        );
        let _ = std::fs::remove_dir_all(app_data);
    }

    /// A failed INSERT creates no account dir.
    #[tokio::test]
    async fn cloudflare_import_creates_the_dir_only_after_the_row() {
        let db = test_db().await;
        let app_data = std::env::temp_dir().join(format!("devdy-cf-order-{}", Uuid::new_v4()));
        sqlx::query("CREATE TRIGGER no_cf BEFORE INSERT ON cloudflare_accounts BEGIN SELECT RAISE(ABORT, 'nope'); END")
            .execute(&db)
            .await
            .unwrap();
        let entry = CloudflareEntry {
            id: "new-id".into(),
            label: "edge".into(),
            cf_account_id: None,
            cf_account_name: None,
            tags: None,
        };
        assert!(import_cloudflare(Some(&app_data), &db, &entry)
            .await
            .is_err());
        let dir = crate::cloudflare_sandbox::account_dir(&app_data, "new-id").unwrap();
        assert!(!dir.exists(), "dir left behind by a failed import");
        let _ = std::fs::remove_dir_all(app_data);
    }

    /// Cloudflare: metadata only in the backup (never the account dir / session), import creates
    /// a signed-out 0700 account dir, project links follow by label, and every import drops the
    /// broker's cached token of the account it lands on (invariant 10).
    #[tokio::test]
    async fn cloudflare_accounts_round_trip_without_session_and_invalidate_the_token() {
        use crate::cloudflare::token::test_support::{write_state, FakeWrangler, Refresh};
        use crate::cloudflare::token::{access_token, is_cached};
        let warm = |id: String, dir: std::path::PathBuf| async move {
            write_state(
                &dir,
                "T-SECRET",
                chrono::Utc::now() + chrono::Duration::hours(1),
                Some("R-SECRET"),
            );
            let w = FakeWrangler::new(Refresh::Fail);
            access_token(&id, &dir, w.as_ref(), chrono::Utc::now)
                .await
                .unwrap();
            assert!(is_cached(&id));
        };

        let source = test_db().await;
        let src_data = std::env::temp_dir().join(format!("devdy-cf-src-{}", Uuid::new_v4()));
        let src_id = Uuid::new_v4().to_string();
        for sql in [
            format!(
                "INSERT INTO cloudflare_accounts (id, label, cf_account_id, cf_account_name, user_email, scopes, \
                 wrangler_version, tags, last_validated_at, created_at) \
                 VALUES ('{src_id}', 'edge', 'cf-1', 'Acme', 'me-SECRET@example.com', '[\"scope-SECRET\"]', '4.0', 'prod', 'v', 'c')"
            ),
            "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/old/shop', 'c')".into(),
            format!("INSERT INTO project_cloudflare_accounts (project_id, account_id, created_at) VALUES ('p1', '{src_id}', 'c')"),
            format!("UPDATE projects SET cloudflare_account_id = '{src_id}' WHERE id = 'p1'"),
        ] {
            sqlx::query(&sql).execute(&source).await.unwrap();
        }
        // Signed in on the source machine: its session must not reach the file.
        let src_dir = crate::cloudflare_sandbox::account_dir(&src_data, &src_id).unwrap();
        crate::cloudflare_sandbox::create_account_dir(&src_dir).unwrap();
        warm(src_id.clone(), src_dir.clone()).await;
        let accounts = collect_accounts(&source, false, &mut SecretPayload::default())
            .await
            .unwrap();
        let mut projects = collect_projects(&source).await.unwrap();
        let text = serde_json::to_string(&accounts.cloudflare).unwrap();
        assert!(
            !text.contains("SECRET") && !text.contains("token"),
            "{text}"
        );
        assert_eq!(projects[0].cloudflare_account.as_deref(), Some("edge"));
        assert_eq!(projects[0].cloudflare_accounts, vec!["edge".to_string()]);
        let bundle_info = Bundle {
            cloudflare_accounts: serde_json::from_str(&text).unwrap(),
            ..Default::default()
        }
        .info();
        assert_eq!(bundle_info.counts.get("cloudflareAccounts"), Some(&1));

        // Import elsewhere. A token cached for a former account with the same id is dropped.
        let target = test_db().await;
        let app_data = std::env::temp_dir().join(format!("devdy-cf-dst-{}", Uuid::new_v4()));
        let entry = &accounts.cloudflare[0];
        let stale_dir = std::env::temp_dir().join(format!("devdy-cf-stale-{}", Uuid::new_v4()));
        crate::cloudflare_sandbox::create_account_dir(&stale_dir).unwrap();
        warm(entry.id.clone(), stale_dir.clone()).await;
        assert_eq!(
            import_cloudflare(Some(&app_data), &target, entry)
                .await
                .unwrap(),
            Upsert::Created
        );
        assert!(!is_cached(&entry.id), "invariant 10: import (new account)");
        let dir = crate::cloudflare_sandbox::account_dir(&app_data, &entry.id).unwrap();
        assert!(dir.join(".wrangler").is_dir());
        assert!(
            !crate::cloudflare_sandbox::is_logged_in(&dir),
            "arrives signed out"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        type CfRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let row: CfRow = sqlx::query_as(
            "SELECT cf_account_id, cf_account_name, tags, user_email, scopes FROM cloudflare_accounts WHERE id = ?",
        )
        .bind(&entry.id)
        .fetch_one(&target)
        .await
        .unwrap();
        assert_eq!(
            row,
            (
                Some("cf-1".into()),
                Some("Acme".into()),
                Some("prod".into()),
                None,
                None
            )
        );

        // Re-import onto the existing account (signed in here meanwhile): cache dropped again.
        warm(entry.id.clone(), dir.clone()).await;
        assert_eq!(
            import_cloudflare(Some(&app_data), &target, entry)
                .await
                .unwrap(),
            Upsert::Unchanged
        );
        assert!(
            !is_cached(&entry.id),
            "invariant 10: import (existing account)"
        );
        assert!(
            crate::cloudflare_sandbox::is_logged_in(&dir),
            "the local session is kept"
        );

        // The project's enabled / default Cloudflare account follow by label.
        let home = std::env::temp_dir().join(format!("devdy-cf-home-{}", Uuid::new_v4()));
        projects[0].path = home.join("shop").to_string_lossy().into_owned();
        let (_, pid, warnings) = import_project(&target, &projects[0], true).await.unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let links: (Option<String>, i64) = sqlx::query_as(
            "SELECT cloudflare_account_id, (SELECT COUNT(*) FROM project_cloudflare_accounts WHERE project_id = ?1) \
             FROM projects WHERE id = ?1",
        )
        .bind(&pid)
        .fetch_one(&target)
        .await
        .unwrap();
        assert_eq!(links, (Some(entry.id.clone()), 1));
        for d in [&src_data, &app_data, &stale_dir, &home] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn open_rejects_hostile_kdf_params() {
        let payload = SecretPayload::default();
        let mut sealed = seal(&payload, "password1").unwrap();
        sealed.memlimit = 64 * 1024 * 1024 * 1024;
        assert!(open_sealed(&sealed, "password1").is_err());
    }

    // ---- VPS collect + import ------------------------------------------------

    /// A user-path key (readable) is promoted to a managed key when exporting with secrets.
    #[tokio::test]
    async fn collect_vps_carries_user_path_key_bytes_as_managed() {
        crate::secrets::use_memory_store_for_tests();
        let dir = std::env::temp_dir().join(format!("devdy-vps-collect-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Write a fake key at a user path (outside Devdy's managed dir).
        let key_path = dir.join("id_ed25519");
        std::fs::write(&key_path, b"FAKE-KEY-BYTES").unwrap();

        let db = test_db().await;
        let srv_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, created_at) \
             VALUES (?, 'prod', 'h', 22, 'root', 'key', ?, 'now')",
        )
        .bind(&srv_id)
        .bind(key_path.to_string_lossy().as_ref())
        .execute(&db)
        .await
        .unwrap();

        // Managed key dir is different from the user path dir, so the key is "user-path".
        let managed_dir = dir.join("devdy-app-data");
        let mut secret = SecretPayload::default();

        let entries = collect_vps(Some(&managed_dir), &db, true, true, &mut secret)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        // User-path key with bytes readable → promoted to managed.
        assert!(
            e.managed_key,
            "readable user-path key should be promoted to managed"
        );
        assert!(
            e.private_key_path.is_none(),
            "managed entry has no path in export"
        );

        // Bytes landed in the secret payload.
        let entry = secret
            .servers
            .get(&srv_id)
            .expect("secret entry must exist");
        let decoded = B64.decode(entry.key_data.as_deref().unwrap()).unwrap();
        assert_eq!(decoded, b"FAKE-KEY-BYTES");
        assert_eq!(entry.key_file_name.as_deref(), Some("id_ed25519"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A user-path key that cannot be read is exported as-is (path only, not managed).
    #[tokio::test]
    async fn collect_vps_unreadable_user_path_key_stays_as_path() {
        crate::secrets::use_memory_store_for_tests();
        let db = test_db().await;
        let srv_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, created_at) \
             VALUES (?, 'staging', 'h', 22, 'root', 'key', '/nonexistent/id_rsa', 'now')",
        )
        .bind(&srv_id)
        .execute(&db)
        .await
        .unwrap();

        let managed_dir = std::path::Path::new("/nonexistent/managed");
        let mut secret = SecretPayload::default();
        let entries = collect_vps(Some(managed_dir), &db, true, true, &mut secret)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert!(!e.managed_key, "unreadable path → not managed");
        assert_eq!(e.private_key_path.as_deref(), Some("/nonexistent/id_rsa"));
        // No key_data in secret.
        assert!(secret
            .servers
            .get(&srv_id)
            .is_none_or(|s| s.key_data.is_none()));
    }

    /// Without a password (with_secrets=false) user-path keys are never promoted.
    #[tokio::test]
    async fn collect_vps_without_secrets_never_promotes_user_path_key() {
        crate::secrets::use_memory_store_for_tests();
        let dir = std::env::temp_dir().join(format!("devdy-vps-nopw-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let key_path = dir.join("id_rsa");
        std::fs::write(&key_path, b"RSA-BYTES").unwrap();

        let db = test_db().await;
        let srv_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, created_at) \
             VALUES (?, 'dev', 'h', 22, 'dev', 'key', ?, 'now')",
        )
        .bind(&srv_id)
        .bind(key_path.to_string_lossy().as_ref())
        .execute(&db)
        .await
        .unwrap();

        let managed_dir = dir.join("app-data");
        let mut secret = SecretPayload::default();
        // with_secrets = false → no promotion.
        let entries = collect_vps(Some(&managed_dir), &db, false, false, &mut secret)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert!(
            !entries[0].managed_key,
            "no secrets export must not promote"
        );
        assert!(entries[0].private_key_path.is_some(), "path is preserved");
        assert!(secret.servers.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "Carry personal SSH keys" off: a readable user key file still travels as its path only,
    /// even when exporting with secrets.
    #[tokio::test]
    async fn collect_vps_without_carrying_user_keys_sends_only_the_path() {
        crate::secrets::use_memory_store_for_tests();
        let dir = std::env::temp_dir().join(format!("devdy-vps-nocarry-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let key_path = dir.join("id_ed25519");
        std::fs::write(&key_path, b"PERSONAL-KEY").unwrap();
        let db = test_db().await;
        let srv_id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, created_at) \
             VALUES (?, 'own', 'h', 22, 'root', 'key', ?, 'now')",
        )
        .bind(&srv_id)
        .bind(key_path.to_string_lossy().as_ref())
        .execute(&db)
        .await
        .unwrap();
        let mut secret = SecretPayload::default();
        let entries = collect_vps(Some(&dir.join("app-data")), &db, false, true, &mut secret)
            .await
            .unwrap();
        assert!(!entries[0].managed_key);
        assert_eq!(
            entries[0].private_key_path.as_deref(),
            Some(key_path.to_string_lossy().as_ref())
        );
        assert!(
            secret
                .servers
                .get(&srv_id)
                .is_none_or(|s| s.key_data.is_none()),
            "no key bytes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A path-only entry (the source did not carry its key) never replaces the key this
    /// machine's Keychain holds for that server.
    #[tokio::test]
    async fn import_vps_keeps_the_keychain_key_when_only_a_path_arrives() {
        crate::secrets::use_memory_store_for_tests();
        let db = test_db().await;
        let id = Uuid::new_v4().to_string();
        let label = format!("kept-{}", Uuid::new_v4());
        sqlx::query(
            "INSERT INTO servers (id, label, host, port, username, auth_method, created_at, key_storage, public_key) \
             VALUES (?, ?, 'h', 22, 'u', 'key', 'now', 'keychain', 'ssh-ed25519 AAAA mine')",
        )
        .bind(&id)
        .bind(&label)
        .execute(&db)
        .await
        .unwrap();
        crate::secrets::set_server_key(&id, "id_mine", b"my-key").unwrap();
        let entry: VpsEntry = serde_json::from_value(serde_json::json!({
            "id": "src", "label": label, "host": "h2", "port": 22, "username": "u",
            "auth_method": "key", "private_key_path": "/Users/a/.ssh/id_theirs", "managed_key": false
        }))
        .unwrap();
        for write_secrets in [false, true] {
            import_vps(&db, &entry, None, write_secrets).await.unwrap();
            let (storage, path, public): (Option<String>, Option<String>, Option<String>) =
                sqlx::query_as(
                    "SELECT key_storage, private_key_path, public_key FROM servers WHERE id = ?",
                )
                .bind(&id)
                .fetch_one(&db)
                .await
                .unwrap();
            assert_eq!(storage.as_deref(), Some("keychain"));
            assert_eq!(path, None);
            assert_eq!(public.as_deref(), Some("ssh-ed25519 AAAA mine"));
            let key = crate::secrets::get_server_key(&id).expect("key kept");
            assert_eq!(key.bytes().unwrap().as_slice(), b"my-key");
        }
    }

    /// VpsEntry with managed_key round-trips through JSON (the sync/backup wire format).
    #[test]
    fn vps_entry_managed_key_serialises_without_path() {
        let entry = VpsEntry {
            id: "srv-1".into(),
            label: "web".into(),
            host: "1.2.3.4".into(),
            port: 22,
            username: "deploy".into(),
            auth_method: "key".into(),
            private_key_path: None,
            managed_key: true,
            tags: None,
        };
        let json = serde_json::to_string(&entry).unwrap();
        // managed_key: true means the receiver will look for bytes in the secret payload.
        assert!(json.contains("\"managed_key\":true"));
        // private_key_path may appear as null; just verify the parsed value is None.
        let back: VpsEntry = serde_json::from_str(&json).unwrap();
        assert!(back.managed_key);
        assert!(back.private_key_path.is_none());
    }

    /// ServerSecretEntry carries key bytes in base64 (never the passphrase in a debug repr).
    #[test]
    fn server_secret_entry_key_data_roundtrips() {
        let key_bytes = b"SSH-PRIVATE-KEY-DATA";
        let entry = ServerSecretEntry {
            passphrase: None,
            key_file_name: Some("id_ed25519".into()),
            key_data: Some(B64.encode(key_bytes)),
        };
        let json = serde_json::to_string(&entry).unwrap();
        // Key data is base64-encoded and survives a round-trip.
        let back: ServerSecretEntry = serde_json::from_str(&json).unwrap();
        let decoded = B64.decode(back.key_data.unwrap()).unwrap();
        assert_eq!(decoded, key_bytes);
        assert_eq!(back.key_file_name.as_deref(), Some("id_ed25519"));
    }

    #[tokio::test]
    async fn import_slack_account_upserts_by_team_id_and_id() {
        let db = test_db().await;
        // Verified account: match by team_id.
        let entry = SlackAccountEntry {
            id: "acct-1".into(),
            team_id: Some("T123".into()),
            team_name: "Acme".into(),
            host: "acme.slack.com".into(),
            user_name: Some("alice".into()),
            is_bot: false,
        };
        assert_eq!(
            import_slack_account(&db, &entry, None).await.unwrap(),
            Upsert::Created
        );
        assert_eq!(
            import_slack_account(&db, &entry, None).await.unwrap(),
            Upsert::Unchanged
        );
        let changed = SlackAccountEntry {
            team_name: "Acme Corp".into(),
            ..entry.clone()
        };
        assert_eq!(
            import_slack_account(&db, &changed, None).await.unwrap(),
            Upsert::Updated
        );
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM slack_accounts WHERE team_id = 'T123'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(n, 1);

        // Unverified account: match by id.
        let unverified = SlackAccountEntry {
            id: "unv-1".into(),
            team_id: None,
            team_name: "Pending".into(),
            host: String::new(),
            user_name: None,
            is_bot: false,
        };
        assert_eq!(
            import_slack_account(&db, &unverified, None).await.unwrap(),
            Upsert::Created
        );
        assert_eq!(
            import_slack_account(&db, &unverified, None).await.unwrap(),
            Upsert::Unchanged
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM slack_accounts")
                .fetch_one(&db)
                .await
                .unwrap(),
            2
        );
    }

    #[tokio::test]
    async fn import_slack_customer_upserts_by_composite_key() {
        let db = test_db().await;
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/tmp/shop', 'c')")
            .execute(&db).await.unwrap();
        let entry = SlackCustomerEntry {
            team_id: "T1".into(),
            user_id: "U1".into(),
            project_name: Some("shop".into()),
            project: None,
            note: "big client".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
        };
        let pid = slack_customer_project(&db, &entry).await.unwrap();
        assert_eq!(pid, Some(Some("p1".to_string())));
        assert_eq!(
            import_slack_customer(&db, &entry, pid.clone())
                .await
                .unwrap(),
            Upsert::Created
        );
        assert_eq!(
            import_slack_customer(&db, &entry, pid).await.unwrap(),
            Upsert::Unchanged
        );
        let pid: Option<String> = sqlx::query_scalar(
            "SELECT project_id FROM slack_customers WHERE team_id = 'T1' AND user_id = 'U1'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(pid.as_deref(), Some("p1"));
        let updated = SlackCustomerEntry {
            note: "enterprise".into(),
            ..entry
        };
        assert_eq!(
            import_slack_customer(&db, &updated, Some(Some("p1".into())))
                .await
                .unwrap(),
            Upsert::Updated
        );
    }

    /// Finding 6: a customer whose project is not here (another path and name) keeps its local
    /// project instead of being unlinked; one that names no project is unlinked.
    #[tokio::test]
    async fn slack_customer_with_an_unknown_project_keeps_its_local_link() {
        let db = test_db().await;
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/here/shop', 'c')")
            .execute(&db).await.unwrap();
        sqlx::query("INSERT INTO slack_customers (team_id, user_id, project_id, note, created_at) VALUES ('T1', 'U1', 'p1', 'n', 'c')")
            .execute(&db).await.unwrap();
        let entry = SlackCustomerEntry {
            team_id: "T1".into(),
            user_id: "U1".into(),
            project_name: Some("Shop (other machine)".into()),
            project: Some(ProjectRef {
                name: "Shop (other machine)".into(),
                path: "/there/shop".into(),
                ..Default::default()
            }),
            note: "n2".into(),
            created_at: "c".into(),
        };
        let pid = slack_customer_project(&db, &entry).await.unwrap();
        assert_eq!(pid, None);
        assert_eq!(
            import_slack_customer(&db, &entry, pid).await.unwrap(),
            Upsert::Updated
        );
        let project: Option<String> =
            sqlx::query_scalar("SELECT project_id FROM slack_customers WHERE user_id = 'U1'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(project.as_deref(), Some("p1"));
        // Same path elsewhere named differently: matched by path.
        let by_path = SlackCustomerEntry {
            project: Some(ProjectRef {
                name: "renamed".into(),
                path: "/here/shop".into(),
                ..Default::default()
            }),
            ..entry.clone()
        };
        assert_eq!(
            slack_customer_project(&db, &by_path).await.unwrap(),
            Some(Some("p1".to_string()))
        );
        // No project at all there: unlinked here.
        let none = SlackCustomerEntry {
            project: None,
            project_name: None,
            ..entry
        };
        let pid = slack_customer_project(&db, &none).await.unwrap();
        import_slack_customer(&db, &none, pid).await.unwrap();
        let project: Option<String> =
            sqlx::query_scalar("SELECT project_id FROM slack_customers WHERE user_id = 'U1'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(project, None);
    }
}
