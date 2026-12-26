//! Remote Control file attachments: `run_upload_file`.
//!
//! The desktop composer attaches a non-image file by its absolute path (the
//! agent Reads it). A Controller's file lives on another machine, so it is
//! uploaded first: the Host writes it under the project's
//! `.devdy/uploads/<random>/<name>` and acks with that absolute path, which
//! the Controller then attaches exactly as the desktop does.
//!
//! Advertised as [`FEATURE_FILE_UPLOAD`](crate::remote::protocol::FEATURE_FILE_UPLOAD);
//! needs a multi-run Controller. Bounded: one file of at most
//! [`MAX_UPLOAD_BYTES`] per command (on the 30/min command budget) — sized so
//! the sealed, twice-base64'd command fits one WebSocket message on the Host
//! and the relay ([`crate::remote::MAX_WS_MESSAGE_BYTES`]) — the name reduced
//! to a plain file name, written with `create_new` into a fresh directory —
//! never over an existing file, never outside the uploads dir (a symlinked
//! `.devdy` / `uploads` is refused). Per project, uploads older than
//! [`UPLOAD_MAX_AGE`] are removed (on each upload, and for every project at
//! app start: [`sweep_all`]) and the rest may hold at most
//! [`PROJECT_QUOTA_BYTES`]; `.devdy/` is kept out of the project's `git status`
//! as worktrees do. The bytes are never logged; failures put a short code on
//! the wire.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::Engine;

use crate::remote::command::RejectReason;
use crate::remote::handler::{
    accept, command_ack, command_ack_item, message_claim_as, reject, ClaimResult, HandlerCtx,
};
use crate::remote::protocol::CmdPayload;

/// Biggest file a Controller may upload (the web composer's own limit for
/// non-image files, `MAX_UPLOAD_BYTES` in useWebComposer.ts). 8 MiB comes out
/// near 14.3 MiB on the wire ([`wire_bytes`]): inside the Host / relay limit
/// with room to spare, and even inside tungstenite's 16 MiB default frame.
pub const MAX_UPLOAD_BYTES: usize = 8 * 1024 * 1024;
/// Most bytes one project's uploads may hold.
pub const PROJECT_QUOTA_BYTES: u64 = 200 * 1024 * 1024;
/// Uploads older than this are removed (the turn that used them is long gone).
pub const UPLOAD_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Room left for the command's other fields and the sealed envelope.
const FRAME_OVERHEAD: usize = 16 * 1024;

/// Bytes on the wire for an upload of `n` bytes: base64 into the command,
/// sealed (nonce + tag) and base64'd again into the envelope, plus overhead.
pub const fn wire_bytes(n: usize) -> usize {
    let b64 = n.div_ceil(3) * 4;
    let sealed = b64 + FRAME_OVERHEAD + 64;
    sealed.div_ceil(3) * 4 + FRAME_OVERHEAD
}

// The biggest upload fits the Host / relay message limit with a quarter spare.
const _: () = assert!(wire_bytes(MAX_UPLOAD_BYTES) * 4 <= crate::remote::MAX_WS_MESSAGE_BYTES * 3);
/// Longest file name kept (in characters).
const MAX_NAME_CHARS: usize = 120;

/// A wire file name reduced to a safe plain name: the last path segment, no
/// control characters, no leading dots (no hidden / `..` names), at most
/// [`MAX_NAME_CHARS`]. `None` when nothing usable is left.
pub fn safe_file_name(raw: &str) -> Option<String> {
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = last
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').trim();
    if trimmed.is_empty() {
        return None;
    }
    let name: String = trimmed.chars().take(MAX_NAME_CHARS).collect();
    Some(name.trim_end().to_string())
}

/// Decode the wire bytes, refusing anything over [`MAX_UPLOAD_BYTES`] before
/// and after decoding.
pub fn decode_upload(data_base64: &str) -> Result<Vec<u8>, RejectReason> {
    // 4 base64 characters carry 3 bytes: refuse an oversize payload unread.
    if data_base64.len() > MAX_UPLOAD_BYTES / 3 * 4 + 8 {
        return Err(RejectReason::Malformed);
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_base64.trim())
        .map_err(|_| RejectReason::Malformed)?;
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(RejectReason::Malformed);
    }
    Ok(bytes)
}

/// Why an upload was refused: audited as `reason`, acked with `code`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadError {
    pub reason: RejectReason,
    pub code: &'static str,
}

