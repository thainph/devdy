//! Implementation of the `session_*` control tools. Each tool reaches into the
//! app's managed state (`Db`, `RunRegistry`) via the `AppHandle` and reuses the
//! same core the desktop UI / Remote Control use (`start_run_inner`,
//! `send_user_message_inner`, `cancel_run_inner`, `resume_run`).

use serde_json::{json, Value};
use sqlx::Row;
use std::path::Path;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

use super::mcp_http::HttpState;
use crate::commands::runs::{start_run_inner, StartRunPayload};
use crate::db::Db;
use crate::runs::RunRegistry;

const DEFAULT_WAIT_MS: u64 = 120_000;
const MAX_WAIT_MS: u64 = 600_000;
/// How long a permission request must stay unanswered before a worker is
/// reported as `awaiting_permission`.
const AWAITING_PERMISSION_MIN_MS: u64 = 10_000;

/// Format an elapsed duration in ms as a short, human-readable string the model
/// can quote verbatim (e.g. "58s", "1m 3s", "10m 0s"). Giving the model a ready
/// string stops it inventing a wait time from the `timeout_ms` ceiling it passed
/// in — the single most common "waited 10 minutes" misreport.
pub(crate) fn format_waited(ms: u64) -> String {
    let total_secs = ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins == 0 {
        format!("{secs}s")
    } else {
        format!("{mins}m {secs}s")
    }
}

/// The approvals a worker's sidecar is blocked on, oldest first, or `None` when
/// it isn't waiting on any. A worker stuck here makes no progress until a human
/// answers in the desktop permission drawer, so the conductor should surface it
/// to the user rather than treat the worker as merely slow.
pub(crate) fn awaiting_permission(worker_id: &str) -> Option<Value> {
    let pending = crate::runs::permission::pending_for(worker_id);
    let oldest = pending.first()?;
    let waited_ms = chrono::Utc::now()
        .signed_duration_since(oldest.requested_at)
        .num_milliseconds()
        .max(0) as u64;
    // Standing allow-list answers land within milliseconds; only a request that
    // has sat unanswered for a while means a human is actually needed.
    if waited_ms < AWAITING_PERMISSION_MIN_MS {
        return None;
    }
    Some(json!({
        "count": pending.len(),
        "tools": pending.iter().map(|p| p.event.tool_name.clone()).collect::<Vec<_>>(),
        "since": oldest.requested_at.to_rfc3339(),
        "waited_human": format_waited(waited_ms),
        "note": "Blocked on a permission prompt in the desktop app; it will not progress until the user answers it. Tell the user instead of waiting or cancelling.",
    }))
}

/// Attach `awaiting_permission` to a worker status object when it applies.
fn with_awaiting_permission(mut entry: Value, worker_id: &str) -> Value {
    if let (Some(obj), Some(info)) = (entry.as_object_mut(), awaiting_permission(worker_id)) {
        obj.insert("awaiting_permission".to_string(), info);
    }
    entry
}

/// Route a tool name to its handler. `Ok` payloads are surfaced to the model as
/// JSON; `Err(String)` becomes an MCP `isError` tool result.
pub async fn dispatch(
    state: &HttpState,
    conductor_run_id: &str,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    match name {
        "session_spawn" => session_spawn(state, conductor_run_id, args).await,
        "session_list" => session_list(state, conductor_run_id).await,
        "session_poll" => session_poll(state, conductor_run_id, args).await,
        "session_wait" => session_wait(state, conductor_run_id, args).await,
        "session_read" => session_read(state, conductor_run_id, args).await,
        "session_send" => session_send(state, conductor_run_id, args).await,
        "session_cancel" => session_cancel(state, conductor_run_id, args).await,
        "session_models" => session_models(state).await,
        "session_update" => session_update(state, conductor_run_id, args).await,
        other => Err(format!("unknown tool: {}", other)),
    }
}

/// A project by id, else by name (case-insensitive). A name two projects share
/// is refused: guessing could run a worker in the wrong project.
async fn resolve_project(db: &Db, key: &str) -> Result<String, String> {
    let by_id = sqlx::query_scalar::<_, String>("SELECT id FROM projects WHERE id = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(id) = by_id {
        return Ok(id);
    }
    let ids =
        sqlx::query_scalar::<_, String>("SELECT id FROM projects WHERE lower(name) = lower(?)")
            .bind(key)
            .fetch_all(db)
            .await
            .map_err(|e| e.to_string())?;
    match ids.as_slice() {
        [id] => Ok(id.clone()),
        // A repo (`owner/repo` or its GitHub URL) means the project tracking it:
        // conductors often name the repo they work on rather than its project.
        [] => match repo_ref(key) {
            Some((owner, repo)) => tracking_repo(db, &owner, &repo)
                .await
                .map(|(_, project_id)| project_id)
                .map_err(|_| format!("unknown project `{key}`: no project tracks that repo — use projects_list for ids/names")),
            None => Err(format!("unknown project `{key}` — use projects_list for ids/names")),
        },
        _ => Err(format!("ambiguous project `{key}`: {} projects share that name — pass the project id", ids.len())),
    }
}

/// A session linked to an open todo that has since moved to another project (or
/// lost its project) must not go on: it would keep working on that todo in the
/// old project's checkout. Sessions of done todos can still be reopened.
pub(crate) async fn ensure_worker_in_todo_project(db: &Db, run_id: &str) -> Result<(), String> {
    let moved: Option<String> = sqlx::query_scalar(
        "SELECT t.id FROM runs r
         JOIN todo_runs ir ON ir.run_id = r.id AND ir.source = 'created_from_item'
         JOIN todos t ON t.id = ir.todo_id
         WHERE r.id = ? AND t.done = 0 AND t.project_id IS NOT r.project_id
         LIMIT 1",
    )
    .bind(run_id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;
    match moved {
        Some(todo_id) => Err(format!(
            "wrong_project: todo `{todo_id}` moved to another project — this worker can't go on with it here"
        )),
        None => Ok(()),
    }
}

/// The project a worker runs in: a todo pins it to the todo's project (a
/// different explicit `project` is refused), then the explicit project, then
/// the conductor's.
pub(crate) fn worker_project(
    conductor_project: &str,
    todo: Option<(&str, Option<&str>)>,
    explicit: Option<&str>,
) -> Result<String, String> {
    match (todo.and_then(|(_, p)| p), explicit) {
        (Some(tp), Some(p)) if tp != p => Err(format!(
            "wrong_project: the todo belongs to project `{tp}`, not `{p}` — omit `project` to run it in the todo's project"
        )),
        (Some(tp), _) => Ok(tp.to_string()),
        (None, Some(p)) => Ok(p.to_string()),
        (None, None) => Ok(conductor_project.to_string()),
    }
}

/// A PR given to `session_spawn`: `https://github.com/o/r/pull/12`, `o/r#12`
/// or `o/r/pull/12` → (owner, repo, number).
pub(crate) fn parse_pr_ref(s: &str) -> Option<(String, String, u64)> {
    let s = s.trim();
    let (repo_part, num) = match s.find("github.com/") {
        Some(i) => path_pr_ref(&s[i + "github.com/".len()..])?,
        None => match s.split_once('#') {
            Some((r, n)) if n.chars().all(|c| c.is_ascii_digit()) => (r.to_string(), n),
            Some(_) => return None,
            None => path_pr_ref(s)?,
        },
    };
    let digits: String = num.chars().take_while(|c| c.is_ascii_digit()).collect();
    let number = digits.parse::<u64>().ok().filter(|n| *n > 0)?;
    let (owner, repo) = repo_part.split_once('/')?;
    let valid =
        |p: &str| !p.is_empty() && !p.contains(['/', '#']) && !p.contains(char::is_whitespace);
    (valid(owner) && valid(repo)).then(|| (owner.to_string(), repo.to_string(), number))
}

/// A GitHub repo named as `owner/repo` or `https://github.com/owner/repo`
/// → (owner, repo).
fn repo_ref(s: &str) -> Option<(String, String)> {
    let s = s.trim();
    let s = s
        .find("github.com/")
        .map_or(s, |i| &s[i + "github.com/".len()..]);
    let s = s.trim_end_matches('/').trim_end_matches(".git");
    let (owner, repo) = s.split_once('/')?;
    let valid =
        |p: &str| !p.is_empty() && !p.contains(['/', '#']) && !p.contains(char::is_whitespace);
    (valid(owner) && valid(repo)).then(|| (owner.to_string(), repo.to_string()))
}

fn path_pr_ref(path: &str) -> Option<(String, &str)> {
    let parts: Vec<&str> = path.splitn(4, '/').collect();
    match parts.as_slice() {
        [owner, repo, "pull" | "pulls", num] => Some((format!("{owner}/{repo}"), *num)),
        _ => None,
    }
}

/// Which inbox a worker's GitHub item comes from, so that inbox shows the
/// worker as the item's session.
#[derive(Clone, Copy, PartialEq)]
enum ItemSource {
    /// PR Inbox: the worker is the PR's review (`review_pr` run).
    PrInbox,
    /// GitHub Mentions: the worker is the mention's "Check with AI" session.
    Mention,
}

/// The issue / PR a worker works on, mapped to the project tracking its repo.
struct ItemTarget {
    source: ItemSource,
    /// PR Inbox: `owner/repo#n` lowercased (its `pr_key`); Mentions: the mention key.
    key: String,
    /// `owner/repo#n`, for messages.
    label: String,
    project_id: String,
    repo_id: String,
    number: u64,
    is_pr: bool,
    /// The account asked to review / tagged, else the project's default.
    account_id: Option<String>,
    title: String,
    mention: Option<crate::github_mentions::MentionItem>,
}

/// The first tracked repo row (oldest) wins, the rule both inboxes use.
async fn tracking_repo(db: &Db, owner: &str, repo: &str) -> Result<(String, String), String> {
    let row = sqlx::query(
        "SELECT id, project_id FROM repos
         WHERE lower(github_owner) = ? AND lower(github_repo) = ?
         ORDER BY created_at ASC LIMIT 1",
    )
    .bind(owner.to_lowercase())
    .bind(repo.to_lowercase())
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| format!("not_mapped: {owner}/{repo} is not tracked by any Devdy project — add it with repos_add first"))?;
    Ok((row.get("id"), row.get("project_id")))
}

