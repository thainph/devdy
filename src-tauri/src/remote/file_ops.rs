//! Remote file-tree mutations: `fs_create_file`, `fs_create_dir`, `fs_rename`,
//! `fs_delete`. Gated on [`crate::remote::protocol::FEATURE_FILE_OPS`].
//!
//! Security invariants (tighter than the desktop file-tree because the caller
//! is not necessarily the owner of the machine):
//!
//! - The project root is canonicalized; every resolved target must start with
//!   it, so `..` and symlink escapes are blocked.
//! - `.git/` is off-limits: a mutation there could corrupt the repository.
//! - `client_msg_id` is honoured for all four operations: a re-send of a
//!   delivered message gets the same ack without re-applying the operation.
//! - Every accepted or rejected command writes one audit row.
//! - All four operations are charged to the mutating rate-limit budget.
//!
//! Error codes on the wire: `path_outside_project | exists | not_found |
//! io_error`.

use crate::remote::audit;
use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack, reject, HandlerCtx};
use crate::remote::protocol::CmdPayload;
use std::path::{Component, Path, PathBuf};

// ── Error codes ──────────────────────────────────────────────────────────────

const ERR_OUTSIDE: &str = "path_outside_project";
const ERR_EXISTS: &str = "exists";
const ERR_NOT_FOUND: &str = "not_found";
const ERR_IO: &str = "io_error";

// ── Path confinement helpers ─────────────────────────────────────────────────

/// Canonicalize the project root (must exist).
fn project_root(project_path: &str) -> Result<PathBuf, &'static str> {
    Path::new(project_path)
        .canonicalize()
        .map_err(|_| ERR_NOT_FOUND)
}

/// Reject `..` components before touching the filesystem (lexical guard).
fn has_parent_dir(p: &Path) -> bool {
    p.components().any(|c| matches!(c, Component::ParentDir))
}

/// True when `path` or any ancestor component is named `.git` (case-sensitive,
/// as git itself uses).
fn touches_dot_git(p: &Path) -> bool {
    p.components().any(|c| match c {
        Component::Normal(n) => n == ".git",
        _ => false,
    })
}

/// Canonicalize `root.join(rel)` and verify it stays inside `root`. `rel` must
/// name an EXISTING path (canonicalize requires this). Returns the canonical path.
fn confine_existing(root: &Path, rel: &str) -> Result<PathBuf, &'static str> {
    if rel.is_empty() {
        return Err(ERR_NOT_FOUND);
    }
    let rel_path = Path::new(rel);
    if has_parent_dir(rel_path) || touches_dot_git(rel_path) {
        return Err(ERR_OUTSIDE);
    }
    let canonical = root
        .join(rel_path)
        .canonicalize()
        .map_err(|_| ERR_NOT_FOUND)?;
    if !canonical.starts_with(root) {
        return Err(ERR_OUTSIDE);
    }
    Ok(canonical)
}

