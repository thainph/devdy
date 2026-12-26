use crate::db::Db;
use crate::github;
use crate::gitlab;
use crate::secrets;

use serde::Serialize;
use std::fs;
use std::path::Path;
use tauri::State;
use uuid::Uuid;

#[derive(Debug, Serialize, Clone)]
pub struct RunRecord {
    pub id: String,
    pub project_id: String,
    pub repo_id: Option<String>,
    pub run_type: String,
    pub ref_number: Option<i64>,
    pub status: String,
    pub engine: String,
    /// Model the run executes with, resolved at every spawn (its pin, else the
    /// Settings model for its engine). `None` until the run has started, or when
    /// the engine used its own default. Lets History/composer show the applied model.
    #[serde(default)]
    pub model: Option<String>,
    /// Model pinned on this run (`set_run_model_pin`); `None` = follows Settings.
    #[serde(default)]
    pub model_pin: Option<String>,
    pub input_path: Option<String>,
    pub output_path: Option<String>,
    pub session_id: Option<String>,
    pub claude_account_id: Option<String>,
    /// Codex account the run's last spawn used (NULL once that account is
    /// deleted, or for runs on the global `~/.codex`).
    #[serde(default)]
    pub codex_account_id: Option<String>,
    /// Codex account the run's thread lives under — resumes always go back to
    /// it. Kept after the account is deleted (the run then can't resume:
    /// `codex_account_missing`).
    #[serde(default)]
    pub codex_account_origin: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub created_at: String,
    /// Last time this session was worked on — start/resume, a follow-up turn, a
    /// finished turn, or a transcript touched outside Devdy. Drives the History
    /// order. Null when nothing has happened since the row was created; readers
    /// fall back to finished_at / started_at / created_at.
    #[serde(default)]
    pub last_activity_at: Option<String>,
    /// Human label for the run. Null for issue/PR runs (UI derives "Issue #N");
    /// set for standalone `session` runs from the first user message.
    pub title: Option<String>,
    /// Pinned runs sort to the top of the History list.
    #[serde(default)]
    pub pinned: bool,
    /// 1-based position inside the project's pinned group (manual order; 0 when
    /// unpinned). Pinned runs sort by it, never by activity.
    #[serde(default)]
    pub pin_order: i64,
    /// Protected runs are skipped by "Clear all" so an important session
    /// survives a bulk cleanup. Independent of `pinned`.
    #[serde(default)]
    pub protected: bool,
    /// Orchestration role of the run. `Some("conductor")` marks a session that
    /// drives worker sessions; `None` for an ordinary session or an issue/PR run.
    /// Lets the History list flag conductors without a per-row lookup.
    #[serde(default)]
    pub role: Option<String>,
    /// Id of the conductor run that spawned this session, when it is a worker.
    /// `None` for standalone sessions, conductors, and issue/PR runs. Lets the
    /// History list nest workers under their conductor without a per-row lookup.
    #[serde(default)]
    pub conductor_run_id: Option<String>,
    /// Branch of the worktree the session works in; `None` when it runs in the
    /// project root.
    #[serde(default)]
    pub worktree_branch: Option<String>,
    /// The fetched issue/PR's own title (from its task file's frontmatter);
    /// `None` for sessions. Only the fetch/refetch/`list_runs` endpoints fill it.
    #[serde(default)]
    pub ref_title: Option<String>,
    /// The fetched issue/PR's author login; `None` for sessions or when unknown.
    #[serde(default)]
    pub ref_author: Option<String>,
    /// Finished after the user last saw it (`seen_at`, shared with the Remote
    /// Control Inbox and the Dashboard). Only `list_runs` computes it; a run
    /// just created / fetched is never unread.
    #[serde(default)]
    pub unread: bool,
}

/// Title + author of a fetched issue/PR, read back from its task file's
/// frontmatter (the same block `build_*_markdown` writes). Blank / "unknown"
/// values come back as `None`.
fn ref_meta(md: &str) -> (Option<String>, Option<String>) {
    let clean = |v: Option<String>| v.filter(|s| !s.is_empty() && s != "unknown");
    (
        clean(parse_frontmatter_str(md, "title")),
        clean(parse_frontmatter_str(md, "author")),
    )
}

/// Repo identity loaded from the `repos` row, used to branch fetch by provider
/// (FR-005/BR-001) and to build the `repo_slug` task directory (BR-008).
struct RepoIdentity {
    id: String,
    provider: String,
    github_owner: Option<String>,
    github_repo: Option<String>,
    gitlab_project_path: Option<String>,
    gitlab_project_id: Option<i64>,
}

impl RepoIdentity {
    /// `<owner_or_namespace>`/`<repo>` pair used to build the repo_slug.
    /// For GitHub uses owner/repo; for GitLab splits `namespace/project` from
    /// the stored path (last segment = repo, the rest = namespace).
    fn slug_owner_repo(&self) -> (String, String) {
        match self.provider.as_str() {
            "gitlab" => {
                let path = self.gitlab_project_path.clone().unwrap_or_default();
                match path.rsplit_once('/') {
                    Some((ns, proj)) => (ns.to_string(), proj.to_string()),
                    None => (String::new(), path),
                }
            }
            _ => (
                self.github_owner.clone().unwrap_or_default(),
                self.github_repo.clone().unwrap_or_default(),
            ),
        }
    }

    fn slug(&self) -> String {
        let (owner, repo) = self.slug_owner_repo();
        gitlab::repo_slug(&self.provider, &owner, &repo, &self.id)
    }
}

/// Load a repo's provider identity from the DB.
async fn load_repo_identity(db: &Db, repo_id: &str) -> Result<RepoIdentity, String> {
    use sqlx::Row;
    let row = sqlx::query(
        "SELECT id, provider, github_owner, github_repo, gitlab_project_path, gitlab_project_id FROM repos WHERE id = ?",
    )
    .bind(repo_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;
    Ok(RepoIdentity {
        id: row.get("id"),
        // Older rows may predate the column; treat NULL/empty as github (BR-001).
        provider: row
            .get::<Option<String>, _>("provider")
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "github".to_string()),
        github_owner: row.get("github_owner"),
        github_repo: row.get("github_repo"),
        gitlab_project_path: row.get("gitlab_project_path"),
        gitlab_project_id: row.get("gitlab_project_id"),
    })
}

/// Build a GitLab REST client for a project's linked GitLab account (SEC-001/002).
/// Resolves host from the account and the PAT from the Keychain at call time.
async fn gitlab_client_for(
    db: &Db,
    project_id: &str,
    repo: &RepoIdentity,
) -> Result<gitlab::GitlabClient, String> {
    use sqlx::Row;
    let row = sqlx::query("SELECT gitlab_account_id FROM projects WHERE id = ?")
        .bind(project_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    let account_id: Option<String> = row.get("gitlab_account_id");
    let account_id = account_id.filter(|s| !s.is_empty()).ok_or(
        "Chưa cấu hình GitLab account cho project. Hãy link account trong cài đặt project.",
    )?;

    let acc_row = sqlx::query("SELECT host FROM gitlab_accounts WHERE id = ?")
        .bind(&account_id)
        .fetch_one(db)
        .await
        .map_err(|_| "Không tìm thấy GitLab account đã link.".to_string())?;
    let host: Option<String> = acc_row.get("host");

    let pat = secrets::get_gitlab_account_pat(&account_id)
        .map_err(|_| "GitLab account chưa có PAT. Hãy nhập lại token trong cài đặt.".to_string())?;

    gitlab::GitlabClient::new(
        host.as_deref(),
        repo.gitlab_project_id,
        repo.gitlab_project_path.as_deref(),
        pat,
    )
}

/// Returns true if a GitHub user account should be treated as a bot and
/// therefore excluded from fetched comments. Catches:
/// - accounts GitHub itself marks with `type == "Bot"` (GitHub Apps)
/// - login suffix `[bot]` (e.g. `dependabot[bot]`, `coderabbitai[bot]`)
/// - well-known review bots that post via PAT under a normal user account
pub(crate) fn is_bot_user(login: &str, user_type: &str) -> bool {
    if user_type.eq_ignore_ascii_case("Bot") {
        return true;
    }
    let lower = login.to_ascii_lowercase();
    if lower.ends_with("[bot]") {
        return true;
    }
    matches!(
        lower.as_str(),
        "coderabbitai"
            | "claude"
            | "claude-bot"
            | "github-actions"
            | "dependabot"
            | "renovate"
            | "codecov"
            | "sonarcloud"
            | "greptileai"
            | "sweep-ai"
    )
}

/// Human-readable label for a PR review's state.
fn review_state_label(state: Option<octocrab::models::pulls::ReviewState>) -> &'static str {
    use octocrab::models::pulls::ReviewState::*;
    match state {
        Some(Approved) => "approved these changes",
        Some(ChangesRequested) => "requested changes",
        Some(Commented) => "commented",
        Some(Dismissed) => "dismissed their review",
        Some(Pending) => "pending review",
        Some(Open) => "review",
        None => "review",
        _ => "review",
    }
}

/// A GitHub API error as text: `GitHub API <status>: <message>` (octocrab's own
/// Display is only the variant name, "GitHub"), or the first line of a
/// transport error (its backtrace dropped). Never carries the token.
pub(crate) fn github_error(e: octocrab::Error) -> String {
    match &e {
        octocrab::Error::GitHub { source, .. } => {
            format!(
                "GitHub API {}: {}",
                source.status_code.as_u16(),
                source.message
            )
        }
        _ => format!(
            "GitHub request failed: {}",
            e.to_string().lines().next().unwrap_or_default()
        ),
    }
}

/// Fetch an issue + its human comments from GitHub and render the task markdown.
/// Shared by `fetch_issue` (new run) and `refetch_run` (overwrite in place).
async fn build_issue_markdown(
    client: &octocrab::Octocrab,
    owner: &str,
    repo: &str,
    issue_number: u64,
) -> Result<String, String> {
    // Fetch issue
    let issue = client
        .issues(owner, repo)
        .get(issue_number)
        .await
        .map_err(github_error)?;

    // Fetch comments
    let comments = client
        .issues(owner, repo)
        .list_comments(issue_number)
        .per_page(100)
        .send()
        .await
        .map_err(github_error)?;

    // Build markdown content
    let mut md = format!(
        "---\nissue: {}\ntitle: {}\nauthor: {}\ncreated: {}\nlabels: {}\nfetched_at: {}\n---\n\n# {}\n\n{}\n\n",
        issue_number,
        issue.title.as_str(),
        issue.user.login.as_str(),
        issue.created_at.to_string(),
        issue.labels.iter().map(|l| l.name.clone()).collect::<Vec<_>>().join(", "),
        chrono::Utc::now().to_rfc3339(),
        issue.title.as_str(),
        issue.body.as_deref().unwrap_or(""),
    );

    for comment in &comments.items {
        if is_bot_user(comment.user.login.as_str(), comment.user.r#type.as_str()) {
            continue;
        }
        md.push_str(&format!(
            "---\n\n**Comment by {}** ({})\n\n{}\n\n",
            comment.user.login.as_str(),
            comment.created_at.to_string(),
            comment.body.as_deref().unwrap_or(""),
        ));
    }

    Ok(md)
}

#[tauri::command]
pub async fn fetch_issue(
    db: State<'_, Db>,
    project_id: String,
    repo_id: String,
    issue_number: u64,
    github_account_id: Option<String>,
) -> Result<RunRecord, String> {
    fetch_issue_inner(
        db.inner(),
        project_id,
        repo_id,
        issue_number,
        github_account_id,
    )
    .await
}

/// [`fetch_issue`] for callers holding the pool (Remote Control's `run_fetch`).
pub async fn fetch_issue_inner(
    db: &Db,
    project_id: String,
    repo_id: String,
    issue_number: u64,
    github_account_id: Option<String>,
) -> Result<RunRecord, String> {
    use sqlx::Row;

    // Optional GitHub account to pin the run to (GitHub Mentions passes the
    // account that was tagged); blank = the project's default account.
    let github_account_id = github_account_id
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty());
    if let Some(account_id) = &github_account_id {
        let exists = sqlx::query("SELECT 1 FROM github_accounts WHERE id = ?")
            .bind(account_id)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?;
        if exists.is_none() {
            return Err("GitHub account not found".to_string());
        }
    }

    let project_row = sqlx::query("SELECT path FROM projects WHERE id = ?")
        .bind(&project_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    let project_path: String = project_row.get("path");

    let repo = load_repo_identity(db, &repo_id).await?;
    let repo_slug = repo.slug();

    // Branch by provider (FR-005/BR-001). Both branches namespace the task dir
    // by repo_slug (BR-008/AC-10) so distinct repos never collide.
    let md = match repo.provider.as_str() {
        "gitlab" => {
            let client = gitlab_client_for(db, &project_id, &repo).await?;
            client.build_issue_markdown(issue_number).await?
        }
        _ => {
            let owner = repo
                .github_owner
                .clone()
                .ok_or("Repo has no GitHub owner configured")?;
            let gh_repo = repo
                .github_repo
                .clone()
                .ok_or("Repo has no GitHub repo configured")?;
            let client = match &github_account_id {
                Some(account_id) => github::client_for_account(account_id),
                None => github::client_for_project(db, &project_id).await,
            }
            .map_err(|e| e.to_string())?;
            build_issue_markdown(&client, &owner, &gh_repo, issue_number).await?
        }
    };

    let file_path = gitlab::TaskLocation {
        project_path: &project_path,
        repo_slug: &repo_slug,
        provider: &repo.provider,
    }
    .file("analyze_issue", issue_number);
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&file_path, &md).map_err(|e| e.to_string())?;
    let (ref_title, ref_author) = ref_meta(&md);

    // Use the global default engine (per-project engine has been removed).
    let engine = crate::commands::settings::resolve_default_engine(db).await;

    // Insert run record
    let run_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let file_path_str = file_path.to_string_lossy().to_string();
    sqlx::query(
        "INSERT INTO runs (id, project_id, repo_id, type, ref_number, status, engine, input_path, output_path, created_at, ref_title, ref_author, github_account_id) VALUES (?, ?, ?, 'analyze_issue', ?, 'fetched', ?, ?, ?, ?, ?, ?, ?)"
    )
    .bind(&run_id)
    .bind(&project_id)
    .bind(&repo_id)
    .bind(issue_number as i64)
    .bind(&engine)
    .bind(&file_path_str)
    .bind(&file_path_str)
    .bind(&now)
    .bind(&ref_title)
    .bind(&ref_author)
    .bind(&github_account_id)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    Ok(RunRecord {
        id: run_id,
        project_id,
        repo_id: Some(repo_id),
        run_type: "analyze_issue".to_string(),
        ref_number: Some(issue_number as i64),
        status: "fetched".to_string(),
        engine,
        model: None,
        model_pin: None,
        input_path: Some(file_path_str.clone()),
        output_path: Some(file_path_str),
        session_id: None,
        claude_account_id: None,
        codex_account_id: None,
        codex_account_origin: None,
        started_at: None,
        finished_at: None,
        created_at: now,
        last_activity_at: None,
        title: None,
        pinned: false,
        pin_order: 0,
        protected: false,
        role: None,
        conductor_run_id: None,
        worktree_branch: None,
        ref_title,
        ref_author,
        unread: false,
    })
}

