//! Per-item versioning of the device pull sync: canonical content hashes, the hybrid logical
//! clock stamping the changes a sync records, the decision table and the history retention.
//! Pure logic (no DB, no Keychain); see `.workspace/docs/03-design/device-sync-versioning.md`.

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Canonical JSON: object keys sorted at every level, no whitespace. Two values that differ only
/// in key order serialize the same.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*k).clone()).to_string());
                out.push(':');
                write_canonical(&map[k.as_str()], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, v) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// SHA-256 (hex) of the canonical JSON of an item's synced fields.
pub fn content_hash(value: &Value) -> String {
    hex::encode(Sha256::digest(canonical_json(value).as_bytes()))
}

/// HMAC-SHA256 (hex) of an item holding a secret, under this install's key: a plain hash of a
/// token would let anyone reading SQLite test guesses offline. Prefixed so it never compares equal
/// to a plain [`content_hash`].
pub fn secret_hash(key: &[u8; 32], value: &Value) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(canonical_json(value).as_bytes());
    format!("h:{}", hex::encode(mac.finalize().into_bytes()))
}

/// Hybrid logical clock: versions `<13-digit ms>-<4-hex counter>-<first 8 of device id>`, strictly
/// increasing on one device even when the wall clock stalls or goes back, so lexicographic order
/// is time order; the device suffix keeps two devices' versions apart.
#[derive(Debug, Clone)]
pub struct Hlc {
    device: String,
    last_ms: u64,
    counter: u32,
}

impl Hlc {
    pub fn new(device_id: &str) -> Self {
        let device: String = device_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        Self {
            device: format!("{device:0<8}"),
            last_ms: 0,
            counter: 0,
        }
    }

    /// Never go below a version already handed out (e.g. read back from the DB at startup).
    pub fn observe(&mut self, version: &str) {
        let mut parts = version.splitn(3, '-');
        let (Some(ms), Some(counter)) = (parts.next(), parts.next()) else {
            return;
        };
        let (Ok(ms), Ok(counter)) = (ms.parse::<u64>(), u32::from_str_radix(counter, 16)) else {
            return;
        };
        if (ms, counter) > (self.last_ms, self.counter) {
            self.last_ms = ms;
            self.counter = counter;
        }
    }

    /// The next version at wall-clock time `now_ms`.
    pub fn next(&mut self, now_ms: u64) -> String {
        if now_ms > self.last_ms {
            self.last_ms = now_ms;
            self.counter = 0;
        } else if self.counter >= 0xffff {
            // Counter exhausted within one millisecond: borrow the next one.
            self.last_ms += 1;
            self.counter = 0;
        } else {
            self.counter += 1;
        }
        format!("{:013}-{:04x}-{}", self.last_ms, self.counter, self.device)
    }
}

/// Why an item needs the user's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictReason {
    /// Both sides changed it differently since the last sync.
    BothChanged,
    /// The source deleted it while it was edited here.
    DeletedThere,
    /// The source changed it while it was deleted here.
    DeletedHere,
    /// No sync recorded yet and the two copies differ.
    FirstSync,
    /// Taking the source's copy would break something only this machine has (the Google
    /// OAuth client, which this machine's own Google accounts are signed in with).
    BreaksLocal,
    /// Deleted here, unchanged on the source since the last sync: re-created unless the user
    /// keeps it deleted (then the base remembers that and it is not asked again).
    MissingHere,
}

/// What to do with one item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Nothing to write: unchanged on the source (also when deleted here: not re-created), or
    /// only here.
    Keep,
    /// Overwrite the local copy with the source's.
    Take,
    /// Create it here from the source.
    Create,
    /// Delete it here (the source deleted it, unchanged here).
    Delete,
    /// Renamed on the source: rename the local copy (unchanged here since the last sync) and
    /// take the source's fields, keeping its local id, secrets and links (see `plan::detect_renames`).
    Rename,
    /// Equal on both sides: only the base is recorded.
    RecordBase,
    /// Gone on both sides: the base is dropped.
    Forget,
    Conflict(ConflictReason),
}

