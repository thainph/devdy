//! Analyse a pulled bundle against this machine and the base of the last sync, then apply only
//! what the decision table (and the user, for conflicts) decided; record an undo history.
//! Everything happens on the pulling device: the source is never written to.
//!
//! - `analyze`: per item `(kind, key)`, compare the source's hash (A), the local one (B) and the
//!   base agreed at the last sync from that source (`device_sync_base`). A category the source did not
//!   send is skipped entirely (no deletion inferred, base untouched).
//! - `apply_plan`: writes the decided items through the backup's per-item writers, conflicts as
//!   the user chose (unchosen = keep local), skipping any item edited here since the analysis.
//!   Records the previous local copy of each written item (`device_sync_history_items`), then the new
//!   base: A's hash + B's hash right after the sync.
//! - `undo_sync`: puts those previous copies back (removing what the sync created), unless the
//!   item was edited since or a later sync touched it, and marks the base so the next sync sees
//!   the items as changed here (a conflict, never a silent re-take).

use crate::commands::settings_backup as backup;
use crate::db::Db;
use crate::device_sync::bundle::{collect_builtin_disabled, SyncCategories, SyncPayload};
use crate::device_sync::items::{
    changed_fields, extract_items, kind_info, kind_order, view_fields, Category, Item, KINDS,
};
use crate::device_sync::project_match::{self, LocalProjectView, ProjectMatchView, ProjectResolution};
use crate::device_sync::versioning::{decide, ConflictReason, Decision, Hlc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// What applying needs from the app. `app` is `None` only in unit tests: the parts that need it
/// (skill / rule library files, VPS keys, Slack fetch queue, UI events) are then skipped.
/// `secrets`: read / write the Keychain store (false in tests).
pub(crate) struct ApplyEnv<'a> {
    pub app: Option<&'a AppHandle>,
    pub app_data: Option<PathBuf>,
    pub secrets: bool,
}

impl<'a> ApplyEnv<'a> {
    pub fn for_app(app: &'a AppHandle) -> Self {
        Self {
            app: Some(app),
            app_data: app.path().app_data_dir().ok(),
            secrets: true,
        }
    }
}

pub(crate) type ItemKey = (String, String);

pub(crate) fn ikey(kind: &str, key: &str) -> ItemKey {
    (kind.to_string(), key.to_string())
}

pub(crate) fn sections_of(cats: &SyncCategories) -> backup::Sections {
    backup::Sections {
        settings: cats.settings,
        library: cats.skills_rules,
        mcp_servers: cats.mcp_servers,
        vps_servers: cats.vps_servers,
        accounts: cats.accounts,
        notes: cats.notes,
        todos: cats.todos,
        slack: cats.slack_threads,
        projects: cats.projects,
        secret_vault: cats.secret_notes,
        lenient: false,
    }
}

/// The categories both ticked here and sent by the source.
pub(crate) fn effective(ticked: &SyncCategories, sent: &SyncCategories) -> SyncCategories {
    let mut out = SyncCategories::default();
    for c in Category::ALL {
        if c.on(ticked) && c.on(sent) {
            set_category(&mut out, c);
        }
    }
    out
}

pub(crate) fn set_category(c: &mut SyncCategories, cat: Category) {
    match cat {
        Category::Todos => c.todos = true,
        Category::Notes => c.notes = true,
        Category::SecretNotes => c.secret_notes = true,
        Category::SlackThreads => c.slack_threads = true,
        Category::SkillsRules => c.skills_rules = true,
        Category::Projects => c.projects = true,
        Category::Settings => c.settings = true,
        Category::McpServers => c.mcp_servers = true,
        Category::VpsServers => c.vps_servers = true,
        Category::Accounts => c.accounts = true,
    }
}

/// This machine's items of `cats`, by `(kind, key)`.
pub(crate) async fn local_items(
    env: &ApplyEnv<'_>,
    db: &Db,
    cats: &SyncCategories,
    hmac: &[u8; 32],
) -> Result<HashMap<ItemKey, Item>, String> {
    // An unreadable local skill / rule reads as missing here rather than failing the sync.
    let sections = backup::Sections {
        lenient: true,
        ..sections_of(cats)
    };
    let (bundle, secret) =
        backup::collect_sections_in(db, env.app_data.as_deref(), "", env.secrets, sections).await?;
    let builtin = if cats.projects {
        collect_builtin_disabled(db).await?
    } else {
        BTreeMap::new()
    };
    Ok(index(extract_items(&bundle, &secret, &builtin, cats, hmac)))
}

