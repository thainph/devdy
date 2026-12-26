//! The pulling side: the Tauri commands of the local UI, and the core they share with the
//! Remote Control web client (`crate::remote::device_sync`). The web reaches only a compact
//! subset (list devices, analyze with a remembered key, apply, discard, last sync) through its
//! own host actions, never these Tauri commands; the wrappers here stay thin.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use crate::db::Db;
use crate::device_sync::apply::{self, HistoryEntry, SyncReport, UndoReport};
use crate::device_sync::bundle::{open_sync_bundle, SyncCategories};
use crate::device_sync::items::Category;
use crate::device_sync::plan::{self, prepare_plan, ApplyEnv, PlanSummary, Side};
use crate::device_sync::transport::{self, OnlineDevice, Phase, Progress, Puller};
use crate::remote;

/// Event carrying [`Progress`] during a pull.
pub const PROGRESS_EVENT: &str = "device-sync-progress";

/// Setting holding the last successful pull ([`LastSync`] JSON). Local to this
/// machine: it is not a portable setting, so backups and syncs never carry it.
pub const KEY_LAST_SYNC: &str = "device_sync_last";

/// The last successful pull on this device, shown in Settings → Devices and the
/// sidebar Remote popover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastSync {
    /// RFC 3339 time the pull finished.
    pub at: String,
    pub source_device_id: String,
    /// The source's name as shown in the device list ("" when it had none).
    pub source_alias: String,
    /// Categories ticked and sent by the source.
    pub categories: u32,
    pub created: u32,
    pub updated: u32,
    pub deleted: u32,
}

impl LastSync {
    /// Summary of a pull from `source_device_id` over `categories` (ticked and sent) that
    /// produced `report`.
    pub fn new(
        at: chrono::DateTime<chrono::Utc>,
        source_device_id: &str,
        source_alias: &str,
        categories: &SyncCategories,
        report: &SyncReport,
    ) -> Self {
        let totals = apply::totals_of(&report.counts);
        let alias = source_alias.trim().to_lowercase();
        Self {
            at: at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            source_device_id: source_device_id.to_string(),
            source_alias: if remote::login::valid_alias(&alias) {
                alias
            } else {
                String::new()
            },
            categories: Category::ALL.iter().filter(|c| c.on(categories)).count() as u32,
            created: totals.created,
            updated: totals.updated + totals.resolved_a,
            deleted: totals.deleted,
        }
    }
}

/// The last successful pull on this device, if any.
#[tauri::command]
pub async fn device_sync_last(db: State<'_, Db>) -> Result<Option<LastSync>, String> {
    Ok(last_sync(db.inner()).await)
}

/// The last successful pull on this device, if any (shared with Remote Control).
pub(crate) async fn last_sync(db: &Db) -> Option<LastSync> {
    remote::get_setting(db, KEY_LAST_SYNC)
        .await
        .and_then(|v| serde_json::from_str(&v).ok())
}

/// How a caller hears of a pull's progress: a Tauri event for the local UI, a sealed frame for
/// the web client.
pub(crate) type EmitProgress<'a> = &'a (dyn Fn(Progress) + Send + Sync);

/// This device's relay URL, host token and device id; B needs no running
/// Remote Control agent, only its configuration.
async fn relay_identity(db: &Db) -> Result<(String, String, String), String> {
    let url = remote::get_setting(db, remote::KEY_RELAY_URL)
        .await
        .ok_or_else(|| "relay_not_configured".to_string())?;
    let token = crate::secrets::get_remote_auth_token()
        .ok_or_else(|| "relay_not_configured".to_string())?;
    let device_id = remote::ensure_device_id(db).await?;
    Ok((url, token, device_id))
}

/// Other Devdy desktops of the owner online on the relay.
#[tauri::command]
pub async fn device_sync_list_devices(db: State<'_, Db>) -> Result<Vec<OnlineDevice>, String> {
    list_devices(db.inner()).await
}

/// Other Devdy desktops of the owner online on the relay (shared with Remote Control).
pub(crate) async fn list_devices(db: &Db) -> Result<Vec<OnlineDevice>, String> {
    let (url, token, device_id) = relay_identity(db).await?;
    transport::list_devices(&url, &token, &device_id).await
}

