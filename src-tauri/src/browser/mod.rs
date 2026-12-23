//! Devdy Browser: one shared, persistent Chrome for every run's
//! `@playwright/mcp`, reached through a per-run authenticated CDP gateway.
//! Plan: `docs/devdy-browser-plan.md` (v2.3).

pub mod commands;
pub mod gateway;
pub mod manager;
pub mod ownership;
pub mod rewrite;
pub mod scope;

use crate::db::Db;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub const KEY_ENABLED: &str = "browser_enabled";
pub const KEY_CONSENT_DISMISSED: &str = "browser_consent_dismissed";
pub const KEY_TAB_ISOLATION: &str = "browser_tab_isolation";
pub const KEY_KEEP_ON_QUIT: &str = "browser_keep_on_quit";

pub struct BrowserService {
    pub manager: manager::Manager,
    pub gateway: gateway::Gateway,
    pub db: Db,
}

static SERVICE: OnceLock<Arc<BrowserService>> = OnceLock::new();

/// Create the service (once, at startup). Binds nothing and launches nothing.
pub fn init(app: &tauri::AppHandle, app_data_dir: &Path, db: Db) {
    let manager = manager::Manager::start(app_data_dir.to_path_buf(), Some(db.clone()), Some(app.clone()));
    let gateway = gateway::Gateway::new(manager.clone(), Some(db.clone()));
    let _ = SERVICE.set(Arc::new(BrowserService { manager, gateway, db }));
}

pub fn service() -> Option<Arc<BrowserService>> {
    SERVICE.get().cloned()
}

/// Per-machine consent: no rewrite until `browser_enabled=true`.
pub async fn browser_enabled(db: &Db) -> bool {
    manager::get_setting(db, KEY_ENABLED).await.as_deref() == Some("true")
}

/// The run's gateway endpoint when Devdy Browser is enabled (registers the
/// run's token; binds the gateway on first use, never launches Chrome).
pub async fn endpoint_for_run(db: &Db, run_id: &str) -> Option<rewrite::BrowserEndpoint> {
    if !browser_enabled(db).await {
        return None;
    }
    let svc = service()?;
    match svc.gateway.endpoint_for_run(run_id).await {
        Ok(ep) => Some(ep),
        Err(e) => {
            tracing::warn!(event = "browser_endpoint_failed", reason = %e);
            None
        }
    }
}

/// Runs were deleted: revoke their tokens and close their tabs.
pub fn on_runs_deleted(run_ids: Vec<String>) {
    let Some(svc) = service() else { return };
    if run_ids.is_empty() {
        return;
    }
    for r in &run_ids {
        svc.gateway.revoke_run(r);
    }
    tauri::async_runtime::spawn(async move {
        svc.manager.close_run_tabs(&run_ids).await;
    });
}

/// Settings hook (`update_setting`): enabling/disabling or switching the
/// isolation kill switch re-assembles every run's MCP config on its next turn;
/// disabling also revokes every token.
pub fn on_setting_changed(key: &str, value: &str) {
    if key != KEY_ENABLED && key != KEY_TAB_ISOLATION {
        return;
    }
    crate::runs::warm::release_all();
    if key == KEY_ENABLED && value != "true" {
        if let Some(svc) = service() {
            svc.gateway.revoke_all();
        }
    }
}

/// App quit (before any kill path): graceful close — or, with
/// `browser_keep_on_quit`, leave Chrome running for re-adoption. Blocking.
pub fn shutdown_on_quit() {
    let Some(svc) = service() else { return };
    let db = svc.db.clone();
    let keep = tauri::async_runtime::block_on(async move {
        manager::get_setting(&db, KEY_KEEP_ON_QUIT).await.as_deref() == Some("true")
    });
    let pid = svc.manager.pid();
    let m = svc.manager.clone();
    let done = tauri::async_runtime::block_on(async move {
        tokio::time::timeout(Duration::from_secs(20), m.quit(keep)).await.is_ok()
    });
    if !done && !keep {
        if let Some(p) = pid {
            manager::terminate_blocking(p);
        }
    }
}
