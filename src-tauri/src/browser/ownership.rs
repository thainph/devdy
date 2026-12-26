//! Tab ownership registry + persistence (plan §4.3 "Tab lifecycle").
//!
//! `targetId → {run_id, last_active_at}` for the current Chrome process
//! (`chrome_instance` = the browser ws GUID from `DevToolsActivePort`). Saved to
//! `<app data>/browser/ownership.json` without URLs (they can carry OTP/OAuth
//! codes). Restored by exact targetId only when the adopted Chrome is the same
//! instance; after a Chrome restart nothing is claimed automatically.

use super::scope::Ownership;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    run_id: String,
    /// Chrome process generation (per Devdy session) the claim was made in.
    generation: u64,
    /// Wall clock (ms) of the last activity, for ordering, GC and persistence.
    last_active_at: u64,
}

/// One persisted tab. Field names as in the plan; never a URL.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedTab {
    #[serde(rename = "targetId")]
    pub target_id: String,
    pub run_id: String,
    pub chrome_instance: String,
    pub last_active_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileShape {
    #[serde(default)]
    tabs: Vec<PersistedTab>,
}

#[derive(Debug, Default)]
pub struct OwnershipRegistry {
    records: HashMap<String, Record>,
    chrome_instance: Option<String>,
    generation: u64,
    path: Option<PathBuf>,
    dirty: bool,
    /// Live gateway connections per run.
    connections: HashMap<String, usize>,
    /// When each run's last connection ended (ms).
    last_disconnect: HashMap<String, u64>,
}

impl OwnershipRegistry {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            ..Default::default()
        }
    }

    /// A Chrome process became current (launched or adopted). Restores the
    /// persisted records of that same instance by exact targetId; anything else
    /// is dropped (Chrome restarted: new targetIds, no URL-based claiming).
    pub fn attach_instance(&mut self, instance: &str, generation: u64) {
        self.generation = generation;
        if self.chrome_instance.as_deref() == Some(instance) {
            return;
        }
        let persisted = self.path.as_deref().map(load).unwrap_or_default();
        self.records = restore(persisted, instance, generation);
        self.chrome_instance = Some(instance.to_string());
        self.dirty = true;
    }

    /// Chrome exited: its targetIds are gone for good.
    pub fn detach_instance(&mut self) {
        self.records.clear();
        self.chrome_instance = None;
        self.dirty = true;
    }

    pub fn is_owned(&self, target_id: &str) -> bool {
        self.records.contains_key(target_id)
    }

    /// Every owned target of `run_id`.
    pub fn tabs_of(&self, run_id: &str) -> Vec<String> {
        self.owned_by_recent_first(run_id)
    }

    /// All run-owned target ids.
    pub fn all_owned(&self) -> Vec<String> {
        self.records.keys().cloned().collect()
    }

    /// `(run_id, tabs)` for every run with tabs, sorted by run id.
    pub fn run_counts(&self) -> Vec<(String, usize)> {
        let mut m: HashMap<&str, usize> = HashMap::new();
        for r in self.records.values() {
            *m.entry(r.run_id.as_str()).or_default() += 1;
        }
        let mut v: Vec<(String, usize)> = m.into_iter().map(|(k, n)| (k.to_string(), n)).collect();
        v.sort();
        v
    }

    /// Drop every record of `run_id`, returning its target ids.
    pub fn forget_run(&mut self, run_id: &str) -> Vec<String> {
        let ids = self.tabs_of(run_id);
        for id in &ids {
            self.records.remove(id);
        }
        self.connections.remove(run_id);
        self.last_disconnect.remove(run_id);
        if !ids.is_empty() {
            self.dirty = true;
        }
        ids
    }

    /// Keep only records whose target still exists (after a target listing).
    pub fn retain_existing(&mut self, alive: &HashSet<String>) {
        let before = self.records.len();
        self.records.retain(|id, _| alive.contains(id));
        if self.records.len() != before {
            self.dirty = true;
        }
    }

    pub fn connection_opened(&mut self, run_id: &str) {
        *self.connections.entry(run_id.to_string()).or_default() += 1;
    }

    pub fn connection_closed(&mut self, run_id: &str, now_ms: u64) {
        if let Some(n) = self.connections.get_mut(run_id) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.connections.remove(run_id);
                self.last_disconnect.insert(run_id.to_string(), now_ms);
            }
        }
    }

    pub fn total_connections(&self) -> usize {
        self.connections.values().sum()
    }

    /// Tabs to close: runs without a live connection whose last activity (tab
    /// use or disconnect) is at least `after_ms` old. `after_ms == 0` = never.
    pub fn gc_candidates(&self, now_ms: u64, after_ms: u64) -> Vec<String> {
        if after_ms == 0 {
            return Vec::new();
        }
        let mut idle_since: HashMap<&str, u64> = HashMap::new();
        for r in self.records.values() {
            let e = idle_since.entry(r.run_id.as_str()).or_insert(0);
            *e = (*e).max(r.last_active_at);
        }
        for (run, t) in &self.last_disconnect {
            if let Some(e) = idle_since.get_mut(run.as_str()) {
                *e = (*e).max(*t);
            }
        }
        let stale: HashSet<&str> = idle_since
            .into_iter()
            .filter(|(run, since)| {
                !self.connections.contains_key(*run) && now_ms.saturating_sub(*since) >= after_ms
            })
            .map(|(run, _)| run)
            .collect();
        let mut v: Vec<String> = self
            .records
            .iter()
            .filter(|(_, r)| stale.contains(r.run_id.as_str()))
            .map(|(id, _)| id.clone())
            .collect();
        v.sort();
        v
    }

    pub fn snapshot(&self) -> Vec<PersistedTab> {
        let Some(inst) = &self.chrome_instance else {
            return Vec::new();
        };
        let mut v: Vec<PersistedTab> = self
            .records
            .iter()
            .map(|(id, r)| PersistedTab {
                target_id: id.clone(),
                run_id: r.run_id.clone(),
                chrome_instance: inst.clone(),
                last_active_at: r.last_active_at,
            })
            .collect();
        v.sort_by(|a, b| a.target_id.cmp(&b.target_id));
        v
    }

    /// Write `ownership.json` if anything changed since the last save.
    pub fn save_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if let Some(path) = &self.path {
            save(path, &self.snapshot());
        }
    }

    #[allow(dead_code)] // reached through `Ownership::touch` (called by scope.rs)
    fn set_active(&mut self, target_id: &str, ms: u64) {
        if let Some(r) = self.records.get_mut(target_id) {
            r.last_active_at = r.last_active_at.max(ms);
            self.dirty = true;
        }
    }
}

