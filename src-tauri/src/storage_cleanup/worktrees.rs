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

/// Comparison key for paths: Unicode NFC and case-folded, so a folder git registered under
/// another normalization or case (APFS is case-insensitive and keeps either form) still matches.
pub fn path_key(p: &Path) -> String {
    use unicode_normalization::UnicodeNormalization;
    p.to_string_lossy().nfc().collect::<String>().to_lowercase()
}

/// Which of `dirs` (the real directories directly in a project's worktrees folder, canonical)
/// are abandoned: not `known` to the database and not `registered` with git (both canonical),
/// compared by [`path_key`] — in doubt, a folder is not flagged. Pure.
pub fn abandoned<'a>(
    dirs: &'a [PathBuf],
    known: &HashSet<PathBuf>,
    registered: &HashSet<PathBuf>,
) -> Vec<&'a PathBuf> {
    let keys: Vec<String> = known
        .iter()
        .chain(registered)
        .map(|p| path_key(p))
        .collect();
    dirs.iter()
        .filter(|d| {
            let dk = path_key(d);
            let prefix = format!("{}/", dk.trim_end_matches('/'));
            // A known path inside it (a project opened at a sub-folder) keeps it too.
            !keys.iter().any(|k| *k == dk || k.starts_with(&prefix))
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
    /// Gitignored files outside the build-artifact folders (`.env.local`…): lost on delete.
    /// The first few paths (relative); `None` = could not list them.
    pub ignored_files: Option<Vec<String>>,
    /// How many such ignored paths in all (`ignored_files` holds at most [`IGNORED_SHOWN`]).
    pub ignored_count: u32,
    /// Commits of its HEAD reachable from no branch, remote branch or tag of the project's
    /// repository (its own branch counts: it survives the folder). These block a delete.
    pub unique_commits: Option<u32>,
    /// Commits only its own branch holds (kept there after a delete; shown, not blocking).
    pub branch_only_commits: Option<u32>,
    /// The branch it was checked out on, when known.
    pub branch: Option<String>,
    /// Its own `.git` still works (otherwise the state comes from the project's repository).
    pub git_readable: bool,
    /// It holds a repository of its own (a clone, not a worktree of the project): its local
    /// branches, stash and reflog would go with the folder, so nothing can be proven safe.
    pub standalone_repo: bool,
}

/// Ignored paths listed by name in [`GitState::ignored_files`].
pub const IGNORED_SHOWN: usize = 5;

/// Why "delete entirely" is not offered (short code for the UI).
pub fn delete_blocker(state: &GitState) -> Option<&'static str> {
    if state.standalone_repo {
        return Some("standalone_repo");
    }
    if state.dirty == Some(true) {
        return Some("uncommitted_changes");
    }
    if state.ignored_count > 0 {
        return Some("ignored_files");
    }
    if state.unique_commits.is_some_and(|n| n > 0) {
        return Some("unique_commits");
    }
    if state.dirty.is_none() || state.unique_commits.is_none() || state.ignored_files.is_none() {
        return Some("cannot_verify");
    }
    None
}

/// Is `rel` (a path git printed, relative to the worktree) inside a build-artifact folder?
fn in_artifact_dir(rel: &str) -> bool {
    rel.trim_end_matches('/')
        .split('/')
        .any(|c| ARTIFACT_DIRS.contains(&c))
}

/// Parse `git status --porcelain -z --ignored=matching`: (any change, ignored paths outside
/// build-artifact folders). `is_symlink(rel)`: ignored symlinks (Devdy links `.claude`,
/// `AGENTS.md`… into worktrees) are skipped — deleting a link never deletes its target. Pure.
pub fn parse_status(out: &str, is_symlink: impl Fn(&str) -> bool) -> (bool, Vec<String>) {
    let mut dirty = false;
    let mut ignored = Vec::new();
    let mut entries = out.split('\0').filter(|e| !e.is_empty());
    while let Some(e) = entries.next() {
        let (xy, path) = (e.get(..2).unwrap_or(""), e.get(3..).unwrap_or(""));
        if xy == "!!" {
            if !in_artifact_dir(path) && !is_symlink(path.trim_end_matches('/')) {
                ignored.push(path.to_string());
            }
            continue;
        }
        dirty = true;
        // A rename / copy is followed by its source path.
        if xy.starts_with('R') || xy.starts_with('C') {
            entries.next();
        }
    }
    (dirty, ignored)
}

