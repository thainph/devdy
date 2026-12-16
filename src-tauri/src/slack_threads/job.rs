//! One fetch + translate job for a thread (SRS §6, §7.3, §8):
//! `pending → fetching → translating → ready | error`.
//!
//! Every DB write checks `rows_affected`: a thread deleted mid-way stops the
//! job (and its dir is removed again in case a download re-created it).

use super::fetched::{ts_key, FetchedThread, FetchedUser, LateSteps, StoredMessage};
use super::files::{self, RemoteFile};
use super::link::ThreadLink;
use super::mrkdwn::{self, Names, TextMessage};
use super::provider::Provider;
use super::store::{self, default_title};
use super::translate::{run_translation, MsgInput, MsgOutcome, MsgResult, Stop, TranslateSink};
use super::{discord, run_links, slack_fetch, CodedError, SlackCtx, SlackThreadProgress};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// Max messages kept per thread (`truncated` warning beyond).
pub const MAX_MESSAGES: usize = 1000;
const TITLE_MAX_CHARS: usize = 120;
const USER_CACHE_MAX_AGE_DAYS: i64 = 7;

/// How a job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobEnd {
    /// The row is gone (deleted, or merged into another row).
    Deleted,
    /// This row was a duplicate and was merged into `0`, which should run.
    MergedInto(String),
    Finished {
        ready: bool,
        title: String,
        provider: Provider,
    },
}

/// How a job differs from "fetch, then translate if the setting says so".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobMode {
    /// Work on the stored messages; no request to Slack / Discord.
    pub translate_only: bool,
    /// Translate even if auto-translate is off.
    pub force_translate: bool,
}

impl JobMode {
    /// One job that does what both ask for.
    pub fn and(self, other: JobMode) -> JobMode {
        JobMode {
            translate_only: self.translate_only && other.translate_only,
            force_translate: self.force_translate || other.force_translate,
        }
    }
}

/// Whether a fetched `provider` thread is translated without being asked.
async fn auto_translate(db: &crate::db::Db, provider: Provider) -> bool {
    let (key, default) = match provider {
        Provider::Slack => ("slackAutoTranslate", true),
        Provider::Discord => ("discordAutoTranslate", false),
    };
    match crate::remote::get_setting(db, key).await {
        Some(v) => v.trim() == "true",
        None => default,
    }
}

pub(super) enum Fail {
    Deleted,
    Merged(String),
    Error(CodedError),
}

impl From<CodedError> for Fail {
    fn from(e: CodedError) -> Self {
        Fail::Error(e)
    }
}

impl From<sqlx::Error> for Fail {
    fn from(e: sqlx::Error) -> Self {
        Fail::Error(store::internal(e))
    }
}

pub(super) fn coded(code: &str, detail: impl Into<String>) -> Fail {
    Fail::Error(CodedError::new(code, detail))
}

fn sha256_hex(s: &str) -> String {
    hex::encode(Sha256::digest(s.as_bytes()))
}

/// `(ts, user_id, bot_id, author_name, text_raw, text_vi)`
type MessageTextRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
);

/// Which of two rows of the same thread is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MergeRule {
    /// The most recently updated one (SRS §12); only session links move over.
    Newest,
    /// The one that already has messages, else as `Newest`. It also takes the
    /// project and the user-chosen title it lacks.
    WithMessages,
}

pub(super) struct Job<'a> {
    pub(super) ctx: &'a SlackCtx,
    id: String,
    status: &'static str,
    phase: &'static str,
    warnings: BTreeSet<Cow<'static, str>>,
    /// Auto title given by the service (else the first message's first line).
    suggested_title: Option<String>,
    provider: Provider,
    mode: JobMode,
}

/// Run the job for `id` and record its end state.
pub async fn run_job(ctx: &SlackCtx, id: &str, mode: JobMode) -> JobEnd {
    let mut job = Job::new(ctx, id, mode);
    match job.run().await {
        Ok(end) => end,
        Err(Fail::Deleted) => {
            store::remove_thread_dir(&ctx.app_data, id);
            JobEnd::Deleted
        }
        Err(Fail::Merged(other)) => JobEnd::MergedInto(other),
        Err(Fail::Error(e)) => job.fail(e).await,
    }
}

impl<'a> Job<'a> {
    fn new(ctx: &'a SlackCtx, id: &str, mode: JobMode) -> Self {
        Job {
            ctx,
            id: id.to_string(),
            status: "pending",
            phase: "queued",
            warnings: BTreeSet::new(),
            suggested_title: None,
            provider: Provider::Slack,
            mode,
        }
    }
}