impl Ownership for OwnershipRegistry {
    fn owner(&self, target_id: &str) -> Option<String> {
        self.records.get(target_id).map(|r| r.run_id.clone())
    }

    fn claim(&mut self, target_id: &str, run_id: &str) {
        self.records.insert(
            target_id.to_string(),
            Record {
                run_id: run_id.to_string(),
                generation: self.generation,
                last_active_at: now_ms(),
            },
        );
        self.dirty = true;
    }

    fn claim_popup(&mut self, target_id: &str, run_id: &str, opener_id: &str) {
        // Just below the opener: the run's current tab stays first on reconnect
        // until the popup itself is used.
        let at = self
            .records
            .get(opener_id)
            .map(|r| r.last_active_at.saturating_sub(1))
            .unwrap_or(0);
        self.records.insert(
            target_id.to_string(),
            Record {
                run_id: run_id.to_string(),
                generation: self.generation,
                last_active_at: at,
            },
        );
        self.dirty = true;
    }

    fn release(&mut self, target_id: &str) {
        if self.records.remove(target_id).is_some() {
            self.dirty = true;
        }
    }

    fn touch(&mut self, target_id: &str, _now: Instant) {
        self.set_active(target_id, now_ms());
    }

    fn owned_by_recent_first(&self, run_id: &str) -> Vec<String> {
        let mut v: Vec<(&String, &Record)> = self
            .records
            .iter()
            .filter(|(_, r)| r.run_id == run_id)
            .collect();
        v.sort_by(|a, b| {
            b.1.last_active_at
                .cmp(&a.1.last_active_at)
                .then(a.0.cmp(b.0))
        });
        v.into_iter().map(|(id, _)| id.clone()).collect()
    }
}

/// Records of `instance` from a persisted list (exact targetId, same Chrome).
fn restore(
    persisted: Vec<PersistedTab>,
    instance: &str,
    generation: u64,
) -> HashMap<String, Record> {
    persisted
        .into_iter()
        .filter(|t| t.chrome_instance == instance)
        .map(|t| {
            (
                t.target_id,
                Record {
                    run_id: t.run_id,
                    generation,
                    last_active_at: t.last_active_at,
                },
            )
        })
        .collect()
}

fn load(path: &Path) -> Vec<PersistedTab> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<FileShape>(&b).ok())
        .map(|f| f.tabs)
        .unwrap_or_default()
}

