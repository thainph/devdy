//! Remote Control Skills & Rules library (host feature
//! [`FEATURE_SKILLS_RULES`](crate::remote::protocol::FEATURE_SKILLS_RULES)):
//! the desktop's Skills and Rules screens — list, read, create, edit, delete,
//! apply to all projects, re-apply, import / export, a skill's extra files and
//! the skill / rule groups (members, order, apply to all).
//!
//! Every write goes through the `*_inner` function the desktop command uses.
//! The library is Host-wide, so every action needs a Controller that browses
//! every run and has the data screens ([`permitted`]).
//!
//! What a Controller can do here is what a paired device can already do by
//! running a session in a project (skills are files the CLIs read), so the
//! guard rails are about shape, not trust: every text is bounded
//! ([`MAX_FILE_BYTES`] per file, [`MAX_IMPORT_BYTES`] per archive), a skill
//! file path stays inside its skill folder ([`skill_rel_path`]: relative, no
//! `.` / `..`, no hidden segment, nothing reached through a symlink), and
//! nothing is ever executed on the Host as part of an edit. Errors leave the
//! Host as codes; their text (which may quote paths) goes to the debug log.
//! The frames carry names, descriptions and contents — never the library's
//! folder on the Host.

use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::commands::groups::{self, CreateGroupPayload, GroupKind, UpdateGroupPayload};
use crate::commands::{projects, rules, skills};
use crate::db::Db;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::data::valid_id;
use crate::remote::handler::{
    accept, command_ack, command_ack_item, message_claim_as, reject, send_payload, ClaimResult,
    HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, StreamPayload};

/// The actions, all under [`FEATURE_SKILLS_RULES`](crate::remote::protocol::FEATURE_SKILLS_RULES).
pub const ACTIONS: [&str; 19] = [
    "library_list",
    "library_get",
    "library_create",
    "library_update",
    "library_delete",
    "library_apply_all",
    "library_reapply",
    "library_import",
    "library_export",
    "skill_file_read",
    "skill_file_write",
    "skill_file_delete",
    "library_group_create",
    "library_group_update",
    "library_group_delete",
    "library_group_reorder",
    "library_group_members_get",
    "library_group_members_set",
    "library_group_apply_all",
];

pub fn is_action(action: &str) -> bool {
    ACTIONS.contains(&action)
}

/// Whether a session may run `action`: the library is Host-wide, so only for
/// a `multi_run` Controller with `data`.
pub fn permitted(action: &str, data: bool, multi_run: bool) -> bool {
    !is_action(action) || (data && multi_run)
}

/// Largest skill / rule markdown or skill file a Controller may write or read.
pub const MAX_FILE_BYTES: usize = 256 * 1024;
/// Largest skill archive a Controller may upload.
pub const MAX_IMPORT_BYTES: usize = 2 * 1024 * 1024;
/// Most bytes an imported archive may unpack to.
pub const MAX_UNPACKED_BYTES: usize = 8 * 1024 * 1024;
/// Most files in an imported archive, a listed skill or an export.
pub const MAX_FILES: usize = 200;
/// Largest export a Controller may download.
pub const MAX_EXPORT_BYTES: usize = 4 * 1024 * 1024;
/// Longest skill file path, and its deepest nesting.
pub const MAX_PATH_LEN: usize = 512;
pub const MAX_PATH_DEPTH: usize = 8;
/// Longest item / group name and description.
pub const MAX_NAME_LEN: usize = 200;
pub const MAX_DESCRIPTION_LEN: usize = 2_000;
/// Most members one group may be given at once.
pub const MAX_MEMBERS: usize = 1_000;

const SKILL_MD: &str = "SKILL.md";

// ---- Wire types ---------------------------------------------------------------

/// A skill or rule as listed (the desktop's row, minus its folder on the Host).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryItemInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub target: String,
    pub updated_at: String,
}

/// A skill / rule group (the desktop's `Group`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryGroupInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub position: i64,
    pub member_count: i64,
    pub updated_at: String,
}

/// One extra file of a skill folder.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillFileInfo {
    pub path: String,
    pub size: u64,
}

/// The library screen of one kind: its items, groups and memberships.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryInfo {
    pub item_kind: String,
    pub items: Vec<LibraryItemInfo>,
    pub groups: Vec<LibraryGroupInfo>,
    /// `[item id, group id]` pairs.
    pub item_groups: Vec<(String, String)>,
}

/// One item with its markdown (and, for a skill, its extra files).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryItemContent {
    pub item_kind: String,
    pub item: LibraryItemInfo,
    pub content: String,
    pub files: Vec<SkillFileInfo>,
}

/// What an apply / re-apply / member change did. `failed` names projects (or
/// items) only: the error text stays in the Host's log.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LibraryOutcome {
    pub command_id: String,
    pub applied: u64,
    pub failed: Vec<String>,
    pub saved_without_folder: Vec<String>,
}

/// A skill file's text, or why there is none (`too_large` | `binary` | `unreadable`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillFileContent {
    pub item_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

/// An export to save in the browser.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LibraryExport {
    pub command_id: String,
    pub file_name: String,
    pub data_base64: String,
}

// ---- Refusals -----------------------------------------------------------------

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
/// A name / target / description the desktop's editor would not save.
pub const INVALID: Refusal = Refusal::new(RejectReason::Malformed, "invalid");
/// Another item of the kind already has the name.
pub const NAME_TAKEN: Refusal = Refusal::new(RejectReason::Malformed, "name_taken");
/// Over a size limit.
pub const TOO_LARGE: Refusal = Refusal::new(RejectReason::Malformed, "too_large");
/// A skill file path outside its folder, hidden, through a symlink or SKILL.md.
pub const PATH_REFUSED: Refusal = Refusal::new(RejectReason::NotAllowed, "path_refused");

fn failed(e: String) -> Refusal {
    // The text may quote user data or paths: debug log only, never the wire.
    tracing::debug!(event = "remote_library_failed", error = %e);
    Refusal::new(RejectReason::Malformed, "failed")
}

// ---- Pure validation ----------------------------------------------------------

