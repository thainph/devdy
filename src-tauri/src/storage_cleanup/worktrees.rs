//! Abandoned worktrees: folders in `<project>/.devdy/worktrees/` that neither the database
//! (an active `worktrees` row, a project, a running session) nor `git worktree list` knows.
//! They are only detected and reported here; deleting one is always the user's call, and
//! "delete entirely" is offered only when git proves nothing would be lost.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;

use crate::worktrees::{BRANCH_PREFIX, WORKTREES_DIR};

/// Folder names removed by "delete build artifacts" (at any depth, not inside one another).
pub const ARTIFACT_DIRS: &[&str] = &["target", "node_modules", "dist"];

const GIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Paths of `git worktree list --porcelain` (lines `worktree <path>`).
pub fn parse_worktree_list(porcelain: &str) -> Vec<PathBuf> {
    porcelain
        .lines()
        .filter_map(|l| l.strip_prefix("worktree "))
        .map(PathBuf::from)
        .collect()
}

/// Canonical form when it exists, the path as given otherwise (a row for a deleted folder).
pub fn canon_or_self(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Which of `dirs` (the real directories directly in a project's worktrees folder, canonical)
/// are abandoned: not `known` to the database and not `registered` with git (both canonical).
/// Pure.
pub fn abandoned<'a>(
    dirs: &'a [PathBuf],
    known: &HashSet<PathBuf>,
    registered: &HashSet<PathBuf>,
) -> Vec<&'a PathBuf> {
    dirs.iter()
        .filter(|d| {
            // A known path inside it (a project opened at a sub-folder) keeps it too.
            !known.iter().any(|k| k.starts_with(d)) && !registered.iter().any(|r| r.starts_with(d))
        })
        .collect()
}

/// Real directories (never symlinks) directly in `<project>/.devdy/worktrees`, canonical.
pub fn list_dirs(project: &Path) -> Vec<PathBuf> {
    let root = project.join(WORKTREES_DIR);
    let Ok(rd) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| {
            std::fs::symlink_metadata(e.path())
                .map(|m| m.is_dir())
                .unwrap_or(false)
        })
        .filter_map(|e| std::fs::canonicalize(e.path()).ok())
        .collect()
}

/// What git says about an abandoned worktree's files and commits. `None`: could not tell.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitState {
    /// Changes not committed (modified, staged or untracked, ignored files excluded).
    pub dirty: Option<bool>,
    /// Commits of its HEAD / branch on no other branch, remote branch or tag.
    pub unique_commits: Option<u32>,
    /// The branch it was checked out on, when known.
    pub branch: Option<String>,
    /// Its own `.git` still works (otherwise the state comes from the project's repository).
    pub git_readable: bool,
}

/// Why "delete entirely" is not offered (short code for the UI).
pub fn delete_blocker(state: &GitState) -> Option<&'static str> {
    match (state.dirty, state.unique_commits) {
        (Some(true), _) => Some("uncommitted_changes"),
        (_, Some(n)) if n > 0 => Some("unique_commits"),
        (None, _) | (_, None) => Some("cannot_verify"),
        _ => None,
    }
}

fn local_git() -> Command {
    let mut cmd = Command::new("git");
    crate::runs::sidecar::augment_command_path(&mut cmd);
    // No credential helper, no prompts, no optional index locks (read-only inspection).
    cmd.env("GIT_CONFIG_COUNT", "1");
    cmd.env("GIT_CONFIG_KEY_0", "credential.helper");
    cmd.env("GIT_CONFIG_VALUE_0", "");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    cmd.stdin(std::process::Stdio::null());
    cmd.kill_on_drop(true);
    cmd
}

