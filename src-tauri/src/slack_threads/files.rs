//! Thread file downloads (through the service's [`Downloader`]) and the shared,
//! token-less avatar cache.

use super::discord::api::cdn_get;
use super::provider::Provider;
use super::store::{self, avatar_rel_path};
use super::SlackCtx;
use async_trait::async_trait;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub const MAX_FILE_BYTES: i64 = 100 * 1024 * 1024;
pub const MAX_THREAD_BYTES: i64 = 500 * 1024 * 1024;
const MAX_AVATAR_BYTES: usize = 5 * 1024 * 1024;
const PARALLEL_DOWNLOADS: usize = 3;

/// File metadata from a message's `files[]`.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteFile {
    pub slack_file_id: String,
    pub message_ts: String,
    pub name: String,
    pub title: Option<String>,
    pub mime: Option<String>,
    pub filetype: Option<String>,
    pub size: i64,
    pub remote_updated: Option<i64>,
    pub permalink: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub mode: Option<String>,
    /// `url_private_download`, else `url_private`.
    pub url: Option<String>,
}

/// How a service's files are requested: allowed hosts, credentials, timeouts.
#[async_trait]
pub trait Downloader: Send + Sync {
    /// `Err(reason)` when `url` is not on one of the service's file hosts.
    fn check_host(&self, url: &str) -> Result<(), &'static str>;
    /// Start the download. Must refuse the hosts `check_host` refuses,
    /// redirects included.
    async fn get(&self, url: &str) -> Result<reqwest::Response, String>;
    /// Max wait for the next chunk of the body.
    fn idle_timeout(&self) -> Duration;
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|x| !x.is_empty())
        .map(str::to_string)
}

pub fn parse_remote_file(v: &Value, message_ts: &str) -> Option<RemoteFile> {
    let id = s(v, "id")?;
    let name = s(v, "name")
        .or_else(|| s(v, "title"))
        .unwrap_or_else(|| id.clone());
    Some(RemoteFile {
        message_ts: message_ts.to_string(),
        title: s(v, "title"),
        mime: s(v, "mimetype"),
        filetype: s(v, "filetype"),
        size: v.get("size").and_then(Value::as_i64).unwrap_or(0),
        remote_updated: v
            .get("updated")
            .and_then(Value::as_i64)
            .filter(|x| *x > 0)
            .or_else(|| v.get("created").and_then(Value::as_i64)),
        permalink: s(v, "permalink"),
        width: v.get("original_w").and_then(Value::as_i64),
        height: v.get("original_h").and_then(Value::as_i64),
        mode: s(v, "mode"),
        url: s(v, "url_private_download").or_else(|| s(v, "url_private")),
        slack_file_id: id,
        name,
    })
}

/// Relative dir of one Slack file: `slack-threads/<id>/files/<slack_file_id>`;
/// `None` unless both ids are safe to join into a path.
pub fn file_dir_rel(thread_id: &str, slack_file_id: &str) -> Option<String> {
    (store::is_safe_id(thread_id) && is_safe_file_id(slack_file_id)).then(|| {
        format!(
            "{}/{}/files/{}",
            store::THREADS_DIR,
            thread_id,
            slack_file_id
        )
    })
}