fn save(path: &Path, tabs: &[PersistedTab]) {
    let Ok(bytes) = serde_json::to_vec_pretty(&FileShape {
        tabs: tabs.to_vec(),
    }) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Owner-only from the first byte, fsynced, then renamed into place.
    #[cfg(unix)]
    let _ = crate::durable::write_atomic_mode(path, bytes, 0o600);
    #[cfg(not(unix))]
    let _ = crate::durable::write_atomic(path, bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("devdy-own-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("ownership.json")
    }

    #[test]
    fn persists_without_urls_and_restores_by_exact_target_on_same_instance() {
        let path = tmp("restore");
        let mut a = OwnershipRegistry::new(Some(path.clone()));
        a.attach_instance("guid-1", 1);
        a.claim("T1", "run-a");
        a.claim("T2", "run-b");
        a.save_if_dirty();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"targetId\": \"T1\""));
        assert!(text.contains("\"chrome_instance\": \"guid-1\""));
        assert!(text.contains("\"last_active_at\""));
        assert!(!text.to_lowercase().contains("url"));

        // Devdy restart, same Chrome: restored by targetId.
        let mut b = OwnershipRegistry::new(Some(path.clone()));
        b.attach_instance("guid-1", 1);
        assert_eq!(b.owner("T1").as_deref(), Some("run-a"));
        assert_eq!(b.owner("T2").as_deref(), Some("run-b"));

        // Chrome restarted: nothing is claimed.
        let mut c = OwnershipRegistry::new(Some(path));
        c.attach_instance("guid-2", 2);
        assert!(c.owner("T1").is_none());
        assert!(c.run_counts().is_empty());
    }

    #[test]
    fn recent_first_and_counts() {
        let mut r = OwnershipRegistry::new(None);
        r.attach_instance("g", 1);
        r.claim("A", "run");
        r.claim("B", "run");
        r.claim("C", "other");
        r.set_active("A", now_ms() + 10_000);
        assert_eq!(
            r.owned_by_recent_first("run"),
            vec!["A".to_string(), "B".to_string()]
        );
        assert_eq!(r.run_counts(), vec![("other".into(), 1), ("run".into(), 2)]);
        r.release("A");
        assert_eq!(r.tabs_of("run"), vec!["B".to_string()]);
        assert_eq!(r.forget_run("run"), vec!["B".to_string()]);
        assert!(r.tabs_of("run").is_empty());
    }

    #[test]
    fn popups_rank_below_their_opener_until_used() {
        let mut r = OwnershipRegistry::new(None);
        r.attach_instance("g", 1);
        r.claim("opener", "run");
        r.records.get_mut("opener").unwrap().last_active_at = 1_000;
        r.claim("current", "run");
        r.set_active("current", now_ms() + 10_000);
        r.claim_popup("popup", "run", "opener");
        assert_eq!(r.records["popup"].last_active_at, 999);
        assert_eq!(
            r.owned_by_recent_first("run"),
            vec!["current", "opener", "popup"]
        );
        r.claim_popup("orphan", "run", "gone");
        assert_eq!(r.records["orphan"].last_active_at, 0);
        r.set_active("popup", now_ms() + 20_000);
        assert_eq!(r.owned_by_recent_first("run")[0], "popup");
        // A created tab is the newest.
        r.claim("created", "other");
        assert!(r.records["created"].last_active_at > 999);
    }

    #[test]
    fn gc_closes_tabs_of_disconnected_idle_runs_only() {
        let mut r = OwnershipRegistry::new(None);
        r.attach_instance("g", 1);
        r.claim("A", "idle");
        r.claim("B", "live");
        let t0 = now_ms();
        r.connection_opened("live");
        r.connection_opened("idle");
        r.connection_closed("idle", t0);
        let hour = 60 * 60 * 1000;
        assert!(r.gc_candidates(t0 + 1000, hour).is_empty());
        assert_eq!(r.gc_candidates(t0 + 2 * hour, hour), vec!["A".to_string()]);
        // 0 = never.
        assert!(r.gc_candidates(t0 + 100 * hour, 0).is_empty());
        r.connection_closed("live", t0 + hour);
        assert_eq!(
            r.gc_candidates(t0 + 2 * hour + 1, hour),
            vec!["A".to_string(), "B".to_string()]
        );
    }

    #[test]
    fn retain_existing_drops_dead_targets() {
        let mut r = OwnershipRegistry::new(None);
        r.attach_instance("g", 1);
        r.claim("A", "x");
        r.claim("B", "x");
        r.retain_existing(&HashSet::from(["B".to_string()]));
        assert_eq!(r.all_owned(), vec!["B".to_string()]);
        r.detach_instance();
        assert!(r.all_owned().is_empty());
    }
}
