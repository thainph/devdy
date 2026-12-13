//! Tauri commands that surface Engine Manager state and actions to the UI.
//!
//! This module is a thin adapter layer. When U2 (install) and U3 (lease/GC)
//! land, replace the TODO stubs here by calling the real functions they expose.
//! Do NOT put install / GC logic directly in this file.

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::engines::{self, Engine, EngineStatus};

// ------------------------------------------------------------------ state --

/// Global install cancellation signals. U2 will replace this with a real
/// channel (or token) in `engines::install`.
/// For now we just track that a cancel was requested.
#[derive(Default)]
pub struct EngineInstallState {
    // TODO(U2): replace with per-engine CancellationToken
    #[allow(dead_code)]
    cancelled: std::sync::Mutex<std::collections::HashSet<String>>,
}

// ------------------------------------------------------------ disk usage --

/// Per-engine storage breakdown for the Settings → Engines panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineUsageEntry {
    pub engine: Engine,
    /// Bytes used by the version currently pinned by this build's manifest.
    pub current_bytes: u64,
    /// Bytes used by older versions that are eligible for GC.
    pub old_bytes: u64,
}

/// Aggregate disk usage for the whole engines store.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineDiskUsage {
    /// Sum of all `current_bytes + old_bytes` across engines.
    pub total_bytes: u64,
    /// Bytes that GC can recover (sum of `old_bytes`).
    pub reclaimable_bytes: u64,
    pub engines: Vec<EngineUsageEntry>,
}

// ---------------------------------------------------------------- commands --

/// Returns a snapshot of every engine's state. Called on mount and after
/// install/GC operations.
#[tauri::command]
pub async fn engines_status() -> Vec<EngineStatus> {
    Engine::ALL
        .into_iter()
        .map(engines::status)
        .collect()
}

/// Returns disk-usage breakdown for `~/.devdy/engines`.
/// TODO(U3): replace body with `engines::gc::disk_usage()` once U3 lands.
#[tauri::command]
pub async fn engines_disk_usage() -> Result<EngineDiskUsage, serde_json::Value> {
    adapter_disk_usage()
}

fn adapter_disk_usage() -> Result<EngineDiskUsage, serde_json::Value> {
    // TODO(U3): call `engines::gc::disk_usage()` — expected signature:
    //   pub async fn disk_usage() -> Result<EngineDiskUsage, EngineError>
    // For now, walk the directory ourselves for a best-effort count.
    use std::fs;
    let root = match engines::engines_root() {
        Ok(r) => r,
        Err(e) => return Err(engine_error_json(&e)),
    };
    let mut entries: Vec<EngineUsageEntry> = Vec::new();
    let mut total = 0u64;
    let mut reclaimable = 0u64;

    for engine in Engine::ALL {
        let required_ver = engines::manifest::spec(engine).version.clone();
        let engine_dir = root.join(engine.as_str());
        let (current, old) = walk_engine_dir(&engine_dir, &required_ver);
        total += current + old;
        reclaimable += old;
        entries.push(EngineUsageEntry { engine, current_bytes: current, old_bytes: old });
    }

    Ok(EngineDiskUsage { total_bytes: total, reclaimable_bytes: reclaimable, engines: entries })
}

fn walk_engine_dir(engine_dir: &std::path::Path, required_ver: &str) -> (u64, u64) {
    let mut current = 0u64;
    let mut old = 0u64;
    let Ok(iter) = std::fs::read_dir(engine_dir) else { return (0, 0) };
    for entry in iter.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') { continue; }
        let size = dir_size(&entry.path());
        if name == required_ver { current += size } else { old += size }
    }
    (current, old)
}

fn dir_size(path: &std::path::Path) -> u64 {
    let Ok(iter) = std::fs::read_dir(path) else { return 0 };
    iter.flatten().map(|e| {
        let p = e.path();
        if p.is_dir() { dir_size(&p) } else { e.metadata().map(|m| m.len()).unwrap_or(0) }
    }).sum()
}

