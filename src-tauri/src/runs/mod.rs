pub mod active;
pub mod broker;
pub mod context_limit;
pub mod liveness;
pub mod mem_pressure;
pub mod model_usage;
pub mod permission;
pub mod pricing;
pub mod recovery;
pub mod run_history;
pub mod runtime;
pub mod runtime_snapshot;
pub mod session_watcher;
pub mod sidecar;
pub mod ssh_access;
pub mod stdin_writer;
pub mod turn_timing;
pub mod usage_cost;
pub mod warm;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use tokio::process::Child;
use tokio::sync::{oneshot, Mutex};

pub struct RunHandles {
    /// Which spawn of the run these handles belong to (see [`next_generation`]).
    /// A run id is reused across turns (cancel → resume), so the drain of an old
    /// turn must only ever touch — or remove — the handles of its own spawn.
    pub generation: u64,
    /// Process-group id of the sidecar (its pid at spawn; it leads its own
    /// group, see `detach_process_group`). Kept separately because
    /// `child.id()` turns None once the child is reaped, while descendants (the
    /// CLI, MCP servers) may still be alive and holding its stdout open.
    pub pgid: Option<u32>,
    pub child: Child,
    /// The sidecar's input: a per-run writer task (see `stdin_writer`) that
    /// writes queued lines whole and in order. None once input is closed —
    /// dropping it (`take`) closes the pipe after already-queued lines. No lock
    /// is ever held across a write, and a timeout never closes it.
    pub stdin: Option<stdin_writer::SidecarInput>,
    /// Claude session id captured from the first `system.init` event. Held here
    /// so the drain task can update it in place; `resume_run` reads from the DB.
    #[allow(dead_code)]
    pub session_id: Arc<Mutex<Option<String>>>,
    /// Pending log tail shared with the stdout-drain task and `send_user_message`,
    /// so user follow-up messages are persisted to the log file alongside the
    /// stream from the subprocess. Append-only for writers; the drain task's
    /// flusher empties it on every flush, so it is NOT the full log — read the
    /// log file for that.
    pub log_buf: Arc<Mutex<String>>,
    /// GĐ7: registration of this run in the app-wide singleton broker (Claude
    /// runs only; None for codex). The broker outlives every run; this guard only
    /// records that the run is alive — so its `Ask` modal can be routed — and, on
    /// Drop, removes that record from `BrokerRuns`. Held here so it lives exactly
    /// as long as the run: when the registry drops the `RunHandles`, the run is
    /// automatically deregistered. No socket is created or torn down per run.
    #[allow(dead_code)]
    pub broker_run: Option<BrokerRunGuard>,
    /// ssh-transparent-connect: per-run transparent-SSH resources (Claude runs
    /// whose project maps VPS servers; None otherwise — including all codex runs).
    /// Like `broker_run`, this guard's only job is lifetime: on Drop it kills the
    /// per-run ssh-agent and removes the temp config dir. Held here so the
    /// existing registry teardown cleans it up for free.
    #[allow(dead_code)]
    pub ssh_access: Option<ssh_access::SshAccessGuard>,
    /// Background-process registration of the sidecar's tree. Dropped with the
    /// handles: from then on whatever the run started that is still alive is
    /// listed as a leftover until it exits or the user stops it.
    #[allow(dead_code)]
    pub proc: Option<crate::procs::ProcGuard>,
    /// Requests to the run's drain (see [`RunCtl`]), answered between two
    /// lines. Kept across warm turns with the rest of the handles, so it keeps
    /// reaching the same drain. None only where no drain reads it (tests).
    pub ctl: Option<RunCtlTx>,
}

/// Sent to a live run's drain.
pub enum RunCtl {
    /// Emit everything queued for the webview, persist the log, and report how
    /// far both got (see [`SyncPoint`]).
    Sync(oneshot::Sender<Result<SyncPoint, String>>),
}

/// Where a run's transcript stood at a sync: every `run:events` / `run:output`
/// of the run stamped `seq` or lower is in the log at `path` before byte `end`,
/// and nothing stamped higher is. (Partial deltas are emitted but never logged.)
#[derive(Debug, Clone, PartialEq)]
pub struct SyncPoint {
    pub seq: u64,
    pub end: u64,
    pub path: std::path::PathBuf,
}

