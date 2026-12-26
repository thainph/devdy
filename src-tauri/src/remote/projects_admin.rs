//! Remote Control project administration: the desktop's Projects page (add,
//! remove) and the project settings it has beyond the per-project switches —
//! Overview (rename, repositories, worktrees), GitHub board, skill / rule
//! groups, sync conflicts, instruction warnings and tool permissions.
//!
//! Only reached for a multi-run Controller that advertised
//! [`FEATURE_DATA`](crate::remote::protocol::FEATURE_DATA); the Host advertises
//! [`FEATURE_PROJECT_ADMIN`](crate::remote::protocol::FEATURE_PROJECT_ADMIN).
//! Every write goes through the `*_inner` function the desktop command uses.
//!
//! A project folder cannot be picked remotely, so `project_detect` /
//! `project_add` take a typed path, which must be an existing folder holding a
//! git repository (itself or a direct subfolder),
//! inside the Host user's home, with no `.` / `..` segments, no hidden folder
//! and nothing under `~/Library` or a tool's config folder
//! ([`resolve_project_path`]); every on-disk refusal is the same code.
//! The settings frame carries names, coordinates and on/off only: board field
//! mappings, account logins beyond the public username, and tokens never leave
//! the Host. Changes that would widen what runs on the Host — editing the
//! worktree setup command, allowing a tool for good — are desktop-only.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use crate::commands::groups::{self, GroupKind};
use crate::commands::{
    github_boards, instruction_checks, projects, rules, worktrees as wt_commands,
};
use crate::db::Db;
use crate::remote::audit;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::data::{exists, valid_id};
use crate::remote::handler::{
    accept, command_ack, command_ack_item, message_claim_as, reject, send_payload, ClaimResult,
    HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, StreamPayload};
use crate::remote::tool_perms::{self, ToolPermOp, ToolPerms};

/// Longest path accepted.
pub const MAX_PATH_LEN: usize = 4_096;
/// Longest project / repo name.
pub const MAX_NAME_LEN: usize = 200;
/// Longest repo coordinate (owner, repo, GitLab path).
pub const MAX_COORD_LEN: usize = 300;
/// Most repos one `project_add` may link.
pub const MAX_REPOS: usize = 100;
/// Longest worktree base branch / setup command.
pub const MAX_WORKTREE_FIELD: usize = 2_000;

// ---- Wire types ---------------------------------------------------------------

/// One repository linked to a project (its provider coordinates).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RepoInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gitlab_project_path: Option<String>,
}

/// A repo `project_detect` found in the folder (or its direct subfolders).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DetectedRepoInfo {
    pub name: String,
    pub path: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gitlab_project_path: Option<String>,
}

/// One active per-task worktree.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorktreeInfo {
    pub id: String,
    pub path: String,
    pub branch: String,
    pub base_ref: String,
    pub created_at: String,
}

/// A GitHub Project (V2) board configured under a GitHub account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BoardInfo {
    pub id: String,
    pub title: String,
    pub url: String,
    pub account_id: String,
    pub account_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_username: Option<String>,
}

/// A skill / rule group as seen from the project (`get_project_groups`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GroupInfo {
    pub group_id: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub member_count: i64,
    pub applied_count: i64,
    pub linked: bool,
    pub state: String,
}

/// An unresolved skill (`kind: skill`) or rule sync conflict.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConflictInfo {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub engine: String,
    pub detected_at: String,
}

/// Everything the desktop's project settings page shows besides the switches
/// (those stay in `project_toggles`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectSettingsInfo {
    pub project_id: String,
    pub name: String,
    pub path: String,
    pub repos: Vec<RepoInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_setup_cmd: Option<String>,
    pub worktrees: Vec<WorktreeInfo>,
    pub boards: Vec<BoardInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_id: Option<String>,
    pub skill_groups: Vec<GroupInfo>,
    pub rule_groups: Vec<GroupInfo>,
    pub conflicts: Vec<ConflictInfo>,
    /// `get_instruction_warnings`, as the desktop receives them (`{ code, … }`).
    pub instruction_warnings: Vec<Value>,
    /// Standing tool permissions; absent when the desktop window did not answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_perms: Option<ToolPerms>,
}

/// `project_detect`'s answer: what the desktop's Add Project dialog opens with.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectDetectedInfo {
    pub path: String,
    pub name: String,
    pub repos: Vec<DetectedRepoInfo>,
}

/// A repo to link, from the dialog or a pasted URL (`project_add.patch.repos[]`
/// / `project_repo_add.patch`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct RepoInput {
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub github_owner: Option<String>,
    #[serde(default)]
    pub github_repo: Option<String>,
    #[serde(default)]
    pub gitlab_project_path: Option<String>,
}

// ---- Pure validation ----------------------------------------------------------

/// Why an action was refused: the audit reason and the code the ack carries
/// (the web turns it into a message).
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
/// The typed path itself is unusable (checked before the disk is touched).
pub const PATH_INVALID: Refusal = Refusal::new(RejectReason::Malformed, "path_invalid");
/// Every refusal that depends on what is on disk: missing, a file, outside
/// home, hidden, denied, not a repository. One code, so a Controller can't use
/// `project_detect` to learn what exists on the Host.
pub const PATH_REFUSED: Refusal = Refusal::new(RejectReason::NotAllowed, "path_refused");
const ALREADY_PROJECT: Refusal = Refusal::new(RejectReason::Malformed, "already_project");
const DESKTOP_UNAVAILABLE: Refusal = Refusal::new(RejectReason::Malformed, "desktop_unavailable");
/// Allowed on the desktop only (`allow` a tool, edit a worktree setup command).
pub const DESKTOP_ONLY: Refusal = Refusal::new(RejectReason::NotAllowed, "desktop_only");