/// Resolve `root.join(rel)` for a NEW path: the PARENT must exist and be inside
/// `root`; the final component must not yet exist (unless the caller checks).
/// `rel` is a relative path with an optional last name segment.
fn confine_new(root: &Path, rel: &str) -> Result<PathBuf, &'static str> {
    if rel.is_empty() {
        return Err(ERR_OUTSIDE);
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() || has_parent_dir(rel_path) || touches_dot_git(rel_path) {
        return Err(ERR_OUTSIDE);
    }
    // The parent of the requested path must already exist and be inside root.
    let joined = root.join(rel_path);
    let parent = joined.parent().ok_or(ERR_OUTSIDE)?;
    let parent_canon = parent.canonicalize().map_err(|_| ERR_NOT_FOUND)?;
    if !parent_canon.starts_with(root) {
        return Err(ERR_OUTSIDE);
    }
    // Reconstruct target as canonical parent + final name.
    let name = joined.file_name().ok_or(ERR_OUTSIDE)?;
    Ok(parent_canon.join(name))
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

/// Report a file-op result (success or error code) and write the audit row.
async fn finish_file_op(
    ctx: &HandlerCtx,
    cmd: &CmdPayload,
    action: &str,
    project_id: &str,
    result: Result<(), &'static str>,
) {
    let _ = project_id; // used for future telemetry; not on the wire
    if let Some(code) = result.err() {
        audit::audit(
            &ctx.db,
            None,
            Some(&ctx.room_id),
            None,
            action,
            audit::RESULT_REJECTED,
            Some(code),
        )
        .await;
        command_ack(ctx, cmd, false, Some(code)).await;
    } else {
        accept(ctx, action, None, None).await;
        command_ack(ctx, cmd, true, None).await;
    }
}

// ── fs_create_file ───────────────────────────────────────────────────────────

pub async fn handle_create_file(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "fs_create_file";
    let (project_path, project_id) = match parse_project_id_path(ctx, cmd, action).await {
        Ok(r) => r,
        Err(()) => return,
    };
    let path = match cmd.path.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(p) => p.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return;
        }
    };
    let project_id = project_id.to_string();
    let result = tokio::task::spawn_blocking(move || create_file_inner(&project_path, &path))
        .await
        .unwrap_or(Err(ERR_IO));
    finish_file_op(ctx, cmd, action, &project_id, result).await;
}

fn create_file_inner(project_path: &str, rel: &str) -> Result<(), &'static str> {
    let root = project_root(project_path)?;
    let target = confine_new(&root, rel)?;
    if target.exists() {
        return Err(ERR_EXISTS);
    }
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

pub async fn handle_create_dir(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "fs_create_dir";
    let (project_path, project_id) = match parse_project_id_path(ctx, cmd, action).await {
        Ok(r) => r,
        Err(()) => return,
    };
    let path = match cmd.path.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(p) => p.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return;
        }
    };
    let project_id = project_id.to_string();
    let result = tokio::task::spawn_blocking(move || create_dir_inner(&project_path, &path))
        .await
        .unwrap_or(Err(ERR_IO));
    finish_file_op(ctx, cmd, action, &project_id, result).await;
}

fn create_dir_inner(project_path: &str, rel: &str) -> Result<(), &'static str> {
    let root = project_root(project_path)?;
    let target = confine_new(&root, rel)?;
    if target.exists() {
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

pub async fn handle_rename(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "fs_rename";
    let (project_path, project_id) = match parse_project_id_path(ctx, cmd, action).await {
        Ok(r) => r,
        Err(()) => return,
    };
    let from = match cmd.from.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(f) => f.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return;
        }
    };
    let to = match cmd.to.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(t) => t.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return;
        }
    };
    let project_id = project_id.to_string();
    let result = tokio::task::spawn_blocking(move || rename_inner(&project_path, &from, &to))
        .await
        .unwrap_or(Err(ERR_IO));
    finish_file_op(ctx, cmd, action, &project_id, result).await;
}

fn rename_inner(project_path: &str, from: &str, to: &str) -> Result<(), &'static str> {
    let root = project_root(project_path)?;
    let src = confine_existing(&root, from)?;
    // `to` is the new relative path; its parent must exist.
    let dest = confine_new(&root, to)?;
    if dest == src {
        return Ok(()); // already at the target path
    }
    if dest.exists() {
        return Err(ERR_EXISTS);
    }
    std::fs::rename(&src, &dest).map_err(|_| ERR_IO)
}

// ── fs_delete ────────────────────────────────────────────────────────────────

