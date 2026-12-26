//! Delivery Radar data shared with the built-in `devdy` MCP server.
//!
//! The radar window keeps its boards and settings in its own localStorage; the
//! MCP server (`sidecar-mcp/lib/radar-store.mjs`) only sees the SQLite store and
//! holds no GitHub credentials. So every fetched board is also saved as the
//! project's snapshot (`radar_snapshots`), the radar settings are mirrored to
//! `settings.radar_settings`, and an MCP refresh asks the broker, which fetches
//! here with the project's accounts (`runs::broker::radar`).

use futures_util::StreamExt;

use crate::commands::github::{load_milestone_board, MilestoneBoard};
use crate::db::Db;

/// `settings` key holding the radar settings JSON
/// (`{ thresholds: {dueSoonDays, staleDays}, stages: {status: stage}, testers: [login],
/// hidden: [login], hideUnassigned: bool }`).
pub const SETTINGS_KEY: &str = "radar_settings";

/// Same cap as the radar window: projects fetched from GitHub at once.
const CONCURRENCY: usize = 3;

/// Fetch a project's board and keep it as its radar snapshot. A failed save is
/// logged only: the caller still gets the board.
pub async fn fetch_and_save(db: &Db, project_id: &str) -> Result<MilestoneBoard, String> {
    let board = load_milestone_board(db, project_id).await?;
    if let Err(e) = save_snapshot(db, project_id, &board).await {
        tracing::warn!("radar: could not save the snapshot of {project_id}: {e}");
    }
    Ok(board)
}

async fn save_snapshot(db: &Db, project_id: &str, board: &MilestoneBoard) -> Result<(), String> {
    let json = serde_json::to_string(board).map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO radar_snapshots (project_id, board, saved_at) VALUES (?, ?, ?) \
         ON CONFLICT(project_id) DO UPDATE SET board = excluded.board, saved_at = excluded.saved_at",
    )
    .bind(project_id)
    .bind(json)
    .bind(chrono::Utc::now().timestamp_millis())
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Projects the radar covers: those with at least one GitHub repo.
pub async fn radar_project_ids(db: &Db) -> Result<Vec<String>, String> {
    sqlx::query_scalar(
        "SELECT DISTINCT project_id FROM repos \
         WHERE COALESCE(NULLIF(provider, ''), 'github') = 'github' \
           AND COALESCE(github_owner, '') <> '' AND COALESCE(github_repo, '') <> ''",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())
}

/// Refetch the given projects (CONCURRENCY at a time). Returns the error of
/// each project that failed, keyed by id; the rest have a fresh snapshot.
pub async fn refresh_projects(db: &Db, project_ids: Vec<String>) -> Vec<(String, String)> {
    futures_util::stream::iter(project_ids)
        .map(|id| async move {
            let res = fetch_and_save(db, &id).await;
            res.err().map(|e| (id, e))
        })
        .buffer_unordered(CONCURRENCY)
        .filter_map(|e| async move { e })
        .collect()
        .await
}

/// Mirror the radar window's settings so the MCP server classifies like it.
#[tauri::command]
pub async fn set_radar_settings(
    db: tauri::State<'_, Db>,
    settings: serde_json::Value,
) -> Result<(), String> {
    save_settings(db.inner(), &settings).await
}

/// Store the radar settings (`set_radar_settings`, and a Remote Control
/// Controller's edit).
pub async fn save_settings(db: &Db, settings: &serde_json::Value) -> Result<(), String> {
    if !settings.is_object() {
        return Err("radar settings must be an object".into());
    }
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES (?, ?) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )
    .bind(SETTINGS_KEY)
    .bind(settings.to_string())
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// The saved radar settings (null before any were saved): a window opening
/// takes them over its own copy, so an edit made elsewhere sticks.
#[tauri::command]
pub async fn get_radar_settings(db: tauri::State<'_, Db>) -> Result<serde_json::Value, String> {
    let row: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(SETTINGS_KEY)
        .fetch_optional(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    Ok(row
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or(serde_json::Value::Null))
}

/// A saved board, as the radar store keeps it (`board` is the camelCase
/// `MilestoneBoard` JSON, `saved_at` epoch ms).
#[derive(Debug, serde::Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RadarSnapshot {
    pub project_id: String,
    pub board: serde_json::Value,
    pub saved_at: i64,
}

/// The saved boards of `project_ids` (missing / corrupt ones are skipped).
pub async fn load_snapshots(db: &Db, project_ids: &[String]) -> Result<Vec<RadarSnapshot>, String> {
    if project_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; project_ids.len()].join(", ");
    let sql = format!(
        "SELECT project_id, board, saved_at FROM radar_snapshots WHERE project_id IN ({placeholders})"
    );
    let mut q = sqlx::query_as::<_, (String, String, i64)>(&sql);
    for id in project_ids {
        q = q.bind(id);
    }
    let rows = q.fetch_all(db).await.map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(|(project_id, board, saved_at)| {
            let board = serde_json::from_str(&board).ok()?;
            Some(RadarSnapshot {
                project_id,
                board,
                saved_at,
            })
        })
        .collect())
}

/// Saved boards for windows whose own cache is empty or older (e.g. the Work
/// Dashboard in the main window, or boards refreshed by an MCP tool).
#[tauri::command]
pub async fn list_radar_snapshots(
    db: tauri::State<'_, Db>,
    project_ids: Vec<String>,
) -> Result<Vec<RadarSnapshot>, String> {
    load_snapshots(db.inner(), &project_ids).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slack_threads::tests::memory_db;

    #[tokio::test]
    async fn load_snapshots_returns_saved_boards_only() {
        let db = memory_db().await;
        for (id, board, at) in [
            ("p1", r#"{"milestones":[],"boardLinked":true}"#, 5),
            ("p2", "not json", 6),
        ] {
            sqlx::query(
                "INSERT INTO radar_snapshots (project_id, board, saved_at) VALUES (?, ?, ?)",
            )
            .bind(id)
            .bind(board)
            .bind(at)
            .execute(&db)
            .await
            .unwrap();
        }
        let ids: Vec<String> = ["p1", "p2", "nope"].iter().map(|s| s.to_string()).collect();
        let snaps = load_snapshots(&db, &ids).await.unwrap();
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].project_id, "p1");
        assert_eq!(snaps[0].saved_at, 5);
        assert_eq!(snaps[0].board["boardLinked"], true);
        assert!(load_snapshots(&db, &[]).await.unwrap().is_empty());
    }
}