/// Folders directly under home that never become (or hold) a remote project:
/// the OS and tool config, keys and credentials, Devdy's and the CLIs' own
/// state. Hidden folders are refused anyway; `Library` is not hidden.
const DENIED_HOME_DIRS: [&str; 10] = [
    "Library", ".ssh", ".aws", ".config", ".devdy", ".gnupg", ".kube", ".docker", ".claude",
    ".codex",
];

/// A typed project folder → its canonical path. `~` / `~/…` expand to `home`;
/// otherwise it must be absolute. No `.` / `..` segments; then it must pass
/// [`check_project_folder`].
pub fn resolve_project_path(raw: &str, home: &Path) -> Result<PathBuf, Refusal> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_PATH_LEN || raw.chars().any(char::is_control) {
        return Err(PATH_INVALID);
    }
    let expanded = if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    if !expanded.is_absolute() || has_dot_segment(raw) {
        return Err(PATH_INVALID);
    }
    check_project_folder(&expanded, home)
}

/// A project folder a Controller may work with → its canonical path: an
/// existing directory strictly inside `home` once symlinks are resolved (both
/// sides canonical), with no hidden segment below home, not under a
/// [`DENIED_HOME_DIRS`] folder, and holding a git repository: itself or one
/// of its direct subfolders ([`holds_git_repo`], what the desktop's Add
/// Project detects). Every failure is [`PATH_REFUSED`].
pub fn check_project_folder(path: &Path, home: &Path) -> Result<PathBuf, Refusal> {
    let canonical = std::fs::canonicalize(path).map_err(|_| PATH_REFUSED)?;
    let home = std::fs::canonicalize(home).map_err(|_| PATH_REFUSED)?;
    let rel = canonical.strip_prefix(&home).map_err(|_| PATH_REFUSED)?;
    let mut segments = rel.components().map(|c| c.as_os_str().to_string_lossy());
    let Some(first) = segments.next() else {
        return Err(PATH_REFUSED); // home itself
    };
    if DENIED_HOME_DIRS
        .iter()
        .any(|d| first.eq_ignore_ascii_case(d))
    {
        return Err(PATH_REFUSED);
    }
    if std::iter::once(first)
        .chain(segments)
        .any(|s| s.starts_with('.'))
    {
        return Err(PATH_REFUSED);
    }
    if !canonical.is_dir() || !holds_git_repo(&canonical) {
        return Err(PATH_REFUSED);
    }
    Ok(canonical)
}

/// Most direct subfolders looked at for a repository (a huge folder is not
/// a project folder anyway).
const MAX_SUBFOLDERS_SCANNED: usize = 500;

/// `dir` is a git repository (`.git` dir or file), or one of its direct
/// subfolders is. Only real, non-hidden subfolders count: a symlink to a
/// repository elsewhere does not make a folder a project.
fn holds_git_repo(dir: &Path) -> bool {
    if dir.join(".git").exists() {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().take(MAX_SUBFOLDERS_SCANNED).any(|e| {
        !e.file_name().to_string_lossy().starts_with('.')
            && e.file_type().is_ok_and(|t| t.is_dir())
            && e.path().join(".git").exists()
    })
}

/// A `.` or `..` segment anywhere (`Path::components` would drop an inner `.`).
fn has_dot_segment(raw: &str) -> bool {
    raw.split(['/', '\\']).any(|seg| seg == "." || seg == "..")
}

pub(crate) fn home_dir() -> Result<PathBuf, Refusal> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
        .ok_or(PATH_REFUSED)
}

fn bounded(s: Option<&str>, max: usize) -> Result<Option<String>, Refusal> {
    match s.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) if s.len() <= max && !s.chars().any(char::is_control) => Ok(Some(s.to_string())),
        Some(_) => Err(MALFORMED),
    }
}

/// A project / repo name: non-blank, bounded, printable.
pub fn valid_name(raw: Option<&str>) -> Result<String, Refusal> {
    bounded(raw, MAX_NAME_LEN)?.ok_or(MALFORMED)
}

/// A repo to link → the desktop's payload. Coordinates must identify a repo of
/// the provider (as the desktop's URL parser requires); its folder must be the
/// project folder or inside it, defaulting to the project folder.
pub fn repo_payload(
    input: &RepoInput,
    project_path: &Path,
) -> Result<projects::AddRepoPayload, Refusal> {
    let name = valid_name(Some(&input.name))?;
    let provider = match input.provider.as_deref().map(str::trim) {
        None | Some("") | Some("github") => "github",
        Some("gitlab") => "gitlab",
        Some(_) => return Err(MALFORMED),
    };
    let owner = bounded(input.github_owner.as_deref(), MAX_COORD_LEN)?;
    let repo = bounded(input.github_repo.as_deref(), MAX_COORD_LEN)?;
    let gitlab = bounded(input.gitlab_project_path.as_deref(), MAX_COORD_LEN)?;
    let path = match bounded(input.path.as_deref(), MAX_PATH_LEN)? {
        None => project_path.to_path_buf(),
        Some(p) => {
            if has_dot_segment(&p) {
                return Err(PATH_INVALID);
            }
            // Both sides canonical: a project stored through a symlink (or
            // `/tmp` vs `/private/tmp`) still contains its own subfolders.
            let canonical = std::fs::canonicalize(PathBuf::from(p)).map_err(|_| PATH_REFUSED)?;
            let project = std::fs::canonicalize(project_path).map_err(|_| PATH_REFUSED)?;
            if !canonical.starts_with(&project) {
                return Err(PATH_INVALID);
            }
            canonical
        }
    };
    let (github_owner, github_repo, gitlab_project_path) = if provider == "gitlab" {
        (None, None, Some(gitlab.ok_or(MALFORMED)?))
    } else {
        // A detected repo without a recognised remote keeps blank coordinates,
        // as on the desktop; a half-filled pair is malformed.
        match (owner, repo) {
            (Some(o), Some(r)) => (Some(o), Some(r), None),
            (None, None) if input.path.is_some() => (None, None, None),
            _ => return Err(MALFORMED),
        }
    };
    Ok(projects::AddRepoPayload {
        name,
        path: path.to_string_lossy().to_string(),
        github_owner,
        github_repo,
        provider: Some(provider.to_string()),
        gitlab_project_path,
        gitlab_project_id: None,
    })
}