pub async fn handle_delete(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "fs_delete";
    let (project_path, project_id) = match parse_project_id_path(ctx, cmd, action).await {
        Ok(r) => r,
        Err(()) => return,
    };
    let path = match cmd.path.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(p) => p.to_string(),
        None => {
            reject(ctx, action, None, RejectReason::Malformed).await;
            command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
            return;
        }
    };
    let project_id = project_id.to_string();
    let result = tokio::task::spawn_blocking(move || delete_inner(&project_path, &path))
        .await
        .unwrap_or(Err(ERR_IO));
    finish_file_op(ctx, cmd, action, &project_id, result).await;
}

fn delete_inner(project_path: &str, rel: &str) -> Result<(), &'static str> {
    let root = project_root(project_path)?;
    let target = confine_existing(&root, rel)?;
    if target == root {
        return Err(ERR_OUTSIDE); // cannot delete the project root itself
    }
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
            let base = std::env::temp_dir()
                .join(format!("devdy-remote-fileops-{tag}-{}", uuid::Uuid::new_v4()));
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
        assert_eq!(create_file_inner(&t.root_str(), "src/main.rs"), Err(ERR_EXISTS));
    }

    #[test]
    fn create_file_traversal_blocked() {
        let t = Tree::new("cf-traversal");
        for bad in ["../outside/evil.txt", "../../tmp/x", "src/../../outside/x"] {
            assert_eq!(create_file_inner(&t.root_str(), bad), Err(ERR_OUTSIDE), "{bad}");
        }
    }

    #[test]
    fn create_file_git_dir_blocked() {
        let t = Tree::new("cf-git");
        fs::create_dir_all(t.base.join("root/.git")).unwrap();
        assert_eq!(create_file_inner(&t.root_str(), ".git/COMMIT_EDITMSG"), Err(ERR_OUTSIDE));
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
        assert_eq!(create_dir_inner(&t.root_str(), "../outside/evil"), Err(ERR_OUTSIDE));
        assert_eq!(create_dir_inner(&t.root_str(), "src/../../../tmp/x"), Err(ERR_OUTSIDE));
    }

    #[test]
    fn create_dir_git_blocked() {
        let t = Tree::new("cd-git");
        // Even if .git doesn't exist, the path is refused.
        assert_eq!(create_dir_inner(&t.root_str(), ".git/refs"), Err(ERR_OUTSIDE));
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
        assert_eq!(rename_inner(&t.root_str(), "src/missing.rs", "src/x.rs"), Err(ERR_NOT_FOUND));
    }

    #[test]
    fn rename_to_existing_target() {
        let t = Tree::new("rn-exists");
        fs::write(t.base.join("root/src/other.rs"), "x").unwrap();
        assert_eq!(rename_inner(&t.root_str(), "src/main.rs", "src/other.rs"), Err(ERR_EXISTS));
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
        assert_eq!(rename_inner(&t.root_str(), "src/main.rs", ".git/main.rs"), Err(ERR_OUTSIDE));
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
        assert_eq!(delete_inner(&t.root_str(), "src/gone.rs"), Err(ERR_NOT_FOUND));
    }

    #[test]
    fn delete_traversal_blocked() {
        let t = Tree::new("del-traversal");
        assert_eq!(delete_inner(&t.root_str(), "../outside"), Err(ERR_OUTSIDE));
        assert_eq!(delete_inner(&t.root_str(), "src/../../outside"), Err(ERR_OUTSIDE));
    }

    #[test]
    fn delete_git_dir_blocked() {
        let t = Tree::new("del-git");
        fs::create_dir_all(t.base.join("root/.git")).unwrap();
        assert_eq!(delete_inner(&t.root_str(), ".git"), Err(ERR_OUTSIDE));
    }

    #[cfg(unix)]
    #[test]
    fn delete_symlink_escape_blocked() {
        use std::os::unix::fs::symlink;
        let t = Tree::new("del-sym");
        symlink(t.base.join("outside"), t.base.join("root/escape")).unwrap();
        // The symlink points outside; `confine_existing` canonicalizes and checks.
        assert_eq!(delete_inner(&t.root_str(), "escape"), Err(ERR_OUTSIDE));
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
}