/// Query GitHub's GraphQL API for issues linked to a PR via the "Development"
/// section (`closingIssuesReferences`). This covers both keyword-based links
/// (Fixes/Closes/Resolves) and issues linked manually through the PR sidebar.
/// Returns the lowest-numbered linked issue, or `None` if there are none / the
/// query fails.
async fn detect_linked_issue(
    client: &octocrab::Octocrab,
    owner: &str,
    repo: &str,
    pr_number: u64,
) -> Option<u64> {
    let payload = serde_json::json!({
        "query": "query($owner:String!,$repo:String!,$number:Int!){repository(owner:$owner,name:$repo){pullRequest(number:$number){closingIssuesReferences(first:10){nodes{number}}}}}",
        "variables": { "owner": owner, "repo": repo, "number": pr_number as i64 }
    });
    let resp: serde_json::Value = client.graphql(&payload).await.ok()?;
    let nodes = resp
        .pointer("/data/repository/pullRequest/closingIssuesReferences/nodes")?
        .as_array()?;
    nodes
        .iter()
        .filter_map(|n| n.get("number").and_then(|v| v.as_u64()))
        .min()
}

/// Fetch a PR (metadata, diffs, comments, reviews, inline comments) from GitHub
/// and render the task markdown. Also materializes the linked issue's own task
/// file so the `linked_issue_file` reference resolves. Shared by `fetch_pr`
/// (new run) and `refetch_run` (overwrite).
async fn build_pr_markdown(
    client: &octocrab::Octocrab,
    owner: &str,
    repo: &str,
    pr_number: u64,
    linked_issue: Option<u64>,
    allow_missing_issue: bool,
    loc: gitlab::TaskLocation<'_>,
) -> Result<String, String> {
    // Fetch PR
    let pr = client
        .pulls(owner, repo)
        .get(pr_number)
        .await
        .map_err(github_error)?;

    // Resolve linked issue: explicit param > GitHub "Development" linkage (GraphQL).
    // When no issue can be resolved, block with NO_LINKED_ISSUE unless the caller
    // explicitly allows reviewing a PR without a linked issue.
    let linked_issue_number = match linked_issue {
        Some(n) => Some(n),
        None => match detect_linked_issue(client, owner, repo, pr_number).await {
            Some(n) => Some(n),
            None if allow_missing_issue => None,
            None => return Err("NO_LINKED_ISSUE".to_string()),
        },
    };

    // Grouping by issue now lives in the frontmatter instead of the folder
    // layout, so materialize the linked issue's own task file (once) and
    // reference it. Fail-soft: if the issue can't be fetched the reference is
    // simply omitted rather than left dangling.
    let linked_file = match linked_issue_number {
        Some(n) => {
            let path = loc.file("analyze_issue", n);
            if !path.exists() {
                if let Ok(issue_md) = build_issue_markdown(client, owner, repo, n).await {
                    if let Some(parent) = path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let _ = fs::write(&path, issue_md);
                }
            }
            loc.linked_issue_reference(n)
        }
        None => None,
    };

    // Build markdown
    let mut md = format!(
        "---\npr: {}\nlinked_issue: {}\nlinked_issue_file: {}\ntitle: {}\nauthor: {}\nbase: {}\nhead: {}\nhead_sha: {}\ncreated: {}\nfetched_at: {}\n---\n\n# {}\n\n{}\n\n",
        pr_number,
        linked_issue_number.map(|n| n.to_string()).unwrap_or_else(|| "none".to_string()),
        linked_file.as_deref().unwrap_or("none"),
        pr.title.as_deref().unwrap_or(""),
        pr.user.as_ref().map(|u| u.login.as_str()).unwrap_or("unknown"),
        pr.base.ref_field,
        pr.head.ref_field,
        pr.head.sha,
        pr.created_at.map(|d| d.to_string()).unwrap_or_default(),
        chrono::Utc::now().to_rfc3339(),
        pr.title.as_deref().unwrap_or(""),
        pr.body.as_deref().unwrap_or(""),
    );

    // Fetch files changed
    match client.pulls(owner, repo).list_files(pr_number).await {
        Ok(files) => {
            md.push_str("## Files Changed\n\n");
            for file in &files.items {
                md.push_str(&format!(
                    "- `{}` (+{} -{}) [{:?}]\n",
                    file.filename, file.additions, file.deletions, file.status,
                ));
            }
            md.push('\n');

            md.push_str("## Diffs\n\n");
            for file in &files.items {
                if let Some(patch) = &file.patch {
                    md.push_str(&format!(
                        "### `{}`\n\n```diff\n{}\n```\n\n",
                        file.filename, patch
                    ));
                }
            }
        }
        Err(e) => {
            md.push_str(&format!(
                "## Files Changed\n\n(Error fetching files: {})\n\n",
                e
            ));
        }
    }

    // Fetch issue (general / conversation) comments — paginated.
    match client
        .issues(owner, repo)
        .list_comments(pr_number)
        .per_page(100)
        .send()
        .await
    {
        Ok(first_page) => {
            let all = match client.all_pages(first_page).await {
                Ok(items) => items,
                Err(_) => Vec::new(),
            };
            let human_comments: Vec<_> = all
                .iter()
                .filter(|c| !is_bot_user(c.user.login.as_str(), c.user.r#type.as_str()))
                .collect();
            if !human_comments.is_empty() {
                md.push_str("## Comments\n\n");
                for comment in human_comments {
                    md.push_str(&format!(
                        "**{}** ({}): {}\n\n",
                        comment.user.login.as_str(),
                        comment.created_at.to_string(),
                        comment.body.as_deref().unwrap_or(""),
                    ));
                }
            }
        }
        Err(_) => {}
    }

    // Fetch PR reviews (the "pullrequestreview-*" entries: summary body +
    // APPROVE / REQUEST_CHANGES state) — paginated.
    if let Ok(first_page) = client
        .pulls(owner, repo)
        .list_reviews(pr_number)
        .per_page(100)
        .send()
        .await
    {
        let reviews = client.all_pages(first_page).await.unwrap_or_default();
        let mut rendered = String::new();
        for review in &reviews {
            // user is Option<Author>; skip bots and accounts we can't resolve.
            let Some(user) = review.user.as_ref() else {
                continue;
            };
            if is_bot_user(user.login.as_str(), user.r#type.as_str()) {
                continue;
            }
            let body = review.body.as_deref().unwrap_or("").trim();
            let is_decision = matches!(
                review.state,
                Some(octocrab::models::pulls::ReviewState::Approved)
                    | Some(octocrab::models::pulls::ReviewState::ChangesRequested)
                    | Some(octocrab::models::pulls::ReviewState::Dismissed)
            );
            // Skip empty "commented"/"pending" reviews — those are just
            // containers for inline comments, which we render separately below.
            if body.is_empty() && !is_decision {
                continue;
            }
            let when = review
                .submitted_at
                .map(|d| d.to_string())
                .unwrap_or_default();
            rendered.push_str(&format!(
                "**{}** {} ({})\n\n",
                user.login.as_str(),
                review_state_label(review.state),
                when,
            ));
            if !body.is_empty() {
                rendered.push_str(body);
                rendered.push_str("\n\n");
            }
        }
        if !rendered.is_empty() {
            md.push_str("## Reviews\n\n");
            md.push_str(&rendered);
        }
    }

    // Fetch inline review comments (comments anchored to specific lines of the
    // diff) — paginated.
    if let Ok(first_page) = client
        .pulls(owner, repo)
        .list_comments(Some(pr_number))
        .per_page(100)
        .send()
        .await
    {
        let comments = client.all_pages(first_page).await.unwrap_or_default();
        let mut rendered = String::new();
        for comment in &comments {
            let login = comment
                .user
                .as_ref()
                .map(|u| u.login.as_str())
                .unwrap_or("unknown");
            let user_type = comment
                .user
                .as_ref()
                .map(|u| u.r#type.as_str())
                .unwrap_or("");
            if is_bot_user(login, user_type) {
                continue;
            }
            let line = comment.line.or(comment.original_line);
            let location = match line {
                Some(n) => format!("`{}:{}`", comment.path, n),
                None => format!("`{}`", comment.path),
            };
            rendered.push_str(&format!(
                "**{}** on {} ({}):\n\n{}\n\n",
                login,
                location,
                comment.created_at.to_string(),
                comment.body.trim(),
            ));
        }
        if !rendered.is_empty() {
            md.push_str("## Inline Review Comments\n\n");
            md.push_str(&rendered);
        }
    }

    Ok(md)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn fetch_pr(
    db: State<'_, Db>,
    project_id: String,
    repo_id: String,
    pr_number: u64,
    linked_issue: Option<u64>,
    allow_missing_issue: Option<bool>,
    title: Option<String>,
    github_account_id: Option<String>,
) -> Result<RunRecord, String> {
    fetch_pr_inner(
        db.inner(),
        project_id,
        repo_id,
        pr_number,
        linked_issue,
        allow_missing_issue,
        title,
        github_account_id,
    )
    .await
}

/// [`fetch_pr`] for callers holding the pool (Remote Control's `run_fetch`).
#[allow(clippy::too_many_arguments)]
pub async fn fetch_pr_inner(
    db: &Db,
    project_id: String,
    repo_id: String,
    pr_number: u64,
    linked_issue: Option<u64>,
    allow_missing_issue: Option<bool>,
    title: Option<String>,
    github_account_id: Option<String>,
) -> Result<RunRecord, String> {
    fetch_pr_run(
        db,
        PR_REVIEW_RUN,
        project_id,
        repo_id,
        pr_number,
        linked_issue,
        allow_missing_issue,
        title,
        github_account_id,
    )
    .await
}

/// Run type of a PR review (the PR Inbox's "AI review").
pub const PR_REVIEW_RUN: &str = "review_pr";
/// Run type of a session fixing the review feedback on the user's own PR
/// (My PRs "Address feedback"). Never a review: the PR Inbox and its review
/// lookups only ever read `review_pr`.
pub const PR_FIX_RUN: &str = "pr_fix";

/// [`fetch_pr_inner`] creating a run of `run_type` ([`PR_REVIEW_RUN`] or
/// [`PR_FIX_RUN`]); both share the PR's task file.
#[allow(clippy::too_many_arguments)]
pub async fn fetch_pr_run(
    db: &Db,
    run_type: &str,
    project_id: String,
    repo_id: String,
    pr_number: u64,
    linked_issue: Option<u64>,
    allow_missing_issue: Option<bool>,
    title: Option<String>,
    github_account_id: Option<String>,
) -> Result<RunRecord, String> {
    use sqlx::Row;
    if run_type != PR_REVIEW_RUN && run_type != PR_FIX_RUN {
        return Err(format!("Not a PR run type: {run_type}"));
    }

    // Optional GitHub account to pin this review run to (the PR inbox passes the
    // account that was asked to review). Must be a configured account; blank =
    // no pin, so the run resolves the project's default account.
    let github_account_id = github_account_id
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty());
    if let Some(account_id) = &github_account_id {
        let exists = sqlx::query("SELECT 1 FROM github_accounts WHERE id = ?")
            .bind(account_id)
            .fetch_optional(db)
            .await
            .map_err(|e| e.to_string())?;
        if exists.is_none() {
            return Err("GitHub account not found".to_string());
        }
    }

    let project_row = sqlx::query("SELECT path FROM projects WHERE id = ?")
        .bind(&project_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    let project_path: String = project_row.get("path");

    let repo = load_repo_identity(db, &repo_id).await?;
    let repo_slug = repo.slug();

    let allow_missing_issue = allow_missing_issue.unwrap_or(false);
    // Optional initial title (e.g. the PR inbox labels a review with its author);
    // blank means "no title", letting the UI fall back to "PR #N".
    let title = title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    let loc = gitlab::TaskLocation {
        project_path: &project_path,
        repo_slug: &repo_slug,
        provider: &repo.provider,
    };

    // Branch by provider (FR-005/BR-001).
    let md = match repo.provider.as_str() {
        "gitlab" => {
            let client = gitlab_client_for(db, &project_id, &repo).await?;
            client
                .build_mr_markdown(pr_number, linked_issue, allow_missing_issue, loc)
                .await?
        }
        _ => {
            let owner = repo
                .github_owner
                .clone()
                .ok_or("Repo has no GitHub owner configured")?;
            let gh_repo = repo
                .github_repo
                .clone()
                .ok_or("Repo has no GitHub repo configured")?;
            let client = match &github_account_id {
                Some(account_id) => github::client_for_account(account_id),
                None => github::client_for_project(db, &project_id).await,
            }
            .map_err(|e| e.to_string())?;
            build_pr_markdown(
                &client,
                &owner,
                &gh_repo,
                pr_number,
                linked_issue,
                allow_missing_issue,
                loc,
            )
            .await?
        }
    };

    let file_path = loc.file(run_type, pr_number);
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&file_path, &md).map_err(|e| e.to_string())?;
    let (ref_title, ref_author) = ref_meta(&md);

    let engine = crate::commands::settings::resolve_default_engine(db).await;

    let run_id = Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    let file_path_str = file_path.to_string_lossy().to_string();
    sqlx::query(
        "INSERT INTO runs (id, project_id, repo_id, type, ref_number, status, engine, input_path, output_path, created_at, title, github_account_id, ref_title, ref_author) VALUES (?, ?, ?, ?, ?, 'fetched', ?, ?, ?, ?, ?, ?, ?, ?)"
    )
    .bind(&run_id)
    .bind(&project_id)
    .bind(&repo_id)
    .bind(run_type)
    .bind(pr_number as i64)
    .bind(&engine)
    .bind(&file_path_str)
    .bind(&file_path_str)
    .bind(&now)
    .bind(&title)
    .bind(&github_account_id)
    .bind(&ref_title)
    .bind(&ref_author)
    .execute(db)
    .await
    .map_err(|e| e.to_string())?;

    Ok(RunRecord {
        id: run_id,
        project_id,
        repo_id: Some(repo_id),
        run_type: run_type.to_string(),
        ref_number: Some(pr_number as i64),
        status: "fetched".to_string(),
        engine,
        model: None,
        model_pin: None,
        input_path: Some(file_path_str.clone()),
        output_path: Some(file_path_str),
        session_id: None,
        claude_account_id: None,
        codex_account_id: None,
        codex_account_origin: None,
        started_at: None,
        finished_at: None,
        created_at: now,
        last_activity_at: None,
        title,
        pinned: false,
        pin_order: 0,
        protected: false,
        role: None,
        conductor_run_id: None,
        worktree_branch: None,
        ref_title,
        ref_author,
        unread: false,
    })
}

/// Re-fetch fresh PR/issue content from GitHub for an EXISTING run and overwrite
/// its input markdown file in place. The run record, its AI output, and session
/// are left untouched — so the user keeps the existing result and can continue
/// working with the refreshed context. Returns the run record, whose
/// `input_path` may have moved if the run still used the pre-canonical layout.
#[tauri::command]
pub async fn refetch_run(db: State<'_, Db>, run_id: String) -> Result<RunRecord, String> {
    refetch_run_inner(db.inner(), run_id).await
}

/// [`refetch_run`] for callers holding the pool (Remote Control's `run_refetch`).
pub async fn refetch_run_inner(db: &Db, run_id: String) -> Result<RunRecord, String> {
    use sqlx::Row;

    let row = sqlx::query(
        "SELECT id, project_id, repo_id, type, ref_number, status, engine, model, model_pin, input_path, output_path, session_id, claude_account_id, codex_account_id, codex_account_origin, github_account_id, started_at, finished_at, created_at, last_activity_at, title, pinned, pin_order, protected FROM runs WHERE id = ?",
    )
    .bind(&run_id)
    .fetch_one(db)
    .await
    .map_err(|e| e.to_string())?;

    let project_id: String = row.get("project_id");
    let repo_id: Option<String> = row.get("repo_id");
    let run_type: String = row.get("type");
    let ref_number: Option<i64> = row.get("ref_number");
    let input_path: Option<String> = row.get("input_path");

    let repo_id_val = repo_id.clone().ok_or("Run has no repository configured")?;
    let ref_num = ref_number.ok_or("Run has no issue/PR number")? as u64;
    let input_path_val = input_path
        .clone()
        .ok_or("Run has no input file to refresh")?;

    if !matches!(run_type.as_str(), "analyze_issue" | "review_pr" | "pr_fix") {
        return Err(format!("Cannot re-fetch a run of type '{}'", run_type));
    }

    let project_row = sqlx::query("SELECT path FROM projects WHERE id = ?")
        .bind(&project_id)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    let project_path: String = project_row.get("path");

    let repo = load_repo_identity(db, &repo_id_val).await?;
    let repo_slug = repo.slug();

    // Lazy migration off the old `issue-<linked>/pr-<n>.md` layout: move the file
    // to its canonical identity-derived path and repoint every run that referenced
    // it. Runs that are never re-fetched simply stay where they are.
    let loc = gitlab::TaskLocation {
        project_path: &project_path,
        repo_slug: &repo_slug,
        provider: &repo.provider,
    };
    let canonical = loc.file(&run_type, ref_num);
    let canonical_str = canonical.to_string_lossy().to_string();
    if Path::new(&input_path_val) != canonical.as_path() {
        if let Some(parent) = canonical.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let _ = fs::rename(&input_path_val, &canonical);
        let _ = sqlx::query("UPDATE runs SET input_path = ? WHERE input_path = ?")
            .bind(&canonical_str)
            .bind(&input_path_val)
            .execute(db)
            .await;
        // Only 'fetched' runs still point output_path at the markdown; once a run
        // has executed it points at its log, which must not be rewritten.
        let _ = sqlx::query("UPDATE runs SET output_path = ? WHERE output_path = ?")
            .bind(&canonical_str)
            .bind(&input_path_val)
            .execute(db)
            .await;
        // The old `issue-<n>/` folder may now be empty; drop it if so.
        if let Some(parent) = Path::new(&input_path_val).parent() {
            let _ = fs::remove_dir(parent);
        }
    }

    // Reuse the linked issue from the existing frontmatter so the refresh never
    // re-derives the linkage or hits NO_LINKED_ISSUE.
    let existing = fs::read_to_string(&canonical).unwrap_or_default();
    let linked = parse_frontmatter_u64(&existing, "linked_issue");

    // Provider derived from the run's repo (BR-007). Refetch overwrites the
    // canonical file in place; run record/output/session stay untouched.
    let md = match repo.provider.as_str() {
        "gitlab" => {
            let client = gitlab_client_for(db, &project_id, &repo).await?;
            match run_type.as_str() {
                "analyze_issue" => client.build_issue_markdown(ref_num).await?,
                _ => client.build_mr_markdown(ref_num, linked, true, loc).await?,
            }
        }
        _ => {
            let owner = repo
                .github_owner
                .clone()
                .ok_or("Repo has no GitHub owner configured")?;
            let gh_repo = repo
                .github_repo
                .clone()
                .ok_or("Repo has no GitHub repo configured")?;
            // A run pinned to an account (e.g. a PR inbox review, run as the
            // requested reviewer) re-fetches as that account, like `fetch_pr`.
            let github_account_id: Option<String> = row.get("github_account_id");
            let client = match &github_account_id {
                Some(account_id) => github::client_for_account(account_id),
                None => github::client_for_project(db, &project_id).await,
            }
            .map_err(|e| e.to_string())?;
            match run_type.as_str() {
                "analyze_issue" => build_issue_markdown(&client, &owner, &gh_repo, ref_num).await?,
                _ => {
                    build_pr_markdown(&client, &owner, &gh_repo, ref_num, linked, true, loc).await?
                }
            }
        }
    };

    fs::write(&canonical, &md).map_err(|e| e.to_string())?;
    // The issue/PR may have been retitled since the first fetch.
    let (ref_title, ref_author) = ref_meta(&md);
    let _ = sqlx::query("UPDATE runs SET ref_title = ?, ref_author = ? WHERE id = ?")
        .bind(&ref_title)
        .bind(&ref_author)
        .bind(&run_id)
        .execute(db)
        .await;

    // `output_path` still points at the markdown only while the run is 'fetched';
    // after a run it points at the log, which the migration above left alone.
    let stored_output: Option<String> = row.get("output_path");
    let output_path = match stored_output {
        Some(p) if p == input_path_val => Some(canonical_str.clone()),
        other => other,
    };

    Ok(RunRecord {
        id: row.get("id"),
        project_id,
        repo_id,
        run_type,
        ref_number,
        status: row.get("status"),
        engine: row.get("engine"),
        model: row.get("model"),
        model_pin: row.get("model_pin"),
        input_path: Some(canonical_str),
        output_path,
        session_id: row.get("session_id"),
        claude_account_id: row.get("claude_account_id"),
        codex_account_id: row.get("codex_account_id"),
        codex_account_origin: row.get("codex_account_origin"),
        started_at: row.get("started_at"),
        finished_at: row.get("finished_at"),
        created_at: row.get("created_at"),
        last_activity_at: row.get("last_activity_at"),
        title: row.get("title"),
        pinned: row.get::<i64, _>("pinned") != 0,
        pin_order: row.get("pin_order"),
        protected: row.get::<i64, _>("protected") != 0,
        role: None,
        conductor_run_id: None,
        worktree_branch: None,
        ref_title,
        ref_author,
        unread: false,
    })
}

/// Parse a numeric `key: value` field from a leading YAML-ish frontmatter block.
fn parse_frontmatter_u64(content: &str, key: &str) -> Option<u64> {
    let prefix = format!("{}:", key);
    content
        .lines()
        .find_map(|line| line.trim().strip_prefix(&prefix))
        .and_then(|v| v.trim().parse::<u64>().ok())
}

/// Parse a string `key: value` field, looking only inside the leading `---`
/// frontmatter block (the body may well contain a line starting "title:").
fn parse_frontmatter_str(content: &str, key: &str) -> Option<String> {
    let mut lines = content.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let prefix = format!("{}:", key);
    lines
        .take_while(|line| line.trim() != "---")
        .find_map(|line| line.strip_prefix(&prefix))
        .map(|v| v.trim().to_string())
}

/// Fill `ref_title` / `ref_author` for issue/PR runs created before those
/// columns existed, from their task files. Reads only the head of each file;
/// a run whose file is gone gets '' so it is not retried on every list.
async fn backfill_ref_meta(db: &Db, project_id: &str) {
    use sqlx::Row;
    use std::io::Read;
    let Ok(rows) = sqlx::query(
        "SELECT id, input_path FROM runs
         WHERE project_id = ? AND type IN ('analyze_issue', 'review_pr', 'pr_fix')
           AND ref_author IS NULL AND ref_title IS NULL",
    )
    .bind(project_id)
    .fetch_all(db)
    .await
    else {
        return;
    };
    for row in rows {
        let id: String = row.get("id");
        let path: Option<String> = row.get("input_path");
        // Bytes, not read_to_string: the 4 KiB cut may split a UTF-8 char.
        let mut head = Vec::new();
        if let Some(Ok(f)) = path.map(fs::File::open) {
            let _ = f.take(4096).read_to_end(&mut head);
        }
        let (title, author) = ref_meta(&String::from_utf8_lossy(&head));
        let _ = sqlx::query("UPDATE runs SET ref_title = ?, ref_author = ? WHERE id = ?")
            .bind(title.unwrap_or_default())
            .bind(author.unwrap_or_default())
            .bind(&id)
            .execute(db)
            .await;
    }
}

#[tauri::command]
pub async fn list_runs(db: State<'_, Db>, project_id: String) -> Result<Vec<RunRecord>, String> {
    list_runs_inner(db.inner(), project_id).await
}

/// [`list_runs`] for callers holding the pool.
pub async fn list_runs_inner(db: &Db, project_id: String) -> Result<Vec<RunRecord>, String> {
    use sqlx::Row;
    backfill_ref_meta(db, &project_id).await;
    // Ordered by last activity, not creation: a session resumed today belongs at
    // the top even if its row is months old. The COALESCE is also what the row
    // reports as `last_activity_at`, so the list and the timestamp the UI prints
    // can never disagree.
    let rows = sqlx::query(
        "SELECT r.id, r.project_id, r.repo_id, r.type, r.ref_number, r.status, r.engine, r.model, r.model_pin, r.input_path, r.output_path, r.session_id, r.claude_account_id, r.codex_account_id, r.codex_account_origin, r.started_at, r.finished_at, r.created_at, r.title, r.pinned, r.pin_order, r.protected, r.role, r.conductor_run_id, r.ref_title, r.ref_author,
                COALESCE(r.last_activity_at, r.finished_at, r.started_at, r.created_at) AS last_activity_at,
                (r.status != 'running' AND r.finished_at IS NOT NULL
                 AND (r.seen_at IS NULL OR r.seen_at < r.finished_at)) AS unread,
                w.branch AS worktree_branch
         FROM runs r LEFT JOIN worktrees w ON w.path = r.worktree_path
         WHERE r.project_id = ?
         ORDER BY r.pinned DESC, CASE WHEN r.pinned != 0 THEN r.pin_order ELSE 0 END ASC, COALESCE(r.last_activity_at, r.finished_at, r.started_at, r.created_at) DESC
         LIMIT 500"
    )
    .bind(&project_id)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;

    Ok(rows
        .iter()
        .map(|row| RunRecord {
            id: row.get("id"),
            project_id: row.get("project_id"),
            repo_id: row.get("repo_id"),
            run_type: row.get("type"),
            ref_number: row.get("ref_number"),
            status: row.get("status"),
            engine: row.get("engine"),
            model: row.get("model"),
            model_pin: row.get("model_pin"),
            input_path: row.get("input_path"),
            output_path: row.get("output_path"),
            session_id: row.get("session_id"),
            claude_account_id: row.get("claude_account_id"),
            codex_account_id: row.get("codex_account_id"),
            codex_account_origin: row.get("codex_account_origin"),
            started_at: row.get("started_at"),
            finished_at: row.get("finished_at"),
            created_at: row.get("created_at"),
            last_activity_at: row.get("last_activity_at"),
            title: row.get("title"),
            pinned: row.get::<i64, _>("pinned") != 0,
            pin_order: row.get("pin_order"),
            protected: row.get::<i64, _>("protected") != 0,
            role: row.get("role"),
            conductor_run_id: row.get("conductor_run_id"),
            worktree_branch: row.get("worktree_branch"),
            // '' marks a backfill that found no task file.
            ref_title: row
                .get::<Option<String>, _>("ref_title")
                .filter(|s| !s.is_empty()),
            ref_author: row
                .get::<Option<String>, _>("ref_author")
                .filter(|s| !s.is_empty()),
            unread: row.get::<i64, _>("unread") != 0,
        })
        .collect())
}

/// A pull request awaiting the current user's review, aggregated across every
/// configured GitHub account, plus its mapping to a devdy project (if any).
#[derive(Debug, Serialize, Clone)]
pub struct PrInboxItem {
    /// Account whose review request surfaced this PR (label for display).
    pub account_id: String,
    pub account_label: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub html_url: String,
    pub author_login: String,
    pub author_avatar_url: Option<String>,
    /// True for bot authors (dependabot, renovate, GitHub Apps) — the UI hides
    /// or groups them separately so they don't drown out human PRs.
    pub author_is_bot: bool,
    pub draft: bool,
    /// Label names, in GitHub's order.
    pub labels: Vec<String>,
    pub updated_at: String,
    /// True when a devdy repo row matches owner/repo — enables the Review action.
    pub mapped: bool,
    pub project_id: Option<String>,
    pub repo_id: Option<String>,
    pub project_name: Option<String>,
    /// Most recent existing `review_pr` run for this PR in the mapped project
    /// (if any) — lets the UI link to it and avoid spawning a duplicate session.
    pub existing_run_id: Option<String>,
    pub existing_run_status: Option<String>,
    /// Every one of the user's accounts that was asked to review this PR, in
    /// account order. `account_id`/`account_label` above stay the first hit —
    /// that is the account the Review action runs as.
    pub reviewer_accounts: Vec<PrInboxReviewerAccount>,
    /// Other pending reviewers (users and teams), excluding the user's own
    /// accounts. Best-effort: empty when the GraphQL lookup failed.
    pub requested_reviewers: Vec<PrRequestedReviewer>,
    /// The PR's head moved past the commit the linked review run fetched (new
    /// pushes since the review) — the UI offers a re-review. False when there
    /// is no linked run or either SHA is unknown.
    pub updated_since_review: bool,
    /// Extra PR facts from the GraphQL lookup (Work Dashboard ranking). All
    /// best-effort: None when the lookup failed or GitHub did not report them.
    #[serde(flatten)]
    pub stats: PrStats,
}

/// Size, CI and review facts of a PR (GraphQL; see `fetch_requested_reviewers`).
#[derive(Debug, Serialize, Clone, Default, PartialEq)]
pub struct PrStats {
    pub created_at: Option<String>,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    pub changed_files: Option<u64>,
    /// `APPROVED` / `CHANGES_REQUESTED` / `REVIEW_REQUIRED`.
    pub review_decision: Option<String>,
    /// Head commit's check rollup: `SUCCESS` / `FAILURE` / `ERROR` / `PENDING` / `EXPECTED`.
    pub ci_state: Option<String>,
    /// Latest time one of the user's accounts was asked to review (timeline).
    pub review_requested_at: Option<String>,
    /// The GraphQL lookup answered for this PR, so `requested_reviewers` is
    /// the real list (empty = nobody else is pending). False = unknown.
    pub reviewers_known: bool,
    /// Another of the user's accounts (its label; the GraphQL parse leaves its
    /// login) already reviewed the PR since the pending request to this one —
    /// the review is done, the leftover request is just noise. The UI hides
    /// these by default; the notifier skips them. See `reviewed_elsewhere`.
    pub reviewed_elsewhere_by: Option<String>,
}

#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct PrInboxReviewerAccount {
    pub account_id: String,
    pub account_label: String,
}

/// A pending review request on a PR: a user (`kind = "user"`, login) or a team
/// (`kind = "team"`, `org/slug` — GitHub's `combinedSlug` — or the bare slug).
#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct PrRequestedReviewer {
    pub login_or_slug: String,
    pub kind: String,
    pub avatar_url: Option<String>,
}

/// An account whose review-request fetch failed (after retries) while building
/// the PR inbox. Surfaced to the UI so a missing PR reads as "fetch failed, try
/// again" instead of "no PRs" — the old silent `continue` hid these entirely.
#[derive(Debug, Serialize, Clone)]
pub struct PrInboxAccountError {
    pub account_id: String,
    pub account_label: String,
    pub message: String,
}

/// Result of aggregating review requests across all accounts: the PRs found,
/// plus any accounts whose fetch failed so the UI can warn instead of silently
/// dropping their PRs.
#[derive(Debug, Serialize, Clone)]
pub struct PrInboxResult {
    pub items: Vec<PrInboxItem>,
    pub errors: Vec<PrInboxAccountError>,
    /// Accounts whose fetch succeeded — lets the new-PR notifier (pr_inbox)
    /// tell a new review request from an account's first fetch. Backend-only.
    #[serde(skip)]
    pub fetched_accounts: Vec<String>,
}

/// Parse `owner`/`repo` from a GitHub API `repository_url`
/// (`https://api.github.com/repos/{owner}/{repo}`).
fn parse_owner_repo(repository_url: &str) -> Option<(String, String)> {
    let tail = repository_url.split("/repos/").nth(1)?;
    let mut parts = tail.trim_end_matches('/').splitn(2, '/');
    let owner = parts.next()?.to_string();
    let repo = parts.next()?.to_string();
    if owner.is_empty() || repo.is_empty() {
        None
    } else {
        Some((owner, repo))
    }
}

/// True when a GitHub author is a bot: either the API reports `type: "Bot"`
/// (GitHub Apps such as dependabot/renovate) or the login carries the
/// `[bot]` suffix GitHub gives app accounts.
fn is_bot_author(user_type: &str, login: &str) -> bool {
    user_type.eq_ignore_ascii_case("bot") || login.to_ascii_lowercase().ends_with("[bot]")
}

/// A search hit from `/search/issues`. octocrab's `Issue` model drops the
/// `draft` flag the search API returns for PRs, so read it alongside the
/// flattened issue instead of using `search().issues_and_pull_requests()`.
#[derive(Debug, serde::Deserialize)]
struct SearchPrItem {
    #[serde(flatten)]
    issue: octocrab::models::issues::Issue,
    #[serde(default)]
    draft: bool,
}

/// `head_sha` from a PR task file's frontmatter (see `build_pr_markdown`).
fn frontmatter_head_sha(md: &str) -> Option<String> {
    let rest = md.strip_prefix("---\n")?;
    let front = &rest[..rest.find("\n---")?];
    front
        .lines()
        .find_map(|l| l.strip_prefix("head_sha:"))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// `owner/repo#number`, lowercased — joins GraphQL results onto search hits.
fn pr_map_key(owner: &str, repo: &str, number: u64) -> String {
    format!(
        "{}/{}#{}",
        owner.to_lowercase(),
        repo.to_lowercase(),
        number
    )
}

/// What the GraphQL search adds to a search hit: the other pending reviewers
/// and the PR's current head commit (to spot pushes after a devdy review).
#[derive(Debug, Default, Clone, PartialEq)]
struct PrGraphInfo {
    reviewers: Vec<PrRequestedReviewer>,
    head_sha: Option<String>,
    stats: PrStats,
}

type PrGraphMap = std::collections::HashMap<String, PrGraphInfo>;

/// Parse one page of the review-requests GraphQL search (see
/// `fetch_requested_reviewers`) into `pr_map_key -> PrGraphInfo`, plus the cursor
/// of the next page (None when this was the last one). Reviewers whose login
/// is in `exclude_logins` (lowercased — the user's own accounts) are dropped.
/// Returns Err when the response carries no search data (GraphQL errors).
fn parse_review_requests_page(
    resp: &serde_json::Value,
    exclude_logins: &std::collections::HashSet<String>,
) -> Result<(PrGraphMap, Option<String>), String> {
    let Some(search) = resp.pointer("/data/search").filter(|v| v.is_object()) else {
        let msg = resp
            .pointer("/errors/0/message")
            .and_then(|m| m.as_str())
            .unwrap_or("missing search data");
        return Err(msg.to_string());
    };
    let mut map = std::collections::HashMap::new();
    for node in search
        .pointer("/nodes")
        .and_then(|n| n.as_array())
        .into_iter()
        .flatten()
    {
        let number = node.get("number").and_then(|n| n.as_u64());
        let name_with_owner = node
            .pointer("/repository/nameWithOwner")
            .and_then(|s| s.as_str());
        let (Some(number), Some((owner, repo))) =
            (number, name_with_owner.and_then(|s| s.split_once('/')))
        else {
            continue;
        };
        let mut reviewers = Vec::new();
        for req in node
            .pointer("/reviewRequests/nodes")
            .and_then(|n| n.as_array())
            .into_iter()
            .flatten()
        {
            let Some(r) = req.get("requestedReviewer").filter(|v| v.is_object()) else {
                continue;
            };
            let avatar = r
                .get("avatarUrl")
                .and_then(|s| s.as_str())
                .map(str::to_string);
            let reviewer = match r.get("__typename").and_then(|t| t.as_str()) {
                // Org teams and enterprise teams; prefer `org/slug` for display.
                Some("Team") | Some("EnterpriseTeam") => r
                    .get("combinedSlug")
                    .or_else(|| r.get("slug"))
                    .and_then(|s| s.as_str())
                    .map(|slug| PrRequestedReviewer {
                        login_or_slug: slug.to_string(),
                        kind: "team".to_string(),
                        avatar_url: avatar,
                    }),
                // User, Bot and Mannequin all expose `login`.
                _ => r
                    .get("login")
                    .and_then(|s| s.as_str())
                    .filter(|login| !exclude_logins.contains(&login.to_lowercase()))
                    .map(|login| PrRequestedReviewer {
                        login_or_slug: login.to_string(),
                        kind: "user".to_string(),
                        avatar_url: avatar,
                    }),
            };
            if let Some(reviewer) = reviewer {
                reviewers.push(reviewer);
            }
        }
        let reviewed_elsewhere_by = reviewed_elsewhere(node, exclude_logins);
        let head_sha = node
            .get("headRefOid")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let text = |ptr: &str| {
            node.pointer(ptr)
                .and_then(|s| s.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        // Latest request addressed to one of the user's own accounts.
        let review_requested_at = node
            .pointer("/timelineItems/nodes")
            .and_then(|n| n.as_array())
            .into_iter()
            .flatten()
            .filter(|ev| {
                ev.pointer("/requestedReviewer/login")
                    .and_then(|l| l.as_str())
                    .is_some_and(|l| exclude_logins.contains(&l.to_lowercase()))
            })
            .filter_map(|ev| ev.get("createdAt").and_then(|s| s.as_str()))
            .max()
            .map(str::to_string);
        let stats = PrStats {
            created_at: text("/createdAt"),
            additions: node.get("additions").and_then(|n| n.as_u64()),
            deletions: node.get("deletions").and_then(|n| n.as_u64()),
            changed_files: node.get("changedFiles").and_then(|n| n.as_u64()),
            review_decision: text("/reviewDecision"),
            ci_state: text("/commits/nodes/0/commit/statusCheckRollup/state"),
            review_requested_at,
            reviewers_known: true,
            reviewed_elsewhere_by,
        };
        map.insert(
            pr_map_key(owner, repo, number),
            PrGraphInfo {
                reviewers,
                head_sha,
                stats,
            },
        );
    }
    let has_next = search
        .pointer("/pageInfo/hasNextPage")
        .and_then(|b| b.as_bool())
        == Some(true);
    let cursor = search
        .pointer("/pageInfo/endCursor")
        .and_then(|c| c.as_str())
        .filter(|_| has_next)
        .map(str::to_string);
    Ok((map, cursor))
}

/// The login of one of the user's accounts that already reviewed this PR
/// (GraphQL `node`), when the PR is only still in the inbox because ANOTHER
/// of the user's accounts is requested too. Counts a submitted review (any
/// state but PENDING) by an own account that is no longer requested, made at
/// or after the latest request to the still-requested own accounts — a
/// request made after it (a new round) means the PR is waiting again. When
/// that request's time is unknown (older than the timeline window), the
/// review counts. Returns the latest such reviewer.
fn reviewed_elsewhere(
    node: &serde_json::Value,
    own_logins: &std::collections::HashSet<String>,
) -> Option<String> {
    let lower = |v: &serde_json::Value| v.as_str().map(str::to_lowercase);
    let requested: std::collections::HashSet<String> = node
        .pointer("/reviewRequests/nodes")
        .and_then(|n| n.as_array())
        .into_iter()
        .flatten()
        .filter_map(|req| req.pointer("/requestedReviewer/login").and_then(lower))
        .filter(|login| own_logins.contains(login))
        .collect();
    if requested.is_empty() {
        return None;
    }
    let requested_at = node
        .pointer("/timelineItems/nodes")
        .and_then(|n| n.as_array())
        .into_iter()
        .flatten()
        .filter(|ev| {
            ev.pointer("/requestedReviewer/login")
                .and_then(lower)
                .is_some_and(|l| requested.contains(&l))
        })
        .filter_map(|ev| ev.get("createdAt").and_then(|s| s.as_str()))
        .max();
    node.pointer("/latestReviews/nodes")
        .and_then(|n| n.as_array())
        .into_iter()
        .flatten()
        .filter(|r| {
            r.get("state")
                .and_then(|s| s.as_str())
                .is_some_and(|s| s != "PENDING")
        })
        .filter_map(|r| {
            let login = r.pointer("/author/login").and_then(|s| s.as_str())?;
            let at = r.get("submittedAt").and_then(|s| s.as_str())?;
            let l = login.to_lowercase();
            (own_logins.contains(&l) && !requested.contains(&l)).then_some((at, login))
        })
        .filter(|(at, _)| requested_at.is_none_or(|req| *at >= req))
        .max_by(|a, b| a.0.cmp(b.0))
        .map(|(_, login)| login.to_string())
}

/// Pending reviewers + head commit for every PR matched by `query`, via GraphQL search — one
/// call per 100 PRs (capped at 5 pages), not one per PR. Best-effort: on any
/// failure the pages fetched so far are kept and the rest is skipped.
async fn fetch_requested_reviewers(
    client: &octocrab::Octocrab,
    query: &str,
    exclude_logins: &std::collections::HashSet<String>,
) -> PrGraphMap {
    const GQL: &str = "query($q:String!,$cursor:String){ search(type:ISSUE, query:$q, first:100, after:$cursor){ pageInfo{ hasNextPage endCursor } nodes{ ... on PullRequest{ number headRefOid createdAt additions deletions changedFiles reviewDecision commits(last:1){ nodes{ commit{ statusCheckRollup{ state } } } } timelineItems(last:20, itemTypes:[REVIEW_REQUESTED_EVENT]){ nodes{ ... on ReviewRequestedEvent{ createdAt requestedReviewer{ ... on User{ login } } } } } latestReviews(first:30){ nodes{ state submittedAt author{ login } } } repository{ nameWithOwner } reviewRequests(first:20){ nodes{ requestedReviewer{ __typename ... on User{ login avatarUrl } ... on Bot{ login avatarUrl } ... on Mannequin{ login avatarUrl } ... on Team{ slug combinedSlug avatarUrl } ... on EnterpriseTeam{ slug combinedSlug } } } } } } } }";
    let mut map = std::collections::HashMap::new();
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let payload =
            serde_json::json!({ "query": GQL, "variables": { "q": query, "cursor": cursor } });
        let resp: serde_json::Value = match client.graphql(&payload).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("PR inbox: requested-reviewers lookup failed: {e}");
                break;
            }
        };
        match parse_review_requests_page(&resp, exclude_logins) {
            Ok((page, next)) => {
                map.extend(page);
                match next {
                    Some(c) => cursor = Some(c),
                    None => break,
                }
            }
            Err(e) => {
                tracing::warn!("PR inbox: requested-reviewers lookup failed: {e}");
                break;
            }
        }
    }
    map
}

/// List every open PR where the signed-in user is a requested reviewer — a
/// fresh fetch (see `fetch_review_requested_prs`) that also refreshes the
/// inbox cache and tells every window (`pr_inbox::refresh`).
#[tauri::command]
pub async fn list_review_requested_prs(
    app: tauri::AppHandle,
    db: State<'_, Db>,
) -> Result<PrInboxResult, String> {
    crate::pr_inbox::refresh(&app, db.inner(), false).await
}

/// One account's share of the inbox: its search hits plus the other pending
/// reviewers of those PRs, or why the fetch failed.
type AccountHits = Result<(Vec<SearchPrItem>, PrGraphMap), String>;

/// Fetch one account's review requests: the REST search (for the PR fields)
/// and the GraphQL reviewers lookup run concurrently.
async fn fetch_account_review_requests(
    account_id: &str,
    own_logins: &std::collections::HashSet<String>,
) -> AccountHits {
    let client = github::client_for_account(account_id).map_err(|e| e.to_string())?;

    // `@me` resolves to the token's own user, so each account contributes its
    // own review requests without us needing to know the login here.
    // Use `user-review-requested` (NOT `review-requested`): the latter also
    // matches PRs requested from a TEAM the user belongs to, surfacing PRs
    // the user was never personally asked to review. We only want direct
    // requests. See GitHub search docs: user-review-requested = "directly
    // been asked to review".
    let query = "is:open is:pr user-review-requested:@me archived:false";

    let search = async {
        // Retry transient failures (rate limit / network blips) with a short
        // backoff before giving up on the account. Without this a single flaky
        // response silently drops ALL of the account's PRs until the next manual
        // refresh — the root cause of PRs intermittently vanishing from the inbox.
        // The later pages count as part of the attempt: a failed one is retried
        // too, never turned into an empty list.
        let mut last_err: Option<String> = None;
        for attempt in 0u32..3 {
            let fetched = match client
                .get::<octocrab::Page<SearchPrItem>, _, _>(
                    "/search/issues",
                    Some(&[("q", query), ("per_page", "100")]),
                )
                .await
            {
                Ok(p) => client.all_pages(p).await,
                Err(e) => Err(e),
            };
            match fetched {
                Ok(items) => return Ok(items),
                Err(e) => {
                    last_err = Some(e.to_string());
                    // 300ms, 600ms backoff between the 3 attempts.
                    if attempt < 2 {
                        tokio::time::sleep(std::time::Duration::from_millis(
                            300 * (attempt as u64 + 1),
                        ))
                        .await;
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| "GitHub search failed".to_string()))
    };
    // Non-fatal: a failed lookup only leaves `requested_reviewers` empty (and
    // the "updated since review" flag off).
    let reviewers = fetch_requested_reviewers(&client, query, own_logins);
    let (issues, reviewers) = tokio::join!(search, reviewers);
    Ok((issues?, reviewers))
}

/// Gather the review-requested PRs across all validated GitHub accounts (in
/// parallel) and map them to devdy projects when the repo is already tracked.
/// Read-only; a failing account is reported in `errors`, not fatal.
pub(crate) async fn fetch_review_requested_prs(db: &Db) -> Result<PrInboxResult, String> {
    use sqlx::Row;

    // Accounts that have been validated (username present). A PAT is required to
    // build a client, so skip any account missing one.
    let account_rows = sqlx::query(
        "SELECT id, label, username FROM github_accounts WHERE username IS NOT NULL AND username != '' ORDER BY created_at ASC",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;

    // The user's own logins — excluded from `requested_reviewers`.
    let own_logins: std::collections::HashSet<String> = account_rows
        .iter()
        .map(|r| r.get::<String, _>("username").to_lowercase())
        .collect();
    // login (lowercased) -> account label, to name the account a PR was
    // already reviewed with (`reviewed_elsewhere_by`).
    let label_by_login: std::collections::HashMap<String, String> = account_rows
        .iter()
        .map(|r| {
            (
                r.get::<String, _>("username").to_lowercase(),
                r.get::<String, _>("label"),
            )
        })
        .collect();
    let accounts: Vec<(String, String)> = account_rows
        .iter()
        .map(|r| (r.get::<String, _>("id"), r.get::<String, _>("label")))
        .filter(|(id, _)| secrets::has_account_pat(id))
        .collect();

    // All accounts at once; `join_all` keeps account order, which decides the
    // account a PR shared by several accounts is reviewed as.
    let fetched = futures_util::future::join_all(
        accounts
            .iter()
            .map(|(id, _)| fetch_account_review_requests(id, &own_logins)),
    )
    .await;

    // Repo -> project mapping and the latest review run per PR, each loaded in
    // one query instead of two per PR.
    let mut repo_map: std::collections::HashMap<(String, String), (String, String, String)> =
        std::collections::HashMap::new();
    for row in sqlx::query(
        "SELECT r.id AS repo_id, r.project_id AS project_id, p.name AS project_name,
                r.github_owner AS owner, r.github_repo AS repo
         FROM repos r JOIN projects p ON p.id = r.project_id
         WHERE r.github_owner IS NOT NULL AND r.github_repo IS NOT NULL
         ORDER BY r.created_at ASC",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?
    {
        let key = (
            row.get::<String, _>("owner").to_lowercase(),
            row.get::<String, _>("repo").to_lowercase(),
        );
        // First row wins, like the old `LIMIT 1`.
        repo_map.entry(key).or_insert((
            row.get("repo_id"),
            row.get("project_id"),
            row.get("project_name"),
        ));
    }
    // Keyed by project + GitHub repo + PR number: a project can track several
    // repos, and PR numbers are only unique within one repo.
    // The inner subquery uses idx_runs_type_repo_ref (migration 0096) to find
    // the latest run per (project_id, repo_id, ref_number) in SQL, avoiding the
    // full sequential scan + Rust dedup of the previous approach.
    type RunKey = (String, String, String, i64);
    let mut latest_runs: std::collections::HashMap<RunKey, (String, String, Option<String>)> =
        std::collections::HashMap::new();
    for row in sqlx::query(
        "SELECT ru.id AS id, ru.status AS status, ru.project_id AS project_id,
                ru.ref_number AS ref_number, ru.input_path AS input_path,
                re.github_owner AS owner, re.github_repo AS repo
         FROM runs ru JOIN repos re ON re.id = ru.repo_id
         WHERE ru.type = 'review_pr' AND ru.ref_number IS NOT NULL
           AND re.github_owner IS NOT NULL AND re.github_repo IS NOT NULL
           AND ru.id = (
               SELECT ru2.id FROM runs ru2
               WHERE ru2.type = 'review_pr'
                 AND ru2.repo_id = ru.repo_id
                 AND ru2.project_id = ru.project_id
                 AND ru2.ref_number = ru.ref_number
               ORDER BY ru2.created_at DESC, ru2.id DESC
               LIMIT 1
           )",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?
    {
        let key = (
            row.get::<String, _>("project_id"),
            row.get::<String, _>("owner").to_lowercase(),
            row.get::<String, _>("repo").to_lowercase(),
            row.get::<i64, _>("ref_number"),
        );
        // or_insert keeps the Rust dedup as a safety net when two runs share
        // the same created_at timestamp (extremely unlikely but possible).
        latest_runs
            .entry(key)
            .or_insert((row.get("id"), row.get("status"), row.get("input_path")));
    }

    // Dedup a PR that multiple accounts are asked to review onto its first hit,
    // recording the later accounts in `reviewer_accounts` (key -> items index).
    let mut seen: std::collections::HashMap<(String, String, u64), usize> =
        std::collections::HashMap::new();
    // pr_map_key -> other pending reviewers + head commit, merged across accounts.
    let mut graph_by_pr: PrGraphMap = std::collections::HashMap::new();
    // Index into `items` -> the linked run's input file, read once at the end.
    let mut run_inputs: Vec<(usize, String)> = Vec::new();
    let mut items: Vec<PrInboxItem> = Vec::new();
    // Accounts whose fetch failed after retries — surfaced to the UI so a
    // transiently-missing PR reads as "try again" instead of "no PRs".
    let mut errors: Vec<PrInboxAccountError> = Vec::new();
    let mut fetched_accounts: Vec<String> = Vec::new();

    for ((account_id, account_label), hits) in accounts.into_iter().zip(fetched) {
        let (issues, reviewers) = match hits {
            Ok(v) => v,
            Err(message) => {
                // Give up on this account but keep the others; record why so the
                // UI can warn instead of silently dropping this account's PRs.
                errors.push(PrInboxAccountError {
                    account_id,
                    account_label,
                    message,
                });
                continue;
            }
        };
        fetched_accounts.push(account_id.clone());
        for (key, info) in reviewers {
            graph_by_pr.entry(key).or_insert(info);
        }

        for SearchPrItem { issue, draft } in issues {
            let (owner, repo) = match parse_owner_repo(issue.repository_url.as_str()) {
                Some(pair) => pair,
                None => continue,
            };
            let number = issue.number;
            let key = (owner.clone(), repo.clone(), number);
            if let Some(&idx) = seen.get(&key) {
                let accounts = &mut items[idx].reviewer_accounts;
                if !accounts.iter().any(|a| a.account_id == account_id) {
                    accounts.push(PrInboxReviewerAccount {
                        account_id: account_id.clone(),
                        account_label: account_label.clone(),
                    });
                }
                continue;
            }
            seen.insert(key, items.len());

            // Map to a devdy project via a tracked repo row (case-insensitive).
            let mapping = repo_map
                .get(&(owner.to_lowercase(), repo.to_lowercase()))
                .cloned();
            let mapped = mapping.is_some();
            let (repo_id, project_id, project_name) = match mapping {
                Some((r, p, n)) => (Some(r), Some(p), Some(n)),
                None => (None, None, None),
            };

            // Link the latest existing review run for this PR (same project +
            // repo + number) so the UI can resume it instead of duplicating.
            let (existing_run_id, existing_run_status, run_input) = project_id
                .as_ref()
                .and_then(|pid| {
                    let key = (
                        pid.clone(),
                        owner.to_lowercase(),
                        repo.to_lowercase(),
                        number as i64,
                    );
                    latest_runs.get(&key).cloned()
                })
                .map_or((None, None, None), |(id, status, input)| {
                    (Some(id), Some(status), input)
                });
            if let Some(input) = run_input {
                run_inputs.push((items.len(), input));
            }

            items.push(PrInboxItem {
                account_id: account_id.clone(),
                account_label: account_label.clone(),
                owner,
                repo,
                number,
                title: issue.title,
                html_url: issue.html_url.to_string(),
                author_is_bot: is_bot_author(&issue.user.r#type, &issue.user.login),
                author_avatar_url: Some(issue.user.avatar_url.to_string()),
                author_login: issue.user.login,
                draft,
                labels: issue.labels.into_iter().map(|l| l.name).collect(),
                updated_at: issue.updated_at.to_rfc3339(),
                mapped,
                project_id,
                repo_id,
                project_name,
                existing_run_id,
                existing_run_status,
                reviewer_accounts: vec![PrInboxReviewerAccount {
                    account_id: account_id.clone(),
                    account_label: account_label.clone(),
                }],
                requested_reviewers: Vec::new(),
                updated_since_review: false,
                stats: PrStats::default(),
            });
        }
    }

    for (idx, input) in run_inputs {
        let item = &mut items[idx];
        let head = graph_by_pr
            .get(&pr_map_key(&item.owner, &item.repo, item.number))
            .and_then(|info| info.head_sha.as_deref());
        let reviewed = fs::read_to_string(&input)
            .ok()
            .and_then(|md| frontmatter_head_sha(&md));
        item.updated_since_review = matches!((head, reviewed), (Some(h), Some(r)) if h != r);
    }
    for item in &mut items {
        if let Some(info) = graph_by_pr.remove(&pr_map_key(&item.owner, &item.repo, item.number)) {
            item.requested_reviewers = info.reviewers;
            item.stats = info.stats;
            if let Some(login) = item.stats.reviewed_elsewhere_by.take() {
                let label = label_by_login
                    .get(&login.to_lowercase())
                    .cloned()
                    .unwrap_or(login);
                item.stats.reviewed_elsewhere_by = Some(label);
            }
        }
    }

    // Most recently updated first.
    items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(PrInboxResult {
        items,
        errors,
        fetched_accounts,
    })
}

// ---------------------------------------------------------------------------
// GitHub Projects V2 board tracking (milestone dashboard + Gantt).
// Read-only: resolve a board's fields for the settings mapper, then aggregate
// open issues across all repos of a project and enrich each with the board's
// Start / Deadline / Status field values.
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BoardField {
    pub id: String,
    pub name: String,
    pub data_type: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BoardInfo {
    pub id: String,
    pub title: String,
    pub url: String,
    pub number: i64,
    pub owner: String,
    pub owner_type: String,
    pub fields: Vec<BoardField>,
}

#[derive(Debug, Serialize, Clone)]
pub struct LabelRow {
    pub name: String,
    pub color: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct IssueRow {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub html_url: String,
    pub created_at: String,
    pub updated_at: String,
    pub comments: u64,
    pub assignees: Vec<String>,
    pub labels: Vec<LabelRow>,
    pub milestone_title: Option<String>,
    pub milestone_due_on: Option<String>,
    pub start_date: Option<String>,
    pub deadline: Option<String>,
    pub status: Option<String>,
    /// GitHub Projects single-select option colour (enum: GRAY/BLUE/GREEN/...),
    /// used to tint the status badge like the GitHub board. None if unknown.
    pub status_color: Option<String>,
    /// Issue state as reported by GitHub: "OPEN" or "CLOSED".
    pub state: Option<String>,
    /// Timestamp the issue was closed (ISO 8601). None while open.
    pub closed_at: Option<String>,
    /// Parent issue (GitHub sub-issues), e.g. the epic / user story of a task.
    pub parent: Option<ParentRef>,
    /// `deadline` was copied from an ancestor because the issue has none of its own.
    pub deadline_inherited: bool,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ParentRef {
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub html_url: String,
}

impl ParentRef {
    fn key(&self) -> String {
        issue_key(&self.owner, &self.repo, self.number)
    }
}

/// `owner/repo#number`, lowercased — the key of `fetch_board_item_map`.
fn issue_key(owner: &str, repo: &str, number: u64) -> String {
    format!(
        "{}/{}#{}",
        owner.to_lowercase(),
        repo.to_lowercase(),
        number
    )
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneGroup {
    pub title: String,
    pub due_on: Option<String>,
    pub repos: Vec<String>,
    pub open_count: u64,
    pub closed_count: u64,
    /// `open_count` / `closed_count` are GitHub's totals. False when the
    /// milestone summary was not fetched: then `open_count` only counts the
    /// listed open issues and `closed_count` is unknown (0).
    pub counts_known: bool,
    pub issues: Vec<IssueRow>,
    /// The bucket of open issues without a milestone.
    pub no_milestone: bool,
    /// The milestone on GitHub, per repo it exists in.
    pub links: Vec<MilestoneLink>,
    /// Set when the milestone is closed on GitHub in every repo: the latest close.
    pub closed_at: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneLink {
    pub repo: String,
    pub number: u64,
    pub html_url: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MilestoneBoard {
    pub milestones: Vec<MilestoneGroup>,
    pub fetched_at: String,
    pub board_linked: bool,
    pub truncated: bool,
    pub skipped_non_github: bool,
    /// Options of the board's Status field, in board order (empty when unmapped).
    pub status_options: Vec<StatusOption>,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StatusOption {
    pub name: String,
    /// GitHub colour enum (GRAY/BLUE/GREEN/...), like `IssueRow::status_color`.
    pub color: Option<String>,
}

/// Parse a GitHub Projects V2 board URL into (owner_type, owner, number).
/// Accepts `https://github.com/orgs/<owner>/projects/<n>` and the `users/` form.
fn parse_board_url(url: &str) -> Result<(String, String, i64), String> {
    let trimmed = url.trim().trim_end_matches('/');
    let path = trimmed
        .split("github.com/")
        .nth(1)
        .ok_or_else(|| "Invalid board URL".to_string())?;
    let parts: Vec<&str> = path.split('/').collect();
    // Expect: [orgs|users], <owner>, projects, <number>
    if parts.len() < 4 || parts[2] != "projects" {
        return Err(
            "Invalid board URL. Expected: https://github.com/orgs/<owner>/projects/<number>"
                .to_string(),
        );
    }
    let owner_type = match parts[0] {
        "orgs" => "org",
        "users" => "user",
        _ => return Err("Board URL must be of the form /orgs/... or /users/...".to_string()),
    };
    let owner = parts[1].to_string();
    let number: i64 = parts[3]
        .parse()
        .map_err(|_| "Invalid project number in URL".to_string())?;
    Ok((owner_type.to_string(), owner, number))
}

/// Warn early if the account clearly lacks Projects access. Classic PATs
/// expose scopes via `x-oauth-scopes`; fine-grained tokens report none, so we
/// only block when scopes are present AND lack a project/repo scope.
async fn check_project_scope(db: &Db, account_id: &str) -> Result<(), String> {
    use sqlx::Row;
    let acc = sqlx::query("SELECT scopes FROM github_accounts WHERE id = ?")
        .bind(account_id)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "GitHub account not found.".to_string())?;
    let scopes: Option<String> = acc.get("scopes");
    if let Some(scopes) = scopes {
        let scopes = scopes.to_lowercase();
        if !scopes.trim().is_empty()
            && !scopes.contains("read:project")
            && !scopes.contains("project")
        {
            return Err(
                "The GitHub account is missing the 'read:project' scope needed to read GitHub Projects V2. Update the PAT to include read:project.".to_string(),
            );
        }
    }
    Ok(())
}

/// Resolve a board by URL with a GitHub account's PAT and return its fields for
/// the settings field-mapper.
#[tauri::command]
pub async fn resolve_github_board(
    db: State<'_, Db>,
    account_id: String,
    url: String,
) -> Result<BoardInfo, String> {
    let (owner_type, owner, number) = parse_board_url(&url)?;
    check_project_scope(db.inner(), &account_id).await?;
    let client = github::client_for_account(&account_id).map_err(|e| e.to_string())?;

    let root = if owner_type == "org" {
        "organization"
    } else {
        "user"
    };
    let query = format!(
        "query($login:String!,$number:Int!){{ {root}(login:$login){{ projectV2(number:$number){{ id title url fields(first:50){{ nodes{{ ... on ProjectV2FieldCommon{{ id name dataType }} }} }} }} }} }}"
    );
    let payload =
        serde_json::json!({ "query": query, "variables": { "login": owner, "number": number } });
    let resp: serde_json::Value = client.graphql(&payload).await.map_err(|e| e.to_string())?;
    if let Some(errors) = resp.get("errors").and_then(|e| e.as_array()) {
        if !errors.is_empty() {
            let msg = errors[0]
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("GraphQL error");
            return Err(format!("Failed to read board: {msg}"));
        }
    }
    let board = resp
        .pointer(&format!("/data/{root}/projectV2"))
        .filter(|v| !v.is_null())
        .ok_or_else(|| {
            "Project V2 board not found (check the URL and access permissions).".to_string()
        })?;

    let fields = board
        .pointer("/fields/nodes")
        .and_then(|n| n.as_array())
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|f| {
                    let id = f.get("id")?.as_str()?.to_string();
                    let name = f.get("name")?.as_str()?.to_string();
                    let data_type = f
                        .get("dataType")
                        .and_then(|d| d.as_str())
                        .unwrap_or("")
                        .to_string();
                    Some(BoardField {
                        id,
                        name,
                        data_type,
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Ok(BoardInfo {
        id: board
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        title: board
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        url: board
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or(&url)
            .to_string(),
        number,
        owner,
        owner_type,
        fields,
    })
}

#[derive(Default)]
pub(crate) struct BoardMappings {
    pub(crate) board_id: Option<String>,
    start_field_id: Option<String>,
    deadline_field_id: Option<String>,
    status_field_id: Option<String>,
}

pub(crate) fn parse_board_mappings(json: &str) -> BoardMappings {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or(serde_json::Value::Null);
    let get = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|s| s.to_string());
    BoardMappings {
        board_id: get("boardId"),
        start_field_id: get("startFieldId"),
        deadline_field_id: get("deadlineFieldId"),
        status_field_id: get("statusFieldId"),
    }
}

/// Board enrichment value keyed by `owner/repo#number` (lowercased).
#[derive(Default, Clone)]
pub(crate) struct BoardItemFields {
    pub(crate) start: Option<String>,
    pub(crate) deadline: Option<String>,
    pub(crate) status: Option<String>,
    status_color: Option<String>,
}

/// Add `days` to a `YYYY-MM-DD` date, returning the ISO date string.
fn add_days(date: &str, days: i64) -> Option<String> {
    let d = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    Some(
        (d + chrono::Duration::days(days))
            .format("%Y-%m-%d")
            .to_string(),
    )
}

/// Fetch the status single-select field's options: their colours (lowercased
/// option name -> GitHub colour enum, e.g. "GREEN") so the UI can tint the badge
/// like the board, and their names in board order.
async fn fetch_status_options(
    client: &octocrab::Octocrab,
    board_id: &str,
    status_field_id: &str,
) -> (std::collections::HashMap<String, String>, Vec<StatusOption>) {
    let mut map = std::collections::HashMap::new();
    let mut names = Vec::new();
    let query = "query($id:ID!){ node(id:$id){ ... on ProjectV2{ fields(first:50){ nodes{ __typename ... on ProjectV2SingleSelectField{ id options{ name color } } } } } } }";
    let payload = serde_json::json!({ "query": query, "variables": { "id": board_id } });
    let resp: serde_json::Value = match client.graphql(&payload).await {
        Ok(v) => v,
        Err(_) => return (map, names),
    };
    if let Some(nodes) = resp
        .pointer("/data/node/fields/nodes")
        .and_then(|n| n.as_array())
    {
        for f in nodes {
            if f.get("id").and_then(|v| v.as_str()) != Some(status_field_id) {
                continue;
            }
            if let Some(options) = f.get("options").and_then(|o| o.as_array()) {
                for opt in options {
                    let Some(name) = opt.get("name").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let color = opt
                        .get("color")
                        .and_then(|v| v.as_str())
                        .map(|c| c.to_string());
                    if let Some(color) = &color {
                        map.insert(name.to_lowercase(), color.clone());
                    }
                    names.push(StatusOption {
                        name: name.to_string(),
                        color,
                    });
                }
            }
        }
    }
    (map, names)
}

/// Start / Deadline / Status of one board item (`fieldValues` of a
/// `ProjectV2Item` node) per the project's field mappings.
pub(crate) fn board_item_fields(
    item: &serde_json::Value,
    m: &BoardMappings,
    status_colors: &std::collections::HashMap<String, String>,
) -> BoardItemFields {
    let mut fields = BoardItemFields::default();
    if let Some(fv_nodes) = item
        .pointer("/fieldValues/nodes")
        .and_then(|n| n.as_array())
    {
        for fv in fv_nodes {
            let field_id = fv.pointer("/field/id").and_then(|v| v.as_str());
            let Some(field_id) = field_id else { continue };
            let typename = fv.get("__typename").and_then(|t| t.as_str()).unwrap_or("");
            match typename {
                "ProjectV2ItemFieldDateValue" => {
                    let date = fv.get("date").and_then(|d| d.as_str()).map(|s| {
                        // Date scalar is YYYY-MM-DD; keep only the date part.
                        s.split('T').next().unwrap_or(s).to_string()
                    });
                    if Some(field_id) == m.start_field_id.as_deref() {
                        fields.start = date.clone();
                    }
                    if Some(field_id) == m.deadline_field_id.as_deref() {
                        fields.deadline = date;
                    }
                }
                "ProjectV2ItemFieldSingleSelectValue" => {
                    if Some(field_id) == m.status_field_id.as_deref() {
                        let name = fv
                            .get("name")
                            .and_then(|n| n.as_str())
                            .map(|s| s.to_string());
                        fields.status_color = name
                            .as_ref()
                            .and_then(|n| status_colors.get(&n.to_lowercase()).cloned());
                        fields.status = name;
                    }
                }
                "ProjectV2ItemFieldIterationValue" => {
                    let start = fv.get("startDate").and_then(|d| d.as_str());
                    let duration = fv.get("duration").and_then(|d| d.as_i64());
                    if let Some(start) = start {
                        if Some(field_id) == m.start_field_id.as_deref() {
                            fields.start = Some(start.to_string());
                        }
                        if Some(field_id) == m.deadline_field_id.as_deref() {
                            fields.deadline = duration
                                .and_then(|d| add_days(start, d))
                                .or_else(|| Some(start.to_string()));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    fields
}

/// Fetch all board items and build a map of field values keyed by issue.
async fn fetch_board_item_map(
    client: &octocrab::Octocrab,
    m: &BoardMappings,
    status_colors: &std::collections::HashMap<String, String>,
) -> std::collections::HashMap<String, BoardItemFields> {
    let mut map = std::collections::HashMap::new();
    let Some(board_id) = &m.board_id else {
        return map;
    };
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let query = "query($id:ID!,$cursor:String){ node(id:$id){ ... on ProjectV2{ items(first:100, after:$cursor){ pageInfo{ hasNextPage endCursor } nodes{ content{ __typename ... on Issue{ number repository{ name owner{ login } } } } fieldValues(first:30){ nodes{ __typename ... on ProjectV2ItemFieldDateValue{ date field{ ... on ProjectV2FieldCommon{ id } } } ... on ProjectV2ItemFieldSingleSelectValue{ name field{ ... on ProjectV2FieldCommon{ id } } } ... on ProjectV2ItemFieldIterationValue{ startDate duration field{ ... on ProjectV2FieldCommon{ id } } } } } } } } } }";
        let payload = serde_json::json!({ "query": query, "variables": { "id": board_id, "cursor": cursor } });
        let resp: serde_json::Value = match client.graphql(&payload).await {
            Ok(v) => v,
            Err(_) => break,
        };
        let items = resp.pointer("/data/node/items");
        let Some(items) = items else { break };
        if let Some(nodes) = items.pointer("/nodes").and_then(|n| n.as_array()) {
            for item in nodes {
                let content = item.get("content");
                let is_issue = content
                    .and_then(|c| c.get("__typename"))
                    .and_then(|t| t.as_str())
                    == Some("Issue");
                if !is_issue {
                    continue;
                }
                let number = content
                    .and_then(|c| c.get("number"))
                    .and_then(|n| n.as_u64());
                let repo = content
                    .and_then(|c| c.pointer("/repository/name"))
                    .and_then(|s| s.as_str());
                let owner = content
                    .and_then(|c| c.pointer("/repository/owner/login"))
                    .and_then(|s| s.as_str());
                let (Some(number), Some(repo), Some(owner)) = (number, repo, owner) else {
                    continue;
                };
                let key = issue_key(owner, repo, number);
                let fields = board_item_fields(item, m, status_colors);
                map.insert(key, fields);
            }
        }
        let has_next = items
            .pointer("/pageInfo/hasNextPage")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !has_next {
            break;
        }
        cursor = items
            .pointer("/pageInfo/endCursor")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if cursor.is_none() {
            break;
        }
    }
    map
}

/// Parse a single GraphQL issue node into an `IssueRow`. Board enrichment
/// (start/deadline/status) is applied later; those fields start as `None`.
fn parse_issue_node(issue: &serde_json::Value, repo_name: &str) -> IssueRow {
    let number = issue.get("number").and_then(|n| n.as_u64()).unwrap_or(0);
    let assignees = issue
        .pointer("/assignees/nodes")
        .and_then(|n| n.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    x.get("login")
                        .and_then(|l| l.as_str())
                        .map(|s| s.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let labels = issue
        .pointer("/labels/nodes")
        .and_then(|n| n.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(LabelRow {
                        name: x.get("name")?.as_str()?.to_string(),
                        color: x
                            .get("color")
                            .and_then(|c| c.as_str())
                            .unwrap_or("")
                            .to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    IssueRow {
        repo: repo_name.to_string(),
        number,
        title: issue
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        html_url: issue
            .get("url")
            .and_then(|u| u.as_str())
            .unwrap_or("")
            .to_string(),
        created_at: issue
            .get("createdAt")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        updated_at: issue
            .get("updatedAt")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        comments: issue
            .pointer("/comments/totalCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        assignees,
        labels,
        milestone_title: issue
            .pointer("/milestone/title")
            .and_then(|t| t.as_str())
            .map(|s| s.to_string()),
        milestone_due_on: issue
            .pointer("/milestone/dueOn")
            .and_then(|d| d.as_str())
            .map(|s| s.to_string()),
        start_date: None,
        deadline: None,
        status: None,
        status_color: None,
        state: issue
            .get("state")
            .and_then(|s| s.as_str())
            .map(|s| s.to_string()),
        closed_at: issue
            .get("closedAt")
            .and_then(|s| s.as_str())
            .map(|s| s.to_string()),
        parent: issue.get("parent").and_then(parse_parent_ref),
        deadline_inherited: false,
    }
}

fn parse_parent_ref(p: &serde_json::Value) -> Option<ParentRef> {
    Some(ParentRef {
        owner: p.pointer("/repository/owner/login")?.as_str()?.to_string(),
        repo: p.pointer("/repository/name")?.as_str()?.to_string(),
        number: p.get("number")?.as_u64()?,
        title: p
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string(),
        html_url: p
            .get("url")
            .and_then(|u| u.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// Give every issue without a Deadline the one of its closest ancestor that has
/// one (task → user story → epic). Ancestors are looked up among the fetched
/// issues first (their parent links let the walk go further up), then on the
/// board (covers closed parents and parents in repos outside the project).
fn inherit_parent_deadlines(
    issues: &mut [(String, IssueRow)],
    board_map: &std::collections::HashMap<String, BoardItemFields>,
) {
    let by_key: std::collections::HashMap<String, (Option<String>, Option<String>)> = issues
        .iter()
        .map(|(k, i)| {
            (
                k.clone(),
                (i.deadline.clone(), i.parent.as_ref().map(|p| p.key())),
            )
        })
        .collect();
    for (_, issue) in issues.iter_mut() {
        if issue.deadline.is_some() {
            continue;
        }
        let mut next = issue.parent.as_ref().map(|p| p.key());
        // Bounded: guards against a (malformed) parent cycle.
        for _ in 0..8 {
            let Some(key) = next.take() else { break };
            let (deadline, parent) = match by_key.get(&key) {
                Some((d, p)) => (d.clone(), p.clone()),
                None => (board_map.get(&key).and_then(|b| b.deadline.clone()), None),
            };
            if deadline.is_some() {
                issue.deadline = deadline;
                issue.deadline_inherited = true;
                break;
            }
            next = parent;
        }
    }
}

/// Milestones fetched per repo page, and at most this many pages (100 each);
/// a repo with more is reported as truncated.
const MILESTONE_PAGE: usize = 100;
const MILESTONE_MAX_PAGES: usize = 10;

/// One milestone of one repository, as GitHub reports it.
#[derive(Debug, Clone, PartialEq)]
struct MilestoneSummary {
    title: String,
    open: u64,
    closed: u64,
    due: Option<String>,
    number: u64,
    html_url: String,
    /// Closed on GitHub (`state: CLOSED`).
    closed_state: bool,
    closed_at: Option<String>,
}

/// One page of a repository's `milestones` connection, plus the cursor of the
/// next page when there is one.
fn parse_milestone_page(
    conn: Option<&serde_json::Value>,
) -> (Vec<MilestoneSummary>, Option<String>) {
    let Some(conn) = conn.filter(|c| c.is_object()) else {
        return (Vec::new(), None);
    };
    let mut out = Vec::new();
    for ms in conn
        .pointer("/nodes")
        .and_then(|n| n.as_array())
        .into_iter()
        .flatten()
    {
        let title = ms
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        if title.is_empty() {
            continue;
        }
        let open = ms
            .pointer("/open/totalCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let closed = ms
            .pointer("/closed/totalCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let due = ms
            .get("dueOn")
            .and_then(|d| d.as_str())
            .map(|s| s.to_string());
        let str_of = |k: &str| ms.get(k).and_then(|v| v.as_str()).map(str::to_string);
        out.push(MilestoneSummary {
            title,
            open,
            closed,
            due,
            number: ms.get("number").and_then(|v| v.as_u64()).unwrap_or(0),
            html_url: str_of("url").unwrap_or_default(),
            closed_state: ms.get("state").and_then(|v| v.as_str()) == Some("CLOSED"),
            closed_at: str_of("closedAt"),
        });
    }
    let next = (conn
        .pointer("/pageInfo/hasNextPage")
        .and_then(|b| b.as_bool())
        == Some(true))
    .then(|| {
        conn.pointer("/pageInfo/endCursor")
            .and_then(|c| c.as_str())
            .map(str::to_string)
    })
    .flatten();
    (out, next)
}

/// The rest of a repository's milestones after the first page. Returns
/// whether the list had to be cut at `MILESTONE_MAX_PAGES`.
async fn fetch_more_milestones(
    client: &octocrab::Octocrab,
    owner: &str,
    name: &str,
    mut cursor: Option<String>,
    milestones: &mut Vec<MilestoneSummary>,
) -> Result<bool, String> {
    const QUERY: &str = "query($owner:String!,$repo:String!,$cursor:String,$n:Int!){ repository(owner:$owner,name:$repo){ milestones(first:$n, after:$cursor, states:[OPEN,CLOSED]){ pageInfo{ hasNextPage endCursor } nodes{ title number url state closedAt dueOn open:issues(states:OPEN){ totalCount } closed:issues(states:CLOSED){ totalCount } } } } }";
    for _ in 1..MILESTONE_MAX_PAGES {
        let Some(after) = cursor.take() else {
            return Ok(false);
        };
        let payload = serde_json::json!({
            "query": QUERY,
            "variables": { "owner": owner, "repo": name, "cursor": after, "n": MILESTONE_PAGE }
        });
        let resp: serde_json::Value = client
            .graphql(&payload)
            .await
            .map_err(|e| format!("Failed to load milestones for {owner}/{name}: {e}"))?;
        if let Some(msg) = resp.pointer("/errors/0/message").and_then(|m| m.as_str()) {
            return Err(format!("GraphQL error for {owner}/{name}: {msg}"));
        }
        let (page, next) = parse_milestone_page(resp.pointer("/data/repository/milestones"));
        milestones.extend(page);
        cursor = next;
    }
    Ok(cursor.is_some())
}

/// Raw per-repo fetch result (issues not yet enriched with board fields).
struct RepoFetch {
    owner: String,
    name: String,
    issues: Vec<IssueRow>,
    milestones: Vec<MilestoneSummary>,
    truncated: bool,
}

/// Fetch open issues + milestone summaries for a single repo (paginated).
/// Enrichment (start/deadline/status) is applied later once the board map is ready.
async fn fetch_repo_board(
    client: &octocrab::Octocrab,
    owner: &str,
    name: &str,
) -> Result<RepoFetch, String> {
    let mut issues: Vec<IssueRow> = Vec::new();
    let mut milestones: Vec<MilestoneSummary> = Vec::new();
    let mut truncated = false;
    let mut cursor: Option<String> = None;
    let mut first_page = true;
    let mut ms_cursor: Option<String> = None;

    for page in 0..10 {
        let query = "query($owner:String!,$repo:String!,$cursor:String,$withMs:Boolean!){ repository(owner:$owner,name:$repo){ milestones(first:100, states:[OPEN,CLOSED]) @include(if:$withMs){ pageInfo{ hasNextPage endCursor } nodes{ title number url state closedAt dueOn open:issues(states:OPEN){ totalCount } closed:issues(states:CLOSED){ totalCount } } } issues(first:100, after:$cursor, states:OPEN, orderBy:{field:UPDATED_AT,direction:DESC}){ pageInfo{ hasNextPage endCursor } nodes{ number title url state createdAt updatedAt closedAt comments{ totalCount } milestone{ title dueOn } parent{ number title url repository{ name owner{ login } } } assignees(first:5){ nodes{ login } } labels(first:10){ nodes{ name color } } } } } }";
        let payload = serde_json::json!({
            "query": query,
            "variables": { "owner": owner, "repo": name, "cursor": cursor, "withMs": first_page }
        });
        let resp: serde_json::Value = client
            .graphql(&payload)
            .await
            .map_err(|e| format!("Failed to load issues for {owner}/{name}: {e}"))?;
        if let Some(errors) = resp.get("errors").and_then(|e| e.as_array()) {
            if !errors.is_empty() {
                let msg = errors[0]
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("GraphQL error");
                return Err(format!("GraphQL error for {owner}/{name}: {msg}"));
            }
        }
        let repository = match resp.pointer("/data/repository") {
            Some(r) if !r.is_null() => r,
            _ => break,
        };

        if first_page {
            let (page, next) = parse_milestone_page(repository.get("milestones"));
            milestones.extend(page);
            ms_cursor = next;
        }

        if let Some(nodes) = repository
            .pointer("/issues/nodes")
            .and_then(|n| n.as_array())
        {
            for issue in nodes {
                issues.push(parse_issue_node(issue, name));
            }
        }

        let has_next = repository
            .pointer("/issues/pageInfo/hasNextPage")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !has_next {
            break;
        }
        if page == 9 {
            truncated = true;
            break;
        }
        cursor = repository
            .pointer("/issues/pageInfo/endCursor")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        first_page = false;
        if cursor.is_none() {
            break;
        }
    }

    // A repo with more than one page of milestones: fetch the rest, so no
    // milestone falls back to a group without GitHub's counts.
    if ms_cursor.is_some()
        && fetch_more_milestones(client, owner, name, ms_cursor, &mut milestones).await?
    {
        truncated = true;
    }

    Ok(RepoFetch {
        owner: owner.to_string(),
        name: name.to_string(),
        issues,
        milestones,
        truncated,
    })
}

/// Aggregate open issues across all GitHub repos of a project, grouped by
/// milestone and enriched with the linked board's Start/Deadline/Status fields.
/// Feeds the Delivery Radar (one call per project); each result is also kept as
/// the project's radar snapshot for the built-in MCP server.
#[tauri::command]
pub async fn list_milestone_board(
    db: State<'_, Db>,
    project_id: String,
) -> Result<MilestoneBoard, String> {
    crate::commands::radar::fetch_and_save(db.inner(), &project_id).await
}

/// Milestones closed on GitHub this recently still show on the radar.
const RECENTLY_CLOSED_DAYS: i64 = 14;

/// The work of `list_milestone_board`, without persisting the snapshot.
pub async fn load_milestone_board(db: &Db, project_id: &str) -> Result<MilestoneBoard, String> {
    use sqlx::Row;

    // 1) Load repos for the project.
    let repo_rows = sqlx::query(
        "SELECT name, github_owner, github_repo, provider FROM repos WHERE project_id = ?",
    )
    .bind(project_id)
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;

    // 2) Load board config (if any).
    let board = crate::commands::github_boards::project_board(db, project_id).await?;
    let mappings = board
        .as_ref()
        .map(|b| parse_board_mappings(&b.field_mappings));
    let board_linked = mappings
        .as_ref()
        .map(|m| m.board_id.is_some())
        .unwrap_or(false);

    let client = github::client_for_project(db, project_id)
        .await
        .map_err(|e| e.to_string())?;
    // The board is read with the PAT of the account it was configured under,
    // which need not be the project's default account.
    let board_client = match &board {
        Some(b) => github::client_for_account(&b.account_id).map_err(|e| e.to_string())?,
        None => client.clone(),
    };

    // 3) Collect GitHub repos (GitLab not supported here).
    let mut repos: Vec<(String, String)> = Vec::new();
    let mut skipped_non_github = false;
    for repo in &repo_rows {
        let provider: Option<String> = repo.get("provider");
        let provider = provider
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "github".to_string());
        if provider != "github" {
            skipped_non_github = true;
            continue;
        }
        let owner: Option<String> = repo.get("github_owner");
        let name: Option<String> = repo.get("github_repo");
        let (Some(owner), Some(name)) = (owner, name) else {
            continue;
        };
        if owner.is_empty() || name.is_empty() {
            continue;
        }
        repos.push((owner, name));
    }

    // 4) Fetch the board enrichment map and every repo concurrently.
    let board_fut = async {
        if let Some(m) = &mappings {
            let (status_colors, status_options) = match (&m.board_id, &m.status_field_id) {
                (Some(bid), Some(sfid)) => fetch_status_options(&board_client, bid, sfid).await,
                _ => Default::default(),
            };
            (
                fetch_board_item_map(&board_client, m, &status_colors).await,
                status_options,
            )
        } else {
            Default::default()
        }
    };
    let repos_fut =
        futures_util::future::join_all(repos.iter().map(|(o, n)| fetch_repo_board(&client, o, n)));
    let ((board_map, status_options), repo_results) = tokio::join!(board_fut, repos_fut);

    // 5) Assemble: aggregate milestone summaries + enrich issues from the board.
    let mut truncated = false;
    struct MsAcc {
        title: String,
        open: u64,
        closed: u64,
        due: Option<String>,
        links: Vec<MilestoneLink>,
        /// Closed on GitHub in every repo so far.
        all_closed: bool,
        closed_at: Option<String>,
    }
    let mut ms_summary: std::collections::HashMap<String, MsAcc> = std::collections::HashMap::new();
    // Summary keys in fetch order, for the milestones with no open issue listed.
    let mut ms_order: Vec<String> = Vec::new();
    // Keyed `owner/repo#n` so sub-issues can find their parents.
    let mut all_issues: Vec<(String, IssueRow)> = Vec::new();

    for res in repo_results {
        let fetch = res?; // propagate the first repo error, as before
        if fetch.truncated {
            truncated = true;
        }
        for ms in fetch.milestones {
            let key = ms.title.to_lowercase();
            let entry = ms_summary.entry(key.clone()).or_insert_with(|| {
                ms_order.push(key);
                MsAcc {
                    title: ms.title.clone(),
                    open: 0,
                    closed: 0,
                    due: None,
                    links: Vec::new(),
                    all_closed: true,
                    closed_at: None,
                }
            });
            entry.open += ms.open;
            entry.closed += ms.closed;
            // Keep the earliest due date when the same milestone spans repos.
            entry.due = match (entry.due.take(), ms.due) {
                (Some(a), Some(b)) => Some(if a <= b { a } else { b }),
                (Some(a), None) => Some(a),
                (None, b) => b,
            };
            entry.all_closed &= ms.closed_state;
            if ms.closed_state && ms.closed_at > entry.closed_at {
                entry.closed_at = ms.closed_at;
            }
            if !ms.html_url.is_empty() {
                entry.links.push(MilestoneLink {
                    repo: fetch.name.clone(),
                    number: ms.number,
                    html_url: ms.html_url,
                });
            }
        }
        let owner_l = fetch.owner.to_lowercase();
        let name_l = fetch.name.to_lowercase();
        for mut issue in fetch.issues {
            let key = format!("{}/{}#{}", owner_l, name_l, issue.number);
            if let Some(bf) = board_map.get(&key) {
                issue.start_date = bf.start.clone();
                issue.deadline = bf.deadline.clone();
                issue.status = bf.status.clone();
                issue.status_color = bf.status_color.clone();
            }
            all_issues.push((key, issue));
        }
    }
    inherit_parent_deadlines(&mut all_issues, &board_map);

    let summary_group = |acc: &MsAcc| MilestoneGroup {
        title: acc.title.clone(),
        due_on: acc.due.clone(),
        repos: acc.links.iter().map(|l| l.repo.clone()).collect(),
        open_count: acc.open,
        closed_count: acc.closed,
        counts_known: true,
        issues: Vec::new(),
        no_milestone: false,
        links: acc.links.clone(),
        closed_at: if acc.all_closed {
            acc.closed_at.clone()
        } else {
            None
        },
    };

    // 6) Group issues by milestone title.
    const NO_MS: &str = "__no_milestone__";
    let mut order: Vec<String> = Vec::new();
    let mut groups: std::collections::HashMap<String, MilestoneGroup> =
        std::collections::HashMap::new();
    for (_, issue) in all_issues {
        let key = issue
            .milestone_title
            .as_ref()
            .map(|t| t.to_lowercase())
            .unwrap_or_else(|| NO_MS.to_string());
        if !groups.contains_key(&key) {
            order.push(key.clone());
            let group = if key == NO_MS {
                MilestoneGroup {
                    title: "No milestone".to_string(),
                    due_on: None,
                    repos: Vec::new(),
                    open_count: 0,
                    closed_count: 0,
                    counts_known: false,
                    issues: Vec::new(),
                    no_milestone: true,
                    links: Vec::new(),
                    closed_at: None,
                }
            } else if let Some(acc) = ms_summary.get(&key) {
                summary_group(acc)
            } else {
                // Not in the summary (cut milestone list): only the listed
                // open issues are known — counted below.
                MilestoneGroup {
                    title: issue.milestone_title.clone().unwrap_or_default(),
                    due_on: issue.milestone_due_on.clone(),
                    repos: Vec::new(),
                    open_count: 0,
                    closed_count: 0,
                    counts_known: false,
                    issues: Vec::new(),
                    no_milestone: false,
                    links: Vec::new(),
                    closed_at: None,
                }
            };
            groups.insert(key.clone(), group);
        }
        let g = groups.get_mut(&key).unwrap();
        if !g.repos.contains(&issue.repo) {
            g.repos.push(issue.repo.clone());
        }
        g.issues.push(issue);
    }
    // Without GitHub's totals (the no-milestone bucket, a milestone missing
    // from the summary), open_count = number of listed open issues.
    for g in groups.values_mut() {
        if !g.counts_known {
            g.open_count = g.issues.len() as u64;
        }
    }

    // Milestones with no open issue listed (finished, or beyond a cut issue
    // list) still show their progress: every open one, and the ones closed on
    // GitHub within `RECENTLY_CLOSED_DAYS`.
    let recent_cutoff = (chrono::Utc::now() - chrono::Duration::days(RECENTLY_CLOSED_DAYS))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    for key in ms_order {
        if groups.contains_key(&key) {
            continue;
        }
        let acc = &ms_summary[&key];
        let keep = !acc.all_closed
            || acc
                .closed_at
                .as_deref()
                .is_some_and(|c| c >= recent_cutoff.as_str());
        if keep && !acc.links.is_empty() {
            order.push(key.clone());
            groups.insert(key, summary_group(acc));
        }
    }

    let milestones: Vec<MilestoneGroup> = order
        .into_iter()
        .filter_map(|k| groups.remove(&k))
        .collect();

    Ok(MilestoneBoard {
        milestones,
        fetched_at: chrono::Utc::now().to_rfc3339(),
        board_linked,
        truncated,
        skipped_non_github,
        status_options,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        frontmatter_head_sha, inherit_parent_deadlines, is_bot_author, parse_issue_node,
        parse_review_requests_page, pr_map_key, ref_meta, BoardItemFields, SearchPrItem,
    };

    fn sub_issue(
        number: u64,
        deadline: Option<&str>,
        parent: Option<u64>,
    ) -> (String, super::IssueRow) {
        let mut node = serde_json::json!({ "number": number, "title": format!("Issue {number}") });
        if let Some(p) = parent {
            node["parent"] = serde_json::json!({
                "number": p, "title": "Parent", "url": "u",
                "repository": { "name": "Web", "owner": { "login": "Acme" } }
            });
        }
        let mut row = parse_issue_node(&node, "Web");
        row.deadline = deadline.map(|d| d.to_string());
        (format!("acme/web#{number}"), row)
    }

    #[test]
    fn ref_meta_reads_only_the_frontmatter() {
        let md = "---\npr: 7\ntitle: Fix: login: redirect\nauthor: octo\n---\n\n# Fix\n\ntitle: body text\n";
        assert_eq!(
            ref_meta(md),
            (Some("Fix: login: redirect".into()), Some("octo".into()))
        );
        let anon = "---\nissue: 3\ntitle: \nauthor: unknown\n---\n";
        assert_eq!(ref_meta(anon), (None, None));
        assert_eq!(ref_meta("title: no frontmatter\nauthor: x\n"), (None, None));
    }

    #[test]
    fn sub_issues_inherit_the_closest_ancestor_deadline() {
        let mut issues = vec![
            sub_issue(1, Some("2026-12-01"), None), // epic
            sub_issue(2, None, Some(1)),            // story, no deadline
            sub_issue(3, None, Some(2)),            // task under the story
            sub_issue(4, Some("2026-11-20"), Some(1)),
            sub_issue(5, None, Some(9)), // parent closed: only on the board
            sub_issue(6, None, Some(42)), // parent unknown
        ];
        let mut board = std::collections::HashMap::new();
        board.insert(
            "acme/web#9".to_string(),
            BoardItemFields {
                deadline: Some("2026-11-15".into()),
                ..Default::default()
            },
        );
        inherit_parent_deadlines(&mut issues, &board);
        let got: Vec<(Option<&str>, bool)> = issues
            .iter()
            .map(|(_, i)| (i.deadline.as_deref(), i.deadline_inherited))
            .collect();
        assert_eq!(
            got,
            vec![
                (Some("2026-12-01"), false),
                (Some("2026-12-01"), true),
                (Some("2026-12-01"), true),
                (Some("2026-11-20"), false),
                (Some("2026-11-15"), true),
                (None, false),
            ]
        );
        assert_eq!(issues[2].1.parent.as_ref().unwrap().repo, "Web");
    }

    #[test]
    fn is_bot_author_detects_bot_type_and_login_suffix() {
        assert!(is_bot_author("Bot", "dependabot[bot]"));
        assert!(is_bot_author("Bot", "some-app"));
        assert!(is_bot_author("bot", "x"));
        assert!(is_bot_author("User", "renovate[bot]"));
        assert!(is_bot_author("User", "Renovate[BOT]"));
        assert!(!is_bot_author("User", "octocat"));
        assert!(!is_bot_author("User", "robot"));
        assert!(!is_bot_author("Organization", "bot-lovers"));
    }

    #[test]
    fn search_pr_item_reads_draft_next_to_issue() {
        let user = serde_json::json!({
            "login": "dependabot[bot]", "id": 1, "node_id": "n",
            "avatar_url": "https://avatars.githubusercontent.com/u/1",
            "gravatar_id": "", "url": "https://api.github.com/users/x",
            "html_url": "https://github.com/x", "followers_url": "https://api.github.com/x",
            "following_url": "https://api.github.com/x", "gists_url": "https://api.github.com/x",
            "starred_url": "https://api.github.com/x", "subscriptions_url": "https://api.github.com/x",
            "organizations_url": "https://api.github.com/x", "repos_url": "https://api.github.com/x",
            "events_url": "https://api.github.com/x", "received_events_url": "https://api.github.com/x",
            "type": "Bot", "site_admin": false
        });
        let mut item = serde_json::json!({
            "id": 1, "node_id": "n", "url": "https://api.github.com/repos/a/b/issues/1",
            "repository_url": "https://api.github.com/repos/a/b",
            "labels_url": "https://api.github.com/x", "comments_url": "https://api.github.com/x",
            "events_url": "https://api.github.com/x", "html_url": "https://github.com/a/b/pull/1",
            "number": 1, "state": "open", "title": "Bump x", "body": null,
            "user": user, "labels": [], "assignees": [], "author_association": "NONE",
            "locked": false, "comments": 0,
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-02T00:00:00Z",
            "draft": true
        });
        let parsed: SearchPrItem = serde_json::from_value(item.clone()).unwrap();
        assert!(parsed.draft);
        assert_eq!(parsed.issue.user.r#type, "Bot");

        // Older responses / plain issues omit `draft` — default to false.
        item.as_object_mut().unwrap().remove("draft");
        let parsed: SearchPrItem = serde_json::from_value(item).unwrap();
        assert!(!parsed.draft);
    }

    #[test]
    fn parse_review_requests_page_maps_users_and_teams() {
        let resp = serde_json::json!({ "data": { "search": {
            "pageInfo": { "hasNextPage": true, "endCursor": "Y3Vyc29y" },
            "nodes": [
                { "number": 7, "headRefOid": "abc123", "repository": { "nameWithOwner": "Acme/Web" },
                  "createdAt": "2026-01-01T00:00:00Z", "additions": 120, "deletions": 30, "changedFiles": 4,
                  "reviewDecision": "REVIEW_REQUIRED",
                  "commits": { "nodes": [ { "commit": { "statusCheckRollup": { "state": "SUCCESS" } } } ] },
                  "timelineItems": { "nodes": [
                      { "createdAt": "2026-01-02T00:00:00Z", "requestedReviewer": { "login": "me" } },
                      { "createdAt": "2026-01-05T00:00:00Z", "requestedReviewer": { "login": "bob" } },
                      { "createdAt": "2026-01-03T00:00:00Z", "requestedReviewer": { "login": "ME" } },
                      { "createdAt": "2026-01-04T00:00:00Z", "requestedReviewer": {} }
                  ] },
                  "reviewRequests": { "nodes": [
                      { "requestedReviewer": { "__typename": "User", "login": "Me", "avatarUrl": "https://a/me" } },
                      { "requestedReviewer": { "__typename": "User", "login": "bob", "avatarUrl": "https://a/bob" } },
                      { "requestedReviewer": { "__typename": "Team", "slug": "core", "combinedSlug": "acme/core", "avatarUrl": null } },
                      { "requestedReviewer": { "__typename": "EnterpriseTeam", "slug": "sec", "combinedSlug": "ent/sec" } },
                      { "requestedReviewer": { "__typename": "Team", "slug": "legacy" } },
                      { "requestedReviewer": null }
                  ] } },
                // Non-PR hits come back as empty objects — skipped.
                {}
            ]
        } } });
        let own: std::collections::HashSet<String> = ["me".to_string()].into_iter().collect();
        let (map, cursor) = parse_review_requests_page(&resp, &own).unwrap();
        assert_eq!(cursor.as_deref(), Some("Y3Vyc29y"));
        assert_eq!(map.len(), 1);
        let info = &map[&pr_map_key("acme", "web", 7)];
        assert_eq!(info.head_sha.as_deref(), Some("abc123"));
        assert_eq!(
            info.stats.created_at.as_deref(),
            Some("2026-01-01T00:00:00Z")
        );
        assert_eq!(
            (
                info.stats.additions,
                info.stats.deletions,
                info.stats.changed_files
            ),
            (Some(120), Some(30), Some(4))
        );
        assert_eq!(
            info.stats.review_decision.as_deref(),
            Some("REVIEW_REQUIRED")
        );
        assert_eq!(info.stats.ci_state.as_deref(), Some("SUCCESS"));
        // Only requests to the user's own logins count; the latest one wins.
        assert_eq!(
            info.stats.review_requested_at.as_deref(),
            Some("2026-01-03T00:00:00Z")
        );
        assert!(info.stats.reviewers_known);
        // A PR the lookup never answered for keeps the default: reviewers unknown.
        assert!(!super::PrStats::default().reviewers_known);
        let reviewers = &info.reviewers;
        let names: Vec<(&str, &str)> = reviewers
            .iter()
            .map(|r| (r.login_or_slug.as_str(), r.kind.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("bob", "user"),
                ("acme/core", "team"),
                ("ent/sec", "team"),
                ("legacy", "team")
            ]
        );
        assert_eq!(reviewers[0].avatar_url.as_deref(), Some("https://a/bob"));
        assert_eq!(reviewers[1].avatar_url, None);
    }

    #[test]
    fn parse_milestone_page_reads_counts_and_next_cursor() {
        let conn = serde_json::json!({
            "pageInfo": { "hasNextPage": true, "endCursor": "c2" },
            "nodes": [
                { "title": "v1", "number": 4, "url": "https://github.com/o/r/milestone/4", "state": "OPEN",
                  "dueOn": "2026-11-01T00:00:00Z", "open": { "totalCount": 3 }, "closed": { "totalCount": 7 } },
                { "title": "", "dueOn": null },
                { "title": "v2", "number": 5, "url": "u5", "state": "CLOSED", "closedAt": "2026-11-20T08:00:00Z",
                  "dueOn": null, "open": { "totalCount": 0 }, "closed": { "totalCount": 1 } }
            ]
        });
        let (page, next) = super::parse_milestone_page(Some(&conn));
        let brief: Vec<_> = page
            .iter()
            .map(|m| {
                (
                    m.title.as_str(),
                    m.open,
                    m.closed,
                    m.due.as_deref(),
                    m.number,
                )
            })
            .collect();
        assert_eq!(
            brief,
            vec![
                ("v1", 3, 7, Some("2026-11-01T00:00:00Z"), 4),
                ("v2", 0, 1, None, 5)
            ]
        );
        assert_eq!(page[0].html_url, "https://github.com/o/r/milestone/4");
        assert!(!page[0].closed_state && page[0].closed_at.is_none());
        assert!(page[1].closed_state);
        assert_eq!(page[1].closed_at.as_deref(), Some("2026-11-20T08:00:00Z"));
        assert_eq!(next.as_deref(), Some("c2"));

        let last = serde_json::json!({ "pageInfo": { "hasNextPage": false, "endCursor": "c3" }, "nodes": [] });
        assert_eq!(super::parse_milestone_page(Some(&last)), (Vec::new(), None));
        // `@include(if: false)` pages and nulls carry no milestones.
        assert_eq!(super::parse_milestone_page(None), (Vec::new(), None));
        assert_eq!(
            super::parse_milestone_page(Some(&serde_json::Value::Null)),
            (Vec::new(), None)
        );
    }

    #[test]
    fn frontmatter_head_sha_reads_the_pr_header_only() {
        let md = "---\npr: 7\nhead: feat/x\nhead_sha: abc123\ncreated: x\n---\n\n# T\n\nhead_sha: nope\n";
        assert_eq!(frontmatter_head_sha(md).as_deref(), Some("abc123"));
        assert_eq!(frontmatter_head_sha("---\npr: 7\nhead_sha: \n---\n"), None);
        assert_eq!(
            frontmatter_head_sha("# no frontmatter\nhead_sha: abc\n"),
            None
        );
    }

    #[test]
    fn reviewed_elsewhere_spots_a_review_by_another_own_account() {
        let own: std::collections::HashSet<String> = ["me".to_string(), "me-work".to_string()]
            .into_iter()
            .collect();
        let node = |requested_at: &str, reviewed_at: &str, state: &str| {
            serde_json::json!({
                "reviewRequests": { "nodes": [
                    { "requestedReviewer": { "__typename": "User", "login": "Me-Work" } },
                    { "requestedReviewer": { "__typename": "User", "login": "bob" } }
                ] },
                "timelineItems": { "nodes": [
                    { "createdAt": requested_at, "requestedReviewer": { "login": "me-work" } }
                ] },
                "latestReviews": { "nodes": [
                    { "state": "APPROVED", "submittedAt": "2026-01-09T00:00:00Z", "author": { "login": "bob" } },
                    { "state": state, "submittedAt": reviewed_at, "author": { "login": "Me" } }
                ] }
            })
        };
        // Reviewed as `Me` after `me-work` was asked: done.
        let n = node("2026-01-02T00:00:00Z", "2026-01-03T00:00:00Z", "COMMENTED");
        assert_eq!(super::reviewed_elsewhere(&n, &own).as_deref(), Some("Me"));
        // `me-work` was asked again after that review: waiting again.
        let n = node("2026-01-04T00:00:00Z", "2026-01-03T00:00:00Z", "APPROVED");
        assert_eq!(super::reviewed_elsewhere(&n, &own), None);
        // A draft (pending) review doesn't count.
        let n = node("2026-01-02T00:00:00Z", "2026-01-03T00:00:00Z", "PENDING");
        assert_eq!(super::reviewed_elsewhere(&n, &own), None);
        // Request time unknown (outside the timeline window): the review counts.
        let mut n = node(
            "2026-01-02T00:00:00Z",
            "2026-01-03T00:00:00Z",
            "CHANGES_REQUESTED",
        );
        n["timelineItems"]["nodes"] = serde_json::json!([]);
        assert_eq!(super::reviewed_elsewhere(&n, &own).as_deref(), Some("Me"));
        // Only other people reviewed: still waiting on the user.
        let n = serde_json::json!({
            "reviewRequests": { "nodes": [ { "requestedReviewer": { "login": "me" } } ] },
            "latestReviews": { "nodes": [ { "state": "APPROVED", "submittedAt": "2026-01-03T00:00:00Z", "author": { "login": "bob" } } ] }
        });
        assert_eq!(super::reviewed_elsewhere(&n, &own), None);
    }

    #[test]
    fn parse_review_requests_page_last_page_and_errors() {
        let own = std::collections::HashSet::new();
        let last = serde_json::json!({ "data": { "search": {
            "pageInfo": { "hasNextPage": false, "endCursor": "Zm9v" }, "nodes": []
        } } });
        let (map, cursor) = parse_review_requests_page(&last, &own).unwrap();
        assert!(map.is_empty());
        assert_eq!(cursor, None);

        let failed = serde_json::json!({ "data": null, "errors": [{ "message": "rate limited" }] });
        assert_eq!(
            parse_review_requests_page(&failed, &own).unwrap_err(),
            "rate limited"
        );
    }
}

#[cfg(test)]
mod run_record_tests {
    /// The desktop learns a run's Codex account (and the one its thread
    /// resumes on) from the run list.
    #[tokio::test]
    async fn run_list_carries_the_codex_account() {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        for q in [
            "INSERT INTO projects (id, name, path, created_at) VALUES ('p', 'P', '/tmp/p', 'c')",
            "INSERT INTO codex_accounts (id, label, codex_home, created_at) VALUES ('cx', 'Work', '/tmp/cx', 'c')",
            "INSERT INTO runs (id, project_id, type, status, engine, created_at, codex_account_id, codex_account_origin) \
             VALUES ('r1', 'p', 'session', 'done', 'codex', '2026-01-02', 'cx', 'cx'), \
                    ('r2', 'p', 'session', 'done', 'codex', '2026-01-01', NULL, 'gone')",
        ] {
            sqlx::query(q).execute(&db).await.unwrap();
        }
        let runs = super::list_runs_inner(&db, "p".into()).await.unwrap();
        let got: Vec<_> = runs
            .iter()
            .map(|r| {
                (
                    r.id.as_str(),
                    r.codex_account_id.as_deref(),
                    r.codex_account_origin.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![("r1", Some("cx"), Some("cx")), ("r2", None, Some("gone"))]
        );
        let json = serde_json::to_value(&runs[0]).unwrap();
        assert_eq!(json["codex_account_id"], "cx");
        assert_eq!(json["codex_account_origin"], "cx");
    }
}