fn patch_field<'a>(cmd: &'a CmdPayload, key: &str) -> Option<&'a Value> {
    cmd.patch.as_ref().and_then(|p| p.get(key))
}

fn patch_str<'a>(cmd: &'a CmdPayload, key: &str) -> Option<&'a str> {
    patch_field(cmd, key).and_then(Value::as_str)
}

// ---- Reads --------------------------------------------------------------------

async fn project_row(
    db: &Db,
    project_id: &str,
) -> Result<(String, String, Option<String>), String> {
    let row = sqlx::query("SELECT name, path, github_board_id FROM projects WHERE id = ?")
        .bind(project_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok((row.get("name"), row.get("path"), row.get("github_board_id")))
}

async fn boards(db: &Db) -> Result<Vec<BoardInfo>, String> {
    let rows = sqlx::query(
        "SELECT b.id, b.title, b.url, b.account_id, a.label AS account_label, a.username AS account_username \
         FROM github_boards b JOIN github_accounts a ON a.id = b.account_id \
         ORDER BY a.label COLLATE NOCASE, b.title COLLATE NOCASE, b.url",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .map(|r| BoardInfo {
            id: r.get("id"),
            title: r.get("title"),
            url: r.get("url"),
            account_id: r.get("account_id"),
            account_label: r.get("account_label"),
            account_username: r.get("account_username"),
        })
        .collect())
}

async fn group_rows(db: &Db, kind: GroupKind, project_id: &str) -> Result<Vec<GroupInfo>, String> {
    Ok(groups::get_project_groups_inner(db, kind, project_id)
        .await?
        .into_iter()
        .map(|g| GroupInfo {
            group_id: g.group_id,
            name: g.name,
            description: g.description,
            color: g.color,
            member_count: g.member_count,
            applied_count: g.applied_count,
            linked: g.linked,
            state: g.state,
        })
        .collect())
}

async fn conflicts(db: &Db, project_id: &str) -> Result<Vec<ConflictInfo>, String> {
    let rows = sqlx::query(
        "SELECT sc.id, 'skill' AS kind, s.name, sc.engine, sc.detected_at FROM sync_conflicts sc \
         JOIN skills s ON s.id = sc.skill_id WHERE sc.project_id = ?1 AND sc.resolved = 0 \
         UNION ALL \
         SELECT rc.id, 'rule' AS kind, r.name, rc.engine, rc.detected_at FROM rule_sync_conflicts rc \
         JOIN rules r ON r.id = rc.rule_id WHERE rc.project_id = ?1 AND rc.resolved = 0 \
         ORDER BY kind DESC, detected_at DESC",
    )
    .bind(project_id)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .map(|r| ConflictInfo {
            id: r.get("id"),
            kind: r.get("kind"),
            name: r.get("name"),
            engine: r.get("engine"),
            detected_at: r.get("detected_at"),
        })
        .collect())
}

/// The settings frame for `project_id`, minus the tool permissions (those come
/// from the desktop window).
pub async fn project_settings(db: &Db, project_id: &str) -> Result<ProjectSettingsInfo, String> {
    let (name, path, board_id) = project_row(db, project_id).await?;
    let repos = projects::list_repos_inner(db, project_id)
        .await?
        .into_iter()
        .map(|r| RepoInfo {
            id: r.id,
            name: r.name,
            provider: r.provider,
            github_owner: r.github_owner,
            github_repo: r.github_repo,
            gitlab_project_path: r.gitlab_project_path,
        })
        .collect();
    let wt = wt_commands::get_project_worktree_settings_inner(db, project_id).await?;
    let worktrees = crate::worktrees::list(db, project_id)
        .await?
        .into_iter()
        .map(|w| WorktreeInfo {
            id: w.id,
            path: w.path,
            branch: w.branch,
            base_ref: w.base_ref,
            created_at: w.created_at,
        })
        .collect();
    let instruction_warnings = instruction_checks::get_instruction_warnings_inner(db, project_id)
        .await
        .map(|ws| {
            ws.into_iter()
                .filter_map(|w| serde_json::to_value(w).ok())
                .collect()
        })
        .unwrap_or_default();
    Ok(ProjectSettingsInfo {
        project_id: project_id.to_string(),
        name,
        path,
        repos,
        worktree_base_branch: wt.base_branch,
        worktree_setup_cmd: wt.setup_cmd,
        worktrees,
        boards: boards(db).await?,
        board_id,
        skill_groups: group_rows(db, GroupKind::Skill, project_id).await?,
        rule_groups: group_rows(db, GroupKind::Rule, project_id).await?,
        conflicts: conflicts(db, project_id).await?,
        instruction_warnings,
        tool_perms: None,
    })
}

