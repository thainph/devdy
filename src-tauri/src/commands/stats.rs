//! Token/cost usage statistics over the independent `run_usage` ledger.
//!
//! `get_usage_stats` aggregates the ledger (with optional date/engine/project
//! filters) into a summary, a daily timeseries, and breakdowns by engine,
//! project, and model. `backfill_usage` reconstructs the ledger from existing
//! run logs. `reset_usage_stats` wipes all runs and the ledger to start over.

use crate::commands::runs::delete_run_tree;
use crate::db::Db;
use crate::runs::sidecar::{
    apply_claude_config_dir, detach_sidecar_process_group, insert_usage_from_result,
    persist_plan_init_rate_limits, persist_plan_rate_limit_event, persist_plan_usage,
    resolve_sidecar,
};
use crate::runs::RunRegistry;
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{QueryBuilder, Row, Sqlite};
use std::collections::{HashMap, HashSet};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::time;

#[derive(Debug, Default, Deserialize)]
pub struct StatsFilter {
    /// Inclusive lower bound, `YYYY-MM-DD`.
    pub from: Option<String>,
    /// Inclusive upper bound, `YYYY-MM-DD`.
    pub to: Option<String>,
    pub engine: Option<String>,
    pub project_id: Option<String>,
    /// Claude account id, or [`NO_ACCOUNT`] for Claude usage made without a
    /// managed account (global `~/.claude`). Implies `engine = claude`.
    pub account_id: Option<String>,
    /// Codex account id, or [`NO_ACCOUNT`] for Codex usage made without a
    /// managed account (global `~/.codex`). Implies `engine = codex`.
    #[serde(default)]
    pub codex_account_id: Option<String>,
}

/// Filter/breakdown key for usage with no managed account.
const NO_ACCOUNT: &str = "__none";

#[derive(Debug, Default, Serialize)]
pub struct UsageSummary {
    pub total_tokens: i64,
    pub total_input: i64,
    pub total_output: i64,
    pub total_cache: i64,
    pub total_cost: f64,
    pub estimated_cost: f64,
    pub total_runs: i64,
    pub total_turns: i64,
}

#[derive(Debug, Serialize)]
pub struct DailyPoint {
    pub date: String,
    pub tokens: i64,
    pub cost: f64,
    pub runs: i64,
}

#[derive(Debug, Serialize)]
pub struct EngineStat {
    pub engine: String,
    pub tokens: i64,
    pub cost: f64,
    pub runs: i64,
}

#[derive(Debug, Serialize)]
pub struct ProjectStat {
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub tokens: i64,
    pub cost: f64,
    pub runs: i64,
}

#[derive(Debug, Serialize)]
pub struct ModelStat {
    pub model: Option<String>,
    pub tokens: i64,
    pub cost: f64,
    pub runs: i64,
}

#[derive(Debug, Serialize)]
pub struct AccountStat {
    /// None = no managed account (global `~/.claude`).
    pub account_id: Option<String>,
    /// None when the account was deleted since (or for `account_id = None`).
    pub account_label: Option<String>,
    pub tokens: i64,
    pub cost: f64,
    pub runs: i64,
}

#[derive(Debug, Serialize)]
pub struct StatsResult {
    pub summary: UsageSummary,
    pub daily: Vec<DailyPoint>,
    pub by_engine: Vec<EngineStat>,
    pub by_project: Vec<ProjectStat>,
    pub by_model: Vec<ModelStat>,
    /// Claude usage only, split by the account that produced it.
    pub by_account: Vec<AccountStat>,
    /// Codex usage only, split the same way (`account_id` None = `~/.codex`).
    pub by_codex_account: Vec<AccountStat>,
}

/// One accumulator bucket. `runs` tracks distinct run ids so multi-turn runs
/// aren't counted more than once.
#[derive(Default)]
struct Bucket {
    tokens: i64,
    cost: f64,
    runs: HashSet<String>,
}

impl Bucket {
    fn add(&mut self, tokens: i64, cost: f64, run_key: &str) {
        self.tokens += tokens;
        self.cost += cost;
        self.runs.insert(run_key.to_string());
    }
}

#[tauri::command]
pub async fn get_usage_stats(
    db: State<'_, Db>,
    filter: StatsFilter,
) -> Result<StatsResult, String> {
    usage_stats(db.inner(), &filter).await
}

async fn usage_stats(db: &Db, filter: &StatsFilter) -> Result<StatsResult, String> {
    let mut qb = QueryBuilder::<Sqlite>::new(
        "SELECT u.run_id, u.project_id, u.project_name, u.engine, u.model, \
         u.input_tokens, u.output_tokens, u.cache_creation_tokens, u.cache_read_tokens, \
         u.total_tokens, u.cost_usd, u.cost_estimated, u.num_turns, u.created_at, \
         u.claude_account_id, a.label AS account_label, \
         u.codex_account_id, ca.label AS codex_account_label \
         FROM run_usage u LEFT JOIN claude_accounts a ON a.id = u.claude_account_id \
         LEFT JOIN codex_accounts ca ON ca.id = u.codex_account_id \
         WHERE 1 = 1",
    );
    if let Some(f) = filter.from.as_ref().filter(|s| !s.is_empty()) {
        qb.push(" AND substr(u.created_at, 1, 10) >= ")
            .push_bind(f.clone());
    }
    if let Some(t) = filter.to.as_ref().filter(|s| !s.is_empty()) {
        qb.push(" AND substr(u.created_at, 1, 10) <= ")
            .push_bind(t.clone());
    }
    if let Some(e) = filter.engine.as_ref().filter(|s| !s.is_empty()) {
        qb.push(" AND u.engine = ").push_bind(e.clone());
    }
    if let Some(p) = filter.project_id.as_ref().filter(|s| !s.is_empty()) {
        qb.push(" AND u.project_id = ").push_bind(p.clone());
    }
    match filter.account_id.as_deref().filter(|s| !s.is_empty()) {
        Some(NO_ACCOUNT) => {
            qb.push(" AND u.engine = 'claude' AND u.claude_account_id IS NULL");
        }
        Some(a) => {
            qb.push(" AND u.engine = 'claude' AND u.claude_account_id = ")
                .push_bind(a.to_string());
        }
        None => {}
    }
    match filter.codex_account_id.as_deref().filter(|s| !s.is_empty()) {
        Some(NO_ACCOUNT) => {
            qb.push(" AND u.engine = 'codex' AND u.codex_account_id IS NULL");
        }
        Some(a) => {
            qb.push(" AND u.engine = 'codex' AND u.codex_account_id = ")
                .push_bind(a.to_string());
        }
        None => {}
    }

    let rows = qb.build().fetch_all(db).await.map_err(|e| e.to_string())?;

    let mut summary = UsageSummary::default();
    let mut all_runs: HashSet<String> = HashSet::new();
    let mut daily: HashMap<String, Bucket> = HashMap::new();
    let mut by_engine: HashMap<String, Bucket> = HashMap::new();
    let mut by_project: HashMap<String, (Option<String>, Bucket)> = HashMap::new();
    let mut by_model: HashMap<String, Bucket> = HashMap::new();
    let mut by_account: HashMap<String, (Option<String>, Bucket)> = HashMap::new();
    let mut by_codex_account: HashMap<String, (Option<String>, Bucket)> = HashMap::new();

    for (i, row) in rows.iter().enumerate() {
        let run_id: Option<String> = row.get("run_id");
        let run_key = run_id.unwrap_or_else(|| format!("__row_{i}"));
        let project_id: Option<String> = row.get("project_id");
        let project_name: Option<String> = row.get("project_name");
        let engine: String = row.get("engine");
        let model: Option<String> = row.get("model");
        let input: i64 = row.get("input_tokens");
        let output: i64 = row.get("output_tokens");
        let cache_creation: i64 = row.get("cache_creation_tokens");
        let cache_read: i64 = row.get("cache_read_tokens");
        let total: i64 = row.get("total_tokens");
        let cost: f64 = row.try_get::<f64, _>("cost_usd").unwrap_or(0.0);
        let estimated: i64 = row.get("cost_estimated");
        // SDK-reported turns for this result event; fall back to 1 when absent
        // (legacy rows, or engines that don't report it) so every result still
        // counts as at least one turn.
        let num_turns: i64 = row
            .try_get::<Option<i64>, _>("num_turns")
            .ok()
            .flatten()
            .filter(|n| *n > 0)
            .unwrap_or(1);
        let created_at: String = row.get("created_at");
        let date = created_at.chars().take(10).collect::<String>();

        summary.total_tokens += total;
        summary.total_input += input;
        summary.total_output += output;
        summary.total_cache += cache_creation + cache_read;
        summary.total_cost += cost;
        if estimated != 0 {
            summary.estimated_cost += cost;
        }
        summary.total_turns += num_turns;
        all_runs.insert(run_key.clone());

        let engine_is_claude = engine == "claude";
        let engine_is_codex = engine == "codex";
        daily.entry(date).or_default().add(total, cost, &run_key);
        by_engine
            .entry(engine)
            .or_default()
            .add(total, cost, &run_key);
        let proj_key = project_id.clone().unwrap_or_else(|| "__none".to_string());
        let proj_entry = by_project
            .entry(proj_key)
            .or_insert_with(|| (project_name.clone(), Bucket::default()));
        proj_entry.1.add(total, cost, &run_key);
        let model_key = model.clone().unwrap_or_else(|| "__unknown".to_string());
        by_model
            .entry(model_key)
            .or_default()
            .add(total, cost, &run_key);
        if engine_is_claude {
            let account_id: Option<String> = row.get("claude_account_id");
            let account_label: Option<String> = row.get("account_label");
            let acct_entry = by_account
                .entry(account_id.unwrap_or_else(|| NO_ACCOUNT.to_string()))
                .or_insert_with(|| (account_label, Bucket::default()));
            acct_entry.1.add(total, cost, &run_key);
        } else if engine_is_codex {
            let account_id: Option<String> = row.get("codex_account_id");
            let account_label: Option<String> = row.get("codex_account_label");
            by_codex_account
                .entry(account_id.unwrap_or_else(|| NO_ACCOUNT.to_string()))
                .or_insert_with(|| (account_label, Bucket::default()))
                .1
                .add(total, cost, &run_key);
        }
    }

    summary.total_runs = all_runs.len() as i64;

    let mut daily: Vec<DailyPoint> = daily
        .into_iter()
        .map(|(date, b)| DailyPoint {
            date,
            tokens: b.tokens,
            cost: b.cost,
            runs: b.runs.len() as i64,
        })
        .collect();
    daily.sort_by(|a, b| a.date.cmp(&b.date));

    let mut by_engine: Vec<EngineStat> = by_engine
        .into_iter()
        .map(|(engine, b)| EngineStat {
            engine,
            tokens: b.tokens,
            cost: b.cost,
            runs: b.runs.len() as i64,
        })
        .collect();
    by_engine.sort_by_key(|x| std::cmp::Reverse(x.tokens));

    let mut by_project: Vec<ProjectStat> = by_project
        .into_iter()
        .map(|(pid, (name, b))| ProjectStat {
            project_id: if pid == "__none" { None } else { Some(pid) },
            project_name: name,
            tokens: b.tokens,
            cost: b.cost,
            runs: b.runs.len() as i64,
        })
        .collect();
    by_project.sort_by_key(|x| std::cmp::Reverse(x.tokens));

    let mut by_model: Vec<ModelStat> = by_model
        .into_iter()
        .map(|(model, b)| ModelStat {
            model: if model == "__unknown" {
                None
            } else {
                Some(model)
            },
            tokens: b.tokens,
            cost: b.cost,
            runs: b.runs.len() as i64,
        })
        .collect();
    by_model.sort_by_key(|x| std::cmp::Reverse(x.tokens));

    let by_account = account_stats(by_account);
    let by_codex_account = account_stats(by_codex_account);

    Ok(StatsResult {
        summary,
        daily,
        by_engine,
        by_project,
        by_model,
        by_account,
        by_codex_account,
    })
}

