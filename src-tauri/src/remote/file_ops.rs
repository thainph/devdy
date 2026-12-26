//! Remote file-tree mutations: `fs_create_file`, `fs_create_dir`, `fs_rename`,
//! `fs_delete`. Gated on [`crate::remote::protocol::FEATURE_FILE_OPS`].
//!
//! Security invariants (tighter than the desktop file-tree because the caller
//! is not necessarily the owner of the machine):
//!
//! - The project root is canonicalized. A target's PARENT is canonicalized and
//!   must stay inside it (so `..` and symlinked directories cannot escape);
//!   the last component is never followed, so a delete / rename acts on a
//!   symlink itself, not on what it points to.
//! - `.git` is off-limits at any depth: a mutation there could corrupt the
//!   repository. It is checked on the RESOLVED path relative to the root,
//!   case-insensitively (`.GIT/hooks/x` on a case-insensitive volume, or a
//!   `link -> .git` directory symlink, are refused too).
//! - A `client_msg_id`, when the Controller sends one, is honoured for all
//!   four operations ([`handle`]): a re-send of an applied command is acked as
//!   a duplicate without re-applying it; one still running gets `in_flight`.
//! - Every accepted or rejected command writes one audit row.
//! - All four operations are charged to the mutating rate-limit budget.
//!
//! - Besides `.git`, every [`PROTECTED_NAMES`] entry (engine / Devdy config
//!   and state, hook and editor directories) is off-limits the same way.
//!
//! Error codes on the wire: `path_outside_project | protected_path | exists |
//! not_found | io_error`.

use crate::remote::audit;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::handler::{accept, command_ack, message_claim, reject, HandlerCtx};
use crate::remote::protocol::CmdPayload;
use std::path::{Component, Path, PathBuf};

// ── Error codes ──────────────────────────────────────────────────────────────

const ERR_OUTSIDE: &str = "path_outside_project";
const ERR_EXISTS: &str = "exists";
const ERR_NOT_FOUND: &str = "not_found";
const ERR_IO: &str = "io_error";
/// A [`PROTECTED_NAMES`] path (`.git`, `.claude`, `.devdy` …).
const ERR_PROTECTED: &str = "protected_path";

// ── Path confinement helpers ─────────────────────────────────────────────────

/// Canonicalize the project root (must exist).
fn project_root(project_path: &str) -> Result<PathBuf, &'static str> {
    Path::new(project_path)
        .canonicalize()
        .map_err(|_| ERR_NOT_FOUND)
}

/// Names the web may never create, rename (from or to), delete, or reach
/// through, at any depth: the repository and its hook / filter config, the
/// engines' and Devdy's own config and state (MCP servers, skills, run logs,
/// worktrees, uploads — those come in through `run_upload_file`), and the
/// directories editors / direnv / husky execute from. `.gitignore` stays
/// editable. Compared with [`fold_name`].
const PROTECTED_NAMES: [&str; 11] = [
    ".git",
    ".gitmodules",
    ".gitattributes",
    ".claude",
    ".mcp.json",
    ".codex",
    ".devdy",
    ".husky",
    ".vscode",
    ".idea",
    ".envrc",
];

/// One path component as a case-insensitive volume compares it (APFS / HFS+
/// default): ASCII-lowercased, without the zero-width code points HFS+ drops
/// and without trailing dots / spaces (git's `is_hfs_dotgit` /
/// `is_ntfs_dotgit` normalisation).
fn fold_name(name: &std::ffi::OsStr) -> Option<String> {
    let name = name.to_str()?;
    let folded: String = name
        .chars()
        .filter(|c| !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2063}' | '\u{FEFF}'))
        .collect();
    Some(folded.trim_end_matches(['.', ' ']).to_ascii_lowercase())
}

/// Whether one path component is a [`PROTECTED_NAMES`] entry.
fn is_protected_name(name: &std::ffi::OsStr) -> bool {
    fold_name(name).is_some_and(|n| PROTECTED_NAMES.contains(&n.as_str()))
}

/// `path` (inside `root`) has a protected component below `root`.
fn under_protected(root: &Path, path: &Path) -> bool {
    match path.strip_prefix(root) {
        Ok(rel) => rel
            .components()
            .any(|c| matches!(c, Component::Normal(n) if is_protected_name(n))),
        Err(_) => true,
    }
}

