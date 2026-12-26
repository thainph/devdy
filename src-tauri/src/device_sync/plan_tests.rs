//! Tests of `device_sync::plan`: the decision table end to end on a real (in-memory) DB, the
//! writers through a sync, the base, undo and retention.

use super::*;
use crate::commands::settings_backup as backup;
use crate::device_sync::apply::*;
use crate::device_sync::bundle::SyncWarning;
use serde_json::{json, Value};
use std::collections::BTreeSet;

const K: [u8; 32] = [9u8; 32];

fn keep_ok(_: &str, _: &str) -> Result<(), String> {
    Ok(())
}
fn keep_fails(_: &str, _: &str) -> Result<(), String> {
    Err("keychain locked".to_string())
}
fn kept_none(_: &str) -> Option<String> {
    None
}
fn forget_none(_: &[String]) {}

/// An undo-secrets store that keeps nothing (the tests have no Keychain).
fn no_store() -> UndoSecrets<'static> {
    UndoSecrets {
        save: &keep_ok,
        get: &kept_none,
        forget: &forget_none,
    }
}
const SRC: &str = "dev-a";

/// A file database in WAL mode like the app's: each item transaction opens its own connection
/// to it (an in-memory database would be a different one per connection).
async fn test_db() -> Db {
    let path = std::env::temp_dir().join(format!("devdy-sync-db-{}.db", uuid::Uuid::new_v4()));
    let opts = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(std::time::Duration::from_secs(10));
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    pool
}

async fn exec(db: &Db, sqls: &[&str]) {
    for sql in sqls {
        sqlx::query(sql).execute(db).await.unwrap();
    }
}

async fn count(db: &Db, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db).await.unwrap()
}

async fn text(db: &Db, sql: &str) -> Option<String> {
    sqlx::query_scalar(sql).fetch_optional(db).await.unwrap()
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("devdy-sync-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn env(dir: &std::path::Path) -> ApplyEnv<'static> {
    ApplyEnv {
        app: None,
        app_data: Some(dir.to_path_buf()),
        secrets: false,
        tx: Default::default(),
    }
}

fn cats_of(keys: &[&str]) -> SyncCategories {
    let mut c = SyncCategories::default();
    for k in keys {
        let cat = Category::ALL.into_iter().find(|c| c.key() == *k).unwrap();
        set_category(&mut c, cat);
    }
    c
}

fn payload(categories: SyncCategories, sections: Value) -> SyncPayload {
    let mut bundle = json!({ "format": "devdy-settings-backup", "version": 1, "exported_at": "" });
    for (k, v) in sections.as_object().unwrap() {
        bundle[k] = v.clone();
    }
    SyncPayload {
        format: "devdy-device-sync".into(),
        version: 1,
        categories,
        bundle: serde_json::from_value(bundle).unwrap(),
        ..Default::default()
    }
}

fn todo(id: &str, text: &str, project: Option<&str>) -> Value {
    json!({
        "id": id, "text": text, "done": false, "position": 0, "created_at": "c",
        "due_date": "2026-11-05",
        "project": project.map(|p| json!({ "name": p, "path": format!("/source/{p}") })),
        "focus": { "due_time": "09:30", "priority": 1, "status": "todo" },
    })
}

fn note(id: &str, content: &str, updated: &str) -> Value {
    json!({ "id": id, "title": id, "content": content, "position": 0, "created_at": "c", "updated_at": updated })
}

async fn analyze(db: &Db, dir: &std::path::Path, p: SyncPayload, ticked: &SyncCategories) -> Plan {
    prepare_plan(&env(dir), db, p, ticked, SRC, "mac-a", &K, &BTreeMap::new())
        .await
        .unwrap()
}

fn decisions(plan: &Plan) -> Vec<(String, Decision)> {
    plan.items
        .iter()
        .map(|i| (format!("{}/{}", i.kind, i.key), i.decision))
        .collect()
}

fn decision_of(plan: &Plan, id: &str) -> Decision {
    plan.items
        .iter()
        .find(|i| conflict_id(i.kind, &i.key) == id)
        .unwrap_or_else(|| panic!("no {id} in {:?}", decisions(plan)))
        .decision
}

fn all(plan: &Plan, side: Side) -> HashMap<String, Side> {
    plan.items
        .iter()
        .filter(|i| matches!(i.decision, Decision::Conflict(_)))
        .map(|i| (conflict_id(i.kind, &i.key), side))
        .collect()
}

async fn apply(
    db: &Db,
    dir: &std::path::Path,
    plan: Plan,
    choices: HashMap<String, Side>,
) -> SyncReport {
    apply_plan(&env(dir), db, plan, &choices, "dev-b-0000", &K, &no_store())
        .await
        .unwrap()
}

/// Analyse + apply, every conflict resolved with `side`.
async fn sync(
    db: &Db,
    dir: &std::path::Path,
    p: SyncPayload,
    ticked: &SyncCategories,
    side: Side,
) -> SyncReport {
    let plan = analyze(db, dir, p, ticked).await;
    let choices = all(&plan, side);
    apply(db, dir, plan, choices).await
}

fn counts<'a>(report: &'a SyncReport, kind: &str) -> &'a SyncCounts {
    report
        .counts
        .get(kind)
        .unwrap_or_else(|| panic!("no {kind} in {report:?}"))
}

use crate::device_sync::versioning::ConflictReason::*;

#[tokio::test]
async fn first_sync_creates_records_equal_and_asks_on_differences() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO notes (id, title, content, position, created_at, updated_at) VALUES ('same', 'same', 'x', 0, 'c', 'u1')",
        "INSERT INTO notes (id, title, content, position, created_at, updated_at) VALUES ('diff', 'diff', 'mine', 0, 'c', '2026-12-02')",
        "INSERT INTO notes (id, title, content, position, created_at, updated_at) VALUES ('old', 'old', 'mine', 0, 'c', '2026-12-09')",
        "INSERT INTO notes (id, title, content, position, created_at, updated_at) VALUES ('local', 'local', 'only here', 0, 'c', 'u')",
    ]).await;
    let cats = cats_of(&["notes"]);
    // Equal except a timestamp sync rewrites: still equal.
    let p = payload(
        cats.clone(),
        json!({ "notes": [
            note("same", "x", "u2"), note("diff", "theirs", "2026-12-05"), note("old", "theirs", "2026-12-01"),
            note("new", "fresh", "u"),
        ]}),
    );
    let plan = analyze(&db, &dir, p, &cats).await;
    assert!(plan.first_sync);
    assert_eq!(decision_of(&plan, "notes/same"), Decision::RecordBase);
    assert_eq!(decision_of(&plan, "notes/new"), Decision::Create);
    assert_eq!(
        decision_of(&plan, "notes/diff"),
        Decision::Conflict(FirstSync)
    );
    assert_eq!(decision_of(&plan, "notes/local"), Decision::Keep);
    let summary = plan.summary();
    let diff = summary
        .conflicts
        .iter()
        .find(|c| c.id == "notes/diff")
        .unwrap();
    // Newer updated_at suggested: A here, B for 'old'.
    assert_eq!(diff.suggested, Side::A);
    assert_eq!(diff.changed, vec!["content".to_string()]);
    assert_eq!(diff.a.as_ref().unwrap().fields["content"], "theirs");
    assert_eq!(diff.b.as_ref().unwrap().fields["content"], "mine");
    let old = summary
        .conflicts
        .iter()
        .find(|c| c.id == "notes/old")
        .unwrap();
    assert_eq!(old.suggested, Side::B);
    let c = &summary.categories[0];
    assert_eq!(
        (c.category.as_str(), c.create, c.unchanged, c.conflicts),
        ("notes", 1, 1, 2)
    );

    // Nothing written before the user confirms.
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM notes WHERE id = 'new'").await,
        0
    );
    let choices = HashMap::from([
        ("notes/diff".to_string(), Side::A),
        ("notes/old".to_string(), Side::B),
    ]);
    let report = apply(&db, &dir, plan, choices).await;
    let n = counts(&report, "notes");
    assert_eq!(
        (n.created, n.resolved_a, n.resolved_b, n.unchanged),
        (1, 1, 1, 1)
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'diff'")
            .await
            .unwrap(),
        "theirs"
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'old'")
            .await
            .unwrap(),
        "mine"
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'local'")
            .await
            .unwrap(),
        "only here"
    );
    // Base for every item A has (+ none for the local-only one).
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_base WHERE source_device_id = 'dev-a'"
        )
        .await,
        4
    );
    assert!(report.history_id.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn second_sync_follows_every_row_of_the_decision_table() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    let ids = [
        "a_changed",
        "b_changed",
        "both_same",
        "both_diff",
        "a_del",
        "a_del_b_changed",
        "b_del",
        "both_del",
    ];
    let first: Vec<Value> = ids.iter().map(|id| note(id, "v0", "u0")).collect();
    sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": first })),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(count(&db, "SELECT COUNT(*) FROM notes").await, 8);

    // Local edits since.
    exec(&db, &[
        "UPDATE notes SET content = 'local' WHERE id IN ('b_changed', 'a_del_b_changed', 'both_diff')",
        "UPDATE notes SET content = 'v1' WHERE id = 'both_same'",
        "DELETE FROM notes WHERE id IN ('b_del', 'both_del')",
    ]).await;
    // Source edits since.
    let second = json!({ "notes": [
        note("a_changed", "v1", "u1"), note("b_changed", "v0", "u0"), note("both_same", "v1", "u1"),
        note("both_diff", "theirs", "u1"), note("b_del", "v0", "u0"),
    ]});
    let plan = analyze(&db, &dir, payload(cats.clone(), second.clone()), &cats).await;
    assert!(!plan.first_sync);
    let expect = [
        ("a_changed", Decision::Take),
        ("b_changed", Decision::Keep),
        ("both_same", Decision::RecordBase),
        ("both_diff", Decision::Conflict(BothChanged)),
        ("a_del", Decision::Delete),
        ("a_del_b_changed", Decision::Conflict(DeletedThere)),
        ("b_del", Decision::Conflict(MissingHere)),
        ("both_del", Decision::Forget),
    ];
    for (id, d) in expect {
        assert_eq!(decision_of(&plan, &format!("notes/{id}")), d, "{id}");
    }
    let c = plan.summary().categories[0].clone();
    assert_eq!(
        (c.take, c.keep, c.delete, c.stay_deleted, c.conflicts),
        (1, 1, 1, 0, 3)
    );

    // Every conflict kept local (the user's explicit choice).
    let choices = all(&plan, Side::B);
    let report = apply(&db, &dir, plan, choices).await;
    let n = counts(&report, "notes");
    assert_eq!(
        (n.updated, n.deleted, n.kept, n.skipped, n.resolved_b),
        (1, 1, 1, 0, 3)
    );
    let content = |id: &'static str| {
        let db = db.clone();
        async move { text(&db, &format!("SELECT content FROM notes WHERE id = '{id}'")).await }
    };
    assert_eq!(content("a_changed").await.as_deref(), Some("v1"));
    assert_eq!(content("b_changed").await.as_deref(), Some("local"));
    assert_eq!(content("both_diff").await.as_deref(), Some("local"));
    assert_eq!(content("a_del").await, None);
    assert_eq!(content("a_del_b_changed").await.as_deref(), Some("local"));
    // Deleted here, unchanged there, kept deleted: not re-created.
    assert_eq!(content("b_del").await, None);

    // Same source data again: nothing left to do, the kept conflicts don't come back.
    let plan = analyze(&db, &dir, payload(cats.clone(), second), &cats).await;
    let pending: Vec<_> = decisions(&plan)
        .into_iter()
        .filter(|(_, d)| !matches!(d, Decision::Keep | Decision::RecordBase))
        .collect();
    assert!(pending.is_empty(), "{pending:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_change_after_a_kept_conflict_is_taken_and_b_deleted_then_a_changed_asks() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("n", "v0", "u"), note("gone", "v0", "u")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    exec(&db, &["DELETE FROM notes WHERE id = 'gone'"]).await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("n", "v0", "u"), note("gone", "v9", "u")] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "notes/gone"),
        Decision::Conflict(DeletedHere)
    );
    // Re-create it from the source.
    let choices = all(&plan, Side::A);
    let report = apply(&db, &dir, plan, choices).await;
    assert_eq!(counts(&report, "notes").resolved_a, 1);
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'gone'")
            .await
            .as_deref(),
        Some("v9")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_category_not_sent_deletes_nothing_and_keeps_its_base() {
    let db = test_db().await;
    let dir = temp_dir();
    let both = cats_of(&["todos", "notes"]);
    sync(
        &db,
        &dir,
        payload(
            both.clone(),
            json!({ "todos": [todo("t1", "x", None)], "notes": [note("n1", "c", "u")] }),
        ),
        &both,
        Side::A,
    )
    .await;
    let base_before = count(
        &db,
        "SELECT COUNT(*) FROM device_sync_base WHERE kind = 'todos'",
    )
    .await;
    assert_eq!(base_before, 1);

    // An older source (or one told only notes) sends no todos at all.
    let only_notes = cats_of(&["notes"]);
    let plan = analyze(
        &db,
        &dir,
        payload(only_notes, json!({ "notes": [note("n1", "c", "u")] })),
        &both,
    )
    .await;
    assert_eq!(plan.not_sent, vec![Category::Todos]);
    assert!(plan.items.iter().all(|i| i.kind != "todos"));
    assert_eq!(plan.summary().not_sent, vec!["todos".to_string()]);
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM todos WHERE id = 't1'").await,
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_base WHERE kind = 'todos'"
        )
        .await,
        1
    );

    // Sent but unticked here: same.
    let plan = analyze(
        &db,
        &dir,
        payload(both.clone(), json!({ "todos": [], "notes": [] })),
        &cats_of(&["notes"]),
    )
    .await;
    assert!(plan.items.iter().all(|i| i.kind != "todos"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_kind_sent_empty_asks_instead_of_deleting() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("n1", "c", "u"), note("n2", "c", "u")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [] })),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "notes/n1"),
        Decision::Conflict(DeletedThere)
    );
    let summary = plan.summary();
    assert!(summary
        .conflicts
        .iter()
        .all(|c| c.suggested == Side::B && c.a.is_none()));
    // Only one left there: a normal deletion.
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n1", "c", "u")] })),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "notes/n2"), Decision::Delete);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn never_deleting_kinds_ignore_source_deletions_and_machine_settings_stay() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/here/shop', 'c')",
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('terminal_app', 'Ghostty')",
    ]).await;
    let cats = cats_of(&["settings", "projects", "slackThreads"]);
    let thread = json!({ "id": "st1", "title": "T", "position": 0, "created_at": "c", "updated_at": "u", "channel_id": "C1", "thread_ts": "1.0" });
    let project = json!({ "id": "x", "name": "shop", "path": "/a/shop", "default_engine": "codex", "created_at": "c" });
    let first = json!({
        "settings": { "language": "vi", "terminal_app": "iTerm", "ui_scale": "1.5" },
        "projects": [project], "slack_threads": [thread],
    });
    sync(&db, &dir, payload(cats.clone(), first), &cats, Side::A).await;
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'language'")
            .await
            .as_deref(),
        Some("vi")
    );
    // Machine-local settings never travel.
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'terminal_app'")
            .await
            .as_deref(),
        Some("Ghostty")
    );
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'ui_scale'").await,
        None
    );
    assert_eq!(
        text(&db, "SELECT default_engine FROM projects WHERE id = 'p1'")
            .await
            .as_deref(),
        Some("codex")
    );

    // Everything gone on the source: nothing deleted here.
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "settings": {}, "projects": [], "slack_threads": [] }),
        ),
        &cats,
    )
    .await;
    assert!(
        plan.items.iter().all(|i| i.decision == Decision::Keep),
        "{:?}",
        decisions(&plan)
    );
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(count(&db, "SELECT COUNT(*) FROM projects").await, 1);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM slack_threads").await, 1);
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM settings WHERE key = 'language'").await,
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_item_edited_after_the_analysis_is_left_alone() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["todos"]);
    exec(&db, &["INSERT INTO todos (id, text, done, position, created_at) VALUES ('t1', 'mine', 0, 0, 'c')"]).await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "todos": [todo("t1", "theirs", None), todo("t2", "new", None)] }),
        ),
        &cats,
    )
    .await;
    let choices = all(&plan, Side::A);
    exec(
        &db,
        &["UPDATE todos SET text = 'edited meanwhile' WHERE id = 't1'"],
    )
    .await;
    let report = apply(&db, &dir, plan, choices).await;
    assert_eq!(
        text(&db, "SELECT text FROM todos WHERE id = 't1'")
            .await
            .as_deref(),
        Some("edited meanwhile")
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM todos WHERE id = 't2'").await,
        1
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.code == "changed_meanwhile"),
        "{:?}",
        report.warnings
    );
    // No base recorded for it: the next sync still asks.
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_base WHERE key = 't1'"
        )
        .await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn undo_restores_updates_removes_creations_and_brings_back_deletions() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes", "settings"]);
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("upd", "v0", "u0"), note("del", "v0", "u0")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    exec(
        &db,
        &["INSERT OR REPLACE INTO settings (key, value) VALUES ('language', 'en')"],
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({
                "notes": [note("upd", "v1", "u1"), note("new", "fresh", "u1")],
                "settings": { "language": "vi", "translate_style": "formal" },
            }),
        ),
        &cats,
    )
    .await;
    let choices = all(&plan, Side::A);
    let report = apply(&db, &dir, plan, choices).await;
    let history_id = report.history_id.clone().unwrap();
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'upd'")
            .await
            .as_deref(),
        Some("v1")
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM notes WHERE id = 'del'").await,
        0
    );
    assert_eq!(
        text(
            &db,
            "SELECT value FROM settings WHERE key = 'translate_style'"
        )
        .await
        .as_deref(),
        Some("formal")
    );
    let history = list_history(&db).await.unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].id, history_id);
    // upd, new, del, language (first-sync conflict → A), translate_style.
    assert_eq!(history[0].items, 5);

    let undo = undo_sync(&env(&dir), &db, &history_id, &K, &no_store())
        .await
        .unwrap();
    assert_eq!(
        (undo.restored, undo.removed, undo.skipped),
        (3, 2, 0),
        "{:?}",
        undo.warnings
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'upd'")
            .await
            .as_deref(),
        Some("v0")
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'del'")
            .await
            .as_deref(),
        Some("v0")
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM notes WHERE id = 'new'").await,
        0
    );
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'language'")
            .await
            .as_deref(),
        Some("en")
    );
    assert_eq!(
        text(
            &db,
            "SELECT value FROM settings WHERE key = 'translate_style'"
        )
        .await,
        None
    );
    assert!(list_history(&db).await.unwrap()[0].undone_at.is_some());
    assert_eq!(
        undo_sync(&env(&dir), &db, &history_id, &K, &no_store())
            .await
            .err()
            .as_deref(),
        Some("history_already_undone")
    );

    // Next sync with the same source data: no silent re-take — undone items count as changed
    // here, the removed one stays removed.
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({
                "notes": [note("upd", "v1", "u1"), note("new", "fresh", "u1")],
                "settings": { "language": "vi", "translate_style": "formal" },
            }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "notes/upd"), Decision::Keep);
    assert_eq!(decision_of(&plan, "notes/new"), Decision::Keep);
    assert_eq!(decision_of(&plan, "settings/language"), Decision::Keep);
    // The source changes it again: a conflict, never a silent take.
    let plan = analyze(&db, &dir, payload(cats.clone(), json!({ "notes": [note("upd", "v2", "u2"), note("new", "fresh2", "u2")], "settings": {} })), &cats).await;
    assert_eq!(
        decision_of(&plan, "notes/upd"),
        Decision::Conflict(BothChanged)
    );
    assert_eq!(
        decision_of(&plan, "notes/new"),
        Decision::Conflict(DeletedHere)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn undo_keeps_later_local_edits_and_later_syncs() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    let r1 = sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("a", "v0", "u"), note("b", "v0", "u")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let first = r1.history_id.unwrap();
    exec(&db, &["UPDATE notes SET content = 'edited' WHERE id = 'a'"]).await;
    let r2 = sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("a", "v0", "u"), note("b", "v1", "u")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    assert!(r2.history_id.is_some());
    let undo = undo_sync(&env(&dir), &db, &first, &K, &no_store())
        .await
        .unwrap();
    assert_eq!((undo.restored, undo.removed, undo.skipped), (0, 0, 2));
    let codes: BTreeSet<String> = undo.warnings.iter().map(|w| w.code.clone()).collect();
    assert_eq!(
        codes,
        BTreeSet::from([
            "undo_edited_since".to_string(),
            "undo_later_sync".to_string()
        ])
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'a'")
            .await
            .as_deref(),
        Some("edited")
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'b'")
            .await
            .as_deref(),
        Some("v1")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn history_is_pruned_to_three_days_and_five_entries() {
    let db = test_db().await;
    let day = 24 * 3600 * 1000;
    let now = 100 * day;
    for i in 0..7i64 {
        let at = now - i * 1000;
        exec(&db, &[
            &format!("INSERT INTO device_sync_history (id, source_device_id, at, at_ms) VALUES ('h{i}', 's', 'x', {at})"),
            &format!("INSERT INTO device_sync_history_items (id, history_id, seq, kind, key, action, version, has_secret) VALUES ('i{i}', 'h{i}', 0, 'notes', 'n', 'updated', 'v', {})", i % 2),
        ]).await;
    }
    exec(&db, &[&format!("INSERT INTO device_sync_history (id, source_device_id, at, at_ms) VALUES ('old', 's', 'x', {})", now - 4 * day)]).await;
    let forgotten = std::sync::Mutex::new(Vec::<String>::new());
    let forget = |ids: &[String]| {
        forgotten.lock().unwrap().extend(ids.iter().cloned());
        Ok(())
    };
    prune_history(&db, now, &[], &forget).await.unwrap();
    // h5 / h6 (beyond five) and the 4-day-old one go; of those, i5 kept a secret.
    assert_eq!(*forgotten.lock().unwrap(), vec!["i5".to_string()]);
    let left: Vec<String> = sqlx::query_scalar("SELECT id FROM device_sync_history ORDER BY id")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(left, vec!["h0", "h1", "h2", "h3", "h4"]);
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM device_sync_history_items").await,
        5
    );
}

// ---- The writers through a sync (ported from the source-wins apply) ----

#[tokio::test]
async fn todos_resolve_projects_by_name_and_local_only_todos_stay() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p-shop', 'shop', '/here/shop', 'c')",
        "INSERT INTO todos (id, text, done, position, created_at, project_id) VALUES ('t1', 'old', 0, 0, 'c', 'p-shop')",
        "INSERT INTO todos (id, text, done, position, created_at) VALUES ('t-local', 'mine', 0, 1, 'c')",
    ]).await;
    let cats = cats_of(&["todos"]);
    let todos = json!({ "todos": [
        // Its project doesn't exist here: the todo keeps its local project (never cleared by an
        // unresolved reference).
        todo("t1", "new", Some("ghost")),
        // Same project name, different path on the source: matched by name.
        todo("t2", "fresh", Some("shop")),
    ]});
    let report = sync(&db, &dir, payload(cats.clone(), todos), &cats, Side::A).await;
    let c = counts(&report, "todos");
    // t1's project isn't here: written with its local project kept, reported as partial, never
    // recorded as agreed (a "partial" base: the next sync retries it).
    assert_eq!((c.created, c.partial, c.deleted), (1, 1, 0));
    assert!(report.warnings.contains(&SyncWarning::new(
        "item_partial",
        &[("section", "todos"), ("name", "new")]
    )));
    let t1_base = text(
        &db,
        "SELECT hash FROM device_sync_base WHERE kind = 'todos' AND key = 't1'",
    )
    .await;
    assert!(t1_base.is_some_and(|h| h.starts_with(PARTIAL_BASE)));
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM todos WHERE id = 't-local'").await,
        1
    );
    let t1: (String, Option<String>, Option<String>, String) =
        sqlx::query_as("SELECT text, project_id, due_time, due_date FROM todos WHERE id = 't1'")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(
        t1,
        (
            "new".into(),
            Some("p-shop".into()),
            Some("09:30".into()),
            "2026-11-05".into()
        )
    );
    assert_eq!(
        text(&db, "SELECT project_id FROM todos WHERE id = 't2'")
            .await
            .as_deref(),
        Some("p-shop")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn notes_and_slack_threads_resolve_projects_by_name_only() {
    let db = test_db().await;
    let dir = temp_dir();
    // 'beta' here sits at the path 'alpha' has on the source.
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p-alpha', 'alpha', '/elsewhere', 'c')",
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p-beta', 'beta', '/source/alpha', 'c')",
    ]).await;
    let cats = cats_of(&["notes", "slackThreads"]);
    let project = json!({ "name": "alpha", "path": "/source/alpha" });
    let mut n = note("n1", "c", "u");
    n["project"] = project.clone();
    let thread = json!({
        "id": "st1", "title": "thread", "position": 0, "created_at": "c", "updated_at": "u",
        "channel_id": "C1", "thread_ts": "1.0", "project": project,
    });
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [n], "slack_threads": [thread] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(
        text(&db, "SELECT project_id FROM notes WHERE id = 'n1'")
            .await
            .as_deref(),
        Some("p-alpha")
    );
    assert_eq!(
        text(
            &db,
            "SELECT project_id FROM slack_threads WHERE channel_id = 'C1' AND thread_ts = '1.0'"
        )
        .await
        .as_deref(),
        Some("p-alpha")
    );
    // A backup restore still prefers the path.
    let entry: backup::NoteEntry = serde_json::from_value(json!({
        "id": "n2", "title": "n2", "content": "c", "position": 0, "created_at": "c",
        "updated_at": "u", "project": { "name": "alpha", "path": "/source/alpha" },
    }))
    .unwrap();
    backup::import_note(&db, &entry).await.unwrap();
    assert_eq!(
        text(&db, "SELECT project_id FROM notes WHERE id = 'n2'")
            .await
            .as_deref(),
        Some("p-beta")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn projects_apply_to_the_matched_one_and_a_missing_one_is_created() {
    let db = test_db().await;
    let dir = temp_dir();
    let missing = dir.join("not-created");
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p-shop', 'shop', '/nowhere/b/shop', 'c')",
        "INSERT INTO github_accounts (id, label, created_at) VALUES ('gh1', 'work', 'c')",
        "INSERT INTO mcp_servers (id, name, transport, created_at) VALUES ('m1', 'slack', 'stdio', 'c')",
        "INSERT INTO project_builtin_mcp_disabled (project_id, name, created_at) VALUES ('p-shop', 'devdy', 'c')",
    ]).await;
    let cats = cats_of(&["projects"]);
    let mut p = payload(
        cats.clone(),
        json!({ "projects": [
            {
                "id": "src-1", "name": "shop", "path": missing.to_string_lossy(), "default_engine": "codex",
                "created_at": "c", "github_project_board_url": "https://board",
                "github_project_field_mappings": "{}", "github_board_account": "work",
                "repos": [{ "name": "api", "path": "/source/shop/api", "created_at": "c" }],
                "mcp_servers": ["slack"],
                "servers": [{ "server": "prod", "role": "production" }],
            },
            { "id": "src-2", "name": "ghost", "path": missing.join("ghost").to_string_lossy(), "default_engine": "claude", "created_at": "c" },
        ]}),
    );
    p.builtin_mcp_disabled
        .insert("shop".into(), vec!["google".into()]);
    let report = sync(&db, &dir, p, &cats, Side::A).await;

    let c = counts(&report, "projects");
    // 'shop' links a VPS that isn't here: partial; 'ghost' isn't here at all: created.
    assert_eq!(
        (c.created, c.partial, c.skipped, c.deleted),
        (1, 1, 0, 0),
        "{report:?}"
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM projects").await, 2);
    let (path, engine, board): (String, String, Option<String>) = sqlx::query_as(
        "SELECT p.path, p.default_engine, b.url FROM projects p \
         LEFT JOIN github_boards b ON b.id = p.github_board_id WHERE p.id = 'p-shop'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    // Path untouched, the source's repo added (no key: by name), no folder created.
    assert_eq!(path, "/nowhere/b/shop");
    assert_eq!(
        (engine.as_str(), board.as_deref()),
        ("codex", Some("https://board"))
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM repos WHERE project_id = 'p-shop' AND name = 'api'"
        )
        .await,
        1
    );
    assert!(!missing.exists());
    assert_eq!(count(&db, "SELECT COUNT(*) FROM project_mcp_servers WHERE project_id = 'p-shop' AND server_id = 'm1'").await, 1);
    let off: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM project_builtin_mcp_disabled WHERE project_id = 'p-shop' ORDER BY name",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(off, vec!["google".to_string()]);
    let vps_missing = SyncWarning::new(
        "link_target_missing",
        &[("project", "shop"), ("kind", "vpsServer"), ("name", "prod")],
    );
    assert!(
        report.warnings.contains(&vps_missing),
        "{:?}",
        report.warnings
    );
    // The ghost project is created at its path (folder left alone) and reported as missing there.
    let ghost = missing.join("ghost").to_string_lossy().into_owned();
    assert_eq!(
        text(&db, "SELECT path FROM projects WHERE name = 'ghost'")
            .await
            .as_deref(),
        Some(ghost.as_str())
    );
    assert!(report.warnings.contains(&SyncWarning::new(
        "project_folder_missing",
        &[("project", "ghost"), ("path", &ghost)]
    )));
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_base WHERE kind = 'projects' AND key = 'ghost'"
        )
        .await,
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn project_links_are_saved_when_its_folder_is_missing() {
    let db = test_db().await;
    let dir = temp_dir();
    let pms = dir.join("sora-techs/pms");
    let lib = dir.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let git_src = lib.join("git-rule.md");
    std::fs::write(&git_src, "Commit in English.\n").unwrap();
    let sqls = [
        format!("INSERT INTO projects (id, name, path, created_at) VALUES ('p-pms', 'pms', '{}', 'c')", pms.display()),
        format!("INSERT INTO rules (id, name, description, target, source_path, updated_at) \
             VALUES ('r2', 'git-rule', 'd', 'both', '{}', 'u')", git_src.display()),
        "INSERT INTO mcp_servers (id, name, transport, created_at) VALUES ('m1', 'slack', 'stdio', 'c')".into(),
        "INSERT INTO github_accounts (id, label, created_at) VALUES ('gh1', 'work', 'c')".into(),
    ];
    let refs: Vec<&str> = sqls.iter().map(String::as_str).collect();
    exec(&db, &refs).await;
    let cats = cats_of(&["projects"]);
    let p = payload(
        cats.clone(),
        json!({ "projects": [{
            "id": "x1", "name": "pms", "path": "/source/pms", "default_engine": "claude", "created_at": "c",
            "rules": [{ "name": "git-rule", "manual": true }], "mcp_servers": ["slack"],
            "github_accounts": ["work"], "github_account": "work",
        }]}),
    );
    let report = sync(&db, &dir, p, &cats, Side::A).await;
    for (what, sql) in [
        ("rule", "SELECT COUNT(*) FROM project_rules WHERE project_id = 'p-pms' AND rule_id = 'r2'"),
        ("mcp", "SELECT COUNT(*) FROM project_mcp_servers WHERE project_id = 'p-pms' AND server_id = 'm1'"),
        ("github", "SELECT COUNT(*) FROM project_github_accounts WHERE project_id = 'p-pms' AND account_id = 'gh1'"),
    ] {
        assert_eq!(count(&db, sql).await, 1, "{what}");
    }
    assert!(!pms.exists());
    assert_eq!(
        report.warnings.first(),
        Some(&SyncWarning::new(
            "project_folder_missing",
            &[("project", "pms"), ("path", &pms.to_string_lossy())]
        )),
        "{:?}",
        report.warnings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn claude_aws_azure_accounts_carry_no_credentials() {
    let target = test_db().await;
    let dir = temp_dir();
    exec(
        &target,
        &[
            "INSERT INTO aws_accounts (id, label, auth_method, region, access_key_id, created_at) \
         VALUES ('a9', 'prod', 'keys', 'us-east-1', 'AKIALOCALKEY', 'c')",
            "INSERT INTO claude_accounts (id, label, config_dir, status, is_default, created_at) \
         VALUES ('c9', 'work', '/local/claude', 'ok', 1, 'c')",
        ],
    )
    .await;
    let cats = cats_of(&["accounts"]);
    let p = payload(
        cats.clone(),
        json!({
            "aws_accounts": [{ "id": "a1", "label": "prod", "auth_method": "keys", "region": "eu-west-1" }],
            "claude_accounts": [{ "id": "c1", "label": "work" }, { "id": "22222222-2222-4222-8222-222222222222", "label": "fresh" }],
            "azure_accounts": [{ "id": "z1", "label": "corp", "tenant": "contoso" }],
        }),
    );
    let report = sync(&db_ref(&target), &dir, p, &cats, Side::A).await;
    assert_eq!(
        report.warnings,
        vec![
            SyncWarning::new("azure_login_needed", &[("account", "corp"), ("id", "z1")]),
            SyncWarning::new(
                "claude_login_needed",
                &[
                    ("account", "fresh"),
                    ("id", "22222222-2222-4222-8222-222222222222")
                ]
            ),
        ]
    );
    let (region, key): (String, Option<String>) =
        sqlx::query_as("SELECT region, access_key_id FROM aws_accounts WHERE label = 'prod'")
            .fetch_one(&target)
            .await
            .unwrap();
    assert_eq!(
        (region.as_str(), key.as_deref()),
        ("eu-west-1", Some("AKIALOCALKEY"))
    );
    let (dir_kept, status): (String, String) =
        sqlx::query_as("SELECT config_dir, status FROM claude_accounts WHERE label = 'work'")
            .fetch_one(&target)
            .await
            .unwrap();
    assert_eq!(
        (dir_kept.as_str(), status.as_str()),
        ("/local/claude", "ok")
    );
    let (status, default): (String, i64) =
        sqlx::query_as("SELECT status, is_default FROM claude_accounts WHERE label = 'fresh'")
            .fetch_one(&target)
            .await
            .unwrap();
    assert_eq!((status.as_str(), default), ("unknown", 0));
    let _ = std::fs::remove_dir_all(&dir);
}

fn db_ref(db: &Db) -> Db {
    db.clone()
}

// ---- Review round 2: one test per finding ----

/// P1 #1: a conflict resolved "keep local" is never overwritten or deleted by a later sync.
#[tokio::test]
async fn p1_kept_local_copy_is_never_taken_or_deleted_later() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    let other = note("other", "x", "u");
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("n", "v0", "u"), other.clone()] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    exec(&db, &["UPDATE notes SET content = 'mine' WHERE id = 'n'"]).await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("n", "a1", "u"), other.clone()] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "notes/n"),
        Decision::Conflict(BothChanged)
    );
    // Keep local (explicit choice).
    let choices = all(&plan, Side::B);
    apply(&db, &dir, plan, choices).await;
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'n'")
            .await
            .as_deref(),
        Some("mine")
    );

    // The source edits again: asked, suggested keep local — never an automatic take (applying
    // without a choice takes that suggestion).
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("n", "a2", "u"), other.clone()] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "notes/n"),
        Decision::Conflict(BothChanged)
    );
    assert_eq!(plan.summary().conflicts[0].suggested, Side::B);
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'n'")
            .await
            .as_deref(),
        Some("mine")
    );
    // The source deletes it: asked too, never an automatic delete.
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [other] })),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "notes/n"),
        Decision::Conflict(DeletedThere)
    );
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'n'")
            .await
            .as_deref(),
        Some("mine")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P1 #2: an item equal at analysis but edited before apply is not recorded as agreed.
