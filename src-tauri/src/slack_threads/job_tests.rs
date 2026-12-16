//! Job steps no Slack thread goes through, on hand-made fetch results.

use super::super::files::Downloader;
use super::super::tests::{memory_db, offline_state, Tokens};
use super::super::{fetched::FetchedMessage, SlackThreadsState};
use super::*;
use crate::db::Db;
use std::path::PathBuf;
use std::sync::Arc;

struct Env {
    db: Db,
    dir: PathBuf,
    state: SlackThreadsState,
}

impl Env {
    async fn new() -> Env {
        let db = memory_db().await;
        let dir = std::env::temp_dir().join(format!("devdy-slack-job-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let state = offline_state(&db, &dir, &Tokens::default());
        Env { db, dir, state }
    }

    async fn row(&self, id: &str, channel: &str, updated: &str) {
        sqlx::query(
            "INSERT INTO slack_threads (id, title, created_at, updated_at, channel_id, thread_ts) \
             VALUES (?, 'auto', '2026-10-01', ?, ?, '100.000000')",
        )
        .bind(id)
        .bind(updated)
        .bind(channel)
        .execute(&self.db)
        .await
        .unwrap();
    }

    fn job(&self, id: &str) -> Job<'_> {
        Job::new(self.state.ctx(), id, JobMode::default())
    }

    async fn store(&self, id: &str, t: &FetchedThread) {
        assert!(self.job(id).upsert_messages(t, false).await.is_ok());
    }

    /// `(ts, seq)` in seq order.
    async fn order(&self, id: &str) -> Vec<(String, i64)> {
        sqlx::query_as("SELECT ts, seq FROM slack_messages WHERE thread_id = ? ORDER BY seq")
            .bind(id)
            .fetch_all(&self.db)
            .await
            .unwrap()
    }

    async fn text(&self, sql: &str) -> Option<String> {
        sqlx::query_scalar(sql).fetch_one(&self.db).await.unwrap()
    }

    async fn files(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT slack_file_id FROM slack_files ORDER BY slack_file_id")
            .fetch_all(&self.db)
            .await
            .unwrap()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn link() -> ThreadLink {
    ThreadLink {
        host: "discord.com".into(),
        channel_id: "C1".into(),
        message_ts: "100.000000".into(),
        thread_ts: "100.000000".into(),
        canonical_url: "https://discord.com/channels/1/2".into(),
    }
}

fn msg(ts: &str, files: &[&str]) -> FetchedMessage {
    FetchedMessage {
        ts: ts.into(),
        user_id: Some("U1".into()),
        bot_id: None,
        author_name: None,
        author_icon_url: None,
        subtype: None,
        text: format!("text {ts}"),
        edited_ts: None,
        reactions: Vec::new(),
        files: files
            .iter()
            .map(|id| {
                files::parse_remote_file(&serde_json::json!({ "id": id, "name": "a.txt" }), ts)
                    .unwrap()
            })
            .collect(),
    }
}

fn thread(messages: Vec<FetchedMessage>, keep_before: Option<&str>) -> FetchedThread {
    FetchedThread {
        team_id: "T1".into(),
        team_name: Some("Server".into()),
        channel_name: None,
        link: link(),
        messages,
        users: Vec::new(),
        users_always: false,
        files_ok: true,
        suggested_title: None,
        truncated: keep_before.is_some(),
        keep_before: keep_before.map(str::to_string),
    }
}

/// D6: a fetch that only reached the newest messages keeps the older ones.
#[tokio::test]
async fn older_messages_and_their_files_survive_a_partial_fetch() {
    let env = Env::new().await;
    env.row("t", "C1", "2026-10-01").await;
    let all = vec![
        msg("100.000000", &["F0"]),
        msg("101.000000", &["F1"]),
        msg("102.000000", &["F2"]),
        msg("103.000000", &["F3"]),
        msg("104.000000", &["F4"]),
    ];
    env.store("t", &thread(all, None)).await;
    sqlx::query("UPDATE slack_messages SET text_vi = 'vi', translate_status = 'done'")
        .execute(&env.db)
        .await
        .unwrap();
    // F2 is only known through file_ids, F1 only through message_ts.
    sqlx::query("UPDATE slack_files SET message_ts = NULL WHERE slack_file_id = 'F2'")
        .execute(&env.db)
        .await
        .unwrap();
    sqlx::query("UPDATE slack_messages SET file_ids = '[]' WHERE ts = '101.000000'")
        .execute(&env.db)
        .await
        .unwrap();
    for f in ["F1", "F2", "F4"] {
        std::fs::create_dir_all(env.dir.join(files::file_dir_rel("t", f).unwrap())).unwrap();
    }

    // Root + the newest two; 104 was deleted on the service.
    let newest = || {
        vec![
            msg("100.000000", &["F0"]),
            msg("103.000000", &["F3"]),
            msg("105.000000", &[]),
        ]
    };
    env.store("t", &thread(newest(), Some("103.000000"))).await;
    let want: Vec<(String, i64)> = ["100", "101", "102", "103", "105"]
        .iter()
        .enumerate()
        .map(|(i, s)| (format!("{s}.000000"), i as i64))
        .collect();
    assert_eq!(env.order("t").await, want);
    assert_eq!(env.files().await, ["F0", "F1", "F2", "F3"]);
    let has_dir = |f: &str| env.dir.join(files::file_dir_rel("t", f).unwrap()).exists();
    assert!(has_dir("F1") && has_dir("F2") && !has_dir("F4"));
    let kept = "SELECT text_vi FROM slack_messages WHERE ts = '102.000000'";
    assert_eq!(env.text(kept).await.as_deref(), Some("vi"));
    let count: (i64, String) =
        sqlx::query_as("SELECT reply_count, last_reply_ts FROM slack_threads")
            .fetch_one(&env.db)
            .await
            .unwrap();
    assert_eq!(count, (4, "105.000000".into()));

    // No root in the fetch: the stored one is older than the mark and stays first.
    env.store("t", &thread(newest().split_off(1), Some("103.000000")))
        .await;
    assert_eq!(env.order("t").await, want);

    // Without the mark (Slack, even truncated) the rest is removed as before.
    let mut t = thread(newest(), None);
    t.truncated = true;
    env.store("t", &t).await;
    assert_eq!(env.order("t").await.len(), 3);
    assert_eq!(env.files().await, ["F0", "F3"]);
}

/// `empty` is newer and holds a project, a chosen title and a session link;
/// `full` has the messages. Its link is not canonical yet.
async fn duplicate_rows(env: &Env) {
    env.row("full", "C1", "2026-10-01").await;
    env.store("full", &thread(vec![msg("100.000000", &[])], None))
        .await;
    env.row("empty", "C2", "2026-10-09").await;
    for sql in [
        "UPDATE slack_threads SET project_id = 'p1', title = 'Mine', title_custom = 1 \
         WHERE id = 'empty'",
        "INSERT INTO slack_thread_runs VALUES ('empty', 'r1', 'p1', 'manual', '2026-10-09')",
    ] {
        sqlx::query(sql).execute(&env.db).await.unwrap();
    }
}

async fn rows(env: &Env) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as("SELECT id, title, project_id FROM slack_threads")
        .fetch_all(&env.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn merge_keeps_the_row_with_messages() {
    let env = Env::new().await;
    duplicate_rows(&env).await;
    let r = env
        .job("empty")
        .ensure_key(&link(), MergeRule::WithMessages)
        .await;
    assert!(matches!(r, Err(Fail::Merged(id)) if id == "full"));
    let want = [("full".into(), "Mine".into(), Some("p1".into()))];
    assert_eq!(rows(&env).await, want);
    let linked = "SELECT thread_id FROM slack_thread_runs";
    assert_eq!(env.text(linked).await.as_deref(), Some("full"));
    assert_eq!(env.order("full").await.len(), 1);
}

/// Same result when the job runs on the row that has the messages; its own
/// project and title stay.
#[tokio::test]
async fn merge_does_not_replace_the_kept_rows_own_choices() {
    let env = Env::new().await;
    duplicate_rows(&env).await;
    for sql in [
        "UPDATE slack_threads SET channel_id = 'C1' || id",
        "UPDATE slack_threads SET channel_id = 'C1' WHERE id = 'empty'",
        "UPDATE slack_threads SET project_id = 'p2', title = 'Kept', title_custom = 1 \
         WHERE id = 'full'",
    ] {
        sqlx::query(sql).execute(&env.db).await.unwrap();
    }
    let r = env
        .job("full")
        .ensure_key(&link(), MergeRule::WithMessages)
        .await;
    assert!(r.is_ok());
    let want = [("full".into(), "Kept".into(), Some("p2".into()))];
    assert_eq!(rows(&env).await, want);
    let key = "SELECT channel_id FROM slack_threads";
    assert_eq!(env.text(key).await.as_deref(), Some("C1"));
}

/// Neither row has messages: the newer one, as for Slack.
#[tokio::test]
async fn merge_without_messages_falls_back_to_the_newest() {
    let env = Env::new().await;
    duplicate_rows(&env).await;
    sqlx::query("DELETE FROM slack_messages")
        .execute(&env.db)
        .await
        .unwrap();
    let r = env
        .job("empty")
        .ensure_key(&link(), MergeRule::WithMessages)
        .await;
    assert!(r.is_ok());
    assert_eq!(rows(&env).await[0].0, "empty");
}

/// The Slack rule ignores messages and hands over session links only.
#[tokio::test]
async fn newest_rule_is_unchanged() {
    let env = Env::new().await;
    duplicate_rows(&env).await;
    sqlx::query("UPDATE slack_threads SET updated_at = '2026-10-10' WHERE id = 'full'")
        .execute(&env.db)
        .await
        .unwrap();
    let r = env
        .job("empty")
        .ensure_key(&link(), MergeRule::Newest)
        .await;
    assert!(matches!(r, Err(Fail::Merged(id)) if id == "full"));
    assert_eq!(rows(&env).await, [("full".into(), "auto".into(), None)]);
}

#[tokio::test]
async fn stored_messages_are_readable_before_a_write() {
    let env = Env::new().await;
    env.row("t", "C1", "2026-10-01").await;
    assert!(env.job("t").stored_messages().await.unwrap().is_empty());
    env.store("t", &thread(vec![msg("100.000000", &["F0"])], None))
        .await;
    let file_id = env.text("SELECT id FROM slack_files").await.unwrap();
    let got = env.job("t").stored_messages().await.unwrap();
    let want = StoredMessage {
        user_id: Some("U1".into()),
        text_raw: "text 100.000000".into(),
        file_ids: vec![file_id],
    };
    assert_eq!(got.get("100.000000"), Some(&want));
    assert_eq!(got.len(), 1);
}

struct NoLateSteps;

impl LateSteps for NoLateSteps {
    fn downloader(&self) -> Arc<dyn Downloader> {
        unreachable!("no files in this test")
    }
}

/// Profiles that came with the messages: cached 7 days, or always stored.
#[tokio::test]
async fn embedded_profiles_can_skip_the_user_cache() {
    let env = Env::new().await;
    env.row("t", "C1", "2026-10-01").await;
    let mut t = thread(vec![msg("100.000000", &[])], None);
    let name = "SELECT display_name FROM slack_users WHERE user_id = 'U1'";
    for (display, always, want) in [
        ("First", false, "First"),
        ("Second", false, "First"),
        ("Third", true, "Third"),
    ] {
        t.users = vec![FetchedUser {
            user_id: "U1".into(),
            display_name: Some(display.into()),
            real_name: None,
            avatar_url: None,
            is_bot: false,
        }];
        t.users_always = always;
        assert!(env.job("t").sync_users(&NoLateSteps, &t).await.is_ok());
        assert_eq!(env.text(name).await.as_deref(), Some(want));
    }
}
