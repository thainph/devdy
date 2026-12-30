//! Event tap at the source (FR-004 "ưu tiên tap tại nguồn").
//!
//! Rather than re-subscribing to dynamically-named Tauri events
//! (`run:event:<id>` …) from the forwarder, `drain_sidecar` publishes every run
//! event onto this in-process broadcast bus as it emits to the frontend. The
//! Remote Control forwarder (when a room is ACTIVE) subscribes and seals each
//! event for the Controller. When no forwarder is listening the send is a
//! no-op — a `broadcast::Sender` with no receivers simply drops the value — so
//! there is ZERO cost on the local run path when remote is disabled.

use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// One run event tapped at `drain_sidecar`. Mirrors the three frontend channels.
#[derive(Debug, Clone)]
pub enum RemoteRunEvent {
    /// Raw stream-json SDK message (was `run:event:<id>`).
    Event { run_id: String, event: Value },
    /// A partial-message text delta of the main thread (`stream_event`),
    /// coalesced at the drain ([`crate::runs::sidecar`]'s remote deltas).
    /// UI-only and droppable: never logged, never replayed, and only sent to a
    /// Controller that advertised `stream_deltas`; the complete `assistant`
    /// message that follows supersedes it.
    Delta { run_id: String, event: Value },
    /// A console/output line (was `run:output:<id>`).
    Output {
        run_id: String,
        line: String,
        is_stderr: bool,
    },
    /// A tool permission request (was `run:permission_request:<id>`). Carries the
    /// full context the Controller needs to decide (BR-007).
    PermissionRequest {
        run_id: String,
        request_id: String,
        tool: String,
        input: Value,
        cwd: Option<String>,
        /// A broker prompt: once-only, never Always.
        once_only: bool,
    },
    /// The run finished (was `run:done:<id>`).
    Done { run_id: String, status: String },
    /// The run's permission mode or model pin changed (was `run:meta:<id>`).
    /// Published whenever the desktop composer OR a remote controller updates
    /// a selector, so both surfaces stay in lock-step. `model_pin` is
    /// `Some("")` when the run was unpinned.
    Meta {
        run_id: String,
        engine: Option<String>,
        model: Option<String>,
        permission_mode: Option<String>,
        model_pin: Option<String>,
        /// Settings' `default_engine` (feature `pre_start_engine`).
        default_engine: Option<String>,
        /// Settings model for the run's engine (feature `pre_start_engine`; `""` = CLI default).
        default_model: Option<String>,
        /// Tools allowed for the run's project (same list as the desktop
        /// `toolPermissions` store's `allowedTools`). Read-only on the web.
        allowed_tools: Option<Vec<String>>,
    },
    /// A permission request was answered at the desktop (by hand or by a
    /// standing Always choice), so a Controller can drop its copy.
    PermissionResolved { run_id: String, request_id: String },
    /// A liveness notice from the watchdog (was `run:attention:<id>`).
    /// `active: false` = clear the notice for `key`.
    Attention {
        run_id: String,
        key: String,
        active: bool,
        kind: String,
        message: String,
        params: Value,
    },
}

impl RemoteRunEvent {
    /// The run this event belongs to (used to gate on the share allow-list).
    pub fn run_id(&self) -> &str {
        match self {
            RemoteRunEvent::Event { run_id, .. }
            | RemoteRunEvent::Delta { run_id, .. }
            | RemoteRunEvent::Output { run_id, .. }
            | RemoteRunEvent::PermissionRequest { run_id, .. }
            | RemoteRunEvent::Done { run_id, .. }
            | RemoteRunEvent::Meta { run_id, .. }
            | RemoteRunEvent::PermissionResolved { run_id, .. }
            | RemoteRunEvent::Attention { run_id, .. } => run_id,
        }
    }
}

/// The shared broadcast channel. Held in Tauri managed state; cloned into the
/// forwarder as a subscriber. Capacity is generous so a briefly-slow forwarder
/// lags rather than drops the newest live events (a lagging receiver is told via
/// `RecvError::Lagged` and can trigger a history replay — FR-005/FR-012).
#[derive(Clone)]
pub struct RemoteBus {
    tx: broadcast::Sender<RemoteRunEvent>,
    /// The liveness notices active right now, per run and key: events alone
    /// leave a Controller that was away (or re-opens a run) with stale ones.
    attention: Arc<Mutex<HashMap<String, BTreeMap<String, RemoteRunEvent>>>>,
    /// Forward loops whose Controller takes partial-message deltas: while none
    /// does, the drain does not even parse them (see [`Self::wants_deltas`]).
    delta_listeners: Arc<AtomicUsize>,
}

/// Held by a forward loop whose Controller takes deltas; dropping it (the loop
/// ended) withdraws that interest.
pub struct DeltaInterest(Arc<AtomicUsize>);

impl Drop for DeltaInterest {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl RemoteBus {
    /// Create a bus with a bounded ring buffer.
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(1024);
        RemoteBus {
            tx,
            attention: Arc::default(),
            delta_listeners: Arc::default(),
        }
    }

    /// Publish an event. No-op when there are no subscribers (remote disabled).
    pub fn publish(&self, event: RemoteRunEvent) {
        self.track_attention(&event);
        // Ignore the "no receivers" error — that is the normal disabled state.
        let _ = self.tx.send(event);
    }

    /// Publish a stream event (`Event` / `Output`) built only when a forwarder
    /// is listening, so the always-registered bus costs no deep clone of every
    /// run event while Remote Control is off. Not for `Attention` / `Done`:
    /// those feed the snapshot even with no one listening.
    pub fn publish_stream(&self, event: impl FnOnce() -> RemoteRunEvent) {
        if self.tx.receiver_count() == 0 {
            return;
        }
        let event = event();
        debug_assert!(matches!(
            event,
            RemoteRunEvent::Event { .. } | RemoteRunEvent::Output { .. }
        ));
        let _ = self.tx.send(event);
    }