fn index(items: Vec<Item>) -> HashMap<ItemKey, Item> {
    items.into_iter().map(|i| (ikey(i.kind, &i.key), i)).collect()
}

// ---- Base ----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BaseRow {
    pub hash: String,
    pub local_hash: Option<String>,
    /// The last sync kept the local copy over the source's: later source changes are asked.
    pub diverged: bool,
}

pub(crate) async fn load_base(db: &Db, source: &str) -> Result<HashMap<ItemKey, BaseRow>, String> {
    let rows: Vec<(String, String, String, Option<String>, i64)> = sqlx::query_as(
        "SELECT kind, key, hash, local_hash, diverged FROM device_sync_base WHERE source_device_id = ?",
    )
    .bind(source)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(|(kind, key, hash, local_hash, diverged)| {
            ((kind, key), BaseRow { hash, local_hash, diverged: diverged != 0 })
        })
        .collect())
}

/// Highest version handed out on this machine, so the clock never goes back after a restart.
pub(crate) async fn seeded_clock(db: &Db, device_id: &str) -> Hlc {
    let mut clock = Hlc::new(device_id);
    for sql in [
        "SELECT MAX(version) FROM device_sync_base",
        "SELECT MAX(version) FROM device_sync_history_items",
    ] {
        if let Ok(Some(v)) = sqlx::query_scalar::<_, Option<String>>(sql).fetch_one(db).await {
            clock.observe(&v);
        }
    }
    clock
}

pub(crate) fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis().max(0) as u64
}

// ---- Plan ----------------------------------------------------------------------

/// Which copy a conflict keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    A,
    B,
}

pub(crate) struct PlannedItem {
    pub kind: &'static str,
    pub key: String,
    pub label: String,
    pub decision: Decision,
    pub a: Option<Item>,
    pub b: Option<Item>,
    pub had_base: bool,
    /// The last sync kept the local copy (see [`BaseRow::diverged`]).
    pub diverged: bool,
    /// What else deleting it here would change (group memberships, project links).
    pub impact: Vec<Impact>,
}

/// Something a deletion would change besides the item itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Impact {
    /// `skillGroup`, `ruleGroup` (membership) or `project` (link).
    pub kind: String,
    pub name: String,
}

/// An analysed pull waiting for the user. Holds the opened bundle (secrets included): only in
/// memory, dropped on apply / discard / expiry.
pub(crate) struct Plan {
    pub id: String,
    pub source_device_id: String,
    pub source_alias: String,
    /// Categories ticked here AND sent by the source: the only ones applied.
    pub cats: SyncCategories,
    /// Ticked here, not sent by the source (an older Devdy, or nothing of it there).
    pub not_sent: Vec<Category>,
    pub items: Vec<PlannedItem>,
    pub first_sync: bool,
    pub payload: SyncPayload,
    /// What was ticked here (to analyse again after a project choice).
    pub ticked: SyncCategories,
    /// How the source's projects matched local ones (the payload is already rewritten by it).
    pub projects: ProjectResolution,
}

