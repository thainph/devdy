//! Partial-message text deltas for Remote Control, coalesced at the source.
//!
//! The webview gets every `stream_event` (batched per ~40 ms) and reveals the
//! text as it streams. A phone gets none of them by default: only each
//! complete `assistant` message, so a paragraph pops in at once. With
//! `stream_deltas` negotiated (see `remote::protocol::FEATURE_STREAM_DELTAS`),
//! the drain feeds the main thread's text deltas through [`RemoteDeltas`],
//! which merges consecutive `text_delta`s of one content block into a single
//! synthetic `stream_event` per [`REMOTE_DELTA_WINDOW`] — one bus event (and
//! one sealed frame) per window instead of one per token chunk.
//!
//! What goes out, in stdout order:
//! - a text block's `content_block_start` (so the Controller opens a streaming
//!   entry, as `applyPartialEvent` in `src/lib/streamEvents.ts` expects);
//! - `content_block_delta` / `text_delta` with the merged text, flushed when the
//!   window elapses, the block stops, another block starts, or any non-delta
//!   stdout line arrives (the drain flushes before handling it, so a delta never
//!   lands after the complete message that supersedes it).
//!
//! Thinking, tool-input JSON and subagent (`parent_tool_use_id`) deltas are not
//! forwarded: they keep arriving whole, as before. Nothing here is logged.

use serde_json::{json, Value};
use tokio::time::{Duration, Instant};

/// How long merged text may wait before it goes to the Controller. ~12 frames a
/// second while text streams: smooth with the client's rate-aware reveal, and a
/// fraction of the per-token frame count.
pub const REMOTE_DELTA_WINDOW: Duration = Duration::from_millis(80);
/// Flush early once this much text is buffered (bounds one frame).
const REMOTE_DELTA_MAX_BYTES: usize = 8 * 1024;

struct Pending {
    index: Value,
    text: String,
    since: Instant,
}

/// Per-turn coalescer of a run's main-thread text deltas.
#[derive(Default)]
pub(crate) struct RemoteDeltas {
    pending: Option<Pending>,
}