fn account_stats(buckets: HashMap<String, (Option<String>, Bucket)>) -> Vec<AccountStat> {
    let mut out: Vec<AccountStat> = buckets
        .into_iter()
        .map(|(id, (label, b))| AccountStat {
            account_id: if id == NO_ACCOUNT { None } else { Some(id) },
            account_label: label,
            tokens: b.tokens,
            cost: b.cost,
            runs: b.runs.len() as i64,
        })
        .collect();
    out.sort_by_key(|x| std::cmp::Reverse(x.tokens));
    out
}

#[derive(Debug, Serialize)]
pub struct BackfillResult {
    pub inserted: usize,
    pub runs_scanned: usize,
}

/// Reconstruct the usage ledger from existing run logs. Idempotent: runs that
/// already have ledger rows are skipped, so live-captured data isn't disturbed.
#[tauri::command]
pub async fn backfill_usage(db: State<'_, Db>) -> Result<BackfillResult, String> {
    let runs = sqlx::query(
        "SELECT r.id, r.project_id, r.engine, r.output_path, r.finished_at, p.name AS project_name \
         FROM runs r JOIN projects p ON p.id = r.project_id \
         WHERE r.output_path IS NOT NULL",
    )
    .fetch_all(db.inner())
    .await
    .map_err(|e| e.to_string())?;

    let mut inserted = 0usize;
    let mut runs_scanned = 0usize;

    for row in &runs {
        let run_id: String = row.get("id");
        let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM run_usage WHERE run_id = ?")
            .bind(&run_id)
            .fetch_one(db.inner())
            .await
            .unwrap_or(0);
        if existing > 0 {
            continue;
        }

        let output_path: String = row.get("output_path");
        let Ok(content) = std::fs::read_to_string(&output_path) else {
            continue;
        };
        runs_scanned += 1;

        let project_id: String = row.get("project_id");
        let project_name: String = row.get("project_name");
        let engine: String = row.get("engine");
        let finished_at: Option<String> = row.get("finished_at");
        let created_at = finished_at.unwrap_or_else(|| chrono::Utc::now().to_rfc3339());

        // Claude logs carry `modelUsage`: record complete per-model turns.
        if engine == "claude" {
            match backfill_claude_run(
                db.inner(),
                &run_id,
                &project_id,
                &project_name,
                &created_at,
                &content,
            )
            .await
            {
                Ok(n) => inserted += n,
                Err(e) => eprintln!("[usage] backfill of run {run_id} failed: {e}"),
            }
            continue;
        }

        let mut last_model: Option<String> = None;
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            match v.get("type").and_then(|x| x.as_str()) {
                Some("system") if v.get("subtype").and_then(|x| x.as_str()) == Some("init") => {
                    if let Some(m) = v.get("model").and_then(|x| x.as_str()) {
                        last_model = Some(m.to_string());
                    }
                }
                Some("result") => {
                    // Side-effecting insert kept out of a match guard on purpose.
                    let recorded = insert_usage_from_result(
                        db.inner(),
                        &run_id,
                        &project_id,
                        &project_name,
                        &engine,
                        last_model.as_deref(),
                        &v,
                        &created_at,
                    )
                    .await;
                    if recorded {
                        inserted += 1;
                    }
                }
                _ => {}
            }
        }
    }

    Ok(BackfillResult {
        inserted,
        runs_scanned,
    })
}

/// Backfill one Claude run from its log as per-model rows, plus the baseline
/// the next live turn differences against. All rows take `created_at` (the
/// log carries no per-turn time).
async fn backfill_claude_run(
    db: &sqlx::SqlitePool,
    run_id: &str,
    project_id: &str,
    project_name: &str,
    created_at: &str,
    content: &str,
) -> anyhow::Result<usize> {
    use crate::runs::model_usage as mu;
    let (turns, baseline) = mu::turns_from_log(content);
    let meta = mu::RowMeta {
        run_id,
        project_id,
        project_name,
        engine: "claude",
        created_at,
        deleted_run: false,
    };
    let mut tx = db.begin().await?;
    let mut n = 0;
    for t in &turns {
        n += mu::insert_turn_rows(
            &mut tx,
            &meta,
            &t.per_model,
            t.total_cost,
            t.num_turns,
            t.duration_ms,
        )
        .await?;
    }
    if let Some(b) = &baseline {
        mu::save_baseline(&mut tx, run_id, b).await?;
    }
    tx.commit().await?;
    Ok(n)
}

#[derive(Debug, Serialize)]
pub struct ResetResult {
    pub runs_deleted: u32,
    pub usage_cleared: u64,
}

/// Wipe ALL runs (and their log files) and the entire usage ledger so counting
/// starts from zero. The only path that clears `run_usage`. Refuses individual
/// runs that are still active (those are simply skipped).
#[tauri::command]
pub async fn reset_usage_stats(
    app: AppHandle,
    db: State<'_, Db>,
    registry: State<'_, RunRegistry>,
) -> Result<ResetResult, String> {
    let rows = sqlx::query("SELECT id FROM runs WHERE status != 'running'")
        .fetch_all(db.inner())
        .await
        .map_err(|e| e.to_string())?;

    let conductor = app.try_state::<crate::conductor::ConductorState>();
    let mut runs_deleted = 0u32;
    for row in &rows {
        let id: String = row.get("id");
        // A worker already removed with its session simply fails to load here.
        if let Ok(outcome) = delete_run_tree(
            db.inner(),
            registry.inner(),
            conductor.as_ref().map(|c| c.inner()),
            &id,
        )
        .await
        {
            runs_deleted += outcome.deleted;
            crate::commands::runs::prune_run_audit(db.inner(), &outcome.deleted_ids).await;
            for path in outcome.leftover_files {
                eprintln!("[reset_usage_stats] could not remove transcript {path}");
            }
        }
    }

    let res = sqlx::query("DELETE FROM run_usage")
        .execute(db.inner())
        .await
        .map_err(|e| e.to_string())?;
    let _ = sqlx::query("DELETE FROM run_usage_baseline")
        .execute(db.inner())
        .await;

    if runs_deleted > 0 {
        crate::slack_threads::emit_all_changed(&app);
        crate::item_links::emit_changed(&app, None);
    }
    Ok(ResetResult {
        runs_deleted,
        usage_cleared: res.rows_affected(),
    })
}

