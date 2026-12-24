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
/// through (its target is replaced; the link stays a link). Creates the
/// parent dir. Replaces the inode: a hard-linked file's other names keep the
/// old content.
pub fn write_atomic(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    write_atomic_inner(path, bytes.as_ref(), None)
}

/// [`write_atomic`] with explicit permission bits for the new file (e.g.
/// `0o600` for files that hold credentials), set before any byte is written.
#[cfg(unix)]
pub fn write_atomic_mode(path: &Path, bytes: impl AsRef<[u8]>, mode: u32) -> std::io::Result<()> {
    write_atomic_inner(path, bytes.as_ref(), Some(mode))
}

fn write_atomic_inner(path: &Path, bytes: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let resolved;
    let path = if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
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
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(
        ".{name}.devdy-tmp.{}.{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    #[cfg(unix)]
    let mode = mode.or_else(|| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).ok().map(|m| m.permissions().mode() & 0o7777)
    });
    let written = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            // `mode` above is masked by the umask; pin the exact bits.
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_dir(dir);
    Ok(())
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
        let d = std::env::temp_dir().join(format!("devdy-durable-{}", uuid::Uuid::new_v4().simple()));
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
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o7777, 0o750);
        let q = d.join("secret");
        write_atomic_mode(&q, "s", 0o600).unwrap();
        assert_eq!(std::fs::metadata(&q).unwrap().permissions().mode() & 0o7777, 0o600);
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
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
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
        let names: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name()).collect();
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
        let parsed: Vec<serde_json::Value> =
            text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        assert_eq!(parsed, vec![serde_json::json!({ "type": "user" })]);
        std::fs::remove_dir_all(&d).unwrap();
    }
}
