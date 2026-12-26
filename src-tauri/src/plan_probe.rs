//! One rate limit over the plan-usage probes (`/usage` for a Claude account,
//! the Codex rate-limit read), shared by every caller: the desktop's badge
//! refresh and Remote Control's quota refresh alike. A probe spawns a CLI
//! process, so [`ProbeGate`] keeps them rare: one at a time per snapshot key,
//! not again soon after a success, and backing off after a failure.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// No new probe this soon after a successful one, even when asked.
pub const MIN_GAP_FORCED: Duration = Duration::from_secs(30);
/// …and without the user asking (Remote Control on connect), this soon. The
/// phone reconnects on every return to the app, and a snapshot counts as stale
/// after only two minutes, so this — not staleness — bounds automatic probes.
pub const MIN_GAP_AUTO: Duration = Duration::from_secs(600);
/// After a failed probe, wait this long before an automatic retry (longer
/// than [`MIN_GAP_AUTO`]: a probe that failed likely fails again — no CLI, an
/// API-key login). A tap still only waits [`MIN_GAP_FORCED`].
pub const FAIL_BACKOFF: Duration = Duration::from_secs(900);

/// Rate limit over probes, keyed by the snapshot key a probe refreshes.
#[derive(Debug, Default)]
pub struct ProbeGate {
    inflight: HashSet<String>,
    /// Last finished probe per key: when, and whether it succeeded.
    last: HashMap<String, (Instant, bool)>,
}

impl ProbeGate {
    /// Whether a probe of `key` would be admitted now (claims nothing).
    pub fn would_admit(&self, key: &str, now: Instant, forced: bool) -> bool {
        if self.inflight.contains(key) {
            return false;
        }
        match self.last.get(key) {
            Some((at, ok)) => {
                let gap = match (ok, forced) {
                    (_, true) => MIN_GAP_FORCED,
                    (true, false) => MIN_GAP_AUTO,
                    (false, false) => FAIL_BACKOFF,
                };
                now.saturating_duration_since(*at) >= gap
            }
            None => true,
        }
    }

    /// Claim a probe of `key` (it is then in flight until [`finish`](Self::finish)),
    /// or refuse: one already runs, or one ran too recently.
    pub fn admit(&mut self, key: &str, now: Instant, forced: bool) -> bool {
        if !self.would_admit(key, now, forced) {
            return false;
        }
        self.inflight.insert(key.to_string());
        true
    }

    /// Some probe is running.
    pub fn any_inflight(&self) -> bool {
        !self.inflight.is_empty()
    }

    pub fn finish(&mut self, key: &str, now: Instant, ok: bool) {
        self.inflight.remove(key);
        self.last.insert(key.to_string(), (now, ok));
    }
}

fn gate() -> &'static Mutex<ProbeGate> {
    static GATE: OnceLock<Mutex<ProbeGate>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(ProbeGate::default()))
}

fn with_gate<R>(f: impl FnOnce(&mut ProbeGate) -> R) -> R {
    f(&mut gate().lock().unwrap_or_else(|e| e.into_inner()))
}

/// A probe in flight. [`finish`](Self::finish) records how it went; dropped
/// without it (the probe's future was cancelled), it counts as a failure so
/// the key is never left in flight for good.
pub struct ProbeClaim {
    key: String,
    done: bool,
}

impl ProbeClaim {
    pub fn finish(mut self, ok: bool) {
        self.done = true;
        let key = std::mem::take(&mut self.key);
        with_gate(|g| g.finish(&key, Instant::now(), ok));
    }
}

impl Drop for ProbeClaim {
    fn drop(&mut self) {
        if !self.done {
            with_gate(|g| g.finish(&self.key, Instant::now(), false));
        }
    }
}

/// Claim a probe of `key` on the shared gate, or None when it must not run now.
/// `forced`: the user asked (a refresh button) rather than an automatic refresh.
pub fn claim(key: &str, forced: bool) -> Option<ProbeClaim> {
    with_gate(|g| g.admit(key, Instant::now(), forced)).then(|| ProbeClaim {
        key: key.to_string(),
        done: false,
    })
}

/// Whether [`claim`] would succeed now, without claiming.
pub fn would_admit(key: &str, forced: bool) -> bool {
    with_gate(|g| g.would_admit(key, Instant::now(), forced))
}

/// Whether any probe is running (Remote Control's frames say "refreshing").
pub fn any_inflight() -> bool {
    with_gate(|g| g.any_inflight())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_probe_per_key_at_a_time() {
        let t0 = Instant::now();
        let mut g = ProbeGate::default();
        assert!(g.admit("plan_usage:a", t0, true));
        assert!(!g.admit("plan_usage:a", t0, true), "already in flight");
        assert!(
            g.admit("plan_usage:b", t0, true),
            "accounts are independent"
        );
        g.finish("plan_usage:a", t0, true);
        assert!(
            !g.admit("plan_usage:a", t0 + Duration::from_secs(10), true),
            "just refreshed"
        );
        assert!(g.admit("plan_usage:a", t0 + MIN_GAP_FORCED, true));
    }

    #[test]
    fn automatic_refreshes_wait_longer_and_back_off_after_a_failure() {
        let t0 = Instant::now();
        let mut g = ProbeGate::default();
        assert!(g.admit("k", t0, false), "never probed");
        g.finish("k", t0, true);
        assert!(!g.admit("k", t0 + MIN_GAP_FORCED, false));
        assert!(g.admit("k", t0 + MIN_GAP_AUTO, false));
        g.finish("k", t0 + MIN_GAP_AUTO, false);
        let failed = t0 + MIN_GAP_AUTO;
        assert!(
            !g.admit("k", failed + MIN_GAP_AUTO, false),
            "backing off after a failure"
        );
        assert!(
            g.admit("k", failed + MIN_GAP_FORCED, true),
            "a tap retries sooner"
        );
        g.finish("k", failed + MIN_GAP_FORCED, false);
        assert!(g.admit("k", failed + MIN_GAP_FORCED + FAIL_BACKOFF, false));
    }

    #[test]
    fn would_admit_claims_nothing() {
        let t0 = Instant::now();
        let mut g = ProbeGate::default();
        assert!(g.would_admit("k", t0, true));
        assert!(g.would_admit("k", t0, true), "asking twice still admits");
        assert!(g.admit("k", t0, true));
        assert!(!g.would_admit("k", t0, true), "in flight");
        assert!(g.any_inflight());
        g.finish("k", t0, true);
        assert!(!g.any_inflight());
    }

    // The shared gate: a desktop refresh and a Remote Control one meet here.
    #[test]
    fn the_shared_gate_refuses_a_second_caller_and_a_dropped_claim_frees_the_key() {
        let key = "plan_usage:test-shared-gate";
        let first = claim(key, true).expect("first caller probes");
        assert!(
            claim(key, true).is_none(),
            "the other caller waits for the probe in flight"
        );
        assert!(!would_admit(key, true));
        drop(first);
        // A cancelled probe counts as a failure: no longer in flight, and a tap
        // may retry once the forced gap has passed.
        assert!(with_gate(|g| !g.inflight.contains(key)));
        assert!(with_gate(|g| g.last.get(key).is_some_and(|(_, ok)| !ok)));
    }

    #[test]
    fn a_finished_claim_records_success() {
        let key = "plan_usage:test-finished-claim";
        claim(key, true).expect("admitted").finish(true);
        assert!(with_gate(|g| g.last.get(key).is_some_and(|(_, ok)| *ok)));
        assert!(claim(key, true).is_none(), "just refreshed");
    }
}
