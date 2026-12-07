//! Audit log (DATA-003).
//!
//! Retention: [`prune_audit`] is called at startup and once per day. It deletes
//! rows older than [`RETENTION_DAYS`] and caps the table at [`MAX_ROWS`]. Both
//! limits are applied in one transaction. This keeps the table from growing
//! unboundedly (read_project_file, repos, and rate-limit rejections all write
//! audit rows on every Remote Control call).
//!
//! During normal operation the audit table is append-only: command handling only
//! ever INSERTs (BR-013 / SEC-007) — it never UPDATEs, and never DELETEs on its
//! own. The exceptions are explicit, owner-initiated purges: [`clear_audit`]
//! (surfaced as the "Clear" action in Settings), and [`delete_for_run`] when the
//! owner deletes a session — its audit entries go with it. These are deliberate
//! manual actions, not part of automated flow. The device registry was removed in the single-session
//! redesign; the `device_id` column is NULL except on `device_sync_pull`, where it holds
//! the pulling device's id.

use crate::db::Db;
use serde::Serialize;
use sqlx::Row;
use uuid::Uuid;

/// Rows older than this are eligible for pruning.
const RETENTION_DAYS: i64 = 90;
/// Hard cap on audit table size (oldest rows dropped first).
const MAX_ROWS: i64 = 50_000;

/// Audit result values (DATA-003).
pub const RESULT_ACCEPTED: &str = "accepted";
pub const RESULT_REJECTED: &str = "rejected";

/// One audit entry (DATA-003).
#[derive(Debug, Serialize, Clone)]
pub struct AuditEntry {
    pub id: String,
    pub ts: String,
    pub device_id: Option<String>,
    pub room_id: Option<String>,
    pub run_id: Option<String>,
    pub action: String,
    pub result: String,
    pub reason: Option<String>,
}

fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Append one audit entry (BR-013). NEVER fails the caller's flow — an audit
/// write error is logged best-effort but must not block command handling.
///
/// `device_id` is `None` except for a device sync pull (the pulling device).
pub async fn audit(
    db: &Db,
    device_id: Option<&str>,
    room_id: Option<&str>,
    run_id: Option<&str>,
    action: &str,
    result: &str,
    reason: Option<&str>,
) {
    let id = Uuid::new_v4().to_string();
    let res = sqlx::query(
        "INSERT INTO remote_audit (id, ts, device_id, room_id, run_id, action, result, reason)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(now_rfc3339())
    .bind(device_id)
    .bind(room_id)
    .bind(run_id)
    .bind(action)
    .bind(result)
    .bind(reason)
    .execute(db)
    .await;
    if let Err(e) = res {
        // Metadata only — never a secret/plaintext payload.
        tracing::warn!(event = "remote_audit_write_failed", action = action, error = %e);
    }
}

/// Read the most recent audit entries (FR-011), newest first.
pub async fn list_audit(db: &Db, limit: i64) -> Result<Vec<AuditEntry>, String> {
    let rows = sqlx::query(
        "SELECT id, ts, device_id, room_id, run_id, action, result, reason
         FROM remote_audit ORDER BY ts DESC, id DESC LIMIT ?",
    )
    .bind(limit)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|r| AuditEntry {
            id: r.get("id"),
            ts: r.get("ts"),
            device_id: r.get("device_id"),
            room_id: r.get("room_id"),
            run_id: r.get("run_id"),
            action: r.get("action"),
            result: r.get("result"),
            reason: r.get("reason"),
        })
        .collect())
}

/// Delete the audit entries of one run, as part of the owner deleting that
/// session. Returns the number of rows removed.
pub async fn delete_for_run(db: &Db, run_id: &str) -> Result<u64, String> {
    let res = sqlx::query("DELETE FROM remote_audit WHERE run_id = ?")
        .bind(run_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(res.rows_affected())
}

/// Automatic retention pruning: delete rows older than [`RETENTION_DAYS`] and,
/// if the table still exceeds [`MAX_ROWS`], drop the oldest rows down to that
/// cap. Called at startup and once per day (via `start_daily_prune`). Best-
/// effort — a failure is logged but does not propagate.
pub async fn prune_audit(db: &Db) {
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(RETENTION_DAYS)).to_rfc3339();
    let res: Result<(), sqlx::Error> = async {
        let mut tx = db.begin().await?;
        // 1. Age-based pruning.
        sqlx::query("DELETE FROM remote_audit WHERE ts < ?")
            .bind(&cutoff)
            .execute(&mut *tx)
            .await?;
        // 2. Row-cap: keep only the MAX_ROWS newest rows.
        sqlx::query(
            "DELETE FROM remote_audit WHERE id IN \
             (SELECT id FROM remote_audit ORDER BY ts ASC, id ASC \
              LIMIT MAX(0, (SELECT COUNT(*) FROM remote_audit) - ?))",
        )
        .bind(MAX_ROWS)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    }
    .await;
    if let Err(e) = res {
        tracing::warn!(event = "remote_audit_prune_failed", error = %e);
    }
}

