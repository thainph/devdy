use anyhow::Result;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqliteSynchronous},
    Pool, Sqlite,
};
use std::path::Path;
use std::str::FromStr;

pub type Db = Pool<Sqlite>;

pub async fn init_db(db_path: &Path) -> Result<Db> {
    let db_url = format!("sqlite://{}?mode=rwc", db_path.to_string_lossy());
    // WAL: readers no longer wait on writers, which matters because every run's
    // sidecar-mcp holds its own connection to this file. The mode persists in
    // the file, so those connections get it too. `synchronous` does NOT persist:
    // sidecar-mcp sets the same pragmas on its own connection (store.mjs).
    //
    // FULL: one fsync of the WAL per commit, so a commit that returned survives
    // a crash / power loss (NORMAL could lose the last ones). Measured on macOS
    // (WAL, small row): NORMAL ~0.014 ms, FULL ~0.045 ms per commit. macOS
    // `fsync` does not flush the drive's write cache; `fullfsync` (F_FULLFSYNC
    // per commit) would, at ~5 ms per commit, so it is left off — but
    // checkpoints use it (`checkpoint_fullfsync`, rare and cheap), so the
    // database file itself is never written ahead of a WAL the drive dropped.
    let options = SqliteConnectOptions::from_str(&db_url)?
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Full)
        .pragma("checkpoint_fullfsync", "ON")
        .busy_timeout(std::time::Duration::from_secs(5));
    let pool = SqlitePool::connect_with(options).await?;
    drop_sync_triggers(&pool).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    reconcile_interrupted_runs(&pool).await?;
    Ok(pool)
}

/// One-time / per-pricing-version fixes of the usage ledger. Not needed to
/// start the app, so it runs in the background after startup (see `lib.rs`).
/// Best effort: a failure is logged and never stops the app.
pub async fn repair_usage_ledger(pool: &Db) {
    if let Err(e) = crate::runs::usage_cost::repair_cumulative_costs(pool).await {
        eprintln!("[db] run_usage cumulative-cost repair failed: {e}");
    }
    if let Err(e) = crate::runs::usage_cost::reprice_estimates(pool).await {
        eprintln!("[db] run_usage estimate re-pricing failed: {e}");
    }
}

/// On a clean quit: fold the WAL back into the database file and truncate it,
/// so `data.db` alone is complete (a copy / backup of just that file is whole)
/// and the next start has no WAL to replay. Bounded wait — quitting is never
/// held up by a busy writer; SQLite also checkpoints when the last connection
/// closes, and an unfinished checkpoint loses nothing (the WAL stays valid).
pub async fn checkpoint_on_quit(pool: &Db) {
    let run = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)").execute(pool);
    match tokio::time::timeout(std::time::Duration::from_secs(2), run).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => eprintln!("[db] WAL checkpoint on quit failed: {e}"),
        Err(_) => eprintln!("[db] WAL checkpoint on quit timed out"),
    }
}