/// Build the plan (no I/O): `local` are this machine's items of `cats`, `base` the last sync's.
pub(crate) fn build_plan(
    payload: SyncPayload,
    ticked: &SyncCategories,
    source_device_id: &str,
    source_alias: &str,
    local: HashMap<ItemKey, Item>,
    base: &HashMap<ItemKey, BaseRow>,
    hmac: &[u8; 32],
) -> Plan {
    let cats = effective(ticked, &payload.categories);
    let not_sent = Category::ALL
        .into_iter()
        .filter(|c| c.on(ticked) && !c.on(&payload.categories))
        .collect();
    let incoming = index(extract_items(
        &payload.bundle,
        &payload.secrets,
        &payload.builtin_mcp_disabled,
        &cats,
        hmac,
    ));
    let mut keys: BTreeSet<ItemKey> = BTreeSet::new();
    keys.extend(incoming.keys().cloned());
    keys.extend(local.keys().cloned());
    keys.extend(
        base.keys()
            .filter(|(kind, _)| kind_info(kind).is_some_and(|k| k.category.on(&cats)))
            .cloned(),
    );
    // A kind the source sent empty although the last sync had some: more likely a problem on the
    // source (fresh install, failed read) than a wish to wipe this machine — ask, don't delete.
    let sent_empty: HashSet<&str> = KINDS
        .iter()
        .filter(|k| k.category.on(&cats))
        .filter(|k| !incoming.keys().any(|(kind, _)| kind == k.kind))
        .filter(|k| base.keys().any(|(kind, _)| kind == k.kind))
        .map(|k| k.kind)
        .collect();

    let all_projects_resolved = payload.bundle.projects.iter().all(|e| e.local_id.is_some() || e.create);
    // Source project ids this sync creates here (Projects applied).
    let creating: HashSet<String> = if cats.projects {
        payload.bundle.projects.iter().filter(|e| e.create).map(|e| e.id.clone()).collect()
    } else {
        HashSet::new()
    };
    let mut local = local;
    let mut incoming = incoming;
    let mut items = Vec::new();
    for (kind, key) in keys {
        let Some(info) = kind_info(&kind) else { continue };
        let a = incoming.remove(&(kind.clone(), key.clone()));
        let b = local.remove(&(kind.clone(), key.clone()));
        let row = base.get(&(kind.clone(), key.clone()));
        let mut decision = decide(
            row.map(|r| r.hash.as_str()),
            row.and_then(|r| r.local_hash.as_deref()),
            row.is_some_and(|r| r.diverged),
            a.as_ref().map(|i| i.hash.as_str()),
            b.as_ref().map(|i| i.hash.as_str()),
            info.deletes,
        );
        if decision == Decision::Delete && sent_empty.contains(info.kind) {
            decision = Decision::Conflict(ConflictReason::DeletedThere);
        }
        // A project gone from the source (every source project resolved, so it is not merely
        // unmatched): asked, keeping it suggested — never deleted silently, never ignored.
        if info.kind == "projects" && decision == Decision::Keep && a.is_none() && b.is_some() && row.is_some() && all_projects_resolved {
            decision = Decision::Conflict(ConflictReason::DeletedThere);
        }
        // An item that arrived without its project (not here yet) gets it once it resolves: the
        // first copy was written partially and recorded no base, and the project is the only
        // difference left.
        if decision == Decision::Conflict(ConflictReason::FirstSync) && relinks(a.as_ref(), b.as_ref(), &creating) {
            decision = Decision::Take;
        }
        let label = a
            .as_ref()
            .or(b.as_ref())
            .map(|i| i.label.clone())
            .unwrap_or_default();
        items.push(PlannedItem {
            kind: info.kind,
            key,
            label,
            decision,
            a,
            b,
            had_base: row.is_some(),
            diverged: row.is_some_and(|r| r.diverged),
            impact: Vec::new(),
        });
    }
    guard_google_client(&mut items);
    items.sort_by(|x, y| kind_order(x.kind).cmp(&kind_order(y.kind)).then_with(|| x.key.cmp(&y.key)));
    Plan {
        id: uuid::Uuid::new_v4().to_string(),
        source_device_id: source_device_id.to_string(),
        source_alias: source_alias.to_string(),
        first_sync: base.is_empty(),
        cats,
        not_sent,
        items,
        payload,
        ticked: ticked.clone(),
        projects: ProjectResolution::default(),
    }
}

/// Taking the source's Google OAuth client in place of this machine's own signs out the Google
/// accounts only this machine has (their refresh tokens belong to its client): never automatic,
/// it is asked, listing those accounts, and keeping the local client is suggested.
fn guard_google_client(items: &mut [PlannedItem]) {
    let local_only: Vec<Impact> = items
        .iter()
        .filter(|i| i.kind == "googleAccounts" && i.a.is_none() && i.b.is_some())
        .map(|i| Impact { kind: "googleAccount".to_string(), name: i.label.clone() })
        .collect();
    if local_only.is_empty() {
        return;
    }
    for item in items.iter_mut().filter(|i| i.kind == "googleClient") {
        let replaces = item.a.is_some() && item.b.is_some();
        if replaces && matches!(item.decision, Decision::Take | Decision::Conflict(_)) {
            if item.decision == Decision::Take {
                item.decision = Decision::Conflict(ConflictReason::BreaksLocal);
            }
            item.impact = local_only.clone();
        }
    }
}

