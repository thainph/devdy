//! Debug timing of a follow-up turn: from the moment a send (or the resume in
//! front of it) reaches the backend, through the Rust work before the spawn /
//! borrow, to the turn's first engine event and first streamed token.
//!
//! Logged at debug level as `event = "turn_timing"` with the run id, a phase
//! name and the milliseconds since the turn began — never any content, path,
//! or env value (`RUST_LOG=devdy_lib::runs::turn_timing=debug`). A turn is
//! begun once: a desktop follow-up of a finished run calls `resume_run` and
//! then `send_user_message`, and the clock starts at the first of the two.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

struct Mark {
    start: Instant,
    origin: &'static str,
    /// The turn's process path (`warm`, `prewarmed`, `cold`), once known.
    path: Option<&'static str>,
    init_seen: bool,
}

static MARKS: LazyLock<Mutex<HashMap<String, Mark>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// A mark older than this belongs to a turn that never streamed (it failed
/// before its first event): a new send starts afresh.
const STALE: Duration = Duration::from_secs(120);

fn lock() -> std::sync::MutexGuard<'static, HashMap<String, Mark>> {
    MARKS.lock().unwrap_or_else(|p| p.into_inner())
}

/// Start timing `run_id`'s next turn, unless a fresh one is already timed
/// (the resume in front of a send began it).
pub fn begin(run_id: &str, origin: &'static str) {
    let mut marks = lock();
    if marks.get(run_id).is_some_and(|m| m.start.elapsed() < STALE) {
        return;
    }
    marks.insert(
        run_id.to_string(),
        Mark {
            start: Instant::now(),
            origin,
            path: None,
            init_seen: false,
        },
    );
    drop(marks);
    tracing::debug!(
        event = "turn_timing",
        run_id,
        phase = "begin",
        origin,
        ms = 0u64
    );
}

/// Log a phase of the timed turn (no-op when none is timed).
pub fn phase(run_id: &str, phase: &'static str) {
    let ms = {
        let marks = lock();
        let Some(m) = marks.get(run_id) else { return };
        m.start.elapsed().as_millis() as u64
    };
    tracing::debug!(event = "turn_timing", run_id, phase, ms);
}

/// Record how the timed turn got its process (`warm`, `prewarmed`, `cold`).
pub fn path(run_id: &str, path: &'static str) {
    let ms = {
        let mut marks = lock();
        let Some(m) = marks.get_mut(run_id) else {
            return;
        };
        m.path = Some(path);
        m.start.elapsed().as_millis() as u64
    };
    tracing::debug!(event = "turn_timing", run_id, phase = "process", path, ms);
}

/// The turn's first engine event (`system.init`, or the first of a warm turn).
pub fn first_event(run_id: &str) {
    let logged = {
        let mut marks = lock();
        let Some(m) = marks.get_mut(run_id) else {
            return;
        };
        if m.init_seen {
            return;
        }
        m.init_seen = true;
        (
            m.start.elapsed().as_millis() as u64,
            m.path.unwrap_or("?"),
            m.origin,
        )
    };
    let (ms, path, origin) = logged;
    tracing::debug!(
        event = "turn_timing",
        run_id,
        phase = "first_event",
        path,
        origin,
        ms
    );
}

/// The turn's first streamed token: the end of the timed span.
pub fn first_token(run_id: &str) {
    let Some(m) = lock().remove(run_id) else {
        return;
    };
    let ms = m.start.elapsed().as_millis() as u64;
    let path = m.path.unwrap_or("?");
    tracing::debug!(
        event = "turn_timing",
        run_id,
        phase = "first_token",
        path,
        origin = m.origin,
        ms
    );
}

/// Forget the timed turn (it failed before streaming).
pub fn abandon(run_id: &str) {
    lock().remove(run_id);
}

/// Whether `run_id` has a turn being timed (tests).
#[cfg(test)]
fn is_timed(run_id: &str) -> bool {
    lock().contains_key(run_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_is_timed_once_from_its_first_entry_to_its_first_token() {
        let run = "turn-timing-test";
        begin(run, "resume");
        let started = lock().get(run).unwrap().start;
        // The send behind the resume doesn't restart the clock.
        begin(run, "send");
        assert_eq!(lock().get(run).unwrap().start, started);
        assert_eq!(lock().get(run).unwrap().origin, "resume");
        path(run, "prewarmed");
        first_event(run);
        assert!(lock().get(run).unwrap().init_seen);
        first_token(run);
        assert!(!is_timed(run), "done once the first token came");
        // Nothing timed: every call is a no-op.
        phase(run, "x");
        first_event(run);
        first_token(run);
        assert!(!is_timed(run));
        begin(run, "send");
        abandon(run);
        assert!(!is_timed(run));
    }
}
