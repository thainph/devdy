//! Discord threads end to end: a mock REST API + CDN on 127.0.0.1, an
//! in-memory DB and a fake translation engine. No real network or Keychain.

use super::*;
use crate::db::Db;
use crate::slack_threads::api::HttpConfig;
use crate::slack_threads::discord::link::{snowflake_ts, thread_url};
use crate::slack_threads::provider::Provider;
use crate::slack_threads::tests::{memory_db, RecEvents, Tokens};
use crate::slack_threads::translate::tests::FakeEngine;
use crate::slack_threads::{files, job, run_links, store, SlackCtx, SlackThreadsState};
use axum::extract::State as AxState;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::sync::Notify;

const TOKEN: &str = "fake-discord-secret";
const INTENT: u64 = 1 << 18;
const PUBLIC_THREAD: i64 = 11;

/// A snowflake `ms` milliseconds into the test period.
fn sf(ms: u64, n: u64) -> u64 {
    ((300_000_000_000 + ms) << 22) | n
}

fn guild() -> String {
    sf(1, 1).to_string()
}
/// The text channel, the forum, and the thread (= its first message).
fn chan() -> String {
    sf(2, 1).to_string()
}
fn forum() -> String {
    sf(3, 1).to_string()
}
fn thread() -> String {
    sf(1000, 0).to_string()
}
const OWNER: &str = "200000000000000001";
const BOT: &str = "200000000000000002";
const ALICE: &str = "200000000000000003";

fn msg(id: u64, author: &str, content: &str) -> Value {
    json!({
        "id": id.to_string(), "type": 0, "content": content,
        "author": { "id": author, "username": format!("name-{author}"), "avatar": null },
        "mentions": [], "embeds": [], "attachments": [], "components": [],
    })
}

type Hold = (String, Arc<Notify>, Arc<Notify>);

#[derive(Default)]
struct Data {
    /// `application` flags of each successive check; the last one repeats.
    flags: Vec<u64>,
    channels: HashMap<String, Value>,
    /// Newest first is produced by the mock; any order here.
    messages: HashMap<String, Vec<Value>>,
    /// path (without query) → status + body, before anything else.
    errors: HashMap<String, (u16, Value)>,
    /// Like `errors`, from the Nth request of that path on.
    later_errors: HashMap<String, (usize, u16)>,
    /// Message lists that are empty (no Read Message History) for these
    /// requests of the path, counted from 1.
    blind: HashMap<String, std::ops::Range<usize>>,
    guild_channels: Vec<Value>,
    cdn: HashMap<String, Vec<u8>>,
    /// Blocks the first request whose URI contains the text.
    hold: Option<Hold>,
    log: Vec<(String, HeaderMap)>,
}

#[derive(Clone, Default)]
struct Mock(Arc<Mutex<Data>>);

impl Mock {
    fn with<R>(&self, f: impl FnOnce(&mut Data) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }

    fn requests(&self) -> Vec<String> {
        self.with(|d| d.log.iter().map(|(p, _)| p.clone()).collect())
    }
}