/// Resolve the project-relative `rel` WITHOUT following its last component:
/// the parent is canonicalized and must exist inside `root`, the final name is
/// appended as is. Refuses absolute paths and `..` ([`ERR_OUTSIDE`]) and a
/// [`PROTECTED_NAMES`] component anywhere — both as written and after
/// resolution, e.g. a symlinked directory pointing into `.git`
/// ([`ERR_PROTECTED`]). Returns the path the operation must act on.
fn resolve_entry(root: &Path, rel: &str) -> Result<PathBuf, &'static str> {
    if rel.trim().is_empty() {
        return Err(ERR_OUTSIDE);
    }
    let rel_path = Path::new(rel);
    for c in rel_path.components() {
        match c {
            Component::Normal(n) if is_protected_name(n) => return Err(ERR_PROTECTED),
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(ERR_OUTSIDE), // `..`, `/`, a Windows prefix
        }
    }
    let joined = root.join(rel_path);
    let name = joined.file_name().ok_or(ERR_OUTSIDE)?.to_owned();
    let parent = joined.parent().ok_or(ERR_OUTSIDE)?;
    let parent = parent.canonicalize().map_err(|_| ERR_NOT_FOUND)?;
    if !parent.starts_with(root) {
        return Err(ERR_OUTSIDE);
    }
    let target = parent.join(name);
    if target == root {
        return Err(ERR_OUTSIDE);
    }
    if under_protected(root, &target) {
        return Err(ERR_PROTECTED);
    }
    Ok(target)
}

/// [`resolve_entry`] for a path that must already exist (as an entry — a
/// dangling symlink counts).
fn resolve_existing(root: &Path, rel: &str) -> Result<(PathBuf, std::fs::Metadata), &'static str> {
    let target = resolve_entry(root, rel)?;
    let meta = std::fs::symlink_metadata(&target).map_err(|_| ERR_NOT_FOUND)?;
    Ok((target, meta))
}

/// `a` and `b` are the same directory entry spelled differently — a
/// case-only rename on a case-insensitive volume (`readme.md` → `README.md`).
#[cfg(unix)]
fn same_entry_other_case(a: &Path, a_meta: &std::fs::Metadata, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(b_meta) = std::fs::symlink_metadata(b) else {
        return false;
    };
    let same_inode = a_meta.dev() == b_meta.dev() && a_meta.ino() == b_meta.ino();
    let same_name = match (
        a.file_name().and_then(|n| n.to_str()),
        b.file_name().and_then(|n| n.to_str()),
    ) {
        (Some(x), Some(y)) => x.to_lowercase() == y.to_lowercase(),
        _ => false,
    };
    same_inode && same_name && a.parent() == b.parent()
}

#[cfg(not(unix))]
fn same_entry_other_case(_: &Path, _: &std::fs::Metadata, _: &Path) -> bool {
    false
}

/// Rename `src` to `dest`, refusing to replace an existing `dest` atomically
/// where the platform can (macOS `RENAME_EXCL`); elsewhere the caller's
/// existence check just before is the guard.
fn rename_no_replace(src: &Path, dest: &Path, allow_existing: bool) -> Result<(), &'static str> {
    #[cfg(target_os = "macos")]
    if !allow_existing {
        use std::os::unix::ffi::OsStrExt;
        let from = std::ffi::CString::new(src.as_os_str().as_bytes()).map_err(|_| ERR_IO)?;
        let to = std::ffi::CString::new(dest.as_os_str().as_bytes()).map_err(|_| ERR_IO)?;
        // SAFETY: both are valid NUL-terminated paths that outlive the call.
        let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        if rc == 0 {
            return Ok(());
        }
        return Err(match std::io::Error::last_os_error().kind() {
            std::io::ErrorKind::AlreadyExists => ERR_EXISTS,
            std::io::ErrorKind::NotFound => ERR_NOT_FOUND,
            _ => ERR_IO,
        });
    }
    let _ = allow_existing;
    std::fs::rename(src, dest).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ERR_NOT_FOUND,
        _ => ERR_IO,
    })
}

// ── Project path lookup ──────────────────────────────────────────────────────

async fn project_path_for(ctx: &HandlerCtx, project_id: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT path FROM projects WHERE id = ?")
        .bind(project_id)
        .fetch_optional(&ctx.db)
        .await
        .ok()
        .flatten()
        .filter(|p| !p.trim().is_empty())
}

// ── Shared dispatch helpers ──────────────────────────────────────────────────