    /// Whether any connected Controller takes partial-message deltas.
    pub fn wants_deltas(&self) -> bool {
        self.delta_listeners.load(Ordering::Relaxed) > 0 && self.tx.receiver_count() > 0
    }

    /// Register a forward loop as taking deltas, for as long as the guard lives.
    pub fn delta_interest(&self) -> DeltaInterest {
        self.delta_listeners.fetch_add(1, Ordering::Relaxed);
        DeltaInterest(self.delta_listeners.clone())
    }

    /// Publish a coalesced delta, only while a Controller takes them.
    pub fn publish_delta(&self, run_id: &str, event: Value) {
        if !self.wants_deltas() {
            return;
        }
        let _ = self.tx.send(RemoteRunEvent::Delta {
            run_id: run_id.to_string(),
            event,
        });
    }

    /// Keep the active-notice snapshot in step (also while no one listens, so a
    /// Controller connecting later still gets it).
    fn track_attention(&self, event: &RemoteRunEvent) {
        let mut map = self.attention.lock().unwrap_or_else(|p| p.into_inner());
        match event {
            RemoteRunEvent::Attention {
                run_id,
                key,
                active: true,
                ..
            } => {
                map.entry(run_id.clone())
                    .or_default()
                    .insert(key.clone(), event.clone());
            }
            RemoteRunEvent::Attention {
                run_id,
                key,
                active: false,
                ..
            } => {
                if let Some(run) = map.get_mut(run_id) {
                    run.remove(key);
                    if run.is_empty() {
                        map.remove(run_id);
                    }
                }
            }
            // A finished run has nothing left to warn about.
            RemoteRunEvent::Done { run_id, .. } => {
                map.remove(run_id);
            }
            _ => {}
        }
    }

    /// The active notices (as their `active` events) of `run_id`, or of every
    /// run when `None`.
    pub fn active_attention(&self, run_id: Option<&str>) -> Vec<RemoteRunEvent> {
        let map = self.attention.lock().unwrap_or_else(|p| p.into_inner());
        match run_id {
            Some(id) => map
                .get(id)
                .map(|r| r.values().cloned().collect())
                .unwrap_or_default(),
            None => map.values().flat_map(|r| r.values().cloned()).collect(),
        }
    }

    /// Subscribe to the live stream (called by the forwarder when a room opens).
    pub fn subscribe(&self) -> broadcast::Receiver<RemoteRunEvent> {
        self.tx.subscribe()
    }
}

impl Default for RemoteBus {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(run: &str, key: &str, active: bool) -> RemoteRunEvent {
        RemoteRunEvent::Attention {
            run_id: run.into(),
            key: key.into(),
            active,
            kind: if active {
                "quiet".into()
            } else {
                String::new()
            },
            message: String::new(),
            params: Value::Null,
        }
    }

    fn keys(events: &[RemoteRunEvent]) -> Vec<String> {
        let mut out: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                RemoteRunEvent::Attention { run_id, key, .. } => Some(format!("{run_id}/{key}")),
                _ => None,
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn attention_snapshot_follows_notices_clears_and_done() {
        let bus = RemoteBus::new();
        bus.publish(notice("r1", "quiet", true));
        bus.publish(notice("r1", "tool", true));
        bus.publish(notice("r2", "quiet", true));
        assert_eq!(
            keys(&bus.active_attention(Some("r1"))),
            ["r1/quiet", "r1/tool"]
        );
        bus.publish(notice("r1", "quiet", false));
        assert_eq!(keys(&bus.active_attention(Some("r1"))), ["r1/tool"]);
        bus.publish(RemoteRunEvent::Done {
            run_id: "r1".into(),
            status: "done".into(),
        });
        assert!(bus.active_attention(Some("r1")).is_empty());
        assert_eq!(keys(&bus.active_attention(None)), ["r2/quiet"]);
    }

    #[test]
    fn stream_events_are_built_only_for_a_listener() {
        let bus = RemoteBus::new();
        let built = std::cell::Cell::new(0);
        let output = || {
            built.set(built.get() + 1);
            RemoteRunEvent::Output {
                run_id: "r".into(),
                line: "x".into(),
                is_stderr: false,
            }
        };
        bus.publish_stream(output);
        assert_eq!(built.get(), 0);
        let mut rx = bus.subscribe();
        bus.publish_stream(output);
        assert_eq!(built.get(), 1);
        assert!(matches!(rx.try_recv(), Ok(RemoteRunEvent::Output { .. })));
    }

    #[test]
    fn deltas_go_out_only_while_a_controller_takes_them() {
        let bus = RemoteBus::new();
        let mut rx = bus.subscribe();
        bus.publish_delta("r", Value::Null);
        assert!(rx.try_recv().is_err(), "no delta interest yet");
        let interest = bus.delta_interest();
        assert!(bus.wants_deltas());
        bus.publish_delta("r", Value::Null);
        assert!(matches!(rx.try_recv(), Ok(RemoteRunEvent::Delta { .. })));
        drop(interest);
        assert!(!bus.wants_deltas());
        bus.publish_delta("r", Value::Null);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_renewed_notice_replaces_the_old_one() {
        let bus = RemoteBus::new();
        bus.publish(notice("r1", "quiet", true));
        bus.publish(notice("r1", "quiet", true));
        assert_eq!(bus.active_attention(None).len(), 1);
    }
}