/// The kind a command names (`patch.kind`).
pub fn kind_of(cmd: &CmdPayload) -> Result<GroupKind, Refusal> {
    match patch_str(cmd, "kind") {
        Some("skill") => Ok(GroupKind::Skill),
        Some("rule") => Ok(GroupKind::Rule),
        _ => Err(MALFORMED),
    }
}

fn kind_name(kind: GroupKind) -> &'static str {
    match kind {
        GroupKind::Skill => "skill",
        GroupKind::Rule => "rule",
    }
}

fn patch_str<'a>(cmd: &'a CmdPayload, key: &str) -> Option<&'a str> {
    cmd.patch
        .as_ref()
        .and_then(|p| p.get(key))
        .and_then(Value::as_str)
}

/// A slug name, as `validate_skill_name` / `validate_rule_name` want it.
pub fn valid_slug(raw: Option<&str>) -> Result<String, Refusal> {
    let name = raw.map(str::trim).unwrap_or("");
    if name.is_empty()
        || name.len() > MAX_NAME_LEN
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return Err(INVALID);
    }
    Ok(name.to_string())
}

/// An item's editor fields (`patch`: name, description, target, content).
#[derive(Debug, Clone, PartialEq)]
pub struct ItemFields {
    pub name: String,
    pub description: String,
    pub target: String,
    pub content: String,
}

pub fn item_fields(cmd: &CmdPayload) -> Result<ItemFields, Refusal> {
    let name = valid_slug(patch_str(cmd, "name"))?;
    let description = patch_str(cmd, "description").map(str::trim).unwrap_or("");
    if description.is_empty() || description.len() > MAX_DESCRIPTION_LEN {
        return Err(INVALID);
    }
    let target = patch_str(cmd, "target").unwrap_or("both");
    if !matches!(target, "claude" | "codex" | "both") {
        return Err(INVALID);
    }
    let content = patch_str(cmd, "content").ok_or(MALFORMED)?;
    if content.len() > MAX_FILE_BYTES {
        return Err(TOO_LARGE);
    }
    Ok(ItemFields {
        name,
        description: description.to_string(),
        target: target.to_string(),
        content: content.to_string(),
    })
}

/// A group's fields (`patch`: name, description, color).
pub fn group_fields(cmd: &CmdPayload) -> Result<(String, String, Option<String>), Refusal> {
    let name = patch_str(cmd, "name").map(str::trim).unwrap_or("");
    if name.is_empty() || name.len() > MAX_NAME_LEN || name.chars().any(char::is_control) {
        return Err(INVALID);
    }
    let description = patch_str(cmd, "description").unwrap_or("");
    if description.len() > MAX_DESCRIPTION_LEN {
        return Err(INVALID);
    }
    let color = match cmd.patch.as_ref().and_then(|p| p.get("color")) {
        None | Some(Value::Null) => None,
        Some(Value::String(c))
            if ["primary", "info", "success", "warning", "neutral"].contains(&c.as_str()) =>
        {
            Some(c.clone())
        }
        Some(_) => return Err(INVALID),
    };
    Ok((name.to_string(), description.to_string(), color))
}

/// A path inside a skill folder, as typed: relative, `/`-separated, no empty,
/// `.` or `..` segment, no hidden segment, bounded. Checked before the disk
/// is touched ([`confined_file`] checks the disk).
pub fn skill_rel_path(raw: &str) -> Result<PathBuf, Refusal> {
    if raw.is_empty()
        || raw.len() > MAX_PATH_LEN
        || raw.starts_with('/')
        || raw.contains('\\')
        || raw.chars().any(char::is_control)
    {
        return Err(PATH_REFUSED);
    }
    let segments: Vec<&str> = raw.split('/').collect();
    if segments.len() > MAX_PATH_DEPTH
        || segments.iter().any(|s| {
            s.is_empty() || *s == "." || *s == ".." || s.starts_with('.') || s.contains(':')
        })
    {
        return Err(PATH_REFUSED);
    }
    let path: PathBuf = segments.iter().collect();
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(PATH_REFUSED);
    }
    Ok(path)
}

/// `rel` under the skill folder `root`, with nothing on the way a symlink
/// (the folder itself included) and the file, when it exists, a regular file.
pub fn confined_file(root: &Path, rel: &Path) -> Result<PathBuf, Refusal> {
    let meta = std::fs::symlink_metadata(root).map_err(|_| NOT_FOUND)?;
    if !meta.is_dir() {
        return Err(PATH_REFUSED);
    }
    let mut at = root.to_path_buf();
    let parts: Vec<_> = rel.components().collect();
    for (i, part) in parts.iter().enumerate() {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => return Err(PATH_REFUSED),
            Ok(m) if i + 1 < parts.len() && !m.is_dir() => return Err(PATH_REFUSED),
            Ok(m) if i + 1 == parts.len() && !m.is_file() => return Err(PATH_REFUSED),
            Ok(_) => {}
            Err(_) => break, // the rest does not exist yet
        }
    }
    Ok(root.join(rel))
}

/// The extra files of a skill folder (not SKILL.md), as the desktop lists
/// them: by name, hidden entries and symlinks left out, at most [`MAX_FILES`].
pub fn list_skill_files(root: &Path) -> Vec<SkillFileInfo> {
    fn walk(root: &Path, rel: &Path, depth: usize, out: &mut Vec<SkillFileInfo>) {
        let Ok(entries) = std::fs::read_dir(root.join(rel)) else {
            return;
        };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            if out.len() >= MAX_FILES {
                return;
            }
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            let path = rel.join(&name);
            if ft.is_dir() && depth < MAX_PATH_DEPTH {
                walk(root, &path, depth + 1, out);
            } else if ft.is_file() {
                let p = path.to_string_lossy().replace('\\', "/");
                if p != SKILL_MD {
                    out.push(SkillFileInfo {
                        path: p,
                        size: e.metadata().map(|m| m.len()).unwrap_or(0),
                    });
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, Path::new(""), 1, &mut out);
    out
}

/// A skill file's text for the viewer (or why it has none).
pub fn read_skill_file(root: &Path, rel: &Path) -> Result<Result<String, &'static str>, Refusal> {
    let full = confined_file(root, rel)?;
    let Ok(meta) = std::fs::metadata(&full) else {
        return Ok(Err("unreadable"));
    };
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Ok(Err("too_large"));
    }
    let Ok(bytes) = std::fs::read(&full) else {
        return Ok(Err("unreadable"));
    };
    match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\u{0}') => Ok(Ok(text)),
        _ => Ok(Err("binary")),
    }
}

