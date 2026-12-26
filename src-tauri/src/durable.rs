//! Crash-safe file helpers: replace a file so a power cut mid-write leaves
//! either the old or the new content (never a truncated mix), and read logs
//! that a power cut may have left ending in a torn line.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Replace `path` with `bytes` atomically: write a temp file in the same
/// directory, fsync it, rename it over `path`, then fsync the directory so the
/// rename itself survives a power cut. Keeps the permission bits of the file
/// it replaces (new files get the process default). A symlink is written
/// through (its target is replaced; the link stays a link); a dangling one is
/// an error. Creates the parent dir.
///
/// Falls back to writing in place (truncate + write + fsync — not crash-atomic)
/// where a rename would do harm or can't be done:
/// - the file has several hard links (a CLAUDE.md ↔ AGENTS.md pair): a rename
///   would split them, leaving the other names on the old content;
/// - the temp file can't be created for lack of permission (the file is
///   writable but its directory isn't).
///
/// A rename gives the file a new inode owned by the current user: the old
/// file's owner, extended attributes and ACLs are not carried over (only the
/// permission bits are).
pub fn write_atomic(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    write_atomic_inner(path, bytes.as_ref(), None)
}

/// [`write_atomic`] with explicit permission bits for a new file (e.g.
/// `0o600` for files that hold credentials), set before any byte is written.
/// An in-place fallback chmods the existing file to `mode`.
#[cfg(unix)]
pub fn write_atomic_mode(path: &Path, bytes: impl AsRef<[u8]>, mode: u32) -> std::io::Result<()> {
    write_atomic_inner(path, bytes.as_ref(), Some(mode))
}

/// Marker in temp file names: `.<name>.devdy-tmp.<pid>.<seq>`.
const TMP_MARK: &str = ".devdy-tmp.";

/// A temp file older than this is stale even if its pid is alive (reused).
const TMP_STALE_AFTER: std::time::Duration = std::time::Duration::from_secs(10 * 60);