async fn resolve_pr(db: &Db, raw: &str) -> Result<ItemTarget, String> {
    let (owner, repo, number) = parse_pr_ref(raw)
        .ok_or_else(|| "`pr` must be a GitHub PR URL or owner/repo#number".to_string())?;
    let key = format!(
        "{}/{}#{}",
        owner.to_lowercase(),
        repo.to_lowercase(),
        number
    );
    let (repo_id, project_id) = tracking_repo(db, &owner, &repo).await?;
    let cached = crate::pr_inbox::cached_item(&key);
    Ok(ItemTarget {
        source: ItemSource::PrInbox,
        label: key.clone(),
        key,
        project_id,
        repo_id,
        number,
        is_pr: true,
        account_id: cached.as_ref().map(|i| i.account_id.clone()),
        title: cached
            .as_ref()
            .map(crate::remote::pr::review_title)
            .unwrap_or_else(|| format!("PR #{number}")),
        mention: None,
    })
}

/// A mention by its key (from mentions_list), or by `owner/repo#n` when exactly
/// one listed mention is on that issue / PR.
pub(crate) fn find_mention<'a>(
    items: &'a [crate::github_mentions::MentionItem],
    raw: &str,
) -> Result<&'a crate::github_mentions::MentionItem, String> {
    if let Some(m) = items.iter().find(|m| m.key == raw) {
        return Ok(m);
    }
    let want = raw.trim_start_matches('#').to_lowercase();
    let hits: Vec<_> = items
        .iter()
        .filter(|m| {
            m.number
                .is_some_and(|n| format!("{}/{}#{}", m.owner, m.repo, n).to_lowercase() == want)
        })
        .collect();
    match hits.as_slice() {
        [m] => Ok(m),
        [] => Err(format!(
            "unknown mention `{raw}` — pass a key from mentions_list"
        )),
        _ => Err(format!(
            "ambiguous mention `{raw}`: several accounts were tagged there — pass its key"
        )),
    }
}

async fn resolve_mention(db: &Db, raw: &str) -> Result<ItemTarget, String> {
    let items = crate::github_mentions::cached_items();
    let m = find_mention(&items, raw)?.clone();
    let number = m.number.ok_or_else(|| {
        format!(
            "mention `{}` is on a {}: only issues and PRs can get a session",
            m.key, m.kind
        )
    })?;
    let label = format!("{}/{}#{}", m.owner, m.repo, number);
    // The inbox's mapping, else look it up (it may predate a repo just added).
    let (repo_id, project_id) = match (&m.repo_id, &m.project_id) {
        (Some(r), Some(p)) => (r.clone(), p.clone()),
        _ => tracking_repo(db, &m.owner, &m.repo).await?,
    };
    Ok(ItemTarget {
        source: ItemSource::Mention,
        key: m.key.clone(),
        label,
        project_id,
        repo_id,
        number,
        is_pr: m.kind == "PullRequest",
        account_id: Some(m.account_id.clone()),
        title: crate::github_mentions::check_title(&m),
        mention: Some(m),
    })
}