pub type RunCtlTx = tokio::sync::mpsc::UnboundedSender<RunCtl>;
pub type RunCtlRx = tokio::sync::mpsc::UnboundedReceiver<RunCtl>;

/// A run's control channel: the sender goes into its `RunHandles`, the
/// receiver to its drain.
pub fn control_channel() -> (RunCtlTx, RunCtlRx) {
    tokio::sync::mpsc::unbounded_channel()
}

/// One app-wide stamp for every transcript emit (`run:events`, `run:output`),
/// so a viewer can tell what it got live from what a log read already covers.
static EMIT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Stamp the next transcript emit.
pub fn next_emit_seq() -> u64 {
    EMIT_SEQ.fetch_add(1, Ordering::SeqCst) + 1
}

/// The latest stamp handed out (by any run).
pub fn last_emit_seq() -> u64 {
    EMIT_SEQ.load(Ordering::SeqCst)
}

pub type RunRegistry = Arc<Mutex<HashMap<String, RunHandles>>>;

pub fn new_registry() -> RunRegistry {
    Arc::new(Mutex::new(HashMap::new()))
}

/// A fresh, app-unique id for one sidecar spawn of a run.
pub fn next_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Per-run handover gates (see [`handover_gate`]).
static HANDOVER_GATES: LazyLock<StdMutex<HashMap<String, Arc<Mutex<()>>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Past this many remembered gates, the ones nobody holds or waits on are
/// dropped (a fresh one is made on the next use — nothing is lost: an unheld
/// gate carries no state).
const MAX_HANDOVER_GATES: usize = 1024;

/// Serializes a turn's end (unregister → final status → `run:done`) with the
/// registration of the run's next turn, so its `run:activated` can never
/// overtake the previous turn's `run:done`, the previous turn's final status
/// write can't land on top of the next turn's `running`, and a log record
/// appended for an idle run can't race the run going live or finishing.
/// Every one of those is about a single run id (events, the `runs` row, the
/// log file and the warm slot are all keyed by it), so the gate is per run:
/// one run's slow turn end never queues the starts and ends of the others.
/// Unlike the registry lock it is safe to hold across the final DB write:
/// nothing else (input, cancel, permission answers, listings) waits on it.
/// Lock order: this, then registry.
pub async fn handover_gate(run_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
    let gate = {
        let mut map = HANDOVER_GATES.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_HANDOVER_GATES {
            // Held or awaited gates have clones outside the map: keep those.
            map.retain(|_, g| Arc::strong_count(g) > 1);
        }
        map.entry(run_id.to_string()).or_default().clone()
    };
    gate.lock_owned().await
}

/// Run ids a start/resume is currently launching (claimed, not yet
/// registered), each with whether a cancel arrived meanwhile.
static LAUNCHING: LazyLock<StdMutex<HashMap<String, bool>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Exclusive right to launch a run, held from before any per-run resource is
/// set up (broker registration, SSH dir — both keyed by run id) until its
/// handles are registered. Released on drop, so every failed launch frees it.
pub struct RunClaim {
    run_id: String,
}

impl Drop for RunClaim {
    fn drop(&mut self) {
        if let Ok(mut set) = LAUNCHING.lock() {
            set.remove(&self.run_id);
        }
    }
}

impl RunClaim {
    /// A cancel arrived for the run while this launch was under way. Read under
    /// the registry lock (see [`cancel_launch`]) to decide atomically with the
    /// registration.
    pub fn cancelled(&self) -> bool {
        LAUNCHING
            .lock()
            .ok()
            .and_then(|set| set.get(&self.run_id).copied())
            .unwrap_or(false)
    }
}

/// Cancel a launch of `run_id` that is claimed but not yet registered, so it
/// aborts instead of starting a run the user already stopped. Takes the locked
/// registry to make it atomic with the launch's registration. Returns whether
/// a launch was under way.
pub fn cancel_launch(_locked: &HashMap<String, RunHandles>, run_id: &str) -> bool {
    LAUNCHING
        .lock()
        .ok()
        .and_then(|mut set| set.get_mut(run_id).map(|c| *c = true))
        .is_some()
}