#[tokio::test]
async fn p1_edits_between_analyze_and_apply_are_never_recorded_as_agreed() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    exec(&db, &["INSERT INTO notes (id, title, content, position, created_at, updated_at) VALUES ('same', 'same', 'x', 0, 'c', 'u')"]).await;
    let p = || payload(cats.clone(), json!({ "notes": [note("same", "x", "u")] }));
    let plan = analyze(&db, &dir, p(), &cats).await;
    assert_eq!(decision_of(&plan, "notes/same"), Decision::RecordBase);
    exec(
        &db,
        &["UPDATE notes SET content = 'edited meanwhile' WHERE id = 'same'"],
    )
    .await;
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert!(report.warnings.contains(&SyncWarning::new(
        "changed_meanwhile",
        &[("section", "notes"), ("name", "same")]
    )));
    assert_eq!(count(&db, "SELECT COUNT(*) FROM device_sync_base").await, 0);
    // So the next sync asks instead of treating the edit as agreed.
    let plan = analyze(&db, &dir, p(), &cats).await;
    assert_eq!(
        decision_of(&plan, "notes/same"),
        Decision::Conflict(FirstSync)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P1 #3: a deletion that would ripple into project links / group memberships is asked, and its
/// undo puts those back.
#[tokio::test]
async fn p1_deleting_a_linked_group_or_grouped_rule_asks_and_undo_restores_links() {
    let db = test_db().await;
    let dir = temp_dir();
    let rule_file = dir.join("git.md");
    std::fs::write(&rule_file, "Commit in English.\n").unwrap();
    let other_file = dir.join("other.md");
    std::fs::write(&other_file, "x\n").unwrap();
    let sqls = [
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/nowhere/shop', 'c')".to_string(),
        "INSERT INTO skill_groups (id, name, description, position, created_at, updated_at) VALUES ('g1', 'core', '', 0, 'c', 'u')".into(),
        "INSERT INTO skill_groups (id, name, description, position, created_at, updated_at) VALUES ('g2', 'keep', '', 1, 'c', 'u')".into(),
        "INSERT INTO project_skill_groups (project_id, group_id, enabled_at) VALUES ('p1', 'g1', 'c')".into(),
        format!("INSERT INTO rules (id, name, description, target, source_path, updated_at) VALUES ('r1', 'git', 'd', 'both', '{}', 'u')", rule_file.display()),
        format!("INSERT INTO rules (id, name, description, target, source_path, updated_at) VALUES ('r2', 'other', 'd', 'both', '{}', 'u')", other_file.display()),
        "INSERT INTO rule_groups (id, name, description, position, created_at, updated_at) VALUES ('rg', 'Common', '', 0, 'c', 'u')".into(),
        "INSERT INTO rule_group_members (group_id, rule_id, position) VALUES ('rg', 'r1', 0)".into(),
    ];
    let refs: Vec<&str> = sqls.iter().map(String::as_str).collect();
    exec(&db, &refs).await;
    let cats = cats_of(&["skillsRules"]);
    let group =
        |name: &str, members: Value| json!({ "name": name, "description": "", "members": members });
    let rule = |name: &str, content: &str| json!({ "id": name, "name": name, "description": "d", "target": "both", "content": content });
    let first = json!({
        "skill_groups": [group("core", json!([])), group("keep", json!([]))],
        "rules": [rule("git", "Commit in English.\n"), rule("other", "x\n")],
        "rule_groups": [group("Common", json!(["git"]))],
    });
    let plan = analyze(&db, &dir, payload(cats.clone(), first), &cats).await;
    assert!(
        plan.items
            .iter()
            .all(|i| i.decision == Decision::RecordBase),
        "{:?}",
        decisions(&plan)
    );
    apply(&db, &dir, plan, HashMap::new()).await;

    // The source deleted group 'core' (linked to project 'shop') and rule 'git' (in 'Common').
    let second = json!({
        "skill_groups": [group("keep", json!([]))],
        "rules": [rule("other", "x\n")],
        "rule_groups": [group("Common", json!(["git"]))],
    });
    let plan = analyze(&db, &dir, payload(cats.clone(), second), &cats).await;
    assert_eq!(
        decision_of(&plan, "skillGroups/core"),
        Decision::Conflict(DeletedThere)
    );
    assert_eq!(
        decision_of(&plan, "rules/git"),
        Decision::Conflict(DeletedThere)
    );
    let summary = plan.summary();
    let core = summary
        .conflicts
        .iter()
        .find(|c| c.id == "skillGroups/core")
        .unwrap();
    assert_eq!(
        core.impact,
        vec![Impact {
            kind: "project".into(),
            name: "shop".into()
        }]
    );
    // The source deleted it: its copy suggested, the links it takes along shown.
    assert_eq!(core.suggested, Side::A);
    let git = summary
        .conflicts
        .iter()
        .find(|c| c.id == "rules/git")
        .unwrap();
    assert_eq!(
        git.impact,
        vec![Impact {
            kind: "ruleGroup".into(),
            name: "Common".into()
        }]
    );

    // Delete the group anyway; the undo brings back the group AND its project link.
    let choices = HashMap::from([
        ("skillGroups/core".to_string(), Side::A),
        ("rules/git".to_string(), Side::B),
    ]);
    let report = apply(&db, &dir, plan, choices).await;
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM skill_groups WHERE name = 'core'").await,
        0
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM project_skill_groups").await,
        0
    );
    // The rule kept: still in its group.
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM rule_group_members WHERE rule_id = 'r1'"
        )
        .await,
        1
    );
    let undo = undo_sync(
        &env(&dir),
        &db,
        &report.history_id.unwrap(),
        &K,
        &no_store(),
    )
    .await
    .unwrap();
    assert_eq!((undo.restored, undo.skipped), (1, 0), "{:?}", undo.warnings);
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM project_skill_groups x JOIN skill_groups g ON g.id = x.group_id WHERE g.name = 'core' AND x.project_id = 'p1'").await,
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P1 #4a: history is saved before the item changes; a previous secret that can't be kept leaves
/// the item unapplied.
#[tokio::test]
async fn p1_a_failed_secret_save_leaves_the_item_unapplied() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v0", "u")] })),
        &cats,
        Side::A,
    )
    .await;
    let fail = UndoSecrets {
        save: &keep_fails,
        get: &kept_none,
        forget: &forget_none,
    };
    // The local copy reads back with a secret and it can't be kept for undo → not applied.
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v1", "u")] })),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "notes/n"), Decision::Take);
    let report = apply_with_secret(&db, &dir, plan, &fail).await;
    assert_eq!(counts(&report, "notes").failed, 1);
    assert!(
        report.warnings.iter().any(|w| w.code == "history_failed"),
        "{:?}",
        report.warnings
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'n'")
            .await
            .as_deref(),
        Some("v0")
    );
    assert_eq!(report.history_id, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Apply where every local copy reads back with a secret (the test env has no Keychain).
async fn apply_with_secret(
    db: &Db,
    dir: &std::path::Path,
    plan: Plan,
    store: &UndoSecrets<'_>,
) -> SyncReport {
    with_fake_secret(true);
    let r = apply_plan(&env(dir), db, plan, &HashMap::new(), "dev-b", &K, store)
        .await
        .unwrap();
    with_fake_secret(false);
    r
}

/// P1 #4b: a writer that fails midway changes nothing in SQLite (one transaction), keeps no
/// stray history and no new base.
#[tokio::test]
async fn p1_a_writer_failing_midway_changes_nothing_and_keeps_the_base() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["todos"]);
    sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "todos": [todo("t1", "x", None)] })),
        &cats,
        Side::A,
    )
    .await;
    let base_before = text(&db, "SELECT hash FROM device_sync_base WHERE key = 't1'").await;
    // The Focus columns can't be written: write_todo saves the text, then fails.
    exec(&db, &["CREATE TRIGGER no_focus BEFORE UPDATE OF due_time ON todos BEGIN SELECT RAISE(ABORT, 'boom'); END"]).await;
    let mut changed = todo("t1", "y", None);
    changed["focus"]["due_time"] = json!("10:00");
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "todos": [changed] })),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(counts(&report, "todos").failed, 1);
    assert!(
        report.warnings.iter().any(|w| w.code == "item_failed"),
        "{:?}",
        report.warnings
    );
    // The half-done write was rolled back with the rest of the item.
    assert_eq!(
        text(&db, "SELECT text FROM todos WHERE id = 't1'")
            .await
            .as_deref(),
        Some("x")
    );
    assert_eq!(
        text(&db, "SELECT hash FROM device_sync_base WHERE key = 't1'").await,
        base_before
    );
    assert_eq!(report.history_id, None);
    // Only the first sync's row; nothing pending left behind.
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM device_sync_history_items").await,
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_history_items WHERE state = 'pending'"
        )
        .await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P2 #5: groups are replaced exactly; a write that can't match the source is partial, no base.
#[tokio::test]
async fn p2_groups_replace_members_and_lossy_writes_are_partial() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO skills (id, name, description, target, source_path, updated_at) VALUES ('s1', 'a', 'd', 'both', '/nowhere/a', 'u')",
        "INSERT INTO skills (id, name, description, target, source_path, updated_at) VALUES ('s2', 'b', 'd', 'both', '/nowhere/b', 'u')",
        "INSERT INTO skill_groups (id, name, description, position, created_at, updated_at) VALUES ('g1', 'core', '', 0, 'c', 'u')",
        "INSERT INTO skill_group_members (group_id, skill_id, position) VALUES ('g1', 's1', 0)",
        "INSERT INTO skill_group_members (group_id, skill_id, position) VALUES ('g1', 's2', 1)",
    ]).await;
    let cats = cats_of(&["skillsRules", "notes"]);
    let group = |members: Value| json!({ "name": "core", "description": "", "members": members });
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "skill_groups": [group(json!(["a", "b"]))], "notes": [note("n", "c", "u")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let mut moved = note("n", "c", "u");
    moved["project"] = json!({ "name": "ghost", "path": "/x" });
    let report = sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "skill_groups": [group(json!(["a"]))], "notes": [moved] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let members: Vec<String> =
        sqlx::query_scalar("SELECT skill_id FROM skill_group_members WHERE group_id = 'g1'")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(members, vec!["s1".to_string()]);
    assert_eq!(counts(&report, "skillGroups").updated, 1);
    // Its project isn't here: partial, not recorded as agreed (retried by the next sync).
    assert_eq!(counts(&report, "notes").partial, 1);
    let local_base = text(
        &db,
        "SELECT local_hash FROM device_sync_base WHERE key = 'n'",
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("n", "c", "u")], "skill_groups": [group(json!(["a"]))] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "notes/n"), Decision::Take);
    assert!(local_base.is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn p2_undo_secret_rules() {
    assert_eq!(
        secret_restore(true, Some("\"tok\""), true),
        SecretRestore::Restore(json!("tok"))
    );
    assert_eq!(secret_restore(true, None, true), SecretRestore::Missing);
    assert_eq!(secret_restore(false, None, true), SecretRestore::Clear);
    assert_eq!(secret_restore(false, None, false), SecretRestore::Nothing);
}

/// P2 #6: an undo whose previous secret is no longer kept fails that item, never "restored".
#[tokio::test]
async fn p2_undo_fails_an_item_whose_kept_secret_is_gone() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v0", "u")] })),
        &cats,
        Side::A,
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v1", "u")] })),
        &cats,
    )
    .await;
    let report = apply_with_secret(&db, &dir, plan, &no_store()).await;
    let history_id = report.history_id.unwrap();
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_history_items WHERE has_secret = 1"
        )
        .await,
        1
    );
    with_fake_secret(true);
    let undo = undo_sync(&env(&dir), &db, &history_id, &K, &no_store())
        .await
        .unwrap();
    with_fake_secret(false);
    assert_eq!((undo.restored, undo.skipped), (0, 1));
    assert!(
        undo.warnings
            .iter()
            .any(|w| w.code == "undo_secret_missing"),
        "{:?}",
        undo.warnings
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'n'")
            .await
            .as_deref(),
        Some("v1")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// P2 #7: an undo leaves a sync-created Slack thread that was fetched since.
#[tokio::test]
async fn p2_undo_leaves_a_slack_thread_fetched_after_the_sync() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["slackThreads"]);
    let thread = json!({ "id": "st1", "title": "T", "position": 0, "created_at": "c", "updated_at": "u", "channel_id": "C1", "thread_ts": "1.0" });
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "slack_threads": [thread] })),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(counts(&report, "slackThreads").created, 1);
    exec(&db, &["INSERT INTO slack_messages (thread_id, ts, seq, text_raw, src_hash, translate_status, reactions, file_ids) \
                 VALUES ('st1', '1.0', 0, 'hello', 'h', 'done', '[]', '[]')"]).await;
    let undo = undo_sync(
        &env(&dir),
        &db,
        &report.history_id.unwrap(),
        &K,
        &no_store(),
    )
    .await
    .unwrap();
    assert_eq!((undo.removed, undo.skipped), (0, 1));
    assert!(
        undo.warnings.iter().any(|w| w.code == "undo_edited_since"),
        "{:?}",
        undo.warnings
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM slack_messages WHERE thread_id = 'st1'"
        )
        .await,
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Discord thread reaches the other device unchanged: same link, messages
/// and translations.
#[tokio::test]
async fn discord_thread_survives_a_sync_round_trip() {
    use crate::commands::settings_backup::collect_slack;
    let (from, to) = (test_db().await, test_db().await);
    let dir = temp_dir();
    let url = "https://discord.com/channels/1258291200004194305/1258295394304000000";
    exec(&from, &[
        &format!("INSERT INTO slack_threads (id, title, position, created_at, updated_at, team_id, channel_id, thread_ts, thread_url, fetch_status) \
                  VALUES ('d1', 'Deploy', 0, 'c', 'u', '1258291200004194305', '1258295394304000000', '1720070401.000000', '{url}', 'ready')"),
        "INSERT INTO slack_messages (thread_id, ts, seq, user_id, text_raw, text_vi, src_hash, translate_status, reactions, file_ids) \
         VALUES ('d1', '1720070401.000000', 0, 'U200000000000000003', 'hello', 'xin chào', 'h', 'done', '[]', '[]')",
    ]).await;
    let sent = serde_json::to_value(&collect_slack(&from, None).await.unwrap().0).unwrap();
    let cats = cats_of(&["slackThreads"]);
    let p = || payload(cats.clone(), json!({ "slack_threads": sent.clone() }));
    let report = sync(&to, &dir, p(), &cats, Side::A).await;
    assert_eq!(counts(&report, "slackThreads").created, 1);
    let got = serde_json::to_value(&collect_slack(&to, None).await.unwrap().0).unwrap();
    assert_eq!(got[0]["thread_url"], url);
    assert_eq!(got[0]["messages"], sent[0]["messages"]);
    assert_eq!(got[0]["messages"][0]["text_vi"], "xin chào");
    // Sending it again changes nothing.
    sync(&to, &dir, p(), &cats, Side::A).await;
    assert_eq!(count(&to, "SELECT COUNT(*) FROM slack_threads").await, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Review round 3 ----

/// Spawn a local write on the test thread (runs while the sync awaits); its handle is kept.
fn spawn_write(
    db: &Db,
    sql: &'static str,
    slot: &std::rc::Rc<std::cell::RefCell<Option<tokio::task::JoinHandle<()>>>>,
) {
    let db = db.clone();
    let handle = tokio::spawn(async move {
        sqlx::query(sql)
            .execute(&db)
            .await
            .expect("the local write goes through once the sync commits");
    });
    *slot.borrow_mut() = Some(handle);
}

/// #1: a local save landing between the freshness check and the write waits for the item's
/// transaction (BEGIN IMMEDIATE) and then wins — never overwritten by the sync, never lost.
#[tokio::test]
async fn r3_a_local_save_during_apply_is_blocked_then_kept() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v0", "u")] })),
        &cats,
        Side::A,
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v1", "u")] })),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "notes/n"), Decision::Take);
    let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (hook_db, hook_slot) = (db.clone(), slot.clone());
    set_after_check_hook(Some(Box::new(move || {
        spawn_write(
            &hook_db,
            "UPDATE notes SET content = 'user' WHERE id = 'n'",
            &hook_slot,
        )
    })));
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    set_after_check_hook(None);
    let handle = slot.borrow_mut().take().expect("the hook ran");
    handle.await.unwrap();
    assert_eq!(counts(&report, "notes").updated, 1);
    // Had the save landed before the sync's write, it would read 'v1' now.
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'n'")
            .await
            .as_deref(),
        Some("user")
    );
    // And the next sync keeps it (changed here only).
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v1", "u")] })),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "notes/n"), Decision::Keep);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #1 (undo): same for a local save during an undo.
#[tokio::test]
async fn r3_a_local_save_during_undo_is_blocked_then_kept() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v0", "u")] })),
        &cats,
        Side::A,
    )
    .await;
    let r = sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "v1", "u")] })),
        &cats,
        Side::A,
    )
    .await;
    let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let (hook_db, hook_slot) = (db.clone(), slot.clone());
    set_after_check_hook(Some(Box::new(move || {
        spawn_write(
            &hook_db,
            "UPDATE notes SET content = 'user' WHERE id = 'n'",
            &hook_slot,
        )
    })));
    let undo = undo_sync(&env(&dir), &db, &r.history_id.unwrap(), &K, &no_store())
        .await
        .unwrap();
    set_after_check_hook(None);
    let handle = slot.borrow_mut().take().expect("the hook ran");
    handle.await.unwrap();
    assert_eq!(undo.restored, 1, "{:?}", undo.warnings);
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'n'")
            .await
            .as_deref(),
        Some("user")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #2: dependencies that appear after the analysis stop the deletion.