/// The distinct GitHub PR refs in `text` — links (`https://github.com/o/r/pull/n`)
/// and short refs (`o/r#n`) — as lowercased `o/r#n` keys. A short ref may be an
/// issue too: callers keep only the keys they know are PRs.
pub(crate) fn pr_refs_in(text: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let tokens = text.split(|c: char| c.is_whitespace() || "()<>[]\"'`,;*".contains(c));
    for token in tokens {
        let token = token.trim_end_matches(['.', ':', '!', '?']);
        let parsed = match token.find("github.com/") {
            Some(i) => parse_pr_ref(&token[i..]),
            None if token.contains('#') => parse_pr_ref(token),
            None => None,
        };
        if let Some((o, r, n)) = parsed {
            let key = format!("{}/{}#{}", o.to_lowercase(), r.to_lowercase(), n);
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// A plain worker whose prompt names exactly one PR of the PR Inbox is that
/// PR's review, as if it had been spawned with `pr`: a conductor that forgot
/// `pr` still links it. Refs not in the inbox (the PR's issue, merged PRs) are
/// ignored; a prompt naming several inbox PRs, or anything else that doesn't
/// fit cleanly (other project, already under review), leaves the worker a
/// plain session.
async fn inferred_pr(db: &Db, prompt: Option<&str>, explicit: Option<&str>) -> Option<ItemTarget> {
    let in_inbox: Vec<String> = pr_refs_in(prompt?)
        .into_iter()
        .filter(|k| crate::pr_inbox::cached_item(k).is_some())
        .collect();
    let [key] = in_inbox.try_into().ok()?;
    let item = resolve_pr(db, &key).await.ok()?;
    if explicit.is_some_and(|p| p != item.project_id) {
        return None;
    }
    ensure_item_not_busy(db, &item, "").await.ok()?;
    Some(item)
}

/// An item already being worked on must not get a second session alongside.
/// Checked under the worker start guard, so parallel spawns see each other.
async fn ensure_item_not_busy(db: &Db, item: &ItemTarget, own_run_id: &str) -> Result<(), String> {
    let running: Option<String> = match item.source {
        ItemSource::PrInbox => sqlx::query_scalar(
            "SELECT id FROM runs
             WHERE type = 'review_pr' AND project_id = ? AND repo_id = ? AND ref_number = ?
               AND status = 'running' AND id != ?
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(&item.project_id)
        .bind(&item.repo_id)
        .bind(item.number as i64)
        .bind(own_run_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?,
        ItemSource::Mention => match crate::github_mentions::load_run_links(db)
            .await
            .remove(&item.key)
        {
            Some(run_id) if run_id != own_run_id => {
                sqlx::query_scalar("SELECT id FROM runs WHERE id = ? AND status = 'running'")
                    .bind(&run_id)
                    .fetch_optional(db)
                    .await
                    .map_err(|e| e.to_string())?
            }
            _ => None,
        },
    };
    match (running, item.source) {
        (Some(run_id), ItemSource::PrInbox) => Err(format!(
            "pr_busy: {} is already being reviewed in run `{run_id}`",
            item.label
        )),
        (Some(run_id), ItemSource::Mention) => Err(format!(
            "mention_busy: the mention on {} is already being checked in run `{run_id}`",
            item.label
        )),
        (None, _) => Ok(()),
    }
}

fn db(state: &HttpState) -> Db {
    state.app.state::<Db>().inner().clone()
}

fn registry(state: &HttpState) -> RunRegistry {
    state.app.state::<RunRegistry>().inner().clone()
}

fn arg_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

async fn session_spawn(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let session = state
        .conductor
        .session(conductor_run_id)
        .ok_or_else(|| "unknown session".to_string())?;

    // A worker on a PR / mention may go without a prompt: it then runs that
    // inbox's prompt (review / "Check with AI").
    let prompt = arg_str(&args, "prompt");
    let pr_ref = arg_str(&args, "pr");
    let mention_ref = arg_str(&args, "mention");
    let todo_ref = arg_str(&args, "todo_id");
    if [&todo_ref, &pr_ref, &mention_ref]
        .iter()
        .filter(|a| a.is_some())
        .count()
        > 1
    {
        return Err("pass only one of `todo_id`, `pr` and `mention`".to_string());
    }
    if prompt.is_none() && pr_ref.is_none() && mention_ref.is_none() {
        return Err("`prompt` is required".to_string());
    }
    let default_role = if pr_ref.is_some() {
        "reviewer"
    } else if mention_ref.is_some() {
        "mention"
    } else {
        "worker"
    };
    let role_label = arg_str(&args, "role_label").unwrap_or_else(|| default_role.to_string());
    let instruction = arg_str(&args, "instruction");
    // Pinned on the worker (`runs.model_pin`); without one the worker follows
    // the Settings model of its engine, from every spawn on.
    let model_pin = crate::commands::runs::normalize_model_pin(arg_str(&args, "model"));
    // No override => worker uses the project's default permission mode, exactly
    // like a normal session; its prompts surface in the standard drawer.
    let permission_mode = arg_str(&args, "permission_mode");

    // Checked before anything costly (worktree, fetch): a worker is a whole
    // process tree (~200+ MB).
    let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    let memory_warning = memory_gate(state, conductor_run_id, force).await?;

    let db = db(state);
    // The worker's engine: an explicit `engine`, else the engine of the pinned
    // model, else the Settings' default engine like every new session.
    let explicit_engine = match arg_str(&args, "engine") {
        Some(e) if e == "claude" || e == "codex" => Some(e),
        Some(e) => return Err(format!("invalid engine {e}: use \"claude\" or \"codex\"")),
        None => None,
    };
    let model_engine = model_pin
        .as_deref()
        .and_then(crate::commands::runs::engine_of_model)
        .map(str::to_string);
    let engine = match (explicit_engine, model_engine) {
        (Some(e), Some(m)) if e != m => {
            return Err(format!(
                "model {} does not belong to engine {e}; see session_models",
                model_pin.as_deref().unwrap_or_default()
            ));
        }
        (Some(e), _) | (None, Some(e)) => e,
        (None, None) => crate::commands::settings::resolve_default_engine(&db).await,
    };

    // The worker can work on a todo, in its own worktree. A worker never runs
    // outside its todo's project (see `worker_project`).
    let todo = match &todo_ref {
        Some(id) => Some(crate::commands::todos::get_todo(&db, id).await?),
        None => None,
    };
    let explicit = match arg_str(&args, "project") {
        Some(p) => Some(resolve_project(&db, &p).await?),
        None => None,
    };
    // A PR / mention pins the worker to the project tracking its repo, like a todo.
    let item = match (&pr_ref, &mention_ref, &todo_ref) {
        (Some(r), _, _) => Some(resolve_pr(&db, r).await?),
        (_, Some(r), _) => Some(resolve_mention(&db, r).await?),
        (None, None, None) => inferred_pr(&db, prompt.as_deref(), explicit.as_deref()).await,
        _ => None,
    };
    let pinned = todo
        .as_ref()
        .map(|t| (t.id.as_str(), t.project_id.as_deref()))
        .or_else(|| {
            item.as_ref()
                .map(|i| (i.key.as_str(), Some(i.project_id.as_str())))
        });
    let project_id = worker_project(&session.project_id, pinned, explicit.as_deref())?;
    if let Some(item) = &item {
        ensure_item_not_busy(&db, item, "").await?;
    }
    // A mention's first message always carries the mention itself; the
    // conductor's prompt (if any) replaces only the instruction.
    let prompt = match item.as_ref().and_then(|i| i.mention.as_ref()) {
        Some(m) => {
            let instruction = match &prompt {
                Some(p) => p.clone(),
                None => crate::github_mentions::check_prompt(&db).await?,
            };
            Some(crate::github_mentions::check_goal(&instruction, m))
        }
        None => prompt,
    };
    let use_worktree = args
        .get("worktree")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    // Prepared before taking the start guard: fetch + setup can take minutes and
    // must not hold up other spawns.
    // A project folder that isn't a git repository root (e.g. a workspace around
    // its repos) can't get a Devdy worktree: the worker then runs in the project
    // folder and the conductor is told (`worktree_skipped`).
    let mut worktree_skipped: Option<String> = None;
    let worktree = if use_worktree {
        let hint = todo
            .as_ref()
            .map(|t| t.text.clone())
            .or_else(|| item.as_ref().map(|i| i.title.clone()))
            .unwrap_or_else(|| role_label.clone());
        let hint = hint.lines().next().unwrap_or("").to_string();
        match crate::worktrees::create(
            &state.app,
            &db,
            &project_id,
            &hint,
            todo.as_ref().map(|t| t.id.as_str()),
        )
        .await
        {
            Ok(wt) => Some(wt),
            Err(e) if e.starts_with("not_git_repo") => {
                worktree_skipped = Some(e);
                None
            }
            Err(e) => return Err(e),
        }
    } else {
        None
    };
    let drop_worktree = |db: Db, wt: Option<crate::worktrees::Worktree>| async move {
        if let Some(wt) = wt {
            let _ = crate::worktrees::remove(&db, &wt.id, true).await;
        }
    };

    // A worker on a PR / mention is a `review_pr` / `analyze_issue` run, exactly
    // like the inbox's "Review" / "Check with AI": the item is fetched into its
    // task file now (network — before the start guard).
    let review_run = match &item {
        Some(i) => {
            let fetched = if i.is_pr {
                crate::commands::github::fetch_pr(
                    state.app.state::<Db>(),
                    i.project_id.clone(),
                    i.repo_id.clone(),
                    i.number,
                    None,
                    // Review even when no linked issue can be resolved.
                    Some(true),
                    Some(i.title.clone()),
                    i.account_id.clone(),
                )
                .await
            } else {
                crate::commands::github::fetch_issue(
                    state.app.state::<Db>(),
                    i.project_id.clone(),
                    i.repo_id.clone(),
                    i.number,
                    i.account_id.clone(),
                )
                .await
            };
            match fetched {
                Ok(run) => Some(run.id),
                Err(e) => {
                    drop_worktree(db.clone(), worktree).await;
                    return Err(e);
                }
            }
        }
        None => None,
    };
    let drop_review_run = |db: Db, id: Option<String>| async move {
        if let Some(id) = id {
            let _ = sqlx::query("DELETE FROM runs WHERE id = ?")
                .bind(&id)
                .execute(&db)
                .await;
        }
    };

    // Held until the worker is running, so parallel spawns see each other.
    let _start_guard = state.conductor.lock_worker_start().await;
    let running = match count_running_workers(&db, conductor_run_id).await {
        Ok(n) => n,
        Err(e) => {
            drop_review_run(db.clone(), review_run).await;
            drop_worktree(db.clone(), worktree).await;
            return Err(e);
        }
    };
    if let (Some(i), Some(id)) = (&item, &review_run) {
        if let Err(e) = ensure_item_not_busy(&db, i, id).await {
            drop_review_run(db.clone(), review_run).await;
            drop_worktree(db.clone(), worktree).await;
            return Err(e);
        }
    }

    // Preparing the worktree can take minutes: the todo may have moved to another
    // project meanwhile. Decide again on fresh data, right before the worker exists.
    if let Some(t) = &todo {
        let fresh = match crate::commands::todos::get_todo(&db, &t.id).await {
            Ok(f) => f,
            Err(e) => {
                drop_worktree(db.clone(), worktree).await;
                return Err(e);
            }
        };
        let again = worker_project(
            &session.project_id,
            Some((fresh.id.as_str(), fresh.project_id.as_deref())),
            explicit.as_deref(),
        );
        match again {
            Ok(p) if p == project_id => {}
            Ok(_) => {
                drop_worktree(db.clone(), worktree).await;
                return Err(format!("wrong_project: todo `{}` moved to another project while the worker was being prepared — spawn it again", t.id));
            }
            Err(e) => {
                drop_worktree(db.clone(), worktree).await;
                return Err(e);
            }
        }
    }

    let inserted = match &review_run {
        // The fetched run becomes the worker, titled like the inbox titles it.
        Some(id) => sqlx::query(
            "UPDATE runs SET engine = ?, model_pin = ?, title = ?, role = 'worker', conductor_run_id = ?, system_instruction = ?, worktree_path = ?
             WHERE id = ?",
        )
        .bind(&engine)
        .bind(&model_pin)
        .bind(item.as_ref().map(|i| i.title.as_str()))
        .bind(conductor_run_id)
        .bind(&instruction)
        .bind(worktree.as_ref().map(|w| w.path.as_str()))
        .bind(id)
        .execute(&db)
        .await
        .map(|_| id.clone()),
        None => {
            let worker_id = uuid::Uuid::new_v4().to_string();
            let now = chrono::Utc::now().to_rfc3339();
            let title = truncate(&format!("[{}] {}", role_label, prompt.as_deref().unwrap_or_default()), 80);
            sqlx::query(
                "INSERT INTO runs (id, project_id, type, status, engine, model_pin, created_at, title, role, conductor_run_id, system_instruction, worktree_path)
                 VALUES (?, ?, 'session', 'fetched', ?, ?, ?, ?, 'worker', ?, ?, ?)",
            )
            .bind(&worker_id)
            .bind(&project_id)
            .bind(&engine)
            .bind(&model_pin)
            .bind(&now)
            .bind(&title)
            .bind(conductor_run_id)
            // Persisted so a resume (session_send to a stopped worker) re-applies it.
            .bind(&instruction)
            .bind(worktree.as_ref().map(|w| w.path.as_str()))
            .execute(&db)
            .await
            .map(|_| worker_id)
        }
    };
    let worker_id = match inserted {
        Ok(id) => id,
        Err(e) => {
            drop_review_run(db.clone(), review_run).await;
            drop_worktree(db.clone(), worktree).await;
            return Err(e.to_string());
        }
    };

    // Reserve the worker slot (enforces the per-conductor concurrency cap).
    if !state
        .conductor
        .add_worker(conductor_run_id, &worker_id, running)
    {
        let _ = sqlx::query("DELETE FROM runs WHERE id = ?")
            .bind(&worker_id)
            .execute(&db)
            .await;
        drop_worktree(db.clone(), worktree).await;
        return Err(cap_reached(session.max_workers));
    }

    let payload = StartRunPayload {
        run_id: worker_id.clone(),
        permission_mode_override: permission_mode,
        // None on a PR worker: the PR Inbox's review prompt.
        prompt_override: prompt.clone(),
        images: Vec::new(),
        override_budget: false,
        append_system_prompt: instruction,
        conductor_token: None,
    };

    // Linked before the start: a turn that ends at once must find the link to
    // move the todo on to `waiting`.
    if let Some(todo) = &todo {
        crate::focus::start_todo_for_run(&state.app, &db, &todo.id, &worker_id).await;
    }

    // A managed engine that can't be resolved fails here with the serialized
    // `{ code, engine, message }`, which the MCP layer passes on as structure.
    if let Err(e) = start_run_inner(state.app.clone(), db.clone(), registry(state), payload).await {
        // start_run_inner may already have marked it running: it never will be,
        // and a "running" row would hold the cap slot and block the worktree's removal.
        let _ =
            sqlx::query("UPDATE runs SET status = 'failed' WHERE id = ? AND status = 'running'")
                .bind(&worker_id)
                .execute(&db)
                .await;
        if let Some(todo) = &todo {
            crate::focus::undo_todo_start(&state.app, &db, &todo.id, &worker_id).await;
        }
        drop_worktree(db.clone(), worktree).await;
        return Err(e);
    }
    // The inbox shows the item's session right away, without a refetch.
    match item.as_ref().map(|i| (i.source, i.key.clone())) {
        Some((ItemSource::PrInbox, key)) => crate::pr_inbox::link_run(&state.app, &key, &worker_id),
        Some((ItemSource::Mention, key)) => {
            if let Err(e) =
                crate::github_mentions::link_run(&state.app, &db, key, worker_id.clone()).await
            {
                eprintln!("conductor: linking mention to worker {worker_id} failed: {e}");
            }
        }
        None => {}
    }

    // The model the worker actually runs on (its pin, else the Settings model).
    let model: Option<String> = sqlx::query_scalar("SELECT model FROM runs WHERE id = ?")
        .bind(&worker_id)
        .fetch_optional(&db)
        .await
        .ok()
        .flatten()
        .flatten();

    log_event(
        state,
        conductor_run_id,
        "spawn",
        json!({ "worker_id": worker_id, "role_label": role_label, "engine": engine, "model": model, "project_id": project_id, "todo_id": todo.as_ref().map(|t| t.id.clone()), "pr": pr_key(&item), "mention": mention_key(&item) }),
    )
    .await;

    Ok(json!({
        "worker_id": worker_id,
        "role_label": role_label,
        "engine": engine,
        "model": model,
        "status": "running",
        "project_id": project_id,
        "todo_id": todo.as_ref().map(|t| t.id.clone()),
        "pr": pr_key(&item),
        "mention": mention_key(&item),
        "worktree": worktree.as_ref().map(|w| json!({ "path": w.path, "branch": w.branch, "base": w.base_ref })),
        "worktree_skipped": worktree_skipped,
        "memory_warning": memory_warning,
    }))
}

/// Memory check before a spawn (see `runs::mem_pressure::spawn_gate`): under
/// pressure, idle warm processes go first (warn keeps the newest, critical
/// none); then normal → `Ok(None)`, warn (or critical with `force`) →
/// `Ok(Some(warning))` for the result's `memory_warning`, critical →
/// `Err` with code `memory_pressure`. Warned and blocked spawns are shown to
/// the human too (`conductor:memory` toast, conductor timeline).
async fn memory_gate(
    state: &HttpState,
    conductor_run_id: &str,
    force: bool,
) -> Result<Option<String>, String> {
    use crate::runs::mem_pressure::{self, Pressure, SpawnContext, SpawnGate};
    let level = mem_pressure::current();
    if level == Pressure::Normal {
        return Ok(None);
    }
    let released = crate::runs::warm::release_for_pressure(level);
    let ctx = SpawnContext {
        level,
        memory: mem_pressure::memory(),
        live_runs: registry(state).lock().await.len(),
        warm_runs: crate::runs::warm::count(),
        released,
    };
    let (outcome, message) = match mem_pressure::spawn_gate(&ctx, force) {
        SpawnGate::Allow => return Ok(None),
        SpawnGate::Warn(m) => ("warned", m),
        SpawnGate::Block(m) => ("blocked", m),
    };
    tracing::warn!(
        event = "conductor_spawn_memory",
        conductor_run_id,
        outcome,
        level = level.as_str(),
        force
    );
    let payload = json!({ "conductor_run_id": conductor_run_id, "outcome": outcome, "level": level.as_str(), "message": message });
    let kind = if outcome == "blocked" {
        "memory_blocked"
    } else {
        "memory_warning"
    };
    log_event(state, conductor_run_id, kind, payload.clone()).await;
    let _ = state.app.emit("conductor:memory", payload);
    if outcome == "blocked" {
        return Err(
            json!({ "code": MEMORY_PRESSURE, "level": level.as_str(), "message": message })
                .to_string(),
        );
    }
    Ok(Some(message))
}

/// Error code of a spawn refused for memory pressure.
pub(crate) const MEMORY_PRESSURE: &str = "memory_pressure";

fn pr_key(item: &Option<ItemTarget>) -> Option<String> {
    item.as_ref()
        .filter(|i| i.source == ItemSource::PrInbox)
        .map(|i| i.key.clone())
}

fn mention_key(item: &Option<ItemTarget>) -> Option<String> {
    item.as_ref()
        .filter(|i| i.source == ItemSource::Mention)
        .map(|i| i.key.clone())
}

async fn session_list(state: &HttpState, conductor_run_id: &str) -> Result<Value, String> {
    let db = db(state);
    // run id -> mention key (the mentions' links are kept by mention).
    let mentions: std::collections::HashMap<String, String> =
        crate::github_mentions::load_run_links(&db)
            .await
            .into_iter()
            .map(|(key, run)| (run, key))
            .collect();
    let rows = sqlx::query(
        "SELECT r.id, r.title, r.status, r.finished_at, r.engine, r.model, r.role, p.name AS project, w.branch AS worktree_branch,
                CASE WHEN r.type = 'review_pr' THEN lower(rp.github_owner) || '/' || lower(rp.github_repo) || '#' || r.ref_number END AS pr,
                (SELECT ir.todo_id FROM todo_runs ir WHERE ir.run_id = r.id AND ir.source = 'created_from_item' ORDER BY ir.linked_at LIMIT 1) AS todo_id
         FROM runs r JOIN projects p ON p.id = r.project_id
         LEFT JOIN worktrees w ON w.path = r.worktree_path
         LEFT JOIN repos rp ON rp.id = r.repo_id
         WHERE r.conductor_run_id = ? ORDER BY r.created_at",
    )
    .bind(conductor_run_id)
    .fetch_all(&db)
    .await
    .map_err(|e| e.to_string())?;

    let workers: Vec<Value> = rows
        .iter()
        .map(|r| {
            let status: String = r.get("status");
            let id: String = r.get("id");
            note_seen(state, conductor_run_id, &id, &status, r.get("finished_at"));
            let entry = json!({
                "worker_id": id,
                "title": r.get::<Option<String>, _>("title"),
                "engine": r.get::<String, _>("engine"),
                "model": r.get::<Option<String>, _>("model"),
                "status": normalize_status(&status),
                "project": r.get::<String, _>("project"),
                "todo_id": r.get::<Option<String>, _>("todo_id"),
                "pr": r.get::<Option<String>, _>("pr"),
                "mention": mentions.get(&id),
                "worktree_branch": r.get::<Option<String>, _>("worktree_branch"),
            });
            with_awaiting_permission(entry, &id)
        })
        .collect();
    Ok(json!({ "workers": workers }))
}

async fn session_poll(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let ids = requested_ids(state, conductor_run_id, &args).await?;
    let db = db(state);
    let mut out = Vec::new();
    for id in ids {
        let (status, finished_at) = worker_finish(&db, &id).await?;
        note_seen(state, conductor_run_id, &id, &status, finished_at);
        let entry = json!({ "worker_id": id, "status": normalize_status(&status) });
        out.push(with_awaiting_permission(entry, &id));
    }
    Ok(json!({ "workers": out }))
}

/// Resolve + validate the worker ids a `session_wait` call targets. Shared by the
/// blocking fallback below and the streaming (SSE) path in `mcp_http`.
pub(crate) async fn resolve_wait_ids(
    state: &HttpState,
    conductor_run_id: &str,
    args: &Value,
) -> Result<Vec<String>, String> {
    let ids = requested_ids(state, conductor_run_id, args).await?;
    if ids.is_empty() {
        return Err("`worker_ids` is required and must be non-empty".to_string());
    }
    Ok(ids)
}

/// The effective wait ceiling for a call: the requested `timeout_ms` clamped to
/// `[_, MAX_WAIT_MS]`, defaulting to `DEFAULT_WAIT_MS`. This is only the upper
/// bound; the real elapsed time is always reported via `waited_human`.
pub(crate) fn wait_timeout_ms(args: &Value) -> u64 {
    args.get("timeout_ms")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_WAIT_MS)
        .min(MAX_WAIT_MS)
}

/// One poll pass over `ids`: partitions them into `done` (status blocks) and
/// `pending` (still running). Cheap — a single status read per worker.
pub(crate) async fn wait_snapshot(
    state: &HttpState,
    conductor_run_id: &str,
    ids: &[String],
) -> Result<(Vec<Value>, Vec<String>), String> {
    let db = db(state);
    let mut done = Vec::new();
    let mut pending = Vec::new();
    for id in ids {
        let (status, finished_at) = worker_finish(&db, id).await?;
        if status == "running" {
            pending.push(id.clone());
        } else {
            note_seen(state, conductor_run_id, id, &status, finished_at);
            done.push(json!({ "worker_id": id, "status": normalize_status(&status) }));
        }
    }
    Ok((done, pending))
}

/// Build the terminal `session_wait` result from a final snapshot + real elapsed.
/// Carries `waited_human` + a pointed `note` so the model quotes the real wait,
/// never the `timeout_ms` ceiling.
pub(crate) fn build_wait_result(done: Vec<Value>, pending: Vec<String>, waited_ms: u64) -> Value {
    let timed_out = !pending.is_empty();
    let note = if timed_out {
        format!(
            "You actually waited {} (the worker is still running); report this, \
             NOT the timeout_ms ceiling you passed in.",
            format_waited(waited_ms)
        )
    } else {
        format!(
            "You actually waited {}; report this exact figure as the wait time.",
            format_waited(waited_ms)
        )
    };
    let awaiting: Vec<Value> = pending
        .iter()
        .filter_map(|id| {
            awaiting_permission(id)
                .map(|info| json!({ "worker_id": id, "awaiting_permission": info }))
        })
        .collect();
    let mut result = json!({
        "done": done,
        "pending": pending,
        "timed_out": timed_out,
        "waited_ms": waited_ms,
        "waited_human": format_waited(waited_ms),
        "note": note,
    });
    if !awaiting.is_empty() {
        result["awaiting_permission"] = Value::Array(awaiting);
    }
    result
}

/// Blocking fallback for `session_wait`. The primary path streams progress over
/// SSE (`mcp_http::session_wait_stream`) to keep the tool call alive; this plain
/// version is kept for any non-streaming dispatch and shares the same helpers.
async fn session_wait(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let ids = resolve_wait_ids(state, conductor_run_id, &args).await?;
    let timeout_ms = wait_timeout_ms(&args);
    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout_ms);

    let notify = state.conductor.run_finished_notify.clone();
    loop {
        // Pre-arm the notification BEFORE taking the snapshot so that a run
        // finishing during wait_snapshot isn't dropped — it will be delivered
        // when we reach the select even if notify_waiters() fired in between.
        let n = notify.clone();
        let notified = n.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();

        let (done, pending) = wait_snapshot(state, conductor_run_id, &ids).await?;
        if pending.is_empty() || Instant::now() >= deadline {
            let waited_ms = started.elapsed().as_millis() as u64;
            return Ok(build_wait_result(done, pending, waited_ms));
        }
        // Wake immediately when any run finishes; fall back to 5 s safety poll.
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            _ = &mut notified => {}
        }
    }
}

async fn session_read(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let worker_id =
        arg_str(&args, "worker_id").ok_or_else(|| "`worker_id` is required".to_string())?;
    ensure_owned(state, conductor_run_id, &worker_id)?;

    let db = db(state);
    let row = sqlx::query(
        "SELECT r.status, r.finished_at, p.path as project_path FROM runs r
         JOIN projects p ON p.id = r.project_id WHERE r.id = ?",
    )
    .bind(&worker_id)
    .fetch_one(&db)
    .await
    .map_err(|e| e.to_string())?;
    let status: String = row.get("status");
    let project_path: String = row.get("project_path");
    note_seen(
        state,
        conductor_run_id,
        &worker_id,
        &status,
        row.get("finished_at"),
    );

    let log_path = Path::new(&project_path)
        .join(".devdy")
        .join("runs")
        .join(format!("{}.log", worker_id));
    // Blocking file read (worker logs reach tens of MB) — off the async workers.
    let reply = tokio::task::spawn_blocking(move || extract_latest_reply(&log_path))
        .await
        .unwrap_or_default();

    let entry = json!({
        "worker_id": worker_id,
        "status": normalize_status(&status),
        "reply": reply,
    });
    Ok(with_awaiting_permission(entry, &worker_id))
}

async fn session_send(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let worker_id =
        arg_str(&args, "worker_id").ok_or_else(|| "`worker_id` is required".to_string())?;
    let text = arg_str(&args, "text").ok_or_else(|| "`text` is required".to_string())?;
    ensure_owned(state, conductor_run_id, &worker_id)?;

    let db = db(state);
    let reg = registry(state);
    let status = worker_status(&db, &worker_id).await?;
    ensure_worker_in_todo_project(&db, &worker_id).await?;

    // A worker's turn ends by exiting its sidecar, so a follow-up first resumes
    // the session, then delivers the message — mirroring the desktop composer.
    // The resume takes the worker's model pin, else the Settings model.
    // Resuming makes it running again, so it must fit under the cap too.
    if status != "running" {
        let _start_guard = state.conductor.lock_worker_start().await;
        let max_workers = state
            .conductor
            .session(conductor_run_id)
            .map(|s| s.max_workers)
            .ok_or_else(|| "unknown session".to_string())?;
        if count_running_workers(&db, conductor_run_id).await? >= max_workers {
            return Err(cap_reached(max_workers));
        }
        // Engine failures come back as `{ code, engine, message }` (see spawn).
        crate::commands::runs::resume_run_with(
            state.app.clone(),
            state.app.state::<Db>(),
            state.app.state::<RunRegistry>(),
            worker_id.clone(),
            None,
            Some(false),
            false,
        )
        .await?;
    }

    crate::commands::runs::send_user_message_inner(
        &state.app,
        &db,
        &reg,
        crate::commands::runs::SendUserMessagePayload {
            run_id: worker_id.clone(),
            content: text,
            images: Vec::new(),
            override_budget: false,
            resume_permission_mode: None,
        },
        false,
    )
    .await?;

    log_event(
        state,
        conductor_run_id,
        "send",
        json!({ "worker_id": worker_id }),
    )
    .await;
    Ok(json!({ "worker_id": worker_id, "accepted": true, "status": "running" }))
}

async fn session_cancel(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let worker_id =
        arg_str(&args, "worker_id").ok_or_else(|| "`worker_id` is required".to_string())?;
    ensure_owned(state, conductor_run_id, &worker_id)?;

    let db = db(state);
    // Its exit would otherwise wake this conductor to report the stop it asked for.
    let was_running = worker_status(&db, &worker_id).await? == "running";
    if was_running {
        state
            .conductor
            .mark_cancelling(conductor_run_id, &worker_id);
    }
    if let Err(e) =
        crate::commands::runs::cancel_run_inner(&registry(state), &db, &worker_id, false).await
    {
        if was_running {
            // No exit is coming to consume the marker; don't let it swallow the
            // worker's next real finish.
            state
                .conductor
                .clear_cancelling(conductor_run_id, &worker_id);
        }
        return Err(e);
    }
    log_event(
        state,
        conductor_run_id,
        "cancel",
        json!({ "worker_id": worker_id }),
    )
    .await;
    Ok(json!({ "worker_id": worker_id, "status": "cancelled" }))
}

/// Claude has no model catalog (see `commands::models`), so its list is curated
/// in `src/lib/engineOptions.ts`; this copy must match it (checked by a test).
const CLAUDE_MODELS: &[(&str, &str)] = &[
    ("claude-opus-5-5", "Opus 5.5 · 200K context"),
    ("claude-opus-5-5[1m]", "Opus 5.5 · 1M context"),
    ("claude-opus-4-8", "Opus 4.8 · 200K context"),
    ("claude-opus-4-8[1m]", "Opus 4.8 · 1M context"),
    ("claude-sonnet-4-6", "Sonnet 4.6 · 200K context"),
    ("claude-sonnet-4-6[1m]", "Sonnet 4.6 · 1M context"),
    ("claude-fable-5-1", "Fable 5.1 · 1M context"),
    ("claude-haiku-4-5", "Haiku 4.5 · 200K context"),
];

/// Curated Codex list (`src/lib/engineOptions.ts`), used until Settings has
/// discovered the account's own catalog.
const CODEX_MODELS: &[&str] = &[
    "gpt-5.5",
    "gpt-5.4",
    "gpt-5.3-codex",
    "gpt-5.2-codex",
    "gpt-5.1-codex-mini",
];

async fn setting(db: &Db, key: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(key)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// The models a worker can be pinned to per engine, with the Settings defaults
/// a worker follows when none is pinned.
async fn session_models(state: &HttpState) -> Result<Value, String> {
    let db = db(state);
    let claude: Vec<Value> = CLAUDE_MODELS
        .iter()
        .map(|(id, desc)| json!({ "id": id, "description": desc }))
        .collect();
    let discovered = crate::commands::models::active_discovered_models(&db).await;
    let codex: Vec<Value> = if discovered.is_empty() {
        CODEX_MODELS.iter().map(|id| json!({ "id": id })).collect()
    } else {
        discovered
            .into_iter()
            .map(|m| json!({ "id": m.value, "description": m.description }))
            .collect()
    };
    Ok(json!({
        "default_engine": crate::commands::settings::resolve_default_engine(&db).await,
        "engines": {
            "claude": { "default_model": setting(&db, "claude_model").await, "models": claude },
            "codex": { "default_model": setting(&db, "codex_model").await, "models": codex },
        },
        "note": "Workers run on default_engine (Settings) unless session_spawn gets `engine` (or a `model` of the other engine). Pass a model id of the worker's engine as `model` to session_spawn / session_update to pin it; otherwise it uses the engine's default_model (null = the CLI's own default), which follows Settings. A worker's engine never changes after spawn.",
    }))
}

/// Pin (or unpin) the model a worker uses from its next spawn on. Allowed on
/// a running worker too: its live turn keeps the model it started with. The
/// engine follows the worker's run (set from Settings when it was spawned).
async fn session_update(
    state: &HttpState,
    conductor_run_id: &str,
    args: Value,
) -> Result<Value, String> {
    let worker_id =
        arg_str(&args, "worker_id").ok_or_else(|| "`worker_id` is required".to_string())?;
    ensure_owned(state, conductor_run_id, &worker_id)?;
    // `model` present but blank / "default" / null = unpin (follow Settings).
    let Some(model_arg) = args.get("model") else {
        return Err(
            "nothing to update: pass `model` (a model id, or \"default\" to unpin)".to_string(),
        );
    };
    let model_arg = model_arg.as_str().map(str::to_string);

    let db = db(state);
    let pin = crate::commands::runs::set_run_model_pin_inner(&db, &worker_id, model_arg).await?;
    crate::remote::publish_model_pin(&state.app, &db, &worker_id, pin.clone()).await;
    let (engine, model, status) = {
        let status = worker_status(&db, &worker_id).await?;
        match crate::commands::runs::effective_run_model(&db, &worker_id).await {
            Some((engine, model, _)) => (engine, model, status),
            None => return Err(format!("worker {} not found", worker_id)),
        }
    };

    log_event(
        state,
        conductor_run_id,
        "update",
        json!({ "worker_id": worker_id, "model_pin": pin, "model": model }),
    )
    .await;
    Ok(json!({
        "worker_id": worker_id,
        "engine": engine,
        "model_pin": pin,
        "model": model,
        "status": normalize_status(&status),
        "note": "Applies from the worker's next turn (session_send); a running turn keeps its model.",
    }))
}

// ---- helpers ---------------------------------------------------------------

/// The worker ids the tool should act on: an explicit `worker_ids` (scoped to
/// this conductor) or all of the conductor's workers.
async fn requested_ids(
    state: &HttpState,
    conductor_run_id: &str,
    args: &Value,
) -> Result<Vec<String>, String> {
    if let Some(arr) = args.get("worker_ids").and_then(|v| v.as_array()) {
        let mut ids = Vec::new();
        for v in arr {
            if let Some(s) = v.as_str() {
                ensure_owned(state, conductor_run_id, s)?;
                ids.push(s.to_string());
            }
        }
        Ok(ids)
    } else {
        Ok(state
            .conductor
            .session(conductor_run_id)
            .map(|s| s.worker_ids)
            .unwrap_or_default())
    }
}

fn ensure_owned(state: &HttpState, conductor_run_id: &str, worker_id: &str) -> Result<(), String> {
    if state.conductor.owns_worker(conductor_run_id, worker_id) {
        Ok(())
    } else {
        Err(format!("worker {} is not owned by this session", worker_id))
    }
}

/// Workers of this conductor whose turn is in progress. Finished, failed and
/// cancelled workers don't occupy a slot under the cap.
async fn count_running_workers(db: &Db, conductor_run_id: &str) -> Result<usize, String> {
    sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM runs WHERE conductor_run_id = ? AND role = 'worker' AND status = 'running'",
    )
    .bind(conductor_run_id)
    .fetch_one(db)
    .await
    .map(|n| n.max(0) as usize)
    .map_err(|e| e.to_string())
}

fn cap_reached(max_workers: usize) -> String {
    format!(
        "worker cap reached ({max_workers} running max) — wait for or cancel a running worker first"
    )
}

/// A worker's status plus the `finished_at` that identifies its latest finish.
async fn worker_finish(db: &Db, worker_id: &str) -> Result<(String, Option<String>), String> {
    sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT status, finished_at FROM runs WHERE id = ?",
    )
    .bind(worker_id)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?
    .ok_or_else(|| format!("worker {} not found", worker_id))
}

/// The conductor just saw this worker's state through one of its tools; if it
/// has finished, that finish no longer needs an auto-wake nudge.
fn note_seen(
    state: &HttpState,
    conductor_run_id: &str,
    worker_id: &str,
    status: &str,
    finished_at: Option<String>,
) {
    if status == "running" {
        return;
    }
    if let Some(f) = finished_at {
        state
            .conductor
            .mark_finish_seen(conductor_run_id, worker_id, &f);
    }
}

async fn worker_status(db: &Db, worker_id: &str) -> Result<String, String> {
    sqlx::query_scalar::<_, String>("SELECT status FROM runs WHERE id = ?")
        .bind(worker_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("worker {} not found", worker_id))
}

/// Map DB run status onto the conductor's vocabulary. `running` == turn in
/// progress; everything terminal is idle/awaitable.
fn normalize_status(status: &str) -> &'static str {
    match status {
        "running" => "running",
        "done" => "idle",
        "failed" => "failed",
        "cancelled" => "cancelled",
        // Stopped by an app crash / power loss: idle, and `session_send`
        // resumes it like any stopped worker.
        "interrupted" => "interrupted",
        _ => "idle",
    }
}