async fn serve(AxState(mock): AxState<Mock>, uri: Uri, headers: HeaderMap) -> Response {
    let full = uri.to_string();
    mock.with(|d| d.log.push((full.clone(), headers)));
    let hold = mock.with(|d| d.hold.take_if(|(part, ..)| full.contains(part.as_str())));
    if let Some((_, started, release)) = hold {
        started.notify_one();
        release.notified().await;
    }
    let path = uri.path().to_string();
    if let Some(name) = path.strip_prefix("/cdn/") {
        return match mock.with(|d| d.cdn.get(name).cloned()) {
            Some(b) if b == b"redirect" => (
                StatusCode::FOUND,
                [("location", full.replace("/cdn/", "http://localhost:1/cdn/"))],
            )
                .into_response(),
            Some(b) => b.into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    let path = path.strip_prefix("/api/v10/").unwrap_or("").to_string();
    let reply =
        |status: u16, v: Value| (StatusCode::from_u16(status).unwrap(), Json(v)).into_response();
    if let Some((status, v)) = mock.with(|d| d.errors.get(&path).cloned()) {
        return reply(status, v);
    }
    let seen = mock.with(|d| {
        let same = |(p, _): &&(String, HeaderMap)| p.split('?').next().unwrap().ends_with(&path);
        d.log.iter().filter(same).count()
    });
    if let Some((from, status)) = mock.with(|d| d.later_errors.get(&path).copied()) {
        if seen >= from {
            return reply(status, json!({ "code": 0 }));
        }
    }
    if mock.with(|d| d.blind.get(&path).is_some_and(|r| r.contains(&seen))) {
        return reply(200, json!([]));
    }
    let not_found = || reply(404, json!({ "code": 10008 }));
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        ["applications", "@me"] => {
            let flags = mock.with(|d| {
                if d.flags.len() > 1 {
                    d.flags.remove(0)
                } else {
                    d.flags[0]
                }
            });
            reply(
                200,
                json!({ "id": "1", "flags": flags, "owner": { "id": OWNER, "global_name": "Me" } }),
            )
        }
        ["users", "@me"] => reply(200, json!({ "id": BOT, "username": "Devdy bot" })),
        ["guilds", g] => reply(200, json!({ "id": g, "name": "My server" })),
        ["guilds", _, "channels"] => {
            reply(200, Value::Array(mock.with(|d| d.guild_channels.clone())))
        }
        ["guilds", _, "roles"] => reply(200, json!([{ "id": "5", "name": "Admin" }])),
        ["channels", c] => match mock.with(|d| d.channels.get(*c).cloned()) {
            Some(v) => reply(200, v),
            None => not_found(),
        },
        ["channels", c, "messages"] => {
            let before = full
                .split("before=")
                .nth(1)
                .map_or(u64::MAX, |b| b.parse().unwrap());
            let mut list = mock
                .with(|d| d.messages.get(*c).cloned())
                .unwrap_or_default();
            list.retain(|m| snowflake(m) < before);
            list.sort_by_key(|m| std::cmp::Reverse(snowflake(m)));
            list.truncate(100);
            reply(200, Value::Array(list))
        }
        ["channels", c, "messages", m] => {
            let found = mock.with(|d| {
                let list = d.messages.get(*c)?;
                list.iter()
                    .find(|x| text(x, "id").as_deref() == Some(*m))
                    .cloned()
            });
            found.map_or_else(not_found, |v| reply(200, v))
        }
        _ => not_found(),
    }
}

struct Env {
    db: Db,
    dir: PathBuf,
    mock: Mock,
    base: String,
    engine: Arc<FakeEngine>,
    state: SlackThreadsState,
    token: Arc<Mutex<Option<String>>>,
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Env {
    /// A public thread of three messages, started from a message of `chan()`.
    async fn new() -> Env {
        let db = memory_db().await;
        // Off by default; the tests that need it off turn it off.
        crate::remote::set_setting(&db, "discordAutoTranslate", "true")
            .await
            .unwrap();
        let dir = std::env::temp_dir().join(format!("devdy-discord-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mock = Mock::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let router = Router::new().fallback(serve).with_state(mock.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let token = Arc::new(Mutex::new(Some(TOKEN.to_string())));
        let read = token.clone();
        let engine = Arc::new(FakeEngine::new());
        let ctx = SlackCtx::new(
            db.clone(),
            dir.clone(),
            Arc::new(RecEvents::default()),
            Tokens::default().lookup(),
            HttpConfig {
                api_base: "http://127.0.0.1:9/api/".into(),
                ..Default::default()
            },
            engine.clone(),
        )
        .with_discord(DiscordCtx::new(
            DiscordHttp {
                api_base: format!("{base}/api/v10/"),
                trusted_test_origin: Some(base.clone()),
                wait_unit: Duration::from_millis(1),
                ..Default::default()
            },
            Arc::new(move || Ok(read.lock().unwrap().clone())),
        ));
        mock.with(|d| {
            d.flags = vec![INTENT];
            d.guild_channels = vec![
                json!({ "id": chan(), "name": "dev", "type": 0 }),
                json!({ "id": forum(), "name": "help", "type": 15 }),
            ];
            d.channels.insert(
                chan(),
                json!({ "id": chan(), "type": 0, "guild_id": guild(), "name": "dev" }),
            );
        });
        let env = Env {
            db,
            dir,
            mock,
            base,
            engine,
            state: SlackThreadsState::new(ctx),
            token,
        };
        env.set_thread(PUBLIC_THREAD, &chan());
        let root = msg(sf(1000, 0), ALICE, "deploy failed");
        env.set_messages(&chan(), vec![root.clone()]);
        let mut starter = msg(sf(1001, 0), ALICE, "");
        starter["type"] = json!(21);
        starter["referenced_message"] = root;
        env.set_messages(
            &thread(),
            vec![
                starter,
                msg(sf(1002, 0), ALICE, "any news?"),
                msg(sf(1003, 0), OWNER, "looking"),
            ],
        );
        env
    }

    fn set_thread(&self, kind: i64, parent: &str) {
        self.mock.with(|d| {
            d.channels.insert(
                thread(),
                json!({ "id": thread(), "type": kind, "guild_id": guild(),
                        "parent_id": parent, "name": "Deploy broken" }),
            )
        });
    }

    fn set_messages(&self, channel: &str, list: Vec<Value>) {
        self.mock.with(|d| d.messages.insert(channel.into(), list));
    }

    fn edit(&self, channel: &str, f: impl FnOnce(&mut Vec<Value>)) {
        self.mock.with(|d| f(d.messages.get_mut(channel).unwrap()));
    }

    fn fail(&self, path: String, status: u16) {
        let body = json!({ "code": 50001, "message": TOKEN, "retry_after": 0.001 });
        self.mock.with(|d| d.errors.insert(path, (status, body)));
    }

    fn file(&self, id: &str, body: &[u8]) -> Value {
        self.mock.with(|d| d.cdn.insert(id.into(), body.to_vec()));
        json!({ "id": id, "filename": "shot.png", "content_type": "image/png",
                "size": body.len(), "url": format!("{}/cdn/{id}?sig=x", self.base),
                "width": 4, "height": 3 })
    }

    async fn add(&self, url: &str) -> String {
        self.state
            .add_thread(url, None, None, false)
            .await
            .unwrap()
            .id
    }

    async fn run(&self) {
        while let Some((id, api)) = self.state.pop() {
            self.state.run_one(&id, api).await;
        }
    }

    /// Add the thread and fetch it.
    async fn fetched(&self) -> String {
        let id = self.add(&link()).await;
        self.run().await;
        assert_eq!(self.status(&id).await, ("ready".into(), None));
        id
    }

    async fn refresh(&self, id: &str) -> (String, Option<String>) {
        self.state.refresh(id).await.unwrap();
        self.run().await;
        self.status(id).await
    }

    async fn status(&self, id: &str) -> (String, Option<String>) {
        sqlx::query_as("SELECT fetch_status, fetch_error_code FROM slack_threads WHERE id = ?")
            .bind(id)
            .fetch_one(&self.db)
            .await
            .unwrap()
    }

    async fn view(&self, id: &str) -> store::SlackThreadView {
        store::get_view(&self.db, &self.dir, id).await.unwrap()
    }

    async fn texts(&self, id: &str) -> Vec<String> {
        self.view(id)
            .await
            .messages
            .into_iter()
            .map(|m| m.text_raw)
            .collect()
    }

    async fn exec(&self, sql: &str) {
        sqlx::query(sql).execute(&self.db).await.unwrap();
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&self.db).await.unwrap()
    }

    /// Every row of every table, without what a failed fetch may change: the
    /// thread's status.
    async fn dump(&self) -> String {
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
             AND sql NOT LIKE 'CREATE VIRTUAL%' ORDER BY name",
        )
        .fetch_all(&self.db)
        .await
        .unwrap();
        assert!(tables.contains(&"slack_messages".to_string()));
        let mut out = String::new();
        for table in tables {
            let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
                .bind(&table)
                .fetch_all(&self.db)
                .await
                .unwrap();
            let columns: Vec<String> = columns
                .into_iter()
                .filter(|c| {
                    let status = [
                        "fetch_status",
                        "fetch_error_code",
                        "fetch_error",
                        "updated_at",
                    ];
                    table != "slack_threads" || !status.contains(&c.as_str())
                })
                .map(|c| format!("quote(\"{c}\")"))
                .collect();
            let sql = format!("SELECT {} FROM \"{table}\"", columns.join(" || ',' || "));
            let mut rows: Vec<String> = sqlx::query_scalar(&sql).fetch_all(&self.db).await.unwrap();
            rows.sort();
            out.push_str(&format!("{table}\n{}\n", rows.join("\n")));
        }
        out
    }

    /// Forget the guild names (a restart), or only make them outdated.
    fn age_names(&self, forget: bool) {
        let mut map = self.state.ctx().discord.guilds.0.lock().unwrap();
        if forget {
            map.clear();
        }
        map.values_mut().for_each(|c| c.complete = false);
    }

    /// Everything stored about a thread's content.
    async fn content(&self) -> String {
        let mut out = String::new();
        for sql in [
            "SELECT json_group_array(json_array(ts, seq, user_id, bot_id, text_raw, text_vi, \
             translate_status, file_ids)) FROM slack_messages",
            "SELECT json_group_array(json_array(id, slack_file_id, download_status, file_path)) \
             FROM slack_files",
            "SELECT json_group_array(json_array(id, title, title_custom, project_id, channel_id, \
             thread_ts, thread_url, reply_count, last_reply_ts)) FROM slack_threads",
        ] {
            let s: String = sqlx::query_scalar(sql).fetch_one(&self.db).await.unwrap();
            out.push_str(&s);
        }
        out
    }
}

fn link() -> String {
    thread_url(&guild(), &thread())
}

fn message_link(channel: &str, message: u64) -> String {
    format!("{}/{message}", thread_url(&guild(), channel))
}

fn ready() -> (String, Option<String>) {
    ("ready".into(), None)
}

fn error(code: &str) -> (String, Option<String>) {
    ("error".into(), Some(code.into()))
}

#[tokio::test]
async fn thread_is_stored_in_the_slack_shape() {
    let env = Env::new().await;
    let attachment = env.file("700000000000000001", b"\x89PNG");
    env.edit(&thread(), |list| {
        let m = &mut list[1];
        m["content"] = json!(format!("**hi** <@{OWNER}> <#{}>", chan()));
        m["mentions"] = json!([{ "id": OWNER, "global_name": "Me", "avatar": null }]);
        m["attachments"] = json!([attachment]);
        m["edited_timestamp"] = json!("2026-01-02T03:04:05.678000+00:00");
        m["reactions"] = json!([
            { "emoji": { "id": null, "name": "🔥" }, "count": 2 },
            { "emoji": { "id": "9", "name": "party" }, "count": 1 },
        ]);
        let mut hook = msg(sf(1004, 0), "200000000000000009", "build done");
        hook["webhook_id"] = json!("200000000000000009");
        list.push(hook);
        let mut other_bot = msg(sf(1005, 0), "200000000000000008", "beep");
        other_bot["author"]["bot"] = json!(true);
        list.push(other_bot);
        let mut joined = msg(sf(1006, 0), ALICE, "");
        joined["type"] = json!(1);
        list.push(joined);
        let mut mine = msg(sf(1007, 0), BOT, "sent from Devdy");
        mine["author"]["bot"] = json!(true);
        list.push(mine);
    });
    let id = env.fetched().await;
    let v = env.view(&id).await;
    let s = &v.summary;
    assert_eq!(s.provider, Provider::Discord);
    assert_eq!(s.title, "Deploy broken");
    assert_eq!(s.team_id, Some(guild()));
    assert_eq!(s.workspace.as_deref(), Some("My server"));
    assert_eq!(s.workspace_domain.as_deref(), Some("discord.com"));
    assert_eq!(s.channel_id, Some(thread()));
    assert_eq!(s.channel.as_deref(), Some("dev"));
    assert_eq!(s.thread_url, Some(link()));
    assert_eq!(s.thread_ts, Some(snowflake_ts(sf(1000, 0))));
    assert_eq!(s.reply_count, 5);
    let texts: Vec<&str> = v.messages.iter().map(|m| m.text_raw.as_str()).collect();
    // Only that names were resolved; the exact mrkdwn is `markdown`'s business.
    for part in [format!("<@U{OWNER}>"), "dev".into()] {
        assert!(texts[1].contains(&part), "{}", texts[1]);
    }
    let want = [
        "deploy failed",
        texts[1],
        "looking",
        "build done",
        "beep",
        "sent from Devdy",
    ];
    assert_eq!(texts, want);
    let m = &v.messages[1];
    assert_eq!(m.user_id, Some(format!("U{ALICE}")));
    assert_eq!(m.edited_ts.as_deref(), Some("1767323045.678000"));
    let reactions: Vec<(&str, i64)> = m
        .reactions
        .iter()
        .map(|r| (r.name.as_str(), r.count))
        .collect();
    assert_eq!(reactions, [("🔥", 2), ("party", 1)]);
    // Webhooks and other bots are bots; our own bot speaks for the owner.
    for (i, bot) in [(3, "B200000000000000009"), (4, "B200000000000000008")] {
        assert_eq!(v.messages[i].bot_id.as_deref(), Some(bot));
        assert_eq!(v.messages[i].user_id, None);
    }
    let own = &v.messages[5];
    assert_eq!(own.user_id, Some(format!("U{OWNER}")));
    assert_eq!(
        (own.bot_id.as_ref(), own.subtype.as_deref()),
        (None, Some("via_bot"))
    );
    assert_eq!(own.author_name, "Me");
    let me = store::self_user_id(&env.db, Some(&guild())).await;
    assert_eq!(me, Some(format!("U{OWNER}")));
    assert!(!v.users[&format!("U{OWNER}")].is_bot);
    let activity = store::activity(&env.db).await.unwrap();
    assert_eq!(activity[&id].last_by_me, Some(true));

    // The file is there, its signed URL is not stored anywhere.
    let f = &v.files[0];
    assert_eq!(f.download_status, "done");
    assert_eq!(f.permalink, Some(link()));
    assert_eq!(
        std::fs::read(f.file_path.as_ref().unwrap()).unwrap(),
        b"\x89PNG"
    );
    assert!(!env.content().await.contains("sig=x"));

    env.mock.with(|d| {
        for (path, headers) in &d.log {
            let auth = headers.get("authorization");
            if path.starts_with("/cdn/") {
                assert!(auth.is_none(), "no token for the CDN");
            } else {
                assert_eq!(auth.unwrap(), &format!("Bot {TOKEN}"));
                assert!(headers["user-agent"]
                    .to_str()
                    .unwrap()
                    .starts_with("DiscordBot ("));
            }
        }
    });
    let text = store::prompt_text(&env.db, &env.dir, &id, false)
        .await
        .unwrap()
        .text;
    assert!(text.starts_with("[Discord] Deploy broken (id: "), "{text}");
}

#[tokio::test]
async fn root_of_every_kind_of_thread() {
    // Forum post: the first message is in the thread, nothing else is asked.
    let env = Env::new().await;
    env.set_thread(PUBLIC_THREAD, &forum());
    env.set_messages(
        &thread(),
        vec![
            msg(sf(1000, 0), ALICE, "post"),
            msg(sf(1002, 0), ALICE, "more"),
        ],
    );
    let id = env.fetched().await;
    assert_eq!(env.texts(&id).await, ["post", "more"]);
    let single = format!("/messages/{}", thread());
    let asked = || {
        env.mock
            .requests()
            .iter()
            .filter(|p| p.ends_with(&single))
            .count()
    };
    assert_eq!(asked(), 0);

    // Text channel without `referenced_message`: asked from the parent.
    env.set_thread(PUBLIC_THREAD, &chan());
    env.edit(&thread(), |l| {
        l.remove(0);
    });
    assert_eq!(env.refresh(&id).await, ready());
    assert_eq!(env.texts(&id).await, ["deploy failed", "more"]);
    assert_eq!(asked(), 1);

    // Deleted there: no root, no warning.
    env.set_messages(&chan(), vec![]);
    assert_eq!(env.refresh(&id).await, ready());
    assert_eq!(env.texts(&id).await, ["more"]);
    assert!(env.view(&id).await.summary.warnings.is_empty());

    // Private thread: never has one, so it is not asked for.
    let before = asked();
    env.set_thread(PRIVATE_THREAD, &chan());
    env.fail(format!("channels/{}/messages/{}", chan(), thread()), 403);
    assert_eq!(env.refresh(&id).await, ready());
    assert_eq!(asked(), before);
}

#[tokio::test]
async fn root_error_fails_the_fetch_and_keeps_everything() {
    let env = Env::new().await;
    let id = env.fetched().await;
    env.edit(&thread(), |l| {
        l.remove(0);
    });
    let before = env.content().await;
    let path = format!("channels/{}/messages/{}", chan(), thread());
    // Not found, but for another reason than a deleted message.
    for discord_code in [10003, 0] {
        let body = json!({ "code": discord_code });
        env.mock
            .with(|d| d.errors.insert(path.clone(), (404, body)));
        assert_eq!(env.refresh(&id).await, error("channel_not_found"));
        assert_eq!(env.content().await, before);
    }
    for (status, code) in [
        (403, "missing_access"),
        (503, "network"),
        (429, "rate_limited"),
    ] {
        env.fail(path.clone(), status);
        assert_eq!(env.refresh(&id).await, error(code));
        assert_eq!(env.content().await, before);
    }
}

#[tokio::test]
async fn message_link_leads_to_the_thread_started_from_it() {
    let m = sf(1000, 0);
    for case in ["thread field", "flag", "deleted message"] {
        let env = Env::new().await;
        env.edit(&chan(), |l| match case {
            "thread field" => l[0]["thread"] = json!({ "id": thread() }),
            "flag" => l[0]["flags"] = json!(32),
            _ => l.clear(),
        });
        let id = env.add(&message_link(&chan(), m)).await;
        env.run().await;
        assert_eq!(env.status(&id).await, ready(), "{case}");
        let s = env.view(&id).await.summary;
        assert_eq!((s.thread_url, s.channel_id), (Some(link()), Some(thread())));
    }
}

#[tokio::test]
async fn links_that_are_not_a_thread() {
    let env = Env::new().await;
    let m = sf(1000, 0);
    let plain = env.add(&message_link(&chan(), m)).await;
    let channel = env.add(&thread_url(&guild(), &chan())).await;
    env.run().await;
    assert_eq!(env.status(&plain).await, error("no_thread"));
    assert_eq!(env.status(&channel).await, error("not_a_thread"));
    // The failed channel row is not "thread X" for another of its messages.
    let other = env.add(&message_link(&chan(), sf(990, 0))).await;
    assert!(other != plain && other != channel);
    env.run().await;
    assert_eq!(env.status(&other).await, error("thread_not_found"));
    let dm = env
        .state
        .add_thread(
            "https://discord.com/channels/@me/200000000000000001",
            None,
            None,
            false,
        )
        .await;
    assert_eq!(dm.unwrap_err().code, "dm_unsupported");
    let bad = env
        .state
        .add_thread("https://discord.com/channels/abc", None, None, false)
        .await
        .unwrap_err();
    assert_eq!(bad.code, "invalid_link");
    assert!(bad.detail.contains("Discord"));
    env.mock
        .with(|d| d.channels.get_mut(&chan()).unwrap()["type"] = json!(1));
    assert_eq!(env.refresh(&channel).await, error("dm_unsupported"));
}

#[tokio::test]
async fn api_errors_have_codes_and_never_the_token() {
    let env = Env::new().await;
    let id = env.fetched().await;
    let before = env.content().await;
    for (status, code) in [
        (401, "invalid_auth"),
        (403, "missing_access"),
        (404, "channel_not_found"),
        (429, "rate_limited"),
        (502, "network"),
        (400, "discord_error"),
    ] {
        env.fail(format!("channels/{}", thread()), status);
        assert_eq!(env.refresh(&id).await, error(code));
        let detail = env.view(&id).await.summary.fetch_error.unwrap();
        assert!(!detail.contains(TOKEN));
    }
    env.mock.with(|d| d.errors.clear());
    env.fail(format!("channels/{}/messages", thread()), 404);
    assert_eq!(env.refresh(&id).await, error("thread_not_found"));
    assert_eq!(env.content().await, before);
}

/// D6: HTTP 200 without content never replaces what is stored.
#[tokio::test]
async fn missing_history_or_intent_writes_nothing() {
    let env = Env::new().await;
    let id = env.fetched().await;
    let before = env.content().await;

    // No Read Message History: an empty list.
    let messages = env.mock.with(|d| d.messages.remove(&thread()).unwrap());
    assert_eq!(env.refresh(&id).await, error("missing_history"));
    assert_eq!(env.content().await, before);
    env.set_messages(&thread(), messages);

    // Intent off before the fetch: nothing else is even asked.
    env.mock.with(|d| {
        d.flags = vec![0];
        d.log.clear();
    });
    assert_eq!(env.refresh(&id).await, error("content_intent_off"));
    assert!(env
        .mock
        .requests()
        .iter()
        .all(|p| !p.contains("/channels/")));

    // Off while fetching.
    env.mock.with(|d| d.flags = vec![INTENT, 0]);
    assert_eq!(env.refresh(&id).await, error("content_intent_off"));
    assert_eq!(env.content().await, before);

    // The LIMITED flag is enough.
    env.mock.with(|d| d.flags = vec![1 << 19]);
    assert_eq!(env.refresh(&id).await, ready());
}

/// D6, second guard: the flags say on, but the content is gone.
#[tokio::test]
async fn blank_content_of_known_messages_writes_nothing() {
    let env = Env::new().await;
    let id = env.fetched().await;
    let before = env.content().await;
    let blank = |l: &mut Vec<Value>| {
        for m in l {
            m["content"] = json!("");
            if let Some(r) = m.get_mut("referenced_message") {
                r["content"] = json!("");
            }
        }
    };
    env.edit(&thread(), blank);
    // Content of a message mentioning the bot always arrives: not a sign of life.
    env.edit(&thread(), |l| {
        l[1]["content"] = json!("hey bot");
        l[1]["mentions"] = json!([{ "id": BOT, "username": "Devdy bot" }]);
    });
    assert_eq!(env.refresh(&id).await, error("content_intent_off"));
    assert_eq!(env.content().await, before);
    // One real message with content: the rest really is blank.
    env.edit(&thread(), |l| l[2]["content"] = json!("still here"));
    assert_eq!(env.refresh(&id).await, ready());
}

#[test]
fn stickers_and_forwards_are_not_lost_content() {
    let ts = vec!["1".to_string()];
    let stored = |text_raw: &str| {
        let s = StoredMessage {
            user_id: None,
            text_raw: text_raw.into(),
            file_ids: vec![],
        };
        HashMap::from([("1".to_string(), s)])
    };
    let blank = msg(1, ALICE, "");
    assert!(lost_content(
        &stored("x"),
        &ts,
        std::slice::from_ref(&blank),
        BOT
    ));
    assert!(!lost_content(
        &stored(""),
        &ts,
        std::slice::from_ref(&blank),
        BOT
    ));
    assert!(!lost_content(&stored("x"), &ts, &[msg(1, BOT, "")], BOT));
    for (key, v) in [
        ("sticker_items", json!([{ "name": "wave" }])),
        ("message_snapshots", json!([{}])),
        ("attachments", json!([{}])),
        ("embeds", json!([{}])),
        ("poll", json!({})),
    ] {
        let mut m = blank.clone();
        m[key] = v;
        assert!(!lost_content(&stored("x"), &ts, &[m], BOT), "{key}");
    }
}

/// `n` messages after the root, one per 10 ms.
fn long_thread(n: u64) -> Vec<Value> {
    (1..=n)
        .map(|i| msg(sf(1000 + i * 10, 0), ALICE, &format!("m{i}")))
        .collect()
}

#[tokio::test]
async fn a_failing_page_writes_nothing() {
    let env = Env::new().await;
    let id = env.fetched().await;
    let before = env.content().await;
    env.set_messages(&thread(), long_thread(250));
    env.mock.with(|d| {
        d.log.clear();
        let path = format!("channels/{}/messages", thread());
        d.later_errors.insert(path, (2, 500));
    });
    assert_eq!(env.refresh(&id).await, error("network"));
    assert_eq!(env.content().await, before);
    env.mock.with(|d| d.later_errors.clear());
    assert_eq!(env.refresh(&id).await, ready());
    let texts = env.texts(&id).await;
    assert_eq!(texts.len(), 251);
    assert_eq!(
        (texts[0].as_str(), texts[1].as_str()),
        ("deploy failed", "m1")
    );
    assert_eq!(texts[250], "m250");
}

/// Losing Read Message History in the middle of a fetch answers `200 []`, which
/// must not pass for the end of the thread, also when the permission is back
/// right after.
#[tokio::test]
async fn losing_history_access_between_pages_writes_nothing() {
    for (kind, parent) in [
        (PRIVATE_THREAD, chan()),
        (PUBLIC_THREAD, chan()),
        (PUBLIC_THREAD, forum()),
    ] {
        let env = Env::new().await;
        env.set_thread(kind, &parent);
        let mut list = long_thread(250);
        if parent == forum() {
            list.push(msg(sf(1000, 0), ALICE, "post"));
        }
        env.set_messages(&thread(), list);
        let id = env.fetched().await;
        let root = usize::from(kind != PRIVATE_THREAD);
        assert_eq!(env.texts(&id).await.len(), 250 + root);
        let before = env.dump().await;
        let path = format!("channels/{}/messages", thread());
        for blind in [2..usize::MAX, 3..usize::MAX, 2..3, 3..4] {
            env.mock.with(|d| {
                d.log.clear();
                d.blind.insert(path.clone(), blind.clone());
            });
            let case = format!("type {kind} in {parent}, blind for {blind:?}");
            assert_eq!(env.refresh(&id).await, error("missing_history"), "{case}");
            assert_eq!(env.dump().await, before, "{case}");
        }
        // Really deleted messages still go.
        env.mock.with(|d| d.blind.clear());
        env.edit(&thread(), |l| l.retain(|m| m["content"] != "m1"));
        assert_eq!(env.refresh(&id).await, ready());
        assert_eq!(env.texts(&id).await.len(), 249 + root);
    }
}

/// The end of a private thread has no first message to tell it by, not even
/// when it falls on a page boundary.
#[tokio::test]
async fn end_of_a_private_thread_is_found_on_page_boundaries() {
    for n in [1, 99, 100, 101, 199, 200] {
        let env = Env::new().await;
        env.set_thread(PRIVATE_THREAD, &chan());
        env.set_messages(&thread(), long_thread(n));
        let id = env.fetched().await;
        let want: Vec<String> = (1..=n).map(|i| format!("m{i}")).collect();
        assert_eq!(env.texts(&id).await, want);
        assert!(env.view(&id).await.summary.warnings.is_empty());
    }
}

/// A thread over 1,000 messages: the newest 1,000 + the root, and what was
/// stored before stays.
#[tokio::test]
async fn truncated_thread_keeps_stored_messages() {
    let env = Env::new().await;
    let on_disk = env.file("700000000000000001", b"one");
    let lost = env.file("700000000000000002", b"two");
    let mut list = long_thread(1000);
    list[0]["attachments"] = json!([on_disk]);
    list[1]["attachments"] = json!([lost]);
    env.mock.with(|d| d.cdn.remove("700000000000000002"));
    env.set_messages(&thread(), list);
    let id = env.fetched().await;
    let s = env.view(&id).await.summary;
    // The starter message + exactly 1,000: nothing is cut.
    assert_eq!(
        (s.reply_count, s.warnings),
        (1000, vec!["files_partial".to_string()])
    );
    env.exec("UPDATE slack_files SET download_status = 'pending' WHERE download_status = 'error'")
        .await;

    // 20 more; the cut would fall between two messages of one millisecond.
    env.edit(&thread(), |l| {
        let mut all = long_thread(1020);
        all[..1000].clone_from_slice(l);
        all[20] = msg(sf(1000 + 200, 7), ALICE, "m21");
        *l = all;
    });
    let calls = env.engine.calls();
    assert_eq!(env.refresh(&id).await, ready());
    let v = env.view(&id).await;
    assert!(v.summary.warnings.contains(&"truncated".to_string()));
    let texts: Vec<&str> = v.messages.iter().map(|m| m.text_raw.as_str()).collect();
    assert_eq!(&texts[..3], ["deploy failed", "m1", "m2"]);
    assert_eq!(texts.last(), Some(&"m1020"));
    assert!(
        texts.contains(&"m20"),
        "the stored half of the cut pair stays"
    );
    assert_eq!(v.summary.reply_count as usize, texts.len() - 1);
    let seqs: Vec<i64> = v.messages.iter().map(|m| m.seq).collect();
    assert_eq!(seqs, (0..texts.len() as i64).collect::<Vec<_>>());
    assert!(v.messages.windows(2).all(|w| w[0].ts < w[1].ts));
    // Only the new messages went to the translator.
    let prompts = env.engine.prompts.lock().unwrap()[calls..].join("\n");
    assert!(prompts.contains("m1020") && !prompts.contains("m999"));
    // Files of kept messages: the one on disk stays, the other is given up.
    let status: Vec<(&str, bool)> = v
        .files
        .iter()
        .map(|f| (f.download_status.as_str(), f.file_path.is_some()))
        .collect();
    assert_eq!(status, [("done", true), ("unavailable", false)]);
}

/// A forum post whose first message is older than the window asks for it in
/// the thread itself.
#[tokio::test]
async fn forum_post_over_the_limit_keeps_its_first_message() {
    let env = Env::new().await;
    env.set_thread(PUBLIC_THREAD, &forum());
    let mut list = long_thread(1205);
    list.push(msg(sf(1000, 0), ALICE, "post"));
    env.set_messages(&thread(), list);
    let id = env.fetched().await;
    let v = env.view(&id).await;
    assert_eq!(v.messages.len(), 1001);
    assert_eq!(v.messages[0].text_raw, "post");
    assert_eq!(v.messages[1].text_raw, "m206");
    assert!(v.summary.warnings.contains(&"truncated".to_string()));
    let single = format!("/channels/{0}/messages/{0}", thread());
    assert!(env.mock.requests().iter().any(|p| p.ends_with(&single)));
}

#[tokio::test]
async fn refresh_translates_only_new_messages() {
    let env = Env::new().await;
    let id = env.fetched().await;
    let calls = env.engine.calls();
    assert_eq!(env.refresh(&id).await, ready());
    assert_eq!(env.engine.calls(), calls);
    env.edit(&thread(), |l| l.push(msg(sf(1010, 0), ALICE, "fresh one")));
    assert_eq!(env.refresh(&id).await, ready());
    let prompts = env.engine.prompts.lock().unwrap()[calls..].join("\n");
    assert!(prompts.contains("fresh one") && !prompts.contains("any news"));
}

/// The setting is missing after an upgrade: Discord threads are not translated
/// unless asked, whatever Slack's setting says.
#[tokio::test]
async fn discord_is_not_translated_by_default() {
    let env = Env::new().await;
    sqlx::query("DELETE FROM settings WHERE key = 'discordAutoTranslate'")
        .execute(&env.db)
        .await
        .unwrap();
    crate::remote::set_setting(&env.db, "slackAutoTranslate", "true")
        .await
        .unwrap();
    let id = env.fetched().await;
    assert_eq!(env.engine.calls(), 0);
    let v = env.view(&id).await;
    assert_eq!(v.summary.untranslated_count, v.messages.len() as i64);
    let requests = env.mock.requests().len();
    env.state.translate(&id).await.unwrap();
    env.state.run_one(&id, false).await;
    assert_eq!(env.view(&id).await.summary.untranslated_count, 0);
    assert_eq!(env.mock.requests().len(), requests);
}

#[tokio::test]
async fn deleting_the_thread_stops_the_fetch_between_pages() {
    let env = Env::new().await;
    env.set_messages(&thread(), long_thread(300));
    let id = env.add(&link()).await;
    let (started, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    env.mock
        .with(|d| d.hold = Some(("before=".into(), started.clone(), release.clone())));
    let (st, pid) = (env.state.clone(), id.clone());
    let run = tokio::spawn(async move { job::run_job(st.ctx(), &pid, Default::default()).await });
    started.notified().await;
    env.state.delete(&[id]).await.unwrap();
    release.notify_one();
    assert_eq!(run.await.unwrap(), job::JobEnd::Deleted);
    let pages = env
        .mock
        .requests()
        .iter()
        .filter(|p| p.contains("/messages?"))
        .count();
    assert_eq!(pages, 2, "no page after the delete");
    assert_eq!(env.count("SELECT COUNT(*) FROM slack_messages").await, 0);
}

/// Pasting the link of a message of a stored thread finds the thread.
#[tokio::test]
async fn pasted_message_link_reuses_the_stored_thread() {
    let env = Env::new().await;
    let file = env.file("700000000000000001", b"one");
    env.edit(&thread(), |l| l[1]["attachments"] = json!([file]));
    let id = env.fetched().await;
    store::rename(&env.db, &id, "My name").await.unwrap();
    store::set_project(&env.db, &id, Some("p1")).await.unwrap();
    let before = env.content().await;
    for url in [
        message_link(&thread(), sf(1002, 0)), // a message inside the thread
        message_link(&chan(), sf(1000, 0)),   // the message it started from
        link(),
    ] {
        let r = env
            .state
            .add_thread(&url, Some("p2"), None, false)
            .await
            .unwrap();
        assert_eq!(
            (r.id.as_str(), r.status),
            (id.as_str(), "existing"),
            "{url}"
        );
        env.run().await;
        assert_eq!(env.status(&id).await, ready());
        assert_eq!(env.content().await, before, "{url}");
    }
    // A fetch right after the intent went off changes nothing either.
    env.mock.with(|d| d.flags = vec![0]);
    env.add(&link()).await;
    env.run().await;
    assert_eq!(env.status(&id).await, error("content_intent_off"));
    assert_eq!(env.content().await, before);
}

#[tokio::test]
async fn link_lookup_prefers_the_exact_link_then_thread_x_then_m() {
    let env = Env::new().await;
    *env.token.lock().unwrap() = None;
    let m = sf(2000, 0);
    let pasted = message_link(&thread(), m);
    let by_m = env.add(&thread_url(&guild(), &m.to_string())).await;
    assert_eq!(env.add(&pasted).await, by_m);
    // Not fetched yet, X could be a plain channel.
    let by_x = env.add(&link()).await;
    assert_ne!(by_x, by_m);
    assert_eq!(env.add(&pasted).await, by_m);
    sqlx::query(
        "INSERT INTO slack_messages (thread_id, ts, seq, text_raw, src_hash, translate_status) \
         VALUES (?, '1', 0, 'x', '', 'done')",
    )
    .bind(&by_x)
    .execute(&env.db)
    .await
    .unwrap();
    assert_eq!(env.add(&pasted).await, by_x);
    sqlx::query(
        "INSERT INTO slack_threads (id, created_at, updated_at, channel_id, thread_ts, thread_url) \
         VALUES ('exact', '', '', ?, ?, ?)",
    )
    .bind(thread())
    .bind(snowflake_ts(m))
    .bind(&pasted)
    .execute(&env.db)
    .await
    .unwrap();
    assert_eq!(env.add(&pasted).await, "exact");
}

#[tokio::test]
async fn token_is_checked_per_service() {
    let env = Env::new().await;
    *env.token.lock().unwrap() = None;
    let url = message_link(&chan(), sf(1000, 0));
    let r = env.state.add_thread(&url, None, None, false).await.unwrap();
    assert_eq!(r.error_code.as_deref(), Some("no_token"));
    let s = env.view(&r.id).await.summary;
    assert_eq!(
        s.fetch_error.as_deref(),
        Some("no Discord bot token configured")
    );
    assert_eq!(s.title, "Discord thread");
    assert_eq!(env.refresh(&r.id).await, error("no_token"));
    // A Slack link misses its own token, whatever Discord has.
    *env.token.lock().unwrap() = Some(TOKEN.into());
    let slack = "https://malme.slack.com/archives/C0B83GHDTFG/p1789877283026359";
    let slack = env
        .state
        .add_thread(slack, None, None, false)
        .await
        .unwrap();
    assert_eq!(slack.error_code.as_deref(), Some("no_token"));
    let s = env.view(&slack.id).await.summary;
    assert_eq!(s.fetch_error.as_deref(), Some("no Slack token configured"));
    assert_eq!(
        (s.title.as_str(), s.provider),
        ("Slack thread", Provider::Slack)
    );

    // With the token, the same link is the same row, and now loads.
    env.edit(&chan(), |l| l[0]["flags"] = json!(32));
    assert_eq!(env.add(&url).await, r.id);
    env.run().await;
    assert_eq!(env.status(&r.id).await, ready());
}

/// A link that only turns out to be a stored thread once fetched: the stored
/// row stays and gains the session, the project and the chosen title.
#[tokio::test]
async fn duplicate_found_while_fetching_merges_into_the_stored_row() {
    let env = Env::new().await;
    env.edit(&chan(), |l| l[0]["flags"] = json!(32));
    let dup = env.add(&message_link(&chan(), sf(1000, 0))).await;
    env.state.pop();
    env.state.queue.lock().unwrap().running.clear();
    // Thread row written by another path (device sync), so not found above.
    let stored = {
        let canonical = DiscordLink {
            guild_id: guild(),
            channel_id: thread(),
            message_id: None,
        };
        sqlx::query(
            "INSERT INTO slack_threads (id, title, created_at, updated_at, channel_id, thread_ts, \
             thread_url, fetch_status) VALUES ('stored', 'auto', '2020', '2020', ?, ?, ?, 'ready')",
        )
        .bind(thread())
        .bind(canonical.to_thread_link().thread_ts)
        .bind(link())
        .execute(&env.db)
        .await
        .unwrap();
        "stored"
    };
    sqlx::query(
        "INSERT INTO slack_messages (thread_id, ts, seq, text_raw, text_vi, src_hash, \
         translate_status) VALUES ('stored', ?, 0, 'deploy failed', 'kept', ?, 'done')",
    )
    .bind(snowflake_ts(sf(1000, 0)))
    .bind(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
        "deploy failed",
    )))
    .execute(&env.db)
    .await
    .unwrap();
    store::rename(&env.db, &dup, "Chosen").await.unwrap();
    store::set_project(&env.db, &dup, Some("p1")).await.unwrap();
    env.exec(
        "INSERT INTO runs (id, project_id, type, status, created_at) \
         VALUES ('r1', 'p1', 'session', 'done', '2026')",
    )
    .await;
    run_links::link(&env.db, &dup, "r1", "manual")
        .await
        .unwrap();

    // A failing fetch merges nothing.
    env.mock.with(|d| d.flags = vec![INTENT, 0]);
    env.state.run_one(&dup, false).await;
    assert_eq!(env.count("SELECT COUNT(*) FROM slack_threads").await, 2);

    env.mock.with(|d| d.flags = vec![INTENT]);
    env.state.run_one(&dup, false).await;
    env.run().await;
    assert_eq!(env.count("SELECT COUNT(*) FROM slack_threads").await, 1);
    let v = env.view(stored).await;
    assert_eq!(v.summary.title, "Chosen");
    assert_eq!(v.summary.project_id.as_deref(), Some("p1"));
    assert_eq!(v.summary.linked_run_count, 1);
    assert_eq!(v.messages[0].text_vi.as_deref(), Some("kept"));
    assert_eq!(v.messages.len(), 3);
}

#[tokio::test]
async fn reply_is_refused_without_a_request() {
    let env = Env::new().await;
    let id = env.fetched().await;
    let before = env.mock.requests().len();
    let e = env.state.post_reply(&id, "hello").await.unwrap_err();
    assert_eq!(e.code, "reply_unsupported");
    assert_eq!(env.mock.requests().len(), before);
}

#[tokio::test]
async fn names_are_optional_and_cached() {
    let env = Env::new().await;
    for path in ["", "/channels", "/roles"] {
        env.fail(format!("guilds/{}{path}", guild()), 403);
    }
    let id = env.fetched().await;
    let s = env.view(&id).await.summary;
    assert_eq!((s.workspace, s.channel), (None, Some(thread())));
    env.mock.with(|d| d.errors.clear());
    assert_eq!(env.refresh(&id).await, ready());
    let named = |s: store::SlackThreadSummary| (s.workspace.unwrap(), s.channel.unwrap());
    let want = ("My server".to_string(), "dev".to_string());
    assert_eq!(named(env.view(&id).await.summary), want);
    let guild_requests = || {
        env.mock
            .requests()
            .iter()
            .filter(|p| p.contains("/guilds/"))
            .count()
    };
    let before = guild_requests();
    assert_eq!(env.refresh(&id).await, ready());
    assert_eq!(guild_requests(), before);
}

/// Names that can't be read right now must not turn into ids: that would be new
/// text, without its translation.
#[tokio::test]
async fn failing_name_lookups_keep_text_and_translation() {
    let env = Env::new().await;
    env.edit(&thread(), |l| {
        l[1]["content"] = json!(format!("see <#{}> <@&5>", chan()));
    });
    let id = env.fetched().await;
    let m = env.view(&id).await.messages.swap_remove(1);
    assert!(m.text_raw.contains("dev") && m.text_raw.contains("Admin"));
    assert!(m.text_vi.is_some());
    let before = env.content().await;
    let calls = env.engine.calls();
    for part in ["", "/channels", "/roles"] {
        for (status, code) in [(503, "network"), (429, "rate_limited")] {
            env.mock.with(|d| d.errors.clear());
            env.age_names(false);
            assert_eq!(env.refresh(&id).await, ready());
            env.fail(format!("guilds/{}{part}", guild()), status);
            // Outdated names are still good.
            env.age_names(false);
            assert_eq!(env.refresh(&id).await, ready(), "{part} {status}");
            assert_eq!(env.content().await, before);
            // None at all: the fetch fails.
            env.age_names(true);
            assert_eq!(env.refresh(&id).await, error(code), "{part} {status}");
            assert_eq!(env.content().await, before);
        }
    }
    assert_eq!(env.engine.calls(), calls);
}

/// Losing the right to read names does not undo the ones already known, however
/// often the thread is refreshed.
#[tokio::test]
async fn names_that_may_no_longer_be_read_are_kept() {
    for status in [403, 404] {
        let env = Env::new().await;
        env.edit(&thread(), |l| {
            l[1]["content"] = json!(format!("see <#{}> <@&5>", chan()));
        });
        let id = env.fetched().await;
        let first = env.view(&id).await;
        let m = &first.messages[1];
        assert!(m.text_raw.contains("dev") && m.text_raw.contains("Admin"));
        assert!(m.text_vi.is_some());
        let before = env.content().await;
        let calls = env.engine.calls();
        for part in ["/channels", "/roles", ""] {
            env.fail(format!("guilds/{}{part}", guild()), status);
            env.age_names(false);
            for _ in 0..2 {
                assert_eq!(env.refresh(&id).await, ready(), "{part} {status}");
                assert_eq!(env.content().await, before, "{part} {status}");
            }
        }
        assert_eq!(env.engine.calls(), calls);
        let s = env.view(&id).await.summary;
        assert_eq!(
            (s.workspace, s.channel),
            (first.summary.workspace, first.summary.channel)
        );
    }
}

/// The bot's owner can come without a profile (a team's); their own messages
/// or a mention have it.
#[test]
fn owner_profile_is_completed_from_the_messages() {
    let mut app = AppInfo {
        app_id: "1".into(),
        bot_user_id: BOT.into(),
        bot_name: "bot".into(),
        owner_id: Some(OWNER.into()),
        owner_name: None,
        owner_avatar_url: None,
        content_intent: true,
    };
    let mut m = msg(1, OWNER, "hi");
    m["author"]["global_name"] = json!("Me");
    m["author"]["avatar"] = json!("abc");
    let got = users(&[m.clone()], &app);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].display_name.as_deref(), Some("Me"));
    assert!(got[0].avatar_url.as_ref().unwrap().ends_with("/abc.png"));
    app.owner_name = Some("From the app".into());
    let got = users(&[m], &app);
    assert_eq!(got[0].display_name.as_deref(), Some("From the app"));
}