/// Run git; trimmed stdout on success, `None` on any failure.
async fn git_out(mut cmd: Command, args: &[&str]) -> Option<String> {
    cmd.args(args);
    let out = tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn git_in(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = local_git();
    cmd.current_dir(cwd);
    git_out(cmd, args).await
}

/// Worktree paths git has registered for `project` (canonical when they exist).
pub async fn registered(project: &Path) -> Option<HashSet<PathBuf>> {
    let out = git_in(project, &["worktree", "list", "--porcelain"]).await?;
    Some(
        parse_worktree_list(&out)
            .iter()
            .map(|p| canon_or_self(p))
            .collect(),
    )
}

fn count(s: Option<String>) -> Option<u32> {
    s?.trim().parse().ok()
}

/// Inspect an abandoned worktree. When its own `.git` still resolves to it, git is asked
/// there; otherwise (the usual case: its admin folder was pruned) the files are compared
/// with branch `devdy/<folder name>` of the project through a throwaway index.
pub async fn inspect(project: &Path, dir: &Path) -> GitState {
    let top = git_in(dir, &["rev-parse", "--show-toplevel"]).await;
    if top.is_some_and(|t| canon_or_self(Path::new(&t)) == canon_or_self(dir)) {
        let dirty = git_in(dir, &["status", "--porcelain", "--untracked-files=normal"])
            .await
            .map(|s| !s.is_empty());
        let branch_ref = git_in(dir, &["symbolic-ref", "-q", "HEAD"]).await;
        let mut args = vec!["rev-list", "--count", "HEAD", "--not"];
        // `--exclude` before `--branches` matches names relative to `refs/heads/`.
        let exclude;
        if let Some(r) = &branch_ref {
            exclude = format!("--exclude={}", r.trim_start_matches("refs/heads/"));
            args.push(&exclude);
        }
        args.extend(["--branches", "--remotes", "--tags"]);
        let unique_commits = count(git_in(dir, &args).await);
        return GitState {
            dirty,
            unique_commits,
            branch: branch_ref.map(|r| r.trim_start_matches("refs/heads/").to_string()),
            git_readable: true,
        };
    }
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return GitState::default();
    };
    let branch = format!("{BRANCH_PREFIX}{name}");
    let full_ref = format!("refs/heads/{branch}");
    let Some(git_dir) = git_in(
        project,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await
    else {
        return GitState::default();
    };
    if git_in(project, &["rev-parse", "--verify", "-q", &full_ref])
        .await
        .is_none()
    {
        return GitState::default();
    }
    let exclude = format!("--exclude={branch}");
    let unique_commits = count(
        git_in(
            project,
            &[
                "rev-list",
                "--count",
                &full_ref,
                "--not",
                &exclude,
                "--branches",
                "--remotes",
                "--tags",
            ],
        )
        .await,
    );
    // Throwaway index outside the repository: the project's own index is never written.
    let index = std::env::temp_dir().join(format!(
        "devdy-wt-index-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let with_index = |args: &[&str]| {
        let mut cmd = local_git();
        cmd.current_dir(dir)
            .env("GIT_INDEX_FILE", &index)
            .arg(format!("--git-dir={git_dir}"))
            .arg(format!("--work-tree={}", dir.display()));
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        async move {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            git_out(cmd, &refs).await
        }
    };
    let dirty = match with_index(&["read-tree", &full_ref]).await {
        Some(_) => with_index(&["status", "--porcelain", "--untracked-files=normal"])
            .await
            .map(|s| !s.is_empty()),
        None => None,
    };
    let _ = std::fs::remove_file(&index);
    GitState {
        dirty,
        unique_commits,
        branch: Some(branch),
        git_readable: false,
    }
}

/// `git worktree prune` in the project (after a folder was deleted).
pub async fn prune(project: &Path) {
    let _ = git_in(project, &["worktree", "prune"]).await;
}

/// Build-artifact folders inside `dir` (not following symlinks, not descending into `.git`
/// or into an artifact folder already found).
pub fn artifact_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut walk = walkdir::WalkDir::new(dir).follow_links(false).into_iter();
    while let Some(Ok(e)) = walk.next() {
        if !e.file_type().is_dir() || e.depth() == 0 {
            continue;
        }
        let name = e.file_name().to_str().unwrap_or("");
        if name == ".git" {
            walk.skip_current_dir();
        } else if ARTIFACT_DIRS.contains(&name) {
            out.push(e.path().to_path_buf());
            walk.skip_current_dir();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage_cleanup::test_dir;

    #[test]
    fn porcelain_list_paths() {
        let out = "worktree /p/shop\nHEAD abc\nbranch refs/heads/main\n\nworktree /p/shop/.devdy/worktrees/a\nHEAD def\nprunable gitdir file points to non-existent location\n";
        assert_eq!(
            parse_worktree_list(out),
            vec![
                PathBuf::from("/p/shop"),
                PathBuf::from("/p/shop/.devdy/worktrees/a")
            ]
        );
    }

    #[test]
    fn only_unknown_unregistered_folders_are_abandoned() {
        let w = |n: &str| PathBuf::from(format!("/p/.devdy/worktrees/{n}"));
        let dirs = vec![w("in-db"), w("in-git"), w("project-inside"), w("lost")];
        let known = HashSet::from([w("in-db"), w("project-inside").join("app")]);
        let registered = HashSet::from([PathBuf::from("/p"), w("in-git")]);
        let got = abandoned(&dirs, &known, &registered);
        assert_eq!(got, vec![&w("lost")]);
    }

    #[test]
    fn delete_entirely_needs_a_clean_verified_state() {
        let s = |dirty, unique| GitState {
            dirty,
            unique_commits: unique,
            ..Default::default()
        };
        assert_eq!(delete_blocker(&s(Some(false), Some(0))), None);
        assert_eq!(
            delete_blocker(&s(Some(true), Some(0))),
            Some("uncommitted_changes")
        );
        assert_eq!(
            delete_blocker(&s(Some(false), Some(2))),
            Some("unique_commits")
        );
        assert_eq!(delete_blocker(&s(None, Some(0))), Some("cannot_verify"));
        assert_eq!(delete_blocker(&s(Some(false), None)), Some("cannot_verify"));
    }

    #[test]
    fn artifact_dirs_are_found_without_descending() {
        let base = test_dir("artifacts");
        for d in [
            "src-tauri/target/debug",
            "node_modules/pkg/dist",
            "web/dist",
            ".git/target",
            "src/lib",
        ] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        let mut got: Vec<String> = artifact_dirs(&base)
            .iter()
            .map(|p| p.strip_prefix(&base).unwrap().display().to_string())
            .collect();
        got.sort();
        assert_eq!(got, vec!["node_modules", "src-tauri/target", "web/dist"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn sh(cwd: &Path, args: &[&str]) {
        let st = std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            st.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&st.stderr)
        );
    }

    /// A real repository with two worktrees whose admin folders were pruned away: one clean
    /// and merged, one with a local edit and a commit only on its branch.
    #[tokio::test]
    async fn detects_abandoned_worktrees_in_a_real_repo() {
        let base = test_dir("wt-real");
        let project = base.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        sh(&project, &["init", "-q", "-b", "main"]);
        std::fs::write(project.join(".gitignore"), ".devdy/\n").unwrap();
        std::fs::write(project.join("a.txt"), "a").unwrap();
        sh(&project, &["add", "."]);
        sh(&project, &["commit", "-qm", "init"]);
        for name in ["clean", "busy", "kept"] {
            let path = project.join(WORKTREES_DIR).join(name);
            sh(
                &project,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    &format!("devdy/{name}"),
                    path.to_str().unwrap(),
                ],
            );
        }
        let busy = project.join(WORKTREES_DIR).join("busy");
        std::fs::write(busy.join("b.txt"), "b").unwrap();
        sh(&busy, &["add", "."]);
        sh(&busy, &["commit", "-qm", "work"]);
        std::fs::write(busy.join("a.txt"), "edited").unwrap();
        // Build output in an ignored folder does not count as a change.
        let clean = project.join(WORKTREES_DIR).join("clean");
        std::fs::write(clean.join(".gitignore"), ".devdy/\ntarget/\n").unwrap();
        std::fs::create_dir_all(clean.join("target")).unwrap();
        std::fs::write(clean.join("target/out.bin"), "bin").unwrap();
        // Forget "clean" and "busy" in git (as if their admin folders were removed).
        for name in ["clean", "busy"] {
            std::fs::remove_dir_all(project.join(".git/worktrees").join(name)).unwrap();
        }
        sh(&project, &["worktree", "prune"]);

        let dirs = list_dirs(&project);
        assert_eq!(dirs.len(), 3);
        let reg = registered(&project).await.unwrap();
        let mut lost: Vec<String> = abandoned(&dirs, &HashSet::new(), &reg)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        lost.sort();
        assert_eq!(lost, vec!["busy", "clean"]);

        let clean_state = inspect(&project, &canon_or_self(&clean)).await;
        assert!(!clean_state.git_readable);
        // The .gitignore was edited in "clean": it is a change against its branch.
        assert_eq!(clean_state.dirty, Some(true));
        assert_eq!(clean_state.unique_commits, Some(0));
        std::fs::write(clean.join(".gitignore"), ".devdy/\n").unwrap();
        std::fs::remove_dir_all(clean.join("target")).unwrap();
        let clean_state = inspect(&project, &canon_or_self(&clean)).await;
        assert_eq!(clean_state.dirty, Some(false));
        assert_eq!(delete_blocker(&clean_state), None);

        let busy_state = inspect(&project, &canon_or_self(&busy)).await;
        assert_eq!(busy_state.dirty, Some(true));
        assert_eq!(busy_state.unique_commits, Some(1));
        assert_eq!(busy_state.branch.as_deref(), Some("devdy/busy"));

        // A still-registered worktree inspected directly reads its own .git.
        let kept = canon_or_self(&project.join(WORKTREES_DIR).join("kept"));
        let kept_state = inspect(&project, &kept).await;
        assert!(kept_state.git_readable);
        assert_eq!(kept_state.dirty, Some(false));
        assert_eq!(kept_state.unique_commits, Some(0));

        // The project's own index was never touched.
        sh(&project, &["diff", "--quiet"]);
        let _ = std::fs::remove_dir_all(&base);
    }
}