/// Write `content` to `rel` in the skill folder (parents created). Never
/// SKILL.md: that goes through the editor's update.
pub fn write_skill_file(root: &Path, rel: &Path, content: &[u8]) -> Result<(), Refusal> {
    if content.len() > MAX_FILE_BYTES {
        return Err(TOO_LARGE);
    }
    if rel == Path::new(SKILL_MD) {
        return Err(PATH_REFUSED);
    }
    let full = confined_file(root, rel)?;
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).map_err(|e| failed(e.to_string()))?;
    }
    // Re-checked after creating the parents: a race cannot have put a link there.
    let full = confined_file(root, rel)?;
    crate::durable::write_atomic(&full, content).map_err(|e| failed(e.to_string()))
}

/// Delete the file `rel` of the skill folder (never SKILL.md, never a folder),
/// then any folders it leaves empty.
pub fn delete_skill_file(root: &Path, rel: &Path) -> Result<(), Refusal> {
    if rel == Path::new(SKILL_MD) {
        return Err(PATH_REFUSED);
    }
    let full = confined_file(root, rel)?;
    if !full.is_file() {
        return Err(NOT_FOUND);
    }
    std::fs::remove_file(&full).map_err(|e| failed(e.to_string()))?;
    let mut dir = full.parent().map(Path::to_path_buf);
    while let Some(d) = dir {
        if d == root || std::fs::remove_dir(&d).is_err() {
            break;
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    Ok(())
}

/// A skill archive checked in memory: its name (the top folder) and files.
#[derive(Debug, PartialEq)]
pub struct SkillArchive {
    pub name: String,
    pub files: Vec<(PathBuf, Vec<u8>)>,
}

/// Unpack a skill archive (`<name>/SKILL.md`, `<name>/references/…`) in
/// memory. Every entry must sit under the one top folder, pass
/// [`skill_rel_path`], be a plain file (no symlink) of at most
/// [`MAX_FILE_BYTES`]; at most [`MAX_FILES`] files and [`MAX_UNPACKED_BYTES`]
/// in all; SKILL.md is required.
pub fn unpack_skill_archive(bytes: &[u8]) -> Result<SkillArchive, Refusal> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(TOO_LARGE);
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| INVALID)?;
    if archive.len() > MAX_FILES * 4 {
        return Err(TOO_LARGE);
    }
    let mut name: Option<String> = None;
    let mut files = Vec::new();
    let mut total = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|_| INVALID)?;
        let raw = entry.name().to_string();
        let (top, rest) = raw.split_once('/').unwrap_or((raw.as_str(), ""));
        let top = valid_slug(Some(top))?;
        match &name {
            None => name = Some(top),
            Some(n) if *n == top => {}
            Some(_) => return Err(PATH_REFUSED),
        }
        if entry.is_dir() {
            continue;
        }
        if entry.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
            return Err(PATH_REFUSED); // a symlink entry
        }
        let rel = skill_rel_path(rest)?;
        if files.len() >= MAX_FILES || entry.size() > MAX_FILE_BYTES as u64 {
            return Err(TOO_LARGE);
        }
        let mut data = Vec::new();
        (&mut entry)
            .take(MAX_FILE_BYTES as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| INVALID)?;
        total += data.len();
        if data.len() > MAX_FILE_BYTES || total > MAX_UNPACKED_BYTES {
            return Err(TOO_LARGE);
        }
        files.push((rel, data));
    }
    let name = name.ok_or(INVALID)?;
    if !files.iter().any(|(p, _)| p == Path::new(SKILL_MD)) {
        return Err(INVALID);
    }
    Ok(SkillArchive { name, files })
}

/// Zip a skill folder as `<name>/<file>` (SKILL.md and the listed files only:
/// no hidden entry, no symlink), at most [`MAX_EXPORT_BYTES`].
pub fn zip_skill(root: &Path, name: &str) -> Result<Vec<u8>, Refusal> {
    let mut paths = vec![SKILL_MD.to_string()];
    paths.extend(list_skill_files(root).into_iter().map(|f| f.path));
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let mut total = 0usize;
    for p in paths {
        let full = confined_file(root, Path::new(&p))?;
        let Ok(data) = std::fs::read(&full) else {
            continue;
        };
        total += data.len();
        if total > MAX_EXPORT_BYTES {
            return Err(TOO_LARGE);
        }
        zip.start_file(format!("{name}/{p}"), options)
            .map_err(|e| failed(e.to_string()))?;
        zip.write_all(&data).map_err(|e| failed(e.to_string()))?;
    }
    Ok(zip
        .finish()
        .map_err(|e| failed(e.to_string()))?
        .into_inner())
}

/// Bytes sent base64 in `data_base64`, refusing an oversize payload unread.
fn decode_base64(raw: Option<&str>, max: usize) -> Result<Vec<u8>, Refusal> {
    let raw = raw.map(str::trim).unwrap_or("");
    if raw.len() > max / 3 * 4 + 8 {
        return Err(TOO_LARGE);
    }
    base64::engine::general_purpose::STANDARD
        .decode(raw)
        .map_err(|_| MALFORMED)
}

// ---- Reads --------------------------------------------------------------------

fn item_info_skill(s: skills::Skill) -> LibraryItemInfo {
    LibraryItemInfo {
        id: s.id,
        name: s.name,
        description: s.description,
        target: s.target,
        updated_at: s.updated_at,
    }
}

fn item_info_rule(r: rules::Rule) -> LibraryItemInfo {
    LibraryItemInfo {
        id: r.id,
        name: r.name,
        description: r.description,
        target: r.target,
        updated_at: r.updated_at,
    }
}

