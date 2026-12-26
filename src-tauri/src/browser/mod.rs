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
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub const KEY_ENABLED: &str = "browser_enabled";
pub const KEY_CONSENT_DISMISSED: &str = "browser_consent_dismissed";
pub const KEY_TAB_ISOLATION: &str = "browser_tab_isolation";
pub const KEY_KEEP_ON_QUIT: &str = "browser_keep_on_quit";
pub const KEY_STEAL_FOCUS: &str = "browser_steal_focus";

/// Quit budget of the graceful close (tabs, `Browser.close`, signals). When it
/// runs out, the blocking fallback adds one `ps` read and
/// [`QUIT_FALLBACK_WAIT`] before SIGKILL: worst case ≈ 7.6 s in all (the
/// keep-on-quit choice is read from memory, not the DB).
const QUIT_BUDGET: Duration = Duration::from_secs(6);
const QUIT_FALLBACK_WAIT: Duration = Duration::from_millis(1500);

pub struct BrowserService {
    pub manager: manager::Manager,
    pub gateway: gateway::Gateway,
    pub db: Db,
    /// Last applied `browser_enabled`: 0 unknown, 1 off, 2 on.
    enabled: AtomicU8,
    /// Last applied `browser_keep_on_quit` (read at quit without the DB).
    keep_on_quit: AtomicBool,
}

static SERVICE: OnceLock<Arc<BrowserService>> = OnceLock::new();

/// Create the service (once, at startup). Binds nothing and launches nothing.
pub fn init(app: &tauri::AppHandle, app_data_dir: &Path, db: Db) {
    let manager = manager::Manager::start(
        app_data_dir.to_path_buf(),
        Some(db.clone()),
        Some(app.clone()),
    );
    let gateway = gateway::Gateway::new(manager.clone());
    let _ = SERVICE.set(Arc::new(BrowserService {
        manager,
        gateway,
        db: db.clone(),
        enabled: AtomicU8::new(0),
        keep_on_quit: AtomicBool::new(false),
    }));
    // Load the live settings (isolation, focus, enabled) from the DB.
    tauri::async_runtime::spawn(async move { reload_settings(&db).await });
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

/// What a browser setting change must do (pure, see [`on_setting_changed`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Effects {
    /// Re-assemble every run's MCP config on its next turn.
    pub release_warm: bool,
    pub revoke_all: bool,
    /// Close gateway sockets (they reconnect under the new isolation mode).
    pub close_sockets: bool,
    /// Start installing the tested `@playwright/mcp` (retrying a failure).
    pub install_tested: bool,
}

pub fn setting_effects(key: &str, value: &str, enabled: Option<bool>, isolation: bool) -> Effects {
    match key {
        KEY_ENABLED => {
            let on = value == "true";
            Effects {
                release_warm: enabled != Some(on),
                revoke_all: !on,
                install_tested: on && enabled != Some(on),
                ..Default::default()
            }
        }
        KEY_TAB_ISOLATION => {
            let changed = (value != "false") != isolation;
            Effects {
                release_warm: changed,
                close_sockets: changed,
                ..Default::default()
            }
        }
        _ => Effects::default(),
    }
}

