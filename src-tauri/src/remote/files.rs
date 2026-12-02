//! `read_project_file`: a Controller opens a file a session touched or named.
//!
//! The desktop viewer ([`crate::commands::files::read_project_file`]) is a local
//! preview and may read anywhere under HOME. A phone is not the user's own
//! machine, so this path is strict on its own:
//! - the file must resolve (symlinks followed) inside the run's working
//!   directory (its worktree, or the project root); `..` is refused outright;
//! - `.git` internals and obvious secret files (`.env*`, keys, keychains,
//!   credential stores) are refused as `blocked`, whatever path reached them;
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
const BLOCKED_DIRS: [&str; 6] = [".git", ".ssh", ".gnupg", ".aws", ".azure", ".kube"];

/// Whole file names that hold credentials.
const BLOCKED_NAMES: [&str; 10] = [
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".pgpass",
    ".htpasswd",
    ".git-credentials",
    ".dockercfg",
    "credentials",
    "credentials.json",
    "secrets.json",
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

/// Private SSH key names (`id_rsa`, `id_ed25519.pub` is harmless but the
/// pattern is kept simple and strict).
const KEY_PREFIXES: [&str; 4] = ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519"];

/// Whether a single path component is off-limits.
pub fn is_blocked_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if BLOCKED_DIRS.contains(&n.as_str()) || BLOCKED_NAMES.contains(&n.as_str()) {
        return true;
    }
    if n.starts_with(".env") || KEY_PREFIXES.iter().any(|p| n.starts_with(p)) {
        return true;
    }
    match n.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => BLOCKED_EXTS.contains(&ext),
        _ => false,
    }
}

fn any_blocked(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(s) => is_blocked_name(&s.to_string_lossy()),
        _ => false,
    })
}

/// A path that passed confinement.
#[derive(Debug, PartialEq)]
pub struct Resolved {
    /// Canonical absolute path.
    pub abs: PathBuf,
    /// Relative POSIX path from the root it landed in (what the phone shows).
    pub rel: String,
}

/// Resolve `requested` against `roots` (the first is the base for relative
/// paths) and confine it. `roots` need not be canonical.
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
    let roots: Vec<PathBuf> = roots.iter().filter_map(|r| r.canonicalize().ok()).collect();
    let base = roots.first().ok_or(ReadError::NotFound)?;

    // The name as asked: a `.env` symlink pointing at something innocent is
    // still refused, as is a relative path through `.git/`.
    if req.is_absolute() {
        let tail = roots.iter().find_map(|r| req.strip_prefix(r).ok());
        match tail {
            Some(t) if any_blocked(t) => return Err(ReadError::Blocked),
            Some(_) => {}
            None => {
                if req
                    .file_name()
                    .is_some_and(|n| is_blocked_name(&n.to_string_lossy()))
                {
                    return Err(ReadError::Blocked);
                }
            }
        }
    } else if any_blocked(req) {
        return Err(ReadError::Blocked);
    }

    let joined = if req.is_absolute() {
        req.to_path_buf()
    } else {
        base.join(req)
    };
    let abs = joined.canonicalize().map_err(|_| ReadError::NotFound)?;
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
    if !abs.is_file() {
        return Err(ReadError::NotAFile);
    }
    Ok(Resolved {
        rel: rel.to_string_lossy().replace('\\', "/"),
        abs,
    })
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

/// Read a resolved file within the caps. Returns the body and the file size.
pub fn read_body(abs: &Path) -> Result<(Body, u64), ReadError> {
    let size = std::fs::metadata(abs)
        .map_err(|_| ReadError::NotFound)?
        .len();
    if let Some(mime) = image_mime(abs) {
        if size > IMAGE_MAX {
            return Err(ReadError::TooLarge);
        }
        let bytes = std::fs::read(abs).map_err(|_| ReadError::Failed)?;
        let data_base64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        return Ok((Body::Image { mime, data_base64 }, size));
    }
    let file = std::fs::File::open(abs).map_err(|_| ReadError::Failed)?;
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
    let run_id = ctx.target_run(cmd).await;
    if !ctx.may_touch(&run_id).await {
        reject(ctx, action, Some(&run_id), RejectReason::NotFound).await;
        command_ack(ctx, cmd, false, Some(RejectReason::NotFound.as_str())).await;
        return;
    }
    let roots = run_roots(ctx, &run_id).await;
    let requested = path.to_string();
    let result = tokio::task::spawn_blocking(move || {
        let r = resolve_confined(&roots, &requested)?;
        let (body, size) = read_body(&r.abs)?;
        Ok::<_, ReadError>((r.rel, body, size))
    })
    .await
    .unwrap_or(Err(ReadError::Failed));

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
        None => accept(ctx, action, Some(&run_id), None).await,
        Some(code) => {
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                Some(&run_id),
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

    #[test]
    fn reads_relative_and_absolute_paths_inside_the_root() {
        let t = Tree::new("inside");
        let r = resolve_confined(&t.roots(), "src/main.rs").unwrap();
        assert_eq!(r.rel, "src/main.rs");
        let abs = t.root().join("src/main.rs");
        let r = resolve_confined(&t.roots(), abs.to_str().unwrap()).unwrap();
        assert_eq!(r.rel, "src/main.rs");
        let (body, size) = read_body(&r.abs).unwrap();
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
        match read_body(&big).unwrap() {
            (Body::Text { content, truncated }, size) => {
                assert!(truncated);
                assert_eq!(content.len(), TEXT_MAX);
                assert_eq!(size, (TEXT_MAX + 10) as u64);
            }
            other => panic!("{other:?}"),
        }
        let bin = t.root().join("blob.bin");
        fs::write(&bin, [0x7f, b'E', b'L', b'F', 0, 0, 1]).unwrap();
        assert_eq!(read_body(&bin).unwrap().0, Body::Binary);

        let png = t.root().join("dot.png");
        fs::write(&png, [0x89, b'P', b'N', b'G']).unwrap();
        match read_body(&png).unwrap().0 {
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
        assert_eq!(read_body(&huge), Err(ReadError::TooLarge));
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
        ] {
            assert!(!is_blocked_name(n), "{n}");
        }
    }
}