/// Whether a start/resume of `run_id` is claimed but not yet registered. Its
/// status only flips to `running` at registration, so code that skips running
/// runs (the transcript mirror rewriting a run's log) checks this too.
pub fn is_launching(run_id: &str) -> bool {
    LAUNCHING
        .lock()
        .map(|set| set.contains_key(run_id))
        .unwrap_or(false)
}

/// Every run id a start/resume is launching right now (claimed, not yet
/// registered) — with the registry's keys, the runs that hold an account.
pub fn launching_run_ids() -> Vec<String> {
    LAUNCHING
        .lock()
        .map(|set| set.keys().cloned().collect())
        .unwrap_or_default()
}

/// Claim `run_id` for a launch: None while it is live or another launch of it
/// is under way. Checked under the registry lock, so it can't slip between a
/// launch registering and releasing its claim.
pub async fn claim_run(registry: &RunRegistry, run_id: &str) -> Option<RunClaim> {
    let reg = registry.lock().await;
    claim_unless_live(&reg, run_id)
}

fn claim_unless_live(reg: &HashMap<String, RunHandles>, run_id: &str) -> Option<RunClaim> {
    if reg.contains_key(run_id) {
        return None;
    }
    let mut set = LAUNCHING.lock().ok()?;
    if set.contains_key(run_id) {
        return None;
    }
    set.insert(run_id.to_string(), false);
    Some(RunClaim {
        run_id: run_id.to_string(),
    })
}

/// Register a freshly spawned run unless another spawn of it is still live.
/// Returns the handles back when refused (the caller kills that child).
pub fn try_register(
    reg: &mut HashMap<String, RunHandles>,
    run_id: &str,
    handles: RunHandles,
) -> Option<RunHandles> {
    if reg.contains_key(run_id) {
        return Some(handles);
    }
    reg.insert(run_id.to_string(), handles);
    None
}

/// The run's handles, only while they still belong to spawn `generation`.
pub fn own_handles<'a>(
    reg: &'a mut HashMap<String, RunHandles>,
    run_id: &str,
    generation: u64,
) -> Option<&'a mut RunHandles> {
    reg.get_mut(run_id).filter(|h| h.generation == generation)
}

/// How a spawn's turn ended, as seen from the registry when its drain finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    /// Its handles were still registered (now removed): it ended on its own.
    Finished,
    /// No handles: `cancel_run` removed them (and wrote the status).
    Cancelled,
    /// A newer spawn of the run is registered: it owns the run now.
    Superseded,
}

/// Unregister spawn `generation` of `run_id` (dropping its handles) and say how
/// its turn ended. Never removes the handles of a newer spawn.
#[cfg(test)]
pub fn end_turn(reg: &mut HashMap<String, RunHandles>, run_id: &str, generation: u64) -> TurnEnd {
    take_turn(reg, run_id, generation).0
}

/// [`end_turn`] that hands the removed handles back (a finished turn whose
/// process is kept warm) instead of dropping them.
pub fn take_turn(
    reg: &mut HashMap<String, RunHandles>,
    run_id: &str,
    generation: u64,
) -> (TurnEnd, Option<RunHandles>) {
    match reg.get(run_id).map(|h| h.generation) {
        None => (TurnEnd::Cancelled, None),
        Some(g) if g == generation => (TurnEnd::Finished, reg.remove(run_id)),
        Some(_) => (TurnEnd::Superseded, None),
    }
}