// ── Run-blocking budget guardrail ──────────────────────────────────────────
//
// A guardrail over real subscription plan usage. Two windows mirror the actual
// Claude/Codex limits: "5h" (rolling session window) and "week" (weekly window,
// resets per account). Each has its own block-at-% threshold; a run is refused
// when its engine reaches any configured window. There is no token-based
// fallback — the guardrail applies only when real plan data is available.

/// A budget verdict: real subscription plan utilization (`/usage`) or disabled.
/// The badge display (`plan_display_status`) and the run-blocking guardrail
/// (`budget_status_for`) both produce this shape but from independent inputs.
#[derive(Debug, Serialize)]
pub struct BudgetStatus {
    /// "plan" (real /usage window) | "disabled".
    pub source: String,
    pub period: String,
    /// 0-100+; percent of the window's limit currently consumed.
    pub percent: i64,
    pub is_warning: bool,
    pub is_over: bool,
    /// RFC3339 reset instant, or null for a rolling window with no fixed reset.
    pub reset: Option<String>,
    /// RFC3339 time the plan snapshot was captured, if source = plan.
    pub captured_at: Option<String>,
    /// True when the displayed plan snapshot is older than the live-refresh
    /// window. UI should label it as cached instead of live.
    pub is_stale: bool,
    /// Live severity for the active plan window: allowed|warning|blocked, from
    /// the newest rate_limit_event. None for token/disabled sources.
    #[serde(default)]
    pub status: Option<String>,
    /// True when the active window's reset time has passed since the % was
    /// captured, so the displayed percent is a stale pre-reset value.
    #[serde(default)]
    pub rolled_over: bool,
}

// ── Plan (subscription) usage — real /usage data ───────────────────────────
//
// The structured data behind Claude Code's `/usage` command: claude.ai plan
// rate-limit utilization (0-100%) and the real per-account reset time for each
// window. Captured opportunistically from the live Claude session by the
// sidecar (see `persist_plan_usage`) and stored as the latest-known snapshot in
// the `settings` KV under `plan_usage`. Unlike the self-imposed token budget,
// these are the account's actual subscription limits.

#[derive(Debug, Serialize, Deserialize)]
pub struct PlanWindow {
    /// Percentage of the window used, 0-100. None when the window is absent.
    pub utilization: Option<f64>,
    /// ISO 8601 instant the window resets. None for non-subscription sessions.
    pub resets_at: Option<String>,
    /// Live severity from the latest `rate_limit_event`: allowed|warning|blocked.
    #[serde(default)]
    pub status: Option<String>,
    /// RFC3339 time `status` was last observed (independent of `utilization`).
    #[serde(default)]
    pub status_at: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlanWindows {
    pub five_hour: PlanWindow,
    pub seven_day: PlanWindow,
    pub seven_day_opus: PlanWindow,
    pub seven_day_sonnet: PlanWindow,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PlanUsage {
    /// RFC3339 time this snapshot was captured from a live session.
    pub captured_at: String,
    /// 'pro' | 'max' | 'team' | 'enterprise', or null for API-key sessions.
    pub subscription_type: Option<String>,
    /// False for API key / 3P-provider sessions where plan limits don't apply.
    pub rate_limits_available: bool,
    pub windows: PlanWindows,
}

/// Latest known subscription plan-usage snapshot, or None if none captured yet
/// (no Claude run has executed since install, or the user is on API billing).
/// `account_id` reads that Claude account's own snapshot; omitted = the
/// current default account (or the global key without managed accounts).
#[tauri::command]
pub async fn get_plan_usage(
    db: State<'_, Db>,
    account_id: Option<String>,
) -> Result<Option<PlanUsage>, String> {
    match account_id.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(id) => load_plan_usage_key(db.inner(), &claude_plan_usage_key(Some(id))).await,
        None => load_plan_usage(db.inner()).await,
    }
}

async fn load_plan_usage(db: &Db) -> Result<Option<PlanUsage>, String> {
    let key = default_claude_plan_usage_key(db).await;
    load_plan_usage_key(db, &key).await
}

async fn load_plan_usage_key(db: &Db, key: &str) -> Result<Option<PlanUsage>, String> {
    let stored: Option<String> = sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    match stored {
        Some(json) => serde_json::from_str(&json)
            .map(Some)
            .map_err(|e| e.to_string()),
        None => Ok(None),
    }
}

/// Latest Codex plan-usage snapshot (the `/status` rate-limits), or None if none
/// captured yet. Mirrors [`get_plan_usage`] for the Codex account.
#[tauri::command]
pub async fn get_plan_usage_codex(db: State<'_, Db>) -> Result<Option<PlanUsage>, String> {
    load_plan_usage_key(db.inner(), &default_codex_plan_usage_key(db.inner()).await).await
}

/// One managed Claude / Codex account in [`PlanUsageOverview`].
#[derive(Debug, Serialize)]
pub struct PlanUsageAccount {
    pub id: String,
    pub label: String,
    /// The default account (what a new run uses).
    pub active: bool,
    pub budget: BudgetStatus,
    pub windows: PlanWindowsStatus,
}

/// Every plan window the Stats screen's quota section shows, shaped like the
/// Remote Control `plan_usage` frame so both render through
/// `src/lib/controllerQuota.ts`: each managed Claude account (default first),
/// the default / global Claude snapshot, and Codex.
#[derive(Debug, Serialize)]
pub struct PlanUsageOverview {
    pub claude_accounts: Vec<PlanUsageAccount>,
    pub claude: BudgetStatus,
    pub claude_windows: PlanWindowsStatus,
    /// Each managed Codex account (default first).
    pub codex_accounts: Vec<PlanUsageAccount>,
    /// The default Codex account's snapshot (the global one when none).
    pub codex: BudgetStatus,
    pub codex_windows: PlanWindowsStatus,
}

/// Every account of one table (`claude_accounts` | `codex_accounts`), default
/// first, with the badge of its own snapshot key.
async fn plan_usage_accounts(
    db: &Db,
    table: &str,
    key_of: fn(Option<&str>) -> String,
) -> Vec<PlanUsageAccount> {
    let rows = sqlx::query(&format!(
        "SELECT id, label, is_default FROM {table} ORDER BY is_default DESC, label COLLATE NOCASE ASC"
    ))
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let mut accounts = Vec::with_capacity(rows.len());
    for r in &rows {
        let id: String = r.get("id");
        let key = key_of(Some(&id));
        accounts.push(PlanUsageAccount {
            active: r.get::<i64, _>("is_default") != 0,
            label: r.get("label"),
            budget: budget_status(db, &key).await,
            windows: plan_windows_status(db, &key).await,
            id,
        });
    }
    accounts
}

async fn plan_usage_overview(db: &Db) -> PlanUsageOverview {
    let claude_accounts = plan_usage_accounts(db, "claude_accounts", claude_plan_usage_key).await;
    let codex_accounts = plan_usage_accounts(
        db,
        "codex_accounts",
        crate::commands::codex_accounts::codex_plan_usage_key,
    )
    .await;
    let claude_key = default_claude_plan_usage_key(db).await;
    let codex_key = default_codex_plan_usage_key(db).await;
    PlanUsageOverview {
        claude_accounts,
        claude: budget_status(db, &claude_key).await,
        claude_windows: plan_windows_status(db, &claude_key).await,
        codex_accounts,
        codex: budget_status(db, &codex_key).await,
        codex_windows: plan_windows_status(db, &codex_key).await,
    }
}

/// The stored plan windows of every account (no probe).
#[tauri::command]
pub async fn get_plan_usage_overview(db: State<'_, Db>) -> Result<PlanUsageOverview, String> {
    Ok(plan_usage_overview(db.inner()).await)
}

/// Re-probe every account (each managed Claude account, or the global one, and
/// Codex once it has ever reported usage) one at a time, then return the
/// overview. Probes share the rate limit of [`crate::plan_probe`]: one refused
/// keeps its stored snapshot. A failed probe is skipped, not an error.
#[tauri::command]
pub async fn refresh_plan_usage_overview(
    app: AppHandle,
    db: State<'_, Db>,
) -> Result<PlanUsageOverview, String> {
    let db = db.inner();
    for t in crate::remote::quota::targets(db).await {
        let result = match &t {
            crate::remote::quota::ProbeTarget::Claude(id) => {
                probe_claude_plan_usage(&app, db, id.as_deref(), true).await
            }
            // Every managed Codex account (or the global login when none).
            crate::remote::quota::ProbeTarget::Codex => {
                let mut result = Ok(None);
                for id in codex_probe_accounts(db).await {
                    let r = probe_codex_account_plan_usage(&app, db, id.as_deref(), true).await;
                    if result.is_ok() {
                        result = r;
                    }
                }
                result
            }
        };
        if result.is_err() {
            // The reason may name local paths: log the kind only.
            tracing::info!(
                event = "plan_probe_failed",
                provider = if t == crate::remote::quota::ProbeTarget::Codex {
                    "codex"
                } else {
                    "claude"
                }
            );
        }
    }
    Ok(plan_usage_overview(db).await)
}

#[tauri::command]
pub async fn refresh_plan_usage(
    app: AppHandle,
    db: State<'_, Db>,
    account_id: Option<String>,
) -> Result<Option<PlanUsage>, String> {
    probe_claude_plan_usage(&app, db.inner(), account_id.as_deref(), true).await
}

/// The `/usage` probe behind [`refresh_plan_usage`], callable off the command
/// path (Remote Control's quota refresh). `account_id` = that managed account,
/// else the default one. Every caller shares one rate limit
/// ([`crate::plan_probe`]): when it refuses (a probe of this account is in
/// flight or just ran), the stored snapshot is returned without probing.
/// `forced`: the user asked, rather than an automatic refresh.
pub async fn probe_claude_plan_usage(
    app: &AppHandle,
    db: &Db,
    account_id: Option<&str>,
    forced: bool,
) -> Result<Option<PlanUsage>, String> {
    let rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    let sidecar_path = setting_value(&rows, "sidecar_path");

    let cwd: String =
        sqlx::query_scalar("SELECT path FROM projects ORDER BY created_at DESC LIMIT 1")
            .fetch_optional(db)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| ".".to_string())
            });

    // Managed node + claude, held until the probe process is killed below.
    let launch = resolve_sidecar(app, crate::engines::Engine::Claude, &sidecar_path)?;
    let node_bin = launch.node_bin();
    let mut cmd = launch.command();
    cmd.current_dir(&cwd);
    // Probe /usage for a specific Claude account when `account_id` is given
    // (per-account badge refresh), else the default account's profile (if any).
    let claude_account =
        crate::commands::claude_accounts::resolve_runtime_account(db, account_id).await?;
    // The idle probe runs on the resolved account (requested or default), so its
    // snapshot lands under that account's key (or the global key when none).
    let plan_usage_key = claude_plan_usage_key(claude_account.as_ref().map(|a| a.id.as_str()));
    let Some(claim) = crate::plan_probe::claim(&plan_usage_key, forced) else {
        return load_plan_usage_key(db, &plan_usage_key).await;
    };
    apply_claude_config_dir(
        &mut cmd,
        claude_account.as_ref().map(|a| a.config_dir.as_str()),
    );
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    detach_sidecar_process_group(&mut cmd);
    cmd.kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn usage probe ({}): {}", node_bin, e))?;
    let _proc = crate::procs::track(
        crate::procs::ProcSpec::new(crate::procs::ProcKind::Probe, "Usage check (claude)"),
        child.id(),
    );
    let mut stdin = child.stdin.take().ok_or("usage probe stdin unavailable")?;
    let stdout = child
        .stdout
        .take()
        .ok_or("usage probe stdout unavailable")?;
    let mut lines = BufReader::new(stdout).lines();

    let probe = serde_json::json!({
        "type": "usage_probe",
        "options": { "cwd": cwd },
    });
    stdin
        .write_all(format!("{}\n", probe).as_bytes())
        .await
        .map_err(|e| format!("write usage probe: {}", e))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("flush usage probe: {}", e))?;

    let db_pool = db.clone();
    let read_usage = async {
        while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            match value.get("type").and_then(|v| v.as_str()) {
                Some("_devdy_usage") => {
                    if let Some(usage) = value.get("usage") {
                        if usage
                            .get("rate_limits_available")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false)
                            && usage
                                .get("rate_limits")
                                .and_then(|v| v.as_object())
                                .is_some()
                            && persist_plan_usage(&db_pool, &plan_usage_key, usage).await
                        {
                            let _ = app.emit(
                                "plan_usage_updated",
                                serde_json::json!({ "source": "probe" }),
                            );
                            return Ok(true);
                        }
                    }
                }
                Some("system") => {
                    if persist_plan_init_rate_limits(&db_pool, &plan_usage_key, &value).await {
                        let _ = app.emit(
                            "plan_usage_updated",
                            serde_json::json!({ "source": "probe" }),
                        );
                        return Ok(true);
                    }
                }
                Some("rate_limit_event") => {
                    if persist_plan_rate_limit_event(&db_pool, &plan_usage_key, &value).await {
                        let _ = app.emit(
                            "plan_usage_updated",
                            serde_json::json!({ "source": "probe" }),
                        );
                        return Ok(true);
                    }
                }
                Some("_devdy_done") | Some("_devdy_closed") => return Ok(false),
                Some("_devdy_error") => {
                    let err = value
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("usage probe failed");
                    return Err(err.to_string());
                }
                _ => {}
            }
        }
        Ok(false)
    };

    let outcome = time::timeout(std::time::Duration::from_secs(15), read_usage).await;
    if let Some(pid) = child.id() {
        crate::runs::sidecar::kill_process_group(pid);
    }
    let _ = child.kill().await;

    let result = match outcome {
        // Return the snapshot of the account actually probed, not the default's.
        Ok(Ok(true)) => load_plan_usage_key(db, &plan_usage_key).await,
        Ok(Ok(false)) => Err("usage probe completed without a fresh usage snapshot".to_string()),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("usage probe timed out".to_string()),
    };
    claim.finish(result.is_ok());
    result
}