/// Remove a file's on-disk dir (`files/<slack_file_id>/`), if any.
pub fn remove_file_dir(app_data: &Path, thread_id: &str, slack_file_id: &str) {
    if let Some(rel) = file_dir_rel(thread_id, slack_file_id) {
        let dir = app_data.join(rel);
        if dir.exists() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Flat, filesystem-safe file name (each Slack file has its own dir, so no
/// uniqueness is needed): unsafe chars → `_`, no leading dots, ≤ 100 chars
/// (extension kept), never empty.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    cleaned = cleaned.trim_start_matches('.').to_string();
    if cleaned.chars().count() > 100 {
        let (stem, ext) = match cleaned.rfind('.') {
            Some(i) if i > 0 => (&cleaned[..i], &cleaned[i..]),
            _ => (cleaned.as_str(), ""),
        };
        let stem: String = stem.chars().take(90).collect();
        cleaned = format!("{}{}", stem, ext.chars().take(10).collect::<String>());
    }
    if cleaned.is_empty() {
        "file".to_string()
    } else {
        cleaned
    }
}

/// Slack file ids are `F…`; anything else is not joined into a path.
pub fn is_safe_file_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Plan {
    Keep,
    Download,
    Mark {
        status: &'static str,
        error: Option<String>,
    },
}

#[derive(Debug)]
enum DlError {
    /// 403/404 or another failure (`files_partial`).
    Failed(String),
    /// An HTML page instead of the file (`files_scope`).
    NoAccess,
    TooLarge,
    /// The thread was deleted meanwhile; nothing was kept on disk.
    Cancelled,
}

/// Lets a download know whether its thread still exists.
#[derive(Clone)]
struct Guard {
    db: crate::db::Db,
    thread_id: String,
    cancelled: Arc<AtomicBool>,
}

impl Guard {
    /// False once the thread is gone (checked in the DB, then remembered).
    async fn alive(&self) -> bool {
        if self.cancelled.load(Ordering::SeqCst) {
            return false;
        }
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM slack_threads WHERE id = ?")
            .bind(&self.thread_id)
            .fetch_one(&self.db)
            .await
            .unwrap_or(1);
        if n == 0 {
            self.cancelled.store(true, Ordering::SeqCst);
        }
        n > 0
    }
}

/// Download one file into `dir/<name>` (via `.part`), replacing anything else
/// in that dir. Returns the bytes written. The body is read chunk by chunk with
/// an idle timeout (no overall 30 s limit), and nothing is written once the
/// thread is gone.
async fn download_one(
    downloader: &dyn Downloader,
    url: &str,
    dir: &Path,
    file_name: &str,
    html_expected: bool,
    guard: &Guard,
) -> Result<i64, DlError> {
    let mut resp = downloader.get(url).await.map_err(DlError::Failed)?;
    let status = resp.status();
    if !status.is_success() {
        return Err(DlError::Failed(format!("HTTP {}", status.as_u16())));
    }
    let is_html = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/html"));
    if is_html && !html_expected {
        return Err(DlError::NoAccess);
    }
    if !guard.alive().await {
        return Err(DlError::Cancelled);
    }
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| DlError::Failed(e.to_string()))?;
    let part = dir.join(format!("{file_name}.part"));
    let result = async {
        let mut f = tokio::fs::File::create(&part)
            .await
            .map_err(|e| DlError::Failed(e.to_string()))?;
        let mut written: i64 = 0;
        let idle = downloader.idle_timeout();
        loop {
            if guard.cancelled.load(Ordering::SeqCst) {
                return Err(DlError::Cancelled);
            }
            let chunk = tokio::time::timeout(idle, resp.chunk())
                .await
                .map_err(|_| DlError::Failed("download stalled".into()))?
                .map_err(|_| DlError::Failed("download interrupted".into()))?;
            let Some(chunk) = chunk else { break };
            written += chunk.len() as i64;
            if written > MAX_FILE_BYTES {
                return Err(DlError::TooLarge);
            }
            f.write_all(&chunk)
                .await
                .map_err(|e| DlError::Failed(e.to_string()))?;
        }
        f.flush()
            .await
            .map_err(|e| DlError::Failed(e.to_string()))?;
        Ok(written)
    }
    .await;
    let written = match result {
        Ok(n) => n,
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(e);
        }
    };
    if !guard.alive().await {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(DlError::Cancelled);
    }
    let final_path = dir.join(file_name);
    tokio::fs::rename(&part, &final_path)
        .await
        .map_err(|e| DlError::Failed(e.to_string()))?;
    // Drop older versions with another name.
    if let Ok(mut rd) = tokio::fs::read_dir(dir).await {
        while let Ok(Some(entry)) = rd.next_entry().await {
            if entry.file_name().to_string_lossy() != file_name {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }
    Ok(written)
}

/// Outcome of a file sync.
#[derive(Debug, Default)]
pub struct FileSync {
    pub warnings: Vec<&'static str>,
    /// The thread disappeared mid-way.
    pub deleted: bool,
}

/// Bring `slack_files` of a thread in line with `remote` (rows already
/// upserted): download what is missing/changed (3 at a time), mark what can't
/// be downloaded. `files_ok = false` when the token lacks `files:read`.
pub async fn sync_files(
    ctx: &SlackCtx,
    downloader: &Arc<dyn Downloader>,
    thread_id: &str,
    remote: &[RemoteFile],
    files_ok: bool,
    progress: &(dyn Fn(usize, usize) + Send + Sync),
) -> Result<FileSync, sqlx::Error> {
    // Guard is NOT held for the duration of the function: downloads can take
    // minutes and holding it would block device sync for that whole time.
    // Instead each DB-write section acquires its own short-lived guard below.
    let mut out = FileSync::default();
    let warn = |w: &'static str, out: &mut FileSync| {
        if !out.warnings.contains(&w) {
            out.warnings.push(w);
        }
    };
    if !files_ok && !remote.is_empty() {
        warn("files_scope", &mut out);
    }

    // Decide per file, in message order (the 500 MB budget is cumulative).
    // Guard covers the planning reads so they form a consistent snapshot.
    let _sync = crate::sync_freeze::shared_wait().await;
    let mut budget: i64 = 0;
    let mut plans: Vec<(&RemoteFile, Plan)> = Vec::new();
    for f in remote {
        let row: Option<(String, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT download_status, remote_updated, file_path FROM slack_files \
             WHERE thread_id = ? AND slack_file_id = ?",
        )
        .bind(thread_id)
        .bind(&f.slack_file_id)
        .fetch_optional(&ctx.db)
        .await?;
        let unavailable_mode = matches!(
            f.mode.as_deref(),
            Some("tombstone") | Some("hidden_by_limit") | Some("external")
        );
        let plan = if unavailable_mode
            || f.url.is_none()
            || !files_ok
            || file_dir_rel(thread_id, &f.slack_file_id).is_none()
        {
            Plan::Mark {
                status: "unavailable",
                error: None,
            }
        } else if f.size > MAX_FILE_BYTES || budget + f.size > MAX_THREAD_BYTES {
            Plan::Mark {
                status: "too_large",
                error: None,
            }
        } else {
            budget += f.size;
            let up_to_date = row.as_ref().is_some_and(|(status, updated, path)| {
                status == "done"
                    && *updated == f.remote_updated
                    && path.as_ref().is_some_and(|p| {
                        std::fs::metadata(ctx.app_data.join(p))
                            .is_ok_and(|m| m.is_file() && m.len() as i64 == f.size)
                    })
            });
            if up_to_date {
                Plan::Keep
            } else if let Err(reason) = downloader.check_host(f.url.as_deref().unwrap_or("")) {
                Plan::Mark {
                    status: "unavailable",
                    error: Some(reason.into()),
                }
            } else {
                Plan::Download
            }
        };
        plans.push((f, plan));
    }
    // Planning reads done; drop the guard before the mark-writes block so that
    // the guard duration does not span the network downloads that follow.
    drop(_sync);

    // Mark unavailable / too-large files. Guard covers these DB writes.
    // No remote_updated re-check here: Mark plans are determined solely by the
    // remote file's current properties (mode, size, url) rather than by DB row
    // state, so they remain valid even if device sync updated the row in the gap.
    {
        let _sync = crate::sync_freeze::shared_wait().await;
        for (f, plan) in &plans {
            if let Plan::Mark { status, error } = plan {
                let r = sqlx::query(
                    "UPDATE slack_files SET download_status = ?, download_error = ?, file_path = NULL \
                     WHERE thread_id = ? AND slack_file_id = ?",
                )
                .bind(status)
                .bind(error)
                .bind(thread_id)
                .bind(&f.slack_file_id)
                .execute(&ctx.db)
                .await?;
                if r.rows_affected() == 0 && !thread_exists(ctx, thread_id).await? {
                    out.deleted = true;
                    return Ok(out);
                }
                // A copy downloaded earlier is no longer valid.
                remove_file_dir(&ctx.app_data, thread_id, &f.slack_file_id);
            }
        }
    } // guard dropped here — downloads begin without holding it

    let todo: Vec<&RemoteFile> = plans
        .iter()
        .filter(|(_, p)| *p == Plan::Download)
        .map(|(f, _)| *f)
        .collect();
    let total = todo.len();
    progress(0, total);
    let sem = Arc::new(tokio::sync::Semaphore::new(PARALLEL_DOWNLOADS));
    let guard = Guard {
        db: ctx.db.clone(),
        thread_id: thread_id.to_string(),
        cancelled: Arc::new(AtomicBool::new(false)),
    };
    let mut set = tokio::task::JoinSet::new();
    for f in todo {
        let (downloader, sem, f, guard) =
            (downloader.clone(), sem.clone(), f.clone(), guard.clone());
        // Planned downloads always have a safe dir (checked above).
        let Some(rel_dir) = file_dir_rel(thread_id, &f.slack_file_id) else {
            continue;
        };
        let dir: PathBuf = ctx.app_data.join(&rel_dir);
        set.spawn(async move {
            let _permit = sem.acquire_owned().await;
            if guard.cancelled.load(Ordering::SeqCst) {
                return (f, String::new(), Err(DlError::Cancelled));
            }
            let name = safe_file_name(&f.name);
            let html = f.filetype.as_deref() == Some("html")
                || f.mime
                    .as_deref()
                    .is_some_and(|m| m.starts_with("text/html"));
            let url = f.url.clone().unwrap_or_default();
            let r = download_one(downloader.as_ref(), &url, &dir, &name, html, &guard).await;
            (f, format!("{rel_dir}/{name}"), r)
        });
    }
    let mut done = 0;
    while let Some(joined) = set.join_next().await {
        let Ok((f, rel, r)) = joined else { continue };
        let (status, error, path): (&str, Option<String>, Option<String>) = match r {
            Ok(_) => ("done", None, Some(rel)),
            Err(DlError::NoAccess) => {
                warn("files_scope", &mut out);
                (
                    "error",
                    Some("no access to file (files:read?)".into()),
                    None,
                )
            }
            Err(DlError::TooLarge) => ("too_large", None, None),
            Err(DlError::Cancelled) => {
                guard.cancelled.store(true, Ordering::SeqCst);
                continue;
            }
            Err(DlError::Failed(e)) => {
                warn("files_partial", &mut out);
                ("error", Some(e), None)
            }
        };
        // Guard for the per-file DB write; dropped at the end of this block
        // so the next download result can be fetched before re-acquiring.
        {
            let _sync = crate::sync_freeze::shared_wait().await;
            // Re-validate: check that remote_updated hasn't changed since
            // planning (device sync could have updated the file reference or
            // completed the download in the gap, making this result stale).
            // Skip if the row is gone, the file version changed, or another
            // device already marked it done (don't overwrite with an error).
            let current: Option<(Option<i64>, String)> = sqlx::query_as(
                "SELECT remote_updated, download_status FROM slack_files \
                 WHERE thread_id = ? AND slack_file_id = ?",
            )
            .bind(thread_id)
            .bind(&f.slack_file_id)
            .fetch_optional(&ctx.db)
            .await
            .ok()
            .flatten();
            match &current {
                Some((val, cur_status)) if *val == f.remote_updated && cur_status != "done" => {}
                _ => continue, // row gone, file version changed, or already done by sync
            }
            let res = sqlx::query(
                "UPDATE slack_files SET download_status = ?, download_error = ?, file_path = ? \
                 WHERE thread_id = ? AND slack_file_id = ?",
            )
            .bind(status)
            .bind(error)
            .bind(path)
            .bind(thread_id)
            .bind(&f.slack_file_id)
            .execute(&ctx.db)
            .await?;
            if res.rows_affected() == 0 && !thread_exists(ctx, thread_id).await? {
                guard.cancelled.store(true, Ordering::SeqCst);
                break;
            }
        }
        done += 1;
        progress(done, total);
    }
    if guard.cancelled.load(Ordering::SeqCst) {
        // Let every download task stop before the caller removes the thread
        // dir, so none can re-create it afterwards.
        set.abort_all();
        while set.join_next().await.is_some() {}
        out.deleted = true;
    }
    Ok(out)
}

async fn thread_exists(ctx: &SlackCtx, id: &str) -> Result<bool, sqlx::Error> {
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM slack_threads WHERE id = ?")
        .bind(id)
        .fetch_one(&ctx.db)
        .await?;
    Ok(n > 0)
}

/// Cache an avatar (no token) under `slack-cache/avatars/…`; returns its
/// relative path, or `None` when it can't be fetched (the UI shows initials).
pub async fn ensure_avatar(
    ctx: &SlackCtx,
    provider: Provider,
    team_id: &str,
    owner_id: &str,
    url: &str,
) -> Option<String> {
    let rel = avatar_rel_path(team_id, owner_id, url)?;
    let path = ctx.app_data.join(&rel);
    if path.is_file() {
        return Some(rel);
    }
    let resp = match provider {
        Provider::Slack => {
            if !ctx.http.public_allowed(url) {
                return None;
            }
            ctx.public_http.get(url).send().await.ok()?
        }
        Provider::Discord => cdn_get(&ctx.discord.http, &ctx.discord.cdn, url)
            .await
            .ok()?,
    };
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return None;
    }
    let dir = path.parent()?;
    tokio::fs::create_dir_all(dir).await.ok()?;
    let part = path.with_extension("part");
    tokio::fs::write(&part, &bytes).await.ok()?;
    tokio::fs::rename(&part, &path).await.ok()?;
    Some(rel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_file_parsing() {
        let v = serde_json::json!({
            "id": "F1", "name": "shot one.png", "title": "Shot", "mimetype": "image/png",
            "filetype": "png", "size": 12, "created": 100, "updated": 0,
            "permalink": "https://malme.slack.com/files/U1/F1/shot",
            "url_private": "https://files.slack.com/files-pri/T1-F1/shot.png",
            "url_private_download": "https://files.slack.com/files-pri/T1-F1/download/shot.png",
            "original_w": 800, "original_h": 600
        });
        let f = parse_remote_file(&v, "1.2").unwrap();
        assert_eq!(f.slack_file_id, "F1");
        assert_eq!(f.remote_updated, Some(100));
        assert_eq!(
            f.url.as_deref(),
            Some("https://files.slack.com/files-pri/T1-F1/download/shot.png")
        );
        assert_eq!((f.width, f.height), (Some(800), Some(600)));
        assert!(parse_remote_file(&serde_json::json!({"name": "x"}), "1").is_none());
        assert!(is_safe_file_id("F0ABC"));
        assert!(!is_safe_file_id("../F1"));
        assert_eq!(
            file_dir_rel("t1", "F1").as_deref(),
            Some("slack-threads/t1/files/F1")
        );
        assert_eq!(file_dir_rel("../t1", "F1"), None);
        assert_eq!(safe_file_name("a/b/shot one.png"), "shot_one.png");
        assert_eq!(safe_file_name("..\\..\\x.txt"), "x.txt");
        assert_eq!(safe_file_name("..."), "file");
        let long = format!("{}.pdf", "x".repeat(200));
        assert_eq!(safe_file_name(&long), format!("{}.pdf", "x".repeat(90)));
        assert_eq!(file_dir_rel("t1", "F/1"), None);
    }
}