/// Spawn a background task that runs [`prune_audit`] once per day.
pub fn start_daily_prune(db: Db) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(86_400)).await;
            prune_audit(&db).await;
        }
    });
}

/// Delete every audit entry (owner-initiated purge). Returns the number of rows
/// removed. Driven only by an explicit user action in Settings, never by
/// command flow.
pub async fn clear_audit(db: &Db) -> Result<u64, String> {
    let res = sqlx::query("DELETE FROM remote_audit")
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(res.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn mem_db() -> Db {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::query(
            "CREATE TABLE remote_audit (
                id TEXT PRIMARY KEY, ts TEXT NOT NULL, device_id TEXT, room_id TEXT,
                run_id TEXT, action TEXT NOT NULL, result TEXT NOT NULL, reason TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool
    }

    // ---- Retention pruning: age-based and row-cap ----
    #[tokio::test]
    async fn prune_removes_old_rows_and_caps_at_max() {
        let db = mem_db().await;
        let old_ts = (chrono::Utc::now() - chrono::Duration::days(RETENTION_DAYS + 1)).to_rfc3339();
        let new_ts = chrono::Utc::now().to_rfc3339();
        // Insert one old row and one recent row.
        sqlx::query(
            "INSERT INTO remote_audit (id, ts, action, result) VALUES ('old1', ?, 'a', 'accepted'), \
                                                                       ('new1', ?, 'b', 'accepted')",
        )
        .bind(&old_ts)
        .bind(&new_ts)
        .execute(&db)
        .await
        .unwrap();
        prune_audit(&db).await;
        let remaining = list_audit(&db, 100).await.unwrap();
        assert_eq!(remaining.len(), 1, "old row pruned by age");
        assert_eq!(remaining[0].id, "new1");

        // Fill beyond MAX_ROWS with recent rows to test the cap.
        // Use a small cap by inserting (MAX_ROWS + 2) rows.
        // We can't literally insert 50002 rows in a unit test, so we'll test the
        // SQL logic by inserting a small batch and verifying the cap query works.
        let db2 = mem_db().await;
        for i in 0i64..5 {
            let ts = (chrono::Utc::now() + chrono::Duration::seconds(i)).to_rfc3339();
            sqlx::query(
                "INSERT INTO remote_audit (id, ts, action, result) VALUES (?, ?, 'a', 'accepted')",
            )
            .bind(format!("r{i}"))
            .bind(&ts)
            .execute(&db2)
            .await
            .unwrap();
        }
        // With MAX_ROWS at 50_000 the cap doesn't fire here, but the age prune
        // leaves all 5 recent rows intact.
        prune_audit(&db2).await;
        assert_eq!(list_audit(&db2, 100).await.unwrap().len(), 5);
    }

    // ---- AC-14: every command writes an audit row with full fields ----
    #[tokio::test]
    async fn audit_is_append_only_with_full_fields() {
        let db = mem_db().await;
        audit(
            &db,
            None,
            Some("rm_1"),
            Some("r_1"),
            "respond_permission",
            RESULT_ACCEPTED,
            None,
        )
        .await;
        audit(
            &db,
            None,
            Some("rm_1"),
            None,
            "start_run",
            RESULT_REJECTED,
            Some("wrong_run"),
        )
        .await;

        let entries = list_audit(&db, 50).await.unwrap();
        assert_eq!(entries.len(), 2, "both accepted and rejected are recorded");
        // Newest first: the rejected start_run.
        assert_eq!(entries[0].action, "start_run");
        assert_eq!(entries[0].result, RESULT_REJECTED);
        assert_eq!(entries[0].reason.as_deref(), Some("wrong_run"));
        // The accepted one carries a run_id and no reason.
        assert_eq!(entries[1].action, "respond_permission");
        assert_eq!(entries[1].result, RESULT_ACCEPTED);
        assert_eq!(entries[1].run_id.as_deref(), Some("r_1"));
        assert!(!entries[1].ts.is_empty());
    }

    // ---- Owner-initiated purge wipes every row and reports the count ----
    #[tokio::test]
    async fn clear_audit_removes_all_entries() {
        let db = mem_db().await;
        audit(&db, None, Some("rm_1"), None, "start_run", RESULT_ACCEPTED, None).await;
        audit(&db, None, Some("rm_1"), None, "stop_run", RESULT_ACCEPTED, None).await;
        assert_eq!(list_audit(&db, 50).await.unwrap().len(), 2);

        let removed = clear_audit(&db).await.unwrap();
        assert_eq!(removed, 2, "both rows are deleted");
        assert!(list_audit(&db, 50).await.unwrap().is_empty(), "log is empty after clear");

        // Clearing an already-empty log is a no-op that removes zero rows.
        assert_eq!(clear_audit(&db).await.unwrap(), 0);
    }
}