/// Probe Codex now for fresh plan rate-limits via the app-server
/// `account/rateLimits/read` RPC (no thread, no turn, no quota spend). Spawns the
/// Codex sidecar in probe mode on `account_id` (else the default account, else
/// the global `~/.codex`), persists the returned snapshot under that account's
/// key, and returns it. Mirrors [`refresh_plan_usage`].
#[tauri::command]
pub async fn refresh_codex_plan_usage(
    app: AppHandle,
    db: State<'_, Db>,
    account_id: Option<String>,
) -> Result<Option<PlanUsage>, String> {
    probe_codex_account_plan_usage(&app, db.inner(), account_id.as_deref(), true).await
}

/// The accounts a full Codex refresh probes: each managed account, or the
/// global login (`None`) when there is none.
async fn codex_probe_accounts(db: &Db) -> Vec<Option<String>> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM codex_accounts ORDER BY is_default DESC, created_at")
            .fetch_all(db)
            .await
            .unwrap_or_default();
    if ids.is_empty() {
        vec![None]
    } else {
        ids.into_iter().map(Some).collect()
    }
}

/// [`probe_codex_account_plan_usage`] on the default account (Remote Control's
/// quota refresh).
pub async fn probe_codex_plan_usage(
    app: &AppHandle,
    db: &Db,
    forced: bool,
) -> Result<Option<PlanUsage>, String> {
    probe_codex_account_plan_usage(app, db, None, forced).await
}

/// The Codex rate-limit probe behind [`refresh_codex_plan_usage`], callable off
/// the command path. Shares the probe rate limit like
/// [`probe_claude_plan_usage`] (refused → the stored snapshot).
pub async fn probe_codex_account_plan_usage(
    app: &AppHandle,
    db: &Db,
    account_id: Option<&str>,
    forced: bool,
) -> Result<Option<PlanUsage>, String> {
    use crate::commands::codex_accounts as accounts;
    let account = accounts::resolve_runtime_account(db, account_id).await?;
    let account_id = account.as_ref().map(|a| a.id.clone());
    let plan_usage_key = accounts::codex_plan_usage_key(account_id.as_deref());
    let Some(claim) = crate::plan_probe::claim(&plan_usage_key, forced) else {
        return load_plan_usage_key(db, &plan_usage_key).await;
    };
    // A managed account without any login has nothing to probe.
    if let Some(a) = &account {
        if let Err(e) = accounts::ensure_runtime_login(db, a).await {
            claim.finish(false);
            return Err(e);
        }
    }
    let rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    let codex_sidecar_path = setting_value(&rows, "codex_sidecar_path");

    let cwd: String =
        sqlx::query_scalar("SELECT path FROM projects ORDER BY created_at DESC LIMIT 1")
            .fetch_optional(db)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| ".".to_string())
            });

    // Managed node + codex, held until the probe process is killed below.
    let launch = resolve_sidecar(app, crate::engines::Engine::Codex, &codex_sidecar_path)?;
    let node_bin = launch.node_bin();
    let mut cmd = launch.command();
    cmd.current_dir(&cwd);
    cmd.env("DEVDY_CODEX_USAGE_PROBE", "1");
    crate::commands::codex_app_server::apply_codex_home(
        &mut cmd,
        account.as_ref().map(|a| a.codex_home.as_path()),
    );
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    detach_sidecar_process_group(&mut cmd);
    cmd.kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn codex usage probe ({}): {}", node_bin, e))?;
    let _proc = crate::procs::track(
        crate::procs::ProcSpec::new(crate::procs::ProcKind::Probe, "Usage check (codex)"),
        child.id(),
    );
    let stdout = child
        .stdout
        .take()
        .ok_or("codex usage probe stdout unavailable")?;
    let mut lines = BufReader::new(stdout).lines();

    let db_pool = db.clone();
    let read_usage = async {
        while let Some(line) = lines.next_line().await.map_err(|e| e.to_string())? {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            match value.get("type").and_then(|v| v.as_str()) {
                Some("_devdy_usage") => {
                    if let Some(rl) = value.get("usage").and_then(|u| u.get("rate_limits")) {
                        if accounts::persist_codex_account_plan_usage(
                            &db_pool,
                            account_id.as_deref(),
                            rl,
                        )
                        .await
                        {
                            let _ = app.emit(
                                "plan_usage_updated",
                                serde_json::json!({ "provider": "codex", "account_id": account_id, "source": "probe" }),
                            );
                            accounts::request_codex_balance_eval(app);
                            return Ok(true);
                        }
                    }
                }
                Some("_devdy_done") | Some("_devdy_closed") => return Ok(false),
                Some("_devdy_error") => {
                    let err = value
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("codex usage probe failed");
                    if value.get("code").and_then(|c| c.as_str())
                        == Some(accounts::ERR_NOT_LOGGED_IN)
                    {
                        if let Some(id) = account_id.as_deref() {
                            accounts::mark_codex_account_needs_login(&db_pool, id).await;
                        }
                        return Err(accounts::account_error(accounts::ERR_NOT_LOGGED_IN, err));
                    }
                    return Err(err.to_string());
                }
                _ => {}
            }
        }
        Ok(false)
    };

    let outcome = time::timeout(std::time::Duration::from_secs(15), read_usage).await;
    if let Some(pid) = child.id() {
        crate::runs::sidecar::kill_process_group(pid);
    }
    let _ = child.kill().await;

    let result = match outcome {
        Ok(Ok(true)) => load_plan_usage_key(db, &plan_usage_key).await,
        Ok(Ok(false)) => {
            Err("codex usage probe completed without a fresh usage snapshot".to_string())
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err("codex usage probe timed out".to_string()),
    };
    claim.finish(result.is_ok());
    result
}

