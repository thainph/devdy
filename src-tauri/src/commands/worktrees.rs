//! Tauri commands for per-task worktrees (logic in `crate::worktrees`).

use tauri::State;

use crate::db::Db;
use crate::worktrees::{self, Worktree};

#[tauri::command]
pub async fn worktrees_list(
    db: State<'_, Db>,
    project_id: String,
) -> Result<Vec<Worktree>, String> {
    worktrees::list(db.inner(), &project_id).await
}

/// Delete a worktree's checkout (uncommitted work in it is lost), optionally its branch too.
#[tauri::command]
pub async fn worktree_remove(
    db: State<'_, Db>,
    id: String,
    delete_branch: bool,
) -> Result<(), String> {
    worktrees::remove(db.inner(), &id, delete_branch).await
}