/// The Keychain may ask the user first: meanwhile the runtime keeps going.
#[tokio::test]
async fn reading_the_token_does_not_block_the_runtime() {
    let (send, receive) = std::sync::mpsc::channel::<()>();
    let receive = Mutex::new(receive);
    let ctx = DiscordCtx::new(
        DiscordHttp::default(),
        Arc::new(move || {
            let waited = receive.lock().unwrap().recv_timeout(Duration::from_secs(5));
            Ok(waited.is_ok().then(|| TOKEN.to_string()))
        }),
    );
    // On this single-threaded runtime, `send` only runs if the read is elsewhere.
    let (token, _) = tokio::join!(ctx.token(), async { send.send(()) });
    assert_eq!(token.unwrap().as_deref(), Some(TOKEN));
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuffer {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Every level of the log, over fetches that work and fail, has no token.
#[tokio::test]
async fn token_is_never_logged_or_stored() {
    let logs = LogBuffer::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    // While there is only one subscriber, `tracing` decides for good whether a
    // log statement is enabled by the thread that reaches it first, which can
    // be another test's. A second one makes it ask all of them.
    let _other = tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .finish(),
    );
    let _guard = tracing::subscriber::set_default(subscriber);
    let env = Env::new().await;
    let id = env.fetched().await;
    for status in [401, 403, 404, 429, 400, 503] {
        // The body has the token too, as a hostile server's could.
        env.fail(format!("channels/{}", thread()), status);
        assert_eq!(env.refresh(&id).await.0, "error");
        assert!(!env.dump().await.contains(TOKEN));
        let s = env.view(&id).await.summary;
        assert!(!s.fetch_error.unwrap().contains(TOKEN));
    }
    let e = env.state.post_reply(&id, "x").await.unwrap_err();
    assert!(!e.to_string().contains(TOKEN));
    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("slack_thread_job_failed"));
    assert!(!logs.contains(TOKEN));
}