/// One device sync operation at a time on this device: analyze, apply, undo and the startup
/// recovery of the undo history all hold it (the others get `busy`).
static PULLING: AtomicBool = AtomicBool::new(false);

pub(crate) struct PullGuard;

/// The guard, or `None` when another operation holds it (`busy`).
#[allow(clippy::unnecessary_lazy_evaluations)]
pub(crate) fn try_guard() -> Option<PullGuard> {
    // Lazily: a guard built and dropped when busy would release the holder's flag.
    (!PULLING.swap(true, Ordering::SeqCst)).then(|| PullGuard)
}

/// The guard, waiting for the operation holding it to finish.
async fn wait_guard() -> PullGuard {
    loop {
        if let Some(g) = try_guard() {
            return g;
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

fn undo_save(id: &str, json: &str) -> Result<(), String> {
    crate::secrets::set_device_sync_undo(&[(id.to_string(), json.to_string())])
        .map_err(|e| format!("keychain: {e}"))
}

fn undo_forget(ids: &[String]) {
    if crate::secrets::delete_device_sync_undo(ids).is_err() {
        tracing::warn!(event = "device_sync_undo_secrets_forget_failed");
    }
}

/// The undo history's secrets live in the Keychain store.
fn keychain_undo() -> apply::UndoSecrets<'static> {
    apply::UndoSecrets {
        save: &undo_save,
        get: &crate::secrets::get_device_sync_undo,
        forget: &undo_forget,
    }
}

impl Drop for PullGuard {
    fn drop(&mut self) {
        PULLING.store(false, Ordering::SeqCst);
    }
}

/// The remembered key of a source device no longer opens it (its master
/// password changed): the key is forgotten and the password must be typed.
pub const ERR_SAVED_KEY_REJECTED: &str = "saved_password_rejected";
/// No password typed and none remembered for that device.
pub const ERR_PASSWORD_REQUIRED: &str = "password_required";

/// Ids of the source devices whose master password this machine remembers
/// (Keychain; never the values).
#[tauri::command]
pub async fn device_sync_saved_keys() -> Result<Vec<String>, String> {
    Ok(saved_key_ids().await)
}

/// Ids of the source devices whose key this machine remembers (never the keys).
pub(crate) async fn saved_key_ids() -> Vec<String> {
    tokio::task::spawn_blocking(crate::secrets::device_sync_key_ids)
        .await
        .unwrap_or_default()
}

/// Forget the remembered master password of `device_id`.
#[tauri::command]
pub async fn device_sync_forget_key(device_id: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || crate::secrets::delete_device_sync_key(&device_id))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// Where the key of a pull comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeySource {
    Typed,
    Saved,
}

/// What to do with the remembered key once a pull ended: `Some(true)` store
/// the typed key, `Some(false)` forget it, `None` leave it as it is.
fn key_after_pull(source: KeySource, remember: bool, result: Result<(), &str>) -> Option<bool> {
    match (source, result) {
        // Proven right: keep it (or drop it when the user unticked Remember).
        (KeySource::Typed, Ok(())) => Some(remember),
        // A stale remembered key: forget it so the next try asks.
        (KeySource::Saved, Err(transport::ERR_WRONG_PASSWORD)) => Some(false),
        // Unproven typed key, or a saved one that failed for another reason
        // (offline, timeout…): nothing learnt about the password.
        _ => None,
    }
}

/// The pull key: typed (derived from `password`) or remembered for `device_id`.
async fn pull_key(device_id: &str, password: String) -> Result<([u8; 32], KeySource), String> {
    if password.is_empty() {
        let id = device_id.to_string();
        let saved = tokio::task::spawn_blocking(move || crate::secrets::get_device_sync_key(&id))
            .await
            .ok()
            .flatten();
        return match saved {
            Some(k) => Ok((k, KeySource::Saved)),
            None => Err(ERR_PASSWORD_REQUIRED.to_string()),
        };
    }
    let psk = tokio::task::spawn_blocking(move || remote::login::derive_login_psk(&password))
        .await
        .map_err(|_| transport::ERR_PROTOCOL.to_string())?;
    Ok((psk, KeySource::Typed))
}

/// Remember / forget the key after a pull, as [`key_after_pull`] says.
async fn settle_key(
    device_id: &str,
    psk: [u8; 32],
    source: KeySource,
    remember: bool,
    outcome: Result<(), &str>,
) {
    match key_after_pull(source, remember, outcome) {
        Some(true) => {
            let id = device_id.to_string();
            let saved =
                tokio::task::spawn_blocking(move || crate::secrets::set_device_sync_key(&id, &psk))
                    .await;
            if !matches!(saved, Ok(Ok(()))) {
                // The pull itself succeeded; only remembering failed.
                tracing::warn!(event = "device_sync_key_save_failed");
            }
        }
        Some(false) => {
            let id = device_id.to_string();
            let _ =
                tokio::task::spawn_blocking(move || crate::secrets::delete_device_sync_key(&id))
                    .await;
        }
        None => {}
    }
}

/// This install's HMAC key for secret-bearing items (Keychain store).
async fn hmac_key() -> Result<[u8; 32], String> {
    tokio::task::spawn_blocking(crate::secrets::get_or_create_device_sync_hmac_key)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("keychain: {e}"))
}

