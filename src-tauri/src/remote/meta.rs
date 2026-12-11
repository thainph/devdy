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

    /// Record a permission-mode selection and return the current one. A blank
    /// value leaves it untouched (blank means "no opinion", not "clear").
    pub fn merge(&self, run_id: &str, permission_mode: Option<String>) -> Option<String> {
        // A poisoned lock means some other thread panicked mid-merge. The map
        // holds plain composer selections with no cross-entry invariant, so the
        // worst case is one stale field — far better than taking the whole app
        // down over a UI selector.
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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

/// The meta a permission-mode change publishes: the mode only — never a model
/// or pin, so a selector change can't touch what the run runs on.
fn permission_meta(store: &RunMetaStore, run_id: &str, permission_mode: Option<String>) -> RunMeta {
    RunMeta {
        permission_mode: store.merge(run_id, permission_mode),
        ..Default::default()
    }
}

/// Tell both surfaces a run's model pin changed (`pin` = None: unpinned), with
/// the engine and the model its next spawn uses.
pub async fn publish_model_pin(app: &AppHandle, db: &Db, run_id: &str, pin: Option<String>) {
    let (engine, model) = match crate::commands::runs::effective_run_model(db, run_id).await {
        Some((engine, model, _)) => (Some(engine), model),
        None => (None, None),
    };
    let meta = RunMeta {
        engine,
        model,
        permission_mode: None,
        model_pin: Some(pin.unwrap_or_default()),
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
#[tauri::command]
pub fn set_run_meta(
    app: AppHandle,
    store: State<'_, RunMetaStore>,
    bus: State<'_, RemoteBus>,
    run_id: String,
    permission_mode: Option<String>,
) {
    if permission_mode.as_deref().is_some_and(|m| !m.trim().is_empty()) {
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
        assert_eq!(serde_json::to_value(&meta).unwrap(), serde_json::json!({ "permission_mode": "plan" }));
        // Blank = no opinion: the last selection stays.
        let meta = permission_meta(&store, "r", Some(" ".into()));
        assert_eq!(meta.permission_mode.as_deref(), Some("plan"));
        assert_eq!(store.permission_mode("other"), None);
    }
}