/// The decision table. `a` = the source's hash (`None`: not in its bundle), `b` = the local one
/// (`None`: not here), `base` = the hash agreed at the last sync for the source and `local_base`
/// the local hash right after it (`None`: same as `base`). Only call it for a category the source
/// sent: a category it did not send is skipped entirely. `deletes` is false for kinds that are never
/// deleted by a sync (projects, settings, Slack threads): a source deletion is then ignored.
/// `diverged`: the last sync kept the local copy over the source's (a conflict resolved "keep
/// local", or an undo): any later change or deletion on the source is then asked, never applied.
pub fn decide(
    base: Option<&str>,
    local_base: Option<&str>,
    diverged: bool,
    a: Option<&str>,
    b: Option<&str>,
    deletes: bool,
) -> Decision {
    use ConflictReason::*;
    use Decision::*;
    let Some(base) = base else {
        return match (a, b) {
            (Some(_), None) => Create,
            (Some(a), Some(b)) if a == b => RecordBase,
            (Some(_), Some(_)) => Conflict(FirstSync),
            // Only here (never touched), or nowhere.
            (None, _) => Keep,
        };
    };
    let b_base = local_base.unwrap_or(base);
    match (a, b) {
        // Deleted here only: brought back (asked), unless a sync already kept it deleted.
        (Some(a), None) if a == base && deletes && !diverged => Conflict(MissingHere),
        (Some(a), _) if a == base => Keep,
        (Some(_), None) => Conflict(DeletedHere),
        (Some(_), Some(b)) if b == b_base && !diverged => Take,
        (Some(a), Some(b)) if a == b => RecordBase,
        (Some(_), Some(_)) => Conflict(BothChanged),
        (None, None) => Forget,
        (None, Some(_)) if !deletes => Keep,
        (None, Some(b)) if b == b_base && !diverged => Delete,
        (None, Some(_)) => Conflict(DeletedThere),
    }
}

/// Undo history kept: entries of the last 3 days, at most 5.
pub const HISTORY_MAX_ENTRIES: usize = 5;
pub const HISTORY_MAX_AGE_MS: i64 = 3 * 24 * 3600 * 1000;