/// A note / todo / Slack thread whose only difference is its project, unset here, while the
/// source's reference now resolves to a local project (or one this sync creates).
fn relinks(a: Option<&Item>, b: Option<&Item>, creating: &HashSet<String>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    if !matches!(a.kind, "notes" | "todos" | "slackThreads") || !b.proj["project"].is_null() || a.proj["project"].is_null() {
        return false;
    }
    let r = &a.entry["project"];
    let resolves = r["local_id"].is_string() || r["create"].as_str().is_some_and(|k| creating.contains(k));
    let without = |i: &Item| {
        let mut p = i.proj.clone();
        if let Some(m) = p.as_object_mut() {
            m.remove("project");
        }
        p
    };
    resolves && without(a) == without(b)
}

/// Analyse a pulled payload here: match its projects (`project_match`; `overrides` are the
/// user's choices of this dialog, on top of the remembered mapping), read this machine's items
/// and the base, build the plan and mark the deletions that would ripple. Nothing is written.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_plan(
    env: &ApplyEnv<'_>,
    db: &Db,
    mut payload: SyncPayload,
    ticked: &SyncCategories,
    source_device_id: &str,
    source_alias: &str,
    hmac: &[u8; 32],
    overrides: &BTreeMap<String, Option<String>>,
) -> Result<Plan, String> {
    // Project paths move from the source's home to this one's (used only for a project created
    // here; paths are never compared). Done once: a re-analysis finds no home left to move from.
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
    backup::remap_bundle_paths(&mut payload.bundle, home.as_deref());
    payload.bundle.home_dir = None;
    let projects = project_match::resolve_against(db, source_device_id, &mut payload, overrides).await?;
    let cats = effective(ticked, &payload.categories);
    let local = local_items(env, db, &cats, hmac).await?;
    let base = load_base(db, source_device_id).await?;
    let mut plan = build_plan(payload, ticked, source_device_id, source_alias, local, &base, hmac);
    plan.projects = projects;
    // A deletion that would also change memberships / project links is asked, never automatic.
    mark_dependents(db, &mut plan).await?;
    Ok(plan)
}

/// A deletion the source asks for that would also change other local data (group memberships,
/// project links) is never automatic: it becomes a conflict listing what else would change.
pub(crate) async fn mark_dependents(db: &Db, plan: &mut Plan) -> Result<(), String> {
    for item in plan.items.iter_mut() {
        let deleting = item.a.is_none()
            && item.b.is_some()
            && matches!(item.decision, Decision::Delete | Decision::Conflict(ConflictReason::DeletedThere));
        if !deleting {
            continue;
        }
        item.impact = crate::device_sync::apply::impact_of(db, item.kind, &item.key).await?;
        if item.decision == Decision::Delete && !item.impact.is_empty() {
            item.decision = Decision::Conflict(ConflictReason::DeletedThere);
        }
    }
    Ok(())
}