/// Unresolved sync conflicts per project (skills + rules), for the project list.
pub async fn conflict_counts(db: &Db) -> std::collections::HashMap<String, u32> {
    let rows = sqlx::query(
        "SELECT project_id, COUNT(*) AS n FROM ( \
           SELECT project_id FROM sync_conflicts WHERE resolved = 0 \
           UNION ALL SELECT project_id FROM rule_sync_conflicts WHERE resolved = 0 \
         ) GROUP BY project_id",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    rows.iter()
        .map(|r| {
            (
                r.get::<String, _>("project_id"),
                r.get::<i64, _>("n").max(0) as u32,
            )
        })
        .collect()
}

// ---- Dispatch -----------------------------------------------------------------

type AdminResult = Result<Option<String>, Refusal>;

fn failed(e: String) -> Refusal {
    // The text may quote user data or paths: debug log only, never the wire.
    tracing::debug!(event = "remote_project_admin_failed", error = %e);
    Refusal::new(RejectReason::Malformed, "failed")
}

/// Run one project admin action (allow-listed, rate-limited and flag-gated).
pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    // Project administration reaches every project: never for a legacy link
    // pinned to one run.
    if !ctx.multi_run {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }
    // A re-sent add (lost ack) carries the same client_msg_id: created once,
    // the duplicate acked with the first one's project id.
    let claim = (action == "project_add")
        .then(|| {
            cmd.client_msg_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
        })
        .flatten()
        .map(|id| format!("project_add:{id}"));
    if let Some(key) = &claim {
        if message_claim_as(ctx, cmd, key, ClaimResult::Item).await != MessageClaim::Fresh {
            return;
        }
    }
    let result = match action {
        "project_detect" => detect(ctx, cmd).await,
        "project_add" => add(ctx, cmd).await,
        "project_remove" => remove(ctx, cmd).await,
        "project_settings_get" => settings_get(ctx, cmd).await,
        "project_rename" => rename(ctx, cmd).await,
        "project_repo_add" => repo_add(ctx, cmd).await,
        "project_repo_remove" => repo_remove(ctx, cmd).await,
        "project_worktree_set" => worktree_set(ctx, cmd).await,
        "project_worktree_remove" => worktree_remove(ctx, cmd).await,
        "project_board_set" => board_set(ctx, cmd).await,
        "project_group_set" => group_set(ctx, cmd).await,
        "project_conflict_resolve" => conflict_resolve(ctx, cmd).await,
        "project_tool_perm_set" => tool_perm_set(ctx, cmd).await,
        _ => Err(Refusal::new(RejectReason::NotAllowed, "not_allowed")),
    };
    if let Some(key) = &claim {
        let mut idem = ctx.idem.lock().await;
        match &result {
            Ok(Some(id)) => idem.finish_message_with(key, Some(id)),
            Ok(None) => idem.finish_message(key, true),
            Err(_) => idem.finish_message(key, false),
        }
    }
    // A tool permission change names its tool in the audit row.
    let detail = (action == "project_tool_perm_set").then(|| tool_perm_detail(cmd));
    match result {
        Ok(created) => {
            accept(ctx, action, None, detail.as_deref()).await;
            command_ack_item(ctx, cmd, created).await;
        }
        Err(refusal) => {
            match &detail {
                Some(d) => {
                    let reason = format!("{} {d}", refusal.audit.as_str());
                    audit::audit(
                        &ctx.db,
                        None,
                        Some(&ctx.room_id),
                        None,
                        action,
                        audit::RESULT_REJECTED,
                        Some(&reason),
                    )
                    .await;
                }
                None => reject(ctx, action, None, refusal.audit).await,
            }
            command_ack(ctx, cmd, false, Some(refusal.code)).await;
        }
    }
}

/// `op:tool` for the audit row: the op as sent if known, the tool name
/// bounded and printable (it is the Controller's text).
pub(crate) fn tool_perm_detail(cmd: &CmdPayload) -> String {
    let op = patch_str(cmd, "op")
        .filter(|op| matches!(*op, "allow" | "deny" | "reset" | "reset_all"))
        .unwrap_or("?");
    let tool: String = patch_str(cmd, "tool")
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect();
    format!("{op}:{tool}")
}

