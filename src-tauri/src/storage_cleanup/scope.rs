//! Where storage cleanup may delete: inside a DB-known project's `.devdy/` folder or inside
//! Devdy's app data dir, never in the CLI account homes, the engines store or `~/.claude` /
//! `~/.codex`. Every target is checked here right before it is sized for deletion or deleted.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeError {
    /// The path (or its last component) does not exist.
    Missing,
    /// The path itself is a symlink: never followed, never deleted through.
    Symlink,
    /// Resolves outside every allowed root (or to a root itself).
    OutOfScope,
    /// Inside an allowed root but in a folder cleanup never touches.
    Denied,
}

impl ScopeError {
    /// Short code for the UI / logs (never a path).
    pub fn code(&self) -> &'static str {
        match self {
            ScopeError::Missing => "missing",
            ScopeError::Symlink => "symlink",
            ScopeError::OutOfScope => "out_of_scope",
            ScopeError::Denied => "denied",
        }
    }
}

/// Canonical allowed roots and denied subtrees.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    allowed: Vec<PathBuf>,
    denied: Vec<PathBuf>,
}

/// Canonical form of a root that must be a real directory (not a symlink itself).
fn canonical_dir(p: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(p).ok()?;
    if !meta.is_dir() {
        return None;
    }
    std::fs::canonicalize(p).ok()
}

impl Scope {
    /// `project_paths`: every project the DB knows; `app_data`: Devdy's app data dir;
    /// `home`: the user's home (for the CLI stores and the engines store, always denied).
    pub fn new(project_paths: &[PathBuf], app_data: Option<&Path>, home: Option<&Path>) -> Self {
        let mut allowed: Vec<PathBuf> = project_paths
            .iter()
            .filter_map(|p| canonical_dir(&p.join(".devdy")))
            .collect();
        let mut denied_raw: Vec<PathBuf> = Vec::new();
        if let Some(app) = app_data.and_then(canonical_dir) {
            for sub in ["claude-accounts", "codex-accounts", "tools"] {
                denied_raw.push(app.join(sub));
            }
            // The live database files themselves.
            for f in ["data.db", "data.db-wal", "data.db-shm"] {
                denied_raw.push(app.join(f));
            }
            allowed.push(app);
        }
        if let Some(h) = home {
            denied_raw.push(h.join(".claude"));
            denied_raw.push(h.join(".codex"));
            // A project at `~` has `~/.devdy` as its `.devdy`: the engines live there.
            denied_raw.push(h.join(".devdy").join("engines"));
        }
        // Denied entries are compared canonically when they exist (macOS `/var` → `/private/var`).
        let denied = denied_raw
            .into_iter()
            .map(|d| std::fs::canonicalize(&d).unwrap_or(d))
            .collect();
        allowed.sort();
        allowed.dedup();
        Scope { allowed, denied }
    }

    /// Check `path` before sizing it for deletion or deleting it: it must exist, not be a
    /// symlink, and resolve strictly inside an allowed root and outside every denied subtree.
    /// Returns the canonical path to act on.
    pub fn check(&self, path: &Path) -> Result<PathBuf, ScopeError> {
        let meta = std::fs::symlink_metadata(path).map_err(|_| ScopeError::Missing)?;
        if meta.file_type().is_symlink() {
            return Err(ScopeError::Symlink);
        }
        // Resolves every symlinked ancestor: one pointing out of the root lands outside it.
        let canon = std::fs::canonicalize(path).map_err(|_| ScopeError::Missing)?;
        if !self
            .allowed
            .iter()
            .any(|root| canon.starts_with(root) && canon != *root)
        {
            return Err(ScopeError::OutOfScope);
        }
        if self.denied.iter().any(|d| canon.starts_with(d)) {
            return Err(ScopeError::Denied);
        }
        Ok(canon)
    }

    /// The canonical allowed roots (tests).
    #[cfg(test)]
    pub fn allowed_roots(&self) -> &[PathBuf] {
        &self.allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_cleanup::test_dir;

    #[test]
    fn inside_a_project_devdy_is_allowed_outside_is_not() {
        let base = test_dir("scope-basic");
        let project = base.join("proj");
        std::fs::create_dir_all(project.join(".devdy/sync-backup")).unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();
        let scope = Scope::new(std::slice::from_ref(&project), None, None);
        assert!(scope.check(&project.join(".devdy/sync-backup")).is_ok());
        assert_eq!(
            scope.check(&project.join("src")),
            Err(ScopeError::OutOfScope)
        );
        // The root itself is never a target.
        assert_eq!(
            scope.check(&project.join(".devdy")),
            Err(ScopeError::OutOfScope)
        );
        // `..` that climbs out resolves outside.
        assert_eq!(
            scope.check(&project.join(".devdy/sync-backup/../../src")),
            Err(ScopeError::OutOfScope)
        );
        assert_eq!(
            scope.check(&project.join(".devdy/nope")),
            Err(ScopeError::Missing)
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn symlinks_are_rejected_and_never_widen_the_scope() {
        let base = test_dir("scope-symlink");
        let project = base.join("proj");
        let outside = base.join("outside");
        std::fs::create_dir_all(project.join(".devdy/worktrees")).unwrap();
        std::fs::create_dir_all(outside.join("victim")).unwrap();
        std::fs::write(outside.join("victim/keep.txt"), b"x").unwrap();
        // A symlink inside .devdy pointing out: the link itself is rejected…
        std::os::unix::fs::symlink(&outside, project.join(".devdy/worktrees/evil")).unwrap();
        let scope = Scope::new(std::slice::from_ref(&project), None, None);
        assert_eq!(
            scope.check(&project.join(".devdy/worktrees/evil")),
            Err(ScopeError::Symlink)
        );
        // …and so is anything reached through it.
        assert_eq!(
            scope.check(&project.join(".devdy/worktrees/evil/victim")),
            Err(ScopeError::OutOfScope)
        );
        // A `.devdy` that is itself a symlink is not an allowed root.
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&outside, other.join(".devdy")).unwrap();
        let scope = Scope::new(std::slice::from_ref(&other), None, None);
        assert!(scope.allowed_roots().is_empty());
        assert_eq!(
            scope.check(&other.join(".devdy/victim")),
            Err(ScopeError::OutOfScope)
        );
        assert!(outside.join("victim/keep.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn account_homes_engines_and_cli_stores_are_denied() {
        let base = test_dir("scope-denied");
        let app = base.join("app");
        let home = base.join("home");
        for d in [
            "app/claude-accounts/a/projects",
            "app/codex-accounts/b",
            "app/tools/x",
            "app/legacy-backups/p",
            "home/.devdy/engines/claude",
            "home/.devdy/runs",
            "home/.claude/projects",
        ] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::fs::write(app.join("data.db"), b"db").unwrap();
        let scope = Scope::new(std::slice::from_ref(&home), Some(&app), Some(&home));
        assert!(scope.check(&app.join("legacy-backups/p")).is_ok());
        assert!(scope.check(&home.join(".devdy/runs")).is_ok());
        for denied in [
            app.join("claude-accounts/a/projects"),
            app.join("codex-accounts/b"),
            app.join("tools/x"),
            app.join("data.db"),
            home.join(".devdy/engines/claude"),
        ] {
            assert_eq!(scope.check(&denied), Err(ScopeError::Denied), "{denied:?}");
        }
        // `~/.claude` is not under any allowed root to begin with.
        assert_eq!(
            scope.check(&home.join(".claude/projects")),
            Err(ScopeError::OutOfScope)
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