#[tokio::test]
async fn avatars_only_come_from_the_cdn() {
    let env = Env::new().await;
    let ctx = env.state.ctx();
    env.mock.with(|d| {
        d.cdn.insert("a.png".into(), b"img".to_vec());
        d.cdn.insert("out.png".into(), b"redirect".to_vec());
    });
    let get = |provider, url: String| async move {
        files::ensure_avatar(ctx, provider, "1", "U1", &url).await
    };
    let rel = get(Provider::Discord, format!("{}/cdn/a.png", env.base))
        .await
        .unwrap();
    assert_eq!(std::fs::read(env.dir.join(rel)).unwrap(), b"img");
    for url in [
        format!("{}/cdn/out.png", env.base),
        "https://example.com/a.png".into(),
        "https://cdn.discordapp.com.evil.test/a.png".into(),
    ] {
        assert_eq!(get(Provider::Discord, url).await, None);
    }
    env.mock
        .with(|d| assert!(d.log.iter().all(|(_, h)| !h.contains_key("authorization"))));
    let user = json!({ "id": "5", "avatar": "a_1f" });
    let url = avatar_url(&user).unwrap();
    assert_eq!(url, "https://cdn.discordapp.com/avatars/5/a_1f.png");
    assert_eq!(avatar_url(&json!({ "id": "5", "avatar": "../x" })), None);
}