#[tokio::test]
async fn r3_dependencies_changed_after_analyze_skip_the_deletion() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/nowhere/shop', 'c')",
        "INSERT INTO skill_groups (id, name, description, position, created_at, updated_at) VALUES ('g1', 'core', '', 0, 'c', 'u')",
        "INSERT INTO skill_groups (id, name, description, position, created_at, updated_at) VALUES ('g2', 'keep', '', 1, 'c', 'u')",
    ]).await;
    let cats = cats_of(&["skillsRules"]);
    let group = |name: &str| json!({ "name": name, "description": "", "members": [] });
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "skill_groups": [group("core"), group("keep")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "skill_groups": [group("keep")] })),
        &cats,
    )
    .await;
    // Nothing used it at analysis time: a plain deletion.
    assert_eq!(decision_of(&plan, "skillGroups/core"), Decision::Delete);
    exec(&db, &["INSERT INTO project_skill_groups (project_id, group_id, enabled_at) VALUES ('p1', 'g1', 'c')"]).await;
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert!(report.warnings.contains(&SyncWarning::new(
        "dependencies_changed",
        &[("section", "skillGroups"), ("name", "core")]
    )));
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM project_skill_groups WHERE group_id = 'g1'"
        )
        .await,
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #2: a GitHub account's boards in use by projects are part of what deleting it changes, and
/// the board link is captured and put back on the re-created account's board.
#[tokio::test]
async fn r3_github_board_links_are_in_the_impact_and_restored() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO github_accounts (id, label, created_at) VALUES ('gh1', 'work', 'c')",
        "INSERT INTO github_accounts (id, label, created_at) VALUES ('gh2', 'home', 'c')",
        "INSERT INTO github_boards (id, account_id, url, title, field_mappings, created_at) VALUES ('b1', 'gh1', 'https://board', 't', '{}', 'c')",
        "INSERT INTO projects (id, name, path, created_at, github_board_id) VALUES ('p1', 'shop', '/nowhere/shop', 'c', 'b1')",
    ]).await;
    let cats = cats_of(&["accounts"]);
    let acct = |id: &str, label: &str, boards: Value| json!({ "id": id, "label": label, "boards": boards });
    let board = json!([{ "url": "https://board", "title": "t", "field_mappings": "{}" }]);
    sync(&db, &dir, payload(cats.clone(), json!({ "github_accounts": [acct("gh1", "work", board.clone()), acct("gh2", "home", json!([]))] })), &cats, Side::A).await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "github_accounts": [acct("gh2", "home", json!([]))] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "githubAccounts/work"),
        Decision::Conflict(DeletedThere)
    );
    let c = plan
        .summary()
        .conflicts
        .into_iter()
        .find(|c| c.id == "githubAccounts/work")
        .unwrap();
    assert_eq!(
        c.impact,
        vec![Impact {
            kind: "project".into(),
            name: "shop".into()
        }]
    );

    // Capture, delete as the app's FKs do, re-create the account + board, restore.
    let links = capture_links(&db, "githubAccounts", "work")
        .await
        .unwrap()
        .unwrap();
    exec(&db, &["DELETE FROM github_accounts WHERE id = 'gh1'"]).await;
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM projects WHERE id = 'p1' AND github_board_id IS NULL"
        )
        .await,
        1
    );
    exec(&db, &[
        "INSERT INTO github_accounts (id, label, created_at) VALUES ('gh9', 'work', 'c')",
        "INSERT INTO github_boards (id, account_id, url, title, field_mappings, created_at) VALUES ('b9', 'gh9', 'https://board', 't', '{}', 'c')",
    ]).await;
    let restored = restore_links(&db, "githubAccounts", "work", &links)
        .await
        .unwrap();
    assert!(restored.problems.is_empty(), "{:?}", restored.problems);
    assert_eq!(
        text(&db, "SELECT github_board_id FROM projects WHERE id = 'p1'")
            .await
            .as_deref(),
        Some("b9")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3: a failed finalisation of a SQLite-only item rolls everything back and leaves nothing
/// pending.
#[tokio::test]
async fn r3_failed_finalisation_leaves_nothing_pending() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("m", "w0", "u")] })),
        &cats,
        Side::A,
    )
    .await;
    exec(
        &db,
        &[
            "CREATE TRIGGER no_finish BEFORE UPDATE OF state ON device_sync_history_items \
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END",
        ],
    )
    .await;
    let base_before = text(
        &db,
        "SELECT local_hash FROM device_sync_base WHERE key = 'm'",
    )
    .await;
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("m", "w9", "u")] })),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(counts(&report, "notes").failed, 1, "{report:?}");
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'm'")
            .await
            .as_deref(),
        Some("w0")
    );
    assert_eq!(
        text(
            &db,
            "SELECT local_hash FROM device_sync_base WHERE key = 'm'"
        )
        .await,
        base_before
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_history_items WHERE state <> 'done'"
        )
        .await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #4: an undo that can't put a link back (the project's default moved on) keeps the newer
/// choice and reports partial, never restored.
#[tokio::test]
async fn r3_undo_is_partial_when_a_link_moved_on() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO claude_accounts (id, label, config_dir, created_at) VALUES ('11111111-1111-4111-8111-111111111111', 'work', '/x/work', 'c')",
        "INSERT INTO claude_accounts (id, label, config_dir, created_at) VALUES ('22222222-2222-4222-8222-222222222222', 'home', '/x/home', 'c')",
        "INSERT INTO projects (id, name, path, created_at, claude_account_id) VALUES ('p1', 'shop', '/nowhere/shop', 'c', '11111111-1111-4111-8111-111111111111')",
    ]).await;
    let cats = cats_of(&["accounts"]);
    let acct = |id: &str, label: &str| json!({ "id": id, "label": label });
    sync(&db, &dir, payload(cats.clone(), json!({ "claude_accounts": [acct("11111111-1111-4111-8111-111111111111", "work"), acct("22222222-2222-4222-8222-222222222222", "home")] })), &cats, Side::A).await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "claude_accounts": [acct("22222222-2222-4222-8222-222222222222", "home")] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "claudeAccounts/work"),
        Decision::Conflict(DeletedThere)
    );
    let report = apply(
        &db,
        &dir,
        plan,
        HashMap::from([("claudeAccounts/work".to_string(), Side::A)]),
    )
    .await;
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM projects WHERE id = 'p1' AND claude_account_id IS NULL"
        )
        .await,
        1
    );
    // The user then picks another default for the project.
    exec(&db, &["UPDATE projects SET claude_account_id = '22222222-2222-4222-8222-222222222222' WHERE id = 'p1'"]).await;
    let undo = undo_sync(
        &env(&dir),
        &db,
        &report.history_id.unwrap(),
        &K,
        &no_store(),
    )
    .await
    .unwrap();
    assert_eq!((undo.restored, undo.partial), (0, 1), "{:?}", undo.warnings);
    assert!(
        undo.warnings
            .iter()
            .any(|w| w.code == "undo_link_kept_newer"),
        "{:?}",
        undo.warnings
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM claude_accounts WHERE label = 'work'"
        )
        .await,
        1
    );
    assert_eq!(
        text(
            &db,
            "SELECT claude_account_id FROM projects WHERE id = 'p1'"
        )
        .await
        .as_deref(),
        Some("22222222-2222-4222-8222-222222222222")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Codex account deleted on the other device loses only its row here: the
/// home and its login stay (no sign-out — the token may be shared), and the
/// account coming back with the same id adopts them. Ids that aren't UUIDs
/// are never imported (they name a directory).
#[tokio::test]
async fn codex_account_delete_keeps_this_machines_home_and_login() {
    let db = test_db().await;
    let dir = temp_dir();
    let id = "33333333-3333-4333-8333-333333333333";
    let cats = cats_of(&["accounts"]);
    let acct = |id: &str, label: &str| json!({ "id": id, "label": label });
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "codex_accounts": [acct(id, "work"), acct("../../evil", "evil")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM codex_accounts").await,
        1,
        "the bad id is skipped"
    );
    assert_eq!(
        text(&db, "SELECT id FROM codex_accounts WHERE label = 'work'")
            .await
            .as_deref(),
        Some(id)
    );
    let home = dir.join("codex-accounts").join(id);
    std::fs::write(home.join("auth.json"), "{}").unwrap(); // signed in on this machine

    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "codex_accounts": [] })),
        &cats,
    )
    .await;
    apply(
        &db,
        &dir,
        plan,
        HashMap::from([("codexAccounts/work".to_string(), Side::A)]),
    )
    .await;
    assert_eq!(count(&db, "SELECT COUNT(*) FROM codex_accounts").await, 0);
    assert!(home.join("auth.json").exists(), "home and login kept");

    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "codex_accounts": [acct(id, "work")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(text(&db, "SELECT codex_home FROM codex_accounts WHERE id = '33333333-3333-4333-8333-333333333333'").await.as_deref(), Some(home.to_string_lossy().as_ref()));
    assert!(
        home.join("auth.json").exists(),
        "the returning account adopts its login"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #5: the AWS profile is written before the fingerprint is taken, so an undo right after the
/// sync is not "edited since"; the profile left in ~/.aws makes it partial, never restored.
#[tokio::test]
async fn r3_aws_undo_right_after_sync() {
    let db = test_db().await;
    let dir = temp_dir();
    let aws = dir.join("aws");
    std::fs::create_dir_all(&aws).unwrap();
    crate::commands::aws_sso::set_test_aws_dir(Some(aws.clone()));
    let cats = cats_of(&["accounts"]);
    let account = json!({
        "id": "a1", "label": "prod", "auth_method": "profile", "region": "eu-west-1", "profile_name": "prod-admin",
        "profile_config": {
            "profile": { "sso_session": "corp", "sso_account_id": "111122223333", "sso_role_name": "Admin", "region": "eu-west-1" },
            "ssoSession": { "sso_start_url": "https://corp.awsapps.com/start", "sso_region": "eu-west-1" },
        },
    });
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "aws_accounts": [account] })),
        &cats,
        Side::A,
    )
    .await;
    let config = std::fs::read_to_string(aws.join("config")).unwrap_or_default();
    assert!(config.contains("prod-admin"), "{config} {report:?}");
    assert_eq!(counts(&report, "awsAccounts").created, 1, "{report:?}");
    let undo = undo_sync(
        &env(&dir),
        &db,
        &report.history_id.unwrap(),
        &K,
        &no_store(),
    )
    .await
    .unwrap();
    crate::commands::aws_sso::set_test_aws_dir(None);
    assert!(
        !undo.warnings.iter().any(|w| w.code == "undo_edited_since"),
        "{:?}",
        undo.warnings
    );
    assert_eq!((undo.removed, undo.partial), (0, 1), "{:?}", undo.warnings);
    assert!(
        undo.warnings
            .iter()
            .any(|w| w.code == "undo_aws_profile_left"),
        "{:?}",
        undo.warnings
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM aws_accounts").await, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Review round 4 ----

/// A pending history row as phase 1 leaves it (phase 2 never ran / rolled back).
async fn pending_row(
    db: &Db,
    id: &str,
    kind: &str,
    key: &str,
    previous: Option<Value>,
    side: Option<(&str, &str)>,
) {
    sqlx::query("INSERT OR IGNORE INTO device_sync_history (id, source_device_id, at, at_ms) VALUES ('h-crash', 'dev-a', 'x', 1)")
        .execute(db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO device_sync_history_items (id, history_id, seq, kind, key, action, version, previous, has_secret, \
         state, side_prev, side_expected) VALUES (?, 'h-crash', 1, ?, ?, 'updated', 'v', ?, 0, 'pending', ?, ?)",
    )
    .bind(id)
    .bind(kind)
    .bind(key)
    .bind(previous.map(|p| p.to_string()))
    .bind(side.map(|s| s.0.to_string()))
    .bind(side.map(|s| s.1.to_string()))
    .execute(db)
    .await
    .unwrap();
}

/// #1: a pending SQLite-only row means nothing was applied: recovery drops it (never inferred
/// from the current state), and no undo can then touch a later local edit.
#[tokio::test]
async fn r4_pending_sqlite_row_is_dropped_and_a_later_edit_is_safe() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &["INSERT INTO notes (id, title, content, position, created_at, updated_at) VALUES ('n', 'n', 'B0', 0, 'c', 'u')"]).await;
    pending_row(&db, "i1", "notes", "n", Some(note("n", "B0", "u")), None).await;
    // The user saves after the interrupted sync.
    exec(&db, &["UPDATE notes SET content = 'B1' WHERE id = 'n'"]).await;
    assert_eq!(
        recover_row(&env(&dir), &db, &K, "i1").await.unwrap(),
        Recovered::Dropped
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM device_sync_history_items").await,
        0
    );
    assert_eq!(
        recover_pending(&env(&dir), &db, &K, None, &no_store())
            .await
            .unwrap(),
        0
    );
    // Nothing left to undo; the edit stays.
    let undo = undo_sync(&env(&dir), &db, "h-crash", &K, &no_store())
        .await
        .unwrap();
    assert_eq!((undo.restored, undo.removed, undo.partial), (0, 0, 0));
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'n'")
            .await
            .as_deref(),
        Some("B1")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #1: a pending row with a file side effect is resolved only on an exact match:
