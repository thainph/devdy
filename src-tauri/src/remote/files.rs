//! `read_project_file`: a Controller opens a file a session touched or named.
//!
//! The desktop viewer ([`crate::commands::files::read_project_file`]) is a local
//! preview and may read anywhere under HOME. A phone is not the user's own
//! machine, so this path is strict on its own:
//! - the file must resolve (symlinks followed) inside the run's working
//!   directory (its worktree, or the project root); `..` is refused outright;
//! - `.git` internals and obvious secret files (`.env*`, keys, keychains,
//!   credential stores, Terraform state, …) are refused as `blocked`, whatever
//!   path reached them; so are git-ignored files (build output, local config:
//!   where secrets the list does not name tend to live). The host has no
//!   notion of a session's changed files, so there is no exception for those:
//!   an ignored file the agent wrote is refused too;
//! - the file is opened once (final component not followed, never blocking)
//!   and every check runs on that handle's real path, then the same handle is
//!   read: a link swapped in between checks and read changes nothing;
//! - an absolute path outside the project folders is refused as `outside`
//!   before the filesystem is touched, and a missing path is `not_found` only
//!   when it would lie inside them: existence outside is never revealed;
//! - a regular file with more than one hard link is refused (another name may
//!   sit outside the project);
//! - a project-scoped read (a note / todo link, no run) is served only from a
//!   project folder a Controller could add itself: inside home, holding a git
//!   repository (itself or a direct subfolder), not hidden, not under
//!   `~/Library` or a tool's config folder;
//! - read-only and bounded: text up to [`TEXT_MAX`] (longer is truncated),
//!   images up to [`IMAGE_MAX`] as base64, other binaries are named, not sent.
//!
//! Errors are short codes, never the path or the OS message.

use crate::remote::audit;
use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack, reject, send_payload, HandlerCtx};
use crate::remote::protocol::{CmdPayload, StreamPayload};
use base64::Engine as _;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Text is cut off past this many bytes (`truncated` tells the phone).
pub const TEXT_MAX: usize = 512 * 1024;
/// Images larger than this are not sent.
pub const IMAGE_MAX: u64 = 2 * 1024 * 1024;
/// Only this prefix is checked for NUL bytes when telling text from binary.
const SNIFF_BYTES: usize = 8000;
/// Longest path a Controller may ask for.
const PATH_MAX: usize = 4096;

/// Why a read was refused. `code()` is all that crosses the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// Blank, overlong or otherwise unusable path.
    Malformed,
    /// Nothing there (or not readable as a path).
    NotFound,
    /// Resolves outside the run's working directory.
    Outside,
    /// `.git` internals or a secret-looking file.
    Blocked,
    /// A directory, socket, …
    NotAFile,
    /// An image over [`IMAGE_MAX`].
    TooLarge,
    /// The read itself failed.
    Failed,
}

impl ReadError {
    pub fn code(self) -> &'static str {
        match self {
            ReadError::Malformed => "malformed",
            ReadError::NotFound => "not_found",
            ReadError::Outside => "outside",
            ReadError::Blocked => "blocked",
            ReadError::NotAFile => "not_a_file",
            ReadError::TooLarge => "too_large",
            ReadError::Failed => "failed",
        }
    }
}

/// Directories never read from, wherever they sit under the root.
/// `.devdy` holds run logs (full transcripts) and per-run state; `.codex` the
/// Codex CLI's config and auth; `codex-accounts` the per-account CODEX_HOME
/// directories (each holds an `auth.json` with OAuth tokens); `azure-accounts`
/// the per-account AZURE_CONFIG_DIR (az login session and token cache);
/// `.wrangler` a wrangler config dir (OAuth refresh token) or a project's local
/// state; `cloudflare-accounts` Devdy's per-account wrangler config dirs.
const BLOCKED_DIRS: [&str; 12] = [
    ".git",
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".devdy",
    ".codex",
    "codex-accounts",
    "azure-accounts",
    ".wrangler",
    "cloudflare-accounts",
];

/// Whole file names that hold credentials.
/// `.dev.vars` holds a Worker's local secrets (wrangler).
const BLOCKED_NAMES: [&str; 13] = [
    ".netrc",
    ".dev.vars",
    ".npmrc",
    ".yarnrc.yml",
    ".pypirc",
    ".pgpass",
    ".htpasswd",
    ".git-credentials",
    ".dockercfg",
    ".mcp.json",
    ".vault-token",
    "credentials",
    "secrets",
];

/// Name prefixes of credential files (`terraform.tfstate.backup`,
/// `kubeconfig-prod`, `secrets.yaml`, `.dev.vars.staging`, …).
const BLOCKED_PREFIXES: [&str; 4] = ["terraform.tfstate", "kubeconfig", "secrets.", ".dev.vars."];

/// Name suffixes of credential files.
const BLOCKED_SUFFIXES: [&str; 4] = [".tfstate", ".tfstate.backup", ".tfvars", ".tfvars.json"];

/// A file name only secret inside a given directory: `(dir, name)`. MCP
/// configs and agent settings carry server env / headers (tokens).
const BLOCKED_IN_DIR: [(&str, &str); 5] = [
    (".claude", "settings.json"),
    (".claude", "settings.local.json"),
    (".docker", "config.json"),
    (".vscode", "mcp.json"),
    (".cursor", "mcp.json"),
];

/// Extensions of key / certificate / keychain files.
const BLOCKED_EXTS: [&str; 11] = [
    "pem",
    "key",
    "p12",
    "pfx",
    "ppk",
    "jks",
    "keystore",
    "keychain",
    "keychain-db",
    "kdbx",
    "asc",
];