/// Per-run context the singleton broker needs to serve a request for that run:
/// the working directory (surfaced as the `Ask` modal's `cwd`) and the run's
/// project (MCP credentials are only served for it); never holds a token. `Clone` so the resolver can copy it out under a short
/// lock without holding the map locked across the await.
#[derive(Clone, Default)]
pub struct BrokerRunCtx {
    pub cwd: Option<String>,
    pub project_id: Option<String>,
    /// A prewarmed process that has not run a turn yet (see `runs::warm`): its
    /// MCP servers may fetch their credentials (`mcp_creds`) so they connect
    /// while the user types, but every other request is denied and the run is
    /// not live for anything else (no `Ask`, no project-scoped data). The
    /// resume that borrows it lifts the restriction for its turn.
    pub mcp_only: bool,
    /// Which registration this is: set by [`BrokerRunGuard::register`]
    /// (whatever the caller passes is replaced), so a guard only ever removes
    /// its own entry, never a newer registration of the same run.
    pub reg_id: u64,
}

/// Source of [`BrokerRunCtx::reg_id`].
static NEXT_BROKER_REG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Live runs known to the singleton broker, keyed by `run_id`. Presence in this
/// map == "this run is alive, its `Ask` modal can be shown". Absence == the run
/// ended → the broker fail-closed denies any `Ask` for it (a read/allow needs no
/// approver and still works). A plain `std::sync::Mutex` (not tokio) so
/// `BrokerRunGuard::drop` can deregister synchronously from any context.
pub type BrokerRuns = Arc<StdMutex<HashMap<String, BrokerRunCtx>>>;

pub fn new_broker_runs() -> BrokerRuns {
    Arc::new(StdMutex::new(HashMap::new()))
}

/// The project of `run_id` while it is fully live (a turn's registration);
/// `None` for an unknown run and for an MCP-only (prewarmed) one.
pub fn broker_live_project(runs: &BrokerRuns, run_id: &str) -> Option<String> {
    let map = runs.lock().ok()?;
    let ctx = map.get(run_id)?;
    if ctx.mcp_only {
        return None;
    }
    ctx.project_id.clone()
}

/// The project of `run_id` for an MCP credential request, and whether the run
/// is MCP-only (prewarmed). `None` for an unknown run.
pub fn broker_mcp_run(runs: &BrokerRuns, run_id: &str) -> Option<(String, bool)> {
    let map = runs.lock().ok()?;
    let ctx = map.get(run_id)?;
    Some((ctx.project_id.clone()?, ctx.mcp_only))
}

/// RAII registration of one run in `BrokerRuns`. Constructing it inserts the
/// run's context; dropping it removes the run. Stored in `RunHandles` so the
/// existing registry teardown (cancel_run / drain end) deregisters the run for
/// free — no extra cleanup call sites.
pub struct BrokerRunGuard {
    runs: BrokerRuns,
    run_id: String,
    /// The registration this guard owns ([`BrokerRunCtx::reg_id`]). A newer
    /// registration of the run (a cold turn after a released prewarm, a new
    /// prewarm) replaces the entry; this guard's Drop then leaves it alone.
    reg_id: u64,
}

impl BrokerRunGuard {
    /// Register `run_id` (with its context) as alive and return the guard.
    pub fn register(runs: BrokerRuns, run_id: String, mut ctx: BrokerRunCtx) -> Self {
        let reg_id = NEXT_BROKER_REG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        ctx.reg_id = reg_id;
        if let Ok(mut map) = runs.lock() {
            map.insert(run_id.clone(), ctx);
        }
        Self {
            runs,
            run_id,
            reg_id,
        }
    }

    /// Replace the run's context in place, keeping this registration (a
    /// prewarmed process's MCP-only registration becomes its turn's full one).
    /// In place, so no request in between ever finds the run missing.
    pub fn set_ctx(&mut self, mut ctx: BrokerRunCtx) {
        ctx.reg_id = self.reg_id;
        if let Ok(mut map) = self.runs.lock() {
            map.insert(self.run_id.clone(), ctx);
        }
    }
}

impl Drop for BrokerRunGuard {
    fn drop(&mut self) {
        // Only this guard's own registration goes; a newer one stays.
        let removed = match self.runs.lock() {
            Ok(mut map)
                if map
                    .get(&self.run_id)
                    .is_some_and(|c| c.reg_id == self.reg_id) =>
            {
                map.remove(&self.run_id)
            }
            _ => None,
        };
        // An MCP-only registration had no grants, and a superseded one's run
        // is still live: nothing to wind down.
        if !removed.is_some_and(|c| !c.mcp_only) {
            return;
        }
        // The `runs` lock is released above: start the grace window of the
        // run's multi-account terraform grants (never holds both locks).
        crate::runs::broker::aws_multi::mark_run_gone(&self.run_id);
    }
}