/// expected → done (undoable), previous → dropped, anything else → needs_attention (not undone).
#[tokio::test]
async fn r4_side_effect_rows_recover_only_on_an_exact_match() {
    let db = test_db().await;
    let dir = temp_dir();
    let file = dir.join("git.md");
    let sql = format!(
        "INSERT INTO rules (id, name, description, target, source_path, updated_at) VALUES ('r1', 'git', 'd', 'both', '{}', 'u')",
        file.display()
    );
    exec(&db, &[sql.as_str()]).await;
    let e = env(&dir);
    let fp = |content: &'static str| {
        let (db, file) = (db.clone(), file.clone());
        async move {
            std::fs::write(&file, content).unwrap();
            let item = current_item(&env(file.parent().unwrap()), &db, "rules", "git", &K)
                .await
                .unwrap();
            side_fp("rules", item.as_ref()).unwrap()
        }
    };
    let (prev, expected) = (fp("before\n").await, fp("after\n").await);
    let previous = || {
        Some(
            json!({ "id": "r1", "name": "git", "description": "d", "target": "both", "content": "before\n" }),
        )
    };

    // The side effect happened (file = what the sync wrote): done, and undoable.
    pending_row(
        &db,
        "i-done",
        "rules",
        "git",
        previous(),
        Some((&prev, &expected)),
    )
    .await;
    // Phase 1 also records the SQLite part as it was (unchanged since: the description).
    let now = current_item(&e, &db, "rules", "git", &K).await.unwrap();
    sqlx::query("UPDATE device_sync_history_items SET prev_sql = ? WHERE id = 'i-done'")
        .bind(sql_fp("rules", now.as_ref()))
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(
        recover_row(&e, &db, &K, "i-done").await.unwrap(),
        Recovered::Done
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM device_sync_history_items WHERE id = 'i-done' AND state = 'done' AND after_hash IS NOT NULL").await, 1);
    exec(&db, &["DELETE FROM device_sync_history_items"]).await;

    // Never happened (file = before): dropped.
    std::fs::write(&file, "before\n").unwrap();
    pending_row(
        &db,
        "i-prev",
        "rules",
        "git",
        previous(),
        Some((&prev, &expected)),
    )
    .await;
    assert_eq!(
        recover_row(&e, &db, &K, "i-prev").await.unwrap(),
        Recovered::Dropped
    );

    // Anything else (edited by someone): needs attention, and an undo leaves it alone.
    std::fs::write(&file, "the user's own edit\n").unwrap();
    pending_row(
        &db,
        "i-other",
        "rules",
        "git",
        previous(),
        Some((&prev, &expected)),
    )
    .await;
    assert_eq!(
        recover_row(&e, &db, &K, "i-other").await.unwrap(),
        Recovered::NeedsAttention
    );
    let undo = undo_sync(&e, &db, "h-crash", &K, &no_store())
        .await
        .unwrap();
    assert_eq!(undo.skipped, 1);
    assert!(
        undo.warnings
            .iter()
            .any(|w| w.code == "undo_needs_attention"),
        "{:?}",
        undo.warnings
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "the user's own edit\n"
    );
    let history = list_history(&db).await.unwrap();
    assert_eq!(history[0].attention, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #2: recovery transitions are conditional — a row finalised meanwhile is never touched — and
/// apply / undo can't run while the recovery holds the guard.
#[tokio::test]
async fn r4_recovery_never_touches_a_finalised_row_and_holds_the_guard() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &["INSERT INTO notes (id, title, content, position, created_at, updated_at) VALUES ('n', 'n', 'x', 0, 'c', 'u')"]).await;
    pending_row(&db, "i1", "notes", "n", Some(note("n", "x", "u")), None).await;
    // The apply finalises it between the recovery's listing and its transition.
    exec(
        &db,
        &["UPDATE device_sync_history_items SET state = 'done', after_hash = 'h' WHERE id = 'i1'"],
    )
    .await;
    assert_eq!(
        recover_row(&env(&dir), &db, &K, "i1").await.unwrap(),
        Recovered::NotPending
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM device_sync_history_items WHERE id = 'i1' AND state = 'done' AND after_hash = 'h'").await, 1);
    // One holder at a time: while the startup recovery holds it, an apply / undo gets `busy`.
    let held = crate::device_sync::commands::try_guard().expect("free");
    assert!(crate::device_sync::commands::try_guard().is_none());
    drop(held);
    assert!(crate::device_sync::commands::try_guard().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3: a secret note saved between the check and the replace is kept: the compare and the
/// replace happen in one closure on the vault data (one hold of the store lock).
#[test]
fn r4_secret_note_saved_between_check_and_replace_is_kept() {
    use crate::secret_vault::{SealedNote, VaultData};
    let n = |c: &str| SealedNote {
        vault_id: "v".into(),
        nonce: "n".into(),
        ciphertext: c.into(),
        project_id: None,
        position: 0,
        created_at: "c".into(),
        updated_at: c.into(),
    };
    let mut vault = VaultData::default();
    vault.notes.insert("s1".into(), n("checked"));
    let expected = serde_json::to_value(n("checked")).unwrap();
    // The user saves between the sync's check and its replace.
    vault.notes.insert("s1".into(), n("user"));
    assert!(!cas_note(
        &mut vault,
        "s1",
        Some(&expected),
        Some(n("from-source"))
    ));
    assert_eq!(vault.notes["s1"].ciphertext, "user");
    assert!(!cas_note(&mut vault, "s1", Some(&expected), None));
    assert!(vault.notes.contains_key("s1"));
    // Unchanged since the check: replaced / removed.
    let now = serde_json::to_value(n("user")).unwrap();
    assert!(cas_note(
        &mut vault,
        "s1",
        Some(&now),
        Some(n("from-source"))
    ));
    assert_eq!(vault.notes["s1"].ciphertext, "from-source");
}

/// #3: a rule file edited by an external editor after the check is not overwritten (re-hash right
/// before the write; best-effort, no OS lock).
#[tokio::test]
async fn r4_rule_file_edited_after_the_check_is_kept() {
    let db = test_db().await;
    let dir = temp_dir();
    let file = dir.join("git.md");
    std::fs::write(&file, "v0\n").unwrap();
    let sql = format!(
        "INSERT INTO rules (id, name, description, target, source_path, updated_at) VALUES ('r1', 'git', 'd', 'both', '{}', 'u')",
        file.display()
    );
    exec(&db, &[sql.as_str()]).await;
    let cats = cats_of(&["skillsRules"]);
    let rule = |c: &str| json!({ "rules": [{ "id": "r1", "name": "git", "description": "d", "target": "both", "content": c }] });
    sync(
        &db,
        &dir,
        payload(cats.clone(), rule("v0\n")),
        &cats,
        Side::A,
    )
    .await;
    let plan = analyze(&db, &dir, payload(cats.clone(), rule("v1\n")), &cats).await;
    assert_eq!(decision_of(&plan, "rules/git"), Decision::Take);
    let edited = file.clone();
    set_after_check_hook(Some(Box::new(move || {
        std::fs::write(&edited, "edited in an editor\n").unwrap()
    })));
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    set_after_check_hook(None);
    assert!(
        report.warnings.contains(&SyncWarning::new(
            "changed_meanwhile",
            &[("section", "rules"), ("name", "git")]
        )),
        "{:?}",
        report.warnings
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "edited in an editor\n"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_history_items WHERE kind = 'rules'"
        )
        .await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Review round 5 ----

/// VPS keys go through the Keychain: a bundle in the unchanged wire format (old peers included:
/// `managed_key` + `{passphrase, key_file_name, key_data}`) lands in the server's Keychain entry
/// by the `ServerKey` compare-and-swap — never a file under `server-keys/` — the row points at
/// the Keychain with the key's public half, and an undo puts the previous key back.
#[tokio::test]
async fn vps_sync_writes_the_managed_key_to_the_keychain_and_undo_restores_it() {
    use base64::Engine as _;
    crate::secrets::use_memory_store_for_tests();
    let db = test_db().await;
    let dir = temp_dir();
    let e = ApplyEnv {
        app: None,
        app_data: Some(dir.clone()),
        secrets: true,
        tx: Default::default(),
    };
    let store = UndoSecrets {
        save: &keep_mem,
        get: &kept_mem,
        forget: &forget_none,
    };
    // Unique ids / labels: the secret store is global to the test binary.
    let (id, label) = (
        format!("s-{}", uuid::Uuid::new_v4()),
        format!("prod-{}", uuid::Uuid::new_v4()),
    );
    exec(&db, &[format!(
        "INSERT INTO servers (id, label, host, port, username, auth_method, created_at, key_storage) \
         VALUES ('{id}', '{label}', 'h', 22, 'u', 'key', 'c', 'keychain')"
    )
    .as_str()])
    .await;
    crate::secrets::set_server_key(&id, "id_old", b"old-key-bytes").unwrap();
    crate::secrets::set_server_secret(&id, "old-pass").unwrap();

    let keys = crate::ssh_keys::tests::temp_dir("sync");
    let (private, public) =
        crate::ssh_keys::tests::keygen(&keys, "k", "ed25519", None, "new-pass", &[]);
    let cats = cats_of(&["vpsServers"]);
    let mut p = payload(
        cats.clone(),
        json!({ "vps_servers": [{
        "id": "src", "label": label, "host": "h", "port": 22, "username": "u",
        "auth_method": "key", "private_key_path": null, "managed_key": true, "tags": null
    }] }),
    );
    p.secrets.servers.insert(
        "src".into(),
        backup::ServerSecretEntry {
            passphrase: Some("new-pass".into()),
            key_file_name: Some("id_new".into()),
            key_data: Some(base64::engine::general_purpose::STANDARD.encode(&private)),
        },
    );
    let local = local_items(&e, &db, &effective(&cats, &p.categories), &K)
        .await
        .unwrap();
    let base = load_base(&db, SRC).await.unwrap();
    let plan = build_plan(p, &cats, SRC, "mac-a", local, &base, &K);
    let choices = all(&plan, Side::A);
    let r = apply_plan(&e, &db, plan, &choices, "dev-b", &K, &store)
        .await
        .unwrap();
    assert!(
        r.warnings.is_empty() && r.history_id.is_some(),
        "{:?}",
        r.warnings
    );

    let key = crate::secrets::get_server_key(&id).expect("key in the Keychain");
    assert_eq!(key.file_name, "id_new");
    assert_eq!(key.bytes().unwrap().as_slice(), private.as_slice());
    assert_eq!(
        crate::secrets::get_server_secret(&id).passphrase.as_deref(),
        Some("new-pass")
    );
    let q = |col: &str| format!("SELECT {col} FROM servers WHERE id = '{id}'");
    assert_eq!(
        text(&db, &q("key_storage")).await.as_deref(),
        Some("keychain")
    );
    assert_eq!(
        count(
            &db,
            &format!("SELECT COUNT(*) FROM servers WHERE id = '{id}' AND private_key_path IS NULL")
        )
        .await,
        1
    );
    assert_eq!(
        text(&db, &q("public_key")).await,
        crate::ssh_keys::normalize_public_key(&public)
    );
    assert!(!dir.join("server-keys").exists(), "no key file is written");

    // Undo: the previous key and passphrase come back.
    let undo = undo_sync(&e, &db, &r.history_id.unwrap(), &K, &store)
        .await
        .unwrap();
    assert_eq!(undo.restored, 1, "{:?}", undo.warnings);
    let key = crate::secrets::get_server_key(&id).unwrap();
    assert_eq!(
        (key.file_name.as_str(), key.bytes().unwrap().as_slice()),
        ("id_old", b"old-key-bytes".as_slice())
    );
    assert_eq!(
        crate::secrets::get_server_secret(&id).passphrase.as_deref(),
        Some("old-pass")
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&keys);
}

/// A settings backup file written by an older Devdy (managed key as `key_data` in the sealed
/// secrets) restores the key into the Keychain, not into a file.
#[tokio::test]
async fn an_old_backup_restores_the_managed_key_into_the_keychain() {
    use base64::Engine as _;
    crate::secrets::use_memory_store_for_tests();
    let db = test_db().await;
    let label = format!("old-backup-{}", uuid::Uuid::new_v4());
    let entry: backup::VpsEntry = serde_json::from_value(json!({
        "id": "src-id", "label": label, "host": "h", "port": 2222, "username": "root",
        "auth_method": "key", "managed_key": true
    }))
    .unwrap();
    // The old format exactly as an older build wrote it.
    let secret: backup::ServerSecretEntry = serde_json::from_value(json!({
        "passphrase": null, "key_file_name": "id_rsa", "key_data": base64::engine::general_purpose::STANDARD.encode(b"legacy-key")
    }))
    .unwrap();
    let r = backup::import_vps(&db, &entry, Some(&secret), true)
        .await
        .unwrap();
    assert_eq!(r, backup::Upsert::Created);
    let id = text(
        &db,
        &format!("SELECT id FROM servers WHERE label = '{label}'"),
    )
    .await
    .unwrap();
    let key = crate::secrets::get_server_key(&id).unwrap();
    assert_eq!(
        (key.file_name.as_str(), key.bytes().unwrap().as_slice()),
        ("id_rsa", b"legacy-key".as_slice())
    );
    assert_eq!(
        text(
            &db,
            &format!("SELECT key_storage FROM servers WHERE id = '{id}'")
        )
        .await
        .as_deref(),
        Some("keychain")
    );
    assert_eq!(
        count(
            &db,
            &format!("SELECT COUNT(*) FROM servers WHERE id = '{id}' AND private_key_path IS NULL")
        )
        .await,
        1
    );
    // Importing the same backup again changes nothing.
    assert_eq!(
        backup::import_vps(&db, &entry, Some(&secret), true)
            .await
            .unwrap(),
        backup::Upsert::Unchanged
    );
    // A user key file stays a path.
    let user: backup::VpsEntry = serde_json::from_value(json!({
        "id": "u", "label": format!("{label}-user"), "host": "h", "port": 22, "username": "u",
        "auth_method": "key", "private_key_path": "/Users/u/.ssh/id_ed25519"
    }))
    .unwrap();
    backup::import_vps(&db, &user, None, true).await.unwrap();
    let q = format!(
        "SELECT key_storage || ':' || private_key_path FROM servers WHERE label = '{label}-user'"
    );
    assert_eq!(
        text(&db, &q).await.as_deref(),
        Some("file:/Users/u/.ssh/id_ed25519")
    );
}

/// #1: after a side effect may have happened, a failure — even a compare-and-swap mismatch —
/// never drops the journal row; only a mismatch found before any side effect does.
#[test]
fn r5_journal_is_kept_after_any_side_effect() {
    assert!(!keep_journal(true, false));
    assert!(keep_journal(true, true));
    assert!(keep_journal(false, true));
    assert!(keep_journal(false, false));
}

/// #2: a pending row whose file side effect happened is undoable only while its SQLite part is
/// untouched (and then only for the files); a user edit of the SQLite fields → needs_attention.
#[tokio::test]
async fn r5_recovery_refuses_a_side_effect_row_once_its_sqlite_part_was_edited() {
    let db = test_db().await;
    let dir = temp_dir();
    let file = dir.join("git.md");
    let sql = format!(
        "INSERT INTO rules (id, name, description, target, source_path, updated_at) VALUES ('r1', 'git', 'd', 'both', '{}', 'u')",
        file.display()
    );
    exec(&db, &[sql.as_str()]).await;
    let e = env(&dir);
    let read = || async {
        current_item(&env(&dir), &db, "rules", "git", &K)
            .await
            .unwrap()
    };
    std::fs::write(&file, "before\n").unwrap();
    let before = read().await;
    let (prev, prev_sql) = (
        side_fp("rules", before.as_ref()).unwrap(),
        sql_fp("rules", before.as_ref()),
    );
    std::fs::write(&file, "after\n").unwrap();
    let expected = side_fp("rules", read().await.as_ref()).unwrap();
    let pending = |id: &'static str| {
        let (db, prev, expected, prev_sql) =
            (db.clone(), prev.clone(), expected.clone(), prev_sql.clone());
        async move {
            pending_row(&db, id, "rules", "git", None, Some((&prev, &expected))).await;
            sqlx::query("UPDATE device_sync_history_items SET prev_sql = ? WHERE id = ?")
                .bind(&prev_sql)
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
    };
    // File written by the sync, SQLite untouched: undoable, files only.
    pending("i-ok").await;
    assert_eq!(
        recover_row(&e, &db, &K, "i-ok").await.unwrap(),
        Recovered::Done
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_history_items WHERE id = 'i-ok' AND side_only = 1"
        )
        .await,
        1
    );
    // Same file state, but the user edited the description since: never taken as the sync's.
    exec(
        &db,
        &["UPDATE rules SET description = 'D1' WHERE id = 'r1'"],
    )
    .await;
    pending("i-edited").await;
    assert_eq!(
        recover_row(&e, &db, &K, "i-edited").await.unwrap(),
        Recovered::NeedsAttention
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn r5_side_only_undo_keeps_the_sqlite_fields() {
    let current = json!({ "name": "git", "description": "D1 (user)", "content": "after" });
    let previous = json!({ "name": "git", "description": "d", "content": "before" });
    assert_eq!(
        side_only_entry(&current, &previous),
        json!({ "name": "git", "description": "D1 (user)", "content": "before" })
    );
}

/// #3: a value saved over the compare-and-swap's before the read-back is never recorded as the
/// sync's result: the fingerprint is what was written, the item is partial, its undo refuses.
#[test]
fn r5_after_fingerprint_is_what_the_swap_wrote() {
    let bundle: backup::Bundle = serde_json::from_value(json!({
        "format": "devdy-settings-backup", "version": 1, "exported_at": "",
        "github_accounts": [{ "id": "g1", "label": "work", "username": "me" }],
        "vps_servers": [{ "id": "v1", "label": "prod", "host": "h", "port": 22, "username": "u", "auth_method": "key" }],
    }))
    .unwrap();
    let item = |gh: &str, pass: &str| {
        let mut sec = backup::SecretPayload::default();
        sec.github.insert("g1".into(), gh.into());
        sec.servers.insert(
            "v1".into(),
            backup::ServerSecretEntry {
                passphrase: Some(pass.into()),
                ..Default::default()
            },
        );
        crate::device_sync::items::extract_items(
            &bundle,
            &sec,
            &Default::default(),
            &cats_of(&["accounts", "vpsServers"]),
            &K,
        )
    };
    let (wrote, saved_over) = (item("A1", "P1"), item("B2", "P2"));
    let find = |items: &Vec<crate::device_sync::items::Item>, kind: &str| {
        items.iter().find(|i| i.kind == kind).unwrap().clone()
    };
    // GitHub token: B2 read back after writing A1.
    let (full, ok) = after_fingerprint(
        "githubAccounts",
        &find(&saved_over, "githubAccounts"),
        Some(&Some(json!("A1"))),
        &K,
    );
    assert!(!ok);
    assert_eq!(full, find(&wrote, "githubAccounts").full);
    assert_ne!(full, find(&saved_over, "githubAccounts").full);
    // Read back as written: its own fingerprint.
    let (full, ok) = after_fingerprint(
        "githubAccounts",
        &find(&wrote, "githubAccounts"),
        Some(&Some(json!("A1"))),
        &K,
    );
    assert!(ok);
    assert_eq!(full, find(&wrote, "githubAccounts").full);
    // VPS server: the slot is its whole secret (passphrase + managed key).
    let written = json!({ "passphrase": "P1", "key_file_name": null, "key_data": null });
    let (full, ok) = after_fingerprint(
        "vpsServers",
        &find(&saved_over, "vpsServers"),
        Some(&Some(written)),
        &K,
    );
    assert!(!ok);
    assert_eq!(full, find(&wrote, "vpsServers").full);
}

/// #4: prune forgets the kept secrets first and keeps the rows when that fails; it also
/// forgets secrets whose history item no longer exists.
#[tokio::test]
async fn r5_prune_forgets_secrets_first_and_reconciles_orphans() {
    let db = test_db().await;
    let day = 24 * 3600 * 1000;
    exec(&db, &[
        &format!("INSERT INTO device_sync_history (id, source_device_id, at, at_ms) VALUES ('old', 's', 'x', {})", 100 * day - 4 * day),
        "INSERT INTO device_sync_history_items (id, history_id, seq, kind, key, action, version, has_secret) VALUES ('i-old', 'old', 0, 'notes', 'n', 'updated', 'v', 1)",
        &format!("INSERT INTO device_sync_history (id, source_device_id, at, at_ms) VALUES ('new', 's', 'x', {})", 100 * day),
        "INSERT INTO device_sync_history_items (id, history_id, seq, kind, key, action, version, has_secret) VALUES ('i-new', 'new', 0, 'notes', 'n', 'updated', 'v', 1)",
    ]).await;
    let store = std::sync::Mutex::new(std::collections::BTreeSet::from([
        "i-old".to_string(),
        "i-new".to_string(),
        "i-lost".to_string(),
    ]));
    let kept: Vec<String> = store.lock().unwrap().iter().cloned().collect();
    // The Keychain write fails: the rows stay (retried next time), nothing half-done.
    let failing = |_: &[String]| Err("keychain locked".to_string());
    assert!(prune_history(&db, 100 * day, &kept, &failing)
        .await
        .is_err());
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_history_items WHERE id = 'i-old'"
        )
        .await,
        1
    );
    // Works: secrets first, then rows; the orphan 'i-lost' is forgotten too, 'i-new' kept.
    let forget = |ids: &[String]| {
        let mut s = store.lock().unwrap();
        for id in ids {
            s.remove(id);
        }
        Ok(())
    };
    prune_history(&db, 100 * day, &kept, &forget).await.unwrap();
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_history_items WHERE id = 'i-old'"
        )
        .await,
        0
    );
    assert_eq!(
        *store.lock().unwrap(),
        std::collections::BTreeSet::from(["i-new".to_string()])
    );
}

// ---- Review round 6 ----

/// A: while a sync holds the freeze, a gated write (here Focus settings) waits; the sync's own
/// task passes the same gate (no deadlock), and runs a real apply meanwhile; the write goes
/// through once the sync ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r6_freeze_holds_gated_writes_until_the_sync_ends() {
    let _serial = crate::sync_freeze::TEST_SERIAL.lock().await;
    let db = test_db().await;
    let dir = temp_dir();
    let sync = crate::sync_freeze::exclusive(None, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    let (wdb, wrote) = (
        db.clone(),
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    let flag = wrote.clone();
    let write = tokio::spawn(async move {
        let s = crate::focus::settings::FocusSettings {
            work_start: "07:30".into(),
            ..Default::default()
        };
        crate::focus::settings::save(&wdb, s).await.unwrap();
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    // The sync's own task: a gated fn and a whole apply, both without waiting.
    let own = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        crate::focus::settings::save(&db, crate::focus::settings::FocusSettings::default()),
    )
    .await;
    assert!(matches!(own, Ok(Ok(_))), "the sync passes its own gate");
    let cats = cats_of(&["notes"]);
    let r = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        sync_report(
            &db,
            &dir,
            payload(cats.clone(), json!({ "notes": [note("n", "v", "u")] })),
            &cats,
        ),
    )
    .await
    .expect("an apply under the freeze never deadlocks");
    assert_eq!(counts(&r, "notes").created, 1);
    assert!(
        !wrote.load(std::sync::atomic::Ordering::SeqCst),
        "the gated write waits for the sync"
    );
    drop(sync);
    write.await.unwrap();
    assert!(wrote.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(
        text(
            &db,
            "SELECT value FROM settings WHERE key = 'focus.work_start'"
        )
        .await
        .as_deref(),
        Some("07:30")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

async fn sync_report(
    db: &Db,
    dir: &std::path::Path,
    p: SyncPayload,
    cats: &SyncCategories,
) -> SyncReport {
    sync(db, dir, p, cats, Side::A).await
}

/// B: a value a compare-and-swap wrote, gone right after (deleted by another command): the
/// history keeps what was written, never "absent" — the undo refuses instead of re-creating.
#[test]
fn r6_after_state_of_a_written_item_gone_right_after() {
    let bundle: backup::Bundle = serde_json::from_value(json!({
        "format": "devdy-settings-backup", "version": 1, "exported_at": "",
        "github_accounts": [{ "id": "g1", "label": "work" }],
    }))
    .unwrap();
    let mut sec = backup::SecretPayload::default();
    sec.github.insert("g1".into(), "A1".into());
    let items = crate::device_sync::items::extract_items(
        &bundle,
        &sec,
        &Default::default(),
        &cats_of(&["accounts"]),
        &K,
    );
    let written = &items[0];
    let (fp, as_written) = after_state(
        "githubAccounts",
        None,
        Some(&Some(json!("A1"))),
        Some(written),
        &K,
    );
    assert!(!as_written);
    assert_eq!(fp.as_deref(), Some(written.full.as_str()));
    // A delete (wrote "nothing") that reads back absent: as expected.
    assert_eq!(
        after_state("githubAccounts", None, Some(&None), None, &K),
        (None, true)
    );
}

/// B: an account delete removes only its rows after the token's compare-and-swap — no second,
/// unconditional token delete. (Here, without a Keychain, that delete would also block on it.)
#[tokio::test]
async fn r6_account_delete_is_rows_only_after_the_swap() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["accounts"]);
    let acct = |id: &str, label: &str| json!({ "id": id, "label": label });
    exec(
        &db,
        &[
            "INSERT INTO github_accounts (id, label, created_at) VALUES ('g1', 'work', 'c')",
            "INSERT INTO github_accounts (id, label, created_at) VALUES ('g2', 'home', 'c')",
        ],
    )
    .await;
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "github_accounts": [acct("g1", "work"), acct("g2", "home")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let r = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        sync_report(
            &db,
            &dir,
            payload(
                cats.clone(),
                json!({ "github_accounts": [acct("g2", "home")] }),
            ),
            &cats,
        ),
    )
    .await
    .expect("no Keychain access on the delete path");
    assert_eq!(counts(&r, "githubAccounts").deleted, 1, "{r:?}");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM github_accounts WHERE id = 'g1'").await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// C: a rule delete moves its file only once the row is really gone — a rolled-back item keeps
/// its row AND its file in place; a committed one has its file moved out after.
#[tokio::test]
async fn r6_rule_delete_moves_files_only_after_commit() {
    let db = test_db().await;
    let dir = temp_dir();
    let (git, other) = (dir.join("git.md"), dir.join("other.md"));
    std::fs::write(&git, "Commit in English.\n").unwrap();
    std::fs::write(&other, "x\n").unwrap();
    let sqls = [
        format!("INSERT INTO rules (id, name, description, target, source_path, updated_at) VALUES ('r1', 'git', 'd', 'both', '{}', 'u')", git.display()),
        format!("INSERT INTO rules (id, name, description, target, source_path, updated_at) VALUES ('r2', 'other', 'd', 'both', '{}', 'u')", other.display()),
    ];
    let refs: Vec<&str> = sqls.iter().map(String::as_str).collect();
    exec(&db, &refs).await;
    let cats = cats_of(&["skillsRules"]);
    let rule = |n: &str, c: &str| json!({ "id": n, "name": n, "description": "d", "target": "both", "content": c });
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "rules": [rule("git", "Commit in English.\n"), rule("other", "x\n")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    // The source deleted 'git'; the item's finalisation fails → rolled back.
    exec(&db, &["CREATE TRIGGER no_finish BEFORE UPDATE OF state ON device_sync_history_items BEGIN SELECT RAISE(ABORT, 'crash'); END"]).await;
    let only_other = json!({ "rules": [rule("other", "x\n")] });
    let r = sync(
        &db,
        &dir,
        payload(cats.clone(), only_other.clone()),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(counts(&r, "rules").failed, 1, "{r:?}");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM rules WHERE id = 'r1'").await,
        1
    );
    assert!(git.exists(), "the file stays where the row points");
    // Committed this time: the row is gone, then its file is moved out.
    exec(&db, &["DROP TRIGGER no_finish"]).await;
    let r = sync(&db, &dir, payload(cats.clone(), only_other), &cats, Side::A).await;
    assert_eq!(counts(&r, "rules").deleted, 1, "{r:?}");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM rules WHERE id = 'r1'").await,
        0
    );
    assert!(!git.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// C: an undo interrupted on one item is journaled: that item is not finalised, the entry stays
/// undoable (no `undone_at`), and running the undo again completes it without redoing the rest.
#[tokio::test]
async fn r6_an_interrupted_undo_can_be_completed() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("a", "a0", "u"), note("b", "b0", "u")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let r = sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "notes": [note("a", "a1", "u"), note("b", "b1", "u")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let hid = r.history_id.unwrap();
    exec(&db, &["CREATE TRIGGER crash_b BEFORE UPDATE OF undo_state ON device_sync_history_items \
                 WHEN NEW.undo_state = 'done' AND OLD.key = 'b' BEGIN SELECT RAISE(ABORT, 'crash'); END"]).await;
    let undo = undo_sync(&env(&dir), &db, &hid, &K, &no_store())
        .await
        .unwrap();
    assert_eq!(undo.restored, 1, "{:?}", undo.warnings);
    assert!(
        undo.warnings.iter().any(|w| w.code == "undo_incomplete"),
        "{:?}",
        undo.warnings
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'a'")
            .await
            .as_deref(),
        Some("a0")
    );
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'b'")
            .await
            .as_deref(),
        Some("b1")
    );
    let undone = format!(
        "SELECT COUNT(*) FROM device_sync_history WHERE id = '{hid}' AND undone_at IS NOT NULL"
    );
    assert_eq!(
        count(&db, &undone).await,
        0,
        "not undone while an item is unfinished"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_history_items WHERE undo_state = 'pending'"
        )
        .await,
        0
    );
    // Again, after the crash cause is gone: completes 'b' only.
    exec(&db, &["DROP TRIGGER crash_b"]).await;
    let undo = undo_sync(&env(&dir), &db, &hid, &K, &no_store())
        .await
        .unwrap();
    assert_eq!((undo.restored, undo.skipped), (1, 0), "{:?}", undo.warnings);
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'b'")
            .await
            .as_deref(),
        Some("b0")
    );
    assert_eq!(count(&db, &undone).await, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Review round 7 ----

/// 1a: the in-app file editor's write waits for a sync, for its whole (blocking) duration.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r7_project_file_writes_wait_for_the_sync() {
    let _serial = crate::sync_freeze::TEST_SERIAL.lock().await;
    let dir = temp_dir();
    let file = dir.join("SKILL.md");
    std::fs::write(&file, "before").unwrap();
    let sync = crate::sync_freeze::exclusive(None, std::time::Duration::from_secs(5))
        .await
        .unwrap();
    let (root, path) = (
        dir.to_string_lossy().into_owned(),
        file.to_string_lossy().into_owned(),
    );
    let write = tokio::spawn(crate::commands::files::write_project_file(
        root,
        path,
        "edited".into(),
        None,
    ));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "before",
        "the editor's save waits for the sync"
    );
    drop(sync);
    write.await.unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "edited");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 1b: the cross-process flag (read by sidecar-mcp inside its own transactions) is set exactly
/// while a sync holds the freeze, after the in-process side is held.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r7_the_process_flag_is_set_for_the_whole_freeze() {
    let _serial = crate::sync_freeze::TEST_SERIAL.lock().await;
    let db = test_db().await;
    let flag = "SELECT COUNT(*) FROM settings WHERE key = 'device_sync_frozen'";
    let during = crate::sync_freeze::frozen(None, &db, std::time::Duration::from_secs(5), async {
        assert!(
            crate::sync_freeze::is_frozen(),
            "in-process side held first"
        );
        Ok(count(&db, flag).await)
    })
    .await
    .unwrap();
    assert_eq!(during, 1);
    assert_eq!(count(&db, flag).await, 0, "cleared when the sync ends");
    // A failing operation clears it too.
    let r: Result<(), String> =
        crate::sync_freeze::frozen(None, &db, std::time::Duration::from_secs(5), async {
            Err("boom".into())
        })
        .await;
    assert!(r.is_err());
    assert_eq!(count(&db, flag).await, 0);
    // A stale one (crash) is dropped at startup.
    exec(
        &db,
        &["INSERT INTO settings (key, value) VALUES ('device_sync_frozen', '1')"],
    )
    .await;
    crate::sync_freeze::clear_process_flag(&db).await;
    assert_eq!(count(&db, flag).await, 0);
}

/// 1c: skills / rules: the after-state is what the sync WROTE; an edit landing before the
/// read-back is not taken as the sync's result (partial, undo refuses).
#[test]
fn r7_skill_rule_after_state_is_what_was_written() {
    let bundle = |content: &str| -> backup::Bundle {
        serde_json::from_value(json!({
            "format": "devdy-settings-backup", "version": 1, "exported_at": "",
            "rules": [{ "id": "r1", "name": "git", "description": "d", "target": "both", "content": content }],
        }))
        .unwrap()
    };
    let item = |content: &str| {
        crate::device_sync::items::extract_items(
            &bundle(content),
            &Default::default(),
            &Default::default(),
            &cats_of(&["skillsRules"]),
            &K,
        )
        .remove(0)
    };
    let (written, edited) = (item("from the sync"), item("user edit after the write"));
    let w = json!("from the sync");
    // Read back as written: its own fingerprint.
    assert_eq!(after_files_state("rules", Some(&written), Some(&w)), None);
    // Edited in between: the fingerprint of what was written, flagged.
    let (fp, ok) = after_files_state("rules", Some(&edited), Some(&w)).unwrap();
    assert!(!ok);
    assert_eq!(fp.as_deref(), Some(written.full.as_str()));
    assert_ne!(fp.as_deref(), Some(edited.full.as_str()));
    // Gone right after: never "absent".
    let (fp, ok) = after_files_state("rules", None, Some(&w)).unwrap();
    assert!(!ok && fp.is_some());
    assert_eq!(after_files_state("notes", Some(&written), Some(&w)), None);
}

static KEPT: std::sync::LazyLock<std::sync::Mutex<HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);
fn keep_mem(id: &str, json: &str) -> Result<(), String> {
    KEPT.lock()
        .unwrap()
        .insert(id.to_string(), json.to_string());
    Ok(())
}
fn kept_mem(id: &str) -> Option<String> {
    KEPT.lock().unwrap().get(id).cloned()
}

/// 2: an account (metadata + token) whose undo was interrupted right after the token's
/// compare-and-swap (SQLite rolled back): recovery marks it "side restored", the entry is not
/// undone yet, and the next undo completes the metadata without touching the token again.
#[tokio::test]
async fn r7_undo_interrupted_after_the_token_swap_is_completed() {
    crate::secrets::use_memory_store_for_tests();
    let db = test_db().await;
    let dir = temp_dir();
    let e = ApplyEnv {
        app: None,
        app_data: Some(dir.clone()),
        secrets: true,
        tx: Default::default(),
    };
    let store = UndoSecrets {
        save: &keep_mem,
        get: &kept_mem,
        forget: &forget_none,
    };
    // A local account whose token / username the source changes. Unique ids: the store is global.
    let (id, label) = (
        format!("g-{}", uuid::Uuid::new_v4()),
        format!("work-{}", uuid::Uuid::new_v4()),
    );
    exec(&db, &[format!("INSERT INTO github_accounts (id, label, username, created_at) VALUES ('{id}', '{label}', 'old-user', 'c')").as_str()]).await;
    crate::secrets::set_account_pat(&id, "T0").unwrap();
    let cats = cats_of(&["accounts"]);
    let account = |user: &str| json!({ "github_accounts": [{ "id": "src", "label": label, "username": user }] });
    let with_token = |user: &str, token: &str| {
        let mut p = payload(cats.clone(), account(user));
        p.secrets.github.insert("src".into(), token.into());
        p
    };
    let run = |p: SyncPayload| {
        let (db, e, store) = (db.clone(), &e, &store);
        async move {
            let cats = cats_of(&["accounts"]);
            let local = local_items(e, &db, &effective(&cats, &p.categories), &K)
                .await
                .unwrap();
            let base = load_base(&db, SRC).await.unwrap();
            let plan = build_plan(p, &cats, SRC, "mac-a", local, &base, &K);
            let choices = all(&plan, Side::A);
            apply_plan(e, &db, plan, &choices, "dev-b", &K, store)
                .await
                .unwrap()
        }
    };
    let r = run(with_token("new-user", "T1")).await;
    assert_eq!(crate::secrets::get_account_pat(&id).unwrap(), "T1", "{r:?}");
    let hid = r.history_id.expect("a change was recorded");

    // The undo's SQLite part fails right after its token swap (as a crash would).
    exec(
        &db,
        &[
            "CREATE TRIGGER crash_undo BEFORE UPDATE OF undo_state ON device_sync_history_items \
                 WHEN NEW.undo_state = 'done' BEGIN SELECT RAISE(ABORT, 'crash'); END",
        ],
    )
    .await;
    let undo = undo_sync(&e, &db, &hid, &K, &store).await.unwrap();
    assert_eq!(
        crate::secrets::get_account_pat(&id).unwrap(),
        "T0",
        "the token swap happened"
    );
    assert_eq!(
        text(
            &db,
            &format!("SELECT username FROM github_accounts WHERE id = '{id}'")
        )
        .await
        .as_deref(),
        Some("new-user")
    );
    let state =
        format!("SELECT undo_state FROM device_sync_history_items WHERE history_id = '{hid}'");
    assert_eq!(
        text(&db, &state).await.as_deref(),
        Some("side_restored"),
        "{:?}",
        undo.warnings
    );
    let undone = format!(
        "SELECT COUNT(*) FROM device_sync_history WHERE id = '{hid}' AND undone_at IS NOT NULL"
    );
    assert_eq!(
        count(&db, &undone).await,
        0,
        "not undone while an item is unfinished"
    );

    // Next undo: completes the metadata; the token stays as the first attempt put it back.
    exec(&db, &["DROP TRIGGER crash_undo"]).await;
    let undo = undo_sync(&e, &db, &hid, &K, &store).await.unwrap();
    assert_eq!(undo.restored, 1, "{:?}", undo.warnings);
    assert_eq!(
        text(
            &db,
            &format!("SELECT username FROM github_accounts WHERE id = '{id}'")
        )
        .await
        .as_deref(),
        Some("old-user")
    );
    assert_eq!(crate::secrets::get_account_pat(&id).unwrap(), "T0");
    assert_eq!(count(&db, &undone).await, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Final review ----

/// Write `sql` to the test DB from another connection, synchronously (from a sync test hook).
fn write_elsewhere(db: &Db, sql: &'static str) {
    let opts = (*db.connect_options()).clone();
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let pool = sqlx::sqlite::SqlitePoolOptions::new()
                    .max_connections(1)
                    .connect_with(opts)
                    .await
                    .unwrap();
                sqlx::query(sql).execute(&pool).await.unwrap();
                pool.close().await;
            })
    })
    .join()
    .unwrap();
}