impl From<RejectReason> for UploadError {
    fn from(reason: RejectReason) -> Self {
        UploadError {
            reason,
            code: reason.as_str(),
        }
    }
}

const FAILED: UploadError = UploadError {
    reason: RejectReason::ActionFailed,
    code: "action_failed",
};
const QUOTA: UploadError = UploadError {
    reason: RejectReason::ActionFailed,
    code: "upload_quota",
};

/// `path` exists and is a symlink.
fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
}

/// `<root>/.devdy/uploads`, refusing a `.devdy` or `uploads` that is a link
/// (writing through it would land outside the project).
fn uploads_dir(root: &Path) -> std::io::Result<PathBuf> {
    let devdy = root.join(".devdy");
    let dir = devdy.join("uploads");
    if is_link(&devdy) || is_link(&dir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "linked uploads dir",
        ));
    }
    Ok(dir)
}

/// Remove upload folders older than `max_age` (by modification time) and
/// return the bytes the remaining ones hold. Only real directories named as
/// [`write_upload`] names them are touched; links are never followed.
pub fn prune_uploads(root: &Path, max_age: Duration, now: SystemTime) -> std::io::Result<u64> {
    let dir = uploads_dir(root)?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut kept = 0u64;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !meta.is_dir() || name.len() != 32 || !name.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .unwrap_or_default();
        if age > max_age {
            let _ = std::fs::remove_dir_all(entry.path());
            continue;
        }
        for file in std::fs::read_dir(entry.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(m) = std::fs::symlink_metadata(file.path()) {
                kept = kept.saturating_add(m.len());
            }
        }
    }
    Ok(kept)
}

/// Remove every project's uploads older than [`UPLOAD_MAX_AGE`]: run once
/// at app start, in the background (an upload also prunes its own project).
/// One project at a time on the blocking pool; failures are logged only.
/// Returns how many projects were swept.
pub async fn sweep_all(db: &crate::db::Db) -> usize {
    let paths: Vec<String> = match sqlx::query_scalar("SELECT path FROM projects")
        .fetch_all(db)
        .await
    {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(event = "upload_sweep_failed", error = %e);
            return 0;
        }
    };
    let mut swept = 0;
    for path in paths.into_iter().filter(|p| !p.trim().is_empty()) {
        let root = PathBuf::from(path);
        let done = tokio::task::spawn_blocking(move || {
            prune_uploads(&root, UPLOAD_MAX_AGE, SystemTime::now())
        })
        .await;
        match done {
            Ok(Ok(_)) => swept += 1,
            Ok(Err(e)) => tracing::debug!(event = "upload_sweep_project_failed", error = %e),
            Err(e) => tracing::debug!(event = "upload_sweep_project_failed", error = %e),
        }
    }
    swept
}

/// Prune, check the project quota, then write: what `run_upload_file` does
/// on the blocking pool.
pub fn store_upload(
    root: &Path,
    name: &str,
    bytes: &[u8],
    now: SystemTime,
) -> Result<PathBuf, UploadError> {
    let held = prune_uploads(root, UPLOAD_MAX_AGE, now).map_err(|e| {
        tracing::debug!(event = "remote_upload_prune_failed", error = %e);
        FAILED
    })?;
    if held.saturating_add(bytes.len() as u64) > PROJECT_QUOTA_BYTES {
        return Err(QUOTA);
    }
    write_upload(root, name, bytes).map_err(|e| {
        tracing::debug!(event = "remote_upload_failed", error = %e);
        FAILED
    })
}

/// Write `bytes` as `<root>/.devdy/uploads/<random>/<name>`; returns the path.
pub fn write_upload(root: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let dir = uploads_dir(root)?.join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&dir)?;
    // Created by a race between the check and here: still refused.
    if is_link(&root.join(".devdy")) || is_link(&root.join(".devdy").join("uploads")) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "linked uploads dir",
        ));
    }
    let path = dir.join(name);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    f.write_all(bytes)?;
    Ok(path)
}

