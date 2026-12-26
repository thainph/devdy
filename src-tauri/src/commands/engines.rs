//! Tauri commands surfacing Engine Manager state and actions to the UI.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::engines::{self, Engine, EngineStatus, STATUS_EVENT};

/// How long an uninstall waits for released warm sidecars to exit.
const UNINSTALL_WAIT: Duration = Duration::from_secs(5);

// ------------------------------------------------------------ disk usage --

/// Per-engine storage breakdown for the Settings → Engines panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineUsageEntry {
    pub engine: Engine,
    /// Bytes used by the pinned version (in-use = pinned or leased).
    pub current_bytes: u64,
    /// Bytes used by older versions GC can reclaim.
    pub old_bytes: u64,
}

/// Aggregate disk usage for the whole engines store.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineDiskUsage {
    pub total_bytes: u64,
    pub reclaimable_bytes: u64,
    pub engines: Vec<EngineUsageEntry>,
}

// ---------------------------------------------------------------- commands --

/// Returns a snapshot of every engine's state.
#[tauri::command]
pub async fn engines_status() -> Vec<EngineStatus> {
    Engine::ALL.into_iter().map(engines::status).collect()
}

/// Returns disk-usage breakdown for `~/.devdy/engines`.
#[tauri::command]
pub async fn engines_disk_usage() -> Result<EngineDiskUsage, serde_json::Value> {
    let usages = tokio::task::spawn_blocking(engines::disk_usage)
        .await
        .map_err(|e| serde_json::json!({"code":"internal","message":e.to_string()}))?
        .map_err(|e| engine_error_json(&e))?;
    let entries: Vec<EngineUsageEntry> = usages
        .iter()
        .map(|u| EngineUsageEntry {
            engine: u.engine,
            current_bytes: u.in_use_bytes,
            old_bytes: u.old_bytes,
        })
        .collect();
    let total: u64 = entries.iter().map(|e| e.current_bytes + e.old_bytes).sum();
    let reclaimable: u64 = entries.iter().map(|e| e.old_bytes).sum();
    Ok(EngineDiskUsage {
        total_bytes: total,
        reclaimable_bytes: reclaimable,
        engines: entries,
    })
}

/// Runs GC: removes engine versions no longer leased and older than 14 days.
/// When `force` is true, skips the age check but still respects live leases.
#[tauri::command]
pub async fn engines_gc(force: bool) -> Result<(), serde_json::Value> {
    tokio::task::spawn_blocking(move || engines::gc_all(force))
        .await
        .map_err(|e| serde_json::json!({"code":"internal","message":e.to_string()}))?
        .map(|_| ())
        .map_err(|e| engine_error_json(&e))
}

/// Installs the pinned version of `engine` and resolves when it is done.
/// Joins the install already running for it (another click, the background
/// updater) instead of starting a second one. Progress: `engine://progress`;
/// the end, whatever the outcome: `engine://status`.
#[tauri::command]
pub async fn engines_install(engine: Engine, app: AppHandle) -> Result<(), serde_json::Value> {
    engines::jobs::install(&app, engine)
        .await
        .map(|_| ())
        .map_err(|e| engine_error_json(&e))
}

/// Cancels the running install of `engine`, whoever started it. No-op if none.
#[tauri::command]
pub async fn engines_cancel_install(engine: Engine) -> Result<(), serde_json::Value> {
    engines::jobs::cancel(engine);
    Ok(())
}

/// Removes the installed version of `engine` from disk. Only valid for Codex
/// (claude and node are required). Idle warm sidecars on it are let go first;
/// refuses while a live lease remains (a running session) or an install / GC
/// holds the engine lock.
#[tauri::command]
pub async fn engines_uninstall(engine: Engine, app: AppHandle) -> Result<(), serde_json::Value> {
    if engine != Engine::Codex {
        return Err(engine_error_json(&engines::EngineError::Io {
            engine,
            reason: format!("{engine} is required and cannot be uninstalled"),
        }));
    }
    let root = engines::engines_root().map_err(|e| engine_error_json(&e))?;
    let version = engines::manifest::spec(engine).version.clone();
    let dir = engines::version_dir_in(&root, engine, &version);
    if crate::runs::warm::release_using(&dir) > 0 {
        // Their drains drop the leases once the processes have exited.
        let deadline = tokio::time::Instant::now() + UNINSTALL_WAIT;
        while engines::lease::is_leased(&dir) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let result = tokio::task::spawn_blocking(move || {
        engines::lease::remove_version_in(&root, engine, &version)
    })
    .await
    .unwrap_or_else(|e| {
        Err(engines::EngineError::Io {
            engine,
            reason: format!("uninstall task: {e}"),
        })
    });
    if let Err(e) = app.emit(STATUS_EVENT, &engines::status(engine)) {
        tracing::debug!(error = %e, "engine status event emit failed");
    }
    result.map(|_| ()).map_err(|e| engine_error_json(&e))
}

/// Opens `~/.devdy/engines` in Finder.
#[tauri::command]
pub async fn engines_open_dir() -> Result<(), String> {
    let root = engines::engines_root().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&root)
            .spawn()
            .map_err(|e| format!("Failed to open engines dir: {e}"))?;
    }
    Ok(())
}

// ----------------------------------------------------------------- helpers --

fn engine_error_json(e: &engines::EngineError) -> serde_json::Value {
    serde_json::json!({
        "code": e.code(),
        "engine": e.engine(),
        "message": e.to_string(),
    })
}