/// Parse and validate the `project_id` and `path` from a file-ops command.
/// Returns `(project_path, project_id)` on success.
async fn parse_project_id_path<'c>(
    ctx: &HandlerCtx,
    cmd: &'c CmdPayload,
    action: &str,
) -> Result<(String, &'c str), ()> {
    let project_id = match cmd.project_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(id) => id,
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return Err(());
        }
    };
    if !ctx.multi_run || !ctx.data {
        reject(ctx, action, None, RejectReason::NotAllowed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
        return Err(());
    }
    let project_path = match project_path_for(ctx, project_id).await {
        Some(p) => p,
        None => {
            reject(ctx, action, None, RejectReason::NotFound).await;
            command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
            return Err(());
        }
    };
    Ok((project_path, project_id))
}

// ── Dispatch ─────────────────────────────────────────────────────────────────

/// The idempotency key of a file-op command (its own namespace, so it can
/// never collide with a chat message's `client_msg_id`).
fn claim_key(cmd: &CmdPayload) -> Option<String> {
    cmd.client_msg_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| format!("fs:{id}"))
}

/// Run one of the [`crate::remote::command::FILE_OPS_ACTIONS`]. A command
/// carrying a `client_msg_id` is applied once: a re-send after a lost ack is
/// acked again as a duplicate, one still running is answered `in_flight`.
pub async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let key = claim_key(cmd);
    if let Some(key) = &key {
        if message_claim(ctx, cmd, key).await != MessageClaim::Fresh {
            return;
        }
    }
    let applied = match cmd.action.as_str() {
        "fs_create_file" => handle_create_file(ctx, cmd).await,
        "fs_create_dir" => handle_create_dir(ctx, cmd).await,
        "fs_rename" => handle_rename(ctx, cmd).await,
        "fs_delete" => handle_delete(ctx, cmd).await,
        other => {
            reject(ctx, other, None, RejectReason::NotAllowed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::NotAllowed.as_str())).await;
            false
        }
    };
    if let Some(key) = &key {
        ctx.idem.lock().await.finish_message(key, applied);
    }
}

/// Report a file-op result (success or error code) and write the audit row.
async fn finish_file_op(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    action: &str,
    project_id: &str,
    result: Result<(), &'static str>,
) -> bool {
    // The audit row names what was touched (`project_id:path`, a rename as
    // `from→to`); a refusal is prefixed with its code. No controller device
    // id is known at this layer (the room is), as for every remote audit row.
    let target = audit_target(project_id, cmd);
    match result {
        Err(code) => {
            let reason = format!("{code} {target}");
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
            command_ack(ctx, cmd, false, Some(code)).await;
            false
        }
        Ok(()) => {
            accept(ctx, action, None, Some(&target)).await;
            command_ack(ctx, cmd, true, None).await;
            true
        }
    }
}

/// Longest path text an audit row keeps (the rest is cut, marked `…`).
const AUDIT_PATH_MAX: usize = 400;

/// `project_id:rel` for an audit row, `project_id:from→to` for a rename.
fn audit_target(project_id: &str, cmd: &CmdPayload) -> String {
    let path = match (cmd.action.as_str(), cmd.from.as_deref(), cmd.to.as_deref()) {
        ("fs_rename", Some(from), Some(to)) => format!("{from}→{to}"),
        _ => cmd.path.clone().unwrap_or_default(),
    };
    let mut path: String = path.chars().filter(|c| !c.is_control()).collect();
    if path.chars().count() > AUDIT_PATH_MAX {
        path = path.chars().take(AUDIT_PATH_MAX).collect::<String>() + "…";
    }
    format!("{project_id}:{path}")
}

// ── fs_create_file ───────────────────────────────────────────────────────────

async fn handle_create_file(ctx: &HandlerCtx, cmd: &CmdPayload) -> bool {
    let action = "fs_create_file";
    let (project_path, project_id) = match parse_project_id_path(ctx, cmd, action).await {
        Ok(r) => r,
        Err(()) => return false,
    };
    let path = match cmd.path.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(p) => p.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return false;
        }
    };
    let project_id = project_id.to_string();
    let result = tokio::task::spawn_blocking(move || create_file_inner(&project_path, &path))
        .await
        .unwrap_or(Err(ERR_IO));
    finish_file_op(ctx, cmd, action, &project_id, result).await
}

fn create_file_inner(project_path: &str, rel: &str) -> Result<(), &'static str> {
    let root = project_root(project_path)?;
    let target = resolve_entry(&root, rel)?;
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(ERR_EXISTS);
    }
    // `create_new` (O_EXCL) also refuses a symlink planted in between.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map(|_| ())
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                ERR_EXISTS
            } else {
                ERR_IO
            }
        })
}

// ── fs_create_dir ────────────────────────────────────────────────────────────