/// Pending broker `Ask` approvals, keyed by a fresh `request_id`. A `ModalApprover`
/// registers a oneshot sender here before emitting the permission event; the
/// unchanged `respond_permission` command resolves it when the user answers.
///
/// One global map is enough because keys are UUIDs (globally unique across runs).
/// Orphaned entries (run ended before the user answered) are harmless: the sender
/// drops with the `ModalApprover`, so the awaiting `rx` gets `Err` → fail-closed
/// deny. The map never holds a token.
pub type BrokerApprovals = Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>;

pub fn new_broker_approvals() -> BrokerApprovals {
    Arc::new(Mutex::new(HashMap::new()))
}

#[cfg(test)]
mod generation_tests {
    use super::*;

    fn handles(generation: u64) -> RunHandles {
        let child = tokio::process::Command::new("true")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        RunHandles {
            generation,
            pgid: None,
            child,
            stdin: None,
            session_id: Arc::new(Mutex::new(None)),
            log_buf: Arc::new(Mutex::new(String::new())),
            broker_run: None,
            ssh_access: None,
            proc: None,
            ctl: None,
        }
    }

    #[test]
    fn generations_are_unique() {
        let a = next_generation();
        let b = next_generation();
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn a_live_run_refuses_a_second_registration() {
        let mut reg = HashMap::new();
        assert!(try_register(&mut reg, "r", handles(1)).is_none());
        let refused = try_register(&mut reg, "r", handles(2)).expect("refused");
        assert_eq!(refused.generation, 2);
        assert_eq!(reg["r"].generation, 1);
    }

    #[tokio::test]
    async fn only_one_launch_of_a_run_holds_the_claim() {
        let registry = new_registry();
        let claim = claim_run(&registry, "claim-r").await.expect("first launch");
        assert!(
            claim_run(&registry, "claim-r").await.is_none(),
            "racing launch"
        );
        assert!(claim_run(&registry, "claim-other").await.is_some());
        // Registered, then the claim released: still refused while live.
        try_register(&mut *registry.lock().await, "claim-r", handles(1));
        drop(claim);
        assert!(claim_run(&registry, "claim-r").await.is_none(), "live run");
        // A failed launch (claim dropped, nothing registered) frees the id.
        registry.lock().await.clear();
        assert!(claim_run(&registry, "claim-r").await.is_some());
    }

    #[tokio::test]
    async fn a_cancel_reaches_a_launch_in_flight() {
        let registry = new_registry();
        let claim = claim_run(&registry, "cancel-r").await.unwrap();
        assert!(!claim.cancelled());
        assert!(cancel_launch(&*registry.lock().await, "cancel-r"));
        assert!(claim.cancelled());
        drop(claim);
        // Nothing launching any more: nothing to cancel, and a new claim is clean.
        assert!(!cancel_launch(&*registry.lock().await, "cancel-r"));
        assert!(!claim_run(&registry, "cancel-r").await.unwrap().cancelled());
    }

    #[tokio::test]
    async fn an_old_drain_never_ends_a_newer_turn() {
        let mut reg = HashMap::new();
        // Turn 1 is cancelled (removed), then a quick resume registers turn 2.
        try_register(&mut reg, "r", handles(1));
        reg.remove("r");
        try_register(&mut reg, "r", handles(2));

        assert!(own_handles(&mut reg, "r", 1).is_none());
        assert_eq!(end_turn(&mut reg, "r", 1), TurnEnd::Superseded);
        assert_eq!(reg["r"].generation, 2, "turn 2 stays registered");

        assert!(own_handles(&mut reg, "r", 2).is_some());
        assert_eq!(end_turn(&mut reg, "r", 2), TurnEnd::Finished);
        assert!(reg.is_empty());
        assert_eq!(end_turn(&mut reg, "r", 2), TurnEnd::Cancelled);
    }
}