/// Ids of the history entries to prune. `entries` are `(id, at in ms)`, any order.
pub fn entries_to_prune(entries: &[(String, i64)], now_ms: i64) -> Vec<String> {
    let mut sorted: Vec<&(String, i64)> = entries.iter().collect();
    // Newest first; ties broken by id so the result is stable.
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    sorted
        .into_iter()
        .enumerate()
        .filter(|(i, (_, at))| *i >= HISTORY_MAX_ENTRIES || now_ms - at > HISTORY_MAX_AGE_MS)
        .map(|(_, (id, _))| id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::ConflictReason::*;
    use super::Decision::*;
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_json_ignores_key_order_and_hashes_the_same() {
        let a = json!({ "b": 1, "a": { "y": [1, { "q": 2, "p": "x" }], "x": null } });
        let b = json!({ "a": { "x": null, "y": [1, { "p": "x", "q": 2 }] }, "b": 1 });
        assert_eq!(
            canonical_json(&a),
            r#"{"a":{"x":null,"y":[1,{"p":"x","q":2}]},"b":1}"#
        );
        assert_eq!(content_hash(&a), content_hash(&b));
        // Array order is content.
        assert_ne!(content_hash(&json!([1, 2])), content_hash(&json!([2, 1])));
        // Keys with characters needing escapes stay unambiguous.
        assert_eq!(canonical_json(&json!({ "a\"b": "c" })), r#"{"a\"b":"c"}"#);
        assert_eq!(content_hash(&a).len(), 64);
    }

    #[test]
    fn secret_hash_is_keyed_and_never_a_plain_hash() {
        let v = json!({ "token": "ghp_x" });
        let k1 = [1u8; 32];
        let k2 = [2u8; 32];
        assert_eq!(
            secret_hash(&k1, &v),
            secret_hash(&k1, &json!({ "token": "ghp_x" }))
        );
        assert_ne!(secret_hash(&k1, &v), secret_hash(&k2, &v));
        assert_ne!(
            secret_hash(&k1, &v),
            secret_hash(&k1, &json!({ "token": "ghp_y" }))
        );
        let h = secret_hash(&k1, &v);
        assert!(h.starts_with("h:") && !h.contains(&content_hash(&v)));
        // RFC 4231 test case 2 ("Jefe"), through the same primitive.
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(b"Jefe").unwrap();
        mac.update(b"what do ya want for nothing?");
        assert_eq!(
            hex::encode(mac.finalize().into_bytes()),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn hlc_versions_are_ordered_and_unique() {
        let mut clock = Hlc::new("a1b2c3d4-e5f6");
        let v1 = clock.next(1_700_000_000_000);
        assert_eq!(v1, "1700000000000-0000-a1b2c3d4");
        // Same millisecond, and a clock going back: still increasing.
        let v2 = clock.next(1_700_000_000_000);
        let v3 = clock.next(1_600_000_000_000);
        let v4 = clock.next(1_700_000_000_001);
        assert!(v1 < v2 && v2 < v3 && v3 < v4, "{v1} {v2} {v3} {v4}");
        assert_eq!(v3, "1700000000000-0002-a1b2c3d4");
        // A thousand in the same ms: all distinct, all ordered.
        let mut all: Vec<String> = (0..1000).map(|_| clock.next(5)).collect();
        let sorted = {
            let mut s = all.clone();
            s.sort();
            s
        };
        assert_eq!(all, sorted);
        all.dedup();
        assert_eq!(all.len(), 1000);
        // Restarted clock continues after a version read back.
        let mut fresh = Hlc::new("a1b2c3d4");
        fresh.observe(&v4);
        assert!(fresh.next(1) > v4);
        // Two devices at the same instant differ.
        assert_ne!(Hlc::new("aaaa").next(9), Hlc::new("bbbb").next(9));
        // Counter overflow borrows the next millisecond.
        let mut c = Hlc::new("x");
        c.observe("0000000000010-ffff-x0000000");
        assert_eq!(c.next(10), "0000000000011-0000-x0000000");
    }

    // One test per row of the decision table (A = source, B = here).
    #[test]
    fn a_same_keeps_b_whatever_b_did() {
        assert_eq!(
            decide(Some("h0"), None, false, Some("h0"), Some("h0"), true),
            Keep
        );
        assert_eq!(
            decide(Some("h0"), None, false, Some("h0"), Some("hb"), true),
            Keep
        );
    }

    #[test]
    fn a_changed_b_same_takes_a() {
        assert_eq!(
            decide(Some("h0"), None, false, Some("ha"), Some("h0"), true),
            Take
        );
        // B's own hash right after the last sync counts as "same".
        assert_eq!(
            decide(Some("h0"), Some("l0"), false, Some("ha"), Some("l0"), true),
            Take
        );
    }

    #[test]
    fn both_changed_to_the_same_only_records_the_base() {
        assert_eq!(
            decide(Some("h0"), None, false, Some("h1"), Some("h1"), true),
            RecordBase
        );
    }

    #[test]
    fn both_changed_differently_is_a_conflict() {
        assert_eq!(
            decide(Some("h0"), None, false, Some("ha"), Some("hb"), true),
            Conflict(BothChanged)
        );
        assert_eq!(
            decide(Some("h0"), Some("l0"), false, Some("ha"), Some("h0"), true),
            Conflict(BothChanged)
        );
    }

    #[test]
    fn a_deleted_b_same_deletes_here() {
        assert_eq!(
            decide(Some("h0"), None, false, None, Some("h0"), true),
            Delete
        );
    }

    #[test]
    fn a_deleted_b_changed_is_a_conflict() {
        assert_eq!(
            decide(Some("h0"), None, false, None, Some("hb"), true),
            Conflict(DeletedThere)
        );
    }

    #[test]
    fn a_same_b_deleted_is_asked_unless_kept_deleted_before() {
        // Deleted here, unchanged there: re-created by default (the user can keep it deleted).
        assert_eq!(
            decide(Some("h0"), None, false, Some("h0"), None, true),
            Conflict(MissingHere)
        );
        // Kept deleted at an earlier sync (diverged), or a kind a sync never deletes: left alone.
        assert_eq!(decide(Some("h0"), None, true, Some("h0"), None, true), Keep);
        assert_eq!(
            decide(Some("h0"), None, false, Some("h0"), None, false),
            Keep
        );
        // A changed meanwhile: the user decides (re-create or keep it deleted).
        assert_eq!(
            decide(Some("h0"), None, false, Some("ha"), None, true),
            Conflict(DeletedHere)
        );
        assert_eq!(decide(Some("h0"), None, false, None, None, true), Forget);
    }

    #[test]
    fn new_on_a_is_created() {
        assert_eq!(decide(None, None, false, Some("ha"), None, true), Create);
    }

    #[test]
    fn first_sync_equal_records_the_base() {
        assert_eq!(
            decide(None, None, false, Some("h"), Some("h"), true),
            RecordBase
        );
    }

    #[test]
    fn first_sync_different_is_a_conflict() {
        assert_eq!(
            decide(None, None, false, Some("ha"), Some("hb"), true),
            Conflict(FirstSync)
        );
    }

    #[test]
    fn only_here_is_never_touched_and_never_deleting_kinds_ignore_deletions() {
        assert_eq!(decide(None, None, false, None, Some("hb"), true), Keep);
        assert_eq!(
            decide(Some("h0"), None, false, None, Some("h0"), false),
            Keep
        );
        assert_eq!(
            decide(Some("h0"), None, false, None, Some("hb"), false),
            Keep
        );
    }

    #[test]
    fn a_kept_local_copy_is_never_overwritten_or_deleted_later() {
        // Base after "keep local": hash = A1, local = B1, diverged.
        let d = |a, b| decide(Some("a1"), Some("b1"), true, a, b, true);
        assert_eq!(d(Some("a1"), Some("b1")), Keep);
        assert_eq!(d(Some("a1"), None), Keep);
        assert_eq!(d(Some("a2"), Some("b1")), Conflict(BothChanged));
        assert_eq!(d(None, Some("b1")), Conflict(DeletedThere));
        assert_eq!(d(Some("a2"), None), Conflict(DeletedHere));
        assert_eq!(d(Some("b1"), Some("b1")), RecordBase);
        assert_eq!(d(None, None), Forget);
        // Same base without divergence: the usual automatic take / delete.
        assert_eq!(
            decide(Some("a1"), Some("b1"), false, Some("a2"), Some("b1"), true),
            Take
        );
        assert_eq!(
            decide(Some("a1"), Some("b1"), false, None, Some("b1"), true),
            Delete
        );
    }

    #[test]
    fn retention_keeps_three_days_and_five_entries() {
        let day = 24 * 3600 * 1000;
        let now = 10 * day;
        let e = |id: &str, at: i64| (id.to_string(), at);
        // Seven recent ones: the two oldest go.
        let entries: Vec<(String, i64)> = (0..7)
            .map(|i| e(&format!("r{i}"), now - i * 1000))
            .collect();
        let mut pruned = entries_to_prune(&entries, now);
        pruned.sort();
        assert_eq!(pruned, vec!["r5".to_string(), "r6".to_string()]);
        // Older than 3 days goes even when there are few.
        let entries = vec![
            e("new", now - day),
            e("edge", now - 3 * day),
            e("old", now - 3 * day - 1),
        ];
        assert_eq!(entries_to_prune(&entries, now), vec!["old".to_string()]);
        assert!(entries_to_prune(&[], now).is_empty());
    }
}
