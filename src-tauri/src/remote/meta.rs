//! Per-run selection shared between the desktop composer and a remote
//! controller: the permission mode (a composer selection) and the model pin
//! (run state). Engine, account and the unpinned model follow Settings.
//!
//! Both surfaces write through [`apply_run_meta`] / [`publish_model_pin`],
//! which:
//!   1. merge the permission mode into the in-memory [`RunMetaStore`] (so a
//!      freshly pairing controller can be handed the current snapshot),
//!   2. emit `run:meta:<run_id>` to the desktop webview (so the OTHER surface's
//!      change reflects in the composer), and
//!   3. publish [`RemoteRunEvent::Meta`] onto the [`RemoteBus`] (so the
//!      forwarder seals it to the controller).
//!
//! The result is lock-step, bidirectional, realtime sync: whoever changes a
//! selector, both composers converge on the same values.

use crate::db::Db;
use crate::remote::bus::{RemoteBus, RemoteRunEvent};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};

/// A run's selector state as pushed to the surfaces. Fields are `Option` so a
/// partial update (e.g. only the permission mode changed) never clobbers the
/// others with a blank. `model_pin` is `Some("")` when the run is unpinned.
/// `permission_mode` is `Some("")` when the per-run override was explicitly
/// cleared (follow Settings).
#[derive(Debug, Clone, Default, Serialize)]
pub struct RunMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<String>,
    /// The model the run's next spawn uses (pin, else Settings).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_pin: Option<String>,
    /// Settings' `default_engine` (feature `pre_start_engine`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_engine: Option<String>,
    /// Settings model for the run's engine (feature `pre_start_engine`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Tools allowed for the run's project (same source as desktop `allowedTools`).
    /// Read-only on the web.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_tools: Option<Vec<String>>,
}

/// Tauri-managed store of the latest permission-mode selection per run id.
#[derive(Default)]
pub struct RunMetaStore {
    inner: Mutex<HashMap<String, String>>,
}

impl RunMetaStore {
    /// The permission mode last selected for `run_id`, if any surface published one.
    pub fn permission_mode(&self, run_id: &str) -> Option<String> {
        self.inner.lock().ok()?.get(run_id).cloned()
    }

    /// Record a permission-mode selection and return the resulting stored value.
    ///
    /// - `Some("")` explicitly clears the per-run override (follow Settings);
    ///   returns `Some("")` so callers can signal the clear to both surfaces.
    /// - Non-blank stores the mode and returns it.
    /// - `None` or whitespace-only: no change ("no opinion"); returns the last
    ///   stored value.
    pub fn merge(&self, run_id: &str, permission_mode: Option<String>) -> Option<String> {
        // A poisoned lock means some other thread panicked mid-merge. The map
        // holds plain composer selections with no cross-entry invariant, so the
        // worst case is one stale field — far better than taking the whole app
        // down over a UI selector.
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if permission_mode.as_deref() == Some("") {
            guard.remove(run_id);
            return Some(String::new()); // signal "cleared" to callers
        }
        if let Some(v) = permission_mode.filter(|s| !s.trim().is_empty()) {
            guard.insert(run_id.to_string(), v);
        }
        guard.get(run_id).cloned()
    }
}

/// Emit `meta` to the desktop (`run:meta:<run_id>`) and the controller bus.
fn fan_out(app: &AppHandle, bus: &RemoteBus, run_id: &str, meta: &RunMeta) {
    // Reflect on the desktop composer (the origin ignores its own echo).
    let _ = app.emit(&format!("run:meta:{run_id}"), meta);
    // Reflect on the controller (no-op when no forwarder is subscribed).
    bus.publish(RemoteRunEvent::Meta {
        run_id: run_id.to_string(),
        engine: meta.engine.clone(),
        model: meta.model.clone(),
        permission_mode: meta.permission_mode.clone(),
        model_pin: meta.model_pin.clone(),
        default_engine: meta.default_engine.clone(),
        default_model: meta.default_model.clone(),
        allowed_tools: meta.allowed_tools.clone(),
    });
}

/// Merge a permission-mode selection and fan it out to BOTH surfaces (desktop
/// event + controller bus). Called by the desktop command below and by the
/// remote `start_run` / `set_run_meta` handlers.
pub fn apply_run_meta(
    app: &AppHandle,
    store: &RunMetaStore,
    bus: &RemoteBus,
    run_id: &str,
    permission_mode: Option<String>,
) -> RunMeta {
    let meta = permission_meta(store, run_id, permission_mode);
    fan_out(app, bus, run_id, &meta);
    meta
}