/// First tail window `extract_latest_reply` reads; grown 4x until it holds a
/// user record (or the whole file).
const REPLY_TAIL_BYTES: u64 = 256 * 1024;

/// Parse the worker's stream-json log and return the assistant text produced
/// since its last user turn. Empty string when nothing is readable yet.
///
/// Only the reply after the LAST user record matters, and user records (tool
/// result echoes included) are frequent, so this reads a tail window and only
/// widens it when no user record is in it — never the whole multi-MB log in the
/// common case. Blocking I/O.
fn extract_latest_reply(log_path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};

    let Ok(mut file) = std::fs::File::open(log_path) else {
        return String::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return String::new();
    };
    let mut window = REPLY_TAIL_BYTES;
    loop {
        let start = len.saturating_sub(window);
        let mut bytes = Vec::with_capacity((len - start) as usize);
        if file.seek(SeekFrom::Start(start)).is_err()
            || file
                .by_ref()
                .take(len - start)
                .read_to_end(&mut bytes)
                .is_err()
        {
            return String::new();
        }
        let text = String::from_utf8_lossy(&bytes);
        // A window starting mid-file begins mid-line: drop that fragment.
        let body = if start == 0 {
            &text[..]
        } else {
            text.split_once('\n').map(|(_, rest)| rest).unwrap_or("")
        };
        let (reply, saw_user) = reply_since_last_user(body);
        if saw_user || start == 0 {
            return reply;
        }
        window = window.saturating_mul(4);
    }
}