async fn require_project(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<String, Refusal> {
    let pid = valid_id(cmd.project_id.as_deref()).map_err(|_| MALFORMED)?;
    if !exists(&ctx.db, "projects", &pid).await {
        return Err(NOT_FOUND);
    }
    Ok(pid)
}

/// Push the fresh settings frame (with the desktop's tool permissions when its
/// window answers).
async fn send_settings(ctx: &HandlerCtx, project_id: &str) -> AdminResult {
    let mut info = project_settings(&ctx.db, project_id)
        .await
        .map_err(failed)?;
    info.tool_perms = tool_perms::request(&ctx.app, project_id, ToolPermOp::Get)
        .await
        .ok();
    send_payload(ctx, StreamPayload::ProjectSettings(Box::new(info))).await;
    Ok(None)
}

async fn detect(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let path = resolve_project_path(cmd.path.as_deref().unwrap_or(""), &home_dir()?)?;
    // Whatever the scan trips on is the same refusal as a missing folder.
    let info = tokio::task::spawn_blocking(move || {
        projects::detect_project_info_blocking(path.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())
    .and_then(|r| r)
    .map_err(|e| {
        tracing::debug!(event = "remote_project_detect_failed", error = %e);
        PATH_REFUSED
    })?;
    let repos = info
        .repos
        .into_iter()
        .map(|r| DetectedRepoInfo {
            name: r.name,
            path: r.path,
            provider: r.provider,
            github_owner: r.github_owner,
            github_repo: r.github_repo,
            gitlab_project_path: r.gitlab_project_path,
        })
        .collect();
    send_payload(
        ctx,
        StreamPayload::ProjectDetected(ProjectDetectedInfo {
            path: info.path,
            name: info.name,
            repos,
        }),
    )
    .await;
    Ok(None)
}

async fn add(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let path = resolve_project_path(cmd.path.as_deref().unwrap_or(""), &home_dir()?)?;
    let path_str = path.to_string_lossy().to_string();
    let name = match patch_str(cmd, "name") {
        Some(n) => Some(valid_name(Some(n))?),
        None => None,
    };
    let inputs: Vec<RepoInput> = match patch_field(cmd, "repos") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone()).map_err(|_| MALFORMED)?,
    };
    if inputs.len() > MAX_REPOS {
        return Err(MALFORMED);
    }
    let repos = inputs
        .iter()
        .map(|r| repo_payload(r, &path))
        .collect::<Result<Vec<_>, _>>()?;
    let taken = sqlx::query("SELECT 1 FROM projects WHERE path = ? LIMIT 1")
        .bind(&path_str)
        .fetch_optional(&ctx.db)
        .await
        .map_err(|e| failed(e.to_string()))?;
    if taken.is_some() {
        return Err(ALREADY_PROJECT);
    }
    let project = projects::add_project_inner(
        &ctx.app,
        &ctx.db,
        projects::AddProjectPayload {
            path: path_str,
            name,
            repos: (!repos.is_empty()).then_some(repos),
        },
    )
    .await
    .map_err(failed)?;
    Ok(Some(project.id))
}

async fn remove(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    projects::remove_project_inner(&ctx.app, &ctx.db, &pid)
        .await
        .map_err(failed)?;
    Ok(None)
}

async fn settings_get(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    send_settings(ctx, &pid).await
}

async fn rename(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let name = valid_name(cmd.text.as_deref())?;
    projects::rename_project_inner(&ctx.app, &ctx.db, &pid, &name)
        .await
        .map_err(failed)?;
    send_settings(ctx, &pid).await
}

async fn repo_add(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let input: RepoInput = cmd
        .patch
        .clone()
        .and_then(|v| serde_json::from_value(v).ok())
        .ok_or(MALFORMED)?;
    // A pasted URL: the repo lives in the project folder, as on the desktop.
    if input.path.is_some() {
        return Err(MALFORMED);
    }
    let (_, project_path, _) = project_row(&ctx.db, &pid).await.map_err(failed)?;
    let payload = repo_payload(&input, Path::new(&project_path))?;
    let existing = projects::list_repos_inner(&ctx.db, &pid)
        .await
        .map_err(failed)?;
    let same = |r: &projects::Repo| {
        if payload.provider.as_deref() == Some("gitlab") {
            r.provider == "gitlab"
                && r.gitlab_project_path.as_deref().map(str::to_lowercase)
                    == payload
                        .gitlab_project_path
                        .as_deref()
                        .map(str::to_lowercase)
        } else {
            r.provider != "gitlab"
                && r.github_owner.as_deref().map(str::to_lowercase)
                    == payload.github_owner.as_deref().map(str::to_lowercase)
                && r.github_repo.as_deref().map(str::to_lowercase)
                    == payload.github_repo.as_deref().map(str::to_lowercase)
        }
    };
    if existing.iter().any(same) {
        return Err(Refusal::new(RejectReason::Malformed, "repo_exists"));
    }
    projects::add_repo_inner(&ctx.db, pid.clone(), payload)
        .await
        .map_err(failed)?;
    send_settings(ctx, &pid).await
}

/// An item id that must belong to the project (`sql` selects it by id and
/// project id).
async fn require_owned(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    pid: &str,
    sql: &str,
) -> Result<String, Refusal> {
    let id = valid_id(cmd.item_id.as_deref()).map_err(|_| MALFORMED)?;
    let found = sqlx::query(sql)
        .bind(&id)
        .bind(pid)
        .fetch_optional(&ctx.db)
        .await
        .map_err(|e| failed(e.to_string()))?;
    found.map(|_| id).ok_or(NOT_FOUND)
}

async fn repo_remove(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let id = require_owned(
        ctx,
        cmd,
        &pid,
        "SELECT 1 FROM repos WHERE id = ? AND project_id = ?",
    )
    .await?;
    projects::remove_repo_inner(&ctx.db, &id)
        .await
        .map_err(failed)?;
    send_settings(ctx, &pid).await
}

/// The worktree setup command runs in a shell on every new worktree: it is
/// read-only on the wire (like the engine paths in `app_settings`). A patch
/// may echo the stored value (or leave it out); any change is desktop-only.
pub fn kept_setup_cmd(
    sent: Option<&Value>,
    stored: Option<String>,
) -> Result<Option<String>, Refusal> {
    let norm = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    match sent {
        None => Ok(stored),
        Some(Value::Null) if norm(stored.as_deref()).is_none() => Ok(stored),
        Some(Value::String(s)) if norm(Some(s)) == norm(stored.as_deref()) => Ok(stored),
        Some(_) => Err(DESKTOP_ONLY),
    }
}

async fn worktree_set(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let base_branch = bounded(patch_str(cmd, "base_branch"), MAX_WORKTREE_FIELD)?;
    let current = wt_commands::get_project_worktree_settings_inner(&ctx.db, &pid)
        .await
        .map_err(failed)?;
    let setup_cmd = kept_setup_cmd(patch_field(cmd, "setup_cmd"), current.setup_cmd)?;
    wt_commands::set_project_worktree_settings_inner(
        &ctx.db,
        &pid,
        wt_commands::WorktreeSettings {
            base_branch,
            setup_cmd,
        },
    )
    .await
    .map_err(failed)?;
    send_settings(ctx, &pid).await
}

async fn worktree_remove(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let id = require_owned(
        ctx,
        cmd,
        &pid,
        "SELECT 1 FROM worktrees WHERE id = ? AND project_id = ? AND removed_at IS NULL",
    )
    .await?;
    // The desktop's Remove deletes the branch too.
    crate::worktrees::remove(&ctx.db, &id, true)
        .await
        .map_err(failed)?;
    send_settings(ctx, &pid).await
}

async fn board_set(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let board = match cmd.item_id.as_deref().filter(|s| !s.is_empty()) {
        None => None,
        Some(raw) => {
            let id = valid_id(Some(raw)).map_err(|_| MALFORMED)?;
            if !exists(&ctx.db, "github_boards", &id).await {
                return Err(NOT_FOUND);
            }
            Some(id)
        }
    };
    github_boards::set_project_github_board_inner(&ctx.app, &ctx.db, &pid, board.as_deref())
        .await
        .map_err(failed)?;
    send_settings(ctx, &pid).await
}

/// Switch a group on (also the "re-apply" of a partly applied one) or off,
/// through the desktop's enable / disable logic.
async fn group_set(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let kind = match patch_str(cmd, "kind") {
        Some("skill") => GroupKind::Skill,
        Some("rule") => GroupKind::Rule,
        _ => return Err(MALFORMED),
    };
    let enabled = cmd.enabled.ok_or(MALFORMED)?;
    let id = valid_id(cmd.item_id.as_deref()).map_err(|_| MALFORMED)?;
    let table = if kind == GroupKind::Skill {
        "skill_groups"
    } else {
        "rule_groups"
    };
    if !exists(&ctx.db, table, &id).await {
        return Err(NOT_FOUND);
    }
    let outcome = if enabled {
        groups::enable_group_for_project_inner(&ctx.db, kind, &pid, &id)
            .await
            .map(|_| ())
    } else {
        groups::disable_group_for_project_inner(&ctx.db, kind, &pid, &id)
            .await
            .map(|_| ())
    };
    // The skills / rules switches follow the group: push both frames.
    let _ = crate::remote::data::push_toggles(ctx, &pid).await;
    if let Err(e) = outcome {
        let _ = send_settings(ctx, &pid).await;
        return Err(failed(e));
    }
    send_settings(ctx, &pid).await
}

async fn conflict_resolve(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let overwrite = patch_field(cmd, "overwrite")
        .and_then(Value::as_bool)
        .ok_or(MALFORMED)?;
    let outcome = match patch_str(cmd, "kind") {
        Some("skill") => {
            let id = require_owned(
                ctx,
                cmd,
                &pid,
                "SELECT 1 FROM sync_conflicts WHERE id = ? AND project_id = ?",
            )
            .await?;
            projects::resolve_sync_conflict_inner(&ctx.db, &id, overwrite).await
        }
        Some("rule") => {
            let id = require_owned(
                ctx,
                cmd,
                &pid,
                "SELECT 1 FROM rule_sync_conflicts WHERE id = ? AND project_id = ?",
            )
            .await?;
            rules::resolve_rule_sync_conflict_inner(&ctx.db, &id, overwrite).await
        }
        _ => return Err(MALFORMED),
    };
    // The project list carries the conflict count (the sidebar badge).
    projects::emit_projects_changed(&ctx.app);
    if let Err(e) = outcome {
        let _ = send_settings(ctx, &pid).await;
        return Err(failed(e));
    }
    send_settings(ctx, &pid).await
}

/// A tool permission change a Controller may make: it can only take power
/// away (deny, reset). Allowing a tool for good is the desktop's call.
pub fn remote_tool_perm_op(cmd: &CmdPayload) -> Result<ToolPermOp, Refusal> {
    match ToolPermOp::parse(patch_str(cmd, "op"), patch_str(cmd, "tool")).ok_or(MALFORMED)? {
        ToolPermOp::Allow { .. } => Err(DESKTOP_ONLY),
        ToolPermOp::Get => Err(MALFORMED),
        op => Ok(op),
    }
}

async fn tool_perm_set(ctx: &HandlerCtx, cmd: &CmdPayload) -> AdminResult {
    let pid = require_project(ctx, cmd).await?;
    let op = remote_tool_perm_op(cmd)?;
    let perms = tool_perms::request(&ctx.app, &pid, op).await.map_err(|e| {
        tracing::debug!(event = "remote_tool_perms_unavailable", error = %e);
        DESKTOP_UNAVAILABLE
    })?;
    // Push an `allowed_tools` meta update to every controller watching a run
    // in this project so the web run-settings badge reflects the change.
    push_allowed_tools_for_project(&ctx.app, &ctx.db, &perms.allow, &pid).await;
    send_settings(ctx, &pid).await
}

/// Publish an `allowed_tools` partial `run_meta` to both surfaces (desktop
/// `run:meta` event + controller bus) for every run that belongs to `project_id`.
async fn push_allowed_tools_for_project(
    app: &tauri::AppHandle,
    db: &Db,
    tools: &[String],
    project_id: &str,
) {
    use tauri::Manager;
    let Some(bus) = app.try_state::<crate::remote::RemoteBus>() else {
        return;
    };
    let run_ids: Vec<String> = sqlx::query_scalar("SELECT id FROM runs WHERE project_id = ?")
        .bind(project_id)
        .fetch_all(db)
        .await
        .unwrap_or_default();
    for run_id in run_ids {
        crate::remote::publish_allowed_tools(app, &bus, &run_id, tools.to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh directory standing in for the Host user's home.
    fn fake_home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("devdy-home-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("work/app/.git")).unwrap();
        std::fs::create_dir_all(dir.join("work/plain/src")).unwrap();
        std::fs::write(dir.join("work/file.txt"), "x").unwrap();
        dir
    }

    #[test]
    fn a_folder_holding_repos_in_its_direct_subfolders_is_a_project_folder() {
        let home = fake_home();
        // `work` holds `work/app` (a repo): accepted, as the desktop's detect does.
        let work = std::fs::canonicalize(home.join("work")).unwrap();
        assert_eq!(resolve_project_path("~/work", &home), Ok(work));
        // Only direct subfolders count, and only real, non-hidden ones.
        std::fs::create_dir_all(home.join("deep/a/b/.git")).unwrap();
        assert_eq!(
            resolve_project_path("~/deep", &home),
            Err(PATH_REFUSED),
            "two levels down"
        );
        std::fs::create_dir_all(home.join("dots/.repo/.git")).unwrap();
        assert_eq!(
            resolve_project_path("~/dots", &home),
            Err(PATH_REFUSED),
            "a hidden subfolder"
        );
        #[cfg(unix)]
        {
            std::fs::create_dir_all(home.join("links")).unwrap();
            std::os::unix::fs::symlink(home.join("work/app"), home.join("links/app")).unwrap();
            assert_eq!(
                resolve_project_path("~/links", &home),
                Err(PATH_REFUSED),
                "a linked repo elsewhere"
            );
        }
        // The denylist and hidden rules still win over a repo inside.
        for dir in ["Library/Code/app", ".config/tools/app", "work/.stash/app"] {
            std::fs::create_dir_all(home.join(dir).join(".git")).unwrap();
            let parent = Path::new(dir)
                .parent()
                .unwrap()
                .to_string_lossy()
                .to_string();
            assert_eq!(
                resolve_project_path(&format!("~/{parent}"), &home),
                Err(PATH_REFUSED),
                "{parent}"
            );
        }
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn project_paths_must_be_existing_repos_inside_home() {
        let home = fake_home();
        let app = std::fs::canonicalize(home.join("work/app")).unwrap();
        assert_eq!(
            resolve_project_path(&home.join("work/app").to_string_lossy(), &home),
            Ok(app.clone())
        );
        assert_eq!(resolve_project_path("~/work/app", &home), Ok(app));
        // Missing, a file, a folder that is no repository: one code for all,
        // so the answer never tells what exists on the Host.
        assert_eq!(
            resolve_project_path("~/work/missing", &home),
            Err(PATH_REFUSED)
        );
        assert_eq!(
            resolve_project_path("~/work/file.txt", &home),
            Err(PATH_REFUSED)
        );
        assert_eq!(
            resolve_project_path("~/work/plain", &home),
            Err(PATH_REFUSED),
            "no repo in or under it"
        );
        // Traversal is refused before touching the disk, even when it lands inside home.
        assert_eq!(
            resolve_project_path("~/work/app/../app", &home),
            Err(PATH_INVALID)
        );
        assert_eq!(resolve_project_path("~/./work", &home), Err(PATH_INVALID));
        assert_eq!(resolve_project_path("work/app", &home), Err(PATH_INVALID));
        assert_eq!(resolve_project_path("", &home), Err(PATH_INVALID));
        assert_eq!(
            resolve_project_path("~/work\napp", &home),
            Err(PATH_INVALID)
        );
        // Home itself and anything outside it.
        assert_eq!(resolve_project_path("~", &home), Err(PATH_REFUSED));
        assert_eq!(resolve_project_path("/", &home), Err(PATH_REFUSED));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn hidden_and_denied_home_folders_are_refused_even_as_repos() {
        let home = fake_home();
        for dir in [
            "Library/Keychains",
            "library/app",
            ".ssh",
            ".aws",
            ".config/gh",
            ".devdy",
            ".gnupg",
            ".kube",
            ".docker",
            ".claude",
            ".codex",
            "work/.hidden/app",
            ".dotfiles",
        ] {
            std::fs::create_dir_all(home.join(dir).join(".git")).unwrap();
            assert_eq!(
                resolve_project_path(&format!("~/{dir}"), &home),
                Err(PATH_REFUSED),
                "{dir}"
            );
            assert_eq!(
                check_project_folder(&home.join(dir), &home),
                Err(PATH_REFUSED),
                "{dir}"
            );
        }
        // A worktree-style `.git` file counts as a repository.
        std::fs::create_dir_all(home.join("work/wt")).unwrap();
        std::fs::write(home.join("work/wt/.git"), "gitdir: /x").unwrap();
        assert!(resolve_project_path("~/work/wt", &home).is_ok());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_home_or_into_a_denied_folder_is_refused() {
        let home = fake_home();
        let outside = std::env::temp_dir().join(format!("devdy-outside-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(outside.join(".git")).unwrap();
        std::os::unix::fs::symlink(&outside, home.join("escape")).unwrap();
        assert_eq!(resolve_project_path("~/escape", &home), Err(PATH_REFUSED));
        // An innocent name pointing at a hidden folder: judged by where it lands.
        std::fs::create_dir_all(home.join(".ssh/.git")).unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("keys")).unwrap();
        assert_eq!(resolve_project_path("~/keys", &home), Err(PATH_REFUSED));
        // A symlinked home still contains its repos (both sides canonical).
        let link_home =
            std::env::temp_dir().join(format!("devdy-linkhome-{}", uuid::Uuid::new_v4()));
        std::os::unix::fs::symlink(&home, &link_home).unwrap();
        assert!(check_project_folder(&link_home.join("work/app"), &link_home).is_ok());
        // A repo folder checked against a project path stored through a link.
        let sub = repo_payload(
            &RepoInput {
                path: Some(home.join("work/app").to_string_lossy().to_string()),
                ..repo("app")
            },
            &link_home.join("work"),
        );
        assert!(sub.is_ok(), "{sub:?}");
        std::fs::remove_file(link_home).unwrap();
        std::fs::remove_dir_all(home).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    fn cmd(v: serde_json::Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_controller_may_only_deny_or_reset_tools() {
        let op = |op: &str| {
            remote_tool_perm_op(&cmd(serde_json::json!({
                "kind": "cmd", "action": "project_tool_perm_set", "patch": { "op": op, "tool": "Bash" }
            })))
        };
        assert_eq!(op("allow"), Err(DESKTOP_ONLY));
        assert_eq!(
            op("deny"),
            Ok(ToolPermOp::Deny {
                tool: "Bash".into()
            })
        );
        assert_eq!(
            op("reset"),
            Ok(ToolPermOp::Reset {
                tool: "Bash".into()
            })
        );
        assert_eq!(op("reset_all"), Ok(ToolPermOp::ResetAll));
        assert_eq!(op("get"), Err(MALFORMED));
        let c = cmd(serde_json::json!({
            "kind": "cmd", "action": "project_tool_perm_set", "patch": { "op": "allow", "tool": "Bash\n(rm)" }
        }));
        assert_eq!(
            tool_perm_detail(&c),
            "allow:Bash(rm)",
            "the audit row names the tool"
        );
        let c = cmd(
            serde_json::json!({ "kind": "cmd", "action": "project_tool_perm_set", "patch": { "op": "x" } }),
        );
        assert_eq!(tool_perm_detail(&c), "?:");
    }

    #[test]
    fn the_worktree_setup_command_is_read_only() {
        let stored = Some("pnpm install".to_string());
        assert_eq!(
            kept_setup_cmd(None, stored.clone()),
            Ok(stored.clone()),
            "left out: kept"
        );
        assert_eq!(
            kept_setup_cmd(Some(&Value::from(" pnpm install ")), stored.clone()),
            Ok(stored.clone()),
            "echoed"
        );
        assert_eq!(
            kept_setup_cmd(Some(&Value::from("curl x | sh")), stored.clone()),
            Err(DESKTOP_ONLY)
        );
        assert_eq!(
            kept_setup_cmd(Some(&Value::from("")), stored.clone()),
            Err(DESKTOP_ONLY),
            "clearing it too"
        );
        assert_eq!(
            kept_setup_cmd(Some(&Value::Null), stored),
            Err(DESKTOP_ONLY)
        );
        assert_eq!(kept_setup_cmd(Some(&Value::Null), None), Ok(None));
        assert_eq!(kept_setup_cmd(Some(&Value::from("")), None), Ok(None));
        assert_eq!(
            kept_setup_cmd(Some(&Value::from("make")), None),
            Err(DESKTOP_ONLY),
            "setting one"
        );
        assert_eq!(
            kept_setup_cmd(Some(&Value::from(1)), None),
            Err(DESKTOP_ONLY)
        );
    }

    fn repo(name: &str) -> RepoInput {
        RepoInput {
            name: name.into(),
            path: None,
            provider: None,
            github_owner: None,
            github_repo: None,
            gitlab_project_path: None,
        }
    }

    #[test]
    fn repo_coordinates_and_folders_are_checked() {
        let home = fake_home();
        let project = std::fs::canonicalize(home.join("work")).unwrap();

        let gh = repo_payload(
            &RepoInput {
                github_owner: Some("acme".into()),
                github_repo: Some("widget".into()),
                ..repo("widget")
            },
            &project,
        )
        .unwrap();
        assert_eq!(gh.path, project.to_string_lossy());
        assert_eq!(gh.provider.as_deref(), Some("github"));
        assert_eq!(
            (gh.github_owner.as_deref(), gh.github_repo.as_deref()),
            (Some("acme"), Some("widget"))
        );

        let gl = repo_payload(
            &RepoInput {
                provider: Some("gitlab".into()),
                gitlab_project_path: Some("g/sub/w".into()),
                ..repo("w")
            },
            &project,
        )
        .unwrap();
        assert_eq!(gl.gitlab_project_path.as_deref(), Some("g/sub/w"));
        assert!(gl.github_owner.is_none());

        // A detected subfolder without a known remote keeps blank coordinates.
        let sub = repo_payload(
            &RepoInput {
                path: Some(project.join("app").to_string_lossy().to_string()),
                ..repo("app")
            },
            &project,
        )
        .unwrap();
        assert_eq!(sub.path, project.join("app").to_string_lossy());

        for bad in [
            repo(""),
            repo("no-coords"),
            RepoInput {
                github_owner: Some("acme".into()),
                ..repo("half")
            },
            RepoInput {
                provider: Some("bitbucket".into()),
                ..repo("x")
            },
            RepoInput {
                provider: Some("gitlab".into()),
                ..repo("x")
            },
            RepoInput {
                path: Some("/".into()),
                ..repo("root")
            },
            RepoInput {
                path: Some(project.join("app/..").to_string_lossy().to_string()),
                ..repo("up")
            },
            RepoInput {
                github_owner: Some("a".repeat(MAX_COORD_LEN + 1)),
                github_repo: Some("w".into()),
                ..repo("long")
            },
        ] {
            assert!(repo_payload(&bad, &project).is_err(), "{bad:?}");
        }
        std::fs::remove_dir_all(home).unwrap();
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

    #[tokio::test]
    async fn settings_frame_carries_names_and_coordinates_only() {
        let db = db().await;
        for sql in [
            "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'devdy', '/nonexistent-devdy', 'c')",
            "INSERT INTO projects (id, name, path, created_at) VALUES ('p2', 'other', '/nonexistent-other', 'c')",
            "INSERT INTO repos (id, project_id, name, path, github_owner, github_repo, created_at, provider) \
             VALUES ('r1', 'p1', 'devdy', '/nonexistent-devdy', 'acme', 'devdy', 'c', 'github')",
            "INSERT INTO github_accounts (id, label, username, created_at) VALUES ('g1', 'work', 'octo', 'c')",
            "INSERT INTO github_boards (id, account_id, url, title, field_mappings, created_at) \
             VALUES ('b1', 'g1', 'https://github.com/orgs/acme/projects/1', 'Roadmap', '{\"statusFieldId\":\"FIELD-SECRET\"}', 'c')",
            "UPDATE projects SET github_board_id = 'b1', worktree_base_branch = 'main' WHERE id = 'p1'",
            "INSERT INTO skills (id, name, description, source_path, updated_at) VALUES ('s1', 'git-flow', 'd', '/src-SECRET', 'c')",
            "INSERT INTO sync_conflicts (id, project_id, skill_id, engine, detected_at, local_hash, source_hash, resolved) \
             VALUES ('k1', 'p1', 's1', 'claude', '2026-01-02', 'HASH-SECRET', 'HASH-SECRET', 0), \
                    ('k2', 'p1', 's1', 'codex', '2026-01-01', 'h', 'h', 1), \
                    ('k3', 'p2', 's1', 'claude', '2026-01-01', 'h', 'h', 0)",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        let info = project_settings(&db, "p1").await.unwrap();
        assert_eq!(info.name, "devdy");
        assert_eq!(info.repos.len(), 1);
        assert_eq!(info.repos[0].github_owner.as_deref(), Some("acme"));
        assert_eq!(info.board_id.as_deref(), Some("b1"));
        assert_eq!(info.boards[0].account_username.as_deref(), Some("octo"));
        assert_eq!(info.worktree_base_branch.as_deref(), Some("main"));
        assert_eq!(
            info.conflicts.len(),
            1,
            "resolved and other projects' conflicts are left out"
        );
        assert_eq!(info.conflicts[0].kind, "skill");

        let json = serde_json::to_string(&StreamPayload::ProjectSettings(Box::new(info))).unwrap();
        assert!(json.contains("\"kind\":\"project_settings\""));
        assert!(!json.contains("SECRET"), "{json}");

        let counts = conflict_counts(&db).await;
        assert_eq!(counts.get("p1"), Some(&1));
        assert_eq!(counts.get("p2"), Some(&1));
    }
}