/// The library frame for `kind`.
pub async fn library(db: &Db, kind: GroupKind) -> Result<LibraryInfo, String> {
    let items = match kind {
        GroupKind::Skill => skills::list_skills_inner(db)
            .await?
            .into_iter()
            .map(item_info_skill)
            .collect(),
        GroupKind::Rule => rules::list_rules_inner(db)
            .await?
            .into_iter()
            .map(item_info_rule)
            .collect(),
    };
    let groups = groups::list_groups_inner(db, kind)
        .await?
        .into_iter()
        .map(|g| LibraryGroupInfo {
            id: g.id,
            name: g.name,
            description: g.description,
            color: g.color,
            position: g.position,
            member_count: g.member_count,
            updated_at: g.updated_at,
        })
        .collect();
    Ok(LibraryInfo {
        item_kind: kind_name(kind).to_string(),
        items,
        groups,
        item_groups: groups::get_item_groups_inner(db, kind).await?,
    })
}

/// An item's markdown, its row and (a skill's) extra files, plus its source
/// on the Host (kept here: the frame never carries it).
async fn item_content(
    db: &Db,
    kind: GroupKind,
    id: &str,
) -> Result<(LibraryItemContent, PathBuf), Refusal> {
    let exists = match kind {
        GroupKind::Skill => skills::list_skills_inner(db)
            .await
            .map_err(failed)?
            .iter()
            .any(|s| s.id == id),
        GroupKind::Rule => rules::list_rules_inner(db)
            .await
            .map_err(failed)?
            .iter()
            .any(|r| r.id == id),
    };
    if !exists {
        return Err(NOT_FOUND);
    }
    Ok(match kind {
        GroupKind::Skill => {
            let sc = skills::get_skill_inner(db, id).await.map_err(failed)?;
            let source = PathBuf::from(&sc.skill.source_path);
            let files = list_skill_files(&source);
            (
                LibraryItemContent {
                    item_kind: "skill".into(),
                    item: item_info_skill(sc.skill),
                    content: sc.content,
                    files,
                },
                source,
            )
        }
        GroupKind::Rule => {
            let rc = rules::get_rule_inner(db, id).await.map_err(failed)?;
            let source = PathBuf::from(&rc.rule.source_path);
            (
                LibraryItemContent {
                    item_kind: "rule".into(),
                    item: item_info_rule(rc.rule),
                    content: rc.content,
                    files: vec![],
                },
                source,
            )
        }
    })
}

async fn name_taken(
    db: &Db,
    kind: GroupKind,
    name: &str,
    except: Option<&str>,
) -> Result<bool, Refusal> {
    let table = if kind == GroupKind::Skill {
        "skills"
    } else {
        "rules"
    };
    let row = sqlx::query(&format!(
        "SELECT 1 FROM {table} WHERE name = ? AND id != ? LIMIT 1"
    ))
    .bind(name)
    .bind(except.unwrap_or(""))
    .fetch_optional(db)
    .await
    .map_err(|e| failed(e.to_string()))?;
    Ok(row.is_some())
}

async fn item_exists(db: &Db, kind: GroupKind, id: &str) -> bool {
    let table = if kind == GroupKind::Skill {
        "skills"
    } else {
        "rules"
    };
    crate::remote::data::exists(db, table, id).await
}

async fn group_exists(db: &Db, kind: GroupKind, id: &str) -> bool {
    let table = if kind == GroupKind::Skill {
        "skill_groups"
    } else {
        "rule_groups"
    };
    crate::remote::data::exists(db, table, id).await
}

// ---- Dispatch -----------------------------------------------------------------

type LibResult = Result<Option<String>, Refusal>;

