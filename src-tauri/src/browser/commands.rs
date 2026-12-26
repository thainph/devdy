//! Tauri commands of Devdy Browser (contract: `devdy-browser-contract.md`).

use super::manager::{detect_executables, BrowserExecutable, BrowserStatus};
use super::rewrite::{evaluate, Evaluation, SkipReason, TESTED_PW_MCP};
use super::{
    browser_enabled, manager::get_setting, service, BrowserService, KEY_CONSENT_DISMISSED,
};
use crate::commands::mcp_packages::{ensure_package, PackageState};
use crate::db::Db;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::State;

fn svc() -> Result<Arc<BrowserService>, String> {
    service().ok_or_else(|| "Devdy Browser not initialized".to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserMcpServerStatus {
    pub server_id: String,
    pub name: String,
    /// `rewritten` | `skipped` | `not-playwright`
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Display status of one stdio server under the rewrite rules. A rewritable
/// server only reads "rewritten" once the tested `@playwright/mcp` is installed
/// — until then the next turn still launches the user's own config.
pub fn server_status(
    server_id: &str,
    name: &str,
    command: &str,
    args: &[String],
    env_names: &[String],
    enabled: bool,
    tested: PackageState,
) -> BrowserMcpServerStatus {
    let (status, reason) = match evaluate(command, args, env_names) {
        Evaluation::NotPlaywright => ("not-playwright", None),
        Evaluation::Skipped(r) => ("skipped", Some(r.message())),
        Evaluation::Rewritable { .. } if !enabled => {
            ("skipped", Some("Devdy Browser is off".to_string()))
        }
        Evaluation::Rewritable { .. } => match tested {
            PackageState::Installed => ("rewritten", None),
            PackageState::Failed => ("skipped", Some(SkipReason::InstallFailed.message())),
            PackageState::Installing | PackageState::Unavailable => {
                ("skipped", Some(SkipReason::NotInstalled.message()))
            }
        },
    };
    BrowserMcpServerStatus {
        server_id: server_id.to_string(),
        name: name.to_string(),
        status: status.to_string(),
        reason,
    }
}

/// Whether the consent banner applies: an enabled playwright server, Devdy
/// Browser off and not dismissed on this machine.
pub fn consent_needed_from(
    has_playwright: bool,
    enabled: Option<&str>,
    dismissed: Option<&str>,
) -> bool {
    has_playwright && enabled != Some("true") && dismissed != Some("true")
}

#[tauri::command]
pub async fn browser_status() -> Result<BrowserStatus, String> {
    Ok(svc()?.manager.status())
}

/// Ensure running and bring it to front (explicit user action).
#[tauri::command]
pub async fn browser_open() -> Result<(), String> {
    let s = svc()?;
    s.manager.ensure().await?;
    s.manager.activate(None).await
}

#[tauri::command]
pub async fn browser_restart(headless: Option<bool>) -> Result<(), String> {
    svc()?.manager.restart(headless).await
}

#[tauri::command]
pub async fn browser_stop() -> Result<(), String> {
    svc()?.manager.stop().await
}

#[tauri::command]
pub async fn browser_reset_profile() -> Result<(), String> {
    svc()?.manager.reset_profile().await
}

#[tauri::command]
pub async fn browser_detect_executables() -> Result<Vec<BrowserExecutable>, String> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    Ok(
        tokio::task::spawn_blocking(move || detect_executables(Path::new("/"), &home))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
pub async fn browser_set_executable(path: String) -> Result<(), String> {
    svc()?.manager.set_executable(path).await
}

#[tauri::command]
pub async fn browser_close_restored_tabs() -> Result<(), String> {
    svc()?.manager.close_restored_tabs().await;
    Ok(())
}

#[tauri::command]
pub async fn browser_run_tabs(run_id: String) -> Result<usize, String> {
    let s = svc()?;
    let n = s
        .manager
        .shared
        .ownership
        .lock()
        .map(|o| o.tabs_of(&run_id).len())
        .unwrap_or(0);
    Ok(n)
}

/// Activate the run's most recently used tab (explicit user action).
#[tauri::command]
pub async fn browser_show_run_tabs(run_id: String) -> Result<(), String> {
    let s = svc()?;
    let target = s
        .manager
        .shared
        .ownership
        .lock()
        .ok()
        .and_then(|o| o.tabs_of(&run_id).into_iter().next());
    let Some(target) = target else {
        return Err("This session has no browser tabs".into());
    };
    s.manager.activate(Some(target)).await
}

#[tauri::command]
pub async fn browser_mcp_status(
    db: State<'_, Db>,
    project_id: Option<String>,
) -> Result<Vec<BrowserMcpServerStatus>, String> {
    let enabled = browser_enabled(db.inner()).await;
    let servers =
        crate::commands::mcp::enabled_stdio_servers(db.inner(), project_id.as_deref()).await;
    // Asking for the status also starts the tested version's install, so the
    // badge and the next turn converge without waiting for a run to need it.
    let mut tested = None;
    Ok(servers
        .iter()
        .map(|s| {
            let command = s.command.as_deref().unwrap_or_default();
            let state = if enabled
                && matches!(
                    evaluate(command, &s.args, &s.env_keys),
                    Evaluation::Rewritable { .. }
                ) {
                *tested.get_or_insert_with(|| ensure_package(TESTED_PW_MCP, false))
            } else {
                PackageState::Unavailable
            };
            server_status(
                &s.id,
                &s.name,
                command,
                &s.args,
                &s.env_keys,
                enabled,
                state,
            )
        })
        .collect())
}

#[tauri::command]
pub async fn browser_consent_needed(db: State<'_, Db>, project_id: String) -> Result<bool, String> {
    let servers = crate::commands::mcp::enabled_stdio_servers(db.inner(), Some(&project_id)).await;
    let has_pw = servers
        .iter()
        .any(|s| super::rewrite::is_playwright(s.command.as_deref().unwrap_or_default(), &s.args));
    let enabled = get_setting(db.inner(), super::KEY_ENABLED).await;
    let dismissed = get_setting(db.inner(), KEY_CONSENT_DISMISSED).await;
    Ok(consent_needed_from(
        has_pw,
        enabled.as_deref(),
        dismissed.as_deref(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn server_status_for_display() {
        let ok = PackageState::Installed;
        let r = server_status(
            "1",
            "pw",
            "npx",
            &s(&["@playwright/mcp@latest"]),
            &[],
            true,
            ok,
        );
        assert_eq!((r.status.as_str(), r.reason.is_none()), ("rewritten", true));
        let r = server_status(
            "1",
            "pw",
            "npx",
            &s(&["@playwright/mcp@latest"]),
            &[],
            false,
            ok,
        );
        assert_eq!(r.status, "skipped");
        assert_eq!(r.reason.as_deref(), Some("Devdy Browser is off"));
        let r = server_status(
            "1",
            "pw",
            "npx",
            &s(&["@playwright/mcp", "--config", "c.json"]),
            &[],
            true,
            ok,
        );
        assert_eq!(r.reason.as_deref(), Some("unsupported argument --config"));
        let r = server_status("2", "x", "npx", &s(&["slack-mcp"]), &[], true, ok);
        assert_eq!(r.status, "not-playwright");
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["serverId"], "2");
        assert!(v.get("reason").is_none());
    }

    #[test]
    fn rewritten_only_once_the_tested_version_is_installed() {
        let args = s(&["@playwright/mcp@latest"]);
        for (state, reason) in [
            (
                PackageState::Installing,
                "tested @playwright/mcp is being installed",
            ),
            (
                PackageState::Unavailable,
                "tested @playwright/mcp is being installed",
            ),
            (
                PackageState::Failed,
                "tested @playwright/mcp could not be installed",
            ),
        ] {
            let r = server_status("1", "pw", "npx", &args, &[], true, state);
            assert_eq!(
                (r.status.as_str(), r.reason.as_deref()),
                ("skipped", Some(reason))
            );
        }
    }

    #[test]
    fn consent_rules() {
        assert!(consent_needed_from(true, None, None));
        assert!(consent_needed_from(true, Some("false"), Some("false")));
        assert!(!consent_needed_from(false, None, None));
        assert!(!consent_needed_from(true, Some("true"), None));
        assert!(!consent_needed_from(true, None, Some("true")));
    }
}