/// Two-way sync (removed) installed change-capture triggers on most tables at
/// runtime, under dynamic names (`sync_cap_*`, `sync_past_owner_*`,
/// `sync_prefs_ref_*`). They write into the `sync_*` tables migration 0073
/// drops, so any left behind would break every insert/update on their table:
/// drop every `sync_*` trigger before migrating. No other trigger uses that
/// prefix. Idempotent, and a no-op on a fresh DB.
async fn drop_sync_triggers(pool: &Db) -> Result<()> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'sync\\_%' ESCAPE '\\'",
    )
    .fetch_all(pool)
    .await?;
    for name in names {
        sqlx::query(&format!("DROP TRIGGER IF EXISTS \"{}\"", name.replace('"', "\"\"")))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// Runs marked `running` in the DB but with no live process — left behind when a
/// previous app session exited mid-run. Nothing from that session is driving
/// them any more, so flip any leftover `running` rows to `cancelled` instead of
/// leaving them stuck forever. Their processes did NOT necessarily die with the
/// app: the background-process tracker (`procs::startup_sweep`) finds and stops
/// or lists whatever is still alive.
///
/// Conductor sessions still marked `running` are closed the same way, with
/// their run's outcome: none of their runs is live any more (the in-process
/// end of a run never touched this row), and `reconnect_running` only restores
/// sessions of live runs — a stopped one is re-registered on its next resume.
async fn reconcile_interrupted_runs(pool: &Db) -> Result<()> {
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query("UPDATE runs SET status = 'cancelled', finished_at = ? WHERE status = 'running'")
        .bind(&now)
        .execute(pool)
        .await?;
    sqlx::query(
        "UPDATE conductor_sessions SET
           status = CASE (SELECT r.status FROM runs r WHERE r.id = conductor_sessions.id)
                      WHEN 'done' THEN 'done'
                      WHEN 'failed' THEN 'failed'
                      WHEN 'error' THEN 'failed'
                      ELSE 'cancelled' END,
           finished_at = COALESCE((SELECT r.finished_at FROM runs r WHERE r.id = conductor_sessions.id), ?)
         WHERE status = 'running'",
    )
    .bind(&now)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn count(pool: &Db, sql: &str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
    }

    /// Startup closes the conductor sessions left `running`, with their run's
    /// outcome, so `reconnect_running` restores none of them.
    #[tokio::test]
    async fn reconcile_closes_conductor_sessions_of_stopped_runs() {
        let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'P', '/tmp/p1', 'x')")
            .execute(&pool)
            .await
            .unwrap();
        for (id, status) in [("live", "running"), ("ok", "done"), ("bad", "failed")] {
            sqlx::query(
                "INSERT INTO runs (id, project_id, type, status, engine, created_at, finished_at)
                 VALUES (?, 'p1', 'session', ?, 'claude', 'c', CASE WHEN ? = 'running' THEN NULL ELSE 'f' END)",
            )
            .bind(id)
            .bind(status)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO conductor_sessions (id, project_id, status, created_at) VALUES (?, 'p1', 'running', 'c')",
            )
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        }
        reconcile_interrupted_runs(&pool).await.unwrap();
        let rows: Vec<(String, String, Option<String>)> =
            sqlx::query_as("SELECT id, status, finished_at FROM conductor_sessions ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(rows[0].0, "bad");
        assert_eq!((rows[0].1.as_str(), rows[0].2.as_deref()), ("failed", Some("f")));
        assert_eq!(rows[1].1, "cancelled", "the interrupted run's session");
        assert!(rows[1].2.is_some());
        assert_eq!((rows[2].1.as_str(), rows[2].2.as_deref()), ("done", Some("f")));
    }

    /// A DB that had sync installed (migrated up to 0072, a runtime capture
    /// trigger writing into a sync table) still accepts writes after startup,
    /// and only sync's own tables, triggers and settings are gone.
    #[tokio::test]
    async fn startup_removes_what_sync_installed() {
        let dir = std::env::temp_dir().join(format!("devdy-drop-sync-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.db");
        {
            let pool = SqlitePool::connect(&format!("sqlite://{}?mode=rwc", path.to_string_lossy())).await.unwrap();
            let mut before = sqlx::migrate!("./migrations");
            before.migrations = before.migrations.iter().filter(|m| m.version < 73).cloned().collect();
            before.run(&pool).await.unwrap();
            for sql in [
                "CREATE TRIGGER sync_cap_todos_ins AFTER INSERT ON todos BEGIN \
                 INSERT INTO sync_outbox (tbl, pk, op, changed_at) VALUES ('todos', NEW.id, 'I', 0); END",
                "CREATE TRIGGER sync_cap_project_aws_accounts_ins AFTER INSERT ON project_aws_accounts BEGIN \
                 INSERT INTO sync_outbox (tbl, pk, op, changed_at) VALUES ('project_aws_accounts', NEW.project_id, 'I', 0); END",
                "INSERT OR REPLACE INTO settings (key, value) VALUES ('sync_paused', 'true'), ('sync_device_name:abc', 'mini'), ('theme', 'dark')",
            ] {
                sqlx::query(sql).execute(&pool).await.unwrap();
            }
            pool.close().await;
        }

        let pool = init_db(&path).await.unwrap();
        sqlx::query("INSERT INTO todos (id, text, done, position, created_at, updated_at) VALUES ('a', 'x', 0, 0, 'c', 'u')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'P', '/tmp/p1', 'x')")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'sync\\_%' ESCAPE '\\' AND name != 'sync_conflicts'").await, 0);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('sync_conflicts', 'rule_sync_conflicts')").await, 2);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' AND name = 'trg_run_usage_claude_account'").await, 1);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM settings WHERE key LIKE 'sync_%'").await, 0);
        assert_eq!(count(&pool, "SELECT COUNT(*) FROM settings WHERE key = 'theme'").await, 1);
        let mode: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(&pool).await.unwrap();
        assert_eq!(mode, "wal");
        // FULL (2): every commit is fsynced; checkpoints use F_FULLFSYNC.
        let sync: i64 = sqlx::query_scalar("PRAGMA synchronous").fetch_one(&pool).await.unwrap();
        assert_eq!(sync, 2);
        let ckpt_full: i64 = sqlx::query_scalar("PRAGMA checkpoint_fullfsync").fetch_one(&pool).await.unwrap();
        assert_eq!(ckpt_full, 1);
        // A quit checkpoint folds the WAL into data.db and truncates it.
        checkpoint_on_quit(&pool).await;
        assert_eq!(std::fs::metadata(dir.join("data.db-wal")).map(|m| m.len()).unwrap_or(0), 0);
        pool.close().await;

        // Idempotent: a second startup finds nothing left to drop.
        init_db(&path).await.unwrap().close().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 0085 moves a saved reading size of "14" (the old default) to "15" once;
    /// other sizes stay, and a "14" saved afterwards survives the next startup.
    #[tokio::test]
    async fn reading_size_moves_off_the_old_default_once() {
        let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
        let mut before = sqlx::migrate!("./migrations");
        before.migrations = before.migrations.iter().filter(|m| m.version < 85).cloned().collect();
        before.run(&pool).await.unwrap();
        let read = || async {
            sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = 'reading_text_size'")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        let set = |v: &'static str| {
            sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES ('reading_text_size', ?)")
                .bind(v)
                .execute(&pool)
        };

        set("14").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        assert_eq!(read().await, "15");

        set("14").await.unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        assert_eq!(read().await, "14", "a later deliberate 14 sticks");
    }

    #[tokio::test]
    async fn reading_size_migration_keeps_other_sizes() {
        let pool = SqlitePool::connect("sqlite::memory:").await.unwrap();
        let mut before = sqlx::migrate!("./migrations");
        before.migrations = before.migrations.iter().filter(|m| m.version < 85).cloned().collect();
        before.run(&pool).await.unwrap();
        sqlx::query("INSERT INTO settings (key, value) VALUES ('reading_text_size', '16')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = 'reading_text_size'")
                .fetch_one(&pool)
                .await
                .unwrap(),
            "16"
        );
    }
}