/// Assistant text after the last `user` record in `content`, and whether a
/// user record was seen at all.
fn reply_since_last_user(content: &str) -> (String, bool) {
    let mut saw_user = false;
    let mut reply = String::new();
    for line in content.lines() {
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("user") => {
                saw_user = true;
                reply.clear();
            }
            Some("assistant") => {
                if let Some(blocks) = v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    for b in blocks {
                        if b.get("type").and_then(|t| t.as_str()) == Some("text") {
                            if let Some(t) = b.get("text").and_then(|t| t.as_str()) {
                                if !reply.is_empty() {
                                    reply.push('\n');
                                }
                                reply.push_str(t);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    (reply.trim().to_string(), saw_user)
}

/// Append a control-plane event AND notify the UI. The emit is the push signal
/// that replaces the old 2s `get_conductor_detail` poll: it fires exactly at the
/// discrete points that change a conductor's worker membership / timeline
/// (spawn/send/cancel), so the frontend can refresh on demand instead of on a
/// timer. (Per-worker run status changes are not emitted here — the frontend
/// reads those live from the `liveRuns` store via `run:done:{workerId}`.)
async fn log_event(state: &HttpState, session_id: &str, kind: &str, payload: Value) {
    let _ = sqlx::query(
        "INSERT INTO conductor_events (session_id, ts, kind, payload_json) VALUES (?, ?, ?, ?)",
    )
    .bind(session_id)
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(kind)
    .bind(payload.to_string())
    .execute(&db(state))
    .await;

    let _ = state.app.emit(
        &format!("conductor:changed:{}", session_id),
        json!({ "kind": kind }),
    );
}

/// Called (via the wake channel) when ANY run's sidecar exits, and when a
/// conductor's turn ends while its sidecar stays alive. Closes the conductor
/// control loop so the human never has to prod it:
///   • if the run is a conductor, its turn is over: release its auto-wake slot
///     and deliver any wake a worker deferred while it was busy;
///   • if the run is a worker, wake its conductor.
/// A no-op for ordinary (non-conductor, non-worker) runs.
pub async fn on_run_finished(app: &tauri::AppHandle, run_id: &str) {
    let Some(cst) = app.try_state::<crate::conductor::ConductorState>() else {
        return;
    };
    let cst = cst.inner().clone();

    // A finishing conductor frees its slot BEFORE we consider any worker wake, so
    // a worker that finished during the conductor's turn can wake it next.
    if cst.session(run_id).is_some() {
        if cst.turn_ended(run_id) {
            wake_conductor(app, &cst, run_id, None).await;
        }
        return;
    }

    wake_conductor_for_worker(app, &cst, run_id).await;
}

/// If `worker_run_id` is a worker of a live (tracked) conductor, wake that
/// conductor. No-op when the run isn't a worker or its conductor is a
/// finished/forgotten session.
/// Whether `conductor_run_id`'s run is `interrupted` (left by a crash and not
/// resumed yet): no wake may take it up.
pub(crate) async fn conductor_is_interrupted(db: &Db, conductor_run_id: &str) -> bool {
    sqlx::query_scalar::<_, String>("SELECT status FROM runs WHERE id = ?")
        .bind(conductor_run_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten()
        .as_deref()
        == Some(crate::runs::recovery::INTERRUPTED)
}

async fn wake_conductor_for_worker(
    app: &tauri::AppHandle,
    cst: &crate::conductor::ConductorState,
    worker_run_id: &str,
) {
    let db = db_from(app);

    // DB is the source of truth for the role + conductor link.
    let row = match sqlx::query("SELECT role, conductor_run_id, finished_at FROM runs WHERE id = ?")
        .bind(worker_run_id)
        .fetch_optional(&db)
        .await
    {
        Ok(Some(r)) => r,
        _ => return,
    };
    let role: Option<String> = row.get("role");
    if role.as_deref() != Some("worker") {
        return;
    }
    let Some(conductor_run_id) = row.get::<Option<String>, _>("conductor_run_id") else {
        return;
    };

    // A conductor a crash interrupted is the user's to resume (recovery, which
    // resumes it last with its workers' outcomes): a worker resumed on its own
    // must not take it up behind the user's back.
    if conductor_is_interrupted(&db, &conductor_run_id).await {
        return;
    }

    // Only wake a conductor tracked in memory — it has a live token so the
    // resumed run keeps its `session_*` tools. Sessions from before a restart
    // are registered lazily (see `commands::reconnect_running`): restore one
    // here, exactly as its resume would, so a worker resumed on its own still
    // wakes its conductor. A deleted conductor is left alone.
    if cst.session(&conductor_run_id).is_none()
        && !matches!(
            super::commands::ensure_conductor_launch(&db, cst, &conductor_run_id).await,
            Ok(Some(_))
        )
    {
        return;
    }

    // A finish the conductor already saw for itself (its `session_wait` returned
    // it, it polled it idle) or a stop it asked for needs no nudge — that was
    // the redundant extra turn after every waited-on worker.
    let finished_at: String = row
        .get::<Option<String>, _>("finished_at")
        .unwrap_or_default();
    if cst.take_finish_seen(&conductor_run_id, worker_run_id, &finished_at) {
        return;
    }

    wake_conductor(
        app,
        cst,
        &conductor_run_id,
        Some((worker_run_id, &finished_at)),
    )
    .await;
}

/// Nudge a conductor to read its finished workers. Three cases:
///   • mid-turn → defer; the nudge is delivered when that turn ends (injecting
///     now would collide with the in-flight turn);
///   • turn over but sidecar still alive (DB `running`, e.g. kept up by a
///     backgrounded Bash) → send the nudge straight to the live sidecar;
///   • sidecar exited → resume the conductor, then send the nudge.
/// A burst of workers finishing produces one nudge: the woken conductor polls
/// ALL its workers, covering the rest. `finish` is the worker + `finished_at`
/// behind the wake, so a deferred one is dropped if the conductor observes that
/// finish itself before its turn ends.
async fn wake_conductor(
    app: &tauri::AppHandle,
    cst: &crate::conductor::ConductorState,
    conductor_run_id: &str,
    finish: Option<(&str, &str)>,
) {
    let db = db_from(app);

    if cst.defer_wake_if_busy(conductor_run_id, finish) {
        return;
    }
    let alive = match worker_status(&db, conductor_run_id).await {
        // Interrupted: recovery owns it (see `wake_conductor_for_worker`).
        Ok(s) if s == crate::runs::recovery::INTERRUPTED => return,
        Ok(s) => s == "running",
        Err(_) => return,
    };
    if !cst.begin_wake_turn(conductor_run_id) {
        return;
    }

    let nudge = "[session] A worker you spawned has finished its turn. \
Call session_poll() or session_list() to see which of your workers are now idle, \
session_read() each finished worker's result, then continue toward the goal \
(send follow-ups, spawn a specialist, or conclude). If the goal is now met, give \
the human your final summary.";

    let outcome = async {
        if !alive {
            crate::commands::runs::resume_run_with(
                app.clone(),
                app.state::<Db>(),
                app.state::<RunRegistry>(),
                conductor_run_id.to_string(),
                None,
                Some(false),
                false,
            )
            .await?;
        }
        crate::commands::runs::send_user_message_inner(
            app,
            &db,
            &registry_from(app),
            crate::commands::runs::SendUserMessagePayload {
                run_id: conductor_run_id.to_string(),
                content: nudge.to_string(),
                images: Vec::new(),
                override_budget: false,
                resume_permission_mode: None,
            },
            false,
        )
        .await
    }
    .await;

    if let Err(e) = outcome {
        // Couldn't wake now (budget gate, lost race, sidecar shutting down…).
        // Release the slot and keep the wake pending: if the live sidecar was on
        // its way out, its exit (`run:done`) delivers it via a resume instead.
        eprintln!("conductor auto-wake failed for {}: {}", conductor_run_id, e);
        cst.turn_ended(conductor_run_id);
        if alive {
            cst.defer_wake(conductor_run_id);
        }
    }
}

fn db_from(app: &tauri::AppHandle) -> Db {
    app.state::<Db>().inner().clone()
}

fn registry_from(app: &tauri::AppHandle) -> RunRegistry {
    app.state::<RunRegistry>().inner().clone()
}

fn truncate(s: &str, max: usize) -> String {
    let t: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        format!("{}…", t)
    } else {
        t
    }
}

#[cfg(test)]
mod reply_tests {
    use super::extract_latest_reply;

    fn write_log(lines: &[String]) -> std::path::PathBuf {
        let p =
            std::env::temp_dir().join(format!("devdy-reply-{}.log", uuid::Uuid::new_v4().simple()));
        std::fs::write(&p, lines.join("\n") + "\n").unwrap();
        p
    }

    fn assistant(text: &str) -> String {
        serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } })
            .to_string()
    }

    fn user() -> String {
        serde_json::json!({ "type": "user", "message": { "content": "hi" } }).to_string()
    }

    #[test]
    fn returns_text_after_the_last_user_record() {
        let p = write_log(&[assistant("old"), user(), assistant("a"), assistant("b")]);
        assert_eq!(extract_latest_reply(&p), "a\nb");
    }

    #[test]
    fn widens_the_tail_window_until_it_finds_the_user_record() {
        let mut lines = vec![assistant("stale"), user(), assistant("first")];
        // > 256KB of non-reply records pushes the user record out of the first window.
        let pad = serde_json::json!({ "type": "system", "note": "x".repeat(1000) }).to_string();
        lines.extend(std::iter::repeat_n(pad, 400));
        lines.push(assistant("last"));
        let p = write_log(&lines);
        assert_eq!(extract_latest_reply(&p), "first\nlast");
    }

    #[test]
    fn no_user_record_reads_the_whole_file_and_missing_file_is_empty() {
        let p = write_log(&[assistant("only")]);
        assert_eq!(extract_latest_reply(&p), "only");
        assert_eq!(
            extract_latest_reply(std::path::Path::new("/nonexistent/devdy.log")),
            ""
        );
    }
}

#[cfg(test)]
mod worker_project_tests {
    use super::worker_project;

    #[test]
    fn a_todo_pins_the_worker_to_its_project() {
        assert_eq!(
            worker_project("home", Some(("t", Some("shop"))), None).unwrap(),
            "shop"
        );
        assert_eq!(
            worker_project("home", Some(("t", Some("shop"))), Some("shop")).unwrap(),
            "shop"
        );
        assert!(
            worker_project("home", Some(("t", Some("shop"))), Some("admin"))
                .unwrap_err()
                .starts_with("wrong_project")
        );
        assert_eq!(
            worker_project("home", Some(("t", None)), Some("admin")).unwrap(),
            "admin"
        );
        assert_eq!(
            worker_project("home", None, Some("admin")).unwrap(),
            "admin"
        );
        assert_eq!(worker_project("home", None, None).unwrap(), "home");
    }
}

#[cfg(test)]
mod pr_ref_tests {
    use super::parse_pr_ref;

    fn pr(o: &str, r: &str, n: u64) -> Option<(String, String, u64)> {
        Some((o.to_string(), r.to_string(), n))
    }

    #[test]
    fn parses_urls_and_short_forms() {
        assert_eq!(
            parse_pr_ref("https://github.com/Acme/web/pull/12"),
            pr("Acme", "web", 12)
        );
        assert_eq!(
            parse_pr_ref("https://github.com/acme/web/pull/12/files#diff"),
            pr("acme", "web", 12)
        );
        assert_eq!(parse_pr_ref(" acme/web#7 "), pr("acme", "web", 7));
        assert_eq!(parse_pr_ref("acme/web/pull/3"), pr("acme", "web", 3));
    }

    #[test]
    fn rejects_anything_else() {
        for bad in [
            "",
            "acme/web",
            "web#3",
            "acme/web#x",
            "acme/web#0",
            "https://github.com/acme/web/issues/3",
            "a/b/c#1",
        ] {
            assert_eq!(parse_pr_ref(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod pr_refs_tests {
    use super::{pr_refs_in, repo_ref};

    #[test]
    fn finds_distinct_pr_links() {
        let text = "Review https://github.com/Acme/web/pull/12 (see https://github.com/acme/web/pull/12/files).\n\
                    Issue https://github.com/acme/web/issues/3, repo https://github.com/acme/web";
        assert_eq!(pr_refs_in(text), vec!["acme/web#12"]);
        assert_eq!(
            pr_refs_in("[a](https://github.com/o/a/pull/1) and <https://github.com/o/b/pull/2>"),
            vec!["o/a#1", "o/b#2"]
        );
    }

    #[test]
    fn finds_short_refs() {
        assert_eq!(
            pr_refs_in("Review PR chemico-platform/pile-app#973 ([Backend][#962] fix(forge): …)"),
            vec!["chemico-platform/pile-app#973"]
        );
        assert_eq!(
            pr_refs_in("`Acme/Web#12`, then acme/web#12. Also o/r#3:"),
            vec!["acme/web#12", "o/r#3"]
        );
        for none in [
            "PR #12",
            "web#12",
            "#962",
            "src/a.rs#L3",
            "acme/web#x",
            "a/b/c#1",
        ] {
            assert!(pr_refs_in(none).is_empty(), "{none}");
        }
    }

    #[test]
    fn repo_refs() {
        let r = |o: &str, n: &str| Some((o.to_string(), n.to_string()));
        assert_eq!(
            repo_ref("chemico-platform/pile-app"),
            r("chemico-platform", "pile-app")
        );
        assert_eq!(repo_ref("https://github.com/acme/web/"), r("acme", "web"));
        assert_eq!(
            repo_ref("https://github.com/acme/web.git"),
            r("acme", "web")
        );
        for bad in ["chemico", "", "a/b/c", "acme/web#3", "my project/x"] {
            assert_eq!(repo_ref(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod find_mention_tests {
    use super::find_mention;
    use crate::github_mentions::tests::item;
    use serde_json::json;

    #[test]
    fn by_key_or_by_a_unique_ref() {
        let items = vec![
            item(json!({})),
            item(json!({ "key": "a1:2", "repo": "web", "number": 3 })),
            item(json!({ "key": "a2:2", "account_id": "a2", "repo": "web", "number": 3 })),
        ];
        assert_eq!(find_mention(&items, "a1:2").unwrap().key, "a1:2");
        assert_eq!(find_mention(&items, "Org/API#7").unwrap().key, "a1:1");
        assert!(find_mention(&items, "org/web#3")
            .unwrap_err()
            .starts_with("ambiguous"));
        assert!(find_mention(&items, "org/web#9")
            .unwrap_err()
            .starts_with("unknown"));
    }
}

#[cfg(test)]
mod model_list_tests {
    use super::{CLAUDE_MODELS, CODEX_MODELS};

    /// The `value: '…'` ids of one engine's list in `src/lib/engineOptions.ts`.
    fn frontend_ids(engine: &str) -> Vec<String> {
        let src = include_str!("../../../src/lib/engineOptions.ts");
        let start = src
            .find("export const MODEL_OPTIONS")
            .expect("MODEL_OPTIONS");
        let block = &src[start..];
        let block = &block[block.find(&format!("{engine}: [")).expect("engine list")..];
        // The list closes on a line of its own (ids like `…[1m]` hold brackets).
        let block = &block[..block.find("\n  ],").expect("list end")];
        block
            .split("value: '")
            .skip(1)
            .filter_map(|s| s.split('\'').next())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn curated_lists_match_the_frontend() {
        let claude: Vec<String> = CLAUDE_MODELS.iter().map(|(id, _)| id.to_string()).collect();
        assert_eq!(claude, frontend_ids("claude"));
        let codex: Vec<String> = CODEX_MODELS.iter().map(|id| id.to_string()).collect();
        assert_eq!(codex, frontend_ids("codex"));
    }
}