/// A resumed undo (side already put back) whose item changes between its two steps keeps its
/// `side_restored` marker — never "skipped" — so the entry is not marked undone; a later run
/// that finds it changed for good marks it `needs_attention`, still not undone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_a_resumed_undo_changed_between_steps_keeps_its_marker() {
    crate::secrets::use_memory_store_for_tests();
    let db = test_db().await;
    let dir = temp_dir();
    let e = ApplyEnv {
        app: None,
        app_data: Some(dir.clone()),
        secrets: true,
        tx: Default::default(),
    };
    let store = UndoSecrets {
        save: &keep_mem,
        get: &kept_mem,
        forget: &forget_none,
    };
    let id = format!("g-{}", uuid::Uuid::new_v4());
    let label = format!("work-{}", uuid::Uuid::new_v4());
    exec(&db, &[format!("INSERT INTO github_accounts (id, label, username, created_at) VALUES ('{id}', '{label}', 'old-user', 'c')").as_str()]).await;
    crate::secrets::set_account_pat(&id, "T0").unwrap();
    let cats = cats_of(&["accounts"]);
    let mut p = payload(
        cats.clone(),
        json!({ "github_accounts": [{ "id": "src", "label": label, "username": "new-user" }] }),
    );
    p.secrets.github.insert("src".into(), "T1".into());
    let local = local_items(&e, &db, &effective(&cats, &p.categories), &K)
        .await
        .unwrap();
    let base = load_base(&db, SRC).await.unwrap();
    let plan = build_plan(p, &cats, SRC, "mac-a", local, &base, &K);
    let choices = all(&plan, Side::A);
    let hid = apply_plan(&e, &db, plan, &choices, "dev-b", &K, &store)
        .await
        .unwrap()
        .history_id
        .unwrap();
    // First undo: interrupted right after its token swap → side_restored.
    exec(
        &db,
        &[
            "CREATE TRIGGER crash_undo BEFORE UPDATE OF undo_state ON device_sync_history_items \
                 WHEN NEW.undo_state = 'done' BEGIN SELECT RAISE(ABORT, 'crash'); END",
        ],
    )
    .await;
    undo_sync(&e, &db, &hid, &K, &store).await.unwrap();
    exec(&db, &["DROP TRIGGER crash_undo"]).await;
    let state =
        format!("SELECT undo_state FROM device_sync_history_items WHERE history_id = '{hid}'");
    assert_eq!(text(&db, &state).await.as_deref(), Some("side_restored"));
    let undone = format!(
        "SELECT COUNT(*) FROM device_sync_history WHERE id = '{hid}' AND undone_at IS NOT NULL"
    );

    // Resumed: the account is edited between the journal step and the change step.
    let hook_db = db.clone();
    let edit: &'static str = Box::leak(
        format!("UPDATE github_accounts SET username = 'edited' WHERE id = '{id}'")
            .into_boxed_str(),
    );
    set_between_undo_steps_hook(Some(Box::new(move || write_elsewhere(&hook_db, edit))));
    let undo = undo_sync(&e, &db, &hid, &K, &store).await.unwrap();
    set_between_undo_steps_hook(None);
    assert_eq!(undo.restored, 0, "{:?}", undo.warnings);
    assert_eq!(
        text(&db, &state).await.as_deref(),
        Some("side_restored"),
        "the marker is kept"
    );
    assert_eq!(
        count(&db, &undone).await,
        0,
        "never undone while half-restored"
    );

    // Next run: changed for good → needs attention, still not undone; the user's edit stays.
    let undo = undo_sync(&e, &db, &hid, &K, &store).await.unwrap();
    assert!(
        undo.warnings
            .iter()
            .any(|w| w.code == "undo_needs_attention"),
        "{:?}",
        undo.warnings
    );
    assert_eq!(text(&db, &state).await.as_deref(), Some("needs_attention"));
    assert_eq!(count(&db, &undone).await, 0);
    assert_eq!(
        text(
            &db,
            &format!("SELECT username FROM github_accounts WHERE id = '{id}'")
        )
        .await
        .as_deref(),
        Some("edited")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The flag's clear is retried before the freeze is released; still failing, it is retried in
/// the background and the freeze stays reported as on until it works.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_a_flag_that_cannot_be_cleared_keeps_the_freeze_reported() {
    let _serial = crate::sync_freeze::TEST_SERIAL.lock().await;
    let db = test_db().await;
    let flag = "SELECT COUNT(*) FROM settings WHERE key = 'device_sync_frozen'";
    exec(&db, &["CREATE TRIGGER no_clear BEFORE DELETE ON settings WHEN OLD.key = 'device_sync_frozen' \
                 BEGIN SELECT RAISE(ABORT, 'locked'); END"]).await;
    let r = crate::sync_freeze::frozen(None, &db, std::time::Duration::from_secs(5), async {
        Ok(())
    })
    .await;
    assert!(r.is_ok());
    assert_eq!(count(&db, flag).await, 1, "still set");
    assert!(
        crate::sync_freeze::is_frozen(),
        "reported as frozen while the flag is stuck"
    );
    exec(&db, &["DROP TRIGGER no_clear"]).await;
    let t0 = std::time::Instant::now();
    while crate::sync_freeze::is_frozen() && t0.elapsed() < std::time::Duration::from_secs(10) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        !crate::sync_freeze::is_frozen(),
        "cleared by the background retry"
    );
    assert_eq!(count(&db, flag).await, 0);
}

/// A panic in the sync clears the flag before the freeze is released; and a clear only ever
/// removes its own flag, never a newer sync's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_the_flag_is_cleared_before_release_and_only_by_its_owner() {
    let _serial = crate::sync_freeze::TEST_SERIAL.lock().await;
    let db = test_db().await;
    let flag = "SELECT COUNT(*) FROM settings WHERE key = 'device_sync_frozen'";
    let pdb = db.clone();
    let joined = tokio::spawn(async move {
        crate::sync_freeze::frozen(None, &pdb, std::time::Duration::from_secs(5), async {
            if true {
                panic!("sync crashed");
            }
            Ok(())
        })
        .await
    })
    .await;
    assert!(joined.unwrap_err().is_panic(), "the panic is resumed");
    assert_eq!(
        count(&db, flag).await,
        0,
        "cleared before the freeze was released"
    );
    assert!(!crate::sync_freeze::is_frozen());
    // An old freeze's clear (late) after a newer sync set its own flag: the newer one stays.
    let old = crate::sync_freeze::set_process_flag(&db).await.unwrap();
    exec(
        &db,
        &["UPDATE settings SET value = 'newer-sync-token' WHERE key = 'device_sync_frozen'"],
    )
    .await;
    assert!(old.clear(None).await);
    assert_eq!(
        text(
            &db,
            "SELECT value FROM settings WHERE key = 'device_sync_frozen'"
        )
        .await
        .as_deref(),
        Some("newer-sync-token")
    );
}

// ---- Project matching (`project_match`) ----

fn note_in(id: &str, project: Value) -> Value {
    let mut n = note(id, "c", "u");
    n["project"] = project;
    n
}

#[tokio::test]
async fn refs_match_by_repo_and_the_match_is_remembered_across_renames() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p-shop', 'shop', '/here/shop', 'c')",
        "INSERT INTO repos (id, project_id, name, path, github_owner, github_repo, created_at) \
         VALUES ('r1', 'p-shop', 'api', '/here/shop/api', 'acme', 'shop-api', 'c')",
        // Same name as the source's, other repo: must not win over the repo match.
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p-other', 'Shop V2', '/here/v2', 'c')",
        "INSERT INTO repos (id, project_id, name, path, github_owner, github_repo, created_at) \
         VALUES ('r2', 'p-other', 'x', '/here/v2/x', 'acme', 'unrelated', 'c')",
    ]).await;
    let cats = cats_of(&["notes"]);
    // Notes only (Projects not ticked): the reference itself carries id + repo keys.
    let r = json!({ "name": "Shop v2", "path": "/src/shop", "id": "sp1", "repo_keys": ["github:ACME/Shop-API"] });
    let p = payload(cats.clone(), json!({ "notes": [note_in("n1", r.clone())] }));
    let plan = analyze(&db, &dir, p, &cats).await;
    let views = plan.summary().projects;
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].local_name.as_deref(), Some("shop"));
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        text(&db, "SELECT project_id FROM notes WHERE id = 'n1'")
            .await
            .as_deref(),
        Some("p-shop")
    );
    assert_eq!(
        text(&db, "SELECT local_project_id FROM device_sync_project_map WHERE source_device_id = 'dev-a' AND source_project_key = 'sp1'").await.as_deref(),
        Some("p-shop")
    );

    // Same content again: unchanged (the reference hashes as the local project's name).
    let p = payload(cats.clone(), json!({ "notes": [note_in("n1", r.clone())] }));
    let plan = analyze(&db, &dir, p, &cats).await;
    assert_eq!(decision_of(&plan, "notes/n1"), Decision::Keep);

    // The local project loses its repo and is renamed: the remembered mapping still holds.
    exec(
        &db,
        &[
            "DELETE FROM repos WHERE id = 'r1'",
            "UPDATE projects SET name = 'webshop' WHERE id = 'p-shop'",
        ],
    )
    .await;
    let mut changed = note_in("n1", r);
    changed["content"] = json!("edited there");
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [changed] })),
        &cats,
    )
    .await;
    // A reference compares by the local name (hash-compatible with older bases), so the rename
    // here counts as a local change: asked, not taken silently.
    assert_eq!(
        decision_of(&plan, "notes/n1"),
        Decision::Conflict(BothChanged)
    );
    let choices = all(&plan, Side::A);
    let report = apply(&db, &dir, plan, choices).await;
    assert_eq!(counts(&report, "notes").resolved_a, 1, "{report:?}");
    assert_eq!(
        text(&db, "SELECT project_id FROM notes WHERE id = 'n1'")
            .await
            .as_deref(),
        Some("p-shop")
    );

    // Deleting the local project drops its mapping (FK cascade).
    exec(
        &db,
        &[
            "DELETE FROM notes",
            "DELETE FROM projects WHERE id = 'p-shop'",
        ],
    )
    .await;
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM device_sync_project_map").await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn ambiguous_and_contradicted_projects_wait_for_the_users_choice() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at, github_owner, github_repo) VALUES ('p1', 'core-a', '/a', 'c', 'acme', 'core')",
        "INSERT INTO projects (id, name, path, created_at, github_owner, github_repo) VALUES ('p2', 'core-b', '/b', 'c', 'acme', 'core')",
        "INSERT INTO projects (id, name, path, created_at, github_owner, github_repo) VALUES ('p3', 'blog', '/c', 'c', 'acme', 'blog-old')",
    ]).await;
    let cats = cats_of(&["notes", "todos"]);
    let core = json!({ "name": "core", "path": "/s/core", "id": "s-core", "repo_keys": ["github:acme/core"] });
    let blog = json!({ "name": "BLOG", "path": "/s/blog", "id": "s-blog", "repo_keys": ["github:acme/blog-new"] });
    let mk = || {
        payload(
            cats.clone(),
            json!({
                "notes": [note_in("n1", core.clone())],
                "todos": [todo("t1", "x", None)],
            }),
        )
    };
    let mut p = mk();
    p.bundle.todos[0].project = Some(serde_json::from_value(blog.clone()).unwrap());
    let plan = analyze(&db, &dir, p, &cats).await;
    let s = plan.summary();
    let status = |k: &str| {
        serde_json::to_value(s.projects.iter().find(|v| v.source_key == k).unwrap()).unwrap()
    };
    assert_eq!(status("s-core")["status"], "ambiguous");
    assert_eq!(status("s-core")["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(status("s-blog")["status"], "nameConflict");
    assert_eq!(s.local_projects.len(), 3);
    // Nothing guessed: the note and todo arrive without a project.
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM notes WHERE id = 'n1' AND project_id IS NULL"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM todos WHERE id = 't1' AND project_id IS NULL"
        )
        .await,
        1
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM device_sync_project_map").await,
        0
    );

    // The user picks core-b for `core` and skips `blog`: applied and remembered.
    let mut p = mk();
    p.bundle.todos[0].project = Some(serde_json::from_value(blog.clone()).unwrap());
    let overrides = BTreeMap::from([
        ("s-core".to_string(), Some("p2".to_string())),
        ("s-blog".to_string(), None),
    ]);
    let plan = prepare_plan(&env(&dir), &db, p, &cats, SRC, "mac-a", &K, &overrides)
        .await
        .unwrap();
    let choices = all(&plan, Side::A);
    apply(&db, &dir, plan, choices).await;
    assert_eq!(
        text(&db, "SELECT project_id FROM notes WHERE id = 'n1'")
            .await
            .as_deref(),
        Some("p2")
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM todos WHERE id = 't1' AND project_id IS NULL"
        )
        .await,
        1
    );
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT source_project_key, local_project_id FROM device_sync_project_map ORDER BY 1",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            ("s-blog".into(), None),
            ("s-core".into(), Some("p2".into()))
        ]
    );

    // Next time, no choice needed: remembered.
    let mut p = mk();
    p.bundle.todos[0].project = Some(serde_json::from_value(blog).unwrap());
    let s = analyze(&db, &dir, p, &cats).await.summary();
    assert!(
        s.projects.iter().all(|v| !v.outcome.needs_choice()),
        "{:?}",
        s.projects
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn project_settings_follow_the_matched_project_not_the_name() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        // Renamed here, same repo: gets the source's settings.
        "INSERT INTO projects (id, name, path, created_at, default_engine) VALUES ('p-api', 'backend', '/x/api', 'c', 'claude')",
        "INSERT INTO repos (id, project_id, name, path, provider, gitlab_project_path, created_at) \
         VALUES ('r1', 'p-api', 'api', '/x/api', 'gitlab', 'Team/API', 'c')",
        // Same name as a source project, but another repo: left alone.
        "INSERT INTO projects (id, name, path, created_at, default_engine, github_owner, github_repo) \
         VALUES ('p-web', 'web', '/x/web', 'c', 'claude', 'acme', 'web-old')",
    ]).await;
    let cats = cats_of(&["projects"]);
    // An older peer: no repo_keys, the keys come from its repos (GitLab host unknown).
    let p = payload(
        cats.clone(),
        json!({ "projects": [
            { "id": "s1", "name": "API", "path": "/s/api", "default_engine": "codex", "created_at": "c",
              "repos": [{ "name": "api", "path": "/s/api", "provider": "gitlab", "gitlab_project_path": "team/api", "created_at": "c" }] },
            { "id": "s2", "name": "web", "path": "/s/web", "default_engine": "codex", "created_at": "c",
              "github_owner": "acme", "github_repo": "web-new" },
        ]}),
    );
    let plan = analyze(&db, &dir, p, &cats).await;
    let keys: Vec<String> = plan.items.iter().map(|i| i.key.clone()).collect();
    assert_eq!(
        keys,
        vec!["?web".to_string(), "backend".into(), "web".into()]
    );
    let choices = all(&plan, Side::A);
    let report = apply(&db, &dir, plan, choices).await;
    let c = counts(&report, "projects");
    assert_eq!((c.resolved_a, c.skipped), (1, 1), "{report:?}");
    assert_eq!(
        text(
            &db,
            "SELECT default_engine FROM projects WHERE id = 'p-api'"
        )
        .await
        .as_deref(),
        Some("codex")
    );
    // Matched by repo: renamed like there.
    assert_eq!(
        text(&db, "SELECT name FROM projects WHERE id = 'p-api'")
            .await
            .as_deref(),
        Some("API")
    );
    assert_eq!(
        text(
            &db,
            "SELECT default_engine FROM projects WHERE id = 'p-web'"
        )
        .await
        .as_deref(),
        Some("claude")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_source_ships_project_ids_and_repo_keys_with_every_reference() {
    let db = test_db().await;
    exec(&db, &[
        "INSERT INTO gitlab_accounts (id, label, host, created_at) VALUES ('gl', 'work', 'https://GitLab.Example.com/', 'c')",
        "INSERT INTO projects (id, name, path, created_at, gitlab_account_id) VALUES ('p1', 'shop', '/x/shop', 'c', 'gl')",
        "INSERT INTO repos (id, project_id, name, path, provider, gitlab_project_path, gitlab_project_id, created_at) \
         VALUES ('r1', 'p1', 'api', '/x/shop/api', 'gitlab', 'Team/API', 42, 'c')",
        "INSERT INTO notes (id, title, content, position, created_at, updated_at, project_id) VALUES ('n1', 't', 'c', 0, 'c', 'u', 'p1')",
    ]).await;
    let mut bundle = backup::Bundle {
        notes: backup::collect_notes(&db, None).await.unwrap(),
        ..Default::default()
    };
    crate::device_sync::project_match::enrich_bundle(&db, &mut bundle)
        .await
        .unwrap();
    let r = serde_json::to_value(bundle.notes[0].project.as_ref().unwrap()).unwrap();
    assert_eq!(r["id"], "p1");
    assert_eq!(
        r["repo_keys"],
        json!([
            "gitlab-id:gitlab.example.com:42",
            "gitlab:gitlab.example.com:team/api"
        ])
    );
    assert!(r.get("local_id").is_none());
    // A local snapshot (not enriched) keeps the old shape.
    let plain = serde_json::to_value(
        backup::collect_notes(&db, None).await.unwrap()[0]
            .project
            .as_ref()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(plain, json!({ "name": "shop", "path": "/x/shop" }));
}

#[tokio::test]
async fn an_unpicked_ambiguous_project_never_clears_local_links() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at, github_owner, github_repo) VALUES ('p1', 'shop', '/a', 'c', 'acme', 'old')",
        "INSERT INTO todos (id, text, done, position, created_at, project_id) VALUES ('t1', 'old', 0, 0, 'c', 'p1')",
        "INSERT INTO notes (id, title, content, position, created_at, updated_at, project_id) VALUES ('n1', 'n1', 'old', 0, 'c', 'u', 'p1')",
    ]).await;
    let cats = cats_of(&["todos", "notes"]);
    // Same name, other repo: a name conflict the user doesn't resolve.
    let r = json!({ "name": "shop", "path": "/s", "id": "s1", "repo_keys": ["github:acme/new"] });
    let mut t = todo("t1", "edited", None);
    t["project"] = r.clone();
    let mut n = note_in("n1", r);
    n["content"] = json!("edited");
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "todos": [t], "notes": [n] })),
        &cats,
    )
    .await;
    assert!(plan
        .summary()
        .projects
        .iter()
        .any(|v| v.outcome.needs_choice()));
    let choices = all(&plan, Side::A);
    apply(&db, &dir, plan, choices).await;
    assert_eq!(
        text(&db, "SELECT text FROM todos WHERE id = 't1'")
            .await
            .as_deref(),
        Some("edited")
    );
    assert_eq!(
        text(&db, "SELECT project_id FROM todos WHERE id = 't1'")
            .await
            .as_deref(),
        Some("p1")
    );
    assert_eq!(
        text(&db, "SELECT project_id FROM notes WHERE id = 'n1'")
            .await
            .as_deref(),
        Some("p1")
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM device_sync_project_map").await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_failed_apply_remembers_no_project_pick() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(
        &db,
        &["INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/a', 'c')"],
    )
    .await;
    let cats = cats_of(&["notes"]);
    let p = payload(
        cats.clone(),
        json!({ "notes": [note_in("n1", json!({ "name": "elsewhere", "path": "/s", "id": "s1" }))] }),
    );
    let overrides = BTreeMap::from([("s1".to_string(), Some("p1".to_string()))]);
    let plan = prepare_plan(&env(&dir), &db, p, &cats, SRC, "mac-a", &K, &overrides)
        .await
        .unwrap();
    // The sync fails while it finishes (its history summary can't be written).
    exec(
        &db,
        &[
            "CREATE TRIGGER no_summary BEFORE UPDATE OF summary ON device_sync_history \
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END",
        ],
    )
    .await;
    let r = apply_plan(
        &env(&dir),
        &db,
        plan,
        &HashMap::new(),
        "dev-b-0000",
        &K,
        &no_store(),
    )
    .await;
    assert!(r.is_err());
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM device_sync_project_map").await,
        0
    );
    // The same pick on a sync that goes through is remembered.
    exec(&db, &["DROP TRIGGER no_summary"]).await;
    let p = payload(
        cats.clone(),
        json!({ "notes": [note_in("n1", json!({ "name": "elsewhere", "path": "/s", "id": "s1" }))] }),
    );
    let plan = prepare_plan(&env(&dir), &db, p, &cats, SRC, "mac-a", &K, &overrides)
        .await
        .unwrap();
    let choices = all(&plan, Side::A);
    apply(&db, &dir, plan, choices).await;
    assert_eq!(
        text(
            &db,
            "SELECT local_project_id FROM device_sync_project_map WHERE source_project_key = 's1'"
        )
        .await
        .as_deref(),
        Some("p1")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Cloudflare accounts ----

/// Warm the broker's token cache for account `id` (dir `dir`) through the real token path.
async fn warm_cloudflare_token(id: &str, dir: &std::path::Path) {
    use crate::cloudflare::token::test_support::{write_state, FakeWrangler, Refresh};
    write_state(
        dir,
        "T",
        chrono::Utc::now() + chrono::Duration::hours(1),
        Some("R"),
    );
    let w = FakeWrangler::new(Refresh::Fail);
    crate::cloudflare::token::access_token(id, dir, w.as_ref(), chrono::Utc::now)
        .await
        .unwrap();
    assert!(crate::cloudflare::token::is_cached(id));
}

/// A new account arrives signed out (metadata only, a fresh 0700 dir), and a delete through the
/// sync drops the rows, the cached token (invariant 10) and — once committed — the account dir
/// that held the wrangler refresh token.
#[tokio::test]
async fn cloudflare_accounts_sync_metadata_only_and_deletes_drop_the_token_and_dir() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["accounts"]);
    let id_edge = uuid::Uuid::new_v4().to_string();
    let id_keep = uuid::Uuid::new_v4().to_string();
    let accounts = |with_edge: bool| {
        let mut v = vec![json!({ "id": id_keep, "label": "keep", "tags": null })];
        if with_edge {
            v.push(json!({
                "id": id_edge, "label": "edge", "cf_account_id": "cf-1", "cf_account_name": "Acme",
                "tags": "prod",
                // A field a tampered / future bundle might carry: never written anywhere.
                "refresh_token": "R-SECRET",
            }));
        }
        json!({ "cloudflare_accounts": v })
    };
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), accounts(true)),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(counts(&report, "cloudflareAccounts").created, 2);
    let mut warnings = report.warnings.clone();
    warnings.sort_by(|a, b| a.params["account"].cmp(&b.params["account"]));
    assert_eq!(
        warnings,
        vec![
            SyncWarning::new(
                "cloudflare_login_needed",
                &[("account", "edge"), ("id", &id_edge)]
            ),
            SyncWarning::new(
                "cloudflare_login_needed",
                &[("account", "keep"), ("id", &id_keep)]
            ),
        ]
    );
    let row: (String, Option<String>, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT auth_method, cf_account_id, cf_account_name, user_email, scopes FROM cloudflare_accounts WHERE id = ?",
    )
    .bind(&id_edge)
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "oauth".into(),
            Some("cf-1".into()),
            Some("Acme".into()),
            None,
            None
        )
    );
    let acc_dir = crate::cloudflare_sandbox::account_dir(&dir, &id_edge).unwrap();
    assert!(acc_dir.join(".wrangler").is_dir());
    assert!(
        !crate::cloudflare_sandbox::is_logged_in(&acc_dir),
        "arrives signed out"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&acc_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    // The exported item never carries the session, even once this machine is signed in.
    warm_cloudflare_token(&id_edge, &acc_dir).await;
    let bundle = backup::collect_accounts(&db, false, &mut Default::default())
        .await
        .unwrap();
    let text = serde_json::to_string(&bundle.cloudflare).unwrap();
    assert!(
        text.contains("\"edge\"") && !text.contains("R-SECRET") && !text.contains("refresh_token"),
        "{text}"
    );
    assert!(
        !text.contains("oauth_token") && !text.contains("\"T\""),
        "{text}"
    );

    // Gone on the source and unlinked here: deleted with its cached token and its dir.
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), accounts(false)),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(
        counts(&report, "cloudflareAccounts").deleted,
        1,
        "{report:?}"
    );
    assert_eq!(
        count(
            &db,
            &format!("SELECT COUNT(*) FROM cloudflare_accounts WHERE id = '{id_edge}'")
        )
        .await,
        0
    );
    assert!(
        !crate::cloudflare::token::is_cached(&id_edge),
        "invariant 10: device sync delete"
    );
    assert!(!acc_dir.exists(), "account dir (refresh token) removed");
    assert!(crate::cloudflare_sandbox::account_dir(&dir, &id_keep)
        .unwrap()
        .exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Cloudflare account linked to a project: deleting it through the sync names the project.
#[tokio::test]
async fn deleting_a_linked_cloudflare_account_names_its_project() {
    let db = test_db().await;
    let id = uuid::Uuid::new_v4().to_string();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/tmp/shop', 'c')",
        &format!("INSERT INTO cloudflare_accounts (id, label, created_at) VALUES ('{id}', 'edge', 'c')"),
        &format!("INSERT INTO project_cloudflare_accounts (project_id, account_id, created_at) VALUES ('p1', '{id}', 'c')"),
        &format!("UPDATE projects SET cloudflare_account_id = '{id}' WHERE id = 'p1'"),
    ]).await;
    let impact = impact_of(&db, "cloudflareAccounts", "edge").await.unwrap();
    assert!(!impact.is_empty(), "{impact:?}");
    assert!(format!("{impact:?}").contains("shop"), "{impact:?}");
}