impl Job<'_> {
    fn db(&self) -> &crate::db::Db {
        &self.ctx.db
    }

    pub(super) fn progress(&self, done: usize, total: Option<usize>) {
        self.ctx.emit_progress(SlackThreadProgress {
            id: self.id.clone(),
            status: self.status.to_string(),
            phase: self.phase.to_string(),
            done,
            total,
            error_code: None,
            error: None,
        });
    }

    pub(super) fn set_phase(&mut self, phase: &'static str) {
        self.phase = phase;
        self.progress(0, None);
    }

    pub(super) fn warn(&mut self, w: &'static str) {
        self.warnings.insert(w.into());
    }

    fn warnings_json(&self) -> String {
        serde_json::to_string(&self.warnings.iter().collect::<Vec<_>>())
            .unwrap_or_else(|_| "[]".into())
    }

    /// Persist a status transition and notify.
    async fn set_status(&mut self, status: &'static str, phase: &'static str) -> Result<(), Fail> {
        let _sync = crate::sync_freeze::shared_wait().await;
        let r = sqlx::query("UPDATE slack_threads SET fetch_status = ? WHERE id = ?")
            .bind(status)
            .bind(&self.id)
            .execute(self.db())
            .await?;
        if r.rows_affected() == 0 {
            return Err(Fail::Deleted);
        }
        self.status = status;
        self.phase = phase;
        self.ctx.emit_changed(&self.id, "updated");
        self.progress(0, None);
        Ok(())
    }

    async fn title(&self) -> String {
        sqlx::query_scalar("SELECT title FROM slack_threads WHERE id = ?")
            .bind(&self.id)
            .fetch_optional(self.db())
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| default_title(self.provider).to_string())
    }

    /// `Err(Deleted)` once the row is gone, to stop a long fetch early.
    pub(super) async fn check_alive(&self) -> Result<(), Fail> {
        let alive: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM slack_threads WHERE id = ?)")
                .bind(&self.id)
                .fetch_one(self.db())
                .await?;
        alive.then_some(()).ok_or(Fail::Deleted)
    }

    /// Record a fatal error (data kept as is).
    async fn fail(&mut self, e: CodedError) -> JobEnd {
        let _sync = crate::sync_freeze::shared_wait().await;
        let r = sqlx::query(
            "UPDATE slack_threads SET fetch_status = 'error', fetch_error_code = ?, \
             fetch_error = ?, warnings = ? WHERE id = ?",
        )
        .bind(&e.code)
        .bind(&e.detail)
        .bind(self.warnings_json())
        .bind(&self.id)
        .execute(self.db())
        .await;
        if !matches!(r, Ok(ref r) if r.rows_affected() > 0) {
            store::remove_thread_dir(&self.ctx.app_data, &self.id);
            return JobEnd::Deleted;
        }
        tracing::info!(event = "slack_thread_job_failed", id = %self.id, code = %e.code);
        self.status = "error";
        self.ctx.emit_changed(&self.id, "updated");
        self.ctx.emit_progress(SlackThreadProgress {
            id: self.id.clone(),
            status: "error".into(),
            phase: self.phase.to_string(),
            done: 0,
            total: None,
            error_code: Some(e.code.clone()),
            error: Some(e.detail.clone()),
        });
        JobEnd::Finished {
            ready: false,
            title: self.title().await,
            provider: self.provider,
        }
    }

    /// Make this row own `link`'s key. If another row already has it, `rule`
    /// picks the one to keep and the other one is deleted.
    pub(super) async fn ensure_key(
        &mut self,
        link: &ThreadLink,
        rule: MergeRule,
    ) -> Result<(), Fail> {
        let _sync = crate::sync_freeze::shared_wait().await;
        let current: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT channel_id, thread_ts, thread_url FROM slack_threads WHERE id = ?",
        )
        .bind(&self.id)
        .fetch_optional(self.db())
        .await?;
        let Some((ch, ts, url)) = current else {
            return Err(Fail::Deleted);
        };
        if ch.as_deref() == Some(link.channel_id.as_str())
            && ts.as_deref() == Some(link.thread_ts.as_str())
            && url.as_deref() == Some(link.canonical_url.as_str())
        {
            return Ok(());
        }
        if let Some(other) =
            store::find_by_key(self.db(), &link.channel_id, &link.thread_ts, Some(&self.id)).await?
        {
            if self.keeps_other(&other, rule).await? {
                self.merge(&self.id, &other, rule).await?;
                return Err(Fail::Merged(other));
            }
            self.merge(&other, &self.id, rule).await?;
        }
        let r = sqlx::query(
            "UPDATE slack_threads SET channel_id = ?, thread_ts = ?, thread_url = ?, \
             workspace_domain = ? WHERE id = ?",
        )
        .bind(&link.channel_id)
        .bind(&link.thread_ts)
        .bind(&link.canonical_url)
        .bind(&link.host)
        .bind(&self.id)
        .execute(self.db())
        .await?;
        if r.rows_affected() == 0 {
            return Err(Fail::Deleted);
        }
        Ok(())
    }

    async fn keeps_other(&self, other: &str, rule: MergeRule) -> Result<bool, sqlx::Error> {
        if rule == MergeRule::WithMessages {
            let mine = has_messages(self.db(), &self.id).await?;
            let theirs = has_messages(self.db(), other).await?;
            if mine != theirs {
                return Ok(theirs);
            }
        }
        let mine = updated_at(self.db(), &self.id).await?;
        let theirs = updated_at(self.db(), other).await?;
        Ok(keep_other(&mine, &self.id, &theirs, other))
    }

    /// Delete row `from` after handing over to `into` what `rule` says, all or
    /// nothing.
    async fn merge(&self, from: &str, into: &str, rule: MergeRule) -> Result<(), Fail> {
        let mut tx = self.db().begin().await?;
        run_links::move_links(&mut tx, from, into).await?;
        if rule == MergeRule::WithMessages {
            sqlx::query(
                "UPDATE slack_threads AS k SET \
                 project_id = COALESCE(k.project_id, f.project_id), \
                 title = CASE WHEN k.title_custom = 0 AND f.title_custom = 1 \
                   THEN f.title ELSE k.title END, \
                 title_custom = MAX(k.title_custom, f.title_custom), updated_at = ?1 \
                 FROM slack_threads AS f WHERE k.id = ?2 AND f.id = ?3 \
                 AND ((k.project_id IS NULL AND f.project_id IS NOT NULL) \
                   OR (k.title_custom = 0 AND f.title_custom = 1))",
            )
            .bind(chrono::Utc::now().to_rfc3339())
            .bind(into)
            .bind(from)
            .execute(&mut *tx)
            .await?;
        }
        store::delete_rows(&mut tx, from).await?;
        tx.commit().await?;
        store::remove_thread_dir(&self.ctx.app_data, from);
        self.ctx.emit_changed(from, "deleted");
        tracing::info!(event = "slack_thread_merged", from = %from, into = %into);
        Ok(())
    }

    async fn run(&mut self) -> Result<JobEnd, Fail> {
        let row: Option<(Option<String>, i64, String)> =
            sqlx::query_as("SELECT thread_url, legacy, warnings FROM slack_threads WHERE id = ?")
                .bind(&self.id)
                .fetch_optional(self.db())
                .await?;
        let (url, legacy, warnings) = row.ok_or(Fail::Deleted)?;
        let legacy = legacy != 0;
        self.provider = Provider::from_url(url.as_deref());
        if self.mode.translate_only {
            // What the last fetch had to say still holds.
            let kept: Vec<String> = serde_json::from_str(&warnings).unwrap_or_default();
            let kept = kept.into_iter().filter(|w| w != "translate_partial");
            self.warnings = kept.map(Cow::Owned).collect();
            return self.translate().await;
        }
        self.set_status("fetching", "queued").await?;

        let parsed = match url.as_deref().map(super::parse_link) {
            Some(Ok(l)) => l,
            _ if legacy => {
                return Err(coded(
                    "legacy_no_url",
                    "legacy snapshot has no parsable Slack thread_url",
                ))
            }
            Some(Err(e)) => return Err(Fail::Error(e)),
            None => return Err(coded("invalid_link", super::link::INVALID_LINK_MESSAGE)),
        };

        // 1-3. Token, channel, messages. Nothing of the thread's content is
        // written until this returns, so an error keeps the stored messages.
        let (thread, late) = match parsed.discord {
            None => {
                self.ensure_key(&parsed.link, MergeRule::Newest).await?;
                slack_fetch::fetch(self, parsed.link).await?
            }
            // Takes the key itself, once the new data is known to be good.
            Some(link) => discord::fetch::fetch(self, link).await?,
        };
        if thread.truncated {
            self.warn("truncated");
        }
        self.suggested_title = thread.suggested_title.clone();
        let remote_files = self.upsert_messages(&thread, legacy).await?;
        let count = thread.messages.len();
        self.progress(count, Some(count));

        // 4/5/7. Users, mentioned channels, avatars.
        self.set_phase("users");
        self.sync_users(late.as_ref(), &thread).await?;

        // 6. Files.
        self.set_phase("files");
        let ctx = self.ctx;
        let (id, status) = (self.id.clone(), self.status);
        let report = move |done: usize, total: usize| {
            ctx.emit_progress(SlackThreadProgress {
                id: id.clone(),
                status: status.to_string(),
                phase: "files".into(),
                done,
                total: Some(total),
                error_code: None,
                error: None,
            });
        };
        let sync = files::sync_files(
            self.ctx,
            &late.downloader(),
            &self.id,
            &remote_files,
            thread.files_ok,
            &report,
        )
        .await?;
        if sync.deleted {
            return Err(Fail::Deleted);
        }
        for w in sync.warnings {
            self.warn(w);
        }
        self.ctx.emit_changed(&self.id, "updated");

        if !self.mode.force_translate && !auto_translate(self.db(), self.provider).await {
            return self.finish().await;
        }
        self.translate().await
    }

    /// Translate the stored messages that need it and finish the job.
    async fn translate(&mut self) -> Result<JobEnd, Fail> {
        self.set_status("translating", "translate").await?;
        let inputs: Vec<MsgInput> = sqlx::query_as::<_, (String, i64, String)>(
            "SELECT ts, seq, text_raw FROM slack_messages WHERE thread_id = ? \
             AND translate_status IN ('pending', 'error') ORDER BY seq ASC",
        )
        .bind(&self.id)
        .fetch_all(self.db())
        .await?
        .into_iter()
        .map(|(ts, seq, text_raw)| MsgInput { ts, seq, text_raw })
        .collect();
        let mut sink = DbSink { job: self };
        let summary = run_translation(self.ctx.engine.as_ref(), &mut sink, &inputs)
            .await
            .map_err(|Stop| Fail::Deleted)?;
        if summary.all_failed {
            // Originals stay searchable and the title is still derived.
            self.refresh_derived().await?;
            let detail: Option<String> = sqlx::query_scalar(
                "SELECT translate_error FROM slack_messages WHERE thread_id = ? \
                 AND translate_status = 'error' AND translate_error IS NOT NULL LIMIT 1",
            )
            .bind(&self.id)
            .fetch_optional(self.db())
            .await?
            .flatten();
            return Err(coded(
                "translate_failed",
                detail.unwrap_or_else(|| "translation failed".into()),
            ));
        }
        if summary.failed > 0 {
            self.warn("translate_partial");
        }
        self.finish().await
    }

    /// Write messages, file rows and thread metadata in one transaction.
    /// Returns the thread's remote files (unique, message order).
    async fn upsert_messages(
        &mut self,
        thread: &FetchedThread,
        legacy: bool,
    ) -> Result<Vec<RemoteFile>, Fail> {
        let (msgs, link) = (&thread.messages, &thread.link);
        let _sync = crate::sync_freeze::shared_wait().await;
        let now = chrono::Utc::now().to_rfc3339();
        let mut tx = self.db().begin().await?;

        let existing_msgs: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT ts, src_hash, file_ids FROM slack_messages WHERE thread_id = ? ORDER BY seq",
        )
        .bind(&self.id)
        .fetch_all(&mut *tx)
        .await?;
        let fetched: HashSet<&str> = msgs.iter().map(|m| m.ts.as_str()).collect();
        // Stored messages the fetch did not reach (`keep_before`), in order.
        let mark = thread.keep_before.as_deref().map(ts_key);
        let older = |ts: &str| mark.is_some_and(|k| ts_key(ts) < k);
        let retained: Vec<(&str, &str)> = existing_msgs
            .iter()
            .filter(|(ts, _, _)| older(ts) && !fetched.contains(ts.as_str()))
            .map(|(ts, _, file_ids)| (ts.as_str(), file_ids.as_str()))
            .collect();
        let retained_ts: HashSet<&str> = retained.iter().map(|(ts, _)| *ts).collect();
        let retained_files: HashSet<String> = retained
            .iter()
            .flat_map(|(_, ids)| serde_json::from_str::<Vec<String>>(ids).unwrap_or_default())
            .collect();

        // Files first: messages reference slack_files.id.
        let remote_files = thread.unique_files();
        let existing_files: Vec<(String, String, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT id, slack_file_id, remote_updated, message_ts FROM slack_files \
             WHERE thread_id = ? AND slack_file_id IS NOT NULL",
        )
        .bind(&self.id)
        .fetch_all(&mut *tx)
        .await?;
        let existing_by_sid: HashMap<&str, (&str, Option<i64>)> = existing_files
            .iter()
            .map(|(id, sid, up, _)| (sid.as_str(), (id.as_str(), *up)))
            .collect();
        let mut file_row_ids: HashMap<String, String> = HashMap::new();
        for f in &remote_files {
            match existing_by_sid.get(f.slack_file_id.as_str()) {
                Some((row_id, updated)) => {
                    sqlx::query(
                        "UPDATE slack_files SET message_ts = ?, name = ?, title = ?, mime = ?, \
                         filetype = ?, size = ?, permalink = ?, width = ?, height = ?, \
                         download_status = CASE WHEN ? THEN 'pending' ELSE download_status END, \
                         remote_updated = ? WHERE id = ?",
                    )
                    .bind(&f.message_ts)
                    .bind(&f.name)
                    .bind(&f.title)
                    .bind(&f.mime)
                    .bind(&f.filetype)
                    .bind(f.size)
                    .bind(&f.permalink)
                    .bind(f.width)
                    .bind(f.height)
                    .bind(*updated != f.remote_updated)
                    .bind(f.remote_updated)
                    .bind(row_id)
                    .execute(&mut *tx)
                    .await?;
                    file_row_ids.insert(f.slack_file_id.clone(), row_id.to_string());
                }
                None => {
                    let row_id = Uuid::new_v4().to_string();
                    sqlx::query(
                        "INSERT INTO slack_files (id, thread_id, slack_file_id, message_ts, name, \
                         title, mime, filetype, size, remote_updated, permalink, width, height, \
                         download_status, created_at) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'pending', ?)",
                    )
                    .bind(&row_id)
                    .bind(&self.id)
                    .bind(&f.slack_file_id)
                    .bind(&f.message_ts)
                    .bind(&f.name)
                    .bind(&f.title)
                    .bind(&f.mime)
                    .bind(&f.filetype)
                    .bind(f.size)
                    .bind(f.remote_updated)
                    .bind(&f.permalink)
                    .bind(f.width)
                    .bind(f.height)
                    .bind(&now)
                    .execute(&mut *tx)
                    .await?;
                    file_row_ids.insert(f.slack_file_id.clone(), row_id);
                }
            }
        }
        let (kept_files, gone_files): (Vec<_>, Vec<_>) = existing_files
            .iter()
            .filter(|(_, sid, _, _)| !file_row_ids.contains_key(sid))
            .partition(|(id, _, _, ts)| {
                retained_files.contains(id)
                    || ts.as_deref().is_some_and(|ts| retained_ts.contains(ts))
            });
        // No url is known for a retained message's file any more: one that is
        // not on disk can't be downloaded.
        for (row_id, ..) in kept_files {
            let path: Option<String> =
                sqlx::query_scalar("SELECT file_path FROM slack_files WHERE id = ?")
                    .bind(row_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if path.is_some_and(|p| self.ctx.app_data.join(p).is_file()) {
                continue;
            }
            sqlx::query(
                "UPDATE slack_files SET download_status = 'unavailable', download_error = NULL, \
                 file_path = NULL WHERE id = ? AND download_status <> 'too_large'",
            )
            .bind(row_id)
            .execute(&mut *tx)
            .await?;
        }
        let gone_files: Vec<String> = gone_files.iter().map(|(_, sid, ..)| sid.clone()).collect();
        for sid in &gone_files {
            sqlx::query("DELETE FROM slack_files WHERE thread_id = ? AND slack_file_id = ?")
                .bind(&self.id)
                .bind(sid)
                .execute(&mut *tx)
                .await?;
        }

        // Messages.
        let existing_hash: HashMap<&str, &str> = existing_msgs
            .iter()
            .map(|(ts, h, _)| (ts.as_str(), h.as_str()))
            .collect();
        for (ts, _, _) in &existing_msgs {
            if !fetched.contains(ts.as_str()) && !retained_ts.contains(ts.as_str()) {
                sqlx::query("DELETE FROM slack_messages WHERE thread_id = ? AND ts = ?")
                    .bind(&self.id)
                    .bind(ts)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        // Order: thread root, retained messages, the rest of the fetch.
        let root_count = msgs.iter().take_while(|m| older(&m.ts)).count();
        for (i, (ts, _)) in retained.iter().enumerate() {
            sqlx::query("UPDATE slack_messages SET seq = ? WHERE thread_id = ? AND ts = ?")
                .bind((root_count + i) as i64)
                .bind(&self.id)
                .bind(ts)
                .execute(&mut *tx)
                .await?;
        }
        for (i, m) in msgs.iter().enumerate() {
            let seq = if i < root_count {
                i
            } else {
                i + retained.len()
            };
            let hash = sha256_hex(&m.text);
            let reactions = serde_json::to_string(&m.reactions).unwrap_or_else(|_| "[]".into());
            let mut fids: Vec<&str> = Vec::new();
            for f in &m.files {
                if let Some(id) = file_row_ids.get(&f.slack_file_id) {
                    if !fids.contains(&id.as_str()) {
                        fids.push(id);
                    }
                }
            }
            let file_ids = serde_json::to_string(&fids).unwrap_or_else(|_| "[]".into());
            let tombstone = m.subtype.as_deref() == Some("tombstone");
            match existing_hash.get(m.ts.as_str()) {
                Some(old) if *old == hash && !tombstone => {
                    sqlx::query(
                        "UPDATE slack_messages SET seq = ?, user_id = ?, bot_id = ?, author_name = ?, \
                         author_icon_url = ?, subtype = ?, edited_ts = ?, reactions = ?, file_ids = ?, \
                         translate_status = CASE WHEN translate_status = 'error' THEN 'pending' \
                           ELSE translate_status END \
                         WHERE thread_id = ? AND ts = ?",
                    )
                    .bind(seq as i64)
                    .bind(&m.user_id)
                    .bind(&m.bot_id)
                    .bind(&m.author_name)
                    .bind(&m.author_icon_url)
                    .bind(&m.subtype)
                    .bind(&m.edited_ts)
                    .bind(&reactions)
                    .bind(&file_ids)
                    .bind(&self.id)
                    .bind(&m.ts)
                    .execute(&mut *tx)
                    .await?;
                }
                _ => {
                    // New or edited text → (re)translate; tombstones are kept as is.
                    let (vi, status) = if tombstone {
                        (Some(m.text.as_str()), "skipped")
                    } else {
                        (None, "pending")
                    };
                    sqlx::query(
                        "INSERT INTO slack_messages (thread_id, ts, seq, user_id, bot_id, author_name, \
                         author_icon_url, subtype, text_raw, text_vi, src_hash, translate_status, \
                         translate_error, edited_ts, reactions, file_ids) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?) \
                         ON CONFLICT(thread_id, ts) DO UPDATE SET seq = excluded.seq, \
                         user_id = excluded.user_id, bot_id = excluded.bot_id, \
                         author_name = excluded.author_name, author_icon_url = excluded.author_icon_url, \
                         subtype = excluded.subtype, text_raw = excluded.text_raw, \
                         text_vi = excluded.text_vi, src_hash = excluded.src_hash, \
                         translate_status = excluded.translate_status, translate_error = NULL, \
                         edited_ts = excluded.edited_ts, reactions = excluded.reactions, \
                         file_ids = excluded.file_ids",
                    )
                    .bind(&self.id)
                    .bind(&m.ts)
                    .bind(seq as i64)
                    .bind(&m.user_id)
                    .bind(&m.bot_id)
                    .bind(&m.author_name)
                    .bind(&m.author_icon_url)
                    .bind(&m.subtype)
                    .bind(&m.text)
                    .bind(vi)
                    .bind(&hash)
                    .bind(status)
                    .bind(&m.edited_ts)
                    .bind(&reactions)
                    .bind(&file_ids)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }

        if legacy {
            sqlx::query("DELETE FROM slack_files WHERE thread_id = ? AND slack_file_id IS NULL")
                .bind(&self.id)
                .execute(&mut *tx)
                .await?;
        }
        let last_ts = msgs.last().map(|m| m.ts.clone());
        let r = sqlx::query(
            "UPDATE slack_threads SET team_id = ?, workspace = COALESCE(?, workspace), workspace_domain = ?, \
             channel_id = ?, channel = COALESCE(?, channel, channel_id), thread_ts = ?, \
             thread_url = ?, reply_count = ?, last_reply_ts = ?, legacy = 0, \
             legacy_content = NULL WHERE id = ?",
        )
        .bind(&thread.team_id)
        .bind(&thread.team_name)
        .bind(&link.host)
        .bind(&link.channel_id)
        .bind(&thread.channel_name)
        .bind(&link.thread_ts)
        .bind(&link.canonical_url)
        .bind((msgs.len() + retained.len()).saturating_sub(1) as i64)
        .bind(&last_ts)
        .bind(&self.id)
        .execute(&mut *tx)
        .await?;
        if r.rows_affected() == 0 {
            return Err(Fail::Deleted);
        }
        tx.commit().await?;

        // After commit: files of removed Slack files, and the old zip files
        // that sat directly in files/ (sub dirs are Slack files).
        for sid in &gone_files {
            files::remove_file_dir(&self.ctx.app_data, &self.id, sid);
        }
        let files_dir = store::thread_dir(&self.ctx.app_data, &self.id).join("files");
        if legacy && store::is_safe_id(&self.id) {
            if let Ok(rd) = std::fs::read_dir(&files_dir) {
                for entry in rd.flatten() {
                    if entry.file_type().is_ok_and(|t| t.is_file()) {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
        }
        self.ctx.emit_changed(&self.id, "updated");
        Ok(remote_files)
    }

    /// Profiles of authors + mentions (cached 7 days), avatars, bot icons
    /// and unlabeled `<#C…>` channel names.
    async fn sync_users(
        &mut self,
        late: &dyn LateSteps,
        thread: &FetchedThread,
    ) -> Result<(), Fail> {
        let team = thread.team_id.as_str();
        let msgs = &thread.messages;
        let now = chrono::Utc::now();
        let mut ids: Vec<String> = Vec::new();
        for m in msgs {
            for u in m
                .user_id
                .iter()
                .cloned()
                .chain(mrkdwn::mentioned_users(&m.text))
            {
                if !ids.contains(&u) {
                    ids.push(u);
                }
            }
        }
        let cached: HashMap<String, String> = sqlx::query_as::<_, (String, String)>(
            "SELECT user_id, fetched_at FROM slack_users WHERE team_id = ?",
        )
        .bind(team)
        .fetch_all(self.db())
        .await?
        .into_iter()
        .collect();
        let fresh = |uid: &str| {
            cached
                .get(uid)
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .is_some_and(|t| {
                    (now - t.with_timezone(&chrono::Utc)).num_days() < USER_CACHE_MAX_AGE_DAYS
                })
        };
        let todo: Vec<String> = ids.iter().filter(|u| !fresh(u)).cloned().collect();
        late.fetch_users(self, &todo).await?;
        for u in &thread.users {
            if thread.users_always || !fresh(&u.user_id) {
                self.save_user(team, u).await?;
            }
        }

        // Avatars (no token).
        let avatars: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT user_id, avatar_url, avatar_path FROM slack_users WHERE team_id = ?",
        )
        .bind(team)
        .fetch_all(self.db())
        .await?;
        for (uid, url, path) in avatars.into_iter().filter(|(u, _, _)| ids.contains(u)) {
            let Some(url) = url else { continue };
            let expected = store::avatar_rel_path(team, &uid, &url);
            let present = path.is_some()
                && path == expected
                && path
                    .as_ref()
                    .is_some_and(|p| self.ctx.app_data.join(p).is_file());
            if present {
                continue;
            }
            if let Some(rel) = files::ensure_avatar(self.ctx, self.provider, team, &uid, &url).await
            {
                sqlx::query(
                    "UPDATE slack_users SET avatar_path = ? WHERE team_id = ? AND user_id = ?",
                )
                .bind(rel)
                .bind(team)
                .bind(&uid)
                .execute(self.db())
                .await?;
            }
        }
        let mut bots = HashSet::new();
        for m in msgs {
            if let (Some(bot), Some(url), None) = (&m.bot_id, &m.author_icon_url, &m.user_id) {
                if bots.insert((bot.clone(), url.clone())) {
                    files::ensure_avatar(self.ctx, self.provider, team, bot, url).await;
                }
            }
        }

        // Unlabeled channel mentions.
        if late.can_fetch_channels() {
            let known: HashSet<String> = sqlx::query_scalar::<_, String>(
                "SELECT channel_id FROM slack_channels WHERE team_id = ?",
            )
            .bind(team)
            .fetch_all(self.db())
            .await?
            .into_iter()
            .collect();
            let mut wanted: Vec<String> = Vec::new();
            for m in msgs {
                for c in mrkdwn::unlabeled_channels(&m.text) {
                    if !known.contains(&c) && !wanted.contains(&c) {
                        wanted.push(c);
                    }
                }
            }
            late.fetch_channels(self, &wanted).await?;
        }
        self.ctx.emit_changed(&self.id, "updated");
        Ok(())
    }

    /// Recompute title / transcript and mark the thread `ready`.
    async fn finish(&mut self) -> Result<JobEnd, Fail> {
        let _sync = crate::sync_freeze::shared_wait().await;
        self.refresh_derived().await?;
        let r = sqlx::query(
            "UPDATE slack_threads SET fetch_status = 'ready', fetch_error_code = NULL, \
             fetch_error = NULL, fetched_at = COALESCE(?, fetched_at), warnings = ? WHERE id = ?",
        )
        .bind((!self.mode.translate_only).then(|| chrono::Utc::now().to_rfc3339()))
        .bind(self.warnings_json())
        .bind(&self.id)
        .execute(self.db())
        .await?;
        if r.rows_affected() == 0 {
            return Err(Fail::Deleted);
        }
        self.status = "ready";
        self.phase = "done";
        self.ctx.emit_changed(&self.id, "updated");
        self.progress(0, None);
        Ok(JobEnd::Finished {
            ready: true,
            title: self.title().await,
            provider: self.provider,
        })
    }

    /// Recompute the auto title (unless user-chosen) and the search
    /// transcript from the stored messages (translated or not).
    async fn refresh_derived(&mut self) -> Result<(), Fail> {
        let _sync = crate::sync_freeze::shared_wait().await;
        let team: Option<String> =
            sqlx::query_scalar("SELECT team_id FROM slack_threads WHERE id = ?")
                .bind(&self.id)
                .fetch_optional(self.db())
                .await?
                .ok_or(Fail::Deleted)?;
        let all_names = store::load_names(self.db()).await?;
        let names = team
            .as_deref()
            .and_then(|t| all_names.get(t))
            .cloned()
            .unwrap_or_else(Names::default);
        let rows: Vec<MessageTextRow> = sqlx::query_as(
            "SELECT ts, user_id, bot_id, author_name, text_raw, text_vi FROM slack_messages \
                 WHERE thread_id = ? ORDER BY seq ASC",
        )
        .bind(&self.id)
        .fetch_all(self.db())
        .await?;
        let authors: Vec<String> = rows
            .iter()
            .map(|(_, uid, bot, name, _, _)| {
                uid.as_deref()
                    .and_then(|u| names.user(u))
                    .map(str::to_string)
                    .or_else(|| name.clone())
                    .or_else(|| uid.clone())
                    .or_else(|| bot.clone())
                    .unwrap_or_else(|| "Unknown".into())
            })
            .collect();
        let texts: Vec<TextMessage> = rows
            .iter()
            .zip(&authors)
            .map(|((ts, _, _, _, raw, vi), author)| TextMessage {
                author,
                ts,
                text_raw: raw,
                text_vi: vi.as_deref(),
                files: Vec::new(),
            })
            .collect();
        let search_text = mrkdwn::transcript(&texts, &names);
        let auto_title = self
            .suggested_title
            .clone()
            .or_else(|| {
                let (_, _, _, _, raw, vi) = rows.first()?;
                Some(mrkdwn::first_line(
                    &mrkdwn::to_plain(vi.as_deref().unwrap_or(raw), &names, mrkdwn::Links::Label),
                    TITLE_MAX_CHARS,
                ))
            })
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| default_title(self.provider).to_string());
        let r = sqlx::query(
            "UPDATE slack_threads SET search_text = ?, \
             title = CASE WHEN title_custom = 0 THEN ? ELSE title END WHERE id = ?",
        )
        .bind(&search_text)
        .bind(&auto_title)
        .bind(&self.id)
        .execute(self.db())
        .await?;
        if r.rows_affected() == 0 {
            return Err(Fail::Deleted);
        }
        Ok(())
    }

    /// Stored messages by `ts`, to check a fetch against before it is written.
    pub(super) async fn stored_messages(
        &self,
    ) -> Result<HashMap<String, StoredMessage>, sqlx::Error> {
        let rows: Vec<(String, Option<String>, String, String)> = sqlx::query_as(
            "SELECT ts, user_id, text_raw, file_ids FROM slack_messages WHERE thread_id = ?",
        )
        .bind(&self.id)
        .fetch_all(self.db())
        .await?;
        Ok(rows
            .into_iter()
            .map(|(ts, user_id, text_raw, file_ids)| {
                let message = StoredMessage {
                    user_id,
                    text_raw,
                    file_ids: serde_json::from_str(&file_ids).unwrap_or_default(),
                };
                (ts, message)
            })
            .collect())
    }

    /// Remember whose token this is (who "me" is in a thread).
    pub(super) async fn save_identity(&self, team_id: &str, user_id: &str) {
        if let Err(e) = store::upsert_identity(self.db(), team_id, user_id).await {
            tracing::warn!(event = "slack_identity_upsert_failed", error = %e);
        }
    }

    pub(super) async fn save_channel(
        &self,
        team: &str,
        channel_id: &str,
        name: Option<&str>,
        kind: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO slack_channels (team_id, channel_id, name, kind, fetched_at) \
             VALUES (?, ?, ?, ?, ?) ON CONFLICT(team_id, channel_id) DO UPDATE SET \
             name = COALESCE(excluded.name, name), kind = excluded.kind, fetched_at = excluded.fetched_at",
        )
        .bind(team)
        .bind(channel_id)
        .bind(name)
        .bind(kind)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(self.db())
        .await?;
        Ok(())
    }

    pub(super) async fn save_user(
        &self,
        team: &str,
        user: &FetchedUser,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO slack_users (team_id, user_id, display_name, real_name, avatar_url, \
             avatar_path, is_bot, fetched_at) VALUES (?, ?, ?, ?, ?, NULL, ?, ?) \
             ON CONFLICT(team_id, user_id) DO UPDATE SET display_name = excluded.display_name, \
             real_name = excluded.real_name, \
             avatar_path = CASE WHEN avatar_url IS excluded.avatar_url THEN avatar_path ELSE NULL END, \
             avatar_url = excluded.avatar_url, is_bot = excluded.is_bot, fetched_at = excluded.fetched_at",
        )
        .bind(team)
        .bind(&user.user_id)
        .bind(&user.display_name)
        .bind(&user.real_name)
        .bind(&user.avatar_url)
        .bind(user.is_bot as i64)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(self.db())
        .await?;
        Ok(())
    }
}

/// Merge rule for two rows of the same thread: the most recently updated row
/// is kept; on a tie the smaller id wins, so concurrent jobs on both rows
/// always agree on the survivor.
pub(crate) fn keep_other(mine: &str, my_id: &str, theirs: &str, their_id: &str) -> bool {
    (theirs, std::cmp::Reverse(their_id)) > (mine, std::cmp::Reverse(my_id))
}

async fn updated_at(db: &crate::db::Db, id: &str) -> Result<String, sqlx::Error> {
    Ok(
        sqlx::query_scalar::<_, String>("SELECT updated_at FROM slack_threads WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await?
            .unwrap_or_default(),
    )
}

async fn has_messages(db: &crate::db::Db, id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM slack_messages WHERE thread_id = ?)")
        .bind(id)
        .fetch_one(db)
        .await
}

/// Writes translation results as they arrive.
struct DbSink<'a, 'b> {
    job: &'a Job<'b>,
}

#[async_trait]
impl TranslateSink for DbSink<'_, '_> {
    async fn progress(&mut self, done: usize, total: usize) {
        self.job.progress(done, Some(total));
    }

    async fn apply(&mut self, results: Vec<MsgResult>) -> Result<(), Stop> {
        let _sync = crate::sync_freeze::shared_wait().await;
        for r in &results {
            let (vi, status, err) = match &r.outcome {
                MsgOutcome::Done(t) => (Some(t.as_str()), "done", None),
                MsgOutcome::Skipped(t) => (Some(t.as_str()), "skipped", None),
                MsgOutcome::Error(e) => (None, "error", Some(e.as_str())),
            };
            // A failed re-translation keeps the previous text_vi (edited text
            // already had it cleared by the upsert).
            sqlx::query(
                "UPDATE slack_messages SET text_vi = COALESCE(?1, text_vi), \
                 translate_status = ?2, translate_error = ?3 WHERE thread_id = ?4 AND ts = ?5",
            )
            .bind(vi)
            .bind(status)
            .bind(err)
            .bind(&self.job.id)
            .bind(&r.ts)
            .execute(self.job.db())
            .await
            .map_err(|_| Stop)?;
        }
        let exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM slack_threads WHERE id = ?")
            .bind(&self.job.id)
            .fetch_one(self.job.db())
            .await
            .map_err(|_| Stop)?;
        if exists == 0 {
            return Err(Stop);
        }
        self.job.ctx.emit_changed(&self.job.id, "updated");
        Ok(())
    }
}

#[cfg(test)]
#[path = "job_tests.rs"]
mod tests;