// ---- What the UI gets ----------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryPlan {
    pub category: String,
    pub create: u32,
    pub take: u32,
    pub delete: u32,
    /// Changed here only: the local copy stays.
    pub keep: u32,
    pub unchanged: u32,
    /// Deleted here, unchanged there: not re-created.
    pub stay_deleted: u32,
    pub conflicts: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SideView {
    pub fields: BTreeMap<String, String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictView {
    /// `kind/key`, the key of `choices` in `device_sync_apply`.
    pub id: String,
    pub kind: String,
    pub category: String,
    pub key: String,
    pub label: String,
    pub reason: ConflictReason,
    /// `None`: deleted (or never there) on that side.
    pub a: Option<SideView>,
    pub b: Option<SideView>,
    /// Fields whose text differs.
    pub changed: Vec<String>,
    pub suggested: Side,
    /// The item holds a secret (never shown); `secret_differs` tells whether it differs.
    pub secret: bool,
    pub secret_differs: bool,
    /// What else deleting it here would change (only when the source deleted it).
    pub impact: Vec<Impact>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanSummary {
    pub plan_id: String,
    pub source_device_id: String,
    pub source_alias: String,
    pub first_sync: bool,
    pub categories: Vec<CategoryPlan>,
    pub not_sent: Vec<String>,
    pub conflicts: Vec<ConflictView>,
    /// The source's projects and the local project each applies to; the ones that need a choice
    /// first. Empty when the bundle names no project.
    pub projects: Vec<ProjectMatchView>,
    /// This machine's projects, to pick from.
    pub local_projects: Vec<LocalProjectView>,
}

pub(crate) fn conflict_id(kind: &str, key: &str) -> String {
    format!("{kind}/{key}")
}

/// Suggested side: the newer `updated_at` when both sides have one, else A for a first sync and
/// the local copy otherwise (never a silent loss of a local edit).
fn suggested(reason: ConflictReason, a: Option<&Item>, b: Option<&Item>) -> Side {
    match (a.and_then(|i| i.updated_at.as_deref()), b.and_then(|i| i.updated_at.as_deref())) {
        (Some(x), Some(y)) if x != y && a.is_some() && b.is_some() => {
            if x > y {
                Side::A
            } else {
                Side::B
            }
        }
        _ if reason == ConflictReason::FirstSync => Side::A,
        _ => Side::B,
    }
}

impl Plan {
    pub fn summary(&self) -> PlanSummary {
        let mut by_cat: BTreeMap<usize, CategoryPlan> = BTreeMap::new();
        let mut conflicts = Vec::new();
        for item in &self.items {
            let Some(info) = kind_info(item.kind) else { continue };
            let pos = Category::ALL.iter().position(|c| *c == info.category).unwrap_or(0);
            let c = by_cat.entry(pos).or_insert_with(|| CategoryPlan {
                category: info.category.key().to_string(),
                ..Default::default()
            });
            match item.decision {
                Decision::Create => c.create += 1,
                Decision::Take => c.take += 1,
                Decision::Delete => c.delete += 1,
                Decision::RecordBase => c.unchanged += 1,
                Decision::Keep => match (&item.a, &item.b) {
                    (Some(_), None) => c.stay_deleted += 1,
                    (Some(a), Some(b)) if a.hash == b.hash => c.unchanged += 1,
                    (Some(_), Some(_)) => c.keep += 1,
                    (None, Some(_)) if item.had_base => c.keep += 1,
                    _ => {}
                },
                Decision::Forget => {}
                Decision::Conflict(reason) => {
                    c.conflicts += 1;
                    let view = |i: &Item| SideView {
                        fields: view_fields(i),
                        updated_at: i.updated_at.clone(),
                    };
                    let a = item.a.as_ref().map(view);
                    let b = item.b.as_ref().map(view);
                    let empty = BTreeMap::new();
                    let changed = changed_fields(
                        a.as_ref().map_or(&empty, |v| &v.fields),
                        b.as_ref().map_or(&empty, |v| &v.fields),
                    );
                    let tag = |i: &Option<Item>| i.as_ref().and_then(|i| i.secret_tag.clone());
                    let secret = tag(&item.a).is_some() || tag(&item.b).is_some();
                    conflicts.push(ConflictView {
                        id: conflict_id(item.kind, &item.key),
                        kind: item.kind.to_string(),
                        category: info.category.key().to_string(),
                        key: item.key.clone(),
                        label: item.label.clone(),
                        reason,
                        a,
                        b,
                        changed,
                        // A copy kept on purpose, or a deletion that would ripple: keep local.
                        suggested: if item.diverged || !item.impact.is_empty() {
                            Side::B
                        } else {
                            suggested(reason, item.a.as_ref(), item.b.as_ref())
                        },
                        secret,
                        secret_differs: secret && tag(&item.a) != tag(&item.b),
                        impact: item.impact.clone(),
                    });
                }
            }
        }
        PlanSummary {
            plan_id: self.id.clone(),
            source_device_id: self.source_device_id.clone(),
            source_alias: self.source_alias.clone(),
            first_sync: self.first_sync,
            categories: by_cat.into_values().collect(),
            not_sent: self.not_sent.iter().map(|c| c.key().to_string()).collect(),
            conflicts,
            projects: self.projects.views(),
            local_projects: if self.projects.sources.is_empty() {
                Vec::new()
            } else {
                self.projects.local_views()
            },
        }
    }
}

/// Analysed plans waiting for the user's choices, by id; expire after 15 minutes.
static PLANS: LazyLock<Mutex<HashMap<String, (Instant, Plan)>>> = LazyLock::new(Mutex::default);
const PLAN_TTL: Duration = Duration::from_secs(15 * 60);

fn plans() -> std::sync::MutexGuard<'static, HashMap<String, (Instant, Plan)>> {
    PLANS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn store_plan(plan: Plan) {
    let mut map = plans();
    map.retain(|_, (at, _)| at.elapsed() < PLAN_TTL);
    map.insert(plan.id.clone(), (Instant::now(), plan));
}

pub(crate) fn take_plan(id: &str) -> Option<Plan> {
    let mut map = plans();
    map.retain(|_, (at, _)| at.elapsed() < PLAN_TTL);
    map.remove(id).map(|(_, p)| p)
}

pub(crate) fn discard_plan(id: &str) {
    plans().remove(id);
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