impl RemoteDeltas {
    /// When buffered text is due, if any (an arm of the drain's `select!`).
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.pending.as_ref().map(|p| p.since + REMOTE_DELTA_WINDOW)
    }

    /// Fold one main-thread `stream_event` line in; returns the events to
    /// publish now, in order.
    pub(crate) fn on_line(&mut self, line: &str, now: Instant) -> Vec<Value> {
        let mut out = Vec::new();
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return out;
        };
        if v.get("type").and_then(Value::as_str) != Some("stream_event")
            || !v.get("parent_tool_use_id").is_none_or(Value::is_null)
        {
            return out;
        }
        let Some(ev) = v.get("event") else {
            return out;
        };
        let index = ev.get("index").cloned().unwrap_or(Value::Null);
        match ev.get("type").and_then(Value::as_str) {
            Some("content_block_start") => {
                out.extend(self.flush());
                let cb = ev.get("content_block");
                if cb.and_then(|c| c.get("type")).and_then(Value::as_str) == Some("text") {
                    let text = cb
                        .and_then(|c| c.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    out.push(json!({
                        "type": "stream_event",
                        "event": {
                            "type": "content_block_start",
                            "index": index,
                            "content_block": { "type": "text", "text": text },
                        },
                        "parent_tool_use_id": null,
                    }));
                }
            }
            Some("content_block_delta") => {
                let delta = ev.get("delta");
                if delta.and_then(|d| d.get("type")).and_then(Value::as_str) != Some("text_delta") {
                    return out;
                }
                let Some(chunk) = delta.and_then(|d| d.get("text")).and_then(Value::as_str) else {
                    return out;
                };
                if chunk.is_empty() {
                    return out;
                }
                if self.pending.as_ref().is_some_and(|p| p.index != index) {
                    out.extend(self.flush());
                }
                let p = self.pending.get_or_insert_with(|| Pending {
                    index,
                    text: String::new(),
                    since: now,
                });
                p.text.push_str(chunk);
                if p.text.len() >= REMOTE_DELTA_MAX_BYTES || now >= p.since + REMOTE_DELTA_WINDOW {
                    out.extend(self.flush());
                }
            }
            // The block is complete: what it still holds goes now, not a window later.
            Some("content_block_stop") => out.extend(self.flush()),
            _ => {}
        }
        out
    }

    /// The buffered text as one synthetic delta, leaving the buffer empty.
    pub(crate) fn flush(&mut self) -> Option<Value> {
        let p = self.pending.take()?;
        Some(json!({
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "index": p.index,
                "delta": { "type": "text_delta", "text": p.text },
            },
            "parent_tool_use_id": null,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(index: u64, kind: &str) -> String {
        json!({"type":"stream_event","event":{"type":"content_block_start","index":index,
            "content_block":{"type":kind,"text":""}},"parent_tool_use_id":null,"session_id":"s"})
        .to_string()
    }
    fn delta(index: u64, text: &str) -> String {
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":index,
            "delta":{"type":"text_delta","text":text}},"parent_tool_use_id":null})
        .to_string()
    }
    fn stop(index: u64) -> String {
        json!({"type":"stream_event","event":{"type":"content_block_stop","index":index},
            "parent_tool_use_id":null})
        .to_string()
    }
    fn texts(events: &[Value]) -> Vec<String> {
        events
            .iter()
            .map(|e| match e["event"]["type"].as_str().unwrap() {
                "content_block_start" => format!("start:{}", e["event"]["index"]),
                _ => e["event"]["delta"]["text"].as_str().unwrap().to_string(),
            })
            .collect()
    }

    #[test]
    fn deltas_of_one_block_merge_until_the_window_elapses() {
        let t0 = Instant::now();
        let mut d = RemoteDeltas::default();
        assert_eq!(texts(&d.on_line(&start(0, "text"), t0)), ["start:0"]);
        assert!(d.on_line(&delta(0, "Hel"), t0).is_empty());
        assert!(d
            .on_line(&delta(0, "lo"), t0 + Duration::from_millis(30))
            .is_empty());
        assert_eq!(d.deadline(), Some(t0 + REMOTE_DELTA_WINDOW));
        // The window is up: this delta goes out with what was buffered.
        let out = d.on_line(&delta(0, " world"), t0 + REMOTE_DELTA_WINDOW);
        assert_eq!(texts(&out), ["Hello world"]);
        assert_eq!(d.deadline(), None);
    }

    #[test]
    fn a_stop_or_a_new_block_flushes_in_order() {
        let t0 = Instant::now();
        let mut d = RemoteDeltas::default();
        d.on_line(&start(0, "text"), t0);
        d.on_line(&delta(0, "a"), t0);
        assert_eq!(texts(&d.on_line(&stop(0), t0)), ["a"]);
        d.on_line(&delta(1, "b"), t0);
        assert_eq!(texts(&d.on_line(&start(2, "text"), t0)), ["b", "start:2"]);
        d.on_line(&delta(2, "c"), t0);
        assert_eq!(texts(&[d.flush().unwrap()]), ["c"]);
        assert!(d.flush().is_none());
    }

    #[test]
    fn only_main_thread_text_is_forwarded() {
        let t0 = Instant::now();
        let mut d = RemoteDeltas::default();
        // Thinking / tool blocks open nothing.
        assert!(d.on_line(&start(0, "thinking"), t0).is_empty());
        assert!(d.on_line(&start(1, "tool_use"), t0).is_empty());
        let thinking = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
            "delta":{"type":"thinking_delta","thinking":"hmm"}},"parent_tool_use_id":null});
        let json_delta = json!({"type":"stream_event","event":{"type":"content_block_delta","index":1,
            "delta":{"type":"input_json_delta","partial_json":"{\"a\""}},"parent_tool_use_id":null});
        let subagent = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
            "delta":{"type":"text_delta","text":"sub"}},"parent_tool_use_id":"toolu_1"});
        for l in [thinking, json_delta, subagent] {
            assert!(d.on_line(&l.to_string(), t0).is_empty());
        }
        assert!(d.flush().is_none());
        assert!(d.on_line("not json", t0).is_empty());
    }

    #[test]
    fn a_large_burst_flushes_before_the_window() {
        let t0 = Instant::now();
        let mut d = RemoteDeltas::default();
        let big = "x".repeat(REMOTE_DELTA_MAX_BYTES);
        assert_eq!(d.on_line(&delta(0, &big), t0).len(), 1);
    }

    /// Frame / byte budget for a typical answer: ~2 400 chars streamed as the
    /// CLI does (one delta per token chunk, ~45 chunks/s of ~4–12 chars).
    #[test]
    fn a_typical_answer_needs_a_fraction_of_the_frames() {
        let t0 = Instant::now();
        let mut d = RemoteDeltas::default();
        let words = "The redirect is read before the session cookie is written, so ";
        let mut raw = (0usize, 0usize);
        let mut sent = (0usize, 0usize);
        fn count(events: Vec<Value>, sent: &mut (usize, usize)) {
            for e in events {
                sent.0 += 1;
                sent.1 += e.to_string().len();
            }
        }
        count(d.on_line(&start(0, "text"), t0), &mut sent);
        let mut ms = 0u64;
        for i in 0..240 {
            let chunk = &words[(i * 7) % 50..(i * 7) % 50 + 4 + i % 9];
            let l = delta(0, chunk);
            raw.0 += 1;
            raw.1 += l.len();
            ms += 22;
            count(d.on_line(&l, t0 + Duration::from_millis(ms)), &mut sent);
        }
        count(
            d.on_line(&stop(0), t0 + Duration::from_millis(ms)),
            &mut sent,
        );
        let secs = ms as f64 / 1000.0;
        eprintln!(
            "raw: {} deltas ({:.0}/s, {:.0} B/s); coalesced: {} events ({:.1}/s, {:.0} B/s)",
            raw.0,
            raw.0 as f64 / secs,
            raw.1 as f64 / secs,
            sent.0,
            sent.0 as f64 / secs,
            sent.1 as f64 / secs
        );
        assert!(sent.0 * 3 < raw.0, "{} events for {} deltas", sent.0, raw.0);
        assert!(sent.0 as f64 / secs <= 1000.0 / REMOTE_DELTA_WINDOW.as_millis() as f64 + 1.0);
    }
}