#[tokio::test]
async fn slack_accounts_sync_creates_and_deletes() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["slackThreads"]);

    // Source has one verified account.
    let account = json!({
        "id": "src-acct-1",
        "team_id": "T123",
        "team_name": "Acme",
        "host": "acme.slack.com",
        "user_name": "alice",
        "is_bot": false,
    });
    let p = payload(cats.clone(), json!({ "slack_accounts": [account] }));
    let report = sync(&db, &dir, p, &cats, Side::A).await;
    assert_eq!(counts(&report, "slackAccounts").created, 1, "{report:?}");
    assert_eq!(count(&db, "SELECT COUNT(*) FROM slack_accounts").await, 1);
    assert_eq!(
        text(
            &db,
            "SELECT team_name FROM slack_accounts WHERE team_id = 'T123'"
        )
        .await
        .as_deref(),
        Some("Acme"),
    );

    // Second sync with same data: unchanged.
    let account2 = account.clone();
    let p2 = payload(cats.clone(), json!({ "slack_accounts": [account2] }));
    let report2 = sync(&db, &dir, p2, &cats, Side::A).await;
    assert_eq!(
        counts(&report2, "slackAccounts").unchanged,
        1,
        "{report2:?}"
    );

    // Source removes the account: asked, deleted here when its side is taken.
    let p3 = payload(cats.clone(), json!({ "slack_accounts": [] }));
    let report3 = sync(&db, &dir, p3, &cats, Side::A).await;
    // The kind sent empty is asked (more likely a problem there); taking the source's deletes it.
    assert_eq!(
        counts(&report3, "slackAccounts").resolved_a,
        1,
        "{report3:?}"
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM slack_accounts").await, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn slack_accounts_unverified_matched_by_id() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["slackThreads"]);

    // Unverified account (no team_id).
    let account = json!({
        "id": "unv-1",
        "team_name": "Pending",
        "host": "",
        "is_bot": false,
    });
    let p = payload(cats.clone(), json!({ "slack_accounts": [account] }));
    let report = sync(&db, &dir, p, &cats, Side::A).await;
    assert_eq!(counts(&report, "slackAccounts").created, 1, "{report:?}");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM slack_accounts WHERE team_id IS NULL"
        )
        .await,
        1
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn slack_customers_sync_creates_and_deletes() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'acme', '/tmp/acme', 'c')",
    ]).await;
    let cats = cats_of(&["slackThreads"]);

    let customer = json!({
        "team_id": "T123",
        "user_id": "U456",
        "project_name": "acme",
        "note": "VIP customer",
        "created_at": "2026-01-01T00:00:00Z",
    });
    let p = payload(cats.clone(), json!({ "slack_customers": [customer] }));
    let report = sync(&db, &dir, p, &cats, Side::A).await;
    assert_eq!(counts(&report, "slackCustomers").created, 1, "{report:?}");
    assert_eq!(count(&db, "SELECT COUNT(*) FROM slack_customers").await, 1);
    assert_eq!(
        text(
            &db,
            "SELECT project_id FROM slack_customers WHERE team_id = 'T123' AND user_id = 'U456'"
        )
        .await
        .as_deref(),
        Some("p1"),
    );

    // Second sync unchanged.
    let customer2 = json!({
        "team_id": "T123",
        "user_id": "U456",
        "project_name": "acme",
        "note": "VIP customer",
        "created_at": "2026-01-01T00:00:00Z",
    });
    let p2 = payload(cats.clone(), json!({ "slack_customers": [customer2] }));
    let report2 = sync(&db, &dir, p2, &cats, Side::A).await;
    assert_eq!(
        counts(&report2, "slackCustomers").unchanged,
        1,
        "{report2:?}"
    );

    // Note changed on source: updated here.
    let updated = json!({
        "team_id": "T123",
        "user_id": "U456",
        "project_name": "acme",
        "note": "Super VIP",
        "created_at": "2026-01-01T00:00:00Z",
    });
    let p3 = payload(cats.clone(), json!({ "slack_customers": [updated] }));
    let report3 = sync(&db, &dir, p3, &cats, Side::A).await;
    assert_eq!(counts(&report3, "slackCustomers").updated, 1, "{report3:?}");
    assert_eq!(
        text(
            &db,
            "SELECT note FROM slack_customers WHERE team_id = 'T123' AND user_id = 'U456'"
        )
        .await
        .as_deref(),
        Some("Super VIP"),
    );

    // Source removes customer: asked, deleted here when its side is taken.
    let p4 = payload(cats.clone(), json!({ "slack_customers": [] }));
    let report4 = sync(&db, &dir, p4, &cats, Side::A).await;
    // The kind sent empty is asked (more likely a problem there); taking the source's deletes it.
    assert_eq!(
        counts(&report4, "slackCustomers").resolved_a,
        1,
        "{report4:?}"
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM slack_customers").await, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Accounts: "two machines as one" ----

fn sso_account(label: &str, profile: &str, role: &str, region: &str) -> Value {
    json!({
        "id": "a1", "label": label, "auth_method": "profile", "region": region, "profile_name": profile,
        "profile_config": {
            "profile": { "sso_session": "corp", "sso_account_id": "111122223333", "sso_role_name": role },
            "ssoSession": { "sso_start_url": "https://corp.awsapps.com/start", "sso_region": "eu-west-1" },
        },
    })
}

/// A profile change on the other machine reaches the profile this machine's account already
/// uses (rewritten in place, backed up), and the linked project's sandbox follows the new region.
#[tokio::test]
async fn aws_profile_change_on_a_reaches_b() {
    let db = test_db().await;
    let dir = temp_dir();
    let aws = dir.join("aws");
    std::fs::create_dir_all(&aws).unwrap();
    crate::commands::aws_sso::set_test_aws_dir(Some(aws.clone()));
    let mine = "[profile unrelated]\nregion = us-east-1\n\
                [profile prod-admin]\nsso_session = corp\nsso_account_id = 111122223333\nsso_role_name = OldRole\n\
                [sso-session corp]\nsso_start_url = https://corp.awsapps.com/start\nsso_region = eu-west-1\n";
    std::fs::write(aws.join("config"), mine).unwrap();
    exec(&db, &[
        "INSERT INTO aws_accounts (id, label, auth_method, region, profile_name, created_at) \
         VALUES ('b1', 'prod', 'profile', 'us-east-1', 'prod-admin', 'c')",
        "INSERT INTO projects (id, name, path, created_at, aws_account_id) VALUES ('p1', 'shop', '/nowhere/shop', 'c', 'b1')",
    ]).await;
    crate::aws_sandbox::write_project_aws_config(&db, &dir, "p1").await;
    let sandbox = crate::aws_sandbox::project_aws_dir(&dir, "p1").join("config");
    assert!(std::fs::read_to_string(&sandbox)
        .unwrap()
        .contains("us-east-1"));

    let cats = cats_of(&["accounts"]);
    let p = payload(
        cats.clone(),
        json!({ "aws_accounts": [sso_account("prod", "prod-admin", "Admin", "eu-west-1")] }),
    );
    let plan = analyze(&db, &dir, p, &cats).await;
    assert_eq!(
        decision_of(&plan, "awsAccounts/prod"),
        Decision::Conflict(FirstSync)
    );
    let report = apply(
        &db,
        &dir,
        plan,
        HashMap::from([("awsAccounts/prod".to_string(), Side::A)]),
    )
    .await;
    assert!(
        report.warnings.contains(&SyncWarning::new(
            "aws_profile_updated",
            &[("profile", "prod-admin"), ("account", "prod")]
        )),
        "{:?}",
        report.warnings
    );
    let config = std::fs::read_to_string(aws.join("config")).unwrap();
    assert!(
        config.starts_with("[profile unrelated]\nregion = us-east-1\n[profile prod-admin]\n"),
        "{config}"
    );
    assert!(
        config.contains("sso_role_name = Admin") && !config.contains("OldRole"),
        "{config}"
    );
    assert_eq!(
        std::fs::read_to_string(aws.join("config.devdy.bak")).unwrap(),
        mine
    );
    // Read back like the other machine's copy: not partial, nothing asked next time.
    assert!(
        !report.warnings.iter().any(|w| w.code == "item_partial"),
        "{:?}",
        report.warnings
    );
    let again = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "aws_accounts": [sso_account("prod", "prod-admin", "Admin", "eu-west-1")] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&again, "awsAccounts/prod"), Decision::Keep);
    // #7: the sandbox of the linked project follows the new region.
    assert!(std::fs::read_to_string(&sandbox)
        .unwrap()
        .contains("region = eu-west-1"));
    crate::commands::aws_sso::set_test_aws_dir(None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An account whose profile could not be carried (a kind that is not synced, keys not sent)
/// and that this machine lacks is reported, never skipped silently.
#[tokio::test]
async fn aws_profile_not_carried_is_reported() {
    let db = test_db().await;
    let dir = temp_dir();
    let aws = dir.join("aws");
    std::fs::create_dir_all(&aws).unwrap();
    crate::commands::aws_sso::set_test_aws_dir(Some(aws.clone()));
    let cats = cats_of(&["accounts"]);
    let account = json!({ "id": "a1", "label": "ops", "auth_method": "profile", "region": "eu-west-1", "profile_name": "ops-role" });
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "aws_accounts": [account] })),
        &cats,
        Side::A,
    )
    .await;
    crate::commands::aws_sso::set_test_aws_dir(None);
    assert!(
        report.warnings.contains(&SyncWarning::new(
            "aws_profile_not_carried",
            &[("profile", "ops-role"), ("account", "ops")]
        )),
        "{:?}",
        report.warnings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Another machine's `default` profile lands under a Devdy name and the account follows it.
#[tokio::test]
async fn aws_default_profile_is_renamed_here() {
    let db = test_db().await;
    let dir = temp_dir();
    let aws = dir.join("aws");
    std::fs::create_dir_all(&aws).unwrap();
    std::fs::write(aws.join("config"), "[default]\nregion = us-east-1\n").unwrap();
    crate::commands::aws_sso::set_test_aws_dir(Some(aws.clone()));
    let cats = cats_of(&["accounts"]);
    let p = payload(
        cats.clone(),
        json!({ "aws_accounts": [sso_account("Main", "default", "Admin", "eu-west-1")] }),
    );
    let report = sync(&db, &dir, p, &cats, Side::A).await;
    assert!(
        !report.warnings.iter().any(|w| w.code == "item_partial"),
        "{:?}",
        report.warnings
    );
    // The alias is a local detail: it reads back as the other machine's copy, nothing to ask again.
    let again = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "aws_accounts": [sso_account("Main", "default", "Admin", "eu-west-1")] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&again, "awsAccounts/Main"), Decision::Keep);
    crate::commands::aws_sso::set_test_aws_dir(None);
    assert_eq!(
        text(
            &db,
            "SELECT profile_name FROM aws_accounts WHERE label = 'Main'"
        )
        .await
        .as_deref(),
        Some("devdy-main")
    );
    assert!(
        report.warnings.contains(&SyncWarning::new(
            "aws_profile_renamed",
            &[
                ("profile", "devdy-main"),
                ("from", "default"),
                ("account", "Main")
            ]
        )),
        "{:?}",
        report.warnings
    );
    let config = std::fs::read_to_string(aws.join("config")).unwrap();
    assert!(
        config.starts_with("[default]\nregion = us-east-1\n")
            && config.contains("[profile devdy-main]"),
        "{config}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The default Claude / Codex account follows the other machine's when its copy is taken.
#[tokio::test]
async fn default_claude_and_codex_accounts_follow_the_source() {
    let db = test_db().await;
    let dir = temp_dir();
    let (work, home) = (
        "11111111-1111-4111-8111-111111111111",
        "22222222-2222-4222-8222-222222222222",
    );
    exec(&db, &[
        "INSERT INTO claude_accounts (id, label, config_dir, is_default, created_at) VALUES ('11111111-1111-4111-8111-111111111111', 'work', '/x/work', 0, 'c')",
        "INSERT INTO claude_accounts (id, label, config_dir, is_default, created_at) VALUES ('22222222-2222-4222-8222-222222222222', 'home', '/x/home', 1, 'c')",
    ]).await;
    let cats = cats_of(&["accounts"]);
    let p = payload(
        cats.clone(),
        json!({
            "claude_accounts": [
                { "id": work, "label": "work", "is_default": true, "api_provider": "firstParty" },
                { "id": home, "label": "home" },
            ],
            "codex_accounts": [{ "id": "33333333-3333-4333-8333-333333333333", "label": "cx", "is_default": true }],
        }),
    );
    let plan = analyze(&db, &dir, p, &cats).await;
    // Only the accounts whose default differs need a choice; take the other machine's.
    assert_eq!(
        decision_of(&plan, "claudeAccounts/work"),
        Decision::Conflict(FirstSync)
    );
    let report = apply(&db, &dir, plan, all_a()).await;
    let _ = report;
    assert_eq!(
        text(
            &db,
            "SELECT label FROM claude_accounts WHERE is_default = 1"
        )
        .await
        .as_deref(),
        Some("work")
    );
    assert_eq!(
        text(
            &db,
            "SELECT api_provider FROM claude_accounts WHERE label = 'work'"
        )
        .await
        .as_deref(),
        Some("firstParty")
    );
    // A new Codex account that was the default there becomes it here (none yet).
    assert_eq!(
        text(&db, "SELECT label FROM codex_accounts WHERE is_default = 1")
            .await
            .as_deref(),
        Some("cx")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn all_a() -> HashMap<String, Side> {
    [
        "claudeAccounts/work",
        "claudeAccounts/home",
        "codexAccounts/cx",
    ]
    .into_iter()
    .map(|k| (k.to_string(), Side::A))
    .collect()
}

/// Replacing the Google OAuth client would sign out the Google accounts only this machine has:
/// asked (keep local suggested, those accounts listed), never taken silently.
#[test]
fn replacing_the_google_client_is_asked_when_local_only_accounts_use_it() {
    let cats = cats_of(&["accounts"]);
    let client = |id: &str| -> crate::secrets::GoogleClientCreds {
        serde_json::from_value(json!({ "client_id": id, "client_secret": "s" })).unwrap()
    };
    let local_bundle = |accounts: Value| -> backup::Bundle {
        serde_json::from_value(json!({ "format": "devdy-settings-backup", "version": 1, "exported_at": "", "google_accounts": accounts })).unwrap()
    };
    let local_secret = backup::SecretPayload {
        google_client: Some(client("mine")),
        ..Default::default()
    };
    let source = || {
        let mut p = payload(
            cats.clone(),
            json!({ "google_accounts": [{ "id": "g1", "label": "shared", "email": "s@example.com" }] }),
        );
        p.secrets.google_client = Some(client("theirs"));
        p
    };
    let plan_with = |local_accounts: Value| {
        let local = extract_items(
            &local_bundle(local_accounts),
            &local_secret,
            &BTreeMap::new(),
            &cats,
            &K,
        );
        let b_client = local
            .iter()
            .find(|i| i.kind == "googleClient")
            .unwrap()
            .hash
            .clone();
        let base = HashMap::from([(
            ikey("googleClient", "client"),
            BaseRow {
                hash: "old-source".into(),
                local_hash: Some(b_client),
                diverged: false,
                source_id: None,
            },
        )]);
        build_plan(source(), &cats, SRC, "mac-a", index(local), &base, &K)
    };
    // No account only here: the new client is simply taken.
    let plan = plan_with(json!([{ "id": "g1", "label": "shared", "email": "s@example.com" }]));
    assert_eq!(decision_of(&plan, "googleClient/client"), Decision::Take);
    // An account only here would break: asked, keep local suggested, the account listed.
    let plan = plan_with(json!([
        { "id": "g1", "label": "shared", "email": "s@example.com" },
        { "id": "g9", "label": "personal", "email": "me@example.com" },
    ]));
    assert_eq!(
        decision_of(&plan, "googleClient/client"),
        Decision::Conflict(BreaksLocal)
    );
    let view = plan
        .summary()
        .conflicts
        .into_iter()
        .find(|c| c.kind == "googleClient")
        .unwrap();
    assert_eq!(view.suggested, Side::B);
    assert_eq!(
        view.impact,
        vec![Impact {
            kind: "googleAccount".into(),
            name: "personal".into()
        }]
    );
}

/// A Google account's default flag is a synced field.
#[test]
fn google_default_is_part_of_the_fingerprint() {
    let cats = cats_of(&["accounts"]);
    let items = |is_default: bool| {
        let b: backup::Bundle = serde_json::from_value(json!({
            "format": "devdy-settings-backup", "version": 1, "exported_at": "",
            "google_accounts": [{ "id": "g1", "label": "me", "email": "me@example.com", "is_default": is_default }],
        }))
        .unwrap();
        extract_items(
            &b,
            &backup::SecretPayload::default(),
            &BTreeMap::new(),
            &cats,
            &K,
        )
    };
    assert_ne!(items(true)[0].hash, items(false)[0].hash);
}

// ---- Projects: created, exact, renamed, deleted ----

fn shop_project(home: &str) -> Value {
    json!({
        "id": "src-shop", "name": "shop", "path": format!("{home}/code/shop"), "default_engine": "codex",
        "created_at": "c", "complete": true,
        "worktree_base_branch": "develop", "worktree_setup_cmd": "pnpm i",
        "repos": [{ "name": "api", "path": format!("{home}/code/shop/api"), "github_owner": "acme", "github_repo": "shop-api", "provider": "github", "created_at": "c" }],
        "mcp_servers": ["slack"],
        "servers": [{ "server": "prod", "role": "production" }],
    })
}

#[tokio::test]
async fn a_project_missing_here_is_created_under_this_home_and_its_items_attach_to_it() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO mcp_servers (id, name, transport, created_at) VALUES ('m1', 'slack', 'stdio', 'c')",
        "INSERT INTO servers (id, label, host, port, username, auth_method, created_at) VALUES ('v1', 'prod', 'h', 22, 'u', 'agent', 'c')",
    ]).await;
    let cats = cats_of(&["projects", "notes", "todos"]);
    let mk = || {
        let r = json!({ "name": "shop", "path": "/Users/elsewhere/code/shop", "id": "src-shop", "repo_keys": ["github:acme/shop-api"] });
        let mut t = todo("t1", "ship it", None);
        t["project"] = r.clone();
        let mut p = payload(
            cats.clone(),
            json!({
                "projects": [shop_project("/Users/elsewhere")],
                "notes": [note_in("n1", r)],
                "todos": [t],
            }),
        );
        p.bundle.home_dir = Some("/Users/elsewhere".into());
        p
    };
    let plan = analyze(&db, &dir, mk(), &cats).await;
    let s = plan.summary();
    let v = serde_json::to_value(&s.projects[0]).unwrap();
    assert_eq!(
        (v["status"].as_str(), v["canCreate"].as_bool()),
        (Some("create"), Some(true))
    );
    assert!(s.conflicts.is_empty(), "{:?}", s.conflicts);
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(counts(&report, "projects").created, 1, "{report:?}");
    assert_eq!(
        (
            counts(&report, "notes").created,
            counts(&report, "todos").created
        ),
        (1, 1),
        "{report:?}"
    );

    let home = std::env::var("HOME").unwrap();
    let (id, path, engine, branch, cmd): (String, String, String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT id, path, default_engine, worktree_base_branch, worktree_setup_cmd FROM projects WHERE name = 'shop'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    // Same id as there when free; path moved under this home; folder not created.
    assert_eq!(id, "src-shop");
    assert_eq!(path, format!("{home}/code/shop"));
    assert!(!std::path::Path::new(&path).exists() || std::path::Path::new(&path).is_dir());
    assert_eq!(
        (engine.as_str(), branch.as_deref(), cmd.as_deref()),
        ("codex", Some("develop"), Some("pnpm i"))
    );
    assert_eq!(
        text(&db, "SELECT path FROM repos WHERE project_id = 'src-shop'").await,
        Some(format!("{home}/code/shop/api"))
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM project_mcp_servers WHERE project_id = 'src-shop'"
        )
        .await,
        1
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM project_servers WHERE project_id = 'src-shop' AND role = 'production'").await, 1);
    assert_eq!(
        text(&db, "SELECT project_id FROM notes WHERE id = 'n1'")
            .await
            .as_deref(),
        Some("src-shop")
    );
    assert_eq!(
        text(&db, "SELECT project_id FROM todos WHERE id = 't1'")
            .await
            .as_deref(),
        Some("src-shop")
    );
    if !std::path::Path::new(&path).is_dir() {
        assert!(report.warnings.contains(&SyncWarning::new(
            "project_folder_missing",
            &[("project", "shop"), ("path", &path)]
        )));
    }
    assert_eq!(
        text(&db, "SELECT local_project_id FROM device_sync_project_map WHERE source_project_key = 'src-shop'").await.as_deref(),
        Some("src-shop")
    );

    // Next sync, same data: remembered, nothing to do.
    let plan = analyze(&db, &dir, mk(), &cats).await;
    let v = serde_json::to_value(&plan.summary().projects[0]).unwrap();
    assert_eq!(v["status"], "mapped");
    for (id, d) in decisions(&plan) {
        assert_eq!(d, Decision::Keep, "{id}");
    }

    // Undo removes the created project (and what the sync put in it).
    let history = list_history(&db).await.unwrap();
    let undo = undo_sync(&env(&dir), &db, &history[0].id, &K, &no_store())
        .await
        .unwrap();
    assert!(undo.warnings.is_empty(), "{:?}", undo.warnings);
    assert_eq!(count(&db, "SELECT COUNT(*) FROM projects").await, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_skipped_or_ambiguous_project_is_not_created_but_can_be_chosen_for_creation() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &["INSERT INTO projects (id, name, path, created_at, github_owner, github_repo) VALUES ('p1', 'shop', '/b/shop', 'c', 'acme', 'old')"]).await;
    let cats = cats_of(&["projects"]);
    let mk = || {
        payload(
            cats.clone(),
            json!({ "projects": [
                { "id": "s1", "name": "shop", "path": "/a/shop", "default_engine": "claude", "created_at": "c", "github_owner": "acme", "github_repo": "new" },
                { "id": "s2", "name": "blog", "path": "/a/blog", "default_engine": "claude", "created_at": "c" },
            ]}),
        )
    };
    // s1: same name, other repo (asked, not created); s2 skipped by the user.
    let overrides = BTreeMap::from([("s2".to_string(), None)]);
    let plan = prepare_plan(&env(&dir), &db, mk(), &cats, SRC, "mac-a", &K, &overrides)
        .await
        .unwrap();
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(count(&db, "SELECT COUNT(*) FROM projects").await, 1);
    // Chosen "create": a second "shop" arrives under a free name.
    let overrides = BTreeMap::from([(
        "s1".to_string(),
        Some(project_match::CREATE_CHOICE.to_string()),
    )]);
    let plan = prepare_plan(&env(&dir), &db, mk(), &cats, SRC, "mac-a", &K, &overrides)
        .await
        .unwrap();
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(counts(&report, "projects").created, 1, "{report:?}");
    assert_eq!(
        text(&db, "SELECT name FROM projects WHERE path = '/a/shop'")
            .await
            .as_deref(),
        Some("shop (2)")
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM projects WHERE name = 'blog'").await,
        0
    );
    // Remembered: the next sync applies to it without asking or renaming it onto the other one.
    let plan = analyze(&db, &dir, mk(), &cats).await;
    assert_eq!(decision_of(&plan, "projects/shop (2)"), Decision::Keep);
    assert!(
        plan.summary()
            .projects
            .iter()
            .all(|v| !v.outcome.needs_choice()),
        "{:?}",
        plan.summary().projects
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_matched_project_takes_exactly_the_sources_settings_links_repos_and_name() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        // Renamed here, same repo.
        "INSERT INTO projects (id, name, path, created_at, default_engine) VALUES ('p1', 'backend', '/b/shop', 'c', 'claude')",
        "INSERT INTO repos (id, project_id, name, path, github_owner, github_repo, provider, created_at) \
         VALUES ('r1', 'p1', 'api', '/b/shop/api', 'acme', 'shop-api', 'github', 'c')",
        "INSERT INTO repos (id, project_id, name, path, provider, created_at) VALUES ('r2', 'p1', 'old', '/b/shop/old', 'github', 'c')",
        "INSERT INTO mcp_servers (id, name, transport, created_at) VALUES ('m1', 'slack', 'stdio', 'c')",
        "INSERT INTO mcp_servers (id, name, transport, created_at) VALUES ('m2', 'jira', 'stdio', 'c')",
        "INSERT INTO project_mcp_servers (project_id, server_id, enabled_at) VALUES ('p1', 'm2', 'c')",
        "INSERT INTO servers (id, label, host, port, username, auth_method, created_at) VALUES ('v1', 'prod', 'h', 22, 'u', 'agent', 'c')",
        "INSERT INTO project_servers (project_id, server_id, role, created_at) VALUES ('p1', 'v1', 'staging', 'c')",
        "INSERT INTO github_accounts (id, label, created_at) VALUES ('gh1', 'work', 'c')",
        "INSERT INTO project_github_accounts (project_id, account_id, created_at) VALUES ('p1', 'gh1', 'c')",
        "UPDATE projects SET github_account_id = 'gh1' WHERE id = 'p1'",
        "INSERT INTO codex_accounts (id, label, codex_home, created_at) VALUES ('cx1', 'team', '/x', 'c')",
        "INSERT INTO claude_connectors (id, name, url, access, updated_at) VALUES ('mcpsrv_1', 'Drive', 'u', 'off', 'c')",
        "INSERT INTO claude_connectors (id, name, url, access, updated_at) VALUES ('mcpsrv_2', 'Gmail', 'u', 'off', 'c')",
        "INSERT INTO project_claude_connectors (project_id, connector_id, access) VALUES ('p1', 'mcpsrv_2', 'full')",
    ]).await;
    let cats = cats_of(&["projects"]);
    let mut shop = shop_project("/a");
    shop["name"] = json!("Shop");
    shop["repos"] = json!([
        { "name": "backend-api", "path": "/a/code/shop/api", "github_owner": "Acme", "github_repo": "shop-api", "provider": "github", "created_at": "c" },
        { "name": "web", "path": "/a/code/shop/web", "github_owner": "acme", "github_repo": "web", "provider": "github", "created_at": "c" },
    ]);
    shop["codex_account"] = json!("team");
    shop["claude_connectors"] = json!([{ "id": "mcpsrv_1", "name": "Drive", "access": "read" }]);
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "projects": [shop] })),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(counts(&report, "projects").resolved_a, 1, "{report:?}");
    let row: (String, Option<String>, Option<String>, Option<String>) =
        sqlx::query_as("SELECT name, github_account_id, codex_account_id, worktree_base_branch FROM projects WHERE id = 'p1'")
            .fetch_one(&db)
            .await
            .unwrap();
    // Renamed like there; the GitHub default cleared there is cleared here (no account enabled).
    assert_eq!(
        row,
        (
            "Shop".into(),
            None,
            Some("cx1".into()),
            Some("develop".into())
        )
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM project_github_accounts WHERE project_id = 'p1'"
        )
        .await,
        0
    );
    let repos: Vec<(String, String)> =
        sqlx::query_as("SELECT name, path FROM repos WHERE project_id = 'p1' ORDER BY name")
            .fetch_all(&db)
            .await
            .unwrap();
    // Matched by repo key (keeps this machine's path), the new one added, the extra one removed.
    assert_eq!(
        repos,
        vec![
            ("backend-api".into(), "/b/shop/api".into()),
            ("web".into(), "/a/code/shop/web".into())
        ]
    );
    let mcp: Vec<String> =
        sqlx::query_scalar("SELECT server_id FROM project_mcp_servers WHERE project_id = 'p1'")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(mcp, vec!["m1".to_string()]);
    let roles: Vec<String> =
        sqlx::query_scalar("SELECT role FROM project_servers WHERE project_id = 'p1'")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(roles, vec!["production".to_string()]);
    let conn: Vec<(String, String)> = sqlx::query_as(
        "SELECT connector_id, access FROM project_claude_connectors WHERE project_id = 'p1'",
    )
    .fetch_all(&db)
    .await
    .unwrap();
    assert_eq!(conn, vec![("mcpsrv_1".into(), "read".into())]);
    // Exact read-back: the base is recorded, the next sync has nothing to do.
    let mut again = shop_project("/a");
    again["name"] = json!("Shop");
    // Other paths there: repos compare by identity only.
    again["repos"] = json!([
        { "name": "backend-api", "path": "/x", "github_owner": "acme", "github_repo": "shop-api", "provider": "github", "created_at": "c" },
        { "name": "web", "path": "/y", "github_owner": "acme", "github_repo": "web", "provider": "github", "created_at": "c" },
    ]);
    again["codex_account"] = json!("team");
    again["claude_connectors"] = json!([{ "id": "mcpsrv_1", "name": "Drive", "access": "read" }]);
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "projects": [again] })),
        &cats,
    )
    .await;
    assert_eq!(
        decisions(&plan),
        vec![("projects/Shop".to_string(), Decision::Keep)]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_project_deleted_there_is_asked_keep_suggested_and_deleted_only_when_chosen() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/b/shop', 'c')",
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p2', 'blog', '/b/blog', 'c')",
        "INSERT INTO runs (id, project_id, type, created_at) VALUES ('run1', 'p2', 'free', 'c')",
    ]).await;
    let cats = cats_of(&["projects"]);
    let entry = |id: &str, name: &str| json!({ "id": id, "name": name, "path": format!("/a/{name}"), "default_engine": "claude", "created_at": "c" });
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "projects": [entry("s1", "shop"), entry("s2", "blog")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    // Deleted there.
    let only_shop = || payload(cats.clone(), json!({ "projects": [entry("s1", "shop")] }));
    let plan = analyze(&db, &dir, only_shop(), &cats).await;
    assert_eq!(
        decision_of(&plan, "projects/blog"),
        Decision::Conflict(DeletedThere)
    );
    let c = plan
        .summary()
        .conflicts
        .into_iter()
        .find(|c| c.id == "projects/blog")
        .unwrap();
    assert_eq!(c.suggested, Side::B);
    assert_eq!(
        c.impact,
        vec![Impact {
            kind: "sessions".into(),
            name: "1".into()
        }]
    );
    // Kept: stays, and isn't asked again.
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM projects WHERE id = 'p2'").await,
        1
    );
    let plan = analyze(&db, &dir, only_shop(), &cats).await;
    assert_eq!(decision_of(&plan, "projects/blog"), Decision::Keep);
    // A project that is merely unmatched (name conflict, not picked) is not taken for deleted.
    exec(&db, &["DELETE FROM device_sync_project_map"]).await;
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "projects": [entry("s1", "shop"), entry("s2", "blog")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let mut odd = entry("s2", "blog");
    odd["github_owner"] = json!("x");
    odd["github_repo"] = json!("y");
    exec(
        &db,
        &[
            "UPDATE projects SET github_owner = 'q', github_repo = 'z' WHERE id = 'p2'",
            "DELETE FROM device_sync_project_map WHERE source_project_key = 's2'",
        ],
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "projects": [entry("s1", "shop"), odd] }),
        ),
        &cats,
    )
    .await;
    assert!(!matches!(
        decision_of(&plan, "projects/blog"),
        Decision::Conflict(DeletedThere)
    ));
    // Chosen to follow the deletion: gone (with its sessions).
    exec(
        &db,
        &["UPDATE projects SET github_owner = NULL, github_repo = NULL WHERE id = 'p2'"],
    )
    .await;
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "projects": [entry("s1", "shop"), entry("s2", "blog")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let plan = analyze(&db, &dir, only_shop(), &cats).await;
    let choices = HashMap::from([("projects/blog".to_string(), Side::A)]);
    let report = apply(&db, &dir, plan, choices).await;
    assert_eq!(counts(&report, "projects").resolved_a, 1, "{report:?}");
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM projects WHERE id = 'p2'").await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_item_that_arrived_without_its_project_is_relinked_once_the_project_exists() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    let r = json!({ "name": "ghost", "path": "/a/ghost", "id": "s-ghost" });
    let mk = || payload(cats.clone(), json!({ "notes": [note_in("n1", r.clone())] }));
    // Projects not synced: the note arrives without a project (partial, no base).
    let report = sync(&db, &dir, mk(), &cats, Side::A).await;
    assert_eq!(counts(&report, "notes").partial, 1);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM notes WHERE id = 'n1' AND project_id IS NULL"
        )
        .await,
        1
    );
    // The project shows up here (made by hand, or by a later sync): taken, not asked.
    exec(&db, &["INSERT INTO projects (id, name, path, created_at) VALUES ('p-ghost', 'ghost', '/b/ghost', 'c')"]).await;
    let plan = analyze(&db, &dir, mk(), &cats).await;
    assert_eq!(decision_of(&plan, "notes/n1"), Decision::Take);
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(counts(&report, "notes").updated, 1, "{report:?}");
    assert_eq!(
        text(&db, "SELECT project_id FROM notes WHERE id = 'n1'")
            .await
            .as_deref(),
        Some("p-ghost")
    );
    // …while a different content is still asked.
    exec(
        &db,
        &[
            "UPDATE notes SET project_id = NULL, content = 'mine' WHERE id = 'n1'",
            "DELETE FROM device_sync_base",
        ],
    )
    .await;
    let plan = analyze(&db, &dir, mk(), &cats).await;
    assert_eq!(
        decision_of(&plan, "notes/n1"),
        Decision::Conflict(FirstSync)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Engine semantics: B becomes like A, never silently losing B's data ----------------

fn mcp(id: &str, name: &str, command: &str) -> Value {
    json!({
        "id": id, "name": name, "description": "", "transport": "stdio", "command": command, "args": [],
        "url": null, "env_keys": [], "header_keys": [], "enabled": true, "created_at": "c",
    })
}

fn settings_payload(cats: &SyncCategories, settings: Value) -> SyncPayload {
    let mut p = payload(cats.clone(), json!({ "settings": settings }));
    p.settings_keys = Some(crate::device_sync::bundle::sync_setting_keys());
    p
}

/// #1: a conflict on an item without `updated_at` suggests the source's copy, and applying
/// without a choice takes that suggestion; an explicit choice and a copy kept before win.
#[tokio::test]
async fn conflicts_without_dates_default_to_the_source_and_explicit_choices_stay() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["settings", "mcpServers"]);
    exec(&db, &[
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('language', 'en')",
        "INSERT OR REPLACE INTO settings (key, value) VALUES ('translate_style', 'casual')",
        "INSERT INTO mcp_servers (id, name, transport, command, created_at) VALUES ('m1', 'slack', 'stdio', 'mine', 'c')",
    ]).await;
    let p = || {
        payload(
            cats.clone(),
            json!({
                "settings": { "language": "vi", "translate_style": "formal" },
                "mcp_servers": [mcp("src-m1", "slack", "theirs")],
            }),
        )
    };
    let plan = analyze(&db, &dir, p(), &cats).await;
    let summary = plan.summary();
    assert_eq!(summary.conflicts.len(), 3);
    assert!(
        summary.conflicts.iter().all(|c| c.suggested == Side::A),
        "{:?}",
        summary
            .conflicts
            .iter()
            .map(|c| (&c.id, c.suggested))
            .collect::<Vec<_>>()
    );
    // No choice sent for 'language' / the MCP server: their suggestion (A); explicit B kept.
    let choices = HashMap::from([("settings/translate_style".to_string(), Side::B)]);
    let report = apply(&db, &dir, plan, choices).await;
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'language'")
            .await
            .as_deref(),
        Some("vi")
    );
    assert_eq!(
        text(
            &db,
            "SELECT value FROM settings WHERE key = 'translate_style'"
        )
        .await
        .as_deref(),
        Some("casual")
    );
    assert_eq!(
        text(&db, "SELECT command FROM mcp_servers WHERE name = 'slack'")
            .await
            .as_deref(),
        Some("theirs")
    );
    assert_eq!(
        (
            counts(&report, "settings").resolved_a,
            counts(&report, "settings").resolved_b
        ),
        (1, 1)
    );

    // Both changed later, no dates: A suggested — except the one kept here on purpose.
    exec(
        &db,
        &[
            "UPDATE settings SET value = 'ja' WHERE key = 'language'",
            "UPDATE settings SET value = 'terse' WHERE key = 'translate_style'",
        ],
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({
                "settings": { "language": "fr", "translate_style": "polite" },
                "mcp_servers": [mcp("src-m1", "slack", "theirs")],
            }),
        ),
        &cats,
    )
    .await;
    let s = plan.summary();
    let side = |id: &str| s.conflicts.iter().find(|c| c.id == id).unwrap().suggested;
    assert_eq!(
        decision_of(&plan, "settings/language"),
        Decision::Conflict(BothChanged)
    );
    assert_eq!(side("settings/language"), Side::A);
    assert_eq!(side("settings/translate_style"), Side::B);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #2: an item deleted here but unchanged on the source is listed "missing here" and brought