fn write_atomic_inner(path: &Path, bytes: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    // The caller's explicit mode, enforced on the in-place paths too.
    let requested = mode;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let resolved;
    let path = if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        // Fails on a dangling link: never replace the link itself.
        resolved = std::fs::canonicalize(path)?;
        resolved.as_path()
    } else {
        path
    };
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(dir)?;
    let existing = std::fs::metadata(path).ok();
    #[cfg(unix)]
    if existing
        .as_ref()
        .is_some_and(|m| std::os::unix::fs::MetadataExt::nlink(m) > 1)
    {
        return write_in_place(path, bytes, requested);
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    remove_stale_temps(dir, &name);
    let tmp = dir.join(format!(
        ".{name}{TMP_MARK}{}.{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    #[cfg(unix)]
    let mode = mode.or_else(|| {
        use std::os::unix::fs::PermissionsExt;
        existing.as_ref().map(|m| m.permissions().mode() & 0o7777)
    });
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(mode);
    }
    let mut f = match opts.open(&tmp) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && existing.is_some() => {
            return write_in_place(path, bytes, requested);
        }
        Err(e) => return Err(e),
    };
    let written = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        if let Some(mode) = mode {
            // `mode` above is masked by the umask; pin the exact bits.
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_dir(dir);
    Ok(())
}

/// Overwrite the file's own inode (keeps hard links, owner, xattrs, ACLs) and
/// fsync it. NOT crash-safe: only for the cases [`write_atomic`] lists. The new
/// content is written over the old before the file is cut to its length, so a
/// crash mid-write leaves at worst old bytes trailing the new ones — never an
/// empty file. `mode`, when given, is applied first (before the new content).
fn write_in_place(path: &Path, bytes: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new().write(true).open(path)?;
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    f.write_all(bytes)?;
    f.set_len(bytes.len() as u64)?;
    f.sync_data()
}

/// Best effort: delete `.<name>.devdy-tmp.<pid>.*` siblings left by a crash —
/// those whose process is gone, or that are older than [`TMP_STALE_AFTER`].
fn remove_stale_temps(dir: &Path, name: &str) {
    let prefix = format!(".{name}{TMP_MARK}");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(rest) = file_name.to_str().and_then(|n| n.strip_prefix(&prefix)) else {
            continue;
        };
        let pid = rest.split('.').next().and_then(|p| p.parse::<u32>().ok());
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= TMP_STALE_AFTER);
        let dead = pid.is_some_and(|p| p != std::process::id() && !pid_alive(p));
        if old || dead {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists.
    unsafe {
        libc::kill(pid, 0) == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    true
}

/// fsync a directory so a rename / create inside it is durable. Best effort:
/// some filesystems refuse to open or sync directories.
pub fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Read a whole text file, replacing invalid UTF-8 instead of failing: a log
/// cut by a power loss can end mid-character, and one bad byte must not make
/// the whole transcript unreadable. Torn last lines are then skipped by the
/// per-line JSON parsers like any other non-JSON line.
pub fn read_lossy(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir() -> std::path::PathBuf {
        let d =
            std::env::temp_dir().join(format!("devdy-durable-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_temp() {
        let d = tmp_dir();
        let p = d.join("sub").join("state.json");
        write_atomic(&p, b"{\"a\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":1}");
        write_atomic(&p, "{\"a\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"a\":2}");
        let names: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["state.json".to_string()]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_keeps_or_sets_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp_dir();
        let p = d.join("script.sh");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o750)).unwrap();
        write_atomic(&p, "new").unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o7777,
            0o750
        );
        let q = d.join("secret");
        write_atomic_mode(&q, "s", 0o600).unwrap();
        assert_eq!(
            std::fs::metadata(&q).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_writes_through_a_symlink() {
        let d = tmp_dir();
        let real = d.join("AGENTS.md");
        std::fs::write(&real, "old").unwrap();
        let link = d.join("CLAUDE.md");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, "new").unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_keeps_hard_links_together() {
        let d = tmp_dir();
        let a = d.join("AGENTS.md");
        let c = d.join("CLAUDE.md");
        std::fs::write(&a, "old").unwrap();
        std::fs::hard_link(&a, &c).unwrap();
        write_atomic(&c, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "new");
        assert_eq!(
            std::os::unix::fs::MetadataExt::nlink(&std::fs::metadata(&a).unwrap()),
            2
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_refuses_a_dangling_symlink() {
        let d = tmp_dir();
        let link = d.join("CLAUDE.md");
        std::os::unix::fs::symlink(d.join("missing.md"), &link).unwrap();
        assert!(write_atomic(&link, "x").is_err());
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!d.join("missing.md").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_falls_back_in_place_in_a_read_only_dir() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp_dir();
        let p = d.join("f.md");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o555)).unwrap();
        let r = write_atomic(&p, "new");
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        r.unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// In place (hard-linked file): a requested mode is still enforced, and a
    /// shorter content cuts the old tail off.
    #[cfg(unix)]
    #[test]
    fn in_place_write_enforces_mode_and_truncates() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp_dir();
        let a = d.join("token");
        std::fs::write(&a, "a much longer old content").unwrap();
        std::fs::set_permissions(&a, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::hard_link(&a, d.join("token-link")).unwrap();
        write_atomic_mode(&a, "short", 0o600).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "short");
        assert_eq!(
            std::fs::metadata(&a).unwrap().permissions().mode() & 0o7777,
            0o600
        );
        assert_eq!(
            std::os::unix::fs::MetadataExt::nlink(&std::fs::metadata(&a).unwrap()),
            2
        );
        // Longer than before works too.
        write_atomic(&a, "longer than short").unwrap();
        assert_eq!(
            std::fs::read_to_string(d.join("token-link")).unwrap(),
            "longer than short"
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn write_atomic_removes_stale_temps_of_dead_processes() {
        let d = tmp_dir();
        let p = d.join("f.md");
        // 99999999 is above any real pid (macOS caps at 99998): a dead writer.
        let dead = d.join(".f.md.devdy-tmp.99999999.0");
        let live = d.join(format!(".f.md.devdy-tmp.{}.12345", std::process::id()));
        let other = d.join(".g.md.devdy-tmp.99999999.0");
        for t in [&dead, &live, &other] {
            std::fs::write(t, "junk").unwrap();
        }
        write_atomic(&p, "new").unwrap();
        assert!(!dead.exists(), "a dead writer's temp is removed");
        assert!(live.exists(), "a fresh temp of a live writer stays");
        assert!(other.exists(), "another file's temps are not touched");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn write_atomic_failure_keeps_old_content() {
        let d = tmp_dir();
        // The target is a non-empty directory: the rename fails, the temp file
        // is cleaned up, and nothing else changes.
        let p = d.join("busy");
        std::fs::create_dir_all(p.join("x")).unwrap();
        assert!(write_atomic(&p, "new").is_err());
        let names: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn read_lossy_tolerates_a_torn_utf8_tail() {
        let d = tmp_dir();
        let p = d.join("r.log");
        let mut bytes = b"{\"type\":\"user\"}\n{\"type\":\"assistant\",\"t\":\"".to_vec();
        bytes.extend_from_slice(&"é".as_bytes()[..1]); // cut mid-character
        std::fs::write(&p, &bytes).unwrap();
        assert!(std::fs::read_to_string(&p).is_err());
        let text = read_lossy(&p).unwrap();
        let parsed: Vec<serde_json::Value> = text
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        assert_eq!(parsed, vec![serde_json::json!({ "type": "user" })]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