/// Pull `categories` from `device_id`, compare them with this machine and the last sync, and
/// return the plan for the user to confirm. Nothing is written here (bar a remembered key).
/// `password` is the source device's master password; it never leaves this machine. Empty: the
/// key remembered for that device is used. `remember` (default true) keeps the key derived from a
/// typed password in the Keychain after a pull that proved it right, or forgets it when false.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn device_sync_analyze(
    app: AppHandle,
    db: State<'_, Db>,
    device_id: String,
    categories: SyncCategories,
    password: Option<String>,
    remember: Option<bool>,
    source_alias: Option<String>,
) -> Result<PlanSummary, String> {
    let emit = |p: Progress| {
        let _ = app.emit(PROGRESS_EVENT, p);
    };
    analyze(
        &app,
        db.inner(),
        &device_id,
        &categories,
        password,
        remember.unwrap_or(true),
        source_alias,
        &emit,
    )
    .await
}

/// The core of [`device_sync_analyze`], shared with Remote Control (which passes no
/// `password`: only a remembered key is used there).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn analyze(
    app: &AppHandle,
    db: &Db,
    device_id: &str,
    categories: &SyncCategories,
    password: Option<String>,
    remember: bool,
    source_alias: Option<String>,
    emit: EmitProgress<'_>,
) -> Result<PlanSummary, String> {
    let (psk, source) = pull_key(device_id, password.unwrap_or_default()).await?;
    let result = analyze_with_key(app, db, device_id, categories, &psk, source_alias, emit).await;
    // Only the pull proves the key; an error after it (local read) says nothing against it.
    let outcome = match &result {
        Ok(_) => Ok(()),
        Err(AnalyzeError::Pull(e)) => Err(e.as_str()),
        Err(AnalyzeError::Local(_)) => Ok(()),
    };
    settle_key(device_id, psk, source, remember, outcome).await;
    match result {
        Ok(summary) => Ok(summary),
        Err(AnalyzeError::Pull(e))
            if source == KeySource::Saved && e == transport::ERR_WRONG_PASSWORD =>
        {
            Err(ERR_SAVED_KEY_REJECTED.to_string())
        }
        Err(AnalyzeError::Pull(e) | AnalyzeError::Local(e)) => Err(e),
    }
}

enum AnalyzeError {
    /// The pull failed (transport, password, bundle).
    Pull(String),
    /// The pull worked; reading this machine failed.
    Local(String),
}

