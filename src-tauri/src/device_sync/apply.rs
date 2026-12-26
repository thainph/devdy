//! Apply an analysed device sync plan, record its undo history, and undo it.
//!
//! Rules (the user only ever loses what they chose to replace):
//! - Every item is re-read right before it is touched (compare-and-swap on its synced-fields
//!   hash): an item edited here since the analysis is left alone, and its base is not recorded.
//! - Its history entry (previous local copy, previous secret in the Keychain store, the group
//!   memberships / project links a deletion removes with it) is saved BEFORE it is changed; an
//!   item whose previous secret can't be saved is not applied.
//! - After a write the item is read again: when it doesn't match the source's copy (a merge-only
//!   writer, a project / account missing here…) it is reported as partially applied and the base
//!   is not recorded as agreed.
//! - An undo only overwrites or removes an item that still has the exact fingerprint the sync left
//!   (whole entry + secret, e.g. a Slack thread fetched later is left alone), restores or clears
//!   its secret as it was, and reports "restored" only when the result matches the previous copy.

use crate::commands::aws_sso::ProfileMerge;
use crate::commands::groups::{self, GroupKind};
use crate::commands::settings_backup::{
    self as backup, AwsEntry, Bundle, ClaudeEntry, CodexEntry, GithubEntry, GitlabEntry,
    GoogleEntry, GroupEntry, NoteEntry, ProjectEntry, ProjectMatch, RuleEntry, SecretPayload,
    ServerSecretEntry, SkillEntry, SlackAccountEntry, SlackCustomerEntry, SlackThreadEntry,
    TodoEntry, Upsert, VpsEntry,
};
use crate::commands::{
    aws_accounts, azure_accounts, claude_accounts, cloudflare_accounts, codex_accounts,
    github_accounts, gitlab_accounts, google, mcp, notes, rules, skills, todos,
};
use crate::db::Db;
use crate::device_sync::bundle::{
    collect_builtin_disabled, missing_folders, projects_using, sync_project, SyncCategories,
    SyncWarning,
};
use crate::device_sync::items::{
    delete_order, extract_items, is_unset, kind_info, kind_order, source_id, Category, Item,
};
use crate::device_sync::plan::{
    conflict_id, ikey, now_ms, sections_of, seeded_clock, set_category, suggested_side, ApplyEnv,
    Impact, ItemKey, Plan, PlannedItem, Side,
};
use crate::device_sync::versioning::{entries_to_prune, Decision};
use crate::secrets;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tauri::{Emitter, Manager};

// ---- Report ----------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SyncCounts {
    /// New here, from the source.
    pub created: u32,
    /// Taken from the source over an unchanged local copy.
    pub updated: u32,
    pub unchanged: u32,
    pub deleted: u32,
    /// Deleted here and not re-created, project not on this machine, or edited meanwhile.
    pub skipped: u32,
    /// Changed only here: kept.
    pub kept: u32,
    /// Conflicts resolved with the source's / this machine's copy.
    pub resolved_a: u32,
    pub resolved_b: u32,
    /// Written, but not fully like the source's copy (see the warnings); the next sync asks again.
    pub partial: u32,
    /// Could not be written (see the warnings).
    pub failed: u32,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    /// Per kind (`todos`, `skills`, `githubAccounts`, `projects`…).
    pub counts: BTreeMap<String, SyncCounts>,
    pub warnings: Vec<SyncWarning>,
    /// The undo history entry of this sync (`None` when nothing was changed).
    pub history_id: Option<String>,
}

/// Totals over every kind (history summary, last sync line).
pub(crate) fn totals_of(counts: &BTreeMap<String, SyncCounts>) -> SyncCounts {
    let mut t = SyncCounts::default();
    for c in counts.values() {
        t.created += c.created;
        t.updated += c.updated;
        t.unchanged += c.unchanged;
        t.deleted += c.deleted;
        t.skipped += c.skipped;
        t.kept += c.kept;
        t.resolved_a += c.resolved_a;
        t.resolved_b += c.resolved_b;
        t.partial += c.partial;
        t.failed += c.failed;
    }
    t
}

// ---- Reading one item ------------------------------------------------------------

/// This machine's copy of one item right now (`None`: not here).
pub(crate) async fn current_item(
    env: &ApplyEnv<'_>,
    db: &Db,
    kind: &'static str,
    key: &str,
    hmac: &[u8; 32],
) -> Result<Option<Item>, String> {
    let info = kind_info(kind).ok_or_else(|| format!("unknown kind {kind}"))?;
    let mut cats = SyncCategories::default();
    set_category(&mut cats, info.category);
    let mut bundle = Bundle::default();
    let mut secret = SecretPayload::default();
    let mut builtin = BTreeMap::new();
    match kind {
        "notes" => bundle.notes = backup::collect_notes(db, Some(key)).await?,
        "todos" => bundle.todos = backup::collect_todos(db, Some(key)).await?,
        "slackThreads" => match local_id(db, kind, key).await? {
            Some(id) => bundle.slack_threads = backup::collect_slack(db, Some(&id)).await?.0,
            None => return Ok(None),
        },
        "settings" => {
            let value: Option<String> =
                sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
                    .bind(key)
                    .fetch_optional(db)
                    .await
                    .map_err(|e| e.to_string())?;
            if let Some(v) = value {
                bundle.settings.insert(key.to_string(), v);
            }
        }
        "skills" | "rules" => {
            let (s, r, _, _) = backup::collect_library(db, true, Some(key)).await?;
            bundle.skills = s;
            bundle.rules = r;
        }
        _ => {
            let sections = backup::Sections {
                lenient: true,
                ..sections_of(&cats)
            };
            (bundle, secret) =
                backup::collect_sections_in(db, env.app_data.as_deref(), "", env.secrets, sections)
                    .await?;
            if cats.projects {
                builtin = collect_builtin_disabled(db).await?;
            }
        }
    }
    let found = extract_items(&bundle, &secret, &builtin, &cats, hmac)
        .into_iter()
        .find(|i| i.kind == kind && i.key == key);
    #[cfg(test)]
    let found = found.map(fake_secret);
    Ok(found)
}

// The unit tests have no Keychain: this makes every item read back with a secret.
#[cfg(test)]
thread_local! {
    static FAKE_SECRET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn with_fake_secret(on: bool) {
    FAKE_SECRET.with(|f| f.set(on));
}

#[cfg(test)]
fn fake_secret(mut item: Item) -> Item {
    if FAKE_SECRET.with(|f| f.get()) && item.secret.is_none() {
        item.secret = Some(json!("tok"));
        item.full = format!("{}+secret", item.full);
    }
    item
}

/// Local row id of an item.
pub(crate) async fn local_id(db: &Db, kind: &str, key: &str) -> Result<Option<String>, String> {
    let (table, col) = match kind {
        "todos" => ("todos", "id"),
        "notes" => ("notes", "id"),
        "skills" => ("skills", "name"),
        "rules" => ("rules", "name"),
        "skillGroups" => ("skill_groups", "name"),
        "ruleGroups" => ("rule_groups", "name"),
        "mcpServers" => ("mcp_servers", "name"),
        "vpsServers" => ("servers", "label"),
        "githubAccounts" => ("github_accounts", "label"),
        "gitlabAccounts" => ("gitlab_accounts", "label"),
        "googleAccounts" => ("google_accounts", "label"),
        "claudeAccounts" => ("claude_accounts", "label"),
        "codexAccounts" => ("codex_accounts", "label"),
        "awsAccounts" => ("aws_accounts", "label"),
        "azureAccounts" => ("azure_accounts", "label"),
        "cloudflareAccounts" => ("cloudflare_accounts", "label"),
        "projects" => ("projects", "name"),
        "slackAccounts" => {
            return Ok(match key.strip_prefix("id:") {
                Some(id) => backup::id_by(db, "slack_accounts", "id", id).await?,
                None => {
                    sqlx::query_scalar("SELECT id FROM slack_accounts WHERE team_id = ? LIMIT 1")
                        .bind(key)
                        .fetch_optional(db)
                        .await
                        .map_err(|e| e.to_string())?
                }
            });
        }
        "slackCustomers" => {
            let (team_id, user_id) = key.split_once('/').ok_or("bad customer key")?;
            let exists: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM slack_customers WHERE team_id = ? AND user_id = ?",
            )
            .bind(team_id)
            .bind(user_id)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?;
            return Ok(exists.map(|_| key.to_string()));
        }
        "slackThreads" => {
            return Ok(match key.strip_prefix("id:") {
                Some(id) => backup::id_by(db, "slack_threads", "id", id).await?,
                None => {
                    let (channel, ts) = key.split_once('/').ok_or("bad thread key")?;
                    sqlx::query_scalar(
                        "SELECT id FROM slack_threads WHERE channel_id = ? AND thread_ts = ? LIMIT 1",
                    )
                    .bind(channel)
                    .bind(ts)
                    .fetch_optional(db)
                    .await
                    .map_err(|e| e.to_string())?
                }
            })
        }
        _ => return Ok(Some(key.to_string())),
    };
    backup::id_by(db, table, col, key).await
}

// ---- Dependencies of a deletion ----------------------------------------------------
//
// Every row the schema removes or un-links when a synced row is deleted (audit of all
// migrations: `ON DELETE CASCADE` / `SET NULL` to skills, rules, skill / rule groups,
// mcp_servers, servers, the account tables, github_boards, todos, notes, slack_threads).
// Not listed: the legacy `sync_conflicts` / `rule_sync_conflicts` tables (dead data of the
// removed two-way sync) and a thread's own messages / files (part of the item).

/// How an undo puts a removed row back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Restore {
    /// Re-insert the row (with the re-created item's id).
    Rows,
    /// `table.col` pointed at the item (SET NULL): point it back, unless it was changed since.
    Column,
    /// Through the app, so the project folder gets the files again.
    ProjectSkill,
    ProjectRule,
    ProjectSkillGroup,
    ProjectRuleGroup,
    /// A project's enabled board of the deleted GitHub account (board cascade → SET NULL).
    ProjectBoard,
}

struct Dep {
    table: &'static str,
    col: &'static str,
    /// [`Impact::kind`].
    impact: &'static str,
    /// Names of what points at local id `?` (a count for sessions).
    names_sql: &'static str,
    restore: Restore,
}

const fn dep(
    table: &'static str,
    col: &'static str,
    impact: &'static str,
    names_sql: &'static str,
    restore: Restore,
) -> Dep {
    Dep {
        table,
        col,
        impact,
        names_sql,
        restore,
    }
}

fn deps_of(kind: &str) -> &'static [Dep] {
    use Restore::*;
    const SKILLS: &[Dep] = &[
        dep("skill_group_members", "skill_id", "skillGroup",
            "SELECT g.name FROM skill_group_members m JOIN skill_groups g ON g.id = m.group_id WHERE m.skill_id = ?", Rows),
        dep("project_skills", "skill_id", "project",
            "SELECT p.name FROM project_skills x JOIN projects p ON p.id = x.project_id WHERE x.skill_id = ?", ProjectSkill),
    ];
    const RULES: &[Dep] = &[
        dep("rule_group_members", "rule_id", "ruleGroup",
            "SELECT g.name FROM rule_group_members m JOIN rule_groups g ON g.id = m.group_id WHERE m.rule_id = ?", Rows),
        dep("project_rules", "rule_id", "project",
            "SELECT p.name FROM project_rules x JOIN projects p ON p.id = x.project_id WHERE x.rule_id = ?", ProjectRule),
    ];
    const SKILL_GROUPS: &[Dep] = &[dep("project_skill_groups", "group_id", "project",
        "SELECT p.name FROM project_skill_groups x JOIN projects p ON p.id = x.project_id WHERE x.group_id = ?", ProjectSkillGroup)];
    const RULE_GROUPS: &[Dep] = &[dep("project_rule_groups", "group_id", "project",
        "SELECT p.name FROM project_rule_groups x JOIN projects p ON p.id = x.project_id WHERE x.group_id = ?", ProjectRuleGroup)];
    const MCP: &[Dep] = &[dep("project_mcp_servers", "server_id", "project",
        "SELECT p.name FROM project_mcp_servers x JOIN projects p ON p.id = x.project_id WHERE x.server_id = ?", Rows)];
    const VPS: &[Dep] = &[dep("project_servers", "server_id", "project",
        "SELECT p.name FROM project_servers x JOIN projects p ON p.id = x.project_id WHERE x.server_id = ?", Rows)];
    const GITHUB: &[Dep] = &[
        dep("project_github_accounts", "account_id", "project",
            "SELECT p.name FROM project_github_accounts x JOIN projects p ON p.id = x.project_id WHERE x.account_id = ?", Rows),
        dep("projects", "github_account_id", "project", "SELECT name FROM projects WHERE github_account_id = ?", Column),
        dep("projects", "github_reviewer_account_id", "project",
            "SELECT name FROM projects WHERE github_reviewer_account_id = ?", Column),
        dep("projects", "github_board_id", "project",
            "SELECT p.name FROM projects p JOIN github_boards b ON b.id = p.github_board_id WHERE b.account_id = ?", ProjectBoard),
        dep("runs", "github_account_id", "sessions",
            "SELECT CAST(COUNT(*) AS TEXT) FROM runs WHERE github_account_id = ? HAVING COUNT(*) > 0", Column),
    ];
    const GITLAB: &[Dep] = &[
        dep("project_gitlab_accounts", "account_id", "project",
            "SELECT p.name FROM project_gitlab_accounts x JOIN projects p ON p.id = x.project_id WHERE x.account_id = ?", Rows),
        dep("projects", "gitlab_account_id", "project", "SELECT name FROM projects WHERE gitlab_account_id = ?", Column),
    ];
    const AWS: &[Dep] = &[
        dep("project_aws_accounts", "account_id", "project",
            "SELECT p.name FROM project_aws_accounts x JOIN projects p ON p.id = x.project_id WHERE x.account_id = ?", Rows),
        dep("projects", "aws_account_id", "project", "SELECT name FROM projects WHERE aws_account_id = ?", Column),
    ];
    const AZURE: &[Dep] = &[
        dep("project_azure_accounts", "account_id", "project",
            "SELECT p.name FROM project_azure_accounts x JOIN projects p ON p.id = x.project_id WHERE x.account_id = ?", Rows),
        dep("projects", "azure_account_id", "project", "SELECT name FROM projects WHERE azure_account_id = ?", Column),
    ];
    const CLOUDFLARE: &[Dep] = &[
        dep("project_cloudflare_accounts", "account_id", "project",
            "SELECT p.name FROM project_cloudflare_accounts x JOIN projects p ON p.id = x.project_id WHERE x.account_id = ?", Rows),
        dep("projects", "cloudflare_account_id", "project", "SELECT name FROM projects WHERE cloudflare_account_id = ?", Column),
    ];
    const CLAUDE: &[Dep] = &[
        dep("projects", "claude_account_id", "project", "SELECT name FROM projects WHERE claude_account_id = ?", Column),
        dep("runs", "claude_account_id", "sessions",
            "SELECT CAST(COUNT(*) AS TEXT) FROM runs WHERE claude_account_id = ? HAVING COUNT(*) > 0", Column),
    ];
    const CODEX: &[Dep] = &[
        dep("projects", "codex_account_id", "project", "SELECT name FROM projects WHERE codex_account_id = ?", Column),
        dep("runs", "codex_account_id", "sessions",
            "SELECT CAST(COUNT(*) AS TEXT) FROM runs WHERE codex_account_id = ? HAVING COUNT(*) > 0", Column),
    ];
    const TODOS: &[Dep] = &[dep(
        "todo_runs",
        "todo_id",
        "sessions",
        "SELECT CAST(COUNT(*) AS TEXT) FROM todo_runs WHERE todo_id = ? HAVING COUNT(*) > 0",
        Rows,
    )];
    const NOTES: &[Dep] = &[dep(
        "note_runs",
        "note_id",
        "sessions",
        "SELECT CAST(COUNT(*) AS TEXT) FROM note_runs WHERE note_id = ? HAVING COUNT(*) > 0",
        Rows,
    )];
    const THREADS: &[Dep] = &[dep("slack_thread_runs", "thread_id", "sessions",
        "SELECT CAST(COUNT(*) AS TEXT) FROM slack_thread_runs WHERE thread_id = ? HAVING COUNT(*) > 0", Rows)];
    match kind {
        "skills" => SKILLS,
        "rules" => RULES,
        "skillGroups" => SKILL_GROUPS,
        "ruleGroups" => RULE_GROUPS,
        "mcpServers" => MCP,
        "vpsServers" => VPS,
        "githubAccounts" => GITHUB,
        "gitlabAccounts" => GITLAB,
        "awsAccounts" => AWS,
        "azureAccounts" => AZURE,
        "cloudflareAccounts" => CLOUDFLARE,
        "claudeAccounts" => CLAUDE,
        "codexAccounts" => CODEX,
        "todos" => TODOS,
        "notes" => NOTES,
        "slackThreads" => THREADS,
        "slackAccounts" => &[],
        "slackCustomers" => &[],
        _ => &[],
    }
}

/// Child tables of `projects` that the project's entry carries (re-created by a re-import / an
/// undo), or sync bookkeeping: not reported as lost when the project is deleted here.
const PROJECT_ENTRY_TABLES: &[&str] = &[
    "device_sync_project_map",
    "project_aws_accounts",
    "project_azure_accounts",
    "project_builtin_mcp_disabled",
    "project_claude_connectors",
    "project_cloudflare_accounts",
    "project_github_accounts",
    "project_gitlab_accounts",
    "project_mcp_servers",
    "project_rule_groups",
    "project_rules",
    "project_servers",
    "project_skill_groups",
    "project_skills",
    "repos",
];

/// The impact kind shown for a child table of `projects` (`runs` are the linked sessions).
fn project_data_kind(table: &str) -> String {
    match table {
        "runs" => "sessions".to_string(),
        t => {
            // snake_case → camelCase, the UI's impact kind keys.
            let mut out = String::new();
            let mut up = false;
            for ch in t.chars() {
                if ch == '_' {
                    up = true;
                } else if up {
                    out.extend(ch.to_uppercase());
                    up = false;
                } else {
                    out.push(ch);
                }
            }
            out
        }
    }
}