/// A `settings` row's value from a `SELECT key, value` result ("" when absent).
fn setting_value(rows: &[sqlx::sqlite::SqliteRow], key: &str) -> String {
    rows.iter()
        .find(|r| r.get::<String, _>("key") == key)
        .map(|r| r.get::<String, _>("value"))
        .unwrap_or_default()
}

/// The Codex snapshot key (also its probe gate key).
pub const CODEX_PLAN_USAGE_KEY: &str = "plan_usage_codex";

/// A single plan window resolved from the latest `/usage` snapshot: its
/// utilization plus the freshness/rollover metadata needed by both the badge
/// display and the run-blocking guardrail.
struct PlanWindowView {
    utilization: f64,
    resets_at: Option<String>,
    captured_at: Option<String>,
    is_stale: bool,
    status: Option<String>,
    rolled_over: bool,
}

/// Plan-window key → the period label to show for it.
fn window_key_to_period(key: &str) -> &'static str {
    match key {
        "five_hour" => "5h",
        _ => "week", // seven_day / seven_day_opus / seven_day_sonnet are weekly
    }
}

/// Highest-utilization weekly window (all-models `seven_day` plus the per-model
/// weekly windows when present) — the binding weekly constraint for the guardrail.
fn weekly_window(snapshot: &serde_json::Value, stale_secs: i64) -> Option<PlanWindowView> {
    let mut best: Option<PlanWindowView> = None;
    for k in ["seven_day", "seven_day_opus", "seven_day_sonnet"] {
        if let Some(v) = plan_window_by_key(k, snapshot, stale_secs) {
            let better = best
                .as_ref()
                .map(|b| v.utilization > b.utilization)
                .unwrap_or(true);
            if better {
                best = Some(v);
            }
        }
    }
    best
}

fn plan_window_by_key(
    key: &str,
    snapshot: &serde_json::Value,
    stale_secs: i64,
) -> Option<PlanWindowView> {
    if !snapshot
        .get("rate_limits_available")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return None;
    }
    let w = snapshot.get("windows").and_then(|w| w.get(key))?;
    let resets_at = w
        .get("resets_at")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let status = w
        .get("status")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let captured_at = snapshot
        .get("captured_at")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // The window has rolled over when its reset instant is already in the past:
    // the stored % predates the reset and no longer reflects the fresh window.
    let now = Utc::now();
    let rolled_over = resets_at
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| now > dt.with_timezone(&Utc))
        .unwrap_or(false);

    // Utilization only comes from `/usage`. Missing % is fine after a rollover
    // (treat as 0); otherwise there's no plan verdict yet — fall through.
    let util = match w.get("utilization").and_then(|v| v.as_f64()) {
        Some(u) if !rolled_over => u,
        _ if rolled_over => 0.0,
        _ => return None,
    };

    let is_stale = captured_at
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| {
            now.signed_duration_since(dt.with_timezone(&Utc)) > Duration::seconds(stale_secs.max(1))
        })
        .unwrap_or(true);
    Some(PlanWindowView {
        utilization: util,
        resets_at,
        captured_at,
        is_stale,
        status,
        rolled_over,
    })
}

/// Display threshold for the badge's warning tone, deliberately decoupled from
/// the guardrail's block thresholds (`budget_5h_percent` / `budget_week_percent`).
/// The badge reflects the account's REAL plan usage; the configured Usage budget
/// only gates run-blocking (see `enforce_budget`). 80% is a fixed, sensible
/// "getting close" heuristic.
const PLAN_DISPLAY_WARN_PERCENT: i64 = 80;

/// Settings KV key holding a Claude account's plan-usage snapshot. `None` (no
/// managed account) maps to the legacy global `plan_usage` key, so installs
/// without multi-account behave exactly as before; a specific account gets its
/// own `plan_usage:<id>` key so accounts never overwrite each other.
pub fn claude_plan_usage_key(account_id: Option<&str>) -> String {
    match account_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => format!("plan_usage:{id}"),
        None => "plan_usage".to_string(),
    }
}

/// Resolve which Claude plan-usage key the read-only badge/settings surfaces
/// should show: the current default account's key, or the global key when no
/// managed accounts exist.
async fn default_claude_plan_usage_key(db: &Db) -> String {
    let id = crate::commands::claude_accounts::default_account_id(db).await;
    claude_plan_usage_key(id.as_deref())
}

/// The Codex snapshot key the read-only badge shows: the default account's, or
/// the global key when no managed account exists.
async fn default_codex_plan_usage_key(db: &Db) -> String {
    let id = crate::commands::codex_accounts::default_account_id(db).await;
    crate::commands::codex_accounts::codex_plan_usage_key(id.as_deref())
}

/// Read the latest plan snapshot JSON (`key`) and `plan_stale_secs` from the
/// settings KV — everything the badge needs, without touching the guardrail's
/// block-threshold / token-limit settings.
async fn read_plan_snapshot(db: &Db, key: &str) -> Result<(Option<String>, i64), String> {
    let rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    let mut plan_json: Option<String> = None;
    let mut stale_secs: i64 = 120;
    for row in &rows {
        let k: String = row.get("key");
        let value: String = row.get("value");
        match k.as_str() {
            s if s == key => plan_json = Some(value),
            "plan_stale_secs" => {
                stale_secs = value.trim().parse::<i64>().unwrap_or(120).clamp(10, 3600)
            }
            _ => {}
        }
    }
    Ok((plan_json, stale_secs))
}

/// Pick the SMALLEST available plan window, independent of any configured budget
/// period. Preference order: rolling 5h first, then the weekly windows. So the
/// badge always shows the 5h window when its data is present, and only falls
/// back to weekly when it isn't. This is a real plan-usage glance, not the
/// guardrail.
fn plan_display_view(
    snapshot: &serde_json::Value,
    stale_secs: i64,
) -> Option<(String, PlanWindowView)> {
    for k in [
        "five_hour",
        "seven_day",
        "seven_day_opus",
        "seven_day_sonnet",
    ] {
        if let Some(v) = plan_window_by_key(k, snapshot, stale_secs) {
            return Some((window_key_to_period(k).to_string(), v));
        }
    }
    None
}

/// Build the badge verdict from a plan snapshot, independent of the Usage budget
/// setting. Warning/over come from the plan's own live status plus a fixed
/// display threshold — never from the guardrail block thresholds. Returns
/// `disabled` when no plan window is present (e.g. API-key sessions).
fn plan_display_status(plan_json: Option<&str>, stale_secs: i64) -> BudgetStatus {
    if let Some(snapshot) =
        plan_json.and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
    {
        if let Some((period, view)) = plan_display_view(&snapshot, stale_secs) {
            let percent = view.utilization.round() as i64;
            let blocked = view.status.as_deref() == Some("blocked");
            return BudgetStatus {
                source: "plan".into(),
                period,
                percent,
                // Amber is driven purely by the DISPLAYED window's own %. The live
                // `warning` status is deliberately NOT used here: Claude attaches
                // an "allowed_warning" state to a window even when that window's %
                // is low (the warning is about a different constraint), which made
                // the badge turn amber at ~18%. A real hard block still shows red.
                is_warning: !view.rolled_over && percent >= PLAN_DISPLAY_WARN_PERCENT,
                is_over: !view.rolled_over && (percent >= 100 || blocked),
                reset: view.resets_at,
                captured_at: view.captured_at,
                is_stale: view.is_stale,
                status: view.status,
                rolled_over: view.rolled_over,
            };
        }
    }
    BudgetStatus {
        source: "disabled".into(),
        period: "week".into(),
        percent: 0,
        is_warning: false,
        is_over: false,
        reset: None,
        captured_at: None,
        is_stale: false,
        status: None,
        rolled_over: false,
    }
}

/// One plan window as the badge would show it (same warning/over rules as
/// [`plan_display_status`]), for surfaces that show BOTH windows at once.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlanWindowStatus {
    /// 0-100+; percent of the window consumed (0 once it rolled over).
    pub percent: i64,
    pub is_warning: bool,
    pub is_over: bool,
    /// RFC3339 reset instant.
    pub reset: Option<String>,
    pub captured_at: Option<String>,
    pub is_stale: bool,
    pub rolled_over: bool,
}