/// Config formats a `credentials.<ext>` file is refused in.
const CREDENTIAL_EXTS: [&str; 9] = [
    "json", "yml", "yaml", "toml", "ini", "xml", "txt", "cfg", "conf",
];

/// Private SSH key names (`id_rsa`, `id_ed25519.pub` is harmless but the
/// pattern is kept simple and strict).
const KEY_PREFIXES: [&str; 4] = ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];

/// Whether a single path component is off-limits (case-insensitive).
pub fn is_blocked_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if BLOCKED_DIRS.contains(&n.as_str()) || BLOCKED_NAMES.contains(&n.as_str()) {
        return true;
    }
    if n.starts_with(".env") || KEY_PREFIXES.iter().any(|p| n.starts_with(p)) {
        return true;
    }
    // Any other `id_*` key file (`id_xmss`, `id_work`): no extension, or `.pub`.
    if n.starts_with("id_") && (!n.contains('.') || n.ends_with(".pub")) {
        return true;
    }
    // A credentials file in a config format (`credentials.yml`, AWS-style
    // `credentials.ini`); source files named so stay readable.
    if let Some(ext) = n.strip_prefix("credentials.") {
        if CREDENTIAL_EXTS.contains(&ext) {
            return true;
        }
    }
    if BLOCKED_PREFIXES.iter().any(|p| n.starts_with(p))
        || BLOCKED_SUFFIXES.iter().any(|s| n.ends_with(s))
    {
        return true;
    }
    // App Store Connect API keys, cloud service-account keys, OAuth client /
    // token files (`credentials-prod.json`).
    if (n.starts_with("authkey_") && n.ends_with(".p8"))
        || (n.ends_with(".json")
            && (n.starts_with("credentials")
                || n.contains("service-account")
                || n.contains("service_account")))
    {
        return true;
    }
    match n.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => BLOCKED_EXTS.contains(&ext),
        _ => false,
    }
}

/// Whether any component of `path` (or a directory / name pair such as
/// `.docker/config.json`) is off-limits.
fn any_blocked(path: &Path) -> bool {
    let names: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    names.iter().any(|n| is_blocked_name(n))
        || names
            .windows(2)
            .any(|w| BLOCKED_IN_DIR.iter().any(|(d, f)| w[0] == *d && w[1] == *f))
}

/// A file that passed confinement, open for reading.
#[derive(Debug)]
pub struct Resolved {
    /// The opened file's real absolute path (taken from the handle).
    pub abs: PathBuf,
    /// Relative POSIX path from the root it landed in (what the phone shows).
    pub rel: String,
    /// The canonical root it landed in.
    pub root: PathBuf,
    /// The handle every check ran on; the body is read from it.
    pub file: std::fs::File,
}

/// Compares where it landed; the handle is not compared.
impl PartialEq for Resolved {
    fn eq(&self, other: &Self) -> bool {
        self.abs == other.abs && self.rel == other.rel && self.root == other.root
    }
}

/// Open `path` read-only without following a final symlink and without
/// blocking (a FIFO would otherwise hang the open).
#[cfg(unix)]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// Whether an open failed because the final component is a symlink.
fn is_symlink_refusal(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        e.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        let _ = e;
        false
    }
}

/// The real path of an open file, from the handle itself (not a re-walk of
/// the path that reached it).
#[cfg(target_os = "macos")]
fn handle_path(file: &std::fs::File, _opened: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::AsRawFd;
    let mut buf = vec![0u8; libc::MAXPATHLEN as usize];
    // SAFETY: F_GETPATH writes at most MAXPATHLEN bytes (NUL-terminated) into
    // the buffer, which is that long and outlives the call.
    let r = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) };
    if r == -1 {
        return Err(std::io::Error::last_os_error());
    }
    let len = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..len])))
}

#[cfg(target_os = "linux")]
fn handle_path(file: &std::fs::File, _opened: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::io::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

/// No handle-path lookup here: fall back to resolving the path (racy).
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn handle_path(_file: &std::fs::File, opened: &Path) -> std::io::Result<PathBuf> {
    opened.canonicalize()
}

/// Open `path` and return the handle with its real path. A final-component
/// symlink is never opened through: it is resolved once and its target opened
/// (again not following), so whatever the link points at by then, the checks
/// see the file actually opened.
fn open_real(path: &Path) -> Result<(std::fs::File, PathBuf), ReadError> {
    let (file, opened) = match open_no_follow(path) {
        Ok(f) => (f, path.to_path_buf()),
        Err(e) if is_symlink_refusal(&e) => {
            let target = path.canonicalize().map_err(|_| ReadError::NotFound)?;
            // Swapped for another link in between: refused, not chased.
            let f = open_no_follow(&target).map_err(|e| {
                if is_symlink_refusal(&e) {
                    ReadError::Blocked
                } else {
                    ReadError::NotFound
                }
            })?;
            (f, target)
        }
        Err(_) => return Err(ReadError::NotFound),
    };
    let real = handle_path(&file, &opened).map_err(|_| ReadError::NotFound)?;
    Ok((file, real))
}

/// A path that could not be opened: `NotFound` only when what does exist of
/// it (its deepest existing ancestor, links followed) lies inside a root and
/// its last component is not a (dangling) link. Otherwise `Outside`, so a
/// link inside the project can't be used to probe what exists beyond it.
fn missing_or_outside(path: &Path, roots: &[PathBuf]) -> ReadError {
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        return ReadError::Outside;
    }
    let inside = path
        .ancestors()
        .skip(1)
        .find_map(|a| a.canonicalize().ok())
        .is_some_and(|real| roots.iter().any(|r| real.starts_with(r)));
    if inside {
        ReadError::NotFound
    } else {
        ReadError::Outside
    }
}