/// The project root a file for `run_id` / `project_id` goes under.
async fn upload_root(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<PathBuf, RejectReason> {
    let path: Option<String> = if let Some(run_id) =
        cmd.run_id.as_deref().filter(|r| !r.trim().is_empty())
    {
        if !ctx.may_touch(run_id).await {
            return Err(RejectReason::NotFound);
        }
        sqlx::query_scalar(
            "SELECT p.path FROM runs r JOIN projects p ON p.id = r.project_id WHERE r.id = ?",
        )
        .bind(run_id)
        .fetch_optional(&ctx.db)
        .await
        .ok()
        .flatten()
    } else if let Some(project_id) = cmd.project_id.as_deref().filter(|p| !p.trim().is_empty()) {
        sqlx::query_scalar("SELECT path FROM projects WHERE id = ?")
            .bind(project_id)
            .fetch_optional(&ctx.db)
            .await
            .ok()
            .flatten()
    } else {
        return Err(RejectReason::Malformed);
    };
    path.filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .ok_or(RejectReason::NotFound)
}

async fn upload(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<String, UploadError> {
    if !ctx.multi_run {
        return Err(RejectReason::NotAllowed.into());
    }
    let name =
        safe_file_name(cmd.file_name.as_deref().unwrap_or("")).ok_or(RejectReason::Malformed)?;
    let bytes = decode_upload(cmd.data_base64.as_deref().unwrap_or(""))?;
    let root = upload_root(ctx, cmd).await?;
    // Uploads must not show up in the project's `git status`.
    crate::worktrees::ensure_devdy_excluded(&root).await;
    let path =
        tokio::task::spawn_blocking(move || store_upload(&root, &name, &bytes, SystemTime::now()))
            .await
            .map_err(|_| FAILED)??;
    Ok(path.to_string_lossy().into_owned())
}

/// Handle `run_upload_file` (already allow-listed and rate-limited). A re-send
/// of the same `client_msg_id` gets the first upload's path back.
pub async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let action = "run_upload_file";
    let key = cmd
        .client_msg_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .map(|id| format!("upload:{id}"));
    if let Some(key) = &key {
        if message_claim_as(ctx, cmd, key, ClaimResult::Item).await
            != crate::remote::command::MessageClaim::Fresh
        {
            return;
        }
    }
    let result = upload(ctx, cmd).await;
    if let Some(key) = &key {
        let mut idem = ctx.idem.lock().await;
        match &result {
            Ok(path) => idem.finish_message_with(key, Some(path)),
            Err(_) => idem.finish_message(key, false),
        }
    }
    let run_id = cmd.run_id.as_deref();
    match result {
        Ok(path) => {
            accept(ctx, action, run_id, None).await;
            command_ack_item(ctx, cmd, Some(path)).await;
        }
        Err(e) => {
            reject(ctx, action, run_id, e.reason).await;
            command_ack(ctx, cmd, false, Some(e.code)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_reduced_to_a_plain_file_name() {
        assert_eq!(safe_file_name("report.pdf").as_deref(), Some("report.pdf"));
        assert_eq!(
            safe_file_name("../../etc/passwd").as_deref(),
            Some("passwd")
        );
        assert_eq!(
            safe_file_name("C:\\Users\\me\\notes.txt").as_deref(),
            Some("notes.txt")
        );
        assert_eq!(safe_file_name(".env").as_deref(), Some("env"));
        assert_eq!(safe_file_name("a\u{0}b\nc.txt").as_deref(), Some("abc.txt"));
        for bad in ["", "..", "/", "...", "  ", "dir/"] {
            assert_eq!(safe_file_name(bad), None, "{bad:?}");
        }
        assert_eq!(
            safe_file_name(&"x".repeat(500)).unwrap().chars().count(),
            MAX_NAME_CHARS
        );
    }

    #[test]
    fn uploads_are_bounded_and_base64() {
        assert_eq!(decode_upload("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_upload("not base64!"), Err(RejectReason::Malformed));
        let big = "A".repeat(MAX_UPLOAD_BYTES / 3 * 4 + 12);
        assert_eq!(decode_upload(&big), Err(RejectReason::Malformed));
    }

    #[test]
    fn the_biggest_upload_fits_one_websocket_message_with_margin() {
        let wire = wire_bytes(MAX_UPLOAD_BYTES);
        // The Host and relay limit, with at least a quarter to spare…
        assert!(
            wire * 4 <= crate::remote::MAX_WS_MESSAGE_BYTES * 3,
            "{wire}"
        );
        // …and inside tungstenite's 16 MiB default frame (an older Host).
        assert!(wire < 16 * 1024 * 1024, "{wire}");
        // The old 10 MiB limit did not fit that default frame.
        assert!(wire_bytes(10 * 1024 * 1024) > 16 * 1024 * 1024);
        // The Host's limit is the relay's default, and is what it dials with.
        let relay = include_str!("../../../relay/src/config.rs");
        assert!(relay.contains("\"RELAY_MAX_MESSAGE_BYTES\", 32 * 1024 * 1024"));
        assert_eq!(crate::remote::MAX_WS_MESSAGE_BYTES, 32 * 1024 * 1024);
        let c = crate::remote::ws_config();
        assert_eq!(
            (c.max_message_size, c.max_frame_size),
            (Some(32 << 20), Some(32 << 20))
        );
    }

    fn scratch() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "devdy-upload-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn old_uploads_are_pruned_and_the_project_quota_holds() {
        let root = scratch();
        let a = write_upload(&root, "a.txt", &[1u8; 1000]).unwrap();
        let b = write_upload(&root, "b.txt", &[1u8; 500]).unwrap();
        // Something that is not one of ours is left alone.
        std::fs::create_dir_all(root.join(".devdy/uploads/keep-me")).unwrap();
        let now = SystemTime::now();
        assert_eq!(prune_uploads(&root, UPLOAD_MAX_AGE, now).unwrap(), 1500);
        // Eight days on, both are gone.
        let later = now + Duration::from_secs(8 * 24 * 60 * 60);
        assert_eq!(prune_uploads(&root, UPLOAD_MAX_AGE, later).unwrap(), 0);
        assert!(!a.exists() && !b.exists());
        assert!(root.join(".devdy/uploads/keep-me").exists());
        // The quota counts what is kept plus the new file.
        let held = write_upload(&root, "big.bin", &[0u8; 4096]).unwrap();
        assert!(held.exists());
        assert_eq!(prune_uploads(&root, UPLOAD_MAX_AGE, now).unwrap(), 4096);
        assert!(store_upload(&root, "ok.txt", b"x", now).is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_full_project_refuses_with_the_quota_code() {
        let root = scratch();
        let dir = root
            .join(".devdy/uploads")
            .join(uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        // A sparse file standing in for 200 MiB of uploads.
        std::fs::File::create(dir.join("huge.bin"))
            .unwrap()
            .set_len(PROJECT_QUOTA_BYTES)
            .unwrap();
        assert_eq!(
            store_upload(&root, "one-more.txt", b"x", SystemTime::now()),
            Err(QUOTA)
        );
        assert_eq!(QUOTA.code, "upload_quota");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Back-date an upload folder by `days`.
    fn age(dir: &Path, days: u64) {
        let when = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
        std::fs::File::open(dir)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    #[tokio::test]
    async fn the_startup_sweep_removes_old_uploads_in_every_project() {
        let db = crate::slack_threads::tests::memory_db().await;
        let (a, b) = (scratch(), scratch());
        for (id, root) in [("pa", &a), ("pb", &b)] {
            sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES (?, ?, ?, 'c')")
                .bind(id)
                .bind(id)
                .bind(root.to_string_lossy().to_string())
                .execute(&db)
                .await
                .unwrap();
        }
        let old_a = write_upload(&a, "old.txt", b"x").unwrap();
        let old_b = write_upload(&b, "old.txt", b"x").unwrap();
        let fresh = write_upload(&b, "fresh.txt", b"x").unwrap();
        age(old_a.parent().unwrap(), 8);
        age(old_b.parent().unwrap(), 30);
        // A project whose folder is gone is skipped, not an error.
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('pc', 'pc', '/nonexistent-devdy-sweep', 'c')")
            .execute(&db)
            .await
            .unwrap();
        assert!(sweep_all(&db).await >= 3);
        assert!(!old_a.exists() && !old_b.exists());
        assert!(fresh.exists(), "a recent upload stays");
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_uploads_dir_is_never_written_through() {
        let root = scratch();
        let outside = scratch();
        std::os::unix::fs::symlink(&outside, root.join(".devdy")).unwrap();
        assert!(write_upload(&root, "x.txt", b"x").is_err());
        assert_eq!(
            store_upload(&root, "x.txt", b"x", SystemTime::now()),
            Err(FAILED)
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn a_file_lands_in_its_own_uploads_dir_and_never_overwrites() {
        let root = std::env::temp_dir().join(format!(
            "devdy-upload-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let a = write_upload(&root, "notes.txt", b"one").unwrap();
        let b = write_upload(&root, "notes.txt", b"two").unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with(root.join(".devdy").join("uploads")));
        assert_eq!(std::fs::read(&a).unwrap(), b"one");
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&root);
    }
}
