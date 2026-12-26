//! Desktop commands for power-loss recovery (see `runs::recovery`). Thin
//! wrappers over the `*_inner` functions, which Remote Control can expose as
//! Host actions later.

use tauri::{AppHandle, State};

use crate::conductor::ConductorState;
use crate::db::Db;
use crate::runs::recovery::{self, InterruptedRun, ResumeReport};
use crate::runs::RunRegistry;

/// Runs the previous app session left mid-turn (crash, power loss), newest first.
#[tauri::command]
pub async fn list_interrupted_runs(db: State<'_, Db>) -> Result<Vec<InterruptedRun>, String> {
    recovery::list_interrupted_runs_inner(db.inner()).await
}

/// Resume the given interrupted runs (a conductor brings its interrupted
/// workers) with a follow-up telling the engine to check its state first.
#[tauri::command]
pub async fn resume_interrupted_runs(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
    conductor: State<'_, ConductorState>,
    run_ids: Vec<String>,
) -> Result<ResumeReport, String> {
    recovery::resume_interrupted_runs_inner(
        &app,
        db.inner(),
        registry.inner(),
        conductor.inner(),
        &run_ids,
    )
    .await
}

/// Mark the given interrupted runs (and a conductor's interrupted workers)
/// cancelled. Returns the dismissed ids.
#[tauri::command]
pub async fn dismiss_interrupted_runs(
    app: AppHandle,
    db: State<'_, Db>,
    run_ids: Vec<String>,
) -> Result<Vec<String>, String> {
    let dismissed = recovery::dismiss_interrupted_runs_inner(db.inner(), &run_ids).await?;
    recovery::notify_changed(&app);
    Ok(dismissed)
}