/// back by default; kept deleted on request, it is not asked again.
#[tokio::test]
async fn an_item_deleted_here_only_is_brought_back_unless_kept_deleted() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    let p = || {
        payload(
            cats.clone(),
            json!({ "notes": [note("back", "v0", "u0"), note("gone", "v0", "u0")] }),
        )
    };
    sync(&db, &dir, p(), &cats, Side::A).await;
    exec(&db, &["DELETE FROM notes"]).await;
    let plan = analyze(&db, &dir, p(), &cats).await;
    assert_eq!(
        decision_of(&plan, "notes/back"),
        Decision::Conflict(MissingHere)
    );
    let s = plan.summary();
    assert!(s
        .conflicts
        .iter()
        .all(|c| c.suggested == Side::A && c.b.is_none() && c.reason == MissingHere));
    assert_eq!(
        (s.categories[0].conflicts, s.categories[0].stay_deleted),
        (2, 0)
    );
    // 'gone' unticked (kept deleted), 'back' on its default.
    let report = apply(
        &db,
        &dir,
        plan,
        HashMap::from([("notes/gone".to_string(), Side::B)]),
    )
    .await;
    let n = counts(&report, "notes");
    assert_eq!((n.resolved_a, n.resolved_b), (1, 1));
    assert_eq!(
        text(&db, "SELECT content FROM notes WHERE id = 'back'")
            .await
            .as_deref(),
        Some("v0")
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM notes WHERE id = 'gone'").await,
        0
    );
    // Next sync: nothing asked; 'gone' counts as kept deleted.
    let plan = analyze(&db, &dir, p(), &cats).await;
    assert_eq!(decision_of(&plan, "notes/gone"), Decision::Keep);
    assert_eq!(decision_of(&plan, "notes/back"), Decision::Keep);
    assert_eq!(plan.summary().categories[0].stay_deleted, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3: a rename on the source renames the local copy (same row: secrets, links and sessions stay)
/// instead of leaving both; its undo renames it back. Detected by the source id the base
/// remembers (MCP: the name is part of the hash) or equal content (accounts).
#[tokio::test]
async fn a_rename_there_renames_here_and_undo_renames_back() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["mcpServers", "accounts", "projects"]);
    exec(&db, &["INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/here/shop', 'c')"]).await;
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({
                "mcp_servers": [mcp("src-m1", "slack", "x")],
                "github_accounts": [{ "id": "src-g1", "label": "work", "username": "me" }],
            }),
        ),
        &cats,
        Side::A,
    )
    .await;
    let mcp_id = text(&db, "SELECT id FROM mcp_servers WHERE name = 'slack'")
        .await
        .unwrap();
    let gh_id = text(&db, "SELECT id FROM github_accounts WHERE label = 'work'")
        .await
        .unwrap();
    let link = format!("INSERT INTO project_mcp_servers (project_id, server_id, enabled_at) VALUES ('p1', '{mcp_id}', 'c')");
    exec(&db, &[link.as_str()]).await;
    assert!(text(
        &db,
        "SELECT source_id FROM device_sync_base WHERE kind = 'mcpServers' AND key = 'slack'"
    )
    .await
    .is_some());

    // The account's base predates source ids: matched by its content (same id or not).
    exec(
        &db,
        &["UPDATE device_sync_base SET source_id = NULL WHERE kind = 'githubAccounts'"],
    )
    .await;
    let renamed = payload(
        cats.clone(),
        json!({
            "mcp_servers": [mcp("src-m1", "slack-work", "x")],
            "github_accounts": [{ "id": "other", "label": "job", "username": "me" }],
        }),
    );
    let plan = analyze(&db, &dir, renamed, &cats).await;
    assert_eq!(
        decision_of(&plan, "mcpServers/slack-work"),
        Decision::Rename
    );
    assert_eq!(decision_of(&plan, "githubAccounts/job"), Decision::Rename);
    assert!(
        plan.items
            .iter()
            .all(|i| i.key != "slack" && i.key != "work"),
        "{:?}",
        decisions(&plan)
    );
    assert!(plan.summary().conflicts.is_empty());
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(counts(&report, "mcpServers").updated, 1, "{report:?}");
    // One row each, same ids, new names; the project link kept.
    assert_eq!(count(&db, "SELECT COUNT(*) FROM mcp_servers").await, 1);
    assert_eq!(
        text(&db, "SELECT id FROM mcp_servers WHERE name = 'slack-work'").await,
        Some(mcp_id.clone())
    );
    assert_eq!(
        text(&db, "SELECT id FROM github_accounts WHERE label = 'job'").await,
        Some(gh_id.clone())
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM github_accounts").await, 1);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM project_mcp_servers WHERE project_id = 'p1'"
        )
        .await,
        1
    );
    // The base follows the new name.
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM device_sync_base WHERE kind = 'mcpServers' AND key = 'slack'"
        )
        .await,
        0
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM device_sync_base WHERE kind = 'mcpServers' AND key = 'slack-work'").await, 1);

    let undo = undo_sync(
        &env(&dir),
        &db,
        &report.history_id.unwrap(),
        &K,
        &no_store(),
    )
    .await
    .unwrap();
    assert_eq!((undo.restored, undo.skipped), (2, 0), "{:?}", undo.warnings);
    assert_eq!(
        text(&db, "SELECT id FROM mcp_servers WHERE name = 'slack'").await,
        Some(mcp_id)
    );
    assert_eq!(
        text(&db, "SELECT id FROM github_accounts WHERE label = 'work'").await,
        Some(gh_id)
    );
    // After the undo the next sync doesn't silently rename again or re-create the new name.
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({
                "mcp_servers": [mcp("src-m1", "slack-work", "x")],
                "github_accounts": [{ "id": "other", "label": "job", "username": "me" }],
            }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "mcpServers/slack-work"), Decision::Keep);
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3: a rename whose local copy was edited meanwhile stays a delete + create (asked); a
/// deletion there of a copy edited here suggests the source's (deleting it).
#[tokio::test]
async fn a_rename_of_an_edited_copy_is_asked_and_deleted_there_suggests_the_source() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["mcpServers"]);
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "mcp_servers": [mcp("s1", "slack", "x"), mcp("s2", "jira", "x")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    exec(&db, &["UPDATE mcp_servers SET command = 'edited'"]).await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "mcp_servers": [mcp("s1", "slack-2", "x")] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "mcpServers/slack-2"), Decision::Create);
    // Another server created there under a new name with another id is no rename either.
    exec(&db, &["UPDATE mcp_servers SET command = 'x'"]).await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "mcp_servers": [mcp("s1", "slack", "x"), mcp("s9", "linear", "x")] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "mcpServers/linear"), Decision::Create);
    assert_eq!(decision_of(&plan, "mcpServers/jira"), Decision::Delete);
    // Deleted there, edited here: asked, the source's (deleting it) suggested.
    exec(
        &db,
        &["UPDATE mcp_servers SET command = 'edited' WHERE name = 'jira'"],
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "mcp_servers": [mcp("s1", "slack", "x"), mcp("s9", "linear", "x")] }),
        ),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "mcpServers/jira"),
        Decision::Conflict(DeletedThere)
    );
    let conflicts = plan.summary().conflicts;
    assert_eq!(conflicts.len(), 1);
    assert!(conflicts.iter().all(|c| c.suggested == Side::A));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #4: a portable setting reset to its default on the source (no row there) is reset here too;
