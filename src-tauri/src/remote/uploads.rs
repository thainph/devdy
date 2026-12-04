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
//! [`MAX_UPLOAD_BYTES`] per command (on the 30/min command budget), the name
//! reduced to a plain file name, written with `create_new` into a fresh
//! directory — never over an existing file, never outside the uploads dir.
//! The bytes are never logged; failures put a short code on the wire.

use std::path::{Path, PathBuf};

use base64::Engine;

use crate::remote::command::RejectReason;
use crate::remote::handler::{accept, command_ack, command_ack_item, message_claim_as, reject, ClaimResult, HandlerCtx};
use crate::remote::protocol::CmdPayload;

/// Biggest file a Controller may upload (the web composer's own limit).
pub const MAX_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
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

/// Write `bytes` as `<root>/.devdy/uploads/<random>/<name>`; returns the path.
pub fn write_upload(root: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let dir = root
        .join(".devdy")
        .join("uploads")
        .join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    f.write_all(bytes)?;
    Ok(path)
}

/// The project root a file for `run_id` / `project_id` goes under.
async fn upload_root(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<PathBuf, RejectReason> {
    let path: Option<String> = if let Some(run_id) = cmd.run_id.as_deref().filter(|r| !r.trim().is_empty()) {
        if !ctx.may_touch(run_id).await {
            return Err(RejectReason::NotFound);
        }
        sqlx::query_scalar("SELECT p.path FROM runs r JOIN projects p ON p.id = r.project_id WHERE r.id = ?")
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

async fn upload(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<String, RejectReason> {
    if !ctx.multi_run {
        return Err(RejectReason::NotAllowed);
    }
    let name = safe_file_name(cmd.file_name.as_deref().unwrap_or("")).ok_or(RejectReason::Malformed)?;
    let bytes = decode_upload(cmd.data_base64.as_deref().unwrap_or(""))?;
    let root = upload_root(ctx, cmd).await?;
    let path = tokio::task::spawn_blocking(move || write_upload(&root, &name, &bytes))
        .await
        .map_err(|_| RejectReason::ActionFailed)?
        .map_err(|e| {
            tracing::debug!(event = "remote_upload_failed", error = %e);
            RejectReason::ActionFailed
        })?;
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
        Err(reason) => {
            reject(ctx, action, run_id, reason).await;
            command_ack(ctx, cmd, false, Some(reason.as_str())).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_reduced_to_a_plain_file_name() {
        assert_eq!(safe_file_name("report.pdf").as_deref(), Some("report.pdf"));
        assert_eq!(safe_file_name("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(safe_file_name("C:\\Users\\me\\notes.txt").as_deref(), Some("notes.txt"));
        assert_eq!(safe_file_name(".env").as_deref(), Some("env"));
        assert_eq!(safe_file_name("a\u{0}b\nc.txt").as_deref(), Some("abc.txt"));
        for bad in ["", "..", "/", "...", "  ", "dir/"] {
            assert_eq!(safe_file_name(bad), None, "{bad:?}");
        }
        assert_eq!(safe_file_name(&"x".repeat(500)).unwrap().chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn uploads_are_bounded_and_base64() {
        assert_eq!(decode_upload("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_upload("not base64!"), Err(RejectReason::Malformed));
        let big = "A".repeat(MAX_UPLOAD_BYTES / 3 * 4 + 12);
        assert_eq!(decode_upload(&big), Err(RejectReason::Malformed));
    }

    #[test]
    fn a_file_lands_in_its_own_uploads_dir_and_never_overwrites() {
        let root = std::env::temp_dir().join(format!("devdy-upload-test-{}", uuid::Uuid::new_v4().simple()));
        let a = write_upload(&root, "notes.txt", b"one").unwrap();
        let b = write_upload(&root, "notes.txt", b"two").unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with(root.join(".devdy").join("uploads")));
        assert_eq!(std::fs::read(&a).unwrap(), b"one");
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&root);
    }
}