async fn analyze_with_key(
    app: &AppHandle,
    db: &Db,
    device_id: &str,
    categories: &SyncCategories,
    psk: &[u8; 32],
    source_alias: Option<String>,
    emit: EmitProgress<'_>,
) -> Result<PlanSummary, AnalyzeError> {
    use AnalyzeError::*;
    let Some(_guard) = try_guard() else {
        return Err(Pull("busy".to_string()));
    };
    let (url, _token, my_id) = relay_identity(db).await.map_err(Pull)?;
    if device_id == my_id {
        return Err(Pull(transport::ERR_DEVICE_OFFLINE.to_string()));
    }
    let puller = Puller {
        device_id: my_id,
        alias: remote::device_alias(db).await.unwrap_or_default(),
    };
    let pulled = transport::pull(&url, device_id, &puller, categories, psk, emit)
        .await
        .map_err(Pull)?;
    let total = pulled.bytes.len() as u64;
    emit(Progress {
        phase: Phase::Analyzing,
        received: total,
        total,
    });
    let payload = open_sync_bundle(pulled.bytes, &pulled.key)
        .await
        .map_err(Pull)?;
    let hmac = hmac_key().await.map_err(Local)?;
    let env = ApplyEnv::for_app(app);
    let alias = source_alias.unwrap_or_default();
    let plan = prepare_plan(
        &env,
        db,
        payload,
        categories,
        device_id,
        &alias,
        &hmac,
        &BTreeMap::new(),
    )
    .await
    .map_err(Local)?;
    let summary = plan.summary();
    plan::store_plan(plan);
    emit(Progress {
        phase: Phase::Done,
        received: total,
        total,
    });
    tracing::info!(
        event = "device_sync_analyzed",
        bytes = total,
        conflicts = summary.conflicts.len()
    );
    Ok(summary)
}

/// Apply an analysed plan with the user's choices (conflict id → `"a"` / `"b"`; a conflict left
/// out takes its suggested side). Records the undo history and the new base.
#[tauri::command]
pub async fn device_sync_apply(
    app: AppHandle,
    db: State<'_, Db>,
    plan_id: String,
    choices: HashMap<String, Side>,
) -> Result<SyncReport, String> {
    let emit = |p: Progress| {
        let _ = app.emit(PROGRESS_EVENT, p);
    };
    apply(&app, db.inner(), plan_id, choices, &|_| Ok(()), &emit).await
}

/// A check of the plan right before it is applied (Remote Control refuses some plans); an
/// `Err` code puts the plan back untouched.
pub(crate) type PlanCheck<'a> = &'a (dyn Fn(&plan::Plan) -> Result<(), String> + Send + Sync);

/// The core of [`device_sync_apply`], shared with Remote Control.
pub(crate) async fn apply(
    app: &AppHandle,
    db: &Db,
    plan_id: String,
    choices: HashMap<String, Side>,
    check: PlanCheck<'_>,
    emit: EmitProgress<'_>,
) -> Result<SyncReport, String> {
    let Some(_guard) = try_guard() else {
        return Err("busy".to_string());
    };
    // Every Devdy write waits while the sync applies, in this process and in sidecar-mcp (see
    // `sync_freeze`); one already running finishes first.
    crate::sync_freeze::frozen(
        Some(app),
        db,
        FREEZE_WAIT,
        apply_frozen(app, db, plan_id, choices, check, emit),
    )
    .await
}

async fn apply_frozen(
    app: &AppHandle,
    db: &Db,
    plan_id: String,
    choices: HashMap<String, Side>,
    check: PlanCheck<'_>,
    emit: EmitProgress<'_>,
) -> Result<SyncReport, String> {
    let plan = plan::take_plan(&plan_id).ok_or_else(|| ERR_PLAN_EXPIRED.to_string())?;
    if let Err(code) = check(&plan) {
        plan::store_plan(plan);
        return Err(code);
    }
    let my_id = remote::ensure_device_id(db).await?;
    let hmac = hmac_key().await?;
    let env = ApplyEnv::for_app(app);
    let (source, alias, cats) = (
        plan.source_device_id.clone(),
        plan.source_alias.clone(),
        plan.cats.clone(),
    );
    emit(Progress {
        phase: Phase::Applying,
        received: 0,
        total: 0,
    });
    // Each previous secret goes to the Keychain store before its item is changed; a failure
    // leaves that item unapplied (reported), never applied without its undo.
    let report =
        apply::apply_plan(&env, db, plan, &choices, &my_id, &hmac, &keychain_undo()).await?;
    prune(db).await;
    let last = LastSync::new(chrono::Utc::now(), &source, &alias, &cats, &report);
    if let Ok(json) = serde_json::to_string(&last) {
        // Only a display hint: a failed write must not fail the sync.
        if let Err(e) = remote::set_setting(db, KEY_LAST_SYNC, &json).await {
            tracing::warn!(event = "device_sync_last_write_failed", error = %e);
        }
    }
    emit(Progress {
        phase: Phase::Done,
        received: 0,
        total: 0,
    });
    tracing::info!(
        event = "device_sync_applied",
        changes = report.history_id.is_some()
    );
    Ok(report)
}