/// A regular file with more than one name: another name (a hard link) may sit
/// outside the project, so its content is not the project's to show.
#[cfg(unix)]
fn is_hard_linked(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() > 1
}

#[cfg(not(unix))]
fn is_hard_linked(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Resolve `requested` against `roots` (the first is the base for relative
/// paths), open it and confine what was opened. `roots` need not be canonical.
pub fn resolve_confined(roots: &[PathBuf], requested: &str) -> Result<Resolved, ReadError> {
    let requested = requested.trim();
    if requested.is_empty() || requested.len() > PATH_MAX || requested.contains('\0') {
        return Err(ReadError::Malformed);
    }
    let req = Path::new(requested);
    // `..` is refused even when it would land back inside: there is no reason
    // for a session path to climb, and it keeps the check lexical and obvious.
    if req.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(ReadError::Outside);
    }
    // Each usable root as given and canonical: an absolute path may name the
    // project either way (`/tmp/x` vs `/private/tmp/x` on macOS).
    let pairs: Vec<(&PathBuf, PathBuf)> = roots
        .iter()
        .filter_map(|r| r.canonicalize().ok().map(|c| (r, c)))
        .collect();
    let lexical: Vec<&Path> = pairs
        .iter()
        .flat_map(|(r, c)| [r.as_path(), c.as_path()])
        .collect();
    let roots: Vec<PathBuf> = pairs.iter().map(|(_, c)| c.clone()).collect();
    let base = roots.first().ok_or(ReadError::NotFound)?;

    // The name as asked: a `.env` symlink pointing at something innocent is
    // still refused, as is a relative path through `.git/`. An absolute path
    // that does not name a project folder is refused before anything is
    // touched, so whether it exists is never revealed.
    if req.is_absolute() {
        let tail = lexical
            .iter()
            .find_map(|r| req.strip_prefix(r).ok())
            .ok_or(ReadError::Outside)?;
        if any_blocked(tail) {
            return Err(ReadError::Blocked);
        }
    } else if any_blocked(req) {
        return Err(ReadError::Blocked);
    }

    let joined = if req.is_absolute() {
        req.to_path_buf()
    } else {
        base.join(req)
    };
    // Everything below is about the open handle, not the path: intermediate
    // links are covered by the handle's real path.
    let (file, abs) = open_real(&joined).map_err(|e| match e {
        ReadError::NotFound => missing_or_outside(&joined, &roots),
        e => e,
    })?;
    // The most specific root first (the worktree sits inside the project).
    let root = roots
        .iter()
        .find(|r| abs.starts_with(r))
        .ok_or(ReadError::Outside)?;
    let rel = abs.strip_prefix(root).map_err(|_| ReadError::Outside)?;
    // …and the name it resolved to: a harmless-looking link into `.git` or at
    // a key file is refused too.
    if any_blocked(rel) {
        return Err(ReadError::Blocked);
    }
    // A FIFO, socket or device opened without blocking is refused here.
    let meta = file.metadata().map_err(|_| ReadError::Failed)?;
    if !meta.is_file() {
        return Err(ReadError::NotAFile);
    }
    if is_hard_linked(&meta) {
        return Err(ReadError::Blocked);
    }
    Ok(Resolved {
        rel: rel.to_string_lossy().replace('\\', "/"),
        root: root.clone(),
        abs,
        file,
    })
}

/// How long the git-ignore check may take before the read is refused.
const GIT_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Refuse a git-ignored file. `rel` is relative to `root` (the run's
/// worktree or project). Tracked files are never ignored to git. Local and
/// read-only: no network, credential helpers and fsmonitor hooks are off.
/// Allowed only when git says so, or that `root` is no repository; anything
/// else (git missing, a hang, a crash, a broken repo) refuses.
pub async fn check_not_ignored(root: &Path, rel: &str) -> Result<(), ReadError> {
    let mut cmd = tokio::process::Command::new("git");
    crate::runs::sidecar::augment_command_path(&mut cmd);
    cmd.current_dir(root)
        .args(["check-ignore", "-q", "--", rel])
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "credential.helper")
        .env("GIT_CONFIG_VALUE_0", "")
        .env("GIT_CONFIG_KEY_1", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_1", "false")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        // An English "not a git repository" to recognise.
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    match tokio::time::timeout(GIT_CHECK_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => ignore_verdict(out.status.code(), &String::from_utf8_lossy(&out.stderr)),
        // A hang, or no git to ask.
        _ => Err(ReadError::Blocked),
    }
}

/// `git check-ignore -q`'s answer: 1 = not ignored; 128 with "not a git
/// repository" = nothing to ignore by. 0 (ignored) and every other failure
/// refuse.
fn ignore_verdict(code: Option<i32>, stderr: &str) -> Result<(), ReadError> {
    match code {
        Some(1) => Ok(()),
        Some(128) if stderr.to_ascii_lowercase().contains("not a git repository") => Ok(()),
        _ => Err(ReadError::Blocked),
    }
}

/// What was read.
#[derive(Debug, PartialEq)]
pub enum Body {
    Text {
        content: String,
        truncated: bool,
    },
    Image {
        mime: &'static str,
        data_base64: String,
    },
    /// Not text and not a previewable image: named, never sent.
    Binary,
}

fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        // Shown through <img>, where an SVG's scripts never run.
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

/// Read an opened file within the caps (`abs` is its real path, for the
/// image type). Returns the body and the file size.
pub fn read_body(file: &std::fs::File, abs: &Path) -> Result<(Body, u64), ReadError> {
    let size = file.metadata().map_err(|_| ReadError::Failed)?.len();
    if let Some(mime) = image_mime(abs) {
        if size > IMAGE_MAX {
            return Err(ReadError::TooLarge);
        }
        let mut bytes = Vec::with_capacity(size as usize);
        // Bounded even if it grew since the size was taken.
        file.take(IMAGE_MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ReadError::Failed)?;
        if bytes.len() as u64 > IMAGE_MAX {
            return Err(ReadError::TooLarge);
        }
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        return Ok((Body::Image { mime, data_base64 }, size));
    }
    let mut bytes = Vec::with_capacity((size as usize).min(TEXT_MAX + 1));
    file.take(TEXT_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Failed)?;
    let truncated = bytes.len() > TEXT_MAX;
    bytes.truncate(TEXT_MAX);
    use crate::commands::file_preview::encoding;
    let detected = encoding::detect(&bytes, false);
    let enc = detected.encoding;
    let utf16 = enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE;
    if !utf16 && bytes.iter().take(SNIFF_BYTES).any(|&b| b == 0) {
        return Ok((Body::Binary, size));
    }
    Ok((
        Body::Text {
            content: encoding::decode(&bytes, enc),
            truncated,
        },
        size,
    ))
}

/// The run's working directory first (its worktree), then its project root.
async fn run_roots(ctx: &HandlerCtx, run_id: &str) -> Vec<PathBuf> {
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT r.worktree_path, p.path FROM runs r JOIN projects p ON p.id = r.project_id WHERE r.id = ?",
    )
    .bind(run_id)
    .fetch_optional(&ctx.db)
    .await
    .ok()
    .flatten();
    let Some((worktree, project)) = row else {
        return Vec::new();
    };
    [worktree, project]
        .into_iter()
        .flatten()
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .collect()
}

/// The project root a project-scoped read is confined to. Only for a
/// Controller that browses everything (`multi_run`) and has the data screens
/// (notes / todos are where such links live): a session pinned to one run must
/// not read another project's files.
async fn project_scope_roots(
    ctx: &HandlerCtx,
    project_id: &str,
) -> Result<Vec<PathBuf>, RejectReason> {
    if !ctx.multi_run || !ctx.data {
        return Err(RejectReason::NotAllowed);
    }
    let id = crate::remote::data::valid_id(Some(project_id))?;
    let path: Option<String> = sqlx::query_scalar("SELECT path FROM projects WHERE id = ?")
        .bind(&id)
        .fetch_optional(&ctx.db)
        .await
        .ok()
        .flatten();
    let path = path
        .filter(|p| !p.trim().is_empty())
        .ok_or(RejectReason::NotFound)?;
    let home = crate::remote::projects_admin::home_dir().map_err(|_| RejectReason::NotAllowed)?;
    project_scope_root(Path::new(&path), &home).map(|root| vec![root])
}

/// A project folder (as stored, possibly added on the desktop from anywhere)
/// as a root for project-scoped reads: only one a Controller could add itself
/// — inside home, holding a git repository (itself or a direct subfolder), not hidden, not under `~/Library` or a
/// tool's config folder ([`crate::remote::projects_admin::check_project_folder`]).
pub fn project_scope_root(path: &Path, home: &Path) -> Result<PathBuf, RejectReason> {
    crate::remote::projects_admin::check_project_folder(path, home)
        .map_err(|_| RejectReason::NotAllowed)
}

/// Open and confine `requested`, refuse it if git-ignored, then read the same
/// handle. Returns the relative path, the body and the file size.
async fn read_confined(
    roots: Vec<PathBuf>,
    requested: String,
) -> Result<(String, Body, u64), ReadError> {
    let r = tokio::task::spawn_blocking(move || resolve_confined(&roots, &requested))
        .await
        .unwrap_or(Err(ReadError::Failed))?;
    check_not_ignored(&r.root, &r.rel).await?;
    tokio::task::spawn_blocking(move || {
        let (body, size) = read_body(&r.file, &r.abs)?;
        Ok((r.rel, body, size))
    })
    .await
    .unwrap_or(Err(ReadError::Failed))
}

/// Handle `read_project_file` (already allow-listed and rate-limited).
pub async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "read_project_file";
    let (Some(path), Some(request_id)) = (
        cmd.path.as_deref().filter(|p| !p.trim().is_empty()),
        cmd.request_id.as_deref().filter(|r| !r.trim().is_empty()),
    ) else {
        reject(ctx, action, None, RejectReason::Malformed).await;
        command_ack(ctx, cmd, false, Some(RejectReason::Malformed.as_str())).await;
        return;
    };
    // A note / todo's relative link (host feature `items_v2`): no run, the
    // item's project root.
    let project_scope = cmd.run_id.as_deref().is_none_or(|r| r.trim().is_empty())
        && cmd
            .project_id
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
    let (run_id, roots) = if project_scope {
        match project_scope_roots(ctx, cmd.project_id.as_deref().unwrap_or("")).await {
            Ok(roots) => (String::new(), roots),
            Err(reason) => {
                reject(ctx, action, None, reason).await;
                command_ack(ctx, cmd, false, Some(reason.as_str())).await;
                return;
            }
        }
    } else {
        let run_id = ctx.target_run(cmd).await;
        if !ctx.may_touch(&run_id).await {
            reject(ctx, action, Some(&run_id), RejectReason::NotFound).await;
            command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
            return;
        }
        let roots = run_roots(ctx, &run_id).await;
        (run_id, roots)
    };
    let result = read_confined(roots, path.to_string()).await;

    let mut file = ProjectFileWire {
        kind: "text",
        ..Default::default()
    };
    match result {
        Ok((rel, body, size)) => {
            file.rel_path = Some(rel);
            file.size = size;
            match body {
                Body::Text { content, truncated } => {
                    file.kind = "text";
                    file.content = Some(content);
                    file.truncated = truncated;
                }
                Body::Image { mime, data_base64 } => {
                    file.kind = "image";
                    file.mime = Some(mime.to_string());
                    file.data_base64 = Some(data_base64);
                }
                Body::Binary => file.kind = "binary",
            }
        }
        Err(e) => file.error = Some(e.code()),
    }
    let failed = file.error;
    let payload = StreamPayload::ProjectFile {
        run_id: run_id.clone(),
        project_id: project_scope.then(|| cmd.project_id.clone()).flatten(),
        request_id: request_id.to_string(),
        path: path.to_string(),
        rel_path: file.rel_path,
        size: file.size,
        file_kind: file.kind.to_string(),
        content: file.content,
        truncated: file.truncated,
        mime: file.mime,
        data_base64: file.data_base64,
        error: failed.map(str::to_string),
    };
    send_payload(ctx, payload).await;
    match failed {
        None => {
            accept(
                ctx,
                action,
                Some(run_id.as_str()).filter(|r| !r.is_empty()),
                None,
            )
            .await
        }
        Some(code) => {
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                Some(run_id.as_str()).filter(|r| !r.is_empty()),
                action,
                audit::RESULT_REJECTED,
                Some(code),
            )
            .await
        }
    }
    command_ack(ctx, cmd, true, None).await;
}