/// Push an `allowed_tools` update for `run_id` to both surfaces (desktop
/// `run:meta:<run_id>` event + controller bus). Called after a `tool_perm_set`
/// so the web run-settings badge mirrors the desktop without a full refresh.
/// Only the `allowed_tools` field is set; all others remain `None` so this
/// partial update cannot clobber engine / model / pin.
pub fn publish_allowed_tools(app: &AppHandle, bus: &RemoteBus, run_id: &str, tools: Vec<String>) {
    let meta = RunMeta {
        allowed_tools: Some(tools),
        ..Default::default()
    };
    fan_out(app, bus, run_id, &meta);
}

/// The meta a permission-mode change publishes: the mode only — never a model
/// or pin, so a selector change can't touch what the run runs on.
fn permission_meta(store: &RunMetaStore, run_id: &str, permission_mode: Option<String>) -> RunMeta {
    RunMeta {
        permission_mode: store.merge(run_id, permission_mode),
        ..Default::default()
    }
}

/// Tell both surfaces a run's model pin changed (`pin` = None: unpinned), with
/// the engine, the model its next spawn uses, and the Settings defaults.
pub async fn publish_model_pin(app: &AppHandle, db: &Db, run_id: &str, pin: Option<String>) {
    let Some((engine, model, _)) = crate::commands::runs::effective_run_model(db, run_id).await
    else {
        return;
    };
    let key = if engine == "codex" {
        "codex_model"
    } else {
        "claude_model"
    };
    let default_model: String = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    let default_engine = crate::commands::settings::resolve_default_engine(db).await;
    let meta = RunMeta {
        engine: Some(engine),
        model,
        permission_mode: None,
        model_pin: Some(pin.unwrap_or_default()),
        default_engine: Some(default_engine),
        default_model: Some(default_model),
        allowed_tools: None,
    };
    match app.try_state::<RemoteBus>() {
        Some(bus) => fan_out(app, &bus, run_id, &meta),
        None => {
            let _ = app.emit(&format!("run:meta:{run_id}"), &meta);
        }
    }
}

/// Desktop-side command: the composer pushes its permission-mode selection here
/// so the store stays authoritative and the controller mirrors it. An older
/// composer's `engine` / `model` (it echoes the effective model on every
/// permission change) are ignored: only `set_run_model_pin` pins a model.
///
/// `permission_mode: Some("")` explicitly clears the per-run override so the
/// next spawn follows Settings. `None` and whitespace-only are no-ops.
#[tauri::command]
pub fn set_run_meta(
    app: AppHandle,
    store: State<'_, RunMetaStore>,
    bus: State<'_, RemoteBus>,
    run_id: String,
    permission_mode: Option<String>,
) {
    // `Some("")` = clear override; non-blank = set mode; None/whitespace = no-op.
    if permission_mode
        .as_deref()
        .is_some_and(|m| m.is_empty() || !m.trim().is_empty())
    {
        apply_run_meta(&app, &store, &bus, &run_id, permission_mode);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_permission_change_carries_only_the_mode() {
        let store = RunMetaStore::default();
        let meta = permission_meta(&store, "r", Some("plan".into()));
        assert_eq!(
            serde_json::to_value(&meta).unwrap(),
            serde_json::json!({ "permission_mode": "plan" })
        );
        // Whitespace = no opinion: the last selection stays.
        let meta = permission_meta(&store, "r", Some(" ".into()));
        assert_eq!(meta.permission_mode.as_deref(), Some("plan"));
        assert_eq!(store.permission_mode("other"), None);
    }

    #[test]
    fn empty_string_clears_permission_override() {
        let store = RunMetaStore::default();
        // Set a mode first.
        store.merge("r", Some("plan".into()));
        assert_eq!(store.permission_mode("r").as_deref(), Some("plan"));

        // `Some("")` clears it; the returned value signals "cleared".
        let cleared = store.merge("r", Some(String::new()));
        assert_eq!(
            cleared.as_deref(),
            Some(""),
            "merge must return Some(\"\") for clear"
        );
        assert_eq!(
            store.permission_mode("r"),
            None,
            "store must be empty after clear"
        );

        // The resulting meta has permission_mode = Some(""), serialized as "".
        let meta = permission_meta(&store, "r", Some(String::new()));
        assert_eq!(meta.permission_mode.as_deref(), Some(""));
        let v = serde_json::to_value(&meta).unwrap();
        assert_eq!(
            v["permission_mode"],
            serde_json::json!(""),
            "empty-string permission_mode must be serialized"
        );

        // None after clear: store still empty, meta has no field.
        let meta = permission_meta(&store, "r", None);
        assert_eq!(meta.permission_mode, None);
    }
}