/// The rolling 5h window and the binding weekly window of one snapshot; a
/// window with no data is `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PlanWindowsStatus {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<PlanWindowStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub week: Option<PlanWindowStatus>,
    /// The subscription tier the snapshot reports ('pro' | 'max' | …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
}

fn window_status(view: PlanWindowView) -> PlanWindowStatus {
    let percent = view.utilization.round() as i64;
    let blocked = view.status.as_deref() == Some("blocked");
    PlanWindowStatus {
        percent,
        is_warning: !view.rolled_over && percent >= PLAN_DISPLAY_WARN_PERCENT,
        is_over: !view.rolled_over && (percent >= 100 || blocked),
        reset: view.resets_at,
        captured_at: view.captured_at,
        is_stale: view.is_stale,
        rolled_over: view.rolled_over,
    }
}

/// Both windows of a plan snapshot (pure; see [`plan_windows_status`]).
pub(crate) fn plan_windows_from(plan_json: Option<&str>, stale_secs: i64) -> PlanWindowsStatus {
    let Some(snapshot) = plan_json.and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
    else {
        return PlanWindowsStatus::default();
    };
    PlanWindowsStatus {
        five_hour: plan_window_by_key("five_hour", &snapshot, stale_secs).map(window_status),
        week: weekly_window(&snapshot, stale_secs).map(window_status),
        plan: snapshot
            .get("subscription_type")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    }
}

/// Both plan windows for a snapshot key, off the Tauri command path (the
/// Remote Control forwarder and quota notifications). Empty on read errors.
pub async fn plan_windows_status(db: &Db, key: &str) -> PlanWindowsStatus {
    match read_plan_snapshot(db, key).await {
        Ok((plan_json, stale_secs)) => plan_windows_from(plan_json.as_deref(), stale_secs),
        Err(_) => PlanWindowsStatus::default(),
    }
}

/// Whether a snapshot key has ever captured plan data (used to skip probing a
/// provider the user never runs).
pub async fn has_plan_snapshot(db: &Db, key: &str) -> bool {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .is_some()
}

/// Warning margin: a window is "approaching" its block threshold once it reaches
/// this fraction of it. Drives the more-careful Claude usage-capture mode.
const GUARDRAIL_WARN_RATIO: f64 = 0.9;

