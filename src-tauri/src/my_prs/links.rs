//! Sessions linked to the user's PRs (`run_pr_links`).
//!
//! A link comes from one of three places:
//! - `created`: a run's `gh pr create` printed the PR's URL ([`PrCreateWatch`],
//!   fed by the drain of every run — Codex output is Claude-shaped too);
//! - `branch`: a run worked in the worktree of the PR's head branch
//!   ([`link_branches`], after each fetch);
//! - `manual`: the user linked it, or "Address feedback" started it.
//!
//! An unlinked row is kept (`unlinked_at`) so the detection doesn't bring the
//! same session back.

use super::types::{MyPrItem, MyPrSession};
use crate::db::Db;
use crate::runs::RunRegistry;
use serde_json::Value;
use sqlx::Row;
use std::collections::HashSet;

/// A PR on GitHub: owner and repo lowercased.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PrRef {
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

impl PrRef {
    pub fn new(owner: &str, repo: &str, number: u64) -> PrRef {
        PrRef {
            owner: owner.to_lowercase(),
            repo: repo.to_lowercase(),
            number,
        }
    }
}

/// Every `https://github.com/<owner>/<repo>/pull/<n>` in `text`, once each.
pub fn pr_urls(text: &str) -> Vec<PrRef> {
    const PREFIX: &str = "https://github.com/";
    let mut out: Vec<PrRef> = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(PREFIX) {
        rest = &rest[at + PREFIX.len()..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')))
            .unwrap_or(rest.len());
        let mut parts = rest[..end].split('/');
        let (Some(owner), Some(repo), Some("pull"), Some(number)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let valid = |s: &str| !s.is_empty() && !s.starts_with('.');
        let Ok(number) = number.parse::<u64>() else {
            continue;
        };
        if valid(owner) && valid(repo) && number > 0 {
            let pr = PrRef::new(owner, repo, number);
            if !out.contains(&pr) {
                out.push(pr);
            }
        }
    }
    out
}

/// A shell command line as simple commands (lists of words): quotes and
/// backslashes are honoured, `;` `&` `|` `(` `)` and line breaks end a command.
/// Enough to tell which program each command runs — no expansion.
fn simple_commands(line: &str) -> Vec<Vec<String>> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut chars = line.chars();
    let push = |commands: &mut Vec<Vec<String>>, word: &mut Option<String>| {
        if let Some(w) = word.take() {
            commands.last_mut().expect("never empty").push(w);
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                let w = word.get_or_insert_with(String::new);
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    w.push(q);
                }
            }
            '"' => {
                let w = word.get_or_insert_with(String::new);
                while let Some(q) = chars.next() {
                    match q {
                        '"' => break,
                        '\\' => w.extend(chars.next()),
                        _ => w.push(q),
                    }
                }
            }
            '\\' => word.get_or_insert_with(String::new).extend(chars.next()),
            ';' | '&' | '|' | '(' | ')' | '\n' => {
                push(&mut commands, &mut word);
                if !commands.last().expect("never empty").is_empty() {
                    commands.push(Vec::new());
                }
            }
            c if c.is_whitespace() => push(&mut commands, &mut word),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    push(&mut commands, &mut word);
    commands.retain(|c| !c.is_empty());
    commands
}

/// The program's name without its directory (`/opt/homebrew/bin/gh` → `gh`).
fn program(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// `gh pr create` as a command of `line` — also behind env assignments, with
/// `gh`'s `-R owner/repo` / `--repo`, or in `sh -c '…'` (Codex wraps commands
/// so) — and never as text inside another command's argument (a commit
/// message mentioning it).
fn creates_pr(line: &str) -> bool {
    simple_commands(line).iter().any(|words| {
        let mut rest = words.iter().map(String::as_str).skip_while(|w| {
            w.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        });
        let Some(first) = rest.next() else {
            return false;
        };
        match program(first) {
            "gh" => {
                // `--repo=o/r` / `-Ro/r` carry their value: dropped whole.
                let mut args = rest
                    .filter(|w| (!w.starts_with("--repo=") && !w.starts_with("-R")) || *w == "-R");
                // Skip global flags before the subcommand (`-R o/r`, `--repo o/r`).
                let mut sub = Vec::new();
                while let Some(w) = args.next() {
                    if w == "-R" || w == "--repo" {
                        args.next();
                    } else if !w.starts_with('-') {
                        sub.push(w);
                        if sub.len() == 2 {
                            break;
                        }
                    }
                }
                sub == ["pr", "create"]
            }
            "sh" | "bash" | "zsh" => {
                let mut rest = rest.peekable();
                while let Some(w) = rest.next() {
                    if w.starts_with('-') && !w.starts_with("--") && w.contains('c') {
                        return rest.next().is_some_and(creates_pr);
                    }
                }
                false
            }
            _ => false,
        }
    })
}

/// The text of a `tool_result` block: a string, or `text` blocks.
fn result_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn blocks<'a>(v: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    let is_kind = v.get("type").and_then(Value::as_str) == Some(kind);
    v.pointer("/message/content")
        .and_then(Value::as_array)
        .filter(|_| is_kind)
        .into_iter()
        .flatten()
}

/// Follows a run's stream: a Bash `tool_use` running `gh pr create`, then its
/// `tool_result` naming the PR's URL. Pure; the drain stores what it returns.
#[derive(Default)]
pub struct PrCreateWatch {
    /// `tool_use` ids of `gh pr create` calls without their result yet.
    pending: HashSet<String>,
}

impl PrCreateWatch {
    /// Note one stream-json event; the PRs a finished `gh pr create` made.
    pub fn see(&mut self, v: &Value) -> Vec<PrRef> {
        for b in blocks(v, "assistant") {
            let is_bash = b.get("type").and_then(Value::as_str) == Some("tool_use")
                && b.get("name").and_then(Value::as_str) == Some("Bash");
            let command = b
                .pointer("/input/command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let (true, Some(id)) = (
                is_bash && creates_pr(command),
                b.get("id").and_then(Value::as_str),
            ) {
                self.pending.insert(id.to_string());
            }
        }
        if self.pending.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for b in blocks(v, "user") {
            if b.get("type").and_then(Value::as_str) != Some("tool_result") {
                continue;
            }
            let Some(id) = b.get("tool_use_id").and_then(Value::as_str) else {
                continue;
            };
            if !self.pending.remove(id) || b.get("is_error").and_then(Value::as_bool) == Some(true)
            {
                continue;
            }
            // `gh pr create` ends its output with the new PR's URL; earlier
            // ones are whatever else it printed (a template, a warning).
            if let Some(pr) = pr_urls(&result_text(b)).pop() {
                if !out.contains(&pr) {
                    out.push(pr);
                }
            }
        }
        out
    }
}

/// Link `run_id` to PRs it created. A link the user removed stays removed.
/// True when a link was added.
pub async fn record_created(db: &Db, run_id: &str, prs: &[PrRef]) -> bool {
    let mut added = false;
    for pr in prs {
        let done = sqlx::query(
            "INSERT OR IGNORE INTO run_pr_links (run_id, owner, repo, pr_number, source, created_at)
             VALUES (?, ?, ?, ?, 'created', ?)",
        )
        .bind(run_id)
        .bind(&pr.owner)
        .bind(&pr.repo)
        .bind(pr.number as i64)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db)
        .await;
        match done {
            Ok(r) => added |= r.rows_affected() > 0,
            Err(e) => tracing::warn!(event = "run_pr_link_failed", error = %e),
        }
    }
    added
}