async fn handle_create_dir(ctx: &HandlerCtx, cmd: &CmdPayload) -> bool {
    let action = "fs_create_dir";
    let (project_path, project_id) = match parse_project_id_path(ctx, cmd, action).await {
        Ok(r) => r,
        Err(()) => return false,
    };
    let path = match cmd.path.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(p) => p.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return false;
        }
    };
    let project_id = project_id.to_string();
    let result = tokio::task::spawn_blocking(move || create_dir_inner(&project_path, &path))
        .await
        .unwrap_or(Err(ERR_IO));
    finish_file_op(ctx, cmd, action, &project_id, result).await
}

fn create_dir_inner(project_path: &str, rel: &str) -> Result<(), &'static str> {
    let root = project_root(project_path)?;
    let target = resolve_entry(&root, rel)?;
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(ERR_EXISTS);
    }
    std::fs::create_dir(&target).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            ERR_EXISTS
        } else {
            ERR_IO
        }
    })
}

// ── fs_rename ────────────────────────────────────────────────────────────────

async fn handle_rename(ctx: &HandlerCtx, cmd: &CmdPayload) -> bool {
    let action = "fs_rename";
    let (project_path, project_id) = match parse_project_id_path(ctx, cmd, action).await {
        Ok(r) => r,
        Err(()) => return false,
    };
    let from = match cmd.from.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(f) => f.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return false;
        }
    };
    let to = match cmd.to.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(t) => t.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return false;
        }
    };
    let project_id = project_id.to_string();
    let result = tokio::task::spawn_blocking(move || rename_inner(&project_path, &from, &to))
        .await
        .unwrap_or(Err(ERR_IO));
    finish_file_op(ctx, cmd, action, &project_id, result).await
}

fn rename_inner(project_path: &str, from: &str, to: &str) -> Result<(), &'static str> {
    let root = project_root(project_path)?;
    // Both ends resolved without following their last component: a symlink
    // is moved itself, and neither end may be (or lead into) `.git`.
    let (src, src_meta) = resolve_existing(&root, from)?;
    let dest = resolve_entry(&root, to)?;
    if dest == src {
        return Ok(()); // already at the target path
    }
    // A directory cannot move into itself.
    if src_meta.is_dir() && dest.starts_with(&src) {
        return Err(ERR_OUTSIDE);
    }
    let case_only = same_entry_other_case(&src, &src_meta, &dest);
    if !case_only && std::fs::symlink_metadata(&dest).is_ok() {
        return Err(ERR_EXISTS);
    }
    rename_no_replace(&src, &dest, case_only)
}

// ── fs_delete ────────────────────────────────────────────────────────────────

async fn handle_delete(ctx: &HandlerCtx, cmd: &CmdPayload) -> bool {
    let action = "fs_delete";
    let (project_path, project_id) = match parse_project_id_path(ctx, cmd, action).await {
        Ok(r) => r,
        Err(()) => return false,
    };
    let path = match cmd.path.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(p) => p.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return false;
        }
    };
    let project_id = project_id.to_string();
    let result = tokio::task::spawn_blocking(move || delete_inner(&project_path, &path))
        .await
        .unwrap_or(Err(ERR_IO));
    finish_file_op(ctx, cmd, action, &project_id, result).await
}