#[tokio::test]
async fn startup_retries_transient_discord_errors_only() {
    let env = Env::new().await;
    let id = env.fetched().await;
    for (code, retried) in [
        ("no_token", true),
        ("invalid_auth", true),
        ("network", true),
        ("rate_limited", true),
        ("missing_access", false),
        ("missing_history", false),
        ("content_intent_off", false),
        ("discord_error", false),
    ] {
        sqlx::query("UPDATE slack_threads SET fetch_status = 'error', fetch_error_code = ?")
            .bind(code)
            .execute(&env.db)
            .await
            .unwrap();
        env.state.startup_recover().await;
        assert_eq!(env.state.pop().is_some(), retried, "{code}");
        env.state.queue.lock().unwrap().running.clear();
        let status = if retried { "pending" } else { "error" };
        assert_eq!(env.status(&id).await.0, status, "{code}");
    }
}

/// Backup / device sync carry the thread; the next fetch keeps translations.
#[tokio::test]
async fn backup_round_trip_keeps_the_thread_usable() {
    use crate::commands::settings_backup::{collect_slack, import_slack_thread, SlackThreadEntry};
    let env = Env::new().await;
    let file = env.file("700000000000000001", b"one");
    env.edit(&thread(), |l| l[1]["attachments"] = json!([file]));
    env.fetched().await;
    let (threads, _, _) = collect_slack(&env.db, None).await.unwrap();
    let exported = serde_json::to_string(&threads[0]).unwrap();
    assert!(!exported.contains(TOKEN) && !exported.contains("sig=x"));
    let entry: SlackThreadEntry = serde_json::from_str(&exported).unwrap();

    let other = Env::new().await;
    let file = other.file("700000000000000001", b"one");
    other.edit(&thread(), |l| l[1]["attachments"] = json!([file]));
    let (_, id) = import_slack_thread(&other.db, &entry).await.unwrap();
    assert_eq!(other.view(&id).await.summary.provider, Provider::Discord);
    // The same link is the same thread there.
    assert_eq!(other.add(&link()).await, id);
    other.run().await;
    assert_eq!(other.status(&id).await, ready());
    assert_eq!(other.engine.calls(), 0, "translations came along");
    let v = other.view(&id).await;
    assert_eq!(v.messages[1].text_vi.as_deref(), Some("VI:any news?"));
    assert_eq!(v.files[0].download_status, "done");
}

#[test]
fn notification_names_the_service() {
    use crate::slack_threads::job_finished_text;
    let text = |p, ready| job_finished_text(p, "T", ready);
    assert_eq!(text(Provider::Slack, true), "Đã dịch xong thread Slack: T");
    assert_eq!(
        text(Provider::Discord, false),
        "Không lấy được thread Discord: T"
    );
}
