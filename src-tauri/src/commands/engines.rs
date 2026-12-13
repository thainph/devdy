//! Tauri commands surfacing Engine Manager state and actions to the UI.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tokio_util::sync::CancellationToken;

use crate::engines::{self, Engine, EngineStatus, PROGRESS_EVENT};

// ------------------------------------------------------------------ state --

/// Per-engine cancellation tokens for in-progress installs.
#[derive(Default)]
pub struct EngineInstallState {
    tokens: Mutex<HashMap<String, CancellationToken>>,
}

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
    let usages = engines::disk_usage().map_err(|e| engine_error_json(&e))?;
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
    Ok(EngineDiskUsage { total_bytes: total, reclaimable_bytes: reclaimable, engines: entries })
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

/// Starts installing the pinned version of `engine`. Progress is reported via
/// the `engine://progress` Tauri event. Runs in a background task; returns
/// immediately (the UI tracks progress via events, then re-calls `engines_status`).
#[tauri::command]
pub async fn engines_install(
    engine: Engine,
    app: AppHandle,
    state: State<'_, EngineInstallState>,
) -> Result<(), serde_json::Value> {
    let token = CancellationToken::new();
    {
        let mut tokens = state.tokens.lock().unwrap();
        tokens.insert(engine.as_str().to_string(), token.clone());
    }
    let result = engines::install::install(engine, token, move |progress| {
        let _ = app.emit(PROGRESS_EVENT, &progress);
    })
    .await;
    {
        let mut tokens = state.tokens.lock().unwrap();
        tokens.remove(engine.as_str());
    }
    result.map(|_| ()).map_err(|e| engine_error_json(&e))
}

/// Cancels an in-progress install of `engine`. No-op if not installing.
#[tauri::command]
pub async fn engines_cancel_install(
    engine: Engine,
    state: State<'_, EngineInstallState>,
) -> Result<(), serde_json::Value> {
    let token = {
        let tokens = state.tokens.lock().unwrap();
        tokens.get(engine.as_str()).cloned()
    };
    if let Some(t) = token {
        t.cancel();
    }
    Ok(())
}

/// Removes the installed version of `engine` from disk. Only valid for Codex
/// (claude and node are required). Refuses if a live lease is held.
#[tauri::command]
pub async fn engines_uninstall(engine: Engine) -> Result<(), serde_json::Value> {
    if engine != Engine::Codex {
        return Err(engine_error_json(&engines::EngineError::Io {
            engine,
            reason: format!("{engine} is required and cannot be uninstalled"),
        }));
    }
    let root = engines::engines_root().map_err(|e| engine_error_json(&e))?;
    let required_ver = engines::manifest::spec(engine).version.clone();
    let ver_dir = engines::version_dir_in(&root, engine, &required_ver);
    if ver_dir.exists() {
        if engines::lease::is_leased(&ver_dir) {
            return Err(engine_error_json(&engines::EngineError::Io {
                engine,
                reason: "engine is currently in use by a running session".to_string(),
            }));
        }
        std::fs::remove_dir_all(&ver_dir).map_err(|e| {
            engine_error_json(&engines::EngineError::Io { engine, reason: e.to_string() })
        })?;
    }
    Ok(())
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
