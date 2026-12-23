//! CDP target scoping (plan §4.3).
//!
//! STUB: pure pass-through with the contract's exact API. The real state
//! machine (ownership via `createTarget` / `openerId`, hiding foreign targets,
//! session tree, browser-level allowlist, focus policy, re-adoption order)
//! replaces this file at merge.

#![allow(dead_code)] // stub: the real state machine uses every item

use serde_json::Value;
use std::time::Instant;

#[derive(Clone, Copy, Debug)]
pub struct ScopeConfig {
    pub isolation: bool,   // false = pass-through (kill switch)
    pub steal_focus: bool, // false = swallow Page.bringToFront, force createTarget background:true
}

/// Global ownership registry view (implemented by `ownership.rs`; one registry
/// shared by all connections, locked by the gateway around each Scope call).
pub trait Ownership {
    fn owner(&self, target_id: &str) -> Option<String>; // run_id
    fn claim(&mut self, target_id: &str, run_id: &str);
    fn release(&mut self, target_id: &str); // target destroyed
    fn touch(&mut self, target_id: &str, now: Instant); // last_active_at
    /// Owned target ids of a run, most-recently-active first.
    fn owned_by_recent_first(&self, run_id: &str) -> Vec<String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    ToClient(Value),
    ToUpstream(Value),
    CloseClient(String), // reason (no secrets)
}

pub struct Scope {
    run_id: String,
    cfg: ScopeConfig,
}

impl Scope {
    pub fn new(run_id: String, cfg: ScopeConfig) -> Self {
        Self { run_id, cfg }
    }

    pub fn on_client(&mut self, frame: Value, _own: &mut dyn Ownership, _now: Instant) -> Vec<Action> {
        vec![Action::ToUpstream(frame)]
    }

    pub fn on_upstream(&mut self, frame: Value, _own: &mut dyn Ownership, _now: Instant) -> Vec<Action> {
        vec![Action::ToClient(frame)]
    }

    /// Called by the gateway every ~250 ms; fires timeouts (§4.3 rule 2).
    pub fn on_tick(&mut self, _own: &mut dyn Ownership, _now: Instant) -> Vec<Action> {
        Vec::new()
    }
}