/// an older source (no key list) never resets anything; a later value there is taken again.
#[tokio::test]
async fn a_setting_reset_there_is_reset_here() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["settings"]);
    sync(
        &db,
        &dir,
        settings_payload(
            &cats,
            json!({ "language": "vi", "translate_style": "formal" }),
        ),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'language'")
            .await
            .as_deref(),
        Some("vi")
    );

    // An older source without the key list: a missing key means nothing.
    let plan = analyze(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "settings": { "translate_style": "formal" } }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "settings/language"), Decision::Keep);

    // 'language' reset there.
    let plan = analyze(
        &db,
        &dir,
        settings_payload(&cats, json!({ "translate_style": "formal" })),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "settings/language"), Decision::Take);
    // Keys unset on both sides are unchanged, never written.
    assert!(plan
        .items
        .iter()
        .filter(|i| i.key != "language")
        .all(|i| matches!(i.decision, Decision::RecordBase | Decision::Keep)));
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(counts(&report, "settings").updated, 1, "{report:?}");
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'language'").await,
        None
    );
    assert_eq!(
        text(
            &db,
            "SELECT value FROM settings WHERE key = 'translate_style'"
        )
        .await
        .as_deref(),
        Some("formal")
    );
    // In sync now; then set again there: taken, not a conflict.
    let plan = analyze(
        &db,
        &dir,
        settings_payload(&cats, json!({ "translate_style": "formal" })),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "settings/language"), Decision::Keep);
    let plan = analyze(
        &db,
        &dir,
        settings_payload(
            &cats,
            json!({ "language": "ja", "translate_style": "formal" }),
        ),
        &cats,
    )
    .await;
    assert_eq!(decision_of(&plan, "settings/language"), Decision::Take);
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'language'")
            .await
            .as_deref(),
        Some("ja")
    );

    // Reset there while changed here: asked (A suggested); undo puts the local value back.
    exec(
        &db,
        &["UPDATE settings SET value = 'de' WHERE key = 'language'"],
    )
    .await;
    let plan = analyze(
        &db,
        &dir,
        settings_payload(&cats, json!({ "translate_style": "formal" })),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "settings/language"),
        Decision::Conflict(BothChanged)
    );
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'language'").await,
        None
    );
    let undo = undo_sync(
        &env(&dir),
        &db,
        &report.history_id.unwrap(),
        &K,
        &no_store(),
    )
    .await
    .unwrap();
    assert_eq!(undo.restored, 1, "{:?}", undo.warnings);
    assert_eq!(
        text(&db, "SELECT value FROM settings WHERE key = 'language'")
            .await
            .as_deref(),
        Some("de")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #4: first sync, a custom value here while the source has the default: asked, source suggested.
#[tokio::test]
async fn first_sync_custom_setting_against_a_default_there_is_asked() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["settings"]);
    // Only 'language' differs (the migrations seed a few defaults as rows; a source sends them too).
    exec(
        &db,
        &[
            "DELETE FROM settings",
            "INSERT OR REPLACE INTO settings (key, value) VALUES ('language', 'en')",
        ],
    )
    .await;
    let plan = analyze(&db, &dir, settings_payload(&cats, json!({})), &cats).await;
    assert_eq!(
        decision_of(&plan, "settings/language"),
        Decision::Conflict(FirstSync)
    );
    let s = plan.summary();
    assert_eq!(
        s.conflicts.len(),
        1,
        "{:?}",
        s.conflicts.iter().map(|c| &c.id).collect::<Vec<_>>()
    );
    assert_eq!(s.conflicts[0].suggested, Side::A);
    // Creating a setting new to this machine is still a plain create.
    let plan = analyze(
        &db,
        &dir,
        settings_payload(
            &cats,
            json!({ "language": "en", "translate_style": "formal" }),
        ),
        &cats,
    )
    .await;
    assert_eq!(
        decision_of(&plan, "settings/translate_style"),
        Decision::Create
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// #7: an item written only partly (here: its project link target missing) is retried by the
/// next sync on its own — not asked as a conflict — and the report says what needs attention.
#[tokio::test]
async fn a_partial_item_is_retried_next_sync() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["projects"]);
    exec(&db, &["INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/nowhere/shop', 'c')"]).await;
    let p = || {
        payload(
            cats.clone(),
            json!({ "projects": [{
                "id": "src", "name": "shop", "path": "/a/shop", "default_engine": "codex", "created_at": "c",
                "mcp_servers": ["slack"],
            }]}),
        )
    };
    let report = sync(&db, &dir, p(), &cats, Side::A).await;
    assert_eq!(counts(&report, "projects").partial, 1, "{report:?}");
    assert_eq!(
        report.warnings[0],
        SyncWarning::new("retry_next_sync", &[("n", "1")])
    );
    assert!(report.warnings.contains(&SyncWarning::new(
        "item_partial",
        &[("section", "projects"), ("name", "shop")]
    )));
    // Never recorded as agreed.
    let base = text(
        &db,
        "SELECT hash FROM device_sync_base WHERE kind = 'projects'",
    )
    .await
    .unwrap();
    assert!(base.starts_with(PARTIAL_BASE));
    // The missing MCP server appears; the same source data again: taken again, not a conflict.
    exec(&db, &["INSERT INTO mcp_servers (id, name, transport, created_at) VALUES ('m1', 'slack', 'stdio', 'c')"]).await;
    let plan = analyze(&db, &dir, p(), &cats).await;
    assert_eq!(decision_of(&plan, "projects/shop"), Decision::Take);
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(counts(&report, "projects").updated, 1, "{report:?}");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM project_mcp_servers WHERE project_id = 'p1'"
        )
        .await,
        1
    );
    let plan = analyze(&db, &dir, p(), &cats).await;
    assert_eq!(decision_of(&plan, "projects/shop"), Decision::Keep);
    // A local edit after a partial write is asked, never overwritten silently.
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3: a deletion that also unlinks something is not refused when the same sync already removed
/// some of those links (e.g. a group it updated): fewer links than approved is fine.
#[test]
fn a_deletion_may_take_along_fewer_links_than_approved() {
    let imp = |kind: &str, name: &str| Impact {
        kind: kind.into(),
        name: name.into(),
    };
    let approved = vec![imp("skillGroup", "core"), imp("project", "shop")];
    assert!(impact_approved(&[imp("project", "shop")], &approved));
    assert!(impact_approved(&[], &approved));
    assert!(!impact_approved(&[imp("project", "other")], &approved));
}

/// #5: a secret the source explicitly doesn't have (it read its secrets) is removed here when its
/// copy is taken; a source that didn't say so leaves the local one.
#[test]
fn a_secret_removed_there_is_removed_here_only_when_explicit() {
    // MCP server without values there.
    assert_eq!(secret_write("mcpServers", None, true), Some(None));
    assert_eq!(secret_write("mcpServers", None, false), None);
    // VPS server: passphrase + managed key are one Keychain slot. Without either there, the local
    // one is removed only when explicit; a key without a passphrase replaces both.
    assert_eq!(secret_write("vpsServers", None, true), Some(None));
    assert_eq!(
        secret_write("vpsServers", Some(&json!({ "passphrase": null })), false),
        None
    );
    let key_only = json!({ "passphrase": null, "key_file_name": "id", "key_data": "a2V5" });
    let slot = json!({ "passphrase": null, "key_file_name": "id", "key_data": "a2V5" });
    assert_eq!(
        secret_write("vpsServers", Some(&key_only), true),
        Some(Some(slot.clone()))
    );
    assert_eq!(
        secret_write("vpsServers", Some(&key_only), false),
        Some(Some(slot))
    );
    let with = json!({ "passphrase": "p" });
    assert_eq!(
        secret_write("vpsServers", Some(&with), false),
        Some(Some(
            json!({ "passphrase": "p", "key_file_name": null, "key_data": null })
        ))
    );
    // The bundle flag the writer follows: set by a current source, absent from an older one.
    let old: SyncPayload = serde_json::from_value(json!({
        "format": "devdy-device-sync", "version": 1, "categories": SyncCategories::default(),
        "bundle": { "format": "devdy-settings-backup", "version": 1, "exported_at": "" },
    }))
    .unwrap();
    assert!(!old.secrets_included && old.settings_keys.is_none());
}

// ---- Review round 6 ----

fn vps(auth: &str) -> backup::VpsEntry {
    serde_json::from_value(json!({
        "id": "v", "label": "prod", "host": "h", "port": 22, "username": "u", "auth_method": auth, "managed_key": auth == "key"
    }))
    .unwrap()
}

/// Finding 1: a VPS key is replaced only by bytes the source sent; a missing `key_data` removes
/// the key here only when the source explicitly read its secrets and no longer uses key auth.
#[test]
fn r6_vps_slot_write_never_drops_a_key_the_source_could_not_read() {
    let current = json!({ "passphrase": "p", "key_file_name": "id_b", "key_data": "Ym9i" });
    let pass_only = json!({ "passphrase": "p2", "key_file_name": null, "key_data": null });
    // Store unreadable there (not explicit): nothing sent, nothing changes.
    assert_eq!(
        vps_slot_write(&vps("key"), None, Some(&current), false),
        None
    );
    // Store read there, the key file was not: the passphrase follows, the key stays.
    let new = vps_slot_write(&vps("key"), Some(&pass_only), Some(&current), true)
        .unwrap()
        .unwrap();
    assert_eq!(
        (new["passphrase"].as_str(), new["key_data"].as_str()),
        (Some("p2"), Some("Ym9i"))
    );
    // Explicitly no key needed any more there (agent auth): removed.
    assert_eq!(
        vps_slot_write(&vps("agent"), None, Some(&current), true),
        Some(None)
    );
    // …but not on an unreadable store.
    assert_eq!(
        vps_slot_write(&vps("agent"), None, Some(&current), false),
        None
    );
    // New bytes replace.
    let key = json!({ "passphrase": null, "key_file_name": "id_a", "key_data": "YWxpY2U=" });
    let new = vps_slot_write(&vps("key"), Some(&key), Some(&current), true)
        .unwrap()
        .unwrap();
    assert_eq!(new["key_data"].as_str(), Some("YWxpY2U="));
}

async fn vps_pull(
    db: &Db,
    e: &ApplyEnv<'_>,
    entries: Value,
    secrets_included: bool,
    store: &UndoSecrets<'_>,
) -> SyncReport {
    let cats = cats_of(&["vpsServers"]);
    let mut p = payload(cats.clone(), json!({ "vps_servers": entries }));
    p.secrets_included = secrets_included;
    let local = local_items(e, db, &effective(&cats, &p.categories), &K)
        .await
        .unwrap();
    let base = load_base(db, SRC).await.unwrap();
    let plan = build_plan(p, &cats, SRC, "mac-a", local, &base, &K);
    let choices = all(&plan, Side::A);
    apply_plan(e, db, plan, &choices, "dev-b", &K, store)
        .await
        .unwrap()
}

/// Finding 1 + `vps_key_missing`: a managed key that arrives without bytes (store unreadable
/// there, or its file unreadable) never removes or downgrades the Keychain key here; a server
/// with no key on either side warns once.
#[tokio::test]
async fn r6_a_key_the_source_could_not_read_keeps_the_keychain_key_here() {
    crate::secrets::use_memory_store_for_tests();
    let db = test_db().await;
    let dir = temp_dir();
    let e = ApplyEnv {
        app: None,
        app_data: Some(dir.clone()),
        secrets: true,
        tx: Default::default(),
    };
    let store = UndoSecrets {
        save: &keep_mem,
        get: &kept_mem,
        forget: &forget_none,
    };
    let (id, label) = (
        format!("s-{}", uuid::Uuid::new_v4()),
        format!("kept-{}", uuid::Uuid::new_v4()),
    );
    exec(&db, &[format!(
        "INSERT INTO servers (id, label, host, port, username, auth_method, created_at, key_storage) \
         VALUES ('{id}', '{label}', 'h', 22, 'u', 'key', 'c', 'keychain')"
    )
    .as_str()])
    .await;
    crate::secrets::set_server_key(&id, "id_mine", b"my-key").unwrap();
    let fresh = format!("fresh-{}", uuid::Uuid::new_v4());
    let entry = |label: &str, host: &str| {
        json!({
            "id": format!("src-{label}"), "label": label, "host": host, "port": 22, "username": "u",
            "auth_method": "key", "private_key_path": null, "managed_key": true, "tags": null
        })
    };
    for (round, explicit) in [(0, false), (1, true)] {
        let host = format!("h{round}");
        let r = vps_pull(
            &db,
            &e,
            json!([entry(&label, &host), entry(&fresh, "x")]),
            explicit,
            &store,
        )
        .await;
        let key = crate::secrets::get_server_key(&id).expect("key kept");
        assert_eq!(key.bytes().unwrap().as_slice(), b"my-key");
        assert_eq!(
            text(
                &db,
                &format!("SELECT key_storage FROM servers WHERE id = '{id}'")
            )
            .await
            .as_deref(),
            Some("keychain")
        );
        assert_eq!(
            text(&db, &format!("SELECT host FROM servers WHERE id = '{id}'")).await,
            Some(host)
        );
        let missing: Vec<_> = r
            .warnings
            .iter()
            .filter(|w| w.code == "vps_key_missing")
            .collect();
        assert!(
            missing
                .iter()
                .all(|w| w.params.get("label") == Some(&fresh))
                && (round > 0 || missing.len() == 1),
            "{:?}",
            r.warnings
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finding 2: the source with no setting row at all (only explicit unsets) after a sync that
/// had some asks instead of resetting this machine's settings, keeping them suggested.
#[tokio::test]
async fn r6_settings_reset_there_entirely_ask_and_suggest_this_machine() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["settings"]);
    let with = |settings: Value| {
        let mut p = payload(cats.clone(), json!({ "settings": settings }));
        p.settings_keys = Some(vec!["language".into(), "theme".into()]);
        p
    };
    sync(
        &db,
        &dir,
        with(json!({ "language": "vi", "theme": "dark" })),
        &cats,
        Side::A,
    )
    .await;
    let plan = analyze(&db, &dir, with(json!({})), &cats).await;
    assert_eq!(
        decision_of(&plan, "settings/language"),
        Decision::Conflict(DeletedThere)
    );
    let c = plan
        .summary()
        .conflicts
        .into_iter()
        .find(|c| c.id == "settings/language")
        .unwrap();
    assert_eq!(c.suggested, Side::B);
    // One row still there: the other unset is a normal reset.
    let plan = analyze(&db, &dir, with(json!({ "theme": "dark" })), &cats).await;
    assert_eq!(decision_of(&plan, "settings/language"), Decision::Take);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finding 3: deleting a project lists every table that loses rows with it (read from the
/// schema), and keeping it is suggested.
#[tokio::test]
async fn r6_a_project_deletion_lists_all_cascaded_data() {
    let db = test_db().await;
    let dir = temp_dir();
    exec(&db, &[
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'shop', '/b/shop', 'c')",
        "INSERT INTO projects (id, name, path, created_at) VALUES ('p2', 'blog', '/b/blog', 'c')",
    ]).await;
    let cats = cats_of(&["projects"]);
    let entry = |id: &str, name: &str| json!({ "id": id, "name": name, "path": format!("/a/{name}"), "default_engine": "claude", "created_at": "c" });
    sync(
        &db,
        &dir,
        payload(
            cats.clone(),
            json!({ "projects": [entry("s1", "shop"), entry("s2", "blog")] }),
        ),
        &cats,
        Side::A,
    )
    .await;
    exec(&db, &[
        "INSERT INTO runs (id, project_id, type, created_at) VALUES ('run1', 'p2', 'free', 'c')",
        "INSERT INTO runs (id, project_id, type, created_at) VALUES ('run2', 'p2', 'free', 'c')",
        "INSERT INTO worktrees (id, project_id, path, branch, base_ref, created_at) VALUES ('w1', 'p2', '/b/blog/.devdy/worktrees/x', 'devdy/x', 'main', 'c')",
    ]).await;
    let plan = analyze(
        &db,
        &dir,
        payload(cats.clone(), json!({ "projects": [entry("s1", "shop")] })),
        &cats,
    )
    .await;
    let c = plan
        .summary()
        .conflicts
        .into_iter()
        .find(|c| c.id == "projects/blog")
        .unwrap();
    assert_eq!(c.suggested, Side::B);
    assert_eq!(
        c.impact,
        vec![
            Impact {
                kind: "sessions".into(),
                name: "2".into()
            },
            Impact {
                kind: "worktrees".into(),
                name: "1".into()
            },
        ]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finding 7: a partial write whose missing target cannot arrive any more (every category was
/// pulled and nothing was left unsettled) is recorded as agreed, with one warning — not retried.
#[tokio::test]
async fn r6_a_partial_write_that_cannot_complete_is_recorded_once() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&Category::ALL.iter().map(|c| c.key()).collect::<Vec<_>>());
    let mut moved = note("n", "c", "u");
    moved["project"] = json!({ "name": "ghost", "path": "/x" });
    let p = || payload(cats.clone(), json!({ "notes": [moved.clone()] }));
    let report = sync(&db, &dir, p(), &cats, Side::A).await;
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.code == "item_partial_final"),
        "{:?}",
        report.warnings
    );
    let plan = analyze(&db, &dir, p(), &cats).await;
    assert_eq!(decision_of(&plan, "notes/n"), Decision::Keep);
    let report = apply(&db, &dir, plan, HashMap::new()).await;
    assert!(
        !report
            .warnings
            .iter()
            .any(|w| w.code == "item_partial_final"),
        "warned once"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finding 8: a project synced before and deleted here since shows as skipped, not re-created.
#[tokio::test]
async fn r6_a_project_deleted_here_is_skipped_not_recreated() {
    use crate::device_sync::project_match::{resolve_against, MatchOutcome};
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["projects", "notes"]);
    let entry = json!({ "id": "s2", "name": "blog", "path": "/a/blog", "default_engine": "claude", "created_at": "c" });
    let mut n = note("n", "c", "u");
    n["project"] = json!({ "name": "blog", "path": "/a/blog" });
    let p = || {
        payload(
            cats.clone(),
            json!({ "projects": [entry.clone()], "notes": [n.clone()] }),
        )
    };
    sync(&db, &dir, p(), &cats, Side::A).await;
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM projects WHERE name = 'blog'").await,
        1
    );
    exec(&db, &["DELETE FROM projects WHERE name = 'blog'"]).await;
    let mut again = p();
    let r = resolve_against(&db, SRC, &mut again, &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(r.outcomes.get("s2"), Some(&MatchOutcome::Skipped));
    assert!(!again.bundle.projects[0].create);
    let plan = analyze(&db, &dir, p(), &cats).await;
    assert_eq!(decision_of(&plan, "projects/blog"), Decision::Keep);
    apply(&db, &dir, plan, HashMap::new()).await;
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM projects WHERE name = 'blog'").await,
        0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finding 9: a sync that replaced the secret notes password says so on undo (the password is
/// not put back: notes sealed under it since would no longer open).
#[tokio::test]
async fn r6_undo_reports_a_vault_password_it_cannot_revert() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["notes"]);
    let report = sync(
        &db,
        &dir,
        payload(cats.clone(), json!({ "notes": [note("n", "c", "u")] })),
        &cats,
        Side::A,
    )
    .await;
    let id = report.history_id.unwrap();
    let summary = text(
        &db,
        &format!("SELECT summary FROM device_sync_history WHERE id = '{id}'"),
    )
    .await
    .unwrap();
    let mut summary: Value = serde_json::from_str(&summary).unwrap();
    assert!(summary.get("vault_replaced").is_none());
    summary["vault_replaced"] = json!(true);
    sqlx::query("UPDATE device_sync_history SET summary = ? WHERE id = ?")
        .bind(summary.to_string())
        .bind(&id)
        .execute(&db)
        .await
        .unwrap();
    let undo = undo_sync(&env(&dir), &db, &id, &K, &no_store())
        .await
        .unwrap();
    assert!(
        undo.warnings
            .contains(&SyncWarning::new("vault_password_not_undone", &[])),
        "{:?}",
        undo.warnings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An MCP server's Start mode (lazy override) travels (`null` = automatic); fingerprinted only
/// when forced, so items hash as they did before the field existed; an entry without it (older
/// source) keeps this machine's and is not a partial write.
#[tokio::test]
async fn mcp_start_mode_syncs_and_automatic_hashes_as_before() {
    let db = test_db().await;
    let dir = temp_dir();
    let cats = cats_of(&["mcpServers"]);
    let server = |lazy: Option<Value>, desc: &str| {
        let mut s = json!({
            "id": "m1", "name": "fs", "description": desc, "transport": "stdio", "command": "npx",
            "args": ["pkg"], "url": null, "env_keys": [], "header_keys": [], "enabled": true, "created_at": "c"
        });
        if let Some(l) = lazy {
            s["lazy"] = l;
        }
        s
    };
    let lazy = || async {
        sqlx::query_scalar::<_, Option<i64>>("SELECT lazy FROM mcp_servers WHERE name = 'fs'")
            .fetch_one(&db)
            .await
            .unwrap()
    };
    let pull = |s: Value| payload(cats.clone(), json!({ "mcp_servers": [s] }));
    sync(
        &db,
        &dir,
        pull(server(Some(json!(true)), "")),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(lazy().await, Some(1));
    sync(
        &db,
        &dir,
        pull(server(Some(json!(false)), "")),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(lazy().await, Some(0));
    sync(
        &db,
        &dir,
        pull(server(Some(Value::Null), "")),
        &cats,
        Side::A,
    )
    .await;
    assert_eq!(lazy().await, None);
    // Automatic: sent as null, left out of the fingerprint; the derived `lazy_auto` never travels.
    let p = pull(server(Some(Value::Null), ""));
    let local = local_items(&env(&dir), &db, &effective(&cats, &p.categories), &K)
        .await
        .unwrap();
    let item = local.values().find(|i| i.kind == "mcpServers").unwrap();
    assert_eq!(item.entry.get("lazy"), Some(&Value::Null));
    assert!(
        item.proj.get("lazy").is_none() && item.entry.get("lazy_auto").is_none(),
        "{:?}",
        item.entry
    );
    let plan = analyze(&db, &dir, p, &cats).await;
    assert_eq!(decision_of(&plan, "mcpServers/fs"), Decision::Keep);
    // An older source (no field) changes the server: this machine's forced mode stays, and the
    // write is complete (not retried).
    exec(&db, &["UPDATE mcp_servers SET lazy = 1"]).await;
    let report = sync(&db, &dir, pull(server(None, "changed")), &cats, Side::A).await;
    assert_eq!(lazy().await, Some(1));
    assert_eq!(
        text(&db, "SELECT description FROM mcp_servers WHERE name = 'fs'")
            .await
            .as_deref(),
        Some("changed")
    );
    assert_eq!(counts(&report, "mcpServers").partial, 0, "{report:?}");
    let marker = text(
        &db,
        "SELECT hash FROM device_sync_base WHERE kind = 'mcpServers'",
    )
    .await
    .unwrap_or_default();
    assert!(!marker.starts_with("partial:"), "{marker}");
    let _ = std::fs::remove_dir_all(&dir);
}