/// Choose the local project a source project of an analysed plan applies to (`None`: skip it),
/// and analyse the same pulled data again with that choice. The choice is remembered for that
/// source device only when the sync is applied. Returns the new plan (same id).
#[tauri::command]
pub async fn device_sync_match_project(
    app: AppHandle,
    db: State<'_, Db>,
    plan_id: String,
    source_key: String,
    local_project_id: Option<String>,
) -> Result<PlanSummary, String> {
    let Some(_guard) = try_guard() else {
        return Err("busy".to_string());
    };
    let db = db.inner();
    let old = plan::take_plan(&plan_id).ok_or_else(|| ERR_PLAN_EXPIRED.to_string())?;
    let hmac = hmac_key().await?;
    let env = ApplyEnv::for_app(&app);
    let mut overrides = old.projects.overrides.clone();
    overrides.insert(source_key, local_project_id);
    let (source, alias, ticked) = (
        old.source_device_id.clone(),
        old.source_alias.clone(),
        old.ticked.clone(),
    );
    let mut plan = prepare_plan(
        &env,
        db,
        old.payload,
        &ticked,
        &source,
        &alias,
        &hmac,
        &overrides,
    )
    .await?;
    plan.id = plan_id;
    let summary = plan.summary();
    plan::store_plan(plan);
    Ok(summary)
}

/// How long a sync waits for writes already running before giving up (`busy`).
const FREEZE_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// The plan was dropped (expired, or the app restarted): analyse again.
pub const ERR_PLAN_EXPIRED: &str = "plan_expired";

/// Drop an analysed plan (the user cancelled): nothing is written.
#[tauri::command]
pub async fn device_sync_discard(plan_id: String) -> Result<(), String> {
    discard(&plan_id);
    Ok(())
}

/// Drop an analysed plan (shared with Remote Control).
pub(crate) fn discard(plan_id: &str) {
    plan::discard_plan(plan_id);
}

/// The syncs that can still be undone, newest first.
#[tauri::command]
pub async fn device_sync_history(db: State<'_, Db>) -> Result<Vec<HistoryEntry>, String> {
    apply::list_history(db.inner()).await
}

/// Undo one sync: put back what it changed here, unless edited since.
#[tauri::command]
pub async fn device_sync_undo(
    app: AppHandle,
    db: State<'_, Db>,
    history_id: String,
) -> Result<UndoReport, String> {
    let Some(_guard) = try_guard() else {
        return Err("busy".to_string());
    };
    let db = db.inner();
    let report = crate::sync_freeze::frozen(Some(&app), db, FREEZE_WAIT, async {
        let hmac = hmac_key().await?;
        let env = ApplyEnv::for_app(&app);
        apply::undo_sync(&env, db, &history_id, &hmac, &keychain_undo()).await
    })
    .await?;
    tracing::info!(
        event = "device_sync_undone",
        restored = report.restored,
        removed = report.removed,
        skipped = report.skipped
    );
    Ok(report)
}

