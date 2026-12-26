//! Settings → Storage: measure what Devdy keeps on disk and run the cleanups the user picks
//! (logic and safety checks in `crate::storage_cleanup`).

use crate::db::Db;
use crate::storage_cleanup::{self, CleanTarget, StorageReport, Usage};
use tauri::{AppHandle, Manager, State};

fn app_data(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map_err(|_| "no_app_data_dir".to_string())
}

/// Sizes by group (slow on big worktrees; runs off the UI thread).
#[tauri::command]
pub async fn storage_scan(app: AppHandle, db: State<'_, Db>) -> Result<StorageReport, String> {
    storage_cleanup::scan(db.inner(), &app_data(&app)?).await
}

/// Run one cleanup; what was freed. Errors are short codes (`not_abandoned`,
/// `uncommitted_changes`, `unique_commits`, `cannot_verify`, `out_of_scope`…).
#[tauri::command]
pub async fn storage_clean(
    app: AppHandle,
    db: State<'_, Db>,
    target: CleanTarget,
) -> Result<Usage, String> {
    storage_cleanup::clean(db.inner(), &app_data(&app)?, target).await
}