/// The variable part of a `project_file` payload while it is being filled.
#[derive(Default)]
struct ProjectFileWire {
    rel_path: Option<String>,
    size: u64,
    kind: &'static str,
    content: Option<String>,
    truncated: bool,
    mime: Option<String>,
    data_base64: Option<String>,
    error: Option<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A fresh scratch tree: `<tmp>/root/` (the project) and `<tmp>/outside/`.
    struct Tree {
        base: PathBuf,
    }

    impl Tree {
        fn new(tag: &str) -> Tree {
            let base = std::env::temp_dir()
                .join(format!("devdy-remote-files-{tag}-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(base.join("root/src")).unwrap();
            fs::create_dir_all(base.join("outside")).unwrap();
            fs::write(base.join("root/src/main.rs"), "fn main() {}\n").unwrap();
            fs::write(base.join("outside/secret.txt"), "nope").unwrap();
            Tree { base }
        }
        fn root(&self) -> PathBuf {
            self.base.join("root")
        }
        fn roots(&self) -> Vec<PathBuf> {
            vec![self.root()]
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    fn read_path(p: &Path) -> Result<(Body, u64), ReadError> {
        read_body(&fs::File::open(p).unwrap(), p)
    }

    #[test]
    fn reads_relative_and_absolute_paths_inside_the_root() {
        let t = Tree::new("inside");
        let r = resolve_confined(&t.roots(), "src/main.rs").unwrap();
        assert_eq!(r.rel, "src/main.rs");
        let abs = t.root().join("src/main.rs");
        let r = resolve_confined(&t.roots(), abs.to_str().unwrap()).unwrap();
        assert_eq!(r.rel, "src/main.rs");
        let (body, size) = read_body(&r.file, &r.abs).unwrap();
        assert_eq!(size, 13);
        assert_eq!(
            body,
            Body::Text {
                content: "fn main() {}\n".into(),
                truncated: false
            }
        );
    }

    #[test]
    fn refuses_traversal_and_absolute_paths_elsewhere() {
        let t = Tree::new("traversal");
        assert_eq!(
            resolve_confined(&t.roots(), "../outside/secret.txt"),
            Err(ReadError::Outside)
        );
        assert_eq!(
            resolve_confined(&t.roots(), "src/../src/main.rs"),
            Err(ReadError::Outside)
        );
        let out = t.base.join("outside/secret.txt");
        assert_eq!(
            resolve_confined(&t.roots(), out.to_str().unwrap()),
            Err(ReadError::Outside)
        );
        assert_eq!(
            resolve_confined(&t.roots(), "/etc/hosts"),
            Err(ReadError::Outside)
        );
        assert_eq!(
            resolve_confined(&t.roots(), "   "),
            Err(ReadError::Malformed)
        );
        assert_eq!(
            resolve_confined(&t.roots(), "src/missing.rs"),
            Err(ReadError::NotFound)
        );
        assert_eq!(
            resolve_confined(&t.roots(), "src"),
            Err(ReadError::NotAFile)
        );
        assert_eq!(
            resolve_confined(&[], "src/main.rs"),
            Err(ReadError::NotFound)
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_escapes_and_links_to_secrets() {
        use std::os::unix::fs::symlink;
        let t = Tree::new("symlink");
        symlink(t.base.join("outside/secret.txt"), t.root().join("link.txt")).unwrap();
        symlink(t.base.join("outside"), t.root().join("outdir")).unwrap();
        assert_eq!(
            resolve_confined(&t.roots(), "link.txt"),
            Err(ReadError::Outside)
        );
        assert_eq!(
            resolve_confined(&t.roots(), "outdir/secret.txt"),
            Err(ReadError::Outside)
        );

        // Innocent name, secret target (and the reverse).
        fs::write(t.root().join(".env"), "TOKEN=x").unwrap();
        symlink(t.root().join(".env"), t.root().join("config.txt")).unwrap();
        assert_eq!(
            resolve_confined(&t.roots(), "config.txt"),
            Err(ReadError::Blocked)
        );
        symlink(t.root().join("src/main.rs"), t.root().join(".env.local")).unwrap();
        assert_eq!(
            resolve_confined(&t.roots(), ".env.local"),
            Err(ReadError::Blocked)
        );

        // A link into .git internals.
        fs::create_dir_all(t.root().join(".git")).unwrap();
        fs::write(t.root().join(".git/config"), "[core]").unwrap();
        symlink(t.root().join(".git"), t.root().join("gitdir")).unwrap();
        assert_eq!(
            resolve_confined(&t.roots(), "gitdir/config"),
            Err(ReadError::Blocked)
        );

        // A link that stays inside is fine.
        symlink(t.root().join("src/main.rs"), t.root().join("alias.rs")).unwrap();
        assert_eq!(
            resolve_confined(&t.roots(), "alias.rs").unwrap().rel,
            "src/main.rs"
        );
    }

    #[test]
    fn refuses_git_internals_and_secret_files() {
        let t = Tree::new("secrets");
        fs::create_dir_all(t.root().join(".git")).unwrap();
        fs::create_dir_all(t.root().join("keys")).unwrap();
        for f in [
            ".git/config",
            ".env",
            ".env.production",
            "keys/server.pem",
            "keys/id_rsa",
            "keys/id_ed25519.pub",
            "keys/app.key",
            "login.keychain-db",
            ".npmrc",
        ] {
            fs::write(t.root().join(f), "x").unwrap();
            assert_eq!(
                resolve_confined(&t.roots(), f),
                Err(ReadError::Blocked),
                "{f}"
            );
            let abs = t.root().join(f);
            assert_eq!(
                resolve_confined(&t.roots(), abs.to_str().unwrap()),
                Err(ReadError::Blocked),
                "abs {f}"
            );
        }
        // Lookalikes stay readable.
        for f in ["environment.ts", "keyboard.rs", "src/key.rs", "pem.md"] {
            fs::write(t.root().join(f), "x").unwrap();
            assert!(resolve_confined(&t.roots(), f).is_ok(), "{f}");
        }
    }

    #[test]
    fn relative_paths_resolve_against_the_worktree_first() {
        let t = Tree::new("worktree");
        let wt = t.root().join(".devdy/worktrees/feat");
        fs::create_dir_all(wt.join("src")).unwrap();
        fs::write(wt.join("src/main.rs"), "// worktree\n").unwrap();
        let roots = vec![wt.clone(), t.root()];
        let r = resolve_confined(&roots, "src/main.rs").unwrap();
        assert_eq!(r.rel, "src/main.rs");
        assert!(r.abs.starts_with(wt.canonicalize().unwrap()));
        // The project root is still reachable by absolute path.
        let main = t.root().join("src/main.rs");
        assert!(resolve_confined(&roots, main.to_str().unwrap()).is_ok());
    }

    #[test]
    fn caps_text_detects_binary_and_bounds_images() {
        let t = Tree::new("caps");
        let big = t.root().join("big.txt");
        fs::write(&big, "a".repeat(TEXT_MAX + 10)).unwrap();
        match read_path(&big).unwrap() {
            (Body::Text { content, truncated }, size) => {
                assert!(truncated);
                assert_eq!(content.len(), TEXT_MAX);
                assert_eq!(size, (TEXT_MAX + 10) as u64);
            }
            other => panic!("{other:?}"),
        }
        let bin = t.root().join("blob.bin");
        fs::write(&bin, [0x7f, b'E', b'L', b'F', 0, 0, 1]).unwrap();
        assert_eq!(read_path(&bin).unwrap().0, Body::Binary);

        let png = t.root().join("dot.png");
        fs::write(&png, [0x89, b'P', b'N', b'G']).unwrap();
        match read_path(&png).unwrap().0 {
            Body::Image { mime, data_base64 } => {
                assert_eq!(mime, "image/png");
                assert_eq!(data_base64, "iVBORw==");
            }
            other => panic!("{other:?}"),
        }
        let huge = t.root().join("huge.jpg");
        fs::File::create(&huge)
            .unwrap()
            .set_len(IMAGE_MAX + 1)
            .unwrap();
        assert_eq!(read_path(&huge), Err(ReadError::TooLarge));
    }

    #[test]
    fn blocked_names() {
        for n in [
            ".git",
            ".ssh",
            ".env",
            ".ENV",
            ".env.local",
            "id_rsa",
            "id_ecdsa.pub",
            "a.pem",
            "B.P12",
            "x.kdbx",
            ".netrc",
            "credentials",
            "id_work",
            "id_xmss.pub",
            "credentials.yml",
            "Credentials.INI",
            "codex-accounts",
            "azure-accounts",
            ".wrangler",
            "cloudflare-accounts",
            ".dev.vars",
            ".dev.vars.staging",
        ] {
            assert!(is_blocked_name(n), "{n}");
        }
        for n in [
            "src",
            "env.ts",
            "pem",
            ".gitignore",
            ".github",
            "main.rs",
            "README.md",
            "monkey.rs",
            "id_utils.ts",
            "credentials.ts",
            "wrangler.toml",
            "dev.vars.ts",
        ] {
            assert!(!is_blocked_name(n), "{n}");
        }
    }

    #[test]
    fn denylist_covers_infra_and_tool_credentials_at_any_depth() {
        for p in [
            ".mcp.json",
            "sub/.MCP.json",
            ".claude/settings.local.json",
            "pkg/.Claude/Settings.Local.json",
            "terraform.tfstate",
            "infra/prod/terraform.tfstate.backup",
            "infra/x.tfstate",
            "prod.tfvars",
            "infra/Prod.auto.tfvars",
            "infra/vars.tfvars.json",
            ".docker/config.json",
            "home/.vault-token",
            "ios/AuthKey_ABC123.p8",
            "certs/a.p12",
            "certs/a.PFX",
            "android/release.jks",
            "android/debug.keystore",
            "kubeconfig",
            "ops/kubeconfig-prod.yaml",
            "ops/.kube/config",
            "gcp/my-service-account.json",
            "gcp/prod_service_account_key.json",
            "credentials.json",
            "google/credentials-prod.json",
            ".npmrc",
            "web/.pypirc",
            "a/b/c/.netrc",
            "secrets",
            "config/secrets.yaml",
            "config/Secrets.toml",
            ".devdy/runs/abc.log",
            "pkg/.Devdy/config.json",
            ".yarnrc.yml",
            "web/.YarnRC.yml",
            ".codex/config.toml",
            ".codex/auth.json",
            ".vscode/mcp.json",
            "app/.Cursor/MCP.json",
            ".cursor/mcp.json",
            ".claude/settings.json",
            ".claude/settings.local.json",
        ] {
            assert!(any_blocked(Path::new(p)), "{p}");
        }
        for p in [
            "src/main.rs",
            "settings.local.json",
            "settings.json",
            "mcp.json",
            "docs/mcp.json",
            ".vscode/settings.json",
            ".cursor/rules/a.md",
            ".claude/agents/x.md",
            "devdy/runs/a.log",
            ".yarnrc",
            "codex/config.toml",
            "config.json",
            "docker/config.json",
            "infra/main.tf",
            "infra/variables.tf",
            "terraform.tfvars.example",
            "docs/kube.md",
            "service-account.ts",
            "src/credentials.ts",
            "src/my-secrets.ts",
            "secret.txt",
            "authkey.md",
            "package.json",
            ".mcp.json.example",
        ] {
            assert!(!any_blocked(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn outside_paths_never_reveal_whether_they_exist() {
        let t = Tree::new("probe");
        let existing = t.base.join("outside/secret.txt");
        let missing = t.base.join("outside/nothing-here.txt");
        for p in [&existing, &missing] {
            assert_eq!(
                resolve_confined(&t.roots(), p.to_str().unwrap()),
                Err(ReadError::Outside),
                "{}",
                p.display()
            );
        }
        assert_eq!(
            resolve_confined(&t.roots(), "/no/such/dir/file"),
            Err(ReadError::Outside)
        );
        // A secret-looking name outside is just as outside.
        assert_eq!(
            resolve_confined(&t.roots(), "/no/such/.ssh/id_rsa"),
            Err(ReadError::Outside)
        );
        // Missing inside the project, by relative or absolute path (as given
        // or canonical): still `not_found`.
        assert_eq!(
            resolve_confined(&t.roots(), "src/missing.rs"),
            Err(ReadError::NotFound)
        );
        assert_eq!(
            resolve_confined(&t.roots(), "nodir/missing.rs"),
            Err(ReadError::NotFound)
        );
        for root in [t.root(), t.root().canonicalize().unwrap()] {
            let abs = root.join("src/missing.rs");
            assert_eq!(
                resolve_confined(&t.roots(), abs.to_str().unwrap()),
                Err(ReadError::NotFound),
                "{}",
                abs.display()
            );
            let ok = root.join("src/main.rs");
            assert!(resolve_confined(&t.roots(), ok.to_str().unwrap()).is_ok());
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_inside_cannot_probe_outside() {
        use std::os::unix::fs::symlink;
        let t = Tree::new("probe-link");
        symlink(t.base.join("outside"), t.root().join("outdir")).unwrap();
        symlink(
            t.base.join("outside/gone.txt"),
            t.root().join("dangling.txt"),
        )
        .unwrap();
        for p in [
            "outdir/secret.txt",
            "outdir/nothing.txt",
            "outdir/a/b.txt",
            "dangling.txt",
        ] {
            assert_eq!(
                resolve_confined(&t.roots(), p),
                Err(ReadError::Outside),
                "{p}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn hard_linked_files_are_refused() {
        let t = Tree::new("hardlink");
        fs::hard_link(
            t.base.join("outside/secret.txt"),
            t.root().join("innocent.txt"),
        )
        .unwrap();
        assert_eq!(
            resolve_confined(&t.roots(), "innocent.txt"),
            Err(ReadError::Blocked)
        );
        assert!(resolve_confined(&t.roots(), "src/main.rs").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn checks_run_on_the_opened_handle() {
        use std::os::unix::fs::symlink;
        let t = Tree::new("handle");
        // A final-component link out of the root.
        symlink(t.base.join("outside/secret.txt"), t.root().join("out.txt")).unwrap();
        assert_eq!(
            resolve_confined(&t.roots(), "out.txt"),
            Err(ReadError::Outside)
        );
        // An intermediate directory link out of the root (O_NOFOLLOW alone
        // would not see it; the handle's real path does).
        symlink(t.base.join("outside"), t.root().join("src/escape")).unwrap();
        assert_eq!(
            resolve_confined(&t.roots(), "src/escape/secret.txt"),
            Err(ReadError::Outside)
        );
        // A final-component link is opened at its target, whose real path is
        // what the phone sees.
        symlink(t.root().join("src/main.rs"), t.root().join("alias.rs")).unwrap();
        let r = resolve_confined(&t.roots(), "alias.rs").unwrap();
        assert_eq!(r.rel, "src/main.rs");
        assert_eq!(r.abs, t.root().canonicalize().unwrap().join("src/main.rs"));
        // The body comes from the handle: replacing the path afterwards (by a
        // link to the secret) does not change what is read.
        fs::remove_file(t.root().join("src/main.rs")).unwrap();
        symlink(
            t.base.join("outside/secret.txt"),
            t.root().join("src/main.rs"),
        )
        .unwrap();
        match read_body(&r.file, &r.abs).unwrap().0 {
            Body::Text { content, .. } => assert_eq!(content, "fn main() {}\n"),
            other => panic!("{other:?}"),
        }
        // Normal files read fine.
        fs::write(t.root().join("src/lib.rs"), "pub fn x() {}\n").unwrap();
        let r = resolve_confined(&t.roots(), "src/lib.rs").unwrap();
        assert_eq!(read_body(&r.file, &r.abs).unwrap().1, 14);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let t = Tree::new("fifo");
        let fifo = t.root().join("pipe");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: a valid NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        // No writer: a blocking open would hang here forever.
        let (tx, rx) = std::sync::mpsc::channel();
        let roots = t.roots();
        std::thread::spawn(move || {
            let _ = tx.send(resolve_confined(&roots, "pipe").map(|r| r.rel));
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("opening a FIFO must not block");
        assert_eq!(got, Err(ReadError::NotAFile));
    }

    #[tokio::test]
    async fn secret_files_are_refused_even_when_git_does_not_ignore_them() {
        let t = Tree::new("tracked-secrets");
        let root = t.root().canonicalize().unwrap();
        if !git(&root, &["init", "-q"]) {
            eprintln!("git unavailable; skipping");
            return;
        }
        fs::create_dir_all(root.join("certs")).unwrap();
        for f in [
            ".env",
            ".env.local",
            "certs/tls.pem",
            "certs/tls.key",
            "id_work",
            "credentials",
            "credentials.yml",
        ] {
            fs::write(root.join(f), "SECRET").unwrap();
            assert!(git(&root, &["add", "-f", f]), "{f}");
            assert_eq!(
                check_not_ignored(&root, f).await,
                Ok(()),
                "{f} is tracked, git says fine"
            );
            assert_eq!(
                read_confined(vec![root.clone()], f.into()).await,
                Err(ReadError::Blocked),
                "{f}"
            );
        }
    }

    #[test]
    fn project_scoped_reads_only_use_folders_a_controller_could_add() {
        let home = std::env::temp_dir().join(format!("devdy-files-home-{}", uuid::Uuid::new_v4()));
        for d in [
            "work/app/.git",
            "work/plain",
            "Library/Stuff/.git",
            ".config/x/.git",
            "work/.secret/.git",
        ] {
            fs::create_dir_all(home.join(d)).unwrap();
        }
        let app = home.join("work/app").canonicalize().unwrap();
        assert_eq!(project_scope_root(&home.join("work/app"), &home), Ok(app));
        for bad in [
            "work/plain",
            "Library/Stuff",
            ".config/x",
            "work/.secret",
            "",
            "missing",
        ] {
            assert_eq!(
                project_scope_root(&home.join(bad), &home),
                Err(RejectReason::NotAllowed),
                "{bad:?}"
            );
        }
        assert_eq!(
            project_scope_root(Path::new("/"), &home),
            Err(RejectReason::NotAllowed)
        );
        let _ = fs::remove_dir_all(home);
    }

    fn git(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[test]
    fn only_not_ignored_or_no_repository_is_allowed() {
        assert_eq!(ignore_verdict(Some(1), ""), Ok(()));
        assert_eq!(
            ignore_verdict(
                Some(128),
                "fatal: not a git repository (or any of the parent directories): .git\n"
            ),
            Ok(())
        );
        assert_eq!(
            ignore_verdict(Some(0), ""),
            Err(ReadError::Blocked),
            "ignored"
        );
        assert_eq!(
            ignore_verdict(Some(128), "fatal: bad config line 3 in file .git/config\n"),
            Err(ReadError::Blocked),
            "a broken repo is not a missing one"
        );
        assert_eq!(
            ignore_verdict(Some(129), "usage: git check-ignore"),
            Err(ReadError::Blocked)
        );
        assert_eq!(
            ignore_verdict(None, ""),
            Err(ReadError::Blocked),
            "killed by a signal"
        );
    }

    #[tokio::test]
    async fn git_ignored_files_are_refused_unless_tracked() {
        let t = Tree::new("ignored");
        let root = t.root().canonicalize().unwrap();
        // Not a repository (yet): allowed.
        assert_eq!(check_not_ignored(&root, "src/main.rs").await, Ok(()));
        if !git(&root, &["init", "-q"]) {
            eprintln!("git unavailable; skipping");
            return;
        }
        fs::write(root.join(".gitignore"), "dist/\n*.log\n").unwrap();
        fs::create_dir_all(root.join("dist")).unwrap();
        fs::write(root.join("dist/app.js"), "x").unwrap();
        fs::write(root.join("debug.log"), "x").unwrap();
        fs::write(root.join("kept.log"), "x").unwrap();
        assert!(git(&root, &["add", "-f", "kept.log"]));
        assert_eq!(check_not_ignored(&root, "src/main.rs").await, Ok(()));
        assert_eq!(
            check_not_ignored(&root, "dist/app.js").await,
            Err(ReadError::Blocked)
        );
        assert_eq!(
            check_not_ignored(&root, "debug.log").await,
            Err(ReadError::Blocked)
        );
        // Tracked despite the pattern: not ignored.
        assert_eq!(check_not_ignored(&root, "kept.log").await, Ok(()));
        // End to end.
        assert_eq!(
            read_confined(vec![root.clone()], "dist/app.js".into()).await,
            Err(ReadError::Blocked)
        );
        assert!(read_confined(vec![root], "src/main.rs".into())
            .await
            .is_ok());
    }
}