/// Runs GC: removes engine versions that are no longer leased and older than
/// 14 days. When `force` is true, skips the age check (but still respects
/// live leases).
/// TODO(U3): replace body with `engines::gc::gc_all(force)` once U3 lands.
#[tauri::command]
pub async fn engines_gc(force: bool) -> Result<(), serde_json::Value> {
    adapter_gc(force)
}

fn adapter_gc(_force: bool) -> Result<(), serde_json::Value> {
    // TODO(U3): call `engines::gc::gc_all(force)` — expected signature:
    //   pub async fn gc_all(force: bool) -> Result<(), EngineError>
    // Until U3 lands this is a no-op; the UI still sends the request.
    Ok(())
}

/// Starts installing the pinned version of `engine`. Progress is reported via
/// the `engine://progress` Tauri event. Returns immediately after starting the
/// background task.
/// TODO(U2): replace body with `engines::install::install(engine, cb)` once
/// U2 lands. Expected signature:
///   pub async fn install(engine: Engine, progress: impl Fn(InstallProgress) + Send + 'static) -> Result<(), EngineError>
#[tauri::command]
pub async fn engines_install(
    engine: Engine,
    app: AppHandle,
    _state: State<'_, EngineInstallState>,
) -> Result<(), serde_json::Value> {
    adapter_install(engine, app).await
}

async fn adapter_install(engine: Engine, app: AppHandle) -> Result<(), serde_json::Value> {
    use crate::engines::{EngineError, PROGRESS_EVENT};
    use tauri::Emitter;
    // TODO(U2): replace this stub with a real install call.
    // The real install should:
    //   1. flock `<engine>/.lock`
    //   2. download to `.tmp-<rand>`, verify hash, extract, codesign, --version check
    //   3. emit InstallProgress events via PROGRESS_EVENT
    //   4. rename .tmp-* to `<version>/`
    //
    // For now, return an error so the UI shows "install failed" rather than
    // silently succeeding with nothing installed.
    let err = EngineError::Io {
        engine,
        reason: "install not yet available (waiting for U2)".to_string(),
    };
    let _ = app.emit(PROGRESS_EVENT, serde_json::json!({
        "engine": engine,
        "version": crate::engines::manifest::spec(engine).version,
        "phase": "downloading",
        "downloadedBytes": 0,
        "totalBytes": null,
    }));
    Err(engine_error_json(&err))
}

/// Cancels an in-progress install of `engine`.
/// TODO(U2): replace body with `engines::install::cancel(engine)` once U2 lands.
#[tauri::command]
pub async fn engines_cancel_install(
    engine: Engine,
    _state: State<'_, EngineInstallState>,
) -> Result<(), serde_json::Value> {
    // TODO(U2): call the cancellation token / channel exposed by install.rs
    // Expected API: `engines::install::cancel(engine)`
    let err = crate::engines::EngineError::Cancelled { engine };
    Err(engine_error_json(&err))
}

/// Removes the installed version of `engine` from disk. Only valid for Codex
/// (claude and node are required). Returns an error if called for a required engine.
/// TODO(U2/U3): replace body with real uninstall once U2/U3 land.
#[tauri::command]
pub async fn engines_uninstall(engine: Engine) -> Result<(), serde_json::Value> {
    if engine != Engine::Codex {
        let err = crate::engines::EngineError::Io {
            engine,
            reason: format!("{engine} is required and cannot be uninstalled"),
        };
        return Err(engine_error_json(&err));
    }
    // TODO(U3): revoke any active lease before deleting, then remove the version dir.
    // For now, attempt a best-effort directory removal.
    adapter_uninstall(engine)
}

fn adapter_uninstall(engine: Engine) -> Result<(), serde_json::Value> {
    let root = engines::engines_root().map_err(|e| engine_error_json(&e))?;
    let required_ver = engines::manifest::spec(engine).version.clone();
    let ver_dir = root.join(engine.as_str()).join(&required_ver);
    if ver_dir.exists() {
        std::fs::remove_dir_all(&ver_dir).map_err(|e| engine_error_json(&engines::EngineError::Io {
            engine,
            reason: e.to_string(),
        }))?;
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