/// For each PR that never had a linked session: the latest run that worked in
/// the worktree of its head branch (in a project tracking the repo), as
/// `branch`. A PR with any link row — also one the user unlinked — is left
/// alone: the user has decided about it. True when a link was added.
///
/// Matched on the branch the worktree was created with (`worktrees.branch`),
/// not on what is checked out there now: a worktree switched to another
/// branch keeps its old match. A PR from a fork gets no branch link (its head
/// branch lives in another repo, so the owner/repo check never holds).
pub(super) async fn link_branches(db: &Db, items: &[MyPrItem]) -> bool {
    let mut added = false;
    for i in items {
        let Some(branch) = i.head_ref.as_deref().filter(|b| !b.is_empty()) else {
            continue;
        };
        let pr = PrRef::new(&i.owner, &i.repo, i.number);
        let done = sqlx::query(
            "INSERT INTO run_pr_links (run_id, owner, repo, pr_number, source, created_at)
             SELECT r.id, ?1, ?2, ?3, 'branch', ?5
             FROM worktrees w
             JOIN repos rp ON rp.project_id = w.project_id
             JOIN runs r ON r.worktree_path = w.path AND r.project_id = w.project_id
             WHERE w.branch = ?4 AND lower(rp.github_owner) = ?1 AND lower(rp.github_repo) = ?2
               AND NOT EXISTS (SELECT 1 FROM run_pr_links l
                               WHERE l.owner = ?1 AND l.repo = ?2 AND l.pr_number = ?3)
             ORDER BY COALESCE(r.last_activity_at, r.created_at) DESC
             LIMIT 1",
        )
        .bind(&pr.owner)
        .bind(&pr.repo)
        .bind(pr.number as i64)
        .bind(branch)
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(db)
        .await;
        match done {
            Ok(r) => added |= r.rows_affected() > 0,
            Err(e) => tracing::warn!(event = "run_pr_branch_link_failed", error = %e),
        }
    }
    added
}