const STATUS_ARGS: &[&str] = &[
    "status",
    "--porcelain",
    "-z",
    "--ignored=matching",
    "--untracked-files=normal",
];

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

/// Run git; raw stdout on success, `None` on any failure.
async fn git_raw(mut cmd: Command, args: &[&str]) -> Option<String> {
    cmd.args(args);
    let out = tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run git; trimmed stdout on success, `None` on any failure.
async fn git_out(cmd: Command, args: &[&str]) -> Option<String> {
    git_raw(cmd, args).await.map(|s| s.trim().to_string())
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

async fn common_dir(cwd: &Path) -> Option<PathBuf> {
    git_in(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await
    .map(|d| canon_or_self(Path::new(&d)))
}

/// How a folder can be asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Its own `.git` works and belongs to the project's repository (a live worktree).
    Own,
    /// It is the top of a repository other than the project's (a clone), or has a `.git`
    /// folder of its own.
    Standalone,
    /// Its `.git` is gone or dangling: compared with the project's branch `devdy/<name>`.
    ViaProject { git_dir: PathBuf, branch: String },
    /// Nothing to compare with.
    Unknown,
}

/// Is `dir` the top of a working git checkout (not just inside the project's repository)?
async fn is_own_top(dir: &Path) -> bool {
    git_in(dir, &["rev-parse", "--show-toplevel"])
        .await
        .is_some_and(|t| path_key(&canon_or_self(Path::new(&t))) == path_key(&canon_or_self(dir)))
}

pub async fn mode(project: &Path, dir: &Path) -> Mode {
    let project_common = common_dir(project).await;
    let own_git_dir = std::fs::symlink_metadata(dir.join(".git"))
        .map(|m| m.is_dir())
        .unwrap_or(false);
    if is_own_top(dir).await {
        let mine = common_dir(dir).await;
        return match (&project_common, &mine) {
            (Some(p), Some(m)) if !own_git_dir && path_key(p) == path_key(m) => Mode::Own,
            _ => Mode::Standalone,
        };
    }
    if own_git_dir {
        return Mode::Standalone;
    }
    let Some(git_dir) = project_common else {
        return Mode::Unknown;
    };
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return Mode::Unknown;
    };
    let branch = format!("{BRANCH_PREFIX}{name}");
    if git_in(
        project,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await
    .is_none()
    {
        return Mode::Unknown;
    }
    Mode::ViaProject { git_dir, branch }
}

/// Still a live worktree of the project, whatever `git worktree list` printed: its own `.git`
/// resolves to the project's repository with the folder as its top.
pub async fn is_live_worktree(project: &Path, dir: &Path) -> bool {
    matches!(mode(project, dir).await, Mode::Own)
}

/// Git for a folder whose `.git` is gone: the project's repository, the folder as work tree,
/// and (for status) a throwaway index outside the repository.
fn via_project(git_dir: &Path, dir: &Path, index: Option<&Path>) -> Command {
    let mut cmd = local_git();
    cmd.current_dir(dir)
        .arg(format!("--git-dir={}", git_dir.display()))
        .arg(format!("--work-tree={}", dir.display()));
    if let Some(i) = index {
        cmd.env("GIT_INDEX_FILE", i);
    }
    cmd
}

fn status_state(out: Option<String>, dir: &Path) -> (Option<bool>, Option<Vec<String>>, u32) {
    let Some(out) = out else {
        return (None, None, 0);
    };
    let (dirty, ignored) = parse_status(&out, |rel| {
        std::fs::symlink_metadata(dir.join(rel))
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    });
    let n = ignored.len() as u32;
    (
        Some(dirty),
        Some(ignored.into_iter().take(IGNORED_SHOWN).collect()),
        n,
    )
}

/// Inspect an abandoned worktree. When its own `.git` still resolves to it, git is asked
/// there; otherwise (the usual case: its admin folder was pruned) the files are compared
/// with branch `devdy/<folder name>` of the project through a throwaway index. A folder
/// holding a repository of its own is reported as such and never proven safe.
pub async fn inspect(project: &Path, dir: &Path) -> GitState {
    match mode(project, dir).await {
        Mode::Standalone => GitState {
            standalone_repo: true,
            ..Default::default()
        },
        Mode::Unknown => GitState::default(),
        Mode::Own => {
            let mut c = local_git();
            c.current_dir(dir);
            let (dirty, ignored_files, ignored_count) =
                status_state(git_raw(c, STATUS_ARGS).await, dir);
            let branch_ref = git_in(dir, &["symbolic-ref", "-q", "HEAD"]).await;
            let unique_commits = count(
                git_in(
                    dir,
                    &[
                        "rev-list",
                        "--count",
                        "HEAD",
                        "--not",
                        "--branches",
                        "--remotes",
                        "--tags",
                    ],
                )
                .await,
            );
            // `--exclude` before `--branches` matches names relative to `refs/heads/`.
            let branch_only_commits = match &branch_ref {
                Some(r) => {
                    let exclude = format!("--exclude={}", r.trim_start_matches("refs/heads/"));
                    count(
                        git_in(
                            dir,
                            &[
                                "rev-list",
                                "--count",
                                "HEAD",
                                "--not",
                                &exclude,
                                "--branches",
                                "--remotes",
                                "--tags",
                            ],
                        )
                        .await,
                    )
                }
                None => unique_commits,
            };
            GitState {
                dirty,
                ignored_files,
                ignored_count,
                unique_commits,
                branch_only_commits,
                branch: branch_ref.map(|r| r.trim_start_matches("refs/heads/").to_string()),
                git_readable: true,
                standalone_repo: false,
            }
        }
        Mode::ViaProject { git_dir, branch } => {
            let full_ref = format!("refs/heads/{branch}");
            let exclude = format!("--exclude={branch}");
            // The folder's HEAD is gone with its admin folder: its branch stands for it, and
            // that branch lives on in the project's repository.
            let unique_commits = count(
                git_in(
                    project,
                    &[
                        "rev-list",
                        "--count",
                        &full_ref,
                        "--not",
                        "--branches",
                        "--remotes",
                        "--tags",
                    ],
                )
                .await,
            );
            let branch_only_commits = count(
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
            let read = git_out(
                via_project(&git_dir, dir, Some(&index)),
                &["read-tree", &full_ref],
            )
            .await;
            let status = match read {
                Some(_) => git_raw(via_project(&git_dir, dir, Some(&index)), STATUS_ARGS).await,
                None => None,
            };
            let _ = std::fs::remove_file(&index);
            let (dirty, ignored_files, ignored_count) = status_state(status, dir);
            GitState {
                dirty,
                ignored_files,
                ignored_count,
                unique_commits,
                branch_only_commits,
                branch: Some(branch),
                git_readable: false,
                standalone_repo: false,
            }
        }
    }
}

/// `git worktree prune` in the project (after a folder was deleted).
pub async fn prune(project: &Path) {
    let _ = git_in(project, &["worktree", "prune"]).await;
}

/// Candidate build-artifact folders inside `dir` (not following symlinks, not descending
/// into `.git` or into a candidate already found). Each still has to pass [`artifacts`].
pub fn artifact_candidates(dir: &Path) -> Vec<PathBuf> {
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

/// Folders that hold source by convention: an artifact-named folder under one of them is
/// never removed without git's word.
const SOURCE_DIRS: &[&str] = &["src", "lib", "app", "pkg", "packages", "source", "sources"];

/// Without git: only an artifact folder at the top, or one level down in a folder that isn't
/// a source folder (`src-tauri/target`, `web/node_modules`), and never `dist` below the top
/// (it is sometimes committed output). Pure.
pub fn known_artifact_location(rel: &Path) -> bool {
    let comps: Vec<&str> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    match comps.as_slice() {
        [name] => ARTIFACT_DIRS.contains(name),
        [parent, name] => {
            matches!(*name, "target" | "node_modules")
                && !SOURCE_DIRS.contains(&parent.to_ascii_lowercase().as_str())
        }
        _ => false,
    }
}

/// The artifact folders "delete build artifacts" may remove, and how many candidates were
/// skipped. With git (the folder's own, or the project's for a pruned worktree) a folder is
/// taken only when git reports it ignored and tracks no file in it; without git only
/// [`known_artifact_location`]s are taken. In doubt: skipped.
pub async fn artifacts(project: &Path, dir: &Path) -> (Vec<PathBuf>, usize) {
    let d = dir.to_path_buf();
    let candidates = tokio::task::spawn_blocking(move || artifact_candidates(&d))
        .await
        .unwrap_or_default();
    if candidates.is_empty() {
        return (Vec::new(), 0);
    }
    let mode = mode(project, dir).await;
    let mut keep = Vec::new();
    let mut skipped = 0;
    for c in candidates {
        let Ok(rel) = c.strip_prefix(dir) else {
            skipped += 1;
            continue;
        };
        let rel_s = rel.to_string_lossy().into_owned();
        let rel_dir = format!("{rel_s}/");
        let ok = match &mode {
            Mode::Own | Mode::Standalone => {
                let mut ci = local_git();
                ci.current_dir(dir);
                let mut ls = local_git();
                ls.current_dir(dir);
                git_out(ci, &["check-ignore", "-q", &rel_dir])
                    .await
                    .is_some()
                    && git_out(ls, &["ls-files", "--", &rel_s])
                        .await
                        .is_some_and(|o| o.is_empty())
            }
            Mode::ViaProject { git_dir, branch } => {
                git_out(
                    via_project(git_dir, dir, None),
                    &["check-ignore", "-q", "--no-index", &rel_dir],
                )
                .await
                .is_some()
                    && git_in(
                        project,
                        &[
                            "ls-tree",
                            "-r",
                            "--full-tree",
                            "--name-only",
                            &format!("refs/heads/{branch}"),
                            "--",
                            &rel_s,
                        ],
                    )
                    .await
                    .is_some_and(|o| o.is_empty())
            }
            Mode::Unknown => known_artifact_location(rel),
        };
        if ok {
            keep.push(c);
        } else {
            skipped += 1;
        }
    }
    (keep, skipped)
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
        let dirs = vec![
            w("in-db"),
            w("in-git"),
            w("project-inside"),
            w("lost"),
            w("lost-2"),
        ];
        let known = HashSet::from([w("in-db"), w("project-inside").join("app")]);
        let registered = HashSet::from([PathBuf::from("/p"), w("in-git"), w("lost")]);
        let got = abandoned(&dirs, &known, &registered);
        assert_eq!(got, vec![&w("lost-2")]);
    }

    #[test]
    fn a_folder_git_lists_under_another_case_or_unicode_form_is_not_flagged() {
        // "Sửa" in NFC on disk, NFD + other case in git's list (APFS keeps either).
        let nfc = PathBuf::from("/p/.devdy/worktrees/S\u{1eed}a-login");
        let nfd = PathBuf::from("/P/.devdy/worktrees/su\u{31b}\u{309}a-LOGIN");
        let dirs = vec![nfc];
        assert!(abandoned(&dirs, &HashSet::new(), &HashSet::from([nfd])).is_empty());
        assert_eq!(abandoned(&dirs, &HashSet::new(), &HashSet::new()).len(), 1);
    }

    #[test]
    fn status_parsing_separates_changes_from_ignored_files() {
        let out = " M a.txt\0R  new.rs\0old.rs\0!! .env.local\0!! node_modules/\0!! src-tauri/target/\0!! .claude/\0!! web/dist/x.log\0";
        let (dirty, ignored) = parse_status(out, |p| p == ".claude");
        assert!(dirty);
        assert_eq!(ignored, vec![".env.local"]);
        let (dirty, ignored) = parse_status("!! node_modules/\0", |_| false);
        assert!(!dirty);
        assert!(ignored.is_empty());
        assert_eq!(parse_status("", |_| false), (false, vec![]));
    }

    fn state(dirty: Option<bool>, unique: Option<u32>) -> GitState {
        GitState {
            dirty,
            unique_commits: unique,
            ignored_files: Some(vec![]),
            ..Default::default()
        }
    }

    #[test]
    fn delete_entirely_needs_a_clean_verified_state() {
        assert_eq!(delete_blocker(&state(Some(false), Some(0))), None);
        assert_eq!(
            delete_blocker(&state(Some(true), Some(0))),
            Some("uncommitted_changes")
        );
        assert_eq!(
            delete_blocker(&state(Some(false), Some(2))),
            Some("unique_commits")
        );
        assert_eq!(delete_blocker(&state(None, Some(0))), Some("cannot_verify"));
        assert_eq!(
            delete_blocker(&state(Some(false), None)),
            Some("cannot_verify")
        );
        let mut s = state(Some(false), Some(0));
        s.ignored_files = None;
        assert_eq!(delete_blocker(&s), Some("cannot_verify"));
        s.ignored_files = Some(vec![".env.local".into()]);
        s.ignored_count = 1;
        assert_eq!(delete_blocker(&s), Some("ignored_files"));
        let s = GitState {
            standalone_repo: true,
            ..state(Some(false), Some(0))
        };
        assert_eq!(delete_blocker(&s), Some("standalone_repo"));
        // Commits only on its own branch are kept there: not a blocker.
        let s = GitState {
            branch_only_commits: Some(3),
            ..state(Some(false), Some(0))
        };
        assert_eq!(delete_blocker(&s), None);
    }

    #[test]
    fn artifact_candidates_are_found_without_descending() {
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
        let mut got: Vec<String> = artifact_candidates(&base)
            .iter()
            .map(|p| p.strip_prefix(&base).unwrap().display().to_string())
            .collect();
        got.sort();
        assert_eq!(got, vec!["node_modules", "src-tauri/target", "web/dist"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn without_git_only_known_artifact_locations() {
        let ok = |p: &str| known_artifact_location(Path::new(p));
        assert!(ok("target"));
        assert!(ok("node_modules"));
        assert!(ok("dist"));
        assert!(ok("src-tauri/target"));
        assert!(ok("web/node_modules"));
        assert!(!ok("web/dist"));
        assert!(!ok("src/target"));
        assert!(!ok("src/dist"));
        assert!(!ok("lib/node_modules"));
        assert!(!ok("a/b/target"));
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

    /// Project repo with `.gitignore` covering Devdy's links, `.env*` and build output, plus
    /// worktrees `names` on branches `devdy/<name>`.
    fn repo_with_worktrees(base: &Path, names: &[&str]) -> PathBuf {
        let project = base.join("proj");
        std::fs::create_dir_all(&project).unwrap();
        sh(&project, &["init", "-q", "-b", "main"]);
        std::fs::write(
            project.join(".gitignore"),
            ".devdy/\n.claude\n.env*\ntarget/\nnode_modules/\n",
        )
        .unwrap();
        std::fs::create_dir_all(project.join("web/dist")).unwrap();
        std::fs::write(project.join("web/dist/keep.js"), "committed").unwrap();
        std::fs::write(project.join("a.txt"), "a").unwrap();
        sh(&project, &["add", "."]);
        sh(&project, &["commit", "-qm", "init"]);
        for name in names {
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
        project
    }

    /// As if the worktree's admin folder had been removed.
    fn forget(project: &Path, name: &str) {
        std::fs::remove_dir_all(project.join(".git/worktrees").join(name)).unwrap();
        sh(project, &["worktree", "prune"]);
    }

    #[tokio::test]
    async fn detects_abandoned_worktrees_in_a_real_repo() {
        let base = test_dir("wt-real");
        let project = repo_with_worktrees(&base, &["clean", "busy", "kept"]);
        let wt = |n: &str| canon_or_self(&project.join(WORKTREES_DIR).join(n));
        let busy = wt("busy");
        std::fs::write(busy.join("b.txt"), "b").unwrap();
        sh(&busy, &["add", "."]);
        sh(&busy, &["commit", "-qm", "work"]);
        std::fs::write(busy.join("a.txt"), "edited").unwrap();
        let clean = wt("clean");
        // Build output and Devdy's link are not data.
        std::fs::create_dir_all(clean.join("target")).unwrap();
        std::fs::write(clean.join("target/out.bin"), "bin").unwrap();
        std::os::unix::fs::symlink(&project, clean.join(".claude")).unwrap();
        forget(&project, "clean");
        forget(&project, "busy");

        let dirs = list_dirs(&project);
        assert_eq!(dirs.len(), 3);
        let reg = registered(&project).await.unwrap();
        let mut lost: Vec<String> = abandoned(&dirs, &HashSet::new(), &reg)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        lost.sort();
        assert_eq!(lost, vec!["busy", "clean"]);
        assert!(is_live_worktree(&project, &wt("kept")).await);
        assert!(!is_live_worktree(&project, &clean).await);

        let s = inspect(&project, &clean).await;
        assert!(!s.git_readable);
        assert_eq!(s.dirty, Some(false));
        assert_eq!(s.ignored_files, Some(vec![]));
        assert_eq!(s.unique_commits, Some(0));
        assert_eq!(delete_blocker(&s), None);

        let s = inspect(&project, &busy).await;
        assert_eq!(s.dirty, Some(true));
        // Its commit lives on in branch devdy/busy of the project: not lost…
        assert_eq!(s.unique_commits, Some(0));
        // …and the UI says which branch keeps it.
        assert_eq!(s.branch_only_commits, Some(1));
        assert_eq!(s.branch.as_deref(), Some("devdy/busy"));
        assert_eq!(delete_blocker(&s), Some("uncommitted_changes"));

        let s = inspect(&project, &wt("kept")).await;
        assert!(s.git_readable);
        assert_eq!(delete_blocker(&s), None);

        // The project's own index was never touched.
        sh(&project, &["diff", "--quiet"]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn an_edited_ignored_env_file_blocks_delete() {
        let base = test_dir("wt-env");
        let project = repo_with_worktrees(&base, &["gone", "live"]);
        let wt = |n: &str| canon_or_self(&project.join(WORKTREES_DIR).join(n));
        for n in ["gone", "live"] {
            std::fs::write(wt(n).join(".env.local"), "SECRET_PORT=1").unwrap();
        }
        forget(&project, "gone");
        for n in ["gone", "live"] {
            let s = inspect(&project, &wt(n)).await;
            assert_eq!(s.dirty, Some(false), "{n}");
            assert_eq!(s.ignored_files, Some(vec![".env.local".to_string()]), "{n}");
            assert_eq!(delete_blocker(&s), Some("ignored_files"), "{n}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn commits_reachable_from_no_ref_block_delete() {
        let base = test_dir("wt-detached");
        let project = repo_with_worktrees(&base, &["det"]);
        let det = canon_or_self(&project.join(WORKTREES_DIR).join("det"));
        sh(&det, &["checkout", "-q", "--detach"]);
        std::fs::write(det.join("c.txt"), "c").unwrap();
        sh(&det, &["add", "."]);
        sh(&det, &["commit", "-qm", "detached work"]);
        let s = inspect(&project, &det).await;
        assert_eq!(s.unique_commits, Some(1));
        assert_eq!(delete_blocker(&s), Some("unique_commits"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn a_standalone_clone_is_never_proven_safe() {
        let base = test_dir("wt-clone");
        let project = repo_with_worktrees(&base, &[]);
        let clone = project.join(WORKTREES_DIR).join("clone");
        std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
        sh(
            &project,
            &[
                "clone",
                "-q",
                project.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        let clone = canon_or_self(&clone);
        // A local branch with work only the clone has.
        sh(&clone, &["checkout", "-q", "-b", "mine"]);
        std::fs::write(clone.join("x.txt"), "x").unwrap();
        sh(&clone, &["add", "."]);
        sh(&clone, &["commit", "-qm", "only here"]);
        sh(&clone, &["checkout", "-q", "main"]);
        let reg = registered(&project).await.unwrap();
        let dirs = list_dirs(&project);
        assert_eq!(abandoned(&dirs, &HashSet::new(), &reg).len(), 1);
        assert!(!is_live_worktree(&project, &clone).await);
        let s = inspect(&project, &clone).await;
        assert!(s.standalone_repo);
        assert_eq!(delete_blocker(&s), Some("standalone_repo"));
        // Even with a broken repo inside, a `.git` folder keeps it standalone.
        std::fs::remove_file(clone.join(".git/HEAD")).unwrap();
        assert_eq!(mode(&project, &clone).await, Mode::Standalone);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn build_artifacts_need_git_confirmation() {
        let base = test_dir("wt-artifacts");
        let project = repo_with_worktrees(&base, &["own", "pruned"]);
        let wt = |n: &str| canon_or_self(&project.join(WORKTREES_DIR).join(n));
        for n in ["own", "pruned"] {
            let d = wt(n);
            // Ignored build output…
            std::fs::create_dir_all(d.join("node_modules/pkg")).unwrap();
            std::fs::write(d.join("node_modules/pkg/i.js"), "x").unwrap();
            std::fs::create_dir_all(d.join("src-tauri/target")).unwrap();
            // …a committed `dist` and an untracked `src/target` with source in it.
            std::fs::write(d.join("web/dist/new.js"), "x").unwrap();
            std::fs::create_dir_all(d.join("src/dist")).unwrap();
            std::fs::write(d.join("src/dist/hand-written.ts"), "x").unwrap();
        }
        forget(&project, "pruned");
        for n in ["own", "pruned"] {
            let d = wt(n);
            let (mut got, skipped) = artifacts(&project, &d).await;
            got.sort();
            let rel: Vec<String> = got
                .iter()
                .map(|p| p.strip_prefix(&d).unwrap().display().to_string())
                .collect();
            assert_eq!(rel, vec!["node_modules", "src-tauri/target"], "{n}");
            assert_eq!(skipped, 2, "{n}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