/// Settings hook for every writer of a browser setting (`update_setting`,
/// device sync, backup import via [`reload_settings`]): updates the live
/// gateway config, re-assembles MCP configs when enabling/disabling or
/// switching isolation, revokes every token when disabled, closes open
/// sockets on an isolation switch and starts the tested playwright install
/// when enabled (so the next turn is rewritten).
pub fn on_setting_changed(key: &str, value: &str) {
    if key == KEY_KEEP_ON_QUIT {
        if let Some(svc) = service() {
            svc.keep_on_quit.store(value == "true", Ordering::SeqCst);
        }
        return;
    }
    if !matches!(key, KEY_ENABLED | KEY_TAB_ISOLATION | KEY_STEAL_FOCUS) {
        return;
    }
    let svc = service();
    let enabled = svc
        .as_ref()
        .and_then(|s| match s.enabled.load(Ordering::SeqCst) {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        });
    let isolation = svc.as_ref().is_none_or(|s| s.gateway.live.isolation());
    let fx = setting_effects(key, value, enabled, isolation);
    if let Some(svc) = &svc {
        match key {
            KEY_ENABLED => svc
                .enabled
                .store(if value == "true" { 2 } else { 1 }, Ordering::SeqCst),
            KEY_TAB_ISOLATION => {
                svc.gateway.live.set_isolation(value != "false");
            }
            KEY_STEAL_FOCUS => svc.gateway.live.set_steal_focus(value == "true"),
            _ => {}
        }
        if fx.revoke_all {
            svc.gateway.revoke_all();
        }
        if fx.close_sockets {
            svc.gateway.close_all();
        }
    }
    if fx.release_warm {
        crate::runs::warm::release_all();
    }
    if fx.install_tested {
        let state = crate::commands::mcp_packages::ensure_package(rewrite::TESTED_PW_MCP, true);
        tracing::info!(event = "browser_tested_pw_mcp", state = ?state);
    }
}

/// Re-apply the browser settings from the DB (startup, and after a device
/// sync or settings-backup import wrote them without `update_setting`).
pub async fn reload_settings(db: &Db) {
    for (key, default) in [
        (KEY_ENABLED, "false"),
        (KEY_TAB_ISOLATION, "true"),
        (KEY_STEAL_FOCUS, "false"),
        (KEY_KEEP_ON_QUIT, "false"),
    ] {
        let value = manager::get_setting(db, key)
            .await
            .unwrap_or_else(|| default.to_string());
        on_setting_changed(key, &value);
    }
}

/// Settings were imported in bulk (device sync, backup).
pub fn settings_imported() {
    let Some(svc) = service() else { return };
    tauri::async_runtime::spawn(async move { reload_settings(&svc.db).await });
}

/// App quit (before any kill path): graceful close — or, with
/// `browser_keep_on_quit`, leave Chrome running for re-adoption. Blocking,
/// bounded by [`QUIT_BUDGET`] + [`QUIT_FALLBACK_WAIT`].
pub fn shutdown_on_quit() {
    let Some(svc) = service() else { return };
    let keep = svc.keep_on_quit.load(Ordering::SeqCst);
    let m = svc.manager.clone();
    let done = tauri::async_runtime::block_on(async move {
        tokio::time::timeout(QUIT_BUDGET, m.quit(keep))
            .await
            .is_ok()
    });
    if !done && !keep {
        // Read after the timeout: a quit queued behind a launch only learns
        // the pid once Chrome is up (or from `ps` while it is coming up).
        if let Some(p) = svc.manager.pid_for_quit() {
            manager::terminate_blocking(p, QUIT_FALLBACK_WAIT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_effects_per_key() {
        // Enabling: re-assemble configs and install the tested version.
        let fx = setting_effects(KEY_ENABLED, "true", Some(false), true);
        assert_eq!(
            fx,
            Effects {
                release_warm: true,
                install_tested: true,
                ..Default::default()
            }
        );
        // Unchanged enable (bulk reload): nothing.
        assert_eq!(
            setting_effects(KEY_ENABLED, "true", Some(true), true),
            Effects::default()
        );
        // Disabling from any path revokes, even when already off.
        for prev in [None, Some(true), Some(false)] {
            assert!(setting_effects(KEY_ENABLED, "false", prev, true).revoke_all);
        }
        // Isolation switch closes sockets; same value does not.
        let fx = setting_effects(KEY_TAB_ISOLATION, "false", None, true);
        assert!(fx.close_sockets && fx.release_warm);
        assert_eq!(
            setting_effects(KEY_TAB_ISOLATION, "true", None, true),
            Effects::default()
        );
        assert!(setting_effects(KEY_TAB_ISOLATION, "true", None, false).close_sockets);
        // Focus is live: no reconnect, no config change.
        assert_eq!(
            setting_effects(KEY_STEAL_FOCUS, "true", None, true),
            Effects::default()
        );
        assert_eq!(
            setting_effects("theme", "dark", None, true),
            Effects::default()
        );
    }
}