/// At startup: history rows a crash left `pending` become undoable from what is here now, then
/// the retention is applied.
pub async fn startup(app: AppHandle, db: Db) {
    // A freeze flag a crash left behind would refuse every sidecar-mcp write: drop it first.
    crate::sync_freeze::clear_process_flag(&db).await;
    // Held for the whole recovery: an analyze / apply / undo started meanwhile gets `busy`.
    let _guard = wait_guard().await;
    // Writes wait during the recovery too (in-process and sidecar-mcp); it gives up (and runs
    // at the next start) if a write keeps it from starting for long.
    let recovered = crate::sync_freeze::frozen(Some(&app), &db, FREEZE_WAIT, async {
        let hmac = hmac_key().await?;
        let env = ApplyEnv::for_app(&app);
        if let Err(e) = apply::recover_pending(&env, &db, &hmac, None, &keychain_undo()).await {
            tracing::warn!(event = "device_sync_history_recover_failed", error = %e);
        }
        if let Err(e) = apply::recover_undo(&env, &db, &hmac, None).await {
            tracing::warn!(event = "device_sync_undo_recover_failed", error = %e);
        }
        prune(&db).await;
        Ok(())
    })
    .await;
    if let Err(e) = recovered {
        tracing::warn!(event = "device_sync_history_recover_skipped", error = %e);
    }
}

/// Drop history beyond the retention, secrets first, and forget kept secrets whose history item
/// is gone. After each sync and at startup (the caller holds the guard).
pub async fn prune(db: &Db) {
    let kept = tokio::task::spawn_blocking(crate::secrets::device_sync_undo_ids)
        .await
        .unwrap_or_default();
    let forget = |ids: &[String]| {
        crate::secrets::delete_device_sync_undo(ids).map_err(|e| format!("keychain: {e}"))
    };
    if let Err(e) =
        apply::prune_history(db, chrono::Utc::now().timestamp_millis(), &kept, &forget).await
    {
        tracing::warn!(event = "device_sync_history_prune_failed", error = %e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_sync::apply::SyncCounts;

    #[test]
    fn last_sync_sums_the_report_and_counts_ticked_categories() {
        let categories = SyncCategories {
            todos: true,
            notes: true,
            settings: true,
            ..Default::default()
        };
        let mut report = SyncReport::default();
        report.counts.insert(
            "todos".into(),
            SyncCounts {
                created: 3,
                updated: 14,
                unchanged: 2,
                deleted: 1,
                resolved_a: 2,
                ..Default::default()
            },
        );
        report.counts.insert(
            "notes".into(),
            SyncCounts {
                created: 1,
                updated: 6,
                skipped: 4,
                ..Default::default()
            },
        );
        let at = chrono::DateTime::parse_from_rfc3339("2026-11-04T10:42:07Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let last = LastSync::new(at, "dev-b", " Mac-Mini ", &categories, &report);
        assert_eq!(
            last,
            LastSync {
                at: "2026-11-04T10:42:07Z".into(),
                source_device_id: "dev-b".into(),
                source_alias: "mac-mini".into(),
                categories: 3,
                created: 4,
                updated: 22,
                deleted: 1,
            }
        );
        let json = serde_json::to_value(&last).unwrap();
        assert_eq!(json["sourceAlias"], "mac-mini");
        assert_eq!(json["sourceDeviceId"], "dev-b");
    }

    #[test]
    fn remembered_key_follows_what_the_pull_proved() {
        use KeySource::*;
        let wrong = Err(transport::ERR_WRONG_PASSWORD);
        let offline = Err(transport::ERR_DEVICE_OFFLINE);
        assert_eq!(key_after_pull(Typed, true, Ok(())), Some(true));
        assert_eq!(key_after_pull(Typed, false, Ok(())), Some(false));
        assert_eq!(key_after_pull(Typed, true, wrong), None);
        assert_eq!(key_after_pull(Typed, true, offline), None);
        assert_eq!(key_after_pull(Saved, true, Ok(())), None);
        assert_eq!(key_after_pull(Saved, true, wrong), Some(false));
        assert_eq!(key_after_pull(Saved, true, offline), None);
    }

    #[test]
    fn last_sync_drops_an_invalid_alias() {
        let last = LastSync::new(
            chrono::Utc::now(),
            "dev-b",
            "not a valid name!",
            &SyncCategories::default(),
            &SyncReport::default(),
        );
        assert_eq!(last.source_alias, "");
        assert_eq!(last.categories, 0);
    }
}