/// The PR's linked sessions, most relevant first: one that created the PR,
/// then the latest. Status as stored (see [`with_live_status`]).
pub async fn sessions(db: &Db, pr: &PrRef) -> Result<Vec<MyPrSession>, String> {
    let rows = sqlx::query(
        "SELECT l.run_id, l.source, r.project_id, r.status, r.title,
                COALESCE(r.last_activity_at, r.finished_at, r.started_at, r.created_at) AS at
         FROM run_pr_links l JOIN runs r ON r.id = l.run_id
         WHERE l.owner = ? AND l.repo = ? AND l.pr_number = ? AND l.unlinked_at IS NULL
         ORDER BY (l.source = 'created') DESC, at DESC",
    )
    .bind(&pr.owner)
    .bind(&pr.repo)
    .bind(pr.number as i64)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(rows
        .iter()
        .map(|r| MyPrSession {
            run_id: r.get("run_id"),
            project_id: r.get("project_id"),
            status: r.get("status"),
            source: r.get("source"),
            title: r.get("title"),
            at: r.get::<Option<String>, _>("at").unwrap_or_default(),
        })
        .collect())
}

/// A live run is `running`, whatever the DB said when it was read.
pub async fn with_live_status(
    registry: &RunRegistry,
    mut list: Vec<MyPrSession>,
) -> Vec<MyPrSession> {
    let reg = registry.lock().await;
    for s in &mut list {
        if reg.contains_key(&s.run_id) {
            s.status = "running".to_string();
        }
    }
    list
}

/// Fill each item's `session` (the most relevant one, live status).
pub(super) async fn attach_sessions(db: &Db, registry: &RunRegistry, items: &mut [MyPrItem]) {
    for i in items.iter_mut() {
        let pr = PrRef::new(&i.owner, &i.repo, i.number);
        let found = sessions(db, &pr).await.unwrap_or_default();
        i.session = with_live_status(registry, found.into_iter().take(1).collect())
            .await
            .pop();
    }
}