/// The run-blocking guardrail verdict for a specific `engine`. Checks that
/// engine's REAL plan windows — the rolling 5h window and the weekly window —
/// against the separately-configured block thresholds (`budget_5h_percent` /
/// `budget_week_percent`). Blocks when ANY configured window reaches its
/// threshold; a window with no threshold (empty) or no data is skipped. When the
/// engine has no plan data (e.g. API-key sessions) the guardrail is inactive.
/// Used by `enforce_budget` (run blocking), the Claude usage-capture mode, and
/// the composer lock.
pub async fn budget_status_for(
    db: &Db,
    engine: &str,
    account_id: Option<&str>,
) -> Result<BudgetStatus, String> {
    // Which snapshot key applies to this run's resolved account (of `engine`).
    let plan_key = if engine == "codex" {
        crate::commands::codex_accounts::codex_plan_usage_key(account_id)
    } else {
        claude_plan_usage_key(account_id)
    };
    let rows = sqlx::query("SELECT key, value FROM settings")
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
    let mut block_5h: i64 = 0;
    let mut block_week: i64 = 0;
    let mut stale_secs: i64 = 120;
    let mut plan_json: Option<String> = None;
    for row in &rows {
        let key: String = row.get("key");
        let value: String = row.get("value");
        match key.as_str() {
            "budget_5h_percent" => {
                block_5h = value.trim().parse::<i64>().unwrap_or(0).clamp(0, 100)
            }
            "budget_week_percent" => {
                block_week = value.trim().parse::<i64>().unwrap_or(0).clamp(0, 100)
            }
            "plan_stale_secs" => {
                stale_secs = value.trim().parse::<i64>().unwrap_or(120).clamp(10, 3600)
            }
            s if s == plan_key => plan_json = Some(value),
            _ => {}
        }
    }

    // 1) Real plan windows for this engine (the true ceiling).
    if let Some(snapshot) = plan_json
        .as_deref()
        .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
    {
        let five = plan_window_by_key("five_hour", &snapshot, stale_secs);
        let week = weekly_window(&snapshot, stale_secs);
        if five.is_some() || week.is_some() {
            let mut is_over = false;
            let mut is_warning = false;
            // Report the window nearest to (or furthest over) its threshold; a
            // configured window always outranks an unconfigured one.
            let mut report: Option<(i64, &'static str, PlanWindowView)> = None;
            for (view_opt, threshold, period) in
                [(five, block_5h, "5h"), (week, block_week, "week")]
            {
                let Some(view) = view_opt else { continue };
                let util = view.utilization.round() as i64;
                let blocked = view.status.as_deref() == Some("blocked");
                let warning_status = view.status.as_deref() == Some("warning");
                if threshold > 0 && !view.rolled_over {
                    if util >= threshold || blocked {
                        is_over = true;
                    }
                    if util as f64 >= threshold as f64 * GUARDRAIL_WARN_RATIO
                        || warning_status
                        || blocked
                    {
                        is_warning = true;
                    }
                }
                let rank = if threshold > 0 {
                    util - threshold
                } else {
                    util - 1000
                };
                let better = report.as_ref().map(|(r, _, _)| rank > *r).unwrap_or(true);
                if better {
                    report = Some((rank, period, view));
                }
            }
            if let Some((_, period, view)) = report {
                return Ok(BudgetStatus {
                    source: "plan".into(),
                    period: period.into(),
                    percent: view.utilization.round() as i64,
                    is_warning,
                    is_over,
                    reset: view.resets_at,
                    captured_at: view.captured_at,
                    is_stale: view.is_stale,
                    status: view.status,
                    rolled_over: view.rolled_over,
                });
            }
        }
    }

    // 2) No usable plan data for this engine — guardrail inactive.
    Ok(BudgetStatus {
        source: "disabled".into(),
        period: "week".into(),
        percent: 0,
        is_warning: false,
        is_over: false,
        reset: None,
        captured_at: None,
        is_stale: false,
        status: None,
        rolled_over: false,
    })
}

/// Plan-usage badge status for a snapshot key (`plan_usage` | `plan_usage_codex`),
/// callable OFF the Tauri command path (e.g. the Remote Control forwarder, which
/// mirrors these badges to a controller). Falls back to the `disabled` shape on
/// any read error so the caller always gets a renderable status.
pub async fn budget_status(db: &Db, key: &str) -> BudgetStatus {
    match read_plan_snapshot(db, key).await {
        Ok((plan_json, stale_secs)) => plan_display_status(plan_json.as_deref(), stale_secs),
        Err(_) => plan_display_status(None, 0),
    }
}

/// The exact % the usage chip shows for one Claude account (its smallest plan
/// window, 5h first). `None` when the account has no plan snapshot yet.
pub async fn claude_display_percent(db: &Db, account_id: &str) -> Option<f64> {
    let key = claude_plan_usage_key(Some(account_id));
    let (plan_json, stale_secs) = read_plan_snapshot(db, &key).await.ok()?;
    let status = plan_display_status(plan_json.as_deref(), stale_secs);
    (status.source == "plan").then_some(status.percent as f64)
}

#[tauri::command]
pub async fn get_budget_status(db: State<'_, Db>) -> Result<BudgetStatus, String> {
    // Badge = the DEFAULT Claude account's REAL plan usage (most-constraining
    // window), independent of the Usage budget setting. That setting only gates
    // run-blocking via `enforce_budget`. Multi-account: each account keeps its
    // own snapshot; the badge follows whichever account is currently default.
    let key = default_claude_plan_usage_key(db.inner()).await;
    let (plan_json, stale_secs) = read_plan_snapshot(db.inner(), &key).await?;
    Ok(plan_display_status(plan_json.as_deref(), stale_secs))
}

#[tauri::command]
pub async fn get_codex_budget_status(db: State<'_, Db>) -> Result<BudgetStatus, String> {
    // Same as the Claude badge: the account's REAL Codex rate-limit usage,
    // independent of the Usage budget setting.
    let key = default_codex_plan_usage_key(db.inner()).await;
    let (plan_json, stale_secs) = read_plan_snapshot(db.inner(), &key).await?;
    Ok(plan_display_status(plan_json.as_deref(), stale_secs))
}

/// Plan-usage badge for one specific Claude account, read from its own snapshot
/// key. `disabled` shape when that account has captured no usage yet (no run has
/// executed under it since it was added). Used by the Settings account list to
/// show each account's utilization separately.
#[tauri::command]
pub async fn get_claude_account_budget(
    db: State<'_, Db>,
    account_id: String,
) -> Result<BudgetStatus, String> {
    let key = claude_plan_usage_key(Some(&account_id));
    let (plan_json, stale_secs) = read_plan_snapshot(db.inner(), &key).await?;
    Ok(plan_display_status(plan_json.as_deref(), stale_secs))
}

/// Preflight the run-blocking guardrail for `engine` WITHOUT side effects, so
/// the UI can confirm a budget override BEFORE it optimistically echoes the
/// user's message. Same verdict `enforce_budget` acts on.
#[tauri::command]
pub async fn get_run_budget(
    db: State<'_, Db>,
    engine: String,
    run_id: Option<String>,
    project_id: Option<String>,
) -> Result<BudgetStatus, String> {
    // The same account `enforce_budget` gates the turn on.
    let _ = project_id;
    let account_id = turn_account_id(db.inner(), &engine, run_id.as_deref()).await;
    budget_status_for(db.inner(), &engine, account_id.as_deref()).await
}

/// The Claude account a turn of `run_id` runs on: a running run keeps the
/// account its sidecar spawned with (`runs.claude_account_id`); any other turn
/// spawns on the current default account (Settings / auto-balance).
pub async fn turn_claude_account_id(db: &Db, run_id: Option<&str>) -> Option<String> {
    if let Some(run_id) = run_id.filter(|s| !s.trim().is_empty()) {
        let row: Option<(String, Option<String>)> =
            sqlx::query_as("SELECT status, claude_account_id FROM runs WHERE id = ?")
                .bind(run_id)
                .fetch_optional(db)
                .await
                .ok()
                .flatten();
        if let Some((status, account_id)) = row {
            if status == "running" {
                return account_id;
            }
        }
    }
    crate::commands::claude_accounts::default_account_id(db).await
}

/// The Codex account a turn of `run_id` runs on: a running run keeps the
/// account its sidecar spawned with (`runs.codex_account_id`); a resume stays
/// on the account its thread was created under (`codex_account_origin`, None =
/// `~/.codex`) since a thread only resumes from its own `CODEX_HOME`; a run
/// with no thread yet (a fresh start) spawns on the current default account.
pub async fn turn_codex_account_id(db: &Db, run_id: Option<&str>) -> Option<String> {
    if let Some(run_id) = run_id.filter(|s| !s.trim().is_empty()) {
        let row = sqlx::query(
            "SELECT status, session_id, codex_account_id, codex_account_origin FROM runs WHERE id = ?",
        )
        .bind(run_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
        if let Some(row) = row {
            if row.get::<String, _>("status") == "running" {
                return row.get("codex_account_id");
            }
            if row
                .get::<Option<String>, _>("session_id")
                .is_some_and(|s| !s.trim().is_empty())
            {
                return row.get("codex_account_origin");
            }
        }
    }
    crate::commands::codex_accounts::default_account_id(db).await
}

/// The account of `engine` a turn of `run_id` is gated on (see
/// [`turn_claude_account_id`] / [`turn_codex_account_id`]).
pub async fn turn_account_id(db: &Db, engine: &str, run_id: Option<&str>) -> Option<String> {
    if engine == "codex" {
        turn_codex_account_id(db, run_id).await
    } else {
        turn_claude_account_id(db, run_id).await
    }
}

/// Guardrail used at every token-consuming entry point (start / resume /
/// follow-up). Refuses when the budget is over, unless the user explicitly
/// overrode it. The error is prefixed `BUDGET_EXCEEDED` so the UI can offer a
/// one-click override.
pub async fn enforce_budget(
    db: &Db,
    engine: &str,
    account_id: Option<&str>,
    override_budget: bool,
) -> Result<(), String> {
    if override_budget {
        return Ok(());
    }
    let status = budget_status_for(db, engine, account_id).await?;
    if status.is_over {
        return Err(format!(
            "BUDGET_EXCEEDED: {} usage at {}% of the {} limit",
            status.source, status.percent, status.period
        ));
    }
    Ok(())
}

#[cfg(test)]
mod account_stats_tests {
    use super::*;

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for q in [
            "INSERT INTO projects (id, name, path, created_at) VALUES ('p', 'proj', '/tmp/p', '2026-01-01')",
            "INSERT INTO claude_accounts (id, label, config_dir, created_at) VALUES ('a1', 'Work', '/tmp/a1', '2026-01-01')",
            "INSERT INTO claude_accounts (id, label, config_dir, created_at) VALUES ('a2', 'Personal', '/tmp/a2', '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, claude_account_id, created_at) VALUES ('r1', 'p', 'session', 'claude', 'a1', '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, claude_account_id, created_at) VALUES ('r2', 'p', 'session', 'claude', 'a2', '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, claude_account_id, created_at) VALUES ('r3', 'p', 'session', 'claude', NULL, '2026-01-01')",
            "INSERT INTO runs (id, project_id, type, engine, claude_account_id, created_at) VALUES ('r4', 'p', 'session', 'codex', NULL, '2026-01-01')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        db
    }

    async fn usage(db: &Db, id: &str, run: &str, engine: &str, tokens: i64) {
        sqlx::query(
            "INSERT INTO run_usage (id, run_id, project_id, project_name, engine, total_tokens, cost_usd, created_at) \
             VALUES (?, ?, 'p', 'proj', ?, ?, 0, '2026-10-27T00:00:00Z')",
        )
        .bind(id)
        .bind(run)
        .bind(engine)
        .bind(tokens)
        .execute(db)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_running_turn_is_gated_on_its_own_account_else_the_default() {
        let db = db().await;
        sqlx::query("UPDATE claude_accounts SET is_default = (id = 'a2')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("UPDATE runs SET status = 'running' WHERE id = 'r1'")
            .execute(&db)
            .await
            .unwrap();
        // Running on a1 (spawned before the default moved): a1.
        assert_eq!(
            turn_claude_account_id(&db, Some("r1")).await.as_deref(),
            Some("a1")
        );
        // Idle: its next turn spawns on the default, whatever it used before.
        sqlx::query("UPDATE runs SET status = 'done' WHERE id = 'r1'")
            .execute(&db)
            .await
            .unwrap();
        assert_eq!(
            turn_claude_account_id(&db, Some("r1")).await.as_deref(),
            Some("a2")
        );
        assert_eq!(
            turn_claude_account_id(&db, None).await.as_deref(),
            Some("a2")
        );
    }

    #[tokio::test]
    async fn ledger_rows_are_stamped_and_split_per_account() {
        let db = db().await;
        usage(&db, "u1", "r1", "claude", 100).await;
        usage(&db, "u2", "r1", "claude", 50).await;
        usage(&db, "u3", "r2", "claude", 30).await;
        usage(&db, "u4", "r3", "claude", 7).await;
        usage(&db, "u5", "r4", "codex", 1000).await;
        // The run moving to another account later must not rewrite history.
        sqlx::query("UPDATE runs SET claude_account_id = 'a2' WHERE id = 'r1'")
            .execute(&db)
            .await
            .unwrap();

        let all = usage_stats(&db, &StatsFilter::default()).await.unwrap();
        let split: Vec<(Option<&str>, Option<&str>, i64, i64)> = all
            .by_account
            .iter()
            .map(|a| {
                (
                    a.account_id.as_deref(),
                    a.account_label.as_deref(),
                    a.tokens,
                    a.runs,
                )
            })
            .collect();
        assert_eq!(
            split,
            vec![
                (Some("a1"), Some("Work"), 150, 1),
                (Some("a2"), Some("Personal"), 30, 1),
                (None, None, 7, 1),
            ]
        );

        let a1 = usage_stats(
            &db,
            &StatsFilter {
                account_id: Some("a1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(a1.summary.total_tokens, 150);

        // "No account" is Claude-only: codex usage never lands there.
        let none = usage_stats(
            &db,
            &StatsFilter {
                account_id: Some(NO_ACCOUNT.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(none.summary.total_tokens, 7);
    }

    /// Codex usage is split per Codex account (stamped from the run by the
    /// `trg_run_usage_codex_account` trigger), and `codex_account_id` filters it.
    #[tokio::test]
    async fn codex_ledger_rows_are_split_per_codex_account() {
        let db = db().await;
        for q in [
            "INSERT INTO codex_accounts (id, label, codex_home, created_at) VALUES ('c1', 'Plus', '/tmp/c1', '2026-01-01')",
            "UPDATE runs SET codex_account_id = 'c1' WHERE id = 'r4'",
            "INSERT INTO runs (id, project_id, type, engine, created_at) VALUES ('r5', 'p', 'session', 'codex', '2026-01-01')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        usage(&db, "u1", "r4", "codex", 40).await;
        usage(&db, "u2", "r5", "codex", 2).await;
        usage(&db, "u3", "r1", "claude", 9).await;

        let all = usage_stats(&db, &StatsFilter::default()).await.unwrap();
        let split: Vec<(Option<&str>, Option<&str>, i64)> = all
            .by_codex_account
            .iter()
            .map(|a| {
                (
                    a.account_id.as_deref(),
                    a.account_label.as_deref(),
                    a.tokens,
                )
            })
            .collect();
        assert_eq!(split, vec![(Some("c1"), Some("Plus"), 40), (None, None, 2)]);
        assert!(all
            .by_account
            .iter()
            .all(|a| a.account_id.as_deref() != Some("c1")));

        let c1 = usage_stats(
            &db,
            &StatsFilter {
                codex_account_id: Some("c1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(c1.summary.total_tokens, 40);
        let global = usage_stats(
            &db,
            &StatsFilter {
                codex_account_id: Some(NO_ACCOUNT.into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(global.summary.total_tokens, 2);
        // A Codex id is not a Claude account filter.
        let as_claude = usage_stats(
            &db,
            &StatsFilter {
                account_id: Some("c1".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(as_claude.summary.total_tokens, 0);
    }

    /// The Quota overview carries one card per Codex account (default first)
    /// next to the Claude ones, each with its own snapshot; `codex` is the
    /// default account's.
    #[tokio::test]
    async fn overview_lists_every_codex_account() {
        let db = db().await;
        for q in [
            "INSERT INTO codex_accounts (id, label, codex_home, is_default, created_at) VALUES ('c1', 'Alpha', '/tmp/c1', 0, '2026-01-01')",
            "INSERT INTO codex_accounts (id, label, codex_home, is_default, created_at) VALUES ('c2', 'Beta', '/tmp/c2', 1, '2026-01-02')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        crate::commands::codex_accounts::persist_codex_account_plan_usage(
            &db,
            Some("c1"),
            &codex_rate_limits(30.0),
        )
        .await;
        crate::commands::codex_accounts::persist_codex_account_plan_usage(
            &db,
            Some("c2"),
            &codex_rate_limits(60.0),
        )
        .await;
        let o = plan_usage_overview(&db).await;
        let cards: Vec<(&str, bool, i64)> = o
            .codex_accounts
            .iter()
            .map(|a| (a.id.as_str(), a.active, a.budget.percent))
            .collect();
        assert_eq!(cards, vec![("c2", true, 60), ("c1", false, 30)]);
        assert_eq!(o.codex.percent, 60);
        let json = serde_json::to_value(&o).unwrap();
        assert_eq!(json["codex_accounts"][0]["label"], "Beta");
        assert!(json["codex_accounts"][0]["windows"]["five_hour"].is_object());
    }

    fn codex_rate_limits(used: f64) -> serde_json::Value {
        serde_json::json!({
            "primary": { "usedPercent": used, "windowDurationMins": 300, "resetsAt": 4_102_444_800i64 },
            "planType": "plus",
        })
    }

    /// Live usage lands under the run's own account key; the run guardrail
    /// then blocks only that account (and the global key stays apart).
    #[tokio::test]
    async fn codex_usage_and_guardrail_are_per_account() {
        let db = db().await;
        sqlx::query("INSERT INTO settings (key, value) VALUES ('budget_5h_percent', '90')")
            .execute(&db)
            .await
            .unwrap();
        let key_a = crate::commands::codex_accounts::codex_plan_usage_key(Some("ca"));
        assert_eq!(key_a, "plan_usage_codex:ca");
        assert!(
            crate::commands::codex_sessions::persist_codex_plan_usage_at(
                &db,
                &key_a,
                &codex_rate_limits(95.0)
            )
            .await
        );
        assert!(
            crate::commands::codex_accounts::persist_codex_account_plan_usage(
                &db,
                Some("cb"),
                &codex_rate_limits(20.0)
            )
            .await
        );

        let a = budget_status_for(&db, "codex", Some("ca")).await.unwrap();
        assert_eq!(
            (a.source.as_str(), a.percent, a.is_over),
            ("plan", 95, true)
        );
        let b = budget_status_for(&db, "codex", Some("cb")).await.unwrap();
        assert_eq!((b.percent, b.is_over), (20, false));
        // The global ~/.codex snapshot is untouched (no data → inactive).
        assert_eq!(
            budget_status_for(&db, "codex", None).await.unwrap().source,
            "disabled"
        );
        // A Claude account id never reads a Codex key.
        assert_eq!(
            budget_status_for(&db, "claude", Some("ca"))
                .await
                .unwrap()
                .source,
            "disabled"
        );

        let err = enforce_budget(&db, "codex", Some("ca"), false)
            .await
            .unwrap_err();
        assert!(err.starts_with("BUDGET_EXCEEDED"), "{err}");
        enforce_budget(&db, "codex", Some("cb"), false)
            .await
            .unwrap();
        enforce_budget(&db, "codex", Some("ca"), true)
            .await
            .unwrap();
    }
}

#[cfg(test)]
mod plan_window_tests {
    use super::*;

    fn snapshot(five_hour: serde_json::Value, captured_at: &str) -> serde_json::Value {
        serde_json::json!({
            "captured_at": captured_at,
            "rate_limits_available": true,
            "windows": { "five_hour": five_hour },
        })
    }

    #[test]
    fn fresh_utilization_is_not_stale() {
        let now = Utc::now().to_rfc3339();
        let future = (Utc::now() + Duration::hours(2)).to_rfc3339();
        let snap = snapshot(
            serde_json::json!({ "utilization": 42.0, "resets_at": future, "status": "allowed" }),
            &now,
        );
        let v = plan_window_by_key("five_hour", &snap, 120).expect("plan window");
        assert_eq!(v.utilization.round() as i64, 42);
        assert!(!v.is_stale);
        assert!(!v.rolled_over);
        assert_eq!(v.status.as_deref(), Some("allowed"));
    }

    #[test]
    fn old_snapshot_is_stale() {
        let old = (Utc::now() - Duration::minutes(30)).to_rfc3339();
        let future = (Utc::now() + Duration::hours(2)).to_rfc3339();
        let snap = snapshot(
            serde_json::json!({ "utilization": 10.0, "resets_at": future }),
            &old,
        );
        let v = plan_window_by_key("five_hour", &snap, 120).expect("plan window");
        assert!(v.is_stale);
    }

    #[test]
    fn past_reset_rolls_over_to_zero() {
        let now = Utc::now().to_rfc3339();
        let past = (Utc::now() - Duration::minutes(5)).to_rfc3339();
        let snap = snapshot(
            serde_json::json!({ "utilization": 88.0, "resets_at": past }),
            &now,
        );
        let v = plan_window_by_key("five_hour", &snap, 120).expect("plan window");
        assert!(v.rolled_over);
        assert_eq!(v.utilization.round() as i64, 0);
    }

    #[test]
    fn missing_utilization_without_rollover_yields_no_verdict() {
        let now = Utc::now().to_rfc3339();
        let future = (Utc::now() + Duration::hours(2)).to_rfc3339();
        // Only a rate_limit_event landed (status/reset but no %): no plan verdict.
        let snap = snapshot(
            serde_json::json!({ "utilization": null, "resets_at": future, "status": "allowed" }),
            &now,
        );
        assert!(plan_window_by_key("five_hour", &snap, 120).is_none());
    }

    #[test]
    fn weekly_window_picks_highest_utilization() {
        let now = Utc::now().to_rfc3339();
        let future = (Utc::now() + Duration::hours(48)).to_rfc3339();
        let snap = serde_json::json!({
            "captured_at": now,
            "rate_limits_available": true,
            "windows": {
                "seven_day": { "utilization": 38.0, "resets_at": future },
                "seven_day_opus": { "utilization": 71.0, "resets_at": future },
            },
        });
        let v = weekly_window(&snap, 120).expect("weekly window");
        assert_eq!(v.utilization.round() as i64, 71);
    }

    #[test]
    fn both_windows_are_reported_with_their_own_tone() {
        let now = Utc::now().to_rfc3339();
        let soon = (Utc::now() + Duration::hours(1)).to_rfc3339();
        let later = (Utc::now() + Duration::hours(60)).to_rfc3339();
        let json = serde_json::json!({
            "captured_at": now,
            "subscription_type": "max",
            "rate_limits_available": true,
            "windows": {
                "five_hour": { "utilization": 100.0, "resets_at": soon },
                "seven_day": { "utilization": 81.0, "resets_at": later },
                "seven_day_opus": { "utilization": 12.0, "resets_at": later },
            },
        })
        .to_string();
        let w = plan_windows_from(Some(&json), 120);
        let five = w.five_hour.expect("5h");
        assert_eq!(
            (five.percent, five.is_warning, five.is_over),
            (100, true, true)
        );
        assert_eq!(five.reset.as_deref(), Some(soon.as_str()));
        let week = w.week.expect("week");
        assert_eq!(
            (week.percent, week.is_warning, week.is_over),
            (81, true, false)
        );
        assert_eq!(w.plan.as_deref(), Some("max"));
        assert!(!five.is_stale);
    }

    #[test]
    fn a_rolled_over_window_is_quiet_and_missing_data_is_absent() {
        let now = Utc::now().to_rfc3339();
        let past = (Utc::now() - Duration::minutes(1)).to_rfc3339();
        let json = serde_json::json!({
            "captured_at": now,
            "rate_limits_available": true,
            "windows": { "five_hour": { "utilization": 97.0, "resets_at": past } },
        })
        .to_string();
        let w = plan_windows_from(Some(&json), 120);
        let five = w.five_hour.expect("5h");
        assert_eq!(
            (
                five.percent,
                five.is_warning,
                five.is_over,
                five.rolled_over
            ),
            (0, false, false, true)
        );
        assert!(w.week.is_none());
        assert_eq!(plan_windows_from(None, 120), PlanWindowsStatus::default());
        assert_eq!(
            plan_windows_from(Some("not json"), 120),
            PlanWindowsStatus::default()
        );
        // An API-key session has no plan windows at all.
        let api = serde_json::json!({ "captured_at": now, "rate_limits_available": false, "windows": {} }).to_string();
        assert_eq!(plan_windows_from(Some(&api), 120).five_hour, None);
    }
}