/// Rows of every table that references project `id` (ON DELETE CASCADE / SET NULL, read from the
/// schema so a new table is never missed) except what the project's entry restores: one impact
/// per table, its row count as the name.
async fn project_data_impact(db: &Db, id: &str) -> Result<Vec<Impact>, String> {
    let refs: Vec<(String, String)> = sqlx::query_as(
        "SELECT m.name, f.\"from\" FROM sqlite_master m JOIN pragma_foreign_key_list(m.name) f \
         WHERE m.type = 'table' AND f.\"table\" = 'projects' AND f.on_delete IN ('CASCADE', 'SET NULL') \
         ORDER BY m.name",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for (table, col) in refs {
        if PROJECT_ENTRY_TABLES.contains(&table.as_str()) || !is_ident(&table) || !is_ident(&col) {
            continue;
        }
        let n: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM \"{table}\" WHERE \"{col}\" = ?"
        ))
        .bind(id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
        if n > 0 {
            out.push(Impact {
                kind: project_data_kind(&table),
                name: n.to_string(),
            });
        }
    }
    out.sort_by(|a, b| a.kind.cmp(&b.kind));
    Ok(out)
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// What deleting item `(kind, key)` here would also change, sorted.
pub(crate) async fn impact_of(db: &Db, kind: &str, key: &str) -> Result<Vec<Impact>, String> {
    // A project takes local data with it that an undo cannot bring back (only its settings and
    // links travel in its entry): listed with a count per table, never captured.
    if kind == "projects" {
        let Some(id) = local_id(db, kind, key).await? else {
            return Ok(Vec::new());
        };
        return project_data_impact(db, &id).await;
    }
    let deps = deps_of(kind);
    if deps.is_empty() {
        return Ok(Vec::new());
    }
    let Some(id) = local_id(db, kind, key).await? else {
        return Ok(Vec::new());
    };
    let mut out: Vec<Impact> = Vec::new();
    for d in deps {
        let names: Vec<String> = sqlx::query_scalar(d.names_sql)
            .bind(&id)
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?;
        for name in names {
            let i = Impact {
                kind: d.impact.to_string(),
                name,
            };
            if !out.contains(&i) {
                out.push(i);
            }
        }
    }
    out.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

/// The rows a deletion of `(kind, key)` removes or un-links, as JSON (`[{table, col, rows}]`).
pub(crate) async fn capture_links(db: &Db, kind: &str, key: &str) -> Result<Option<Value>, String> {
    let Some(id) = local_id(db, kind, key).await? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for d in deps_of(kind) {
        let sql = match d.restore {
            Restore::Column => format!(
                "SELECT json_object('id', id) FROM {} WHERE {} = ?",
                d.table, d.col
            ),
            Restore::ProjectBoard => {
                "SELECT json_object('id', p.id, 'url', b.url) FROM projects p \
                 JOIN github_boards b ON b.id = p.github_board_id WHERE b.account_id = ?"
                    .to_string()
            }
            _ => {
                let cols: Vec<String> = sqlx::query_scalar(&format!(
                    "SELECT name FROM pragma_table_info('{}')",
                    d.table
                ))
                .fetch_all(db)
                .await
                .map_err(|e| e.to_string())?;
                let args: Vec<String> = cols.iter().map(|c| format!("'{c}', {c}")).collect();
                format!(
                    "SELECT json_object({}) FROM {} WHERE {} = ?",
                    args.join(", "),
                    d.table,
                    d.col
                )
            }
        };
        let rows: Vec<String> = sqlx::query_scalar(&sql)
            .bind(&id)
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?;
        if !rows.is_empty() {
            let rows: Vec<Value> = rows
                .iter()
                .filter_map(|r| serde_json::from_str(r).ok())
                .collect();
            out.push(json!({ "table": d.table, "col": d.col, "rows": rows }));
        }
    }
    Ok((!out.is_empty()).then_some(Value::Array(out)))
}

/// What [`restore_links`] managed.
#[derive(Default)]
pub(crate) struct LinksRestored {
    /// One line per link not back (failed, or changed here since: the newer choice is kept).
    pub(crate) problems: Vec<(&'static str, String)>,
}

/// Put back the rows a deletion removed (`links` from [`capture_links`]) for the item an undo
/// just re-created, then check each one is really back.
pub(crate) async fn restore_links(
    db: &Db,
    kind: &str,
    key: &str,
    links: &Value,
) -> Result<LinksRestored, String> {
    let Some(new_id) = local_id(db, kind, key).await? else {
        return Err("item missing after restore".into());
    };
    let err = |e: sqlx::Error| e.to_string();
    let mut problems: Vec<(&'static str, String)> = Vec::new();
    for group in links.as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let table = group["table"].as_str().unwrap_or_default();
        let col = group["col"].as_str().unwrap_or_default();
        // Only tables / columns this module knows (never a name taken from stored JSON as is).
        let Some(d) = deps_of(kind)
            .iter()
            .find(|d| d.table == table && d.col == col)
        else {
            continue;
        };
        for row in group["rows"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
            let s = |k: &str| {
                row.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let manual = row.get("manual").and_then(Value::as_i64).unwrap_or(1) != 0;
            let project = s("project_id");
            let what = format!(
                "{} {}",
                d.table,
                if project.is_empty() {
                    s("id")
                } else {
                    project.clone()
                }
            );
            // 1. Put it back.
            let put = match d.restore {
                Restore::Column => sqlx::query(&format!(
                    "UPDATE {0} SET {1} = ? WHERE id = ? AND {1} IS NULL",
                    d.table, d.col
                ))
                .bind(&new_id)
                .bind(s("id"))
                .execute(db)
                .await
                .map(|_| ())
                .map_err(err),
                Restore::ProjectBoard => {
                    let board: Option<String> = sqlx::query_scalar(
                        "SELECT id FROM github_boards WHERE account_id = ? AND url = ?",
                    )
                    .bind(&new_id)
                    .bind(s("url"))
                    .fetch_optional(db)
                    .await
                    .map_err(err)?;
                    match board {
                        Some(b) => sqlx::query("UPDATE projects SET github_board_id = ? WHERE id = ? AND github_board_id IS NULL")
                            .bind(&b)
                            .bind(s("id"))
                            .execute(db)
                            .await
                            .map(|_| ())
                            .map_err(err),
                        None => Err("board not restored".into()),
                    }
                }
                Restore::ProjectSkill => {
                    crate::commands::projects::apply_skill_to_project(db, &project, &new_id, manual)
                        .await
                }
                Restore::ProjectRule => {
                    rules::apply_rule_to_project(db, &project, &new_id, manual).await
                }
                Restore::ProjectSkillGroup | Restore::ProjectRuleGroup => {
                    let gk = if d.restore == Restore::ProjectSkillGroup {
                        GroupKind::Skill
                    } else {
                        GroupKind::Rule
                    };
                    match groups::enable_group(db, gk, &project, &new_id).await {
                        Ok(o) if o.failures.is_empty() => Ok(()),
                        Ok(o) => Err(o
                            .failures
                            .iter()
                            .map(|f| format!("{}: {}", f.item_name, f.error))
                            .collect::<Vec<_>>()
                            .join(", ")),
                        Err(e) => Err(e),
                    }
                }
                Restore::Rows => {
                    let obj = row.as_object().cloned().unwrap_or_default();
                    let cols: Vec<&String> = obj.keys().collect();
                    let sql = format!(
                        "INSERT OR IGNORE INTO {} ({}) VALUES ({})",
                        d.table,
                        cols.iter()
                            .map(|c| c.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                        cols.iter()
                            .map(|c| format!("json_extract(?1, '$.{c}')"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    let mut v = row.clone();
                    v[d.col] = json!(new_id);
                    sqlx::query(&sql)
                        .bind(v.to_string())
                        .execute(db)
                        .await
                        .map(|_| ())
                        .map_err(err)
                }
            };
            if let Err(e) = put {
                problems.push(("undo_link_failed", format!("{what}: {e}")));
                continue;
            }
            // 2. Check it is really back.
            let back: Option<String> = match d.restore {
                Restore::Column | Restore::ProjectBoard => {
                    sqlx::query_scalar(&format!("SELECT {} FROM {} WHERE id = ?", d.col, d.table))
                        .bind(s("id"))
                        .fetch_optional(db)
                        .await
                        .map_err(err)?
                        .flatten()
                }
                Restore::ProjectSkill => sqlx::query_scalar(
                    "SELECT skill_id FROM project_skills WHERE project_id = ? AND skill_id = ?",
                )
                .bind(&project)
                .bind(&new_id)
                .fetch_optional(db)
                .await
                .map_err(err)?,
                Restore::ProjectRule => sqlx::query_scalar(
                    "SELECT rule_id FROM project_rules WHERE project_id = ? AND rule_id = ?",
                )
                .bind(&project)
                .bind(&new_id)
                .fetch_optional(db)
                .await
                .map_err(err)?,
                Restore::ProjectSkillGroup | Restore::ProjectRuleGroup => {
                    sqlx::query_scalar(&format!(
                        "SELECT group_id FROM {} WHERE project_id = ? AND group_id = ?",
                        d.table
                    ))
                    .bind(&project)
                    .bind(&new_id)
                    .fetch_optional(db)
                    .await
                    .map_err(err)?
                }
                Restore::Rows => {
                    // By the table's primary key, with the item's column pointing at the new id.
                    let pk: Vec<String> = sqlx::query_scalar(&format!(
                        "SELECT name FROM pragma_table_info('{}') WHERE pk > 0",
                        d.table
                    ))
                    .fetch_all(db)
                    .await
                    .map_err(err)?;
                    let cond: Vec<String> = pk
                        .iter()
                        .map(|c| format!("{c} IS json_extract(?1, '$.{c}')"))
                        .collect();
                    let mut v = row.clone();
                    v[d.col] = json!(new_id);
                    sqlx::query_scalar(&format!(
                        "SELECT {} FROM {} WHERE {}",
                        d.col,
                        d.table,
                        cond.join(" AND ")
                    ))
                    .bind(v.to_string())
                    .fetch_optional(db)
                    .await
                    .map_err(err)?
                }
            };
            let ok = match d.restore {
                // The board of that url under the re-created account.
                Restore::ProjectBoard => {
                    let expected: Option<String> = sqlx::query_scalar(
                        "SELECT id FROM github_boards WHERE account_id = ? AND url = ?",
                    )
                    .bind(&new_id)
                    .bind(s("url"))
                    .fetch_optional(db)
                    .await
                    .map_err(err)?;
                    back.is_some() && back == expected
                }
                _ => back.as_deref() == Some(new_id.as_str()),
            };
            if !ok {
                // Changed here since (e.g. the project's default moved to another account): the
                // newer local choice is kept, and the undo is only partial.
                problems.push(("undo_link_kept_newer", what));
            }
        }
    }
    Ok(LinksRestored { problems })
}

// ---- Writers -----------------------------------------------------------------------

/// Side effects collected while writing, applied once at the end.
#[derive(Default)]
pub(crate) struct WriteCtx {
    warnings: Vec<SyncWarning>,
    touched_projects: BTreeSet<String>,
    created_threads: Vec<String>,
    library_names: BTreeSet<String>,
    kinds_written: BTreeSet<&'static str>,
    /// Projects this sync created here: source project id → local id (notes / todos / threads
    /// written after them resolve their reference through it; saved as remembered matches).
    created_projects: BTreeMap<String, String>,
    /// An item of this sync failed or was skipped: what it would have brought may still arrive,
    /// so an item written only partly is retried by the next sync.
    unsettled: bool,
    /// The source read its secrets for the bundle (`SyncPayload::secrets_included`): an MCP server
    /// / VPS server it sends without a secret has none there, so taking it removes the local one.
    explicit_secrets: bool,
    // ---- Per item (reset before each item's change)
    /// A Keychain / file side effect may have happened: a later failure must keep the journal
    /// row (recovery classifies it), never treat the item as "nothing changed".
    side_started: bool,
    /// What a compare-and-swap wrote (`Some(None)`: removed it), in the item's stored secret form.
    written: Option<Option<Value>>,
    /// The item's secret was already swapped to this before its transaction (see `pre_swap`):
    /// the writer's own swap only records it.
    pre_swapped: Option<Option<Value>>,
    /// What a skill / rule write put in its files (`files` / `content` as the entry holds them).
    written_files: Option<Value>,
    /// File cleanup to run once the item's transaction ended (committed or rolled back).
    pub(crate) cleanup: Vec<Cleanup>,
}

/// File cleanup deferred until the item's transaction ended, decided from what the database
/// then says (so a rolled-back item keeps its files).
pub(crate) enum Cleanup {
    /// Remove the Azure account's config dir if its row is gone.
    AzureDir(String),
    /// Remove the Cloudflare account's dir (wrangler session, refresh token) if its row is gone.
    CloudflareDir(String),
    /// Rewrite the per-project AWS sandbox of every project linked to this AWS account
    /// (its region may have changed), from what the database says once committed.
    AwsSandbox(String),
    /// A deleted skill's / rule's files (library folder → legacy backups, project artifacts):
    /// moved only once its row is really gone, so a rolled-back item keeps working files.
    SkillFiles(String, skills::SkillFiles),
    RuleFiles(String, rules::RuleFiles),
}

impl WriteCtx {
    fn start_item(&mut self) {
        self.side_started = false;
        self.written = None;
        self.pre_swapped = None;
        self.written_files = None;
        self.cleanup.clear();
    }
}

/// Whether row `id` of `table` (a literal) is gone (an unreadable state counts as not gone).
async fn row_gone(db: &Db, table: &str, id: &str) -> bool {
    sqlx::query_scalar::<_, i64>(&format!("SELECT 1 FROM {table} WHERE id = ?"))
        .bind(id)
        .fetch_optional(db)
        .await
        .map(|r| r.is_none())
        .unwrap_or(false)
}

/// Run an item's deferred cleanup (after its transaction ended), from the database's state.
pub(crate) async fn run_cleanup(env: &ApplyEnv<'_>, db: &Db, ctx: &mut WriteCtx) {
    for c in std::mem::take(&mut ctx.cleanup) {
        match c {
            Cleanup::SkillFiles(id, files) => {
                if row_gone(db, "skills", &id).await {
                    if let Err(e) = skills::remove_skill_files(&files, true) {
                        ctx.warnings
                            .push(warn("delete_files_failed", "skills", &id, Some(&e)));
                    }
                }
            }
            Cleanup::RuleFiles(id, files) => {
                if row_gone(db, "rules", &id).await {
                    if let Err(e) = rules::remove_rule_files(&files, true) {
                        ctx.warnings
                            .push(warn("delete_files_failed", "rules", &id, Some(&e)));
                    }
                }
            }
            Cleanup::AzureDir(id) => {
                let gone =
                    sqlx::query_scalar::<_, i64>("SELECT 1 FROM azure_accounts WHERE id = ?")
                        .bind(&id)
                        .fetch_optional(db)
                        .await
                        .map(|r| r.is_none())
                        .unwrap_or(false);
                if let (true, Some(root)) = (gone, env.app_data.as_deref()) {
                    if let Some(dir) = crate::azure_sandbox::account_dir(root, &id) {
                        crate::azure_sandbox::remove_account_dir(&dir);
                    }
                }
            }
            Cleanup::AwsSandbox(id) => {
                let Some(root) = env.app_data.as_deref() else {
                    continue;
                };
                let projects: Vec<String> = sqlx::query_scalar(
                    "SELECT id FROM projects WHERE aws_account_id = ?1 \
                     UNION SELECT project_id FROM project_aws_accounts WHERE account_id = ?1",
                )
                .bind(&id)
                .fetch_all(db)
                .await
                .unwrap_or_default();
                for project in projects {
                    crate::aws_sandbox::write_project_aws_config(db, root, &project).await;
                }
            }
            Cleanup::CloudflareDir(id) => {
                if let (true, Some(root)) = (
                    row_gone(db, "cloudflare_accounts", &id).await,
                    env.app_data.as_deref(),
                ) {
                    if let Some(dir) = crate::cloudflare_sandbox::account_dir(root, &id) {
                        crate::cloudflare_sandbox::remove_account_dir(&dir);
                    }
                }
            }
        }
    }
}

enum Written {
    Done(Upsert),
    /// Nothing to write it on here (a project that doesn't exist on this machine).
    NotHere,
}

fn de<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T, String> {
    serde_json::from_value(v.clone()).map_err(|e| format!("bad entry: {e}"))
}

fn de_secret<T: serde::de::DeserializeOwned>(v: Option<&Value>) -> Option<T> {
    v.and_then(|v| serde_json::from_value(v.clone()).ok())
}

/// Write one item's `entry` (+ `secret`) here: groups, notes and Slack threads are replaced
/// exactly; the other writers are the backup's (a result that differs from `entry` is caught by
/// the caller's read-back).
#[allow(clippy::too_many_arguments)]
async fn write_item(
    env: &ApplyEnv<'_>,
    db: &Db,
    kind: &'static str,
    key: &str,
    entry: &Value,
    secret: Option<&Value>,
    expected: Option<&Item>,
    restore: bool,
    ctx: &mut WriteCtx,
) -> Result<Written, String> {
    let app_data = env.app_data.as_deref();
    // Every check that can still fail runs BEFORE any side effect: files an external editor may
    // have changed (best-effort, see below) and the secret (read-only; the write itself is a
    // compare-and-swap).
    recheck_files(db, kind, key, expected).await?;
    // A secret swapped before the transaction was checked there (and holds the new value now).
    if ctx.pre_swapped.is_none() {
        secret_precheck(env, db, kind, key, expected).await?;
    }
    if SIDE_KINDS.contains(&kind) {
        ctx.side_started = true;
    }
    let label = key.to_string();
    let done = |r: Result<Upsert, String>| r.map(Written::Done);
    let with_sync =
        |r: Result<(Upsert, Vec<String>), String>, ctx: &mut WriteCtx, section: &str| {
            r.map(|(outcome, failures)| {
                for detail in failures {
                    ctx.warnings.push(SyncWarning::new(
                        "project_sync_failed",
                        &[("section", section), ("name", &label), ("detail", &detail)],
                    ));
                }
                Written::Done(outcome)
            })
        };
    ctx.kinds_written.insert(kind);
    match kind {
        "settings" => {
            let current: Option<String> =
                sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
                    .bind(key)
                    .fetch_optional(db)
                    .await
                    .map_err(|e| e.to_string())?;
            // Unset on the source: back to the default here (no row).
            if entry.is_null() {
                if current.is_none() {
                    return Ok(Written::Done(Upsert::Unchanged));
                }
                sqlx::query("DELETE FROM settings WHERE key = ?")
                    .bind(key)
                    .execute(db)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(Written::Done(Upsert::Updated));
            }
            let value = entry.as_str().ok_or("bad setting value")?;
            if current.as_deref() == Some(value) {
                return Ok(Written::Done(Upsert::Unchanged));
            }
            sqlx::query("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)")
                .bind(key)
                .bind(value)
                .execute(db)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Written::Done(if current.is_some() {
                Upsert::Updated
            } else {
                Upsert::Created
            }))
        }
        "skills" => {
            let e: SkillEntry = de(entry)?;
            let app = env.app.ok_or("needs the app")?;
            ctx.library_names.insert(e.name.clone());
            ctx.written_files = entry.get("files").cloned();
            with_sync(backup::import_skill(app, db, &e).await, ctx, "skills")
        }
        "rules" => {
            let e: RuleEntry = de(entry)?;
            let app = env.app.ok_or("needs the app")?;
            ctx.library_names.insert(e.name.clone());
            ctx.written_files = entry.get("content").cloned();
            let r = rules::import_backup_rule(
                app,
                db,
                &e.id,
                &e.name,
                &e.description,
                &e.target,
                &e.content,
            )
            .await;
            with_sync(r, ctx, "rules")
        }
        "skillGroups" | "ruleGroups" => {
            let e: GroupEntry = de(entry)?;
            let gk = if kind == "skillGroups" {
                GroupKind::Skill
            } else {
                GroupKind::Rule
            };
            let (outcome, failures) = write_group_exact(db, gk, &e).await?;
            for detail in failures {
                ctx.warnings.push(SyncWarning::new(
                    "project_sync_failed",
                    &[("section", kind), ("name", &label), ("detail", &detail)],
                ));
            }
            Ok(Written::Done(outcome))
        }
        "mcpServers" => {
            let server: mcp::McpServer = de(entry)?;
            // Its home paths were moved to this machine's in `analyze` (`remap_bundle_paths`).
            let r = mcp::import_backup_mcp(db, &server.id, &server, None).await?;
            // Warn when the resolved command is not found on this machine (skip bare
            // tool names that are looked up via PATH, and remote servers).
            if server.transport == "stdio" {
                if let Some(cmd) = server.command.as_deref().filter(|c| !c.is_empty()) {
                    let bare_tools = [
                        "npx", "node", "npm", "uv", "uvx", "python", "python3", "deno", "bun",
                        "pnpm", "yarn",
                    ];
                    let is_bare =
                        bare_tools.contains(&cmd) || (!cmd.contains('/') && !cmd.contains('\\'));
                    if !is_bare && !std::path::Path::new(cmd).exists() {
                        ctx.warnings.push(SyncWarning::new(
                            "mcp_command_missing",
                            &[("name", key), ("command", cmd)],
                        ));
                    }
                }
            }
            // Warn about remote servers with no stored credentials: they likely need OAuth login.
            if matches!(server.transport.as_str(), "http" | "sse")
                && server.env_keys.is_empty()
                && server.header_keys.is_empty()
                && r == crate::commands::settings_backup::Upsert::Created
            {
                ctx.warnings
                    .push(SyncWarning::new("mcp_oauth_login_needed", &[("name", key)]));
            }
            let exact = restore || ctx.explicit_secrets;
            swap_secret(env, db, kind, key, expected, secret, exact, ctx).await?;
            Ok(Written::Done(r))
        }
        "vpsServers" => {
            let e: VpsEntry = de(entry)?;
            // The row here (its public key is derived from the incoming key); the passphrase and
            // the managed key go into the Keychain by compare-and-swap, never as a file.
            let s: Option<ServerSecretEntry> =
                de_secret::<ServerSecretEntry>(secret).filter(|_| env.secrets);
            let r = backup::import_vps(db, &e, s.as_ref(), false).await?;
            // LOW: agent-auth servers depend on the user's local ssh-agent; warn on first arrival
            // so they know to run ssh-add on this machine.
            if matches!(r, Upsert::Created) && e.auth_method == "agent" {
                ctx.warnings
                    .push(SyncWarning::new("vps_agent_auth", &[("label", &e.label)]));
            }
            if restore {
                // Undo: the slot exactly as it was.
                swap_secret(env, db, kind, key, expected, secret, true, ctx).await?;
            } else {
                // A pull: the passphrase follows the source (removed only when it explicitly has
                // none); the private key is replaced only by bytes the source sent, and removed
                // only when the server no longer uses a key there — never because the source
                // could not read it.
                let current = slot_part(kind, expected.and_then(|e| e.secret.as_ref()));
                let new = vps_slot_write(&e, secret, current.as_ref(), ctx.explicit_secrets);
                swap_slot(env, db, kind, key, expected, new, ctx).await?;
            }
            // A key-auth server whose key is on neither side's path here nor in this Keychain
            // (an export without secrets, or bytes the source could not read).
            if e.auth_method == "key" {
                let in_keychain = match local_id(db, kind, key).await? {
                    Some(id) => secrets::has_server_key(&id),
                    None => false,
                };
                let file_here = !e.managed_key
                    && e.private_key_path
                        .as_deref()
                        .is_some_and(|p| std::path::Path::new(p).is_file());
                if !in_keychain && !file_here {
                    ctx.warnings
                        .push(SyncWarning::new("vps_key_missing", &[("label", &e.label)]));
                }
            }
            Ok(Written::Done(r))
        }
        "githubAccounts" => {
            let e: GithubEntry = de(entry)?;
            let r = backup::import_github(db, &e, None).await?;
            swap_secret(env, db, kind, key, expected, secret, restore, ctx).await?;
            Ok(Written::Done(r))
        }
        "gitlabAccounts" => {
            let e: GitlabEntry = de(entry)?;
            let r = backup::import_gitlab(db, &e, None).await?;
            swap_secret(env, db, kind, key, expected, secret, restore, ctx).await?;
            Ok(Written::Done(r))
        }
        "googleAccounts" => {
            let e: GoogleEntry = de(entry)?;
            let r = backup::import_google(db, &e, None).await?;
            swap_secret(env, db, kind, key, expected, secret, restore, ctx).await?;
            Ok(Written::Done(r))
        }
        "googleClient" => {
            if !env.secrets {
                return Err("needs the Keychain".into());
            }
            swap_secret(env, db, kind, key, expected, secret, true, ctx).await?;
            Ok(Written::Done(Upsert::Updated))
        }
        "awsAccounts" => {
            let e: AwsEntry = de(entry)?;
            // The profile this machine's account pointed at before: Devdy manages it here, so
            // taking the other machine's copy may rewrite it (key rotation, a changed role).
            let before: Option<String> = sqlx::query_scalar::<_, Option<String>>(
                "SELECT profile_name FROM aws_accounts WHERE label = ?",
            )
            .bind(&e.label)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?
            .flatten();
            let r = backup::import_aws(db, &e).await;
            if r.is_ok() && !restore {
                let wanted = e.profile_name.as_deref().map(str::trim);
                let alias = crate::commands::aws_sso::default_alias_for(&e.label);
                let replace = match (before.as_deref().map(str::trim), wanted) {
                    (Some(b), Some(w)) => b == w || (w == "default" && b == alias),
                    _ => false,
                };
                // The profile in ~/.aws is written now, before the caller reads the item back,
                // so the fingerprint the history keeps includes it.
                let (keys, source_keys) = aws_secret_parts(secret, env.secrets);
                // Profiles other accounts here use: a rewrite of one is a conflict.
                let protected: BTreeSet<String> = sqlx::query_scalar::<_, String>(
                    "SELECT TRIM(profile_name) FROM aws_accounts WHERE label <> ? AND profile_name IS NOT NULL",
                )
                .bind(&e.label)
                .fetch_all(db)
                .await
                .map_err(|e| e.to_string())?
                .into_iter()
                .collect();
                let input = backup::AwsProfileInput {
                    entry: &e,
                    keys,
                    source_keys,
                    replace,
                    protected,
                };
                let outcomes = backup::ensure_aws_profiles(&[input]);
                backup::apply_aws_profile_renames(db, &outcomes).await?;
                ctx.warnings.extend(aws_profile_warnings(outcomes));
            }
            if r.is_ok() {
                if let Some(id) = local_id(db, kind, key).await? {
                    // A region change must reach the per-project sandboxes of linked projects.
                    ctx.cleanup.push(Cleanup::AwsSandbox(id));
                }
            }
            done(r)
        }
        "azureAccounts" => {
            let e: backup::AzureEntry = de(entry)?;
            let r = backup::import_azure(app_data, db, &e).await;
            if matches!(r, Ok(Upsert::Created)) {
                login_needed(db, ctx, "azure_login_needed", "azure_accounts", &e.label).await;
            }
            done(r)
        }
        "cloudflareAccounts" => {
            let e: backup::CloudflareEntry = de(entry)?;
            let r = backup::import_cloudflare(app_data, db, &e).await;
            if matches!(r, Ok(Upsert::Created)) {
                login_needed(
                    db,
                    ctx,
                    "cloudflare_login_needed",
                    "cloudflare_accounts",
                    &e.label,
                )
                .await;
            }
            done(r)
        }
        "claudeAccounts" => {
            let e: ClaudeEntry = de(entry)?;
            let r = backup::import_claude(app_data, db, &e).await;
            if matches!(r, Ok(Upsert::Created)) {
                login_needed(db, ctx, "claude_login_needed", "claude_accounts", &e.label).await;
            }
            done(r)
        }
        "codexAccounts" => {
            let e: CodexEntry = de(entry)?;
            let r = backup::import_codex(app_data, db, &e).await;
            if matches!(r, Ok(Upsert::Created)) {
                login_needed(db, ctx, "codex_login_needed", "codex_accounts", &e.label).await;
            }
            done(r)
        }
        "secretNotes" => {
            let note: crate::secret_vault::SealedNote = de(entry)?;
            if !env.secrets {
                return Err("needs the Keychain".into());
            }
            let (id, want) = (key.to_string(), expected.and_then(|e| e.secret.clone()));
            // Check and replace in ONE hold of the store lock: a note saved in between wins.
            let written = serde_json::to_value(&note).ok();
            let swapped = secrets::with_vault(true, move |v| {
                Ok(cas_note(v, &id, want.as_ref(), Some(note)))
            })?;
            if !swapped {
                return Err(CHANGED.into());
            }
            ctx.written = Some(written);
            Ok(Written::Done(Upsert::Updated))
        }
        "projects" => {
            let e: ProjectEntry = de(entry)?;
            let disabled: Vec<String> = entry
                .get("builtin_mcp_disabled")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            match sync_project(db, &e, &disabled, restore).await? {
                None => Ok(Written::NotHere),
                Some((outcome, id, links)) => {
                    if outcome == Upsert::Created && !restore {
                        ctx.created_projects.insert(e.id.clone(), id.clone());
                    }
                    for link in links {
                        let project = e.name.as_str();
                        ctx.warnings.push(match &link.error {
                            None => SyncWarning::new(
                                "link_target_missing",
                                &[
                                    ("project", project),
                                    ("kind", link.kind),
                                    ("name", &link.name),
                                ],
                            ),
                            Some(err) => SyncWarning::new(
                                "link_failed",
                                &[("project", project), ("name", &link.name), ("error", err)],
                            ),
                        });
                    }
                    if let Some(dir) = app_data {
                        crate::aws_sandbox::write_project_aws_config(db, dir, &id).await;
                    }
                    ctx.touched_projects.insert(id);
                    Ok(Written::Done(outcome))
                }
            }
        }
        "notes" => {
            let mut e: NoteEntry = de(entry)?;
            resolve_created(&mut e.project, ctx);
            write_note_exact(db, &e, restore).await.map(Written::Done)
        }
        "todos" => {
            let mut e: TodoEntry = de(entry)?;
            resolve_created(&mut e.project, ctx);
            // The matcher's project. A reference resolved to none here (ambiguous, left for the
            // user) keeps the todo's current project, like notes and threads; no reference at all
            // clears it.
            let project_id = match (&e.project, local_project(db, &e.project, restore).await?) {
                (Some(_), None) => sqlx::query_scalar::<_, Option<String>>(
                    "SELECT project_id FROM todos WHERE id = ?",
                )
                .bind(&e.id)
                .fetch_optional(db)
                .await
                .map_err(|e| e.to_string())?
                .flatten(),
                (_, found) => found,
            };
            done(backup::write_todo(db, &e, project_id, true).await)
        }
        "slackThreads" => {
            let mut e: SlackThreadEntry = de(entry)?;
            resolve_created(&mut e.project, ctx);
            if restore {
                // A previous local copy: its project by its local name.
                if let Some(p) = e.project.as_mut() {
                    p.local_id = backup::id_by(db, "projects", "name", &p.name).await?;
                }
            }
            let (outcome, id) =
                backup::import_slack_thread_matching(db, &e, ProjectMatch::Resolved).await?;
            if outcome == Upsert::Created {
                ctx.created_threads.push(id);
                return Ok(Written::Done(outcome));
            }
            // The merge above only adds; set the synced fields exactly.
            let exact = write_slack_exact(db, &id, &e, restore).await?;
            Ok(Written::Done(if exact { Upsert::Updated } else { outcome }))
        }
        "slackAccounts" => {
            let e: SlackAccountEntry = de(entry)?;
            let r = backup::import_slack_account(db, &e, None).await?;
            swap_secret(env, db, kind, key, expected, secret, restore, ctx).await?;
            Ok(Written::Done(r))
        }
        "slackCustomers" => {
            let mut e: SlackCustomerEntry = de(entry)?;
            resolve_created(&mut e.project, ctx);
            // The matcher's project; a reference not resolved here keeps the local link. An older
            // source sends only the name.
            let project_id = match (&e.project, &e.project_name) {
                (Some(_), _) => local_project(db, &e.project, restore).await?.map(Some),
                (None, Some(name)) => backup::id_by(db, "projects", "name", name).await?.map(Some),
                (None, None) => Some(None),
            };
            let r = backup::import_slack_customer(db, &e, project_id).await?;
            Ok(Written::Done(r))
        }
        other => Err(format!("unknown kind {other}")),
    }
}

/// A group with exactly `e`'s description, colour and members (by name; a member not on this
/// machine is left out, and the read-back reports it). Returns the per-project apply problems.
async fn write_group_exact(
    db: &Db,
    kind: GroupKind,
    e: &GroupEntry,
) -> Result<(Upsert, Vec<String>), String> {
    let (groups_table, members_table, item_col, items_table) = match kind {
        GroupKind::Skill => ("skill_groups", "skill_group_members", "skill_id", "skills"),
        GroupKind::Rule => ("rule_groups", "rule_group_members", "rule_id", "rules"),
    };
    let err = |e: sqlx::Error| e.to_string();
    let name = e.name.trim();
    if name.is_empty() {
        return Err("empty group name".to_string());
    }
    let now = chrono::Utc::now().to_rfc3339();
    let (group_id, mut outcome) = match backup::id_by(db, groups_table, "name", name).await? {
        Some(id) => {
            let changed = sqlx::query(&format!(
                "UPDATE {groups_table} SET description = ?, color = ?, updated_at = ? \
                 WHERE id = ? AND (description IS NOT ? OR color IS NOT ?)"
            ))
            .bind(&e.description)
            .bind(&e.color)
            .bind(&now)
            .bind(&id)
            .bind(&e.description)
            .bind(&e.color)
            .execute(db)
            .await
            .map_err(err)?
            .rows_affected()
                > 0;
            (
                id,
                if changed {
                    Upsert::Updated
                } else {
                    Upsert::Unchanged
                },
            )
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            sqlx::query(&format!(
                "INSERT INTO {groups_table} (id, name, description, color, position, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, (SELECT COALESCE(MAX(position), -1) + 1 FROM {groups_table}), ?, ?)"
            ))
            .bind(&id)
            .bind(name)
            .bind(&e.description)
            .bind(&e.color)
            .bind(&now)
            .bind(&now)
            .execute(db)
            .await
            .map_err(err)?;
            (id, Upsert::Created)
        }
    };
    let mut want: Vec<String> = Vec::new();
    for m in &e.members {
        if let Some(id) = backup::id_by(db, items_table, "name", m).await? {
            if !want.contains(&id) {
                want.push(id);
            }
        }
    }
    let have: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT {item_col} FROM {members_table} WHERE group_id = ? ORDER BY position"
    ))
    .bind(&group_id)
    .fetch_all(db)
    .await
    .map_err(err)?;
    let mut failures = Vec::new();
    if have != want {
        let applied = groups::set_group_members_inner(db, kind, &group_id, want).await?;
        failures = applied
            .failures
            .into_iter()
            .map(|f| format!("{} ({})", f.item_name, f.error))
            .collect();
        if outcome == Upsert::Unchanged {
            outcome = Upsert::Updated;
        }
    }
    Ok((outcome, failures))
}

/// A reference to a project this sync created (`create`, set by the matcher) points at it now.
fn resolve_created(project: &mut Option<backup::ProjectRef>, ctx: &WriteCtx) {
    if let Some(p) = project.as_mut().filter(|p| p.local_id.is_none()) {
        if let Some(id) = p
            .create
            .as_ref()
            .and_then(|src| ctx.created_projects.get(src))
        {
            p.local_id = Some(id.clone());
        }
    }
}

/// The local project of a synced item's reference: the one the matcher resolved (`local_id`,
/// still here), or — `restore`, an undo putting back a previous LOCAL copy — the one of that
/// exact name. `None`: no reference, or none resolved here.
async fn local_project(
    db: &Db,
    project: &Option<backup::ProjectRef>,
    restore: bool,
) -> Result<Option<String>, String> {
    let Some(p) = project else { return Ok(None) };
    match (&p.local_id, restore) {
        (Some(id), _) => backup::id_by(db, "projects", "id", id).await,
        (None, true) => backup::id_by(db, "projects", "name", &p.name).await,
        (None, false) => Ok(None),
    }
}

/// A note with exactly `e`'s fields. Its project is the matcher's; a project not resolved here
/// keeps the local link (the read-back reports it).
async fn write_note_exact(db: &Db, e: &NoteEntry, restore: bool) -> Result<Upsert, String> {
    let exists = backup::id_by(db, "notes", "id", &e.id).await?.is_some();
    let project_id = match &e.project {
        None => None,
        Some(_) => match local_project(db, &e.project, restore).await? {
            Some(id) => Some(id),
            None if exists => sqlx::query_scalar("SELECT project_id FROM notes WHERE id = ?")
                .bind(&e.id)
                .fetch_one(db)
                .await
                .map_err(|e| e.to_string())?,
            None => None,
        },
    };
    if exists {
        let changed = sqlx::query(
            "UPDATE notes SET title = ?, content = ?, position = ?, updated_at = ?, project_id = ? \
             WHERE id = ? AND (title IS NOT ? OR content IS NOT ? OR position IS NOT ? OR project_id IS NOT ?)",
        )
        .bind(&e.title)
        .bind(&e.content)
        .bind(e.position)
        .bind(&e.updated_at)
        .bind(&project_id)
        .bind(&e.id)
        .bind(&e.title)
        .bind(&e.content)
        .bind(e.position)
        .bind(&project_id)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected()
            > 0;
        return Ok(if changed {
            Upsert::Updated
        } else {
            Upsert::Unchanged
        });
    }
    sqlx::query(
        "INSERT INTO notes (id, title, content, project_id, position, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&e.id)
    .bind(&e.title)
    .bind(&e.content)
    .bind(&project_id)
    .bind(e.position)
    .bind(&e.created_at)
    .bind(&e.updated_at)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(Upsert::Created)
}

/// Set an existing thread's synced fields (custom title, project) exactly as `e` has them; a
/// project not resolved here keeps the local link. Returns whether anything changed.
async fn write_slack_exact(
    db: &Db,
    id: &str,
    e: &SlackThreadEntry,
    restore: bool,
) -> Result<bool, String> {
    let err = |e: sqlx::Error| e.to_string();
    let project_id: Option<String> = match &e.project {
        None => None,
        Some(_) => match local_project(db, &e.project, restore).await? {
            Some(pid) => Some(pid),
            None => sqlx::query_scalar("SELECT project_id FROM slack_threads WHERE id = ?")
                .bind(id)
                .fetch_one(db)
                .await
                .map_err(err)?,
        },
    };
    let custom = e.title_custom as i64;
    Ok(sqlx::query(
        "UPDATE slack_threads SET title_custom = ?, title = CASE WHEN ? = 1 THEN ? ELSE title END, project_id = ? \
         WHERE id = ? AND (title_custom IS NOT ? OR (? = 1 AND title IS NOT ?) OR project_id IS NOT ?)",
    )
    .bind(custom)
    .bind(custom)
    .bind(&e.title)
    .bind(&project_id)
    .bind(id)
    .bind(custom)
    .bind(custom)
    .bind(&e.title)
    .bind(&project_id)
    .execute(db)
    .await
    .map_err(err)?
    .rows_affected()
        > 0)
}

async fn login_needed(db: &Db, ctx: &mut WriteCtx, code: &str, table: &str, label: &str) {
    if let Ok(Some(id)) = backup::id_by(db, table, "label", label).await {
        ctx.warnings
            .push(SyncWarning::new(code, &[("account", label), ("id", &id)]));
    }
}

/// Delete one item here through the app's own delete paths (Keychain secrets, library files
/// moved to the legacy backups, account config dirs, project links…).
async fn delete_item(
    env: &ApplyEnv<'_>,
    db: &Db,
    kind: &'static str,
    key: &str,
    expected: Option<&Item>,
    ctx: &mut WriteCtx,
) -> Result<(), String> {
    let app_data = env.app_data.as_deref();
    let Some(id) = local_id(db, kind, key).await? else {
        return Ok(()); // already gone
    };
    // Checks first (files, secret), then side effects.
    recheck_files(db, kind, key, expected).await?;
    secret_precheck(env, db, kind, key, expected).await?;
    if SIDE_KINDS.contains(&kind) {
        ctx.side_started = true;
    }
    // Its secret goes first, by compare-and-swap: one saved since the check stops the delete.
    swap_secret(env, db, kind, key, expected, None, true, ctx).await?;
    let id = id.as_str();
    match kind {
        "todos" => todos::delete_todos_inner(db, &[id.to_string()]).await,
        "notes" => notes::delete_note_inner(db, id).await,
        "skillGroups" => groups::delete_group_inner(db, GroupKind::Skill, id).await,
        "ruleGroups" => groups::delete_group_inner(db, GroupKind::Rule, id).await,
        // The row only (project links cascade); the files move once it committed (`Cleanup`).
        "skills" => {
            let files = skills::skill_files(db, id).await?;
            ctx.cleanup.push(Cleanup::SkillFiles(id.to_string(), files));
            sqlx::query("DELETE FROM skills WHERE id = ?")
                .bind(id)
                .execute(db)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        "rules" => {
            let files = rules::rule_files(db, id).await?;
            ctx.cleanup.push(Cleanup::RuleFiles(id.to_string(), files));
            sqlx::query("DELETE FROM rules WHERE id = ?")
                .bind(id)
                .execute(db)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        // Rows only: the secrets went by compare-and-swap above (a second, unconditional delete
        // could remove a value saved after it).
        "mcpServers" => mcp::delete_mcp_server_with(db, id, &NoMcpSecrets).await,
        // The row only: its passphrase and managed key went by compare-and-swap above.
        "vpsServers" => sqlx::query("DELETE FROM servers WHERE id = ?")
            .bind(id)
            .execute(db)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string()),
        "githubAccounts" => github_accounts::delete_github_account_rows(db, id).await,
        "gitlabAccounts" => gitlab_accounts::delete_gitlab_account_rows(db, id).await,
        "googleAccounts" => google::delete_google_account_rows(db, id).await,
        "claudeAccounts" => claude_accounts::delete_claude_account_inner(db, id).await,
        // The row only, like Claude: this machine keeps the home and its login
        // (no sign-out — that would revoke a token another device may share the
        // account with). If the account syncs back with the same id, its import
        // adopts the kept home and login (`import_codex`).
        "codexAccounts" => {
            let r = codex_accounts::delete_codex_account_inner(db, id).await;
            crate::runs::session_watcher::refresh_codex_watch(db.clone());
            r
        }
        // The AWS secret (legacy access keys) has no compare-and-swap slot: it goes with the row.
        "awsAccounts" if env.secrets => {
            aws_accounts::delete_aws_account_inner(app_data, db, id).await
        }
        "awsAccounts" => aws_accounts::delete_aws_account_rows(app_data, db, id).await,
        // The rows only: its config dir (az session) goes once the transaction committed.
        "azureAccounts" => {
            ctx.cleanup.push(Cleanup::AzureDir(id.to_string()));
            azure_accounts::delete_azure_account_rows(db, id).await
        }
        // The rows only (they drop the cached token): the account dir, which holds the
        // wrangler refresh token, goes once the transaction committed.
        "cloudflareAccounts" => {
            ctx.cleanup.push(Cleanup::CloudflareDir(id.to_string()));
            cloudflare_accounts::delete_cloudflare_account_rows(db, id).await
        }
        "secretNotes" if env.secrets => {
            let (id, want) = (id.to_string(), expected.and_then(|e| e.secret.clone()));
            match secrets::with_vault(true, move |v| Ok(cas_note(v, &id, want.as_ref(), None)))? {
                true => Ok(()),
                false => Err(CHANGED.into()),
            }
        }
        // Only an undo removes these (a sync never deletes them).
        "settings" => sqlx::query("DELETE FROM settings WHERE key = ?")
            .bind(id)
            .execute(db)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string()),
        "slackThreads" => {
            let dir = app_data.ok_or("app data folder unavailable")?;
            crate::slack_threads::store::delete(db, dir, &[id.to_string()])
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        // Only when the user chose to follow a deletion there (or an undo removes a project the
        // sync created): the row, its session links and its AWS sandbox config — never its folder.
        "projects" => {
            crate::slack_threads::run_links::delete_for_project(db, id)
                .await
                .map_err(|e| e.to_string())?;
            crate::item_links::delete_for_project(db, id)
                .await
                .map_err(|e| e.to_string())?;
            sqlx::query("DELETE FROM projects WHERE id = ?")
                .bind(id)
                .execute(db)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(dir) = app_data {
                crate::aws_sandbox::remove_project_aws_config(dir, id);
            }
            Ok(())
        }
        // Removed by the compare-and-swap above.
        "googleClient" if env.secrets => Ok(()),
        "slackAccounts" => sqlx::query("DELETE FROM slack_accounts WHERE id = ?")
            .bind(id)
            .execute(db)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string()),
        "slackCustomers" => {
            let (team_id, user_id) = id.split_once('/').ok_or("bad customer key")?;
            sqlx::query("DELETE FROM slack_customers WHERE team_id = ? AND user_id = ?")
                .bind(team_id)
                .bind(user_id)
                .execute(db)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        other => Err(format!("{other} cannot be deleted by a sync")),
    }
}

/// The MCP secret store for a device sync delete: the secrets were already removed by
/// compare-and-swap, so the row delete must not touch them again.
struct NoMcpSecrets;

impl mcp::McpSecretStore for NoMcpSecrets {
    fn get(&self, _: &str) -> secrets::McpSecrets {
        secrets::McpSecrets::default()
    }
    fn set(
        &self,
        _: &str,
        _: &std::collections::HashMap<String, String>,
        _: &std::collections::HashMap<String, String>,
    ) -> Result<(), String> {
        Ok(())
    }
    fn delete(&self, _: &str) {}
}

/// A writer found the item changed since the check (compare-and-swap failed): nothing of it is
/// kept (the item's transaction rolls back) and the item is left alone.
const CHANGED: &str = "__changed_meanwhile";

fn slot_of(kind: &str) -> Option<secrets::SecretSlot> {
    use secrets::SecretSlot::*;
    Some(match kind {
        "githubAccounts" => GithubPat,
        "gitlabAccounts" => GitlabPat,
        "googleAccounts" => GoogleToken,
        "mcpServers" => Mcp,
        "vpsServers" => ServerKey,
        "googleClient" => GoogleClient,
        "slackAccounts" => SlackToken,
        _ => return None,
    })
}

/// The part of an item's secret its slot holds: all of it (a VPS server: passphrase + managed
/// key, in the wire form `{"passphrase", "key_file_name", "key_data"}`).
fn slot_part(kind: &str, secret: Option<&Value>) -> Option<Value> {
    let s = secret?;
    match kind {
        "vpsServers" => Some(json!({
            "passphrase": s.get("passphrase").filter(|p| p.is_string()),
            "key_file_name": s.get("key_data").filter(|d| d.is_string()).and(s.get("key_file_name")).filter(|f| f.is_string()),
            "key_data": s.get("key_data").filter(|d| d.is_string()),
        }))
        .filter(|v| !v["passphrase"].is_null() || !v["key_data"].is_null()),
        _ => Some(s.clone()),
    }
}

/// Write the item's secret with compare-and-swap against the copy read at the check
/// (`expected`). `exact` (undo / delete, or a source that explicitly has none): `secret: None`
/// (or no slot part, e.g. a VPS server without passphrase) removes it; else `None` leaves it.
#[allow(clippy::too_many_arguments)]
async fn swap_secret(
    env: &ApplyEnv<'_>,
    db: &Db,
    kind: &str,
    key: &str,
    expected: Option<&Item>,
    secret: Option<&Value>,
    exact: bool,
    ctx: &mut WriteCtx,
) -> Result<(), String> {
    if slot_of(kind).is_none() || !env.secrets {
        return Ok(());
    }
    if take_pre_swapped(ctx) {
        return Ok(());
    }
    let Some(new) = secret_write(kind, secret, exact) else {
        return Ok(());
    };
    swap_slot(env, db, kind, key, expected, Some(new), ctx).await
}

/// Compare-and-swap the item's slot to `new` (`None`: leave it, `Some(None)`: remove it) against
/// the copy read at the check (`expected`).
async fn swap_slot(
    env: &ApplyEnv<'_>,
    db: &Db,
    kind: &str,
    key: &str,
    expected: Option<&Item>,
    new: Option<Option<Value>>,
    ctx: &mut WriteCtx,
) -> Result<(), String> {
    let Some(slot) = slot_of(kind) else {
        return Ok(());
    };
    if !env.secrets {
        return Ok(());
    }
    if take_pre_swapped(ctx) {
        return Ok(());
    }
    let Some(new) = new else { return Ok(()) };
    let want = slot_part(kind, expected.and_then(|e| e.secret.as_ref()));
    let id = match slot {
        secrets::SecretSlot::GoogleClient => String::new(),
        _ => local_id(db, kind, key).await?.ok_or("item missing")?,
    };
    ctx.side_started = true;
    match secrets::compare_and_swap(slot, &id, want.as_ref(), new.as_ref()) {
        Ok(true) => {
            ctx.written = Some(new);
            Ok(())
        }
        Ok(false) => Err(CHANGED.into()),
        Err(e) => Err(format!("keychain: {e}")),
    }
}

/// The item's secret was swapped before its transaction: record it as written (side effect
/// started) instead of swapping again. Whether it was.
fn take_pre_swapped(ctx: &mut WriteCtx) -> bool {
    match ctx.pre_swapped.take() {
        Some(w) => {
            ctx.side_started = true;
            ctx.written = Some(w);
            true
        }
        None => false,
    }
}

/// What a write puts in an item's secret slot: `None` leaves it as it is (no secret given and not
/// `exact`), `Some(None)` removes it, `Some(Some(v))` stores `v`.
pub(crate) fn secret_write(
    kind: &str,
    secret: Option<&Value>,
    exact: bool,
) -> Option<Option<Value>> {
    let new = slot_part(kind, secret);
    if new.is_none() && !exact {
        return None;
    }
    Some(new)
}

/// What a pull writes into a VPS server's Keychain slot (passphrase + managed key), merged with
/// this machine's `current` slot. `explicit`: the source read its secrets (`secrets_included`).
/// - passphrase: the source's; none there removes it here only when `explicit`;
/// - key: the bytes the source sent; none sent keeps this machine's unless the server no longer
///   uses key auth there (explicitly), so a key the source failed to read never removes one here.
pub(crate) fn vps_slot_write(
    entry: &VpsEntry,
    secret: Option<&Value>,
    current: Option<&Value>,
    explicit: bool,
) -> Option<Option<Value>> {
    let incoming = slot_part("vpsServers", secret);
    let field = |v: Option<&Value>, k: &str| {
        v.map(|v| v[k].clone())
            .filter(|x| !x.is_null())
            .unwrap_or(Value::Null)
    };
    let passphrase = match field(incoming.as_ref(), "passphrase") {
        Value::Null if !explicit => field(current, "passphrase"),
        p => p,
    };
    let (file, data) = match field(incoming.as_ref(), "key_data") {
        Value::Null if entry.auth_method != "key" && explicit => (Value::Null, Value::Null),
        Value::Null => (field(current, "key_file_name"), field(current, "key_data")),
        d => (field(incoming.as_ref(), "key_file_name"), d),
    };
    let new = (!passphrase.is_null() || !data.is_null())
        .then(|| json!({ "passphrase": passphrase, "key_file_name": file, "key_data": data }));
    // Nothing to change: leave the slot alone.
    if new.as_ref() == current {
        return None;
    }
    Some(new)
}

/// Read-only check of the item's secret against the copy read at the check, before any side
/// effect of its write runs (the write is a compare-and-swap again).
async fn secret_precheck(
    env: &ApplyEnv<'_>,
    db: &Db,
    kind: &str,
    key: &str,
    expected: Option<&Item>,
) -> Result<(), String> {
    let Some(slot) = slot_of(kind) else {
        return Ok(());
    };
    if !env.secrets {
        return Ok(());
    }
    let id = match slot {
        secrets::SecretSlot::GoogleClient => String::new(),
        _ => match local_id(db, kind, key).await? {
            Some(id) => id,
            None => return Ok(()),
        },
    };
    let want = slot_part(kind, expected.and_then(|e| e.secret.as_ref()));
    match secrets::slot_matches(slot, &id, want.as_ref()) {
        Ok(true) => Ok(()),
        Ok(false) => Err(CHANGED.into()),
        Err(e) => Err(format!("keychain: {e}")),
    }
}

/// An account written like the source's copy except that it stays this machine's default: the
/// source's default (a later item) moves it, and a machine without any default there keeps its
/// own (`import_*_account` never unsets one). Not a partial write.
fn only_local_default(a: &Item, now: &Item) -> bool {
    if !matches!(
        a.kind,
        "claudeAccounts" | "codexAccounts" | "googleAccounts"
    ) || a.proj.get("is_default").is_some()
        || now.proj.get("is_default") != Some(&Value::Bool(true))
        || a.secret_tag != now.secret_tag
    {
        return false;
    }
    let mut local = now.proj.clone();
    if let Some(m) = local.as_object_mut() {
        m.remove("is_default");
    }
    local == a.proj
}

/// An MCP server from a source without Start modes (no `lazy` in its entry) written like its
/// copy except that this machine's forced Start mode stayed. Not a partial write.
fn only_local_start_mode(a: &Item, now: &Item) -> bool {
    if a.kind != "mcpServers" || a.entry.get("lazy").is_some() || a.secret_tag != now.secret_tag {
        return false;
    }
    let mut local = now.proj.clone();
    if let Some(m) = local.as_object_mut() {
        m.remove("lazy");
    }
    local == a.proj
}

/// The part of an item's secret a compare-and-swap writes, in the form [`Item::secret`] holds
/// it (the slot holds the whole secret: a VPS server's passphrase + key; a sealed note: the note).
fn written_secret(_kind: &str, _current: Option<&Value>, written: Option<&Value>) -> Option<Value> {
    written.cloned()
}

/// The after-state of a skill / rule write: the fingerprint of what the sync WROTE to its files
/// (with the read-back's other fields), never an edit that landed between the write and the
/// read-back — that read-back mismatch makes the item partial and its undo refuses it. `None`:
/// not a skill / rule write, or read back exactly as written (the read-back's own fingerprint).
pub(crate) fn after_files_state(
    kind: &str,
    after: Option<&Item>,
    written: Option<&Value>,
) -> Option<(Option<String>, bool)> {
    let field = match kind {
        "skills" => "files",
        "rules" => "content",
        _ => return None,
    };
    let written = written?;
    let hash = crate::device_sync::versioning::content_hash;
    match after {
        Some(a) if a.entry.get(field) == Some(written) => None,
        Some(a) => {
            let mut entry = a.entry.clone();
            entry[field] = written.clone();
            Some((Some(hash(&entry)), false))
        }
        None => Some((Some(hash(&json!({ "written": written }))), false)),
    }
}

/// [`after_fingerprint`] for any read-back, gone included: when a compare-and-swap wrote a value
/// but the item is gone right after (removed by another command), the history keeps the
/// fingerprint of what was written (`expected`: the copy written), never "absent" — so an undo
/// refuses it instead of re-creating the previous copy over that removal.
pub(crate) fn after_state(
    kind: &str,
    after: Option<&Item>,
    written: Option<&Option<Value>>,
    expected: Option<&Item>,
    hmac: &[u8; 32],
) -> (Option<String>, bool) {
    match (after, written) {
        (Some(a), _) => {
            let (f, ok) = after_fingerprint(kind, a, written, hmac);
            (Some(f), ok)
        }
        (None, Some(Some(w))) => {
            let fp = match expected {
                Some(e) => {
                    let secret = written_secret(kind, e.secret.as_ref(), Some(w));
                    crate::device_sync::items::full_with_secret(e, secret.as_ref(), hmac)
                }
                None => format!(
                    "written:{}",
                    crate::device_sync::versioning::content_hash(w)
                ),
            };
            (Some(fp), false)
        }
        (None, _) => (None, true),
    }
}

/// The fingerprint an item gets after its write: what the compare-and-swap wrote, never a
/// value another command saved after it (read back here). Returns it and whether the read-back
/// matched (else the item is partial and its undo is refused as "edited since").
pub(crate) fn after_fingerprint(
    kind: &str,
    read_back: &Item,
    written: Option<&Option<Value>>,
    hmac: &[u8; 32],
) -> (String, bool) {
    let Some(written) = written else {
        return (read_back.full.clone(), true);
    };
    let read = slot_part(kind, read_back.secret.as_ref());
    if read.as_ref() == written.as_ref() {
        return (read_back.full.clone(), true);
    }
    let secret = written_secret(kind, read_back.secret.as_ref(), written.as_ref());
    (
        crate::device_sync::items::full_with_secret(read_back, secret.as_ref(), hmac),
        false,
    )
}

/// Compare-and-swap of a sealed note inside the vault data (called within one `with_vault`
/// hold): replace / remove it only if it still is `expected`.
pub(crate) fn cas_note(
    v: &mut crate::secret_vault::VaultData,
    id: &str,
    expected: Option<&Value>,
    new: Option<crate::secret_vault::SealedNote>,
) -> bool {
    let now = v.notes.get(id).and_then(|n| serde_json::to_value(n).ok());
    if now.as_ref() != expected {
        return false;
    }
    match new {
        Some(n) => {
            v.notes.insert(id.to_string(), n);
        }
        None => {
            v.notes.remove(id);
        }
    }
    true
}

/// Skill / rule files: re-read right before they are written or moved away, and stop if an
/// external editor changed them since the check. Best-effort: there is no OS file lock, so an
/// edit landing between this re-read and the write itself can still be overwritten (the
/// previous copy is in the history; the library also keeps the replaced files as legacy backups).
async fn recheck_files(
    db: &Db,
    kind: &str,
    key: &str,
    expected: Option<&Item>,
) -> Result<(), String> {
    if !matches!(kind, "skills" | "rules") {
        return Ok(());
    }
    let (skills, rules, _, _) = backup::collect_library(db, true, Some(key)).await?;
    let now = match kind {
        "skills" => skills
            .first()
            .map(|e| serde_json::to_value(&e.files).unwrap_or(Value::Null)),
        _ => rules.first().map(|e| json!(e.content)),
    };
    let field = if kind == "skills" { "files" } else { "content" };
    let want = expected.map(|e| e.entry.get(field).cloned().unwrap_or(Value::Null));
    if now != want {
        return Err(CHANGED.into());
    }
    Ok(())
}

// ---- Base ------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn set_base(
    db: &Db,
    source: &str,
    kind: &str,
    key: &str,
    hash: &str,
    local_hash: Option<&str>,
    diverged: bool,
    version: &str,
    source_id: Option<&str>,
) -> Result<(), String> {
    sqlx::query(
        "INSERT OR REPLACE INTO device_sync_base (source_device_id, kind, key, hash, local_hash, version, diverged, source_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(source)
    .bind(kind)
    .bind(key)
    .bind(hash)
    .bind(local_hash)
    .bind(version)
    .bind(diverged as i64)
    .bind(source_id)
    .execute(db)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Base hash recorded for an item a sync wrote only partially (`<marker><source hash>`): it never
/// equals a real hash, so the next sync sees the source "changed" and — the local copy still being
/// what this sync left (`local_hash`) — takes it again automatically (a retry, not a conflict). An
/// edit here meanwhile makes it a conflict as usual.
pub(crate) const PARTIAL_BASE: &str = "partial:";

/// Whether a later sync could complete an item written only partly: some category was not synced
/// this time (its targets may come with it), or an item of this sync failed / was skipped.
fn retry_may_help(cats: &SyncCategories, ctx: &WriteCtx) -> bool {
    ctx.unsettled || Category::ALL.iter().any(|c| !c.on(cats))
}

async fn drop_base(db: &Db, source: &str, kind: &str, key: &str) -> Result<(), String> {
    sqlx::query("DELETE FROM device_sync_base WHERE source_device_id = ? AND kind = ? AND key = ?")
        .bind(source)
        .bind(kind)
        .bind(key)
        .execute(db)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ---- Item transactions ---------------------------------------------------------------

/// One item's transaction: a one-connection pool on the same database file, held in
/// `BEGIN IMMEDIATE`. Everything about the item (freshness check, history row, write, read-back,
/// base) runs through [`ItemTx::db`], so nothing else — this app's other connections or the
/// `sidecar-mcp` process — can write in between: their writes wait (busy timeout) until commit.
/// The backup writers take a `&Db`; a writer's own `begin()` becomes a savepoint of this
/// transaction (sqlx counts the depth per connection).
///
/// The one-connection pool is the run's ([`TxConn`], kept in the [`ApplyEnv`]): opened by the
/// first item, reused by every later one, closed with the env — not one pool per item.
///
/// Keychain side effects are done BEFORE the transaction where they can be (the previous secret
/// kept for the undo; an existing item's secret swapped by compare-and-swap, see
/// [`change_item`]), so a Keychain prompt never holds the database's write lock; the store itself
/// is loaded before the first item ([`preload_secrets`]). What still runs inside (file side
/// effects, the secret of an item created by this write, the undo's writes) has its previous
/// state saved (history row + Keychain) in an earlier committed step, and the item is re-read
/// after it. Residual window: if the process dies after such a side effect but before the
/// commit, the SQLite part rolls back and the side effect stays; the pending history row then
/// lets the undo put the previous copy back (see [`recover_pending`]).
pub(crate) struct ItemTx<'e> {
    pool: Db,
    /// The run's connection this transaction borrowed (`None`: a one-off pool, closed at the end).
    owner: Option<&'e TxConn>,
    finished: bool,
}

/// The run's connection for [`ItemTx`] (see there). `Default`: not opened yet.
#[derive(Default)]
pub(crate) struct TxConn {
    pool: std::sync::Mutex<Option<Db>>,
    /// An [`ItemTx`] currently holds it (a nested one gets a one-off pool instead).
    busy: std::sync::atomic::AtomicBool,
}

impl TxConn {
    fn take_pool(&self) -> Option<Db> {
        self.pool.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn put_pool(&self, pool: Db) {
        *self.pool.lock().unwrap_or_else(|e| e.into_inner()) = Some(pool);
    }

    fn release(&self) {
        self.busy.store(false, std::sync::atomic::Ordering::Release);
    }
}

async fn tx_pool(db: &Db) -> Result<Db, String> {
    let opts = (*db.connect_options()).clone();
    sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .min_connections(0)
        // The connection carries the open transaction between items: never swapped under it.
        .idle_timeout(None)
        .max_lifetime(None)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

/// Start `BEGIN IMMEDIATE` on the pool's connection, the transaction left open on it.
///
/// sqlx tracks a transaction depth per connection and only ends it through a `Transaction`: the
/// first `BEGIN IMMEDIATE` goes through `begin_with` (depth 1, the `Transaction` forgotten), and
/// the explicit `COMMIT` / `ROLLBACK` of [`ItemTx`] leave the depth at 1. A later item then
/// starts its transaction with a plain `BEGIN IMMEDIATE`: at depth 1 a writer's `begin()` is a
/// savepoint, which is right inside it.
async fn begin_on(pool: &Db) -> Result<(), String> {
    use sqlx::{Connection, TransactionManager};
    let mut conn = pool.acquire().await.map_err(|e| e.to_string())?;
    let depth =
        <sqlx::sqlite::SqliteTransactionManager as TransactionManager>::get_transaction_depth(
            &*conn,
        );
    if depth == 0 {
        let tx = conn
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(|e| e.to_string())?;
        // Every query through `db()` runs inside it until the explicit COMMIT / ROLLBACK, or
        // until the connection closes.
        std::mem::forget(tx);
    } else {
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *conn)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl<'e> ItemTx<'e> {
    pub(crate) async fn begin(env: &'e ApplyEnv<'_>, db: &Db) -> Result<Self, String> {
        let conn = &env.tx;
        if conn.busy.swap(true, std::sync::atomic::Ordering::AcqRel) {
            // Never expected (items run one after the other); kept working with a one-off pool.
            let pool = tx_pool(db).await?;
            begin_on(&pool).await?;
            return Ok(Self {
                pool,
                owner: None,
                finished: false,
            });
        }
        let reused = conn.take_pool().filter(|p| !p.is_closed());
        let pool = match reused {
            Some(p) => match begin_on(&p).await {
                Ok(()) => Some(p),
                // E.g. a transaction left open by a failed ROLLBACK: start over on a fresh one.
                Err(_) => {
                    p.close().await;
                    None
                }
            },
            None => None,
        };
        let pool = match pool {
            Some(p) => p,
            None => {
                let fresh = async {
                    let p = tx_pool(db).await?;
                    begin_on(&p).await?;
                    Ok::<_, String>(p)
                }
                .await;
                match fresh {
                    Ok(p) => p,
                    Err(e) => {
                        conn.release();
                        return Err(e);
                    }
                }
            }
        };
        Ok(Self {
            pool,
            owner: Some(conn),
            finished: false,
        })
    }

    pub(crate) fn db(&self) -> &Db {
        &self.pool
    }

    /// End the transaction: hand the connection back to the run when it is known to be out of
    /// it (`clean`), else close it (closing rolls back whatever is still open).
    async fn finish(&mut self, clean: bool) {
        self.finished = true;
        match self.owner {
            Some(owner) if clean => {
                owner.put_pool(self.pool.clone());
                owner.release();
            }
            Some(owner) => {
                self.pool.close().await;
                owner.release();
            }
            None => self.pool.close().await,
        }
    }

    pub(crate) async fn commit(mut self) -> Result<(), String> {
        let r = sqlx::query("COMMIT")
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string());
        let clean = match &r {
            Ok(()) => true,
            Err(_) => sqlx::query("ROLLBACK").execute(&self.pool).await.is_ok(),
        };
        self.finish(clean).await;
        r
    }

    pub(crate) async fn rollback(mut self) {
        let clean = sqlx::query("ROLLBACK").execute(&self.pool).await.is_ok();
        self.finish(clean).await;
    }
}

impl Drop for ItemTx<'_> {
    /// Dropped without COMMIT / ROLLBACK (an early return): the transaction may still be open on
    /// the connection, which is never reused — dropping the last handle of its pool closes it,
    /// and closing rolls the transaction back.
    fn drop(&mut self) {
        if !self.finished {
            if let Some(owner) = self.owner {
                owner.release();
            }
        }
    }
}

/// Load the Keychain secret store (a no-op once loaded) before any item transaction, so its one
/// possible Keychain prompt never holds the database's write lock.
pub(crate) async fn preload_secrets(env: &ApplyEnv<'_>) {
    if env.secrets {
        let _ = tokio::task::spawn_blocking(secrets::preload).await;
    }
}

// Test hook: runs between an undo item's two steps (journal committed, change not started).
#[cfg(test)]
thread_local! {
    static BETWEEN_UNDO_STEPS: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_between_undo_steps_hook(hook: Option<Box<dyn Fn()>>) {
    BETWEEN_UNDO_STEPS.with(|h| *h.borrow_mut() = hook);
}

fn between_undo_steps() {
    #[cfg(test)]
    BETWEEN_UNDO_STEPS.with(|h| {
        if let Some(f) = h.borrow().as_ref() {
            f();
        }
    });
}

// Test hook: runs inside an item's change transaction right after its freshness check, before
// the write (to inject a concurrent local edit).
#[cfg(test)]
thread_local! {
    static AFTER_CHECK: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_after_check_hook(hook: Option<Box<dyn Fn()>>) {
    AFTER_CHECK.with(|h| *h.borrow_mut() = hook);
}

fn after_check() {
    #[cfg(test)]
    AFTER_CHECK.with(|h| {
        if let Some(f) = h.borrow().as_ref() {
            f();
        }
    });
}

// ---- Apply -------------------------------------------------------------------------

/// Where the previous secrets of history items are kept (the app: the Keychain store).
pub(crate) struct UndoSecrets<'a> {
    /// Keep a previous secret (JSON) under a history item id; an error leaves that item unapplied.
    pub save: &'a (dyn Fn(&str, &str) -> Result<(), String> + Sync),
    /// The secret kept for a history item.
    pub get: &'a (dyn Fn(&str) -> Option<String> + Sync),
    /// Forget the secrets of history items that no longer exist.
    pub forget: &'a (dyn Fn(&[String]) + Sync),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    /// Only the base changes (equal on both sides, a kept local copy, gone on both sides).
    Base,
    Write,
    Delete,
}

/// The history entry of the sync being applied, created with its first changed item.
struct History {
    id: Option<String>,
    seq: i64,
}

impl History {
    async fn ensure(&mut self, db: &Db, plan: &Plan) -> Result<String, String> {
        if let Some(id) = &self.id {
            return Ok(id.clone());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let at = chrono::Utc::now();
        sqlx::query(
            "INSERT INTO device_sync_history (id, source_device_id, source_alias, at, at_ms, summary) VALUES (?, ?, ?, ?, ?, '{}')",
        )
        .bind(&id)
        .bind(&plan.source_device_id)
        .bind(&plan.source_alias)
        .bind(at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .bind(at.timestamp_millis())
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
        self.id = Some(id.clone());
        Ok(id)
    }
}

fn warn(code: &str, section: &str, name: &str, error: Option<&str>) -> SyncWarning {
    match error {
        Some(e) => SyncWarning::new(code, &[("section", section), ("name", name), ("error", e)]),
        None => SyncWarning::new(code, &[("section", section), ("name", name)]),
    }
}

/// An AWS item's secret: the profile's own access keys (`accessKeyId` / `secretAccessKey`,
/// as older versions sent them) and, under `sources`, those of its `source_profile` chain.
fn aws_secret_parts(
    secret: Option<&Value>,
    secrets_on: bool,
) -> (
    Option<crate::commands::aws_sso::AwsStaticKeys>,
    BTreeMap<String, crate::commands::aws_sso::AwsStaticKeys>,
) {
    let secret = secret.filter(|_| secrets_on);
    let keys = de_secret(secret);
    let sources = de_secret(secret.and_then(|s| s.get("sources"))).unwrap_or_default();
    (keys, sources)
}

fn aws_profile_warnings(outcomes: Vec<backup::AwsProfileOutcome>) -> Vec<SyncWarning> {
    let mut out = Vec::new();
    for o in outcomes {
        let account = o.account.as_str();
        if o.not_carried {
            out.push(SyncWarning::new(
                "aws_profile_not_carried",
                &[("profile", &o.profile), ("account", account)],
            ));
            continue;
        }
        if let (Some(from), true) = (&o.renamed_from, o.result.is_ok()) {
            out.push(SyncWarning::new(
                "aws_profile_renamed",
                &[
                    ("profile", &o.profile),
                    ("from", from),
                    ("account", account),
                ],
            ));
        }
        out.push(match o.result {
            Ok(ProfileMerge::Replaced) => SyncWarning::new(
                "aws_profile_updated",
                &[("profile", &o.profile), ("account", account)],
            ),
            Ok(ProfileMerge::Added) if o.needs_login => SyncWarning::new(
                "aws_profile_added",
                &[
                    ("profile", &o.login_profile),
                    ("account", account),
                    ("url", &o.start_url),
                ],
            ),
            Ok(ProfileMerge::Added) if o.has_keys => SyncWarning::new(
                "aws_keys_added",
                &[("profile", &o.profile), ("account", account)],
            ),
            Ok(ProfileMerge::Added) => SyncWarning::new(
                "aws_profile_ready",
                &[("profile", &o.profile), ("account", account)],
            ),
            Ok(ProfileMerge::Conflict(section)) => SyncWarning::new(
                "aws_profile_conflict",
                &[("profile", &o.profile), ("section", &section)],
            ),
            Err(error) => SyncWarning::new(
                "aws_profile_failed",
                &[("profile", &o.profile), ("error", &error)],
            ),
            Ok(ProfileMerge::Unchanged) => continue,
        });
    }
    out
}

/// How one changed item ended.
enum Outcome {
    /// Left alone (edited meanwhile, dependencies changed): nothing written.
    Skipped(&'static str),
    Failed(&'static str, String),
    NotHere,
    /// Written; `exact`: the read-back matches the source's copy.
    Done {
        exact: bool,
        changed: bool,
    },
}

/// Apply `plan` with the user's `choices` (conflict id → side; a conflict without a choice takes
/// its suggested side, see `plan::suggested_side`). See the module docs for the guarantees.
pub(crate) async fn apply_plan(
    env: &ApplyEnv<'_>,
    db: &Db,
    plan: Plan,
    choices: &HashMap<String, Side>,
    my_device_id: &str,
    hmac: &[u8; 32],
    store: &UndoSecrets<'_>,
) -> Result<SyncReport, String> {
    preload_secrets(env).await;
    let mut counts: BTreeMap<String, SyncCounts> = BTreeMap::new();
    let mut ctx = WriteCtx {
        explicit_secrets: plan.payload.secrets_included,
        ..Default::default()
    };
    // (index into plan.items, op, resolved side)
    let mut ops: Vec<(usize, Op, Option<Side>)> = Vec::new();
    for (i, item) in plan.items.iter().enumerate() {
        let c = counts.entry(item.kind.to_string()).or_default();
        let (op, resolved) = match item.decision {
            Decision::Take | Decision::Create | Decision::Rename => (Some(Op::Write), None),
            Decision::Delete => (Some(Op::Delete), None),
            // No choice sent for it: its suggested side (see `suggested_side`).
            Decision::Conflict(_) => {
                let side = choices
                    .get(&conflict_id(item.kind, &item.key))
                    .copied()
                    .unwrap_or_else(|| suggested_side(item));
                match side {
                    Side::A if item.a.is_some() => (Some(Op::Write), Some(Side::A)),
                    Side::A => (Some(Op::Delete), Some(Side::A)),
                    Side::B => (Some(Op::Base), Some(Side::B)),
                }
            }
            Decision::Keep => {
                match (&item.a, &item.b) {
                    (Some(a), None) if is_unset(a) => c.unchanged += 1,
                    (Some(_), None) => c.skipped += 1,
                    (Some(a), Some(b)) if a.hash == b.hash => c.unchanged += 1,
                    (Some(_), Some(_)) => c.kept += 1,
                    (None, Some(_)) if item.had_base => c.kept += 1,
                    _ => {}
                }
                (None, None)
            }
            Decision::RecordBase | Decision::Forget => (Some(Op::Base), None),
        };
        if let Some(op) = op {
            ops.push((i, op, resolved));
        }
    }
    // Base-only first, then upserts in dependency order, then deletions (dependents first).
    ops.sort_by_key(|(i, op, _)| {
        let kind = plan.items[*i].kind;
        match op {
            Op::Base => (0, 0),
            Op::Write => (1, kind_order(kind)),
            Op::Delete => (2, delete_order(kind)),
        }
    });

    let mut vault_replaced = false;
    // The source's secret notes vault header comes first, whenever secret notes are synced (not only
    // when a note is written): a vault this machine lacks is taken, and a newer password set there
    // (its header supersedes this machine's) replaces the local one, so the notes sealed under it
    // open with the source's password here too. Another vault is only parked (`secret_vault::import`).
    if env.secrets && plan.cats.secret_notes {
        if let Some(vault) = &plan.payload.secrets.secret_vault {
            let headers = crate::secret_vault::VaultData {
                header: vault.header.clone(),
                old_headers: vault.old_headers.clone(),
                notes: Default::default(),
            };
            let replaced = secrets::with_vault(true, |local| {
                let before = local.current_id().map(str::to_string);
                crate::secret_vault::import(local, headers);
                Ok(before.is_some() && local.current_id().map(str::to_string) != before)
            });
            match replaced {
                // The source's newer password now opens the notes here; an undo can't revert that.
                Ok(true) => vault_replaced = true,
                Ok(false) => {}
                Err(e) => ctx
                    .warnings
                    .push(warn("item_failed", "secretNotes", "", Some(&e))),
            }
        }
    }

    let mut clock = seeded_clock(db, my_device_id).await;
    let mut history = History { id: None, seq: 0 };
    let source = plan.source_device_id.as_str();
    for (i, op, resolved) in ops {
        let item = &plan.items[i];
        let (kind, label) = (item.kind, item.label.as_str());
        let version = clock.next(now_ms());
        if op == Op::Base {
            match base_only(env, db, item, resolved, source, &version, hmac).await {
                Ok(true) => {
                    let c = counts.entry(kind.to_string()).or_default();
                    match (resolved, item.decision) {
                        (Some(Side::B), _) => c.resolved_b += 1,
                        (_, Decision::RecordBase) => c.unchanged += 1,
                        _ => {}
                    }
                }
                Ok(false) => {
                    counts.entry(kind.to_string()).or_default().skipped += 1;
                    ctx.warnings
                        .push(warn("changed_meanwhile", kind, label, None));
                }
                Err(e) => {
                    counts.entry(kind.to_string()).or_default().failed += 1;
                    ctx.warnings
                        .push(warn("item_failed", kind, label, Some(&e)));
                }
            }
            continue;
        }
        let outcome = change_item(
            env,
            db,
            &plan,
            item,
            op,
            &mut history,
            &mut ctx,
            &version,
            hmac,
            store,
        )
        .await;
        let c = counts.entry(kind.to_string()).or_default();
        match outcome {
            Outcome::Skipped(code) => {
                c.skipped += 1;
                ctx.unsettled = true;
                ctx.warnings.push(warn(code, kind, label, None));
            }
            Outcome::Failed(code, e) => {
                c.failed += 1;
                ctx.unsettled = true;
                ctx.warnings.push(warn(code, kind, label, Some(&e)));
            }
            Outcome::NotHere => c.skipped += 1,
            Outcome::Done { exact: false, .. } => {
                c.partial += 1;
                ctx.warnings.push(warn("item_partial", kind, label, None));
            }
            Outcome::Done {
                exact: true,
                changed,
            } => match (resolved, op) {
                (Some(Side::A), _) => c.resolved_a += 1,
                (_, Op::Delete) => c.deleted += 1,
                _ if !changed => c.unchanged += 1,
                _ if item.b.is_none() => c.created += 1,
                _ => c.updated += 1,
            },
        }
    }

    // Rows a failed / interrupted item left pending become undoable from what is here now.
    if let Some(hid) = &history.id {
        recover_pending(env, db, hmac, Some(hid), store).await?;
    }

    // ---- Side effects for the whole sync, as a backup import does them
    let mut plain = backup::ImportReport::default();
    if ctx.kinds_written.contains("slackThreads") {
        backup::import_slack_caches(db, &plan.payload.bundle, &mut plain).await;
    }
    if !ctx.library_names.is_empty() {
        let names: BTreeSet<&str> = ctx.library_names.iter().map(String::as_str).collect();
        ctx.touched_projects
            .extend(projects_using(db, &names).await);
    }
    // Skills / rules linked while a project's folder was missing land in the folders that exist
    // now (a project created by this sync whose folder is already there, a clone made since…).
    if ["projects", "skills", "rules", "skillGroups", "ruleGroups"]
        .iter()
        .any(|k| ctx.kinds_written.contains(k))
    {
        crate::commands::projects::install_pending_links(db).await;
    }
    if let Some(app) = env.app {
        if let Some(state) = app.try_state::<crate::slack_threads::SlackThreadsState>() {
            for id in &ctx.created_threads {
                state.enqueue(id, false);
            }
        }
        emit_changed(app, db);
    }

    // ---- History summary (or no entry at all when nothing changed)
    let history_id = match history.id {
        None => None,
        Some(id) => {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM device_sync_history_items WHERE history_id = ?",
            )
            .bind(&id)
            .fetch_one(db)
            .await
            .map_err(|e| e.to_string())?;
            if n == 0 {
                sqlx::query("DELETE FROM device_sync_history WHERE id = ?")
                    .bind(&id)
                    .execute(db)
                    .await
                    .map_err(|e| e.to_string())?;
                None
            } else {
                let mut summary =
                    serde_json::to_value(totals_of(&counts)).unwrap_or_else(|_| json!({}));
                if vault_replaced {
                    // Read by the undo, which can't put the previous vault password back.
                    summary["vault_replaced"] = json!(true);
                }
                sqlx::query("UPDATE device_sync_history SET summary = ? WHERE id = ?")
                    .bind(summary.to_string())
                    .bind(&id)
                    .execute(db)
                    .await
                    .map_err(|e| e.to_string())?;
                Some(id)
            }
        }
    };

    // What needs attention first: items written only partly or not at all are retried by the next
    // sync (no base recorded as agreed for them); each one is listed in its own warning below.
    let totals = totals_of(&counts);
    let mut warnings = Vec::new();
    if totals.partial + totals.failed > 0 {
        warnings.push(SyncWarning::new(
            "retry_next_sync",
            &[("n", &(totals.partial + totals.failed).to_string())],
        ));
    }
    // Folder notes next: they explain why nothing landed on disk for those projects.
    warnings.extend(missing_folders(db, &ctx.touched_projects).await);
    warnings.extend(ctx.warnings);
    warnings.extend(plain.warnings.into_iter().map(SyncWarning::other));
    let mut deduped: Vec<SyncWarning> = Vec::with_capacity(warnings.len());
    for w in warnings {
        if !deduped.contains(&w) {
            deduped.push(w);
        }
    }
    counts.retain(|_, c| *c != SyncCounts::default());
    // Only once the items went through: remember how the source's projects matched (automatic
    // or chosen), for the next syncs. A failed apply persists no pick.
    crate::device_sync::project_match::save_mapping(
        db,
        &plan.source_device_id,
        &plan.projects.to_save(),
    )
    .await?;
    // …and the projects it created: the next sync applies to them, whatever their name.
    let created: Vec<(String, String, Option<String>)> = ctx
        .created_projects
        .iter()
        .map(|(src, local)| {
            let name = plan.payload.bundle.projects.iter().find(|e| &e.id == src);
            let name = name
                .map(|e| e.orig_name.clone().unwrap_or_else(|| e.name.clone()))
                .unwrap_or_default();
            (src.clone(), name, Some(local.clone()))
        })
        .collect();
    crate::device_sync::project_match::save_mapping(db, &plan.source_device_id, &created).await?;
    Ok(SyncReport {
        counts,
        warnings: deduped,
        history_id,
    })
}

/// Record the base of an item nothing is written for (equal both sides, a kept local copy, gone
/// on both sides) — only if the local copy is still the one the plan saw. `Ok(false)`: edited
/// meanwhile, nothing recorded.
async fn base_only(
    env: &ApplyEnv<'_>,
    db: &Db,
    item: &PlannedItem,
    resolved: Option<Side>,
    source: &str,
    version: &str,
    hmac: &[u8; 32],
) -> Result<bool, String> {
    let tx = ItemTx::begin(env, db).await?;
    let r: Result<bool, String> = async {
        let cur = current_item(env, tx.db(), item.kind, &item.key, hmac).await?;
        if cur.as_ref().map(|c| &c.hash) != item.b.as_ref().map(|b| &b.hash) {
            return Ok(false);
        }
        match &item.a {
            // A kept local copy that differs from the source's: later changes there are asked.
            Some(a) => {
                // A setting without a row here reads as "unset" once a sync knew it.
                let unset_here = cur.is_none() && item.kind == "settings";
                let local_now = match &cur {
                    Some(c) => Some(c.hash.clone()),
                    None if unset_here => {
                        Some(crate::device_sync::items::unset_setting(&item.key, hmac).hash)
                    }
                    None => None,
                };
                let diverged = resolved == Some(Side::B) && local_now.as_ref() != Some(&a.hash);
                let sid = source_id(a);
                set_base(
                    tx.db(),
                    source,
                    item.kind,
                    &item.key,
                    &a.hash,
                    local_now.as_deref(),
                    diverged,
                    version,
                    sid.as_deref(),
                )
                .await?;
            }
            None => drop_base(tx.db(), source, item.kind, &item.key).await?,
        }
        Ok(true)
    }
    .await;
    match r {
        Ok(true) => tx.commit().await.map(|_| true),
        other => {
            tx.rollback().await;
            other
        }
    }
}

/// Kinds whose change also touches the Keychain or files (not covered by the SQLite
/// transaction). Projects / Azure / Cloudflare / Claude also write files (project folders, config dirs) but
/// those are derived from the SQLite rows and hold no user content of their own.
const SIDE_KINDS: [&str; 10] = [
    "skills",
    "rules",
    "secretNotes",
    "vpsServers",
    "mcpServers",
    "githubAccounts",
    "gitlabAccounts",
    "googleAccounts",
    "googleClient",
    "awsAccounts",
];

/// Fingerprint of the non-SQLite part of an item (secret, skill files, rule file, AWS profile);
/// `None` for a SQLite-only kind. A missing item has its own fingerprint.
pub(crate) fn side_fp(kind: &str, item: Option<&Item>) -> Option<String> {
    side_fp_tagged(kind, item.map(|i| (&i.entry, i.secret_tag.as_deref())))
}

fn side_fp_tagged(kind: &str, item: Option<(&Value, Option<&str>)>) -> Option<String> {
    if !SIDE_KINDS.contains(&kind) {
        return None;
    }
    let v = match item {
        None => json!({ "absent": true }),
        Some((entry, tag)) => json!({
            "secret": tag,
            "files": if kind == "skills" { entry.get("files").cloned() } else { None },
            "content": if kind == "rules" { entry.get("content").cloned() } else { None },
            "profile": if kind == "awsAccounts" { entry.get("profile_config").cloned() } else { None },
        }),
    };
    Some(crate::device_sync::versioning::content_hash(&v))
}

/// [`side_fp`] of a copy given as its entry + secret (stored form), e.g. the one an undo is about
/// to put back. The secret tag is computed as [`Item`] does (a VPS server: passphrase + key).
pub(crate) fn side_fp_of(
    kind: &str,
    entry: &Value,
    secret: Option<&Value>,
    hmac: &[u8; 32],
) -> Option<String> {
    let hashed = match (kind, secret) {
        ("vpsServers", Some(s)) => {
            Some(json!({ "passphrase": s.get("passphrase"), "key_data": s.get("key_data") }))
                .filter(|c| !c["passphrase"].is_null() || !c["key_data"].is_null())
        }
        (_, s) => s.cloned(),
    };
    let tag = hashed.map(|s| crate::device_sync::versioning::secret_hash(hmac, &s));
    side_fp_tagged(kind, Some((entry, tag.as_deref())))
}

/// Fingerprint of the SQLite part of an item: its entry without the fields that live in files
/// (skill files, rule content, AWS profile) — the secret is not in the entry. A sealed note has
/// no SQLite part.
pub(crate) fn sql_fp(kind: &str, item: Option<&Item>) -> String {
    let v = match item {
        None => json!({ "absent": true }),
        Some(_) if kind == "secretNotes" => json!(null),
        Some(i) => {
            let mut e = i.entry.clone();
            if let Some(m) = e.as_object_mut() {
                for k in ["files", "content", "profile_config"] {
                    if matches!(
                        (kind, k),
                        ("skills", "files")
                            | ("rules", "content")
                            | ("awsAccounts", "profile_config")
                    ) {
                        m.remove(k);
                    }
                }
            }
            e
        }
    };
    crate::device_sync::versioning::content_hash(&v)
}

/// A secret [`change_item`] wrote before its transaction: the slot, what it held (the copy the
/// item's step 1 checked) and what it holds now.
struct PreSwap {
    slot: secrets::SecretSlot,
    id: String,
    before: Option<Value>,
    written: Option<Value>,
}

/// Swap the secret of an item that already exists here (its slot id is known before the write)
/// to what its write puts there — the same value `write_item` computes — by compare-and-swap
/// against `cur` (the copy step 1 checked). `None`: nothing to do before the transaction (no
/// Keychain slot, a deletion, an item this write creates: those stay inside it).
#[allow(clippy::too_many_arguments)]
async fn pre_swap(
    env: &ApplyEnv<'_>,
    db: &Db,
    kind: &str,
    read_key: &str,
    op: Op,
    item: &PlannedItem,
    cur: Option<&Item>,
    explicit: bool,
) -> Result<Option<PreSwap>, String> {
    const KINDS: [&str; 6] = [
        "mcpServers",
        "vpsServers",
        "githubAccounts",
        "gitlabAccounts",
        "googleAccounts",
        "googleClient",
    ];
    if op != Op::Write || !env.secrets || !KINDS.contains(&kind) {
        return Ok(None);
    }
    let (Some(slot), Some(a)) = (slot_of(kind), item.a.as_ref()) else {
        return Ok(None);
    };
    let id = match slot {
        secrets::SecretSlot::GoogleClient => String::new(),
        _ => match local_id(db, kind, read_key).await? {
            Some(id) => id,
            None => return Ok(None),
        },
    };
    let before = slot_part(kind, cur.and_then(|c| c.secret.as_ref()));
    let new = match kind {
        "vpsServers" => vps_slot_write(
            &de::<VpsEntry>(&a.entry)?,
            a.secret.as_ref(),
            before.as_ref(),
            explicit,
        ),
        "mcpServers" => secret_write(kind, a.secret.as_ref(), explicit),
        "googleClient" => secret_write(kind, a.secret.as_ref(), true),
        _ => secret_write(kind, a.secret.as_ref(), false),
    };
    let Some(written) = new else { return Ok(None) };
    if written != before {
        match secrets::compare_and_swap(slot, &id, before.as_ref(), written.as_ref()) {
            Ok(true) => {}
            Ok(false) => return Err(CHANGED.into()),
            Err(e) => return Err(format!("keychain: {e}")),
        }
    }
    Ok(Some(PreSwap {
        slot,
        id,
        before,
        written,
    }))
}

/// Put a [`PreSwap`]'s previous secret back (compare-and-swap): whether the slot is as before.
fn revert_pre_swap(p: &PreSwap) -> bool {
    p.written == p.before
        || matches!(
            secrets::compare_and_swap(p.slot, &p.id, p.written.as_ref(), p.before.as_ref()),
            Ok(true)
        )
}

/// Write or delete one item, in two transactions:
/// 1. check it is still the copy the plan saw, record its history row `pending` (previous copy,
///    previous secret kept in the Keychain store first — before the transaction, re-checked
///    inside it — and for a Keychain / file side effect the fingerprint it is about to write) —
///    committed before anything changes;
/// 2. an existing item's secret is swapped (compare-and-swap) before the transaction; then check
///    again that nothing changed since 1. (and, for a deletion, that it still takes along exactly
///    what the user approved), write it (other secrets by compare-and-swap) and its side
///    effects, read it back, then set the history row `done` and the base — committed together.
#[allow(clippy::too_many_arguments)]
async fn change_item(
    env: &ApplyEnv<'_>,
    db: &Db,
    plan: &Plan,
    item: &PlannedItem,
    op: Op,
    history: &mut History,
    ctx: &mut WriteCtx,
    version: &str,
    hmac: &[u8; 32],
    store: &UndoSecrets<'_>,
) -> Outcome {
    let (kind, key, label) = (item.kind, item.key.as_str(), item.label.as_str());
    let source = plan.source_device_id.as_str();
    let failed = |e: String| Outcome::Failed("item_failed", e);
    // A rename: the local copy is read under its old key, and the new key must still be free.
    let renamed_from = item.rename_from.as_deref().filter(|_| op == Op::Write);
    let read_key = renamed_from.unwrap_or(key);

    // ---- 1. Freshness check + pending history row
    // The previous secret goes to the undo store (Keychain) BEFORE the transaction, so a Keychain
    // prompt never holds the database's write lock: read the item first without any lock, keep
    // its secret under a fresh history item id, then check inside the transaction that the secret
    // is still that one. Whatever fails afterwards forgets it again; a crash in between leaves
    // only an unreferenced copy in the undo store (never a history row without its secret).
    let item_id = uuid::Uuid::new_v4().to_string();
    let pre = match current_item(env, db, kind, read_key, hmac).await {
        Ok(c) => c,
        Err(e) => return failed(e),
    };
    if pre.as_ref().map(|c| &c.hash) != item.b.as_ref().map(|b| &b.hash) {
        return Outcome::Skipped("changed_meanwhile");
    }
    let mut secret_saved = false;
    if let Some(s) = pre.as_ref().and_then(|c| c.secret.as_ref()) {
        if let Err(e) = (store.save)(&item_id, &s.to_string()) {
            return Outcome::Failed("history_failed", e);
        }
        secret_saved = true;
    }
    let forget_saved = |outcome: Outcome| {
        if secret_saved {
            (store.forget)(std::slice::from_ref(&item_id));
        }
        outcome
    };
    let tx = match ItemTx::begin(env, db).await {
        Ok(t) => t,
        Err(e) => return forget_saved(failed(e)),
    };
    let cur = match current_item(env, tx.db(), kind, read_key, hmac).await {
        Ok(c) => c,
        Err(e) => {
            tx.rollback().await;
            return forget_saved(failed(e));
        }
    };
    if cur.as_ref().map(|c| &c.hash) != item.b.as_ref().map(|b| &b.hash)
        || cur.as_ref().and_then(|c| c.secret.as_ref())
            != pre.as_ref().and_then(|c| c.secret.as_ref())
    {
        tx.rollback().await;
        return forget_saved(Outcome::Skipped("changed_meanwhile"));
    }
    if renamed_from.is_some() {
        match current_item(env, tx.db(), kind, key, hmac).await {
            Ok(None) => {}
            Ok(Some(_)) => {
                tx.rollback().await;
                return forget_saved(Outcome::Skipped("changed_meanwhile"));
            }
            Err(e) => {
                tx.rollback().await;
                return forget_saved(failed(e));
            }
        }
    }
    if op == Op::Delete {
        match impact_of(tx.db(), kind, key).await {
            Ok(now) if impact_approved(&now, &item.impact) => {}
            Ok(_) => {
                tx.rollback().await;
                return forget_saved(Outcome::Skipped("dependencies_changed"));
            }
            Err(e) => {
                tx.rollback().await;
                return forget_saved(failed(e));
            }
        }
    }
    let previous_secret = cur.as_ref().and_then(|c| c.secret.clone());
    // What the Keychain / files will hold after the change (None: SQLite only, or no change).
    let side_prev = side_fp(kind, cur.as_ref());
    let side_after = side_fp(
        kind,
        if op == Op::Write {
            item.a.as_ref()
        } else {
            None
        },
    );
    let side_expected = side_after.filter(|after| Some(after) != side_prev.as_ref());
    // A history entry created in this transaction goes if it rolls back.
    let (had_entry, seq_before) = (history.id.is_some(), history.seq);
    let pending: Result<(), String> = async {
        let hid = history.ensure(tx.db(), plan).await?;
        history.seq += 1;
        let action = match (op, &cur) {
            (Op::Delete, _) => "deleted",
            (_, None) => "created",
            _ if renamed_from.is_some() => "renamed",
            _ => "updated",
        };
        // A sealed note goes to the Keychain store only (its secret part).
        let previous = cur.as_ref().map(|c| if kind == "secretNotes" { json!({ "sealed": true }) } else { c.entry.clone() });
        sqlx::query(
            "INSERT INTO device_sync_history_items (id, history_id, seq, kind, key, label, action, version, previous, \
             has_secret, after_hash, prev_hash, prev_full, links, state, side_prev, side_expected, prev_sql, renamed_from) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?, ?, NULL, 'pending', ?, ?, ?, ?)",
        )
        .bind(&item_id)
        .bind(&hid)
        .bind(history.seq)
        .bind(kind)
        .bind(key)
        .bind(label)
        .bind(action)
        .bind(version)
        .bind(previous.as_ref().map(Value::to_string))
        .bind(previous_secret.is_some() as i64)
        .bind(cur.as_ref().map(|c| c.hash.clone()))
        .bind(cur.as_ref().map(|c| c.full.clone()))
        .bind(&side_prev)
        .bind(&side_expected)
        .bind(sql_fp(kind, cur.as_ref()))
        .bind(renamed_from)
        .execute(tx.db())
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
    }
    .await;
    let pending = match pending {
        Ok(()) => tx.commit().await,
        Err(e) => {
            tx.rollback().await;
            Err(e)
        }
    };
    if let Err(e) = pending {
        if !had_entry {
            history.id = None;
        }
        history.seq = seq_before;
        return forget_saved(Outcome::Failed("history_failed", e));
    }

    // ---- 2. Change + read-back + finalisation, atomically for everything in SQLite
    let has_secret = previous_secret.is_some();
    let drop_pending = |reason: Outcome| {
        let item_id = item_id.clone();
        async move {
            // Nothing was changed: the pending row (and its kept secret) has nothing to undo.
            if drop_pending_row(db, &item_id).await.unwrap_or(false) && has_secret {
                (store.forget)(std::slice::from_ref(&item_id));
            }
            reason
        }
    };
    // An existing item's secret is swapped (compare-and-swap against the copy step 1 checked)
    // BEFORE the transaction, so a Keychain prompt never holds the database's write lock. The
    // pending row of step 1 already covers it: a crash before the commit below leaves it pending
    // and the recovery classifies it by its side fingerprint (exactly what the sync wrote → done,
    // undoable). A check that fails before anything else was written swaps it back first.
    let pre_swapped = match pre_swap(
        env,
        db,
        kind,
        read_key,
        op,
        item,
        cur.as_ref(),
        ctx.explicit_secrets,
    )
    .await
    {
        Ok(p) => p,
        // Changed meanwhile: nothing was written.
        Err(e) if e == CHANGED => return drop_pending(Outcome::Skipped("changed_meanwhile")).await,
        // A Keychain error may have left anything: the pending row stays for the recovery.
        Err(e) => return failed(e),
    };
    // Nothing of the change happened (the pre-swapped secret put back): the pending row goes;
    // else it stays for the recovery.
    let reverted = |p: &Option<PreSwap>| p.as_ref().is_none_or(revert_pre_swap);
    let tx = match ItemTx::begin(env, db).await {
        Ok(t) => t,
        Err(e) if reverted(&pre_swapped) => return drop_pending(failed(e)).await,
        Err(e) => return failed(e),
    };
    // Still the copy step 1 recorded — with, when it was swapped already, the secret written.
    let unchanged = |c: &Option<Item>| match &pre_swapped {
        None => c.as_ref().map(|c| &c.full) == cur.as_ref().map(|c| &c.full),
        Some(p) => {
            c.is_some() == cur.is_some()
                && sql_fp(kind, c.as_ref()) == sql_fp(kind, cur.as_ref())
                && matches!(
                    secrets::slot_matches(p.slot, &p.id, p.written.as_ref()),
                    Ok(true)
                )
        }
    };
    let check = current_item(env, tx.db(), kind, read_key, hmac).await;
    let fresh = match check {
        Ok(c) if unchanged(&c) => c,
        Ok(_) => {
            tx.rollback().await;
            let skipped = Outcome::Skipped("changed_meanwhile");
            return if reverted(&pre_swapped) {
                drop_pending(skipped).await
            } else {
                skipped
            };
        }
        Err(e) => {
            tx.rollback().await;
            return if reverted(&pre_swapped) {
                drop_pending(failed(e)).await
            } else {
                failed(e)
            };
        }
    };
    if op == Op::Delete
        && !matches!(impact_of(tx.db(), kind, key).await, Ok(now) if impact_approved(&now, &item.impact))
    {
        tx.rollback().await;
        return drop_pending(Outcome::Skipped("dependencies_changed")).await;
    }
    after_check();
    ctx.start_item();
    if let Some(p) = &pre_swapped {
        ctx.side_started = true;
        ctx.pre_swapped = Some(p.written.clone());
    }

    let done: Result<Outcome, String> = async {
        let links = if op == Op::Delete {
            capture_links(tx.db(), kind, key).await?
        } else {
            None
        };
        let written = match op {
            Op::Write => {
                let a = item.a.as_ref().expect("a write has a source copy");
                if let Some(old) = renamed_from {
                    rename_local(tx.db(), kind, old, key).await?;
                    drop_base(tx.db(), source, kind, old).await?;
                }
                write_item(
                    env,
                    tx.db(),
                    kind,
                    key,
                    &a.entry,
                    a.secret.as_ref(),
                    fresh.as_ref(),
                    false,
                    ctx,
                )
                .await?
            }
            _ => {
                delete_item(env, tx.db(), kind, key, fresh.as_ref(), ctx).await?;
                Written::Done(Upsert::Updated)
            }
        };
        let wrote = match written {
            Written::NotHere => return Ok(Outcome::NotHere),
            Written::Done(u) => u != Upsert::Unchanged,
        };
        // Read back after every side effect of the write (AWS profile included). A secret the
        // compare-and-swap wrote is fingerprinted as WRITTEN: another command may have saved over
        // it since (the store lock is released after the swap) — then the item is partial and its
        // undo refuses it ("edited since") instead of replacing that newer value.
        // A matched project takes the source's name (`sync_name`): read back under it.
        let after_key = match (kind, op, item.a.as_ref()) {
            ("projects", Op::Write, Some(a)) => a.entry["name"].as_str().unwrap_or(key),
            _ => key,
        };
        let after = current_item(env, tx.db(), kind, after_key, hmac).await?;
        let (after_full, as_written) =
            match after_files_state(kind, after.as_ref(), ctx.written_files.as_ref()) {
                Some(files) => files,
                None => after_state(
                    kind,
                    after.as_ref(),
                    ctx.written.as_ref(),
                    item.a.as_ref(),
                    hmac,
                ),
            };
        if !as_written {
            ctx.warnings
                .push(warn("changed_after_write", kind, label, None));
        }
        let changed = cur.as_ref().map(|c| &c.full) != after_full.as_ref();
        if changed {
            let r = sqlx::query(
                "UPDATE device_sync_history_items SET state = 'done', after_hash = ?, links = ? \
                 WHERE id = ? AND state = 'pending'",
            )
            .bind(&after_full)
            .bind(links.as_ref().map(Value::to_string))
            .bind(&item_id)
            .execute(tx.db())
            .await
            .map_err(|e| e.to_string())?;
            if r.rows_affected() != 1 {
                return Err("history row no longer pending".into());
            }
        } else {
            drop_history_item(tx.db(), &item_id).await?;
        }
        let exact = as_written
            && match (&item.a, &after) {
                (Some(a), Some(now)) => {
                    a.hash == now.hash
                        || only_local_default(a, now)
                        || only_local_start_mode(a, now)
                }
                // Unset there: no row here is exactly that.
                (Some(a), None) => is_unset(a),
                (None, None) => true,
                _ => false,
            };
        let sid = item.a.as_ref().and_then(source_id);
        if after_key != key {
            drop_base(tx.db(), source, kind, key).await?;
        }
        let key = after_key;
        if exact {
            match (&item.a, &after) {
                (Some(a), Some(now)) => {
                    set_base(
                        tx.db(),
                        source,
                        kind,
                        key,
                        &a.hash,
                        Some(&now.hash),
                        false,
                        version,
                        sid.as_deref(),
                    )
                    .await?
                }
                (Some(a), None) => {
                    set_base(
                        tx.db(),
                        source,
                        kind,
                        key,
                        &a.hash,
                        None,
                        false,
                        version,
                        sid.as_deref(),
                    )
                    .await?
                }
                _ => drop_base(tx.db(), source, kind, key).await?,
            }
        } else if let (Some(a), Some(now)) = (&item.a, &after) {
            if retry_may_help(&plan.cats, ctx) {
                // Written, but not like the source's copy (a link target missing here, a
                // merge-only field…) while what is missing may still arrive (a category not synced
                // this time, an item that failed): remembered as "partial" so the next sync
                // retries it on its own while this copy is left as it is (an edit here meanwhile
                // is asked as a conflict).
                let marker = format!("{PARTIAL_BASE}{}", a.hash);
                set_base(
                    tx.db(),
                    source,
                    kind,
                    key,
                    &marker,
                    Some(&now.hash),
                    false,
                    version,
                    sid.as_deref(),
                )
                .await?;
            } else {
                // Everything this sync could bring was written: a retry would write the same
                // again forever. Recorded as agreed with this copy (an edit on either side is a
                // change again) and said once.
                set_base(
                    tx.db(),
                    source,
                    kind,
                    key,
                    &a.hash,
                    Some(&now.hash),
                    false,
                    version,
                    sid.as_deref(),
                )
                .await?;
                ctx.warnings
                    .push(warn("item_partial_final", kind, label, None));
                return Ok(Outcome::Done {
                    exact: true,
                    changed: changed || wrote,
                });
            }
        }
        Ok(Outcome::Done {
            exact,
            changed: changed || wrote,
        })
    }
    .await;
    // Every exit runs the item's deferred file cleanup once its transaction ended.
    let side_started = ctx.side_started;
    let outcome = match done {
        Ok(Outcome::NotHere) => {
            tx.rollback().await;
            drop_pending(Outcome::NotHere).await
        }
        Ok(outcome) => match tx.commit().await {
            Ok(()) => {
                if !matches!(outcome, Outcome::Done { changed: true, .. }) && has_secret {
                    (store.forget)(std::slice::from_ref(&item_id));
                }
                outcome
            }
            // Rolled back: the pending row is recovered at the end of the apply.
            Err(e) => failed(e),
        },
        // A compare-and-swap found the item changed before any side effect: everything rolls
        // back and nothing happened — the item is left alone.
        Err(e) if e == CHANGED && !keep_journal(true, side_started) => {
            tx.rollback().await;
            drop_pending(Outcome::Skipped("changed_meanwhile")).await
        }
        // After a side effect (Keychain / files) nothing can be called "unchanged": the journal
        // row stays pending and the recovery at the end of the apply classifies it (done /
        // dropped / needs_attention).
        Err(e) if e == CHANGED => {
            tx.rollback().await;
            Outcome::Skipped("changed_meanwhile")
        }
        // The SQLite part is rolled back as a whole; a Keychain / file side effect that already
        // happened is covered by the pending row (recovered at the end of the apply).
        Err(e) => {
            tx.rollback().await;
            Outcome::Failed(
                if op == Op::Delete {
                    "delete_failed"
                } else {
                    "item_failed"
                },
                e,
            )
        }
    };
    run_cleanup(env, db, ctx).await;
    outcome
}

/// Whether a failed item keeps its pending journal row: always after a Keychain / file side
/// effect may have happened (the recovery classifies it), and for any failure other than a
/// compare-and-swap mismatch found before any side effect.
pub(crate) fn keep_journal(changed_meanwhile: bool, side_started: bool) -> bool {
    side_started || !changed_meanwhile
}

/// Whether a deletion still only takes along what the user approved: the same links, or fewer
/// (e.g. a group the same sync already updated no longer lists it). Anything new is asked again.
pub(crate) fn impact_approved(now: &[Impact], approved: &[Impact]) -> bool {
    now.iter().all(|i| approved.contains(i))
}

/// Rename an item's local row from key `from` to `to` (same row id, so its Keychain secrets,
/// links and sessions stay). Only for [`crate::device_sync::items::RENAME_KINDS`] (SQLite only).
pub(crate) async fn rename_local(db: &Db, kind: &str, from: &str, to: &str) -> Result<(), String> {
    let (table, col) = match kind {
        "githubAccounts" => ("github_accounts", "label"),
        "gitlabAccounts" => ("gitlab_accounts", "label"),
        "awsAccounts" => ("aws_accounts", "label"),
        "azureAccounts" => ("azure_accounts", "label"),
        "cloudflareAccounts" => ("cloudflare_accounts", "label"),
        "googleAccounts" => ("google_accounts", "label"),
        "claudeAccounts" => ("claude_accounts", "label"),
        "codexAccounts" => ("codex_accounts", "label"),
        "mcpServers" => ("mcp_servers", "name"),
        "vpsServers" => ("servers", "label"),
        other => return Err(format!("{other} cannot be renamed by a sync")),
    };
    if backup::id_by(db, table, col, to).await?.is_some() {
        return Err(CHANGED.into());
    }
    let n = sqlx::query(&format!("UPDATE {table} SET {col} = ? WHERE {col} = ?"))
        .bind(to)
        .bind(from)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?
        .rows_affected();
    if n != 1 {
        return Err(CHANGED.into());
    }
    Ok(())
}

/// The entry an undo of a `side_only` row writes: the item's current SQLite fields with the
/// previous copy's file fields (skill files, rule content, AWS profile).
pub(crate) fn side_only_entry(current: &Value, previous: &Value) -> Value {
    let mut entry = current.clone();
    for k in ["files", "content", "profile_config"] {
        if let (Some(m), Some(v)) = (entry.as_object_mut(), previous.get(k)) {
            m.insert(k.to_string(), v.clone());
        }
    }
    entry
}

/// Delete a still-pending history row (`WHERE state = 'pending'`): whether it was.
async fn drop_pending_row(db: &Db, id: &str) -> Result<bool, String> {
    sqlx::query("DELETE FROM device_sync_history_items WHERE id = ? AND state = 'pending'")
        .bind(id)
        .execute(db)
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| e.to_string())
}

/// What recovery did with one pending row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recovered {
    /// Not pending any more (finalised meanwhile): untouched.
    NotPending,
    /// Nothing of the change happened: the row (and its kept secret) is gone.
    Dropped,
    /// Its Keychain / file side effect is exactly what the sync wrote: undoable.
    Done,
    /// Neither the expected nor the previous state: never undone automatically.
    NeedsAttention,
}

/// Recover one pending history row, inside its own `BEGIN IMMEDIATE` transaction with
/// conditional transitions (`WHERE id = ? AND state = 'pending'`):
/// - SQLite-only change: its data and its finalisation commit together, so a pending row means
///   nothing was applied → dropped (never inferred from the current state);
/// - Keychain / file side effect: the current side fingerprint must be exactly the expected one
///   (→ done) or the previous one (→ dropped); anything else → `needs_attention`.
pub(crate) async fn recover_row(
    env: &ApplyEnv<'_>,
    db: &Db,
    hmac: &[u8; 32],
    id: &str,
) -> Result<Recovered, String> {
    let tx = ItemTx::begin(env, db).await?;
    let r: Result<Recovered, String> = async {
        #[allow(clippy::type_complexity)]
        let row: Option<(String, String, String, Option<String>, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT state, kind, key, side_prev, side_expected, prev_sql, renamed_from FROM device_sync_history_items WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(tx.db())
        .await
        .map_err(|e| e.to_string())?;
        let Some((state, kind, key, side_prev, side_expected, prev_sql, renamed_from)) = row else {
            return Ok(Recovered::NotPending);
        };
        if state != "pending" {
            return Ok(Recovered::NotPending);
        }
        // A rename whose SQLite part rolled back leaves nothing under its new key.
        let rename_rolled_back = match (&renamed_from, kind_info(&kind)) {
            (Some(_), Some(info)) => current_item(env, tx.db(), info.kind, &key, hmac).await?.is_none(),
            _ => false,
        };
        let (to, after) = match (side_expected, kind_info(&kind)) {
            // A rename whose SQLite part rolled back: the copy is under its old key again. Nothing
            // happened if its side is as before; anything else is never guessed.
            (Some(_), Some(info)) if rename_rolled_back => {
                let old = renamed_from.as_deref().unwrap_or_default();
                let now = current_item(env, tx.db(), info.kind, old, hmac).await?;
                if side_fp(info.kind, now.as_ref()) == side_prev {
                    (Recovered::Dropped, None)
                } else {
                    (Recovered::NeedsAttention, None)
                }
            }
            (Some(expected), Some(info)) => {
                let now = current_item(env, tx.db(), info.kind, &key, hmac).await?;
                let fp = side_fp(info.kind, now.as_ref());
                // Undoable only while the SQLite part is still what it was before the item's
                // (rolled back) transaction: a user edit there since is never taken as the sync's.
                let sql_untouched = prev_sql.as_deref() == Some(sql_fp(info.kind, now.as_ref()).as_str());
                if fp.as_deref() == Some(expected.as_str()) && sql_untouched {
                    (Recovered::Done, now.map(|n| n.full))
                } else if fp == side_prev {
                    (Recovered::Dropped, None)
                } else {
                    (Recovered::NeedsAttention, None)
                }
            }
            _ => (Recovered::Dropped, None),
        };
        let q = match to {
            Recovered::Dropped => sqlx::query("DELETE FROM device_sync_history_items WHERE id = ? AND state = 'pending'").bind(id),
            // `side_only`: its undo puts back only the secret / files, never SQLite fields.
            Recovered::Done => sqlx::query(
                "UPDATE device_sync_history_items SET state = 'done', side_only = 1, after_hash = ? \
                 WHERE id = ? AND state = 'pending'",
            )
            .bind(after)
            .bind(id),
            _ => sqlx::query("UPDATE device_sync_history_items SET state = 'needs_attention' WHERE id = ? AND state = 'pending'")
                .bind(id),
        };
        let n = q.execute(tx.db()).await.map_err(|e| e.to_string())?.rows_affected();
        Ok(if n == 1 { to } else { Recovered::NotPending })
    }
    .await;
    match r {
        Ok(Recovered::NotPending) => {
            tx.rollback().await;
            Ok(Recovered::NotPending)
        }
        Ok(to) => tx.commit().await.map(|_| to),
        Err(e) => {
            tx.rollback().await;
            Err(e)
        }
    }
}

/// Recover every pending history row (`history`: only that entry's). The caller holds the device
/// sync guard, so no apply / undo runs meanwhile. Returns how many rows were pending.
pub(crate) async fn recover_pending(
    env: &ApplyEnv<'_>,
    db: &Db,
    hmac: &[u8; 32],
    history: Option<&str>,
    store: &UndoSecrets<'_>,
) -> Result<usize, String> {
    preload_secrets(env).await;
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT id, history_id, has_secret FROM device_sync_history_items \
         WHERE state = 'pending' AND (? IS NULL OR history_id = ?)",
    )
    .bind(history)
    .bind(history)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let n = rows.len();
    let mut entries: BTreeSet<String> = BTreeSet::new();
    for (id, hid, has_secret) in rows {
        if recover_row(env, db, hmac, &id).await? == Recovered::Dropped && has_secret != 0 {
            (store.forget)(std::slice::from_ref(&id));
        }
        entries.insert(hid);
    }
    // Only the entries touched here, once left without any item.
    for hid in entries {
        sqlx::query(
            "DELETE FROM device_sync_history WHERE id = ? AND NOT EXISTS \
             (SELECT 1 FROM device_sync_history_items i WHERE i.history_id = ?)",
        )
        .bind(&hid)
        .bind(&hid)
        .execute(db)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(n)
}

async fn drop_history_item(db: &Db, id: &str) -> Result<(), String> {
    sqlx::query("DELETE FROM device_sync_history_items WHERE id = ?")
        .bind(id)
        .execute(db)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Every list a sync or an undo may have changed.
fn emit_changed(app: &tauri::AppHandle, db: &Db) {
    crate::focus::emit_todos_changed(app);
    crate::item_links::emit_changed(app, Some(crate::item_links::ItemKind::Note));
    crate::slack_threads::emit_all_changed(app);
    crate::remote::live_lists::emit_appearance_changed(app);
    // Settings rows are written directly: re-apply Devdy Browser's.
    crate::browser::settings_imported();
    // Inbox API: apply any `inbox_api_enabled` change.
    crate::inbox_api::settings_imported(app.clone());
    // Radar: broadcast the new settings so open windows pick them up.
    let app_clone = app.clone();
    let db_clone = db.clone();
    tauri::async_runtime::spawn(async move {
        if let Ok(Some(raw)) = sqlx::query_scalar::<_, String>(
            "SELECT value FROM settings WHERE key = 'radar_settings'",
        )
        .fetch_optional(&db_clone)
        .await
        {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                let _ = app_clone.emit(crate::remote::radar::SETTINGS_CHANGED_EVENT, v);
            }
        }
    });
}

// ---- History -----------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub id: String,
    pub source_device_id: String,
    pub source_alias: String,
    pub at: String,
    pub summary: SyncCounts,
    pub items: u32,
    pub undone_at: Option<String>,
    /// Items an interrupted sync left in an unexpected state: not undone automatically; their
    /// previous copy stays in the history until it is pruned.
    pub attention: u32,
}

/// [`SyncCounts`] as stored (camelCase, older rows lack fields).
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SyncCountsIn {
    created: u32,
    updated: u32,
    unchanged: u32,
    deleted: u32,
    skipped: u32,
    kept: u32,
    resolved_a: u32,
    resolved_b: u32,
    partial: u32,
    failed: u32,
}

impl From<SyncCountsIn> for SyncCounts {
    fn from(c: SyncCountsIn) -> Self {
        SyncCounts {
            created: c.created,
            updated: c.updated,
            unchanged: c.unchanged,
            deleted: c.deleted,
            skipped: c.skipped,
            kept: c.kept,
            resolved_a: c.resolved_a,
            resolved_b: c.resolved_b,
            partial: c.partial,
            failed: c.failed,
        }
    }
}

pub(crate) async fn list_history(db: &Db) -> Result<Vec<HistoryEntry>, String> {
    #[allow(clippy::type_complexity)]
    let rows: Vec<(String, String, String, String, String, Option<String>, i64, i64)> = sqlx::query_as(
        "SELECT h.id, h.source_device_id, h.source_alias, h.at, h.summary, h.undone_at, \
                (SELECT COUNT(*) FROM device_sync_history_items i WHERE i.history_id = h.id), \
                (SELECT COUNT(*) FROM device_sync_history_items i WHERE i.history_id = h.id AND i.state = 'needs_attention') \
         FROM device_sync_history h ORDER BY h.at_ms DESC, h.id DESC",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .map(
            |(id, source_device_id, source_alias, at, summary, undone_at, items, attention)| {
                HistoryEntry {
                    id,
                    source_device_id,
                    source_alias,
                    at,
                    summary: serde_json::from_str::<SyncCountsIn>(&summary)
                        .map(Into::into)
                        .unwrap_or_default(),
                    items: items.max(0) as u32,
                    undone_at,
                    attention: attention.max(0) as u32,
                }
            },
        )
        .collect())
}

/// Drop history beyond the retention (3 days, 5 entries). The kept secrets of an entry go FIRST
/// (`forget`); its rows are deleted only once that worked (else it is retried next time), so a
/// failure never leaves secrets without rows. Then every kept secret (`kept`: the ids the store
/// holds) whose history item no longer exists is forgotten too.
pub(crate) async fn prune_history(
    db: &Db,
    now_ms: i64,
    kept: &[String],
    forget: &(dyn Fn(&[String]) -> Result<(), String> + Sync),
) -> Result<(), String> {
    let err = |e: sqlx::Error| e.to_string();
    let entries: Vec<(String, i64)> = sqlx::query_as("SELECT id, at_ms FROM device_sync_history")
        .fetch_all(db)
        .await
        .map_err(err)?;
    for id in entries_to_prune(&entries, now_ms) {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM device_sync_history_items WHERE history_id = ? AND has_secret = 1",
        )
        .bind(&id)
        .fetch_all(db)
        .await
        .map_err(err)?;
        if !ids.is_empty() {
            forget(&ids)?;
        }
        for sql in [
            "DELETE FROM device_sync_history_items WHERE history_id = ?",
            "DELETE FROM device_sync_history WHERE id = ?",
        ] {
            sqlx::query(sql).bind(&id).execute(db).await.map_err(err)?;
        }
    }
    // Reconcile: secrets kept for history items that no longer exist (an earlier crash).
    let mut orphans = Vec::new();
    for id in kept {
        let exists =
            sqlx::query_scalar::<_, i64>("SELECT 1 FROM device_sync_history_items WHERE id = ?")
                .bind(id)
                .fetch_optional(db)
                .await
                .map_err(err)?
                .is_some();
        if !exists {
            orphans.push(id.clone());
        }
    }
    if !orphans.is_empty() {
        forget(&orphans)?;
    }
    Ok(())
}

// ---- Undo --------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoReport {
    /// Put back exactly as it was before the sync (links included).
    pub restored: u32,
    /// Put back or removed, but not completely (see the warnings).
    pub partial: u32,
    /// Created by the sync, removed.
    pub removed: u32,
    /// Left alone (edited since, changed by a later sync, previous secret missing, failed).
    pub skipped: u32,
    pub warnings: Vec<SyncWarning>,
}

/// What an undo does with an item's secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SecretRestore {
    /// No secret before, none now: nothing to do.
    Nothing,
    /// Put this previous secret back.
    Restore(Value),
    /// There was none before: remove the one the sync added.
    Clear,
    /// There was one, but it is no longer kept: the item can't be put back.
    Missing,
}

pub(crate) fn secret_restore(
    had_secret: bool,
    kept: Option<&str>,
    has_secret_now: bool,
) -> SecretRestore {
    match (
        had_secret,
        kept.and_then(|k| serde_json::from_str::<Value>(k).ok()),
    ) {
        (true, Some(v)) => SecretRestore::Restore(v),
        (true, None) => SecretRestore::Missing,
        (false, _) if has_secret_now => SecretRestore::Clear,
        (false, _) => SecretRestore::Nothing,
    }
}

/// How one undone item ended.
enum Undone {
    Restored,
    Removed,
    /// Put back / removed, but not completely; the warnings say what is left.
    Partial(Vec<SyncWarning>),
    Skipped(&'static str, Option<String>),
}

/// Undo history entry `history_id`. `secret_of` gives the secret part kept for a history item.
/// Each item is undone in its own `BEGIN IMMEDIATE` transaction (see [`ItemTx`]): check it is
/// still exactly what the sync left, put the previous copy back (links included), read it back,
/// mark the base — nothing else can write in between.
pub(crate) async fn undo_sync(
    env: &ApplyEnv<'_>,
    db: &Db,
    history_id: &str,
    hmac: &[u8; 32],
    store: &UndoSecrets<'_>,
) -> Result<UndoReport, String> {
    preload_secrets(env).await;
    let err = |e: sqlx::Error| e.to_string();
    let head: Option<(String, i64, Option<String>)> = sqlx::query_as(
        "SELECT source_device_id, at_ms, undone_at FROM device_sync_history WHERE id = ?",
    )
    .bind(history_id)
    .fetch_optional(db)
    .await
    .map_err(err)?;
    let Some((source, at_ms, undone)) = head else {
        return Err("history_not_found".into());
    };
    if undone.is_some() {
        return Err("history_already_undone".into());
    }
    // An interrupted item of this sync (apply or an earlier undo) is classified first.
    recover_pending(env, db, hmac, Some(history_id), store).await?;
    recover_undo(env, db, hmac, Some(history_id)).await?;
    // Items a later (not undone) sync changed again: undoing them would lose that sync.
    let later: HashSet<ItemKey> = sqlx::query_as::<_, (String, String)>(
        "SELECT i.kind, i.key FROM device_sync_history_items i JOIN device_sync_history h ON h.id = i.history_id \
         WHERE h.undone_at IS NULL AND (h.at_ms > ? OR (h.at_ms = ? AND h.id > ?))",
    )
    .bind(at_ms)
    .bind(at_ms)
    .bind(history_id)
    .fetch_all(db)
    .await
    .map_err(err)?
    .into_iter()
    .collect();
    #[allow(clippy::type_complexity)]
    let rows: Vec<(String, String, String, String, Option<String>, i64, Option<String>, Option<String>, Option<String>, String, i64, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT id, kind, key, label, previous, has_secret, after_hash, prev_hash, links, state, side_only, side_prev, undo_state, \
                    undo_prev_sql, undo_side_expected, renamed_from \
             FROM device_sync_history_items WHERE history_id = ? ORDER BY seq DESC",
        )
        .bind(history_id)
        .fetch_all(db)
        .await
        .map_err(err)?;
    let mut report = UndoReport::default();
    // The sync replaced the secret notes vault header with the source's newer one (its password):
    // that is not undone (notes sealed under it need it), and the report says so.
    let summary: Option<String> =
        sqlx::query_scalar("SELECT summary FROM device_sync_history WHERE id = ?")
            .bind(history_id)
            .fetch_optional(db)
            .await
            .map_err(err)?;
    if summary
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|v| v["vault_replaced"] == json!(true))
    {
        report
            .warnings
            .push(SyncWarning::new("vault_password_not_undone", &[]));
    }
    let mut ctx = WriteCtx::default();
    // Undo stamps versions with its own suffix.
    let mut clock = seeded_clock(db, "undo").await;
    for (
        item_id,
        kind,
        key,
        label,
        previous,
        has_secret,
        after_full,
        prev_hash,
        links,
        state,
        side_only,
        side_prev,
        undo_state,
        undo_prev_sql,
        undo_side_expected,
        renamed_from,
    ) in rows
    {
        let Some(info) = kind_info(&kind) else {
            continue;
        };
        let kind = info.kind;
        // Already undone by an earlier, interrupted run: nothing to do again.
        if undo_state.as_deref() == Some("done") {
            continue;
        }
        let outcome = if state != "done" || undo_state.as_deref() == Some("needs_attention") {
            // Interrupted with an unexpected side-effect state: never undone automatically.
            Undone::Skipped("undo_needs_attention", None)
        } else if later.contains(&ikey(kind, &key)) {
            Undone::Skipped("undo_later_sync", None)
        } else {
            let row = UndoRow {
                item_id: &item_id,
                kind,
                key: &key,
                previous: previous.as_deref(),
                had_secret: has_secret != 0,
                after_full: after_full.as_deref(),
                prev_hash: prev_hash.as_deref(),
                links: links.as_deref(),
                side_only: side_only != 0,
                side_prev: side_prev.as_deref(),
                side_restored: undo_state.as_deref() == Some("side_restored"),
                undo_prev_sql: undo_prev_sql.as_deref(),
                undo_side_expected: undo_side_expected.as_deref(),
                renamed_from: renamed_from.as_deref(),
            };
            let version = clock.next(now_ms());
            undo_item(env, db, &row, &source, &version, hmac, store, &mut ctx).await
        };
        // A deliberate skip is final for this run (an item left pending / unprocessed is not).
        if let Undone::Skipped(code, _) = &outcome {
            if !matches!(
                *code,
                "item_failed" | UNDO_INTERRUPTED | "undo_needs_attention"
            ) {
                set_undo_state(db, &item_id, None, "skipped").await?;
            }
        }
        match outcome {
            Undone::Restored => report.restored += 1,
            Undone::Removed => report.removed += 1,
            Undone::Partial(warnings) => {
                report.partial += 1;
                report
                    .warnings
                    .push(warn("undo_partial", kind, &label, None));
                report.warnings.extend(warnings.into_iter().map(|mut w| {
                    w.params.insert("name".into(), label.clone());
                    w
                }));
            }
            Undone::Skipped(code, e) => {
                report.skipped += 1;
                report.warnings.push(warn(code, kind, &label, e.as_deref()));
            }
        }
    }
    // An item whose undo was interrupted after a Keychain / file change is classified now.
    recover_undo(env, db, hmac, Some(history_id)).await?;
    // Undone only once every item is finalised; otherwise it can be run again to complete it.
    let open: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM device_sync_history_items WHERE history_id = ? \
         AND (undo_state IS NULL OR undo_state IN ('pending', 'side_restored', 'needs_attention'))",
    )
    .bind(history_id)
    .fetch_one(db)
    .await
    .map_err(err)?;
    if open == 0 {
        sqlx::query(
            "UPDATE device_sync_history SET undone_at = ? WHERE id = ? AND undone_at IS NULL",
        )
        .bind(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .bind(history_id)
        .execute(db)
        .await
        .map_err(err)?;
    } else {
        report.warnings.push(SyncWarning::new(
            "undo_incomplete",
            &[("n", &open.to_string())],
        ));
    }
    report.warnings.extend(ctx.warnings);
    if let Some(app) = env.app {
        emit_changed(app, db);
    }
    Ok(report)
}

/// An undo item that failed after a Keychain / file change: left `pending` for [`recover_undo`].
const UNDO_INTERRUPTED: &str = "undo_interrupted";

/// Set an item's undo state (`from`: only if it currently is that; `None`: any not-done state).
async fn set_undo_state(db: &Db, id: &str, from: Option<&str>, to: &str) -> Result<bool, String> {
    let q = match from {
        Some(f) => sqlx::query("UPDATE device_sync_history_items SET undo_state = ? WHERE id = ? AND undo_state = ?")
            .bind(to)
            .bind(id)
            .bind(f),
        None => sqlx::query(
            "UPDATE device_sync_history_items SET undo_state = ? WHERE id = ? AND (undo_state IS NULL OR undo_state = 'skipped')",
        )
        .bind(to)
        .bind(id),
    };
    q.execute(db)
        .await
        .map(|r| r.rows_affected() == 1)
        .map_err(|e| e.to_string())
}

/// Classify undo items left `pending` (crash, failure after a Keychain / file change), each in
/// its own `BEGIN IMMEDIATE` transaction with conditional transitions: a SQLite-only item, or
/// one whose Keychain / file part is still exactly as before, had nothing applied → back to
/// "not undone" (the undo can be run again); anything else → `needs_attention`.
pub(crate) async fn recover_undo(
    env: &ApplyEnv<'_>,
    db: &Db,
    hmac: &[u8; 32],
    history: Option<&str>,
) -> Result<usize, String> {
    preload_secrets(env).await;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM device_sync_history_items WHERE undo_state = 'pending' AND (? IS NULL OR history_id = ?)",
    )
    .bind(history)
    .bind(history)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    for id in &ids {
        let tx = ItemTx::begin(env, db).await?;
        let r: Result<bool, String> = async {
            #[allow(clippy::type_complexity)]
            let row: Option<(String, String, Option<String>, Option<String>, Option<String>, i64)> = sqlx::query_as(
                "SELECT kind, key, undo_side_prev, undo_side_expected, undo_prev_sql, undo_side_restored \
                 FROM device_sync_history_items WHERE id = ? AND undo_state = 'pending'",
            )
            .bind(id)
            .fetch_optional(tx.db())
            .await
            .map_err(|e| e.to_string())?;
            let Some((kind, key, side_prev, side_expected, prev_sql, side_done)) = row else { return Ok(false) };
            let to: Option<&str> = match (side_expected, kind_info(&kind)) {
                (Some(expected), Some(info)) => {
                    let now = current_item(env, tx.db(), info.kind, &key, hmac).await?;
                    let fp = side_fp(info.kind, now.as_ref());
                    let sql_before = prev_sql.as_deref() == Some(sql_fp(info.kind, now.as_ref()).as_str());
                    if fp.as_deref() == Some(expected.as_str()) && sql_before {
                        // The side is back as the undo wants it, the SQLite part rolled back:
                        // the next undo completes the SQLite part only.
                        Some("side_restored")
                    } else if fp == side_prev && side_done == 0 {
                        // Nothing of the undo happened: retryable from scratch.
                        None
                    } else {
                        Some("needs_attention")
                    }
                }
                // SQLite only: its change and its finalisation commit together → nothing happened.
                _ if side_done == 0 => None,
                _ => Some("needs_attention"),
            };
            let flag = (to == Some("side_restored")) as i64;
            let n = sqlx::query(
                "UPDATE device_sync_history_items SET undo_state = ?, undo_side_restored = MAX(undo_side_restored, ?) \
                 WHERE id = ? AND undo_state = 'pending'",
            )
                .bind(to)
                .bind(flag)
                .bind(id)
                .execute(tx.db())
                .await
                .map_err(|e| e.to_string())?
                .rows_affected();
            Ok(n == 1)
        }
        .await;
        match r {
            Ok(true) => tx.commit().await?,
            Ok(false) => tx.rollback().await,
            Err(e) => {
                tx.rollback().await;
                return Err(e);
            }
        }
    }
    Ok(ids.len())
}

struct UndoRow<'a> {
    item_id: &'a str,
    kind: &'static str,
    key: &'a str,
    previous: Option<&'a str>,
    had_secret: bool,
    after_full: Option<&'a str>,
    prev_hash: Option<&'a str>,
    links: Option<&'a str>,
    /// Recovered from an interrupted item whose SQLite part rolled back: only the secret /
    /// files are put back.
    side_only: bool,
    side_prev: Option<&'a str>,
    /// An earlier undo put its Keychain / file part back, its SQLite part rolled back: this
    /// run completes the SQLite part (the side is already as the undo wants it).
    side_restored: bool,
    undo_prev_sql: Option<&'a str>,
    undo_side_expected: Option<&'a str>,
    /// The sync renamed the item from this key (to `key`): the undo renames it back.
    renamed_from: Option<&'a str>,
}

/// What an undo puts back for one item, decided at its check (no side effect yet).
struct UndoTarget {
    /// `None`: the sync created it → removed.
    entry: Option<Value>,
    secret: Option<Value>,
    action: SecretRestore,
}

/// Undo one item in two transactions, like the apply:
/// 1. check it is exactly what the sync left, decide what goes back, record the item's undo
///    `pending` with the Keychain / file fingerprints before and expected after — committed
///    before anything changes;
/// 2. check again, put it back (secrets by compare-and-swap, links), read it back, set the undo
///    `done` and the base — committed together.
#[allow(clippy::too_many_arguments)]
async fn undo_item(
    env: &ApplyEnv<'_>,
    db: &Db,
    row: &UndoRow<'_>,
    source: &str,
    version: &str,
    hmac: &[u8; 32],
    store: &UndoSecrets<'_>,
    ctx: &mut WriteCtx,
) -> Undone {
    let (kind, key) = (row.kind, row.key);

    // ---- 1. Check + decide + pending journal
    let tx = match ItemTx::begin(env, db).await {
        Ok(t) => t,
        Err(e) => return Undone::Skipped("item_failed", Some(e)),
    };
    let decided: Result<Result<(Option<Item>, UndoTarget), Undone>, String> = async {
        // Only an item still exactly as the sync left it (whole entry + secret) — or, completing
        // an interrupted undo, with its side as that undo put it back and its SQLite part as it
        // was before it.
        let cur = current_item(env, tx.db(), kind, key, hmac).await?;
        let fresh = if row.side_restored {
            side_fp(kind, cur.as_ref()).as_deref() == row.undo_side_expected
                && Some(sql_fp(kind, cur.as_ref()).as_str()) == row.undo_prev_sql
        } else {
            cur.as_ref().map(|c| c.full.as_str()) == row.after_full
        };
        if !fresh {
            return Ok(Err(Undone::Skipped("undo_edited_since", None)));
        }
        // Renaming back needs the old name free.
        if let Some(old) = row.renamed_from {
            if current_item(env, tx.db(), kind, old, hmac).await?.is_some() {
                return Ok(Err(Undone::Skipped("undo_edited_since", None)));
            }
        }
        let target = match row.previous.map(serde_json::from_str::<Value>) {
            None => {
                if !impact_of(tx.db(), kind, key).await?.is_empty() {
                    return Ok(Err(Undone::Skipped("undo_has_links", None)));
                }
                UndoTarget { entry: None, secret: None, action: SecretRestore::Nothing }
            }
            Some(Err(e)) => return Err(e.to_string()),
            Some(Ok(entry)) => {
                let kept = if row.had_secret { (store.get)(row.item_id) } else { None };
                let has_now = cur.as_ref().is_some_and(|c| c.secret.is_some());
                let action = secret_restore(row.had_secret, kept.as_deref(), has_now);
                let secret = match &action {
                    SecretRestore::Missing => return Ok(Err(Undone::Skipped("undo_secret_missing", None))),
                    SecretRestore::Restore(v) => Some(v.clone()),
                    _ => None,
                };
                // A sealed note was kept whole as its secret part.
                let mut entry = if kind == "secretNotes" { secret.clone().unwrap_or(Value::Null) } else { entry };
                // Side effect only: the SQLite fields stay as they are now, the files come back.
                if row.side_only && kind != "secretNotes" {
                    entry = side_only_entry(&cur.as_ref().map(|c| c.entry.clone()).unwrap_or(Value::Null), &entry);
                }
                UndoTarget { entry: Some(entry), secret, action }
            }
        };
        let side_prev = side_fp(kind, cur.as_ref());
        let side_after = match &target.entry {
            None => side_fp(kind, None),
            Some(e) => side_fp_of(kind, e, target.secret.as_ref(), hmac),
        };
        let side_expected = side_after.filter(|a| Some(a) != side_prev.as_ref());
        let n = if row.side_restored {
            // Keep what the first attempt recorded (side before / expected, SQLite before).
            sqlx::query("UPDATE device_sync_history_items SET undo_state = 'pending' WHERE id = ? AND undo_state = 'side_restored'")
                .bind(row.item_id)
                .execute(tx.db())
                .await
        } else {
            sqlx::query(
                "UPDATE device_sync_history_items SET undo_state = 'pending', undo_side_prev = ?, undo_side_expected = ?, \
                 undo_prev_sql = ?, undo_side_restored = 0 \
                 WHERE id = ? AND (undo_state IS NULL OR undo_state = 'skipped')",
            )
            .bind(&side_prev)
            .bind(&side_expected)
            .bind(sql_fp(kind, cur.as_ref()))
            .bind(row.item_id)
            .execute(tx.db())
            .await
        }
        .map_err(|e| e.to_string())?
        .rows_affected();
        if n != 1 {
            return Err("undo journal row not found".into());
        }
        Ok(Ok((cur, target)))
    }
    .await;
    let (cur, target) = match decided {
        Ok(Ok(d)) => match tx.commit().await {
            Ok(()) => d,
            Err(e) => return Undone::Skipped("item_failed", Some(e)),
        },
        Ok(Err(skip)) => {
            tx.rollback().await;
            // Completing an interrupted undo, the item changed since: its side is back but the
            // rest can't be finished safely any more → needs attention (never "skipped").
            if row.side_restored && matches!(skip, Undone::Skipped("undo_edited_since", _)) {
                let _ =
                    set_undo_state(db, row.item_id, Some("side_restored"), "needs_attention").await;
                return Undone::Skipped("undo_needs_attention", None);
            }
            return skip;
        }
        Err(e) => {
            tx.rollback().await;
            return Undone::Skipped("item_failed", Some(e));
        }
    };

    // ---- 2. Put it back + read back + finalise, atomically for everything in SQLite
    // Nothing changed in this run: the journal leaves `pending` — back to `side_restored` when
    // an earlier run already put the side back (still to complete), else `skipped`.
    let released = if row.side_restored {
        "side_restored"
    } else {
        "skipped"
    };
    let release = |code: &'static str| async move {
        let _ = set_undo_state(db, row.item_id, Some("pending"), released).await;
        Undone::Skipped(code, None)
    };
    between_undo_steps();
    let tx = match ItemTx::begin(env, db).await {
        Ok(t) => t,
        Err(e) => {
            let _ = set_undo_state(db, row.item_id, Some("pending"), released).await;
            return Undone::Skipped("item_failed", Some(e));
        }
    };
    match current_item(env, tx.db(), kind, key, hmac).await {
        Ok(now) if now.as_ref().map(|n| &n.full) == cur.as_ref().map(|c| &c.full) => {}
        _ => {
            tx.rollback().await;
            return release("undo_edited_since").await;
        }
    }
    after_check();
    ctx.start_item();
    let r: Result<Undone, String> = async {
        let section = |code: &str, detail: Option<&str>| warn(code, kind, "", detail);
        let mut left: Vec<SyncWarning> = Vec::new();
        let outcome = match &target.entry {
            None => {
                // An AWS profile the sync appended to ~/.aws/config is not removed from there.
                let profile_left = kind == "awsAccounts"
                    && cur.as_ref().is_some_and(|c| !c.entry["profile_config"].is_null());
                delete_item(env, tx.db(), kind, key, cur.as_ref(), ctx).await?;
                if profile_left {
                    left.push(section("undo_aws_profile_left", None));
                    Undone::Partial(left)
                } else {
                    Undone::Removed
                }
            }
            Some(entry) => {
                // A rename: back under its old key first (same row), then its previous fields.
                let key = match row.renamed_from {
                    Some(old) => {
                        rename_local(tx.db(), kind, key, old).await?;
                        old
                    }
                    None => key,
                };
                // Secrets by compare-and-swap against the copy just checked; `Clear` (none before)
                // removes the one the sync added where this machine can (not AWS keys in ~/.aws).
                write_item(env, tx.db(), kind, key, entry, target.secret.as_ref(), cur.as_ref(), true, ctx).await?;
                if target.action == SecretRestore::Clear && (slot_of(kind).is_none() || !env.secrets) {
                    left.push(section("undo_secret_left", None));
                }
                if let Some(l) = row.links.and_then(|l| serde_json::from_str::<Value>(l).ok()) {
                    let restored = restore_links(tx.db(), kind, key, &l).await?;
                    for (code, detail) in restored.problems {
                        left.push(section(code, Some(&detail)));
                    }
                }
                let after = current_item(env, tx.db(), kind, key, hmac).await?;
                // Restored only when the item reads back exactly as before (side effect only:
                // its secret / files) AND everything it took along is back.
                let exact = if row.side_only {
                    side_fp(kind, after.as_ref()).as_deref() == row.side_prev
                } else {
                    after.as_ref().map(|a| a.hash.as_str()) == row.prev_hash
                };
                if !exact && left.is_empty() {
                    left.push(section("undo_not_exact", None));
                }
                if left.is_empty() {
                    Undone::Restored
                } else {
                    Undone::Partial(left)
                }
            }
        };
        // The next sync sees the item as kept here: a source change is asked, never taken.
        let after = current_item(env, tx.db(), kind, key, hmac).await?;
        sqlx::query(
            "UPDATE device_sync_base SET local_hash = ?, diverged = 1, version = ? \
             WHERE source_device_id = ? AND kind = ? AND key = ?",
        )
        .bind(after.as_ref().map(|a| a.hash.clone()))
        .bind(version)
        .bind(source)
        .bind(kind)
        .bind(key)
        .execute(tx.db())
        .await
        .map_err(|e| e.to_string())?;
        // Finalised with the change itself.
        let n = sqlx::query("UPDATE device_sync_history_items SET undo_state = 'done' WHERE id = ? AND undo_state = 'pending'")
            .bind(row.item_id)
            .execute(tx.db())
            .await
            .map_err(|e| e.to_string())?
            .rows_affected();
        if n != 1 {
            return Err("undo journal row no longer pending".into());
        }
        Ok(outcome)
    }
    .await;
    let side_started = ctx.side_started;
    let outcome = match r {
        Ok(outcome) => match tx.commit().await {
            Ok(()) => outcome,
            // Rolled back: the pending journal is classified by `recover_undo`.
            Err(e) => Undone::Skipped(UNDO_INTERRUPTED, Some(e)),
        },
        // A compare-and-swap found it changed before any side effect: nothing happened.
        Err(e) if e == CHANGED && !keep_journal(true, side_started) => {
            tx.rollback().await;
            release("undo_edited_since").await
        }
        // After a possible Keychain / file change: the journal stays pending (classified next).
        Err(e) => {
            tx.rollback().await;
            Undone::Skipped(
                UNDO_INTERRUPTED,
                Some(if e == CHANGED {
                    "changed meanwhile".into()
                } else {
                    e
                }),
            )
        }
    };
    // Key files / config dirs replaced or removed by the undo, once its transaction ended.
    run_cleanup(env, db, ctx).await;
    outcome
}