/// Run one library action (allow-listed, rate-limited and flag-gated).
pub(crate) async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = cmd.action.as_str();
    if !permitted(action, ctx.data, ctx.multi_run) {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return;
    }
    // A re-sent create (lost ack) carries the same client_msg_id: created
    // once, the duplicate acked with the first one's id.
    let claim = matches!(
        action,
        "library_create" | "library_import" | "library_group_create"
    )
    .then(|| {
        cmd.client_msg_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
    })
    .flatten()
    .map(|id| format!("{action}:{id}"));
    if let Some(key) = &claim {
        if message_claim_as(ctx, cmd, key, ClaimResult::Item).await != MessageClaim::Fresh {
            return;
        }
    }
    let result = run(ctx, cmd).await;
    if let Some(key) = &claim {
        let mut idem = ctx.idem.lock().await;
        match &result {
            Ok(Some(id)) => idem.finish_message_with(key, Some(id)),
            Ok(None) => idem.finish_message(key, true),
            Err(_) => idem.finish_message(key, false),
        }
    }
    // A file edit names its file in the audit row.
    let detail =
        matches!(action, "skill_file_write" | "skill_file_delete").then(|| file_detail(cmd));
    match result {
        Ok(created) => {
            accept(ctx, action, None, detail.as_deref()).await;
            command_ack_item(ctx, cmd, created).await;
        }
        Err(refusal) => {
            match &detail {
                Some(d) => {
                    let reason = format!("{} {d}", refusal.audit.as_str());
                    crate::remote::audit::audit(
                        &ctx.db,
                        None,
                        Some(&ctx.room_id),
                        None,
                        action,
                        crate::remote::audit::RESULT_REJECTED,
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

/// `<item id>:<path>` for the audit row, the path bounded and printable.
pub(crate) fn file_detail(cmd: &CmdPayload) -> String {
    let clean = |s: &str, n: usize| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(n)
            .collect::<String>()
    };
    format!(
        "{}:{}",
        clean(cmd.item_id.as_deref().unwrap_or(""), 64),
        clean(cmd.path.as_deref().unwrap_or(""), 200)
    )
}

async fn run(ctx: &HandlerCtx, cmd: &CmdPayload) -> LibResult {
    let kind = match cmd.action.as_str() {
        "skill_file_read" | "skill_file_write" | "skill_file_delete" => GroupKind::Skill,
        _ => kind_of(cmd)?,
    };
    let db = &ctx.db;
    match cmd.action.as_str() {
        "library_list" => push_library(ctx, kind).await,
        "library_get" => {
            let id = require_item(db, kind, cmd).await?;
            let (content, _) = item_content(db, kind, &id).await?;
            send_payload(ctx, StreamPayload::LibraryItem(Box::new(content))).await;
            Ok(None)
        }
        "library_create" => {
            let f = item_fields(cmd)?;
            if name_taken(db, kind, &f.name, None).await? {
                return Err(NAME_TAKEN);
            }
            let id = match kind {
                GroupKind::Skill => {
                    let dir = skills::skills_dir(&ctx.app);
                    let payload = skills::CreateSkillPayload {
                        name: f.name,
                        description: f.description,
                        target: f.target,
                        content: f.content,
                    };
                    skills::create_skill_inner(&dir, db, payload)
                        .await
                        .map_err(failed)?
                        .id
                }
                GroupKind::Rule => {
                    let dir = rules::rules_dir(&ctx.app);
                    let payload = rules::CreateRulePayload {
                        name: f.name,
                        description: f.description,
                        target: f.target,
                        content: f.content,
                    };
                    rules::create_rule_inner(&dir, db, payload)
                        .await
                        .map_err(failed)?
                        .id
                }
            };
            push_library(ctx, kind).await?;
            Ok(Some(id))
        }
        "library_update" => {
            let id = require_item(db, kind, cmd).await?;
            let f = item_fields(cmd)?;
            if name_taken(db, kind, &f.name, Some(&id)).await? {
                return Err(NAME_TAKEN);
            }
            let outcome = match kind {
                GroupKind::Skill => {
                    let payload = skills::UpdateSkillPayload {
                        id,
                        name: f.name,
                        description: f.description,
                        target: f.target,
                        content: f.content,
                    };
                    skills::update_skill_inner(&skills::skills_dir(&ctx.app), db, payload)
                        .await
                        .map(|_| ())
                }
                GroupKind::Rule => {
                    let payload = rules::UpdateRulePayload {
                        id,
                        name: f.name,
                        description: f.description,
                        target: f.target,
                        content: f.content,
                    };
                    rules::update_rule_inner(&rules::rules_dir(&ctx.app), db, payload)
                        .await
                        .map(|_| ())
                }
            };
            // Saved even when syncing to a project failed: the list moves either way.
            push_library(ctx, kind).await?;
            outcome.map(|_| None).map_err(failed)
        }
        "library_delete" => {
            let id = require_item(db, kind, cmd).await?;
            let outcome = match kind {
                GroupKind::Skill => skills::delete_skill_inner(db, &id, false).await,
                GroupKind::Rule => rules::delete_rule_inner(db, &id, false).await,
            };
            projects::emit_projects_changed(&ctx.app);
            push_library(ctx, kind).await?;
            outcome.map(|_| None).map_err(failed)
        }
        "library_apply_all" | "library_reapply" => {
            let id = if cmd.action == "library_reapply"
                && cmd.item_id.as_deref().unwrap_or("").is_empty()
            {
                None
            } else {
                Some(require_item(db, kind, cmd).await?)
            };
            let outcome = match (kind, cmd.action.as_str()) {
                (GroupKind::Skill, "library_apply_all") => {
                    projects::apply_skill_to_all_projects_inner(db, id.as_deref().unwrap_or(""))
                        .await
                }
                (GroupKind::Rule, "library_apply_all") => {
                    rules::apply_rule_to_all_projects_inner(db, id.as_deref().unwrap_or("")).await
                }
                (GroupKind::Skill, _) => projects::reapply_skills_inner(db, id).await,
                (GroupKind::Rule, _) => rules::reapply_rules_inner(db, id).await,
            }
            .map_err(failed)?;
            projects::emit_projects_changed(&ctx.app);
            send_outcome(
                ctx,
                cmd,
                outcome.applied as u64,
                outcome
                    .failures
                    .into_iter()
                    .map(|f| f.project_name)
                    .collect(),
                outcome
                    .saved_without_folder
                    .into_iter()
                    .map(|s| s.project_name)
                    .collect(),
            )
            .await;
            Ok(None)
        }
        "library_import" => {
            let id = match kind {
                GroupKind::Skill => {
                    let bytes = decode_base64(cmd.data_base64.as_deref(), MAX_IMPORT_BYTES)?;
                    let archive = unpack_skill_archive(&bytes)?;
                    let dest = skills::skills_dir(&ctx.app).join(&archive.name);
                    std::fs::create_dir_all(&dest).map_err(|e| failed(e.to_string()))?;
                    for (rel, data) in &archive.files {
                        // SKILL.md is the archive's own: written like any file here.
                        let full = confined_file(&dest, rel)?;
                        if let Some(parent) = full.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| failed(e.to_string()))?;
                        }
                        let full = confined_file(&dest, rel)?;
                        std::fs::write(&full, data).map_err(|e| failed(e.to_string()))?;
                    }
                    skills::register_imported_skill_inner(db, archive.name, &dest)
                        .await
                        .map_err(failed)?
                        .id
                }
                GroupKind::Rule => {
                    let content = cmd.content.as_deref().ok_or(MALFORMED)?;
                    if content.len() > MAX_FILE_BYTES {
                        return Err(TOO_LARGE);
                    }
                    let stem = cmd.file_name.as_deref().map(|n| {
                        Path::new(n)
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default()
                    });
                    // The name (frontmatter, else the file's) must be a slug.
                    let (fm_name, _, _) = rules::parse_rule_frontmatter(content);
                    let name = if fm_name.is_empty() {
                        stem.clone().unwrap_or_default()
                    } else {
                        fm_name
                    };
                    valid_slug(Some(&name))?;
                    rules::import_rule_inner(
                        &rules::rules_dir(&ctx.app),
                        db,
                        content,
                        stem.as_deref(),
                    )
                    .await
                    .map_err(failed)?
                    .id
                }
            };
            push_library(ctx, kind).await?;
            Ok(Some(id))
        }
        "library_export" => {
            let id = require_item(db, kind, cmd).await?;
            let (content, source) = item_content(db, kind, &id).await?;
            let (file_name, bytes) = match kind {
                GroupKind::Skill => (
                    format!("{}.zip", content.item.name),
                    zip_skill(&source, &content.item.name)?,
                ),
                GroupKind::Rule => {
                    if content.content.len() > MAX_EXPORT_BYTES {
                        return Err(TOO_LARGE);
                    }
                    (
                        format!("{}.md", content.item.name),
                        content.content.into_bytes(),
                    )
                }
            };
            send_payload(
                ctx,
                StreamPayload::LibraryExport(LibraryExport {
                    command_id: cmd.command_id.clone().unwrap_or_default(),
                    file_name,
                    data_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
                }),
            )
            .await;
            Ok(None)
        }
        "skill_file_read" | "skill_file_write" | "skill_file_delete" => {
            let id = require_item(db, kind, cmd).await?;
            let raw = cmd.path.as_deref().unwrap_or("");
            let rel = skill_rel_path(raw)?;
            let sc = skills::get_skill_inner(db, &id).await.map_err(failed)?;
            let root = PathBuf::from(&sc.skill.source_path);
            match cmd.action.as_str() {
                "skill_file_read" => {
                    let read = read_skill_file(&root, &rel)?;
                    let (text, issue) = match read {
                        Ok(t) => (Some(t), None),
                        Err(i) => (None, Some(i.to_string())),
                    };
                    send_payload(
                        ctx,
                        StreamPayload::SkillFile(SkillFileContent {
                            item_id: id,
                            path: raw.to_string(),
                            text,
                            issue,
                        }),
                    )
                    .await;
                }
                "skill_file_write" => {
                    let content = cmd.content.as_deref().ok_or(MALFORMED)?;
                    write_skill_file(&root, &rel, content.as_bytes())?;
                    touch_skill(db, &id).await;
                    push_library(ctx, kind).await?;
                }
                _ => {
                    delete_skill_file(&root, &rel)?;
                    touch_skill(db, &id).await;
                    push_library(ctx, kind).await?;
                }
            }
            Ok(None)
        }
        "library_group_create" => {
            let (name, description, color) = group_fields(cmd)?;
            let g = groups::create_group_inner(
                db,
                kind,
                CreateGroupPayload {
                    name,
                    description,
                    color,
                },
            )
            .await
            .map_err(failed)?;
            push_library(ctx, kind).await?;
            Ok(Some(g.id))
        }
        "library_group_update" => {
            let id = require_group(db, kind, cmd).await?;
            let (name, description, color) = group_fields(cmd)?;
            groups::update_group_inner(
                db,
                kind,
                UpdateGroupPayload {
                    id,
                    name,
                    description,
                    color,
                },
            )
            .await
            .map_err(failed)?;
            push_library(ctx, kind).await?;
            Ok(None)
        }
        "library_group_delete" => {
            let id = require_group(db, kind, cmd).await?;
            groups::delete_group_inner(db, kind, &id)
                .await
                .map_err(failed)?;
            projects::emit_projects_changed(&ctx.app);
            push_library(ctx, kind).await?;
            Ok(None)
        }
        "library_group_reorder" => {
            let ids = id_list(cmd)?;
            let current: Vec<String> = groups::list_groups_inner(db, kind)
                .await
                .map_err(failed)?
                .into_iter()
                .map(|g| g.id)
                .collect();
            // A permutation of the current groups, nothing else.
            let mut a = ids.clone();
            let mut b = current;
            a.sort();
            b.sort();
            if a != b {
                return Err(MALFORMED);
            }
            groups::reorder_groups_inner(db, kind, &ids)
                .await
                .map_err(failed)?;
            push_library(ctx, kind).await?;
            Ok(None)
        }
        "library_group_members_get" => {
            let id = require_group(db, kind, cmd).await?;
            let item_ids = groups::member_ids(db, kind, &id).await.map_err(failed)?;
            send_payload(
                ctx,
                StreamPayload::LibraryGroupMembers {
                    item_kind: kind_name(kind).to_string(),
                    group_id: id,
                    item_ids,
                },
            )
            .await;
            Ok(None)
        }
        "library_group_members_set" => {
            let id = require_group(db, kind, cmd).await?;
            let ids = id_list(cmd)?;
            for item in &ids {
                if !item_exists(db, kind, item).await {
                    return Err(NOT_FOUND);
                }
            }
            let outcome = groups::set_group_members_inner(db, kind, &id, ids)
                .await
                .map_err(failed)?;
            projects::emit_projects_changed(&ctx.app);
            push_library(ctx, kind).await?;
            send_outcome(
                ctx,
                cmd,
                outcome.applied as u64,
                outcome.failures.into_iter().map(|f| f.item_name).collect(),
                vec![],
            )
            .await;
            Ok(None)
        }
        "library_group_apply_all" => {
            let id = require_group(db, kind, cmd).await?;
            let outcome = groups::apply_group_to_all_projects_inner(db, kind, &id)
                .await
                .map_err(failed)?;
            projects::emit_projects_changed(&ctx.app);
            send_outcome(
                ctx,
                cmd,
                outcome.applied as u64,
                outcome
                    .failures
                    .into_iter()
                    .map(|f| f.project_name)
                    .collect(),
                outcome
                    .saved_without_folder
                    .into_iter()
                    .map(|s| s.project_name)
                    .collect(),
            )
            .await;
            Ok(None)
        }
        _ => Err(Refusal::new(RejectReason::NotAllowed, "not_allowed")),
    }
}

/// `item_ids`: distinct valid ids, bounded.
fn id_list(cmd: &CmdPayload) -> Result<Vec<String>, Refusal> {
    let raw = cmd.item_ids.as_deref().ok_or(MALFORMED)?;
    if raw.len() > MAX_MEMBERS {
        return Err(TOO_LARGE);
    }
    let mut out: Vec<String> = Vec::with_capacity(raw.len());
    for id in raw {
        let id = valid_id(Some(id)).map_err(|_| MALFORMED)?;
        if out.contains(&id) {
            return Err(MALFORMED);
        }
        out.push(id);
    }
    Ok(out)
}

async fn require_item(db: &Db, kind: GroupKind, cmd: &CmdPayload) -> Result<String, Refusal> {
    let id = valid_id(cmd.item_id.as_deref()).map_err(|_| MALFORMED)?;
    if !item_exists(db, kind, &id).await {
        return Err(NOT_FOUND);
    }
    Ok(id)
}

async fn require_group(db: &Db, kind: GroupKind, cmd: &CmdPayload) -> Result<String, Refusal> {
    let id = valid_id(cmd.item_id.as_deref()).map_err(|_| MALFORMED)?;
    if !group_exists(db, kind, &id).await {
        return Err(NOT_FOUND);
    }
    Ok(id)
}

/// A skill's files changed: its row moves (the list's "updated").
async fn touch_skill(db: &Db, id: &str) {
    let _ = sqlx::query("UPDATE skills SET updated_at = ? WHERE id = ?")
        .bind(chrono::Utc::now().to_rfc3339())
        .bind(id)
        .execute(db)
        .await;
}

async fn push_library(ctx: &HandlerCtx, kind: GroupKind) -> LibResult {
    let info = library(&ctx.db, kind).await.map_err(failed)?;
    send_payload(ctx, StreamPayload::Library(Box::new(info))).await;
    Ok(None)
}

async fn send_outcome(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    applied: u64,
    failed: Vec<String>,
    saved_without_folder: Vec<String>,
) {
    let mut saved = saved_without_folder;
    saved.dedup();
    send_payload(
        ctx,
        StreamPayload::LibraryOutcome(LibraryOutcome {
            command_id: cmd.command_id.clone().unwrap_or_default(),
            applied,
            failed,
            saved_without_folder: saved,
        }),
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("devdy-lib-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cmd(v: serde_json::Value) -> CmdPayload {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn library_actions_need_data_and_multi_run() {
        for a in ACTIONS {
            assert!(!permitted(a, false, true), "{a}");
            assert!(!permitted(a, true, false), "{a}");
            assert!(permitted(a, true, true), "{a}");
        }
        assert!(
            permitted("todo_list", false, false),
            "other actions are not this module's"
        );
        for a in ACTIONS {
            assert!(
                crate::remote::command::is_allowed_action(a),
                "{a} allow-listed"
            );
            let read = matches!(
                a,
                "library_list" | "library_get" | "skill_file_read" | "library_group_members_get"
            );
            assert_eq!(
                crate::remote::command::is_read_only_action(a),
                read,
                "{a} budget"
            );
        }
        assert!(crate::remote::protocol::HOST_FEATURES
            .contains(&crate::remote::protocol::FEATURE_SKILLS_RULES));
    }

    #[test]
    fn skill_file_paths_stay_relative_and_visible() {
        assert_eq!(
            skill_rel_path("references/api.md"),
            Ok(PathBuf::from("references/api.md"))
        );
        assert_eq!(
            skill_rel_path("scripts/run.sh"),
            Ok(PathBuf::from("scripts/run.sh"))
        );
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../../x",
            "a/./b",
            "./a",
            ".env",
            "refs/.hidden",
            ".git/config",
            "a//b",
            "a\\b",
            "C:/x",
            "a\nb",
            "a/b/c/d/e/f/g/h/i",
        ] {
            assert_eq!(skill_rel_path(bad), Err(PATH_REFUSED), "{bad:?}");
        }
        assert_eq!(
            skill_rel_path(&"a".repeat(MAX_PATH_LEN + 1)),
            Err(PATH_REFUSED)
        );
    }

    #[test]
    fn skill_files_are_written_read_listed_and_deleted_inside_the_folder() {
        let root = temp_dir("files");
        std::fs::write(root.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
        let rel = skill_rel_path("references/api.md").unwrap();
        write_skill_file(&root, &rel, b"# API").unwrap();
        assert_eq!(read_skill_file(&root, &rel), Ok(Ok("# API".to_string())));
        std::fs::write(root.join(".secret"), "x").unwrap();
        let files = list_skill_files(&root);
        assert_eq!(
            files,
            vec![SkillFileInfo {
                path: "references/api.md".into(),
                size: 5
            }],
            "hidden and SKILL.md left out"
        );

        // Size limit, SKILL.md and binaries.
        assert_eq!(
            write_skill_file(&root, &rel, &vec![b'a'; MAX_FILE_BYTES + 1]),
            Err(TOO_LARGE)
        );
        assert_eq!(
            write_skill_file(&root, Path::new("SKILL.md"), b"x"),
            Err(PATH_REFUSED)
        );
        assert_eq!(
            delete_skill_file(&root, Path::new("SKILL.md")),
            Err(PATH_REFUSED)
        );
        std::fs::write(root.join("bin.dat"), [0u8, 1, 2]).unwrap();
        assert_eq!(
            read_skill_file(&root, Path::new("bin.dat")),
            Ok(Err("binary"))
        );
        std::fs::write(root.join("big.txt"), vec![b'a'; MAX_FILE_BYTES + 1]).unwrap();
        assert_eq!(
            read_skill_file(&root, Path::new("big.txt")),
            Ok(Err("too_large"))
        );

        // A folder is not a file.
        assert_eq!(
            write_skill_file(&root, Path::new("references"), b"x"),
            Err(PATH_REFUSED)
        );

        delete_skill_file(&root, &rel).unwrap();
        assert!(
            !root.join("references").exists(),
            "the emptied folder goes too"
        );
        assert_eq!(delete_skill_file(&root, &rel), Err(NOT_FOUND));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_reached_through_a_symlink() {
        let root = temp_dir("links");
        let outside = temp_dir("outside");
        std::fs::write(outside.join("target.txt"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("refs")).unwrap();
        std::os::unix::fs::symlink(outside.join("target.txt"), root.join("link.txt")).unwrap();
        assert_eq!(
            write_skill_file(&root, Path::new("refs/new.md"), b"x"),
            Err(PATH_REFUSED)
        );
        assert!(!outside.join("new.md").exists());
        assert_eq!(
            write_skill_file(&root, Path::new("link.txt"), b"x"),
            Err(PATH_REFUSED)
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("target.txt")).unwrap(),
            "secret"
        );
        assert_eq!(
            read_skill_file(&root, Path::new("link.txt")),
            Err(PATH_REFUSED)
        );
        assert_eq!(
            delete_skill_file(&root, Path::new("link.txt")),
            Err(PATH_REFUSED)
        );
        assert!(list_skill_files(&root).is_empty(), "links are not listed");
        // A skill folder that is itself a link is refused.
        let linked_root = temp_dir("lroot").join("skill");
        std::os::unix::fs::symlink(&outside, &linked_root).unwrap();
        assert_eq!(
            write_skill_file(&linked_root, Path::new("a.md"), b"x"),
            Err(PATH_REFUSED)
        );
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(outside).unwrap();
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn skill_archives_are_checked_before_anything_is_written() {
        let ok = unpack_skill_archive(&zip_of(&[
            ("my-skill/SKILL.md", b"---\n"),
            ("my-skill/references/a.md", b"a"),
        ]))
        .unwrap();
        assert_eq!(ok.name, "my-skill");
        assert_eq!(ok.files.len(), 2);
        for bad in [
            zip_of(&[("my-skill/../evil/SKILL.md", b"x")]),
            zip_of(&[("my-skill/SKILL.md", b"x"), ("other/SKILL.md", b"x")]),
            zip_of(&[("my-skill/SKILL.md", b"x"), ("my-skill/.git/config", b"x")]),
            zip_of(&[("my skill/SKILL.md", b"x")]),
            zip_of(&[("my-skill/readme.md", b"x")]),
        ] {
            assert!(unpack_skill_archive(&bad).is_err());
        }
        let big = vec![b'a'; MAX_FILE_BYTES + 1];
        assert_eq!(
            unpack_skill_archive(&zip_of(&[("s/SKILL.md", b"x"), ("s/big.md", &big)])),
            Err(TOO_LARGE)
        );
        assert_eq!(unpack_skill_archive(b"not a zip"), Err(INVALID));
        assert_eq!(
            unpack_skill_archive(&vec![0; MAX_IMPORT_BYTES + 1]),
            Err(TOO_LARGE)
        );
    }

    #[test]
    fn a_skill_exports_its_visible_files_only() {
        let root = temp_dir("export");
        std::fs::write(root.join("SKILL.md"), "---\nname: s\n---\n").unwrap();
        std::fs::create_dir_all(root.join("refs")).unwrap();
        std::fs::write(root.join("refs/a.md"), "a").unwrap();
        std::fs::write(root.join(".env"), "SECRET").unwrap();
        let bytes = zip_skill(&root, "s").unwrap();
        let back = unpack_skill_archive(&bytes).unwrap();
        let mut names: Vec<_> = back
            .files
            .iter()
            .map(|(p, _)| p.to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names, vec!["SKILL.md", "refs/a.md"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn editor_fields_are_validated_like_the_desktop() {
        let ok = item_fields(&cmd(serde_json::json!({
            "kind": "cmd", "action": "library_create",
            "patch": { "kind": "skill", "name": "git-flow", "description": "d", "target": "codex", "content": "x" }
        })))
        .unwrap();
        assert_eq!(
            (ok.name.as_str(), ok.target.as_str()),
            ("git-flow", "codex")
        );
        for patch in [
            serde_json::json!({ "name": "bad name", "description": "d", "content": "x" }),
            serde_json::json!({ "name": "../x", "description": "d", "content": "x" }),
            serde_json::json!({ "name": "ok", "description": "", "content": "x" }),
            serde_json::json!({ "name": "ok", "description": "d", "target": "gpt", "content": "x" }),
        ] {
            let c = cmd(
                serde_json::json!({ "kind": "cmd", "action": "library_create", "patch": patch }),
            );
            assert_eq!(item_fields(&c), Err(INVALID), "{patch}");
        }
        let big = cmd(serde_json::json!({
            "kind": "cmd", "action": "library_create",
            "patch": { "name": "ok", "description": "d", "content": "a".repeat(MAX_FILE_BYTES + 1) }
        }));
        assert_eq!(item_fields(&big), Err(TOO_LARGE));
        let g = cmd(
            serde_json::json!({ "kind": "cmd", "action": "library_group_create", "patch": { "name": " Core ", "color": "info" } }),
        );
        assert_eq!(
            group_fields(&g),
            Ok(("Core".into(), "".into(), Some("info".into())))
        );
        let g = cmd(
            serde_json::json!({ "kind": "cmd", "action": "library_group_create", "patch": { "name": "x", "color": "red" } }),
        );
        assert_eq!(group_fields(&g), Err(INVALID));
    }

    #[test]
    fn the_audit_detail_names_the_file_printably() {
        let c = cmd(
            serde_json::json!({ "kind": "cmd", "action": "skill_file_write", "item_id": "s1", "path": "refs/a\n.md" }),
        );
        assert_eq!(file_detail(&c), "s1:refs/a.md");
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
    async fn the_library_frame_carries_no_host_path() {
        let db = db().await;
        let dir = temp_dir("frame");
        let payload = skills::CreateSkillPayload {
            name: "git-flow".into(),
            description: "Branching".into(),
            target: "both".into(),
            content: "---\nname: git-flow\n---\n".into(),
        };
        let skill = skills::create_skill_inner(&dir, &db, payload)
            .await
            .unwrap();
        let g = groups::create_group_inner(
            &db,
            GroupKind::Skill,
            CreateGroupPayload {
                name: "Core".into(),
                description: "".into(),
                color: None,
            },
        )
        .await
        .unwrap();
        groups::set_group_members_inner(&db, GroupKind::Skill, &g.id, vec![skill.id.clone()])
            .await
            .unwrap();
        let info = library(&db, GroupKind::Skill).await.unwrap();
        assert_eq!(info.items.len(), 1);
        assert_eq!(info.item_groups, vec![(skill.id.clone(), g.id.clone())]);
        assert_eq!(info.groups[0].member_count, 1);
        let json = serde_json::to_string(&StreamPayload::Library(Box::new(info))).unwrap();
        assert!(json.contains("\"kind\":\"library\""));
        assert!(!json.contains(&dir.to_string_lossy().to_string()), "{json}");

        let (content, source) = item_content(&db, GroupKind::Skill, &skill.id)
            .await
            .unwrap();
        assert_eq!(source, dir.join("git-flow"));
        let json = serde_json::to_string(&StreamPayload::LibraryItem(Box::new(content))).unwrap();
        assert!(!json.contains(&dir.to_string_lossy().to_string()), "{json}");
        assert_eq!(
            item_content(&db, GroupKind::Rule, &skill.id).await.err(),
            Some(NOT_FOUND),
            "kinds don't mix"
        );
        assert!(name_taken(&db, GroupKind::Skill, "git-flow", None)
            .await
            .unwrap());
        assert!(
            !name_taken(&db, GroupKind::Skill, "git-flow", Some(&skill.id))
                .await
                .unwrap()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