/// Link `run_id` to the PR by hand; it becomes the PR's session (the others
/// are unlinked).
pub async fn link_manual(db: &Db, run_id: &str, pr: &PrRef) -> Result<(), String> {
    let now = chrono::Utc::now().to_rfc3339();
    let mut tx = db.begin().await.map_err(|e| e.to_string())?;
    sqlx::query(
        "UPDATE run_pr_links SET unlinked_at = ?
         WHERE owner = ? AND repo = ? AND pr_number = ? AND run_id != ? AND unlinked_at IS NULL",
    )
    .bind(&now)
    .bind(&pr.owner)
    .bind(&pr.repo)
    .bind(pr.number as i64)
    .bind(run_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO run_pr_links (run_id, owner, repo, pr_number, source, created_at)
         VALUES (?, ?, ?, ?, 'manual', ?)
         ON CONFLICT (run_id, owner, repo, pr_number) DO UPDATE SET source = 'manual', unlinked_at = NULL",
    )
    .bind(run_id)
    .bind(&pr.owner)
    .bind(&pr.repo)
    .bind(pr.number as i64)
    .bind(&now)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

pub async fn unlink(db: &Db, run_id: &str, pr: &PrRef) -> Result<(), String> {
    sqlx::query(
        "UPDATE run_pr_links SET unlinked_at = ?
         WHERE run_id = ? AND owner = ? AND repo = ? AND pr_number = ? AND unlinked_at IS NULL",
    )
    .bind(chrono::Utc::now().to_rfc3339())
    .bind(run_id)
    .bind(&pr.owner)
    .bind(&pr.repo)
    .bind(pr.number as i64)
    .execute(db)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// `body` as a quoted block under a list item.
fn quoted(body: &str) -> String {
    body.trim()
        .lines()
        .map(|l| format!("   > {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The message that asks a session to address the PR's review feedback:
/// changes-requested reviews and people's unresolved threads (path:line +
/// text), to fix, commit and push to the same branch, then sum up per thread.
pub fn feedback_prompt(i: &MyPrItem) -> String {
    let branch = i.head_ref.as_deref().unwrap_or("");
    let mut out = format!(
        "Review feedback on my PR {}/{}#{} \"{}\" ({}){}.\n",
        i.owner,
        i.repo,
        i.number,
        i.title,
        i.html_url,
        if branch.is_empty() {
            String::new()
        } else {
            format!(", branch `{branch}`")
        },
    );
    if !i.change_requests.is_empty() {
        out.push_str("\n## Changes requested\n");
        for (n, r) in i.change_requests.iter().enumerate() {
            out.push_str(&format!("{}. @{}:\n{}\n", n + 1, r.author, quoted(&r.body)));
        }
    }
    let threads: Vec<_> = i.threads.iter().filter(|t| !t.is_bot).collect();
    if !threads.is_empty() {
        out.push_str("\n## Unresolved review threads\n");
        for (n, t) in threads.iter().enumerate() {
            let place = match (&t.path, t.line) {
                (Some(p), Some(l)) => format!("{p}:{l}"),
                (Some(p), None) => p.clone(),
                _ => "(PR conversation)".to_string(),
            };
            let link = t
                .url
                .as_deref()
                .map(|u| format!(" ({u})"))
                .unwrap_or_default();
            out.push_str(&format!(
                "{}. {place} — @{}{link}:\n{}\n",
                n + 1,
                t.author,
                quoted(&t.body)
            ));
        }
        let more = (i.unresolved_count as usize).saturating_sub(threads.len());
        if more > 0 {
            out.push_str(&format!(
                "\n{more} more unresolved thread(s) are not listed here: read them with `gh` before you start.\n"
            ));
        }
    }
    let checkout = if branch.is_empty() {
        format!("`gh pr checkout {}`", i.number)
    } else {
        format!("`{branch}` (e.g. `gh pr checkout {}`)", i.number)
    };
    if i.change_requests.is_empty() && threads.is_empty() {
        out.push_str(&format!(
            "\nThere is no open review feedback right now. Make sure you are on the PR's branch {checkout}, \
             then sum up where the PR stands and wait for my instructions.\n"
        ));
        return out;
    }
    out.push_str(&format!(
        "\nPlease:\n\
         1. Make sure you are on the PR's branch {checkout}.\n\
         2. Fix each point above. Commit and push to the same branch — do not open a new PR.\n\
         3. Reply with a short summary per thread / review: what you changed, or why you left it as is.\n"
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::my_prs::{MyPrActivity, MyPrGroup, MyPrReviewStatus, MyPrThread};
    use serde_json::json;

    fn call(id: &str, command: &str) -> Value {
        json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": id, "name": "Bash", "input": { "command": command } }
        ] } })
    }

    fn result(id: &str, content: Value) -> Value {
        json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "tool_use_id": id, "content": content }
        ] } })
    }

    #[test]
    fn pr_urls_are_read_from_text() {
        assert_eq!(
            pr_urls("Created https://github.com/Acme/Web.app/pull/412\nsee https://github.com/acme/web.app/pull/412."),
            vec![PrRef::new("acme", "web.app", 412)],
        );
        assert_eq!(
            pr_urls("https://github.com/a/b/issues/3 https://github.com/a/b/pull/x"),
            vec![]
        );
        assert_eq!(
            pr_urls("(https://github.com/o-1/r_2/pull/9)"),
            vec![PrRef::new("o-1", "r_2", 9)]
        );
        assert_eq!(
            pr_urls("https://github.com/o/r/pull/0 https://github.com/o/pull/3"),
            vec![]
        );
    }

    #[test]
    fn gh_pr_create_is_a_command() {
        assert!(creates_pr("gh pr create --fill"));
        assert!(creates_pr(
            "git push -u origin HEAD && gh pr create --title x --body y"
        ));
        assert!(creates_pr("/bin/zsh -lc \"gh pr create --draft\""));
        assert!(creates_pr("/opt/homebrew/bin/gh pr create"));
        assert!(creates_pr("GH_PROMPT_DISABLED=1 gh pr create --fill"));
        assert!(creates_pr("gh -R acme/web pr create --fill"));
        assert!(creates_pr("gh --repo acme/web pr create"));
        assert!(creates_pr("gh --repo=acme/web pr create; echo done"));
        assert!(creates_pr("cd /x && (gh pr create --fill)"));
        assert!(creates_pr("bash -c 'git push && gh pr create --fill'"));
        assert!(!creates_pr("gh pr view 3"));
        assert!(!creates_pr("gh pr list"));
        assert!(!creates_pr("sigh pr create"));
        assert!(!creates_pr("echo gh pr create"));
        assert!(!creates_pr("git commit -m \"then run gh pr create\""));
        assert!(!creates_pr("git commit -m 'gh pr create; later'"));
        assert!(!creates_pr("gh issue create"));
    }

    #[test]
    fn a_created_pr_is_seen_once_its_result_is_in() {
        let mut w = PrCreateWatch::default();
        let url = "https://github.com/acme/web/pull/7";
        // Not a create: its URL means nothing.
        assert!(w.see(&call("a", "gh pr view 7")).is_empty());
        assert!(w.see(&result("a", json!(url))).is_empty());
        assert!(w.see(&call("b", "gh pr create --fill")).is_empty());
        // Another tool's result is not this one's.
        assert!(w.see(&result("z", json!(url))).is_empty());
        // Claude: content as text blocks.
        assert_eq!(
            w.see(&result("b", json!([{ "type": "text", "text": url }]))),
            vec![PrRef::new("acme", "web", 7)]
        );
        assert!(w.see(&result("b", json!(url))).is_empty(), "once");
        // Codex (Claude-shaped by sidecar-codex): a plain string, shell-wrapped command.
        w.see(&call("c", "/bin/zsh -lc 'gh pr create --title t --body b'"));
        assert_eq!(
            w.see(&result("c", json!(format!("{url}\n")))),
            vec![PrRef::new("acme", "web", 7)]
        );
        // Only the URL it ends with is the new PR's.
        w.see(&call("e", "gh pr create --fill"));
        let printed =
            "Warning: see https://github.com/acme/web/pull/3\nhttps://github.com/acme/web/pull/8\n";
        assert_eq!(
            w.see(&result("e", json!(printed))),
            vec![PrRef::new("acme", "web", 8)]
        );
        // A failed create links nothing.
        w.see(&call("d", "gh pr create"));
        let mut failed = result(
            "d",
            json!("a pull request already exists: https://github.com/acme/web/pull/7"),
        );
        failed["message"]["content"][0]["is_error"] = json!(true);
        assert!(w.see(&failed).is_empty());
    }

    fn item() -> MyPrItem {
        MyPrItem {
            key: "acme/web#7".into(),
            owner: "acme".into(),
            repo: "web".into(),
            number: 7,
            title: "Fix login".into(),
            html_url: "https://github.com/acme/web/pull/7".into(),
            draft: false,
            created_at: None,
            updated_at: "2026-12-01T00:00:00Z".into(),
            account_label: "work".into(),
            account_id: Some("acc".into()),
            project_name: None,
            group: MyPrGroup::Action,
            review_decision: None,
            ci_state: None,
            conflict: false,
            reviewers: vec![],
            threads: vec![],
            unresolved_count: 0,
            bot_comment_count: 0,
            last_activity: None,
            head_ref: Some("fix/login".into()),
            review_state: MyPrReviewStatus::ChangesRequested,
            change_requests: vec![],
            project_id: None,
            session: None,
        }
    }

    fn thread(
        author: &str,
        is_bot: bool,
        path: Option<&str>,
        line: Option<u64>,
        body: &str,
    ) -> MyPrThread {
        MyPrThread {
            author: author.into(),
            is_bot,
            path: path.map(str::to_string),
            line,
            body: body.into(),
            created_at: "2026-12-01T00:00:00Z".into(),
            url: Some("https://github.com/acme/web/pull/7#r1".into()),
        }
    }

    #[test]
    fn the_feedback_prompt_lists_what_to_fix() {
        let mut i = item();
        i.change_requests = vec![MyPrActivity {
            author: "bob".into(),
            kind: "changes_requested".into(),
            body: "Split this up\nplease".into(),
            at: "2026-12-01T00:00:00Z".into(),
        }];
        i.threads = vec![
            thread("ann", false, Some("src/a.rs"), Some(12), "Off by one?"),
            thread("lint[bot]", true, Some("src/b.rs"), Some(1), "style"),
            thread("cid", false, None, None, "Why?"),
        ];
        i.unresolved_count = 3;
        let p = feedback_prompt(&i);
        assert!(p.contains("acme/web#7 \"Fix login\""));
        assert!(p.contains("branch `fix/login`"));
        assert!(p.contains("1. @bob:\n   > Split this up\n   > please"));
        assert!(p.contains(
            "1. src/a.rs:12 — @ann (https://github.com/acme/web/pull/7#r1):\n   > Off by one?"
        ));
        assert!(p.contains("2. (PR conversation) — @cid"));
        assert!(!p.contains("style"), "bot threads are left out");
        assert!(p.contains("1 more unresolved thread(s)"));
        assert!(p.contains("push to the same branch"));
        assert!(p.contains("summary per thread"));
    }

    #[test]
    fn without_feedback_the_prompt_only_asks_for_the_state() {
        let p = feedback_prompt(&item());
        assert!(p.contains("no open review feedback"));
        assert!(!p.contains("Fix each point"));
    }

    async fn db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for sql in [
            "INSERT INTO projects (id, name, path, created_at) VALUES ('p', 'P', '/p', '2026-01-01')",
            "INSERT INTO repos (id, project_id, name, path, github_owner, github_repo, created_at) VALUES ('rp', 'p', 'web', '/p', 'Acme', 'Web', '2026-01-01')",
            "INSERT INTO worktrees (id, project_id, path, branch, base_ref, created_at) VALUES ('w', 'p', '/p/wt', 'fix/login', 'origin/main', '2026-01-01')",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }
        db
    }

    async fn run(db: &Db, id: &str, at: &str, worktree: Option<&str>) {
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, status, engine, created_at, worktree_path) VALUES (?, 'p', 'session', 'done', 'claude', ?, ?)",
        )
        .bind(id)
        .bind(at)
        .bind(worktree)
        .execute(db)
        .await
        .unwrap();
    }

    fn ids(list: &[MyPrSession]) -> Vec<(&str, &str)> {
        list.iter()
            .map(|s| (s.run_id.as_str(), s.source.as_str()))
            .collect()
    }

    #[tokio::test]
    async fn links_prefer_the_creator_and_unlinked_ones_stay_away() {
        let db = db().await;
        let pr = PrRef::new("Acme", "Web", 7);
        run(&db, "old", "2026-01-02", Some("/p/wt")).await;
        run(&db, "new", "2026-01-03", Some("/p/wt")).await;
        run(&db, "maker", "2026-01-01", None).await;

        // The latest run in the branch's worktree.
        assert!(link_branches(&db, &[item()]).await);
        assert_eq!(ids(&sessions(&db, &pr).await.unwrap()), [("new", "branch")]);
        // Already linked: no second branch link.
        link_branches(&db, &[item()]).await;
        assert_eq!(sessions(&db, &pr).await.unwrap().len(), 1);

        record_created(&db, "maker", std::slice::from_ref(&pr)).await;
        assert_eq!(
            ids(&sessions(&db, &pr).await.unwrap()),
            [("maker", "created"), ("new", "branch")]
        );

        // Unlinked: neither detection brings it back, nor links another run
        // of the branch's worktree — the user decided about this PR.
        unlink(&db, "maker", &pr).await.unwrap();
        assert!(!record_created(&db, "maker", std::slice::from_ref(&pr)).await);
        unlink(&db, "new", &pr).await.unwrap();
        assert!(!link_branches(&db, &[item()]).await);
        assert!(sessions(&db, &pr).await.unwrap().is_empty());

        // By hand: it becomes the PR's only session, even one unlinked before.
        link_manual(&db, "new", &pr).await.unwrap();
        assert_eq!(ids(&sessions(&db, &pr).await.unwrap()), [("new", "manual")]);

        // Live wins over the DB.
        let registry = crate::runs::new_registry();
        let mut items = [item()];
        attach_sessions(&db, &registry, &mut items).await;
        let s = items[0].session.as_ref().unwrap();
        assert_eq!(
            (s.run_id.as_str(), s.status.as_str(), s.project_id.as_str()),
            ("new", "done", "p")
        );

        // Deleting the run drops its links.
        sqlx::query("DELETE FROM runs WHERE id = 'new'")
            .execute(&db)
            .await
            .unwrap();
        assert!(sessions(&db, &pr).await.unwrap().is_empty());
    }
}