fn delete_inner(project_path: &str, rel: &str) -> Result<(), &'static str> {
    let root = project_root(project_path)?;
    // The entry itself (a symlink is trashed, never its target); `trash`
    // likewise canonicalizes only the parent.
    let (target, _) = resolve_existing(&root, rel)?;
    trash::delete(&target).map_err(|_| ERR_IO)
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Tree {
        base: PathBuf,
    }

    impl Tree {
        fn new(tag: &str) -> Tree {
            let base = std::env::temp_dir().join(format!(
                "devdy-remote-fileops-{tag}-{}",
                uuid::Uuid::new_v4()
            ));
            fs::create_dir_all(base.join("root/src")).unwrap();
            fs::create_dir_all(base.join("outside")).unwrap();
            fs::write(base.join("root/src/main.rs"), "fn main() {}\n").unwrap();
            Tree { base }
        }
        fn root_str(&self) -> String {
            self.base.join("root").to_string_lossy().into_owned()
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    // ── create_file_inner ────────────────────────────────────────────────────

    #[test]
    fn create_file_inside_project() {
        let t = Tree::new("cf-ok");
        create_file_inner(&t.root_str(), "src/new.rs").unwrap();
        assert!(t.base.join("root/src/new.rs").exists());
    }

    #[test]
    fn create_file_at_root() {
        let t = Tree::new("cf-root");
        create_file_inner(&t.root_str(), "top.txt").unwrap();
        assert!(t.base.join("root/top.txt").exists());
    }

    #[test]
    fn create_file_already_exists() {
        let t = Tree::new("cf-exists");
        assert_eq!(
            create_file_inner(&t.root_str(), "src/main.rs"),
            Err(ERR_EXISTS)
        );
    }

    #[test]
    fn create_file_traversal_blocked() {
        let t = Tree::new("cf-traversal");
        for bad in ["../outside/evil.txt", "../../tmp/x", "src/../../outside/x"] {
            assert_eq!(
                create_file_inner(&t.root_str(), bad),
                Err(ERR_OUTSIDE),
                "{bad}"
            );
        }
    }

    #[test]
    fn create_file_git_dir_blocked() {
        let t = Tree::new("cf-git");
        fs::create_dir_all(t.base.join("root/.git")).unwrap();
        assert_eq!(
            create_file_inner(&t.root_str(), ".git/COMMIT_EDITMSG"),
            Err(ERR_PROTECTED)
        );
    }

    #[test]
    fn create_file_absolute_path_blocked() {
        let t = Tree::new("cf-abs");
        // An absolute path is treated as outside (not a relative path).
        let result = create_file_inner(&t.root_str(), "/tmp/evil.txt");
        assert!(result.is_err());
    }

    // ── create_dir_inner ─────────────────────────────────────────────────────

    #[test]
    fn create_dir_inside_project() {
        let t = Tree::new("cd-ok");
        create_dir_inner(&t.root_str(), "src/newpkg").unwrap();
        assert!(t.base.join("root/src/newpkg").is_dir());
    }

    #[test]
    fn create_dir_already_exists() {
        let t = Tree::new("cd-exists");
        assert_eq!(create_dir_inner(&t.root_str(), "src"), Err(ERR_EXISTS));
    }

    #[test]
    fn create_dir_traversal_blocked() {
        let t = Tree::new("cd-traversal");
        assert_eq!(
            create_dir_inner(&t.root_str(), "../outside/evil"),
            Err(ERR_OUTSIDE)
        );
        assert_eq!(
            create_dir_inner(&t.root_str(), "src/../../../tmp/x"),
            Err(ERR_OUTSIDE)
        );
    }

    #[test]
    fn create_dir_git_blocked() {
        let t = Tree::new("cd-git");
        // Even if .git doesn't exist, the path is refused.
        assert_eq!(
            create_dir_inner(&t.root_str(), ".git/refs"),
            Err(ERR_PROTECTED)
        );
    }

    // ── rename_inner ─────────────────────────────────────────────────────────

    #[test]
    fn rename_inside_project() {
        let t = Tree::new("rn-ok");
        rename_inner(&t.root_str(), "src/main.rs", "src/lib.rs").unwrap();
        assert!(!t.base.join("root/src/main.rs").exists());
        assert!(t.base.join("root/src/lib.rs").exists());
    }

    #[test]
    fn rename_to_same_path_is_noop() {
        let t = Tree::new("rn-noop");
        rename_inner(&t.root_str(), "src/main.rs", "src/main.rs").unwrap();
        assert!(t.base.join("root/src/main.rs").exists());
    }

    #[test]
    fn rename_from_nonexistent() {
        let t = Tree::new("rn-nf");
        assert_eq!(
            rename_inner(&t.root_str(), "src/missing.rs", "src/x.rs"),
            Err(ERR_NOT_FOUND)
        );
    }

    #[test]
    fn rename_to_existing_target() {
        let t = Tree::new("rn-exists");
        fs::write(t.base.join("root/src/other.rs"), "x").unwrap();
        assert_eq!(
            rename_inner(&t.root_str(), "src/main.rs", "src/other.rs"),
            Err(ERR_EXISTS)
        );
    }

    #[test]
    fn rename_traversal_blocked() {
        let t = Tree::new("rn-traversal");
        assert_eq!(
            rename_inner(&t.root_str(), "../outside/secret.txt", "src/x.rs"),
            Err(ERR_OUTSIDE),
        );
        assert_eq!(
            rename_inner(&t.root_str(), "src/main.rs", "../outside/x.rs"),
            Err(ERR_OUTSIDE),
        );
    }

    #[test]
    fn rename_to_git_dir_blocked() {
        let t = Tree::new("rn-git");
        fs::create_dir_all(t.base.join("root/.git")).unwrap();
        assert_eq!(
            rename_inner(&t.root_str(), "src/main.rs", ".git/main.rs"),
            Err(ERR_PROTECTED)
        );
    }

    // ── delete_inner ─────────────────────────────────────────────────────────

    #[test]
    fn delete_inside_project() {
        let t = Tree::new("del-ok");
        // trash::delete requires the entry to exist; use a tempfile inside root.
        let f = t.base.join("root/todel.txt");
        fs::write(&f, "x").unwrap();
        // trash may fail in a sandboxed CI (no Finder or no home Trash).
        // We only test the path-confinement logic here.
        let _ = delete_inner(&t.root_str(), "todel.txt");
    }

    #[test]
    fn delete_nonexistent() {
        let t = Tree::new("del-nf");
        assert_eq!(
            delete_inner(&t.root_str(), "src/gone.rs"),
            Err(ERR_NOT_FOUND)
        );
    }

    #[test]
    fn delete_traversal_blocked() {
        let t = Tree::new("del-traversal");
        assert_eq!(delete_inner(&t.root_str(), "../outside"), Err(ERR_OUTSIDE));
        assert_eq!(
            delete_inner(&t.root_str(), "src/../../outside"),
            Err(ERR_OUTSIDE)
        );
    }

    #[test]
    fn delete_git_dir_blocked() {
        let t = Tree::new("del-git");
        fs::create_dir_all(t.base.join("root/.git")).unwrap();
        assert_eq!(delete_inner(&t.root_str(), ".git"), Err(ERR_PROTECTED));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_out_of_project_is_not_followed() {
        use std::os::unix::fs::symlink;
        let t = Tree::new("sym-out");
        symlink(t.base.join("outside"), t.base.join("root/escape")).unwrap();
        // Through the link: the parent resolves outside the project.
        assert_eq!(
            create_file_inner(&t.root_str(), "escape/evil.txt"),
            Err(ERR_OUTSIDE)
        );
        assert_eq!(
            rename_inner(&t.root_str(), "src/main.rs", "escape/main.rs"),
            Err(ERR_OUTSIDE)
        );
        // The link itself is the entry a delete / rename acts on.
        let root = project_root(&t.root_str()).unwrap();
        let (entry, meta) = resolve_existing(&root, "escape").unwrap();
        assert!(meta.file_type().is_symlink());
        assert_eq!(entry, root.join("escape"));
        rename_inner(&t.root_str(), "escape", "moved").unwrap();
        assert!(fs::symlink_metadata(t.base.join("root/moved"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(
            t.base.join("outside").is_dir(),
            "the target directory is untouched"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rename_of_a_file_symlink_moves_the_link() {
        use std::os::unix::fs::symlink;
        let t = Tree::new("sym-file");
        symlink(t.base.join("root/src/main.rs"), t.base.join("root/alias")).unwrap();
        rename_inner(&t.root_str(), "alias", "alias2").unwrap();
        assert!(fs::symlink_metadata(t.base.join("root/alias2"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(t.base.join("root/src/main.rs").is_file());
        // A dangling link is still an entry.
        symlink(t.base.join("root/nowhere"), t.base.join("root/dangling")).unwrap();
        rename_inner(&t.root_str(), "dangling", "dangling2").unwrap();
    }

    #[test]
    fn dot_git_in_any_case_or_disguise_is_blocked() {
        let t = Tree::new("git-case");
        fs::create_dir_all(t.base.join("root/.git/hooks")).unwrap();
        let r = t.root_str();
        for bad in [
            ".GIT/hooks/x",
            ".Git/config",
            "src/.gIt/x",
            ".git./x",
            ".git /x",
            ".g\u{200C}it/x",
        ] {
            assert_eq!(create_file_inner(&r, bad), Err(ERR_PROTECTED), "{bad}");
        }
        assert_eq!(create_dir_inner(&r, ".GIT"), Err(ERR_PROTECTED));
        assert_eq!(delete_inner(&r, ".Git"), Err(ERR_PROTECTED));
        assert_eq!(delete_inner(&r, ".GIT/hooks"), Err(ERR_PROTECTED));
        assert_eq!(
            rename_inner(&r, "src/main.rs", ".GIT/hooks/pre-commit"),
            Err(ERR_PROTECTED)
        );
        assert_eq!(rename_inner(&r, ".GIT", "notgit"), Err(ERR_PROTECTED));
        assert!(t.base.join("root/.git/hooks").is_dir());
        assert!(!t.base.join("root/.git/hooks/pre-commit").exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_into_dot_git_is_blocked() {
        use std::os::unix::fs::symlink;
        let t = Tree::new("git-link");
        fs::create_dir_all(t.base.join("root/.git/hooks")).unwrap();
        symlink(t.base.join("root/.git"), t.base.join("root/link")).unwrap();
        let r = t.root_str();
        assert_eq!(
            create_file_inner(&r, "link/hooks/pre-commit"),
            Err(ERR_PROTECTED)
        );
        assert_eq!(create_dir_inner(&r, "link/x"), Err(ERR_PROTECTED));
        assert_eq!(
            rename_inner(&r, "src/main.rs", "link/hooks/pre-commit"),
            Err(ERR_PROTECTED)
        );
        assert_eq!(rename_inner(&r, "link/hooks", "hooks"), Err(ERR_PROTECTED));
        assert_eq!(delete_inner(&r, "link/hooks"), Err(ERR_PROTECTED));
        assert!(!t.base.join("root/.git/hooks/pre-commit").exists());
        // The link itself is an ordinary entry: moving it leaves `.git` alone.
        rename_inner(&r, "link", "link2").unwrap();
        assert!(t.base.join("root/.git/hooks").is_dir());
    }

    #[test]
    fn engine_and_devdy_config_is_protected_at_any_depth() {
        let t = Tree::new("protected");
        for d in [
            ".claude/skills",
            ".codex",
            ".devdy/uploads",
            ".devdy/worktrees/w1",
            ".husky",
            ".vscode",
            ".idea",
            "pkg/.claude",
        ] {
            fs::create_dir_all(t.base.join("root").join(d)).unwrap();
        }
        for f in [
            ".mcp.json",
            ".envrc",
            ".gitmodules",
            ".gitattributes",
            ".devdy/uploads/shot.png",
            "pkg/.mcp.json",
        ] {
            fs::write(t.base.join("root").join(f), "x").unwrap();
        }
        let r = t.root_str();
        // Create inside / as a protected name, any case, any depth.
        for bad in [
            ".claude/settings.json",
            ".CLAUDE/skills/x/SKILL.md",
            "pkg/.Claude/x",
            ".codex/config.toml",
            ".devdy/runs/x.log",
            ".DEVDY/worktrees/w1/a",
            ".husky/pre-commit",
            ".vscode/tasks.json",
            ".idea/workspace.xml",
            ".mcp.json",
            "pkg/.MCP.json",
            ".envrc",
            ".Envrc ",
            ".gitmodules",
            ".GitAttributes",
            ".mcp.json.",
        ] {
            assert_eq!(
                create_file_inner(&r, bad),
                Err(ERR_PROTECTED),
                "create {bad}"
            );
        }
        assert_eq!(create_dir_inner(&r, "src/.vscode"), Err(ERR_PROTECTED));
        // Rename from and to.
        assert_eq!(
            rename_inner(&r, ".mcp.json", "mcp.json"),
            Err(ERR_PROTECTED)
        );
        assert_eq!(
            rename_inner(&r, "src/main.rs", ".envrc"),
            Err(ERR_PROTECTED)
        );
        assert_eq!(
            rename_inner(&r, "src/main.rs", ".claude/skills/main.rs"),
            Err(ERR_PROTECTED)
        );
        assert_eq!(
            rename_inner(&r, ".devdy/uploads/shot.png", "shot.png"),
            Err(ERR_PROTECTED),
            "no moving uploads out"
        );
        assert_eq!(rename_inner(&r, ".devdy", "devdy"), Err(ERR_PROTECTED));
        // Delete.
        for bad in [
            ".claude",
            ".devdy/worktrees/w1",
            ".gitattributes",
            "pkg/.mcp.json",
            ".Idea",
        ] {
            assert_eq!(delete_inner(&r, bad), Err(ERR_PROTECTED), "delete {bad}");
        }
        assert!(t.base.join("root/.devdy/uploads/shot.png").is_file());
        // Look-alikes stay editable.
        create_file_inner(&r, ".gitignore").unwrap();
        create_file_inner(&r, "claude.md").unwrap();
        create_file_inner(&r, ".mcp.json.example").unwrap();
        create_dir_inner(&r, ".github").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlink_into_protected_dir_is_blocked() {
        use std::os::unix::fs::symlink;
        let t = Tree::new("protected-link");
        fs::create_dir_all(t.base.join("root/.claude/skills")).unwrap();
        symlink(t.base.join("root/.claude"), t.base.join("root/cfg")).unwrap();
        let r = t.root_str();
        assert_eq!(
            create_file_inner(&r, "cfg/skills/evil.md"),
            Err(ERR_PROTECTED)
        );
        assert_eq!(
            rename_inner(&r, "src/main.rs", "cfg/settings.json"),
            Err(ERR_PROTECTED)
        );
        assert_eq!(delete_inner(&r, "cfg/skills"), Err(ERR_PROTECTED));
        assert!(t.base.join("root/.claude/skills").is_dir());
    }

    #[test]
    fn rename_directory_into_itself_blocked() {
        let t = Tree::new("mv-self");
        assert_eq!(
            rename_inner(&t.root_str(), "src", "src/inner"),
            Err(ERR_OUTSIDE)
        );
    }

    #[test]
    fn case_only_rename() {
        let t = Tree::new("mv-case");
        let case_insensitive = t.base.join("root/SRC/MAIN.RS").exists();
        let result = rename_inner(&t.root_str(), "src/main.rs", "src/Main.rs");
        assert_eq!(result, Ok(()));
        let names: Vec<String> = fs::read_dir(t.base.join("root/src"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec!["Main.rs".to_string()],
            "case-insensitive volume: {case_insensitive}"
        );
    }

    /// The command frames the web builds (`fsRenameCmd` etc. in
    /// `src/controller/protocol.ts`) decode into the fields the handlers read.
    #[test]
    fn web_command_frames_decode() {
        let rename: CmdPayload = serde_json::from_value(serde_json::json!({
            "kind": "cmd", "action": "fs_rename", "project_id": "p1", "from": "src/a.ts", "to": "src/b.ts"
        }))
        .unwrap();
        assert_eq!(rename.project_id.as_deref(), Some("p1"));
        assert_eq!(rename.from.as_deref(), Some("src/a.ts"));
        assert_eq!(rename.to.as_deref(), Some("src/b.ts"));
        let create: CmdPayload = serde_json::from_value(serde_json::json!({
            "kind": "cmd", "action": "fs_create_file", "project_id": "p1", "path": "src/new.ts"
        }))
        .unwrap();
        assert_eq!(create.path.as_deref(), Some("src/new.ts"));
    }

    #[test]
    fn audit_names_the_project_and_paths() {
        let cmd = |v: serde_json::Value| -> CmdPayload { serde_json::from_value(v).unwrap() };
        let rename = cmd(
            serde_json::json!({ "kind": "cmd", "action": "fs_rename", "project_id": "p1", "from": "a.ts", "to": "src/b.ts" }),
        );
        assert_eq!(audit_target("p1", &rename), "p1:a.ts→src/b.ts");
        let delete = cmd(
            serde_json::json!({ "kind": "cmd", "action": "fs_delete", "project_id": "p1", "path": "old\nlog.txt" }),
        );
        assert_eq!(
            audit_target("p1", &delete),
            "p1:oldlog.txt",
            "control characters dropped"
        );
        let long = cmd(
            serde_json::json!({ "kind": "cmd", "action": "fs_create_file", "project_id": "p1", "path": "x".repeat(1000) }),
        );
        let t = audit_target("p1", &long);
        assert!(t.ends_with('…') && t.chars().count() == "p1:".len() + AUDIT_PATH_MAX + 1);
    }

    /// A re-sent `fs_*` (lost ack) with the same `client_msg_id` is not applied
    /// twice; a failed one may be retried.
    #[test]
    fn client_msg_id_claims_once() {
        use crate::remote::command::IdempotencyGuard;
        let cmd = |id: &str| -> CmdPayload {
            serde_json::from_value(serde_json::json!({
                "kind": "cmd", "action": "fs_delete", "project_id": "p1", "path": "a", "client_msg_id": id
            }))
            .unwrap()
        };
        assert_eq!(claim_key(&cmd("m1")).as_deref(), Some("fs:m1"));
        assert_eq!(claim_key(&cmd("")), None);

        let mut idem = IdempotencyGuard::new();
        let key = claim_key(&cmd("m1")).unwrap();
        assert_eq!(idem.begin_message(&key), MessageClaim::Fresh);
        assert_eq!(
            idem.begin_message(&key),
            MessageClaim::InFlight,
            "a re-send while running"
        );
        idem.finish_message(&key, true);
        assert_eq!(
            idem.begin_message(&key),
            MessageClaim::Delivered,
            "applied once, acked as duplicate"
        );

        let failed = claim_key(&cmd("m2")).unwrap();
        assert_eq!(idem.begin_message(&failed), MessageClaim::Fresh);
        idem.finish_message(&failed, false);
        assert_eq!(
            idem.begin_message(&failed),
            MessageClaim::Fresh,
            "a refused op can be retried"
        );
    }
}
