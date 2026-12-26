//! "Fetch Issue / PR" for Remote Control (host feature
//! [`crate::remote::protocol::FEATURE_RUN_FETCH`]): the session rail's split
//! button item of the desktop RunView.
//!
//! - `run_fetch_repos` lists a project's repos (name + provider slug) so the
//!   Controller can echo what a pasted link names, as the desktop panel does.
//! - `run_fetch` takes the pasted link itself: the Host parses it, resolves its
//!   repo against the project's own repos (never a repo the Controller picks)
//!   and runs the desktop's `fetch_issue` / `fetch_pr` logic, acking with the
//!   new `fetched` run. A re-send after a lost ack carries the same
//!   `client_msg_id` and gets the same run back.
//!
//! Both are [`crate::remote::command::RUN_FETCH_ACTIONS`]: the client's
//! `run_actions` flag and `multi_run` gate them. The GitHub / GitLab token is
//! the project's linked account, read by the desktop command on the Host
//! (fail-closed: no linked account = refused); only stable codes go back.

use crate::remote::audit;
use crate::remote::command::{MessageClaim, RejectReason};
use crate::remote::handler::{
    accept, command_ack, command_ack_for, message_claim_as, reject, send_payload, ClaimResult,
    HandlerCtx,
};
use crate::remote::protocol::{CmdPayload, FetchRepo, StreamPayload};
use std::sync::Arc;

/// Longest link `run_fetch` takes.
const MAX_URL: usize = 2048;

/// An issue or a PR / MR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    Issue,
    Pr,
}

/// What a pasted link names: the desktop RunView's `parseIssueOrPrUrl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedRef {
    pub kind: RefKind,
    pub number: u64,
    /// `owner/repo` (GitHub), or the full project path (GitLab).
    pub slug: String,
}

/// The leading digits of `s`, as a number (at least one digit).
fn leading_number(s: &str) -> Option<u64> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s[..end].parse().ok()
}

/// Parse an issue / PR / MR link. Anything else — a bare number included — is
/// None: a number alone names neither the repo nor the kind.
///
/// GitLab: `host/group/sub/project/-/merge_requests|issues/N`; GitHub (and
/// GHE, the host is ignored): `host/owner/repo/pull|issues/N`. The scheme is
/// optional and anything after the number is ignored.
pub fn parse_ref_url(input: &str) -> Option<ParsedRef> {
    let val = input.trim();
    let lower = val.to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &val[8..]
    } else if lower.starts_with("http://") {
        &val[7..]
    } else {
        val
    };
    let (host, path) = rest.split_once('/')?;
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return None;
    }

    // GitLab: the ref sits under a `/-/` separator.
    let mut from = 0;
    while let Some(i) = path[from..].find("/-/") {
        let at = from + i;
        let project = &path[..at];
        let after = &path[at + 3..];
        if let Some((kind, tail)) = after.split_once('/') {
            let kind = match kind.to_ascii_lowercase().as_str() {
                "merge_requests" => Some(RefKind::Pr),
                "issues" => Some(RefKind::Issue),
                _ => None,
            };
            if let (Some(kind), Some(number), false) =
                (kind, leading_number(tail), project.is_empty())
            {
                return Some(ParsedRef {
                    kind,
                    number,
                    slug: project.to_string(),
                });
            }
        }
        from = at + 1;
    }

    // GitHub: owner/repo/pull|issues/N.
    let mut parts = path.splitn(4, '/');
    let (owner, repo, kind, tail) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let word = |s: &str| !s.is_empty() && !s.chars().any(char::is_whitespace);
    if !word(owner) || !word(repo) {
        return None;
    }
    let kind = match kind.to_ascii_lowercase().as_str() {
        "pull" => RefKind::Pr,
        "issues" => RefKind::Issue,
        _ => return None,
    };
    Some(ParsedRef {
        kind,
        number: leading_number(tail)?,
        slug: format!("{owner}/{repo}"),
    })
}

/// A repo's slug as a pasted link spells it (the desktop's `repoSlug`).
fn repo_slug(r: &crate::commands::projects::Repo) -> Option<String> {
    let s = if r.provider == "gitlab" {
        r.gitlab_project_path.clone()?
    } else {
        format!(
            "{}/{}",
            r.github_owner.as_deref()?,
            r.github_repo.as_deref()?
        )
    };
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// The project's repo `slug` names (case-insensitive), if any.
fn resolve<'a>(repos: &'a [FetchRepo], slug: &str) -> Option<&'a FetchRepo> {
    repos.iter().find(|r| {
        r.slug
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case(slug))
    })
}

/// The stable code a failed fetch acks with; the error text itself (which may
/// quote a provider answer, a URL or an account) only goes to the debug log.
///
/// Provider failures get `fetch_*` codes so they never read as the Host's own
/// `not_found` (unknown project) or `rate_limited` (its command budget):
/// `fetch_not_found` (404 — or no access: GitHub hides private repos),
/// `fetch_auth` (token refused), `fetch_forbidden` (token lacks access),
/// `fetch_rate_limited`, `fetch_network`, else `fetch_failed`.
pub fn error_code(e: &str) -> &'static str {
    const NO_ACCOUNT: [&str; 6] = [
        "No GitHub account linked",
        "No PAT stored",
        "GitHub account not found",
        "Chưa cấu hình GitLab account",
        "Không tìm thấy GitLab account",
        "GitLab account chưa có PAT",
    ];
    if e.contains("NO_LINKED_ISSUE") {
        return "no_linked_issue";
    }
    if NO_ACCOUNT.iter().any(|m| e.contains(m)) {
        return "no_account";
    }
    let l = e.to_lowercase();
    let any = |needles: &[&str]| needles.iter().any(|n| l.contains(n));
    // GitHub answers a rate limit with 403 / 429: checked before forbidden.
    if any(&["rate limit", "api 429", " 429"]) {
        "fetch_rate_limited"
    } else if any(&["api 401", "401 unauthorized", "bad credentials"]) {
        "fetch_auth"
    } else if any(&["api 403", "403 forbidden", "not accessible by"]) {
        "fetch_forbidden"
    } else if any(&["api 404", "(404)", "not found"]) {
        "fetch_not_found"
    } else if any(&[
        "github request failed",
        "lỗi kết nối",
        "timed out",
        "timeout",
        "connect",
        "dns",
    ]) {
        "fetch_network"
    } else {
        "fetch_failed"
    }
}

pub async fn handle(ctx: &Arc<HandlerCtx>, cmd: &CmdPayload) {
    if !ctx.multi_run {
        return refuse(ctx, cmd, RejectReason::NotAllowed).await;
    }
    match cmd.action.as_str() {
        "run_fetch_repos" => handle_repos(ctx, cmd).await,
        "run_fetch" => handle_fetch(ctx, cmd).await,
        _ => refuse(ctx, cmd, RejectReason::NotAllowed).await,
    }
}

async fn refuse(ctx: &HandlerCtx, cmd: &CmdPayload, reason: RejectReason) {
    reject(ctx, &cmd.action, None, reason).await;
    command_ack(ctx, cmd, false, Some(reason.as_str())).await;
}

/// The project the command names, when it exists.
async fn project_id(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<String, RejectReason> {
    let id = cmd
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(RejectReason::Malformed)?;
    let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM projects WHERE id = ?")
        .bind(id)
        .fetch_optional(&ctx.db)
        .await
        .ok()
        .flatten();
    known.map(|_| id.to_string()).ok_or(RejectReason::NotFound)
}

async fn project_repos(ctx: &HandlerCtx, project_id: &str) -> Result<Vec<FetchRepo>, String> {
    let repos = crate::commands::projects::list_repos_inner(&ctx.db, project_id).await?;
    Ok(repos
        .iter()
        .map(|r| FetchRepo {
            id: r.id.clone(),
            name: r.name.clone(),
            provider: r.provider.clone(),
            slug: repo_slug(r),
        })
        .collect())
}

async fn handle_repos(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let pid = match project_id(ctx, cmd).await {
        Ok(p) => p,
        Err(r) => return refuse(ctx, cmd, r).await,
    };
    match project_repos(ctx, &pid).await {
        Ok(repos) => {
            send_payload(
                ctx,
                StreamPayload::FetchRepos {
                    command_id: cmd.command_id.clone(),
                    project_id: pid,
                    repos,
                },
            )
            .await;
            accept(ctx, &cmd.action, None, None).await;
            command_ack(ctx, cmd, true, None).await;
        }
        Err(e) => {
            tracing::debug!(event = "remote_run_fetch_failed", action = %cmd.action, detail = %e);
            refuse(ctx, cmd, RejectReason::ActionFailed).await;
        }
    }
}

/// Why a fetch did not create a run.
enum Failure {
    Rejected(RejectReason),
    /// A stable code (see [`error_code`]).
    Failed(&'static str),
}

async fn handle_fetch(ctx: &HandlerCtx, cmd: &CmdPayload) {
    let key = cmd
        .client_msg_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .map(|id| format!("run_fetch:{id}"));
    if let Some(key) = &key {
        if message_claim_as(ctx, cmd, key, ClaimResult::Run).await != MessageClaim::Fresh {
            return;
        }
    }
    let result = fetch(ctx, cmd).await;
    if let Some(key) = &key {
        let mut idem = ctx.idem.lock().await;
        match &result {
            Ok(run_id) => idem.finish_message_with(key, Some(run_id)),
            Err(_) => idem.finish_message(key, false),
        }
    }
    match result {
        Ok(run_id) => {
            crate::remote::live_lists::emit_runs_changed(&ctx.app);
            accept(ctx, &cmd.action, Some(&run_id), None).await;
            command_ack_for(ctx, cmd, true, None, Some(run_id)).await;
        }
        Err(Failure::Rejected(reason)) => refuse(ctx, cmd, reason).await,
        Err(Failure::Failed(code)) => {
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                None,
                &cmd.action,
                audit::RESULT_REJECTED,
                Some(code),
            )
            .await;
            command_ack(ctx, cmd, false, Some(code)).await;
        }
    }
}

async fn fetch(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<String, Failure> {
    let pid = project_id(ctx, cmd).await.map_err(Failure::Rejected)?;
    let url = cmd.source_url.as_deref().map(str::trim).unwrap_or("");
    if url.is_empty() || url.len() > MAX_URL {
        return Err(Failure::Rejected(RejectReason::Malformed));
    }
    let parsed = parse_ref_url(url).ok_or(Failure::Failed("not_a_url"))?;
    if parsed.number == 0 || cmd.linked_issue == Some(0) {
        return Err(Failure::Rejected(RejectReason::Malformed));
    }
    let repos = project_repos(ctx, &pid).await.map_err(|e| {
        tracing::debug!(event = "remote_run_fetch_failed", detail = %e);
        Failure::Failed("action_failed")
    })?;
    let repo = resolve(&repos, &parsed.slug).ok_or(Failure::Failed("repo_not_in_project"))?;
    let run = match parsed.kind {
        RefKind::Issue => {
            crate::commands::github::fetch_issue_inner(
                &ctx.db,
                pid,
                repo.id.clone(),
                parsed.number,
                None,
            )
            .await
        }
        RefKind::Pr => {
            crate::commands::github::fetch_pr_inner(
                &ctx.db,
                pid,
                repo.id.clone(),
                parsed.number,
                cmd.linked_issue,
                None,
                None,
                None,
            )
            .await
        }
    }
    .map_err(|e| {
        tracing::debug!(event = "remote_run_fetch_failed", detail = %e);
        Failure::Failed(error_code(&e))
    })?;
    Ok(run.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(kind: RefKind, number: u64, slug: &str) -> Option<ParsedRef> {
        Some(ParsedRef {
            kind,
            number,
            slug: slug.into(),
        })
    }

    #[test]
    fn parses_github_links_like_the_desktop() {
        assert_eq!(
            parse_ref_url("https://github.com/acme/web/pull/42"),
            p(RefKind::Pr, 42, "acme/web")
        );
        assert_eq!(
            parse_ref_url("  github.com/acme/web/issues/7  "),
            p(RefKind::Issue, 7, "acme/web")
        );
        assert_eq!(
            parse_ref_url("HTTP://ghe.corp/Acme/Web/PULL/3/files"),
            p(RefKind::Pr, 3, "Acme/Web")
        );
        assert_eq!(
            parse_ref_url("https://github.com/acme/web/pull/12#discussion_r1"),
            p(RefKind::Pr, 12, "acme/web")
        );
    }

    #[test]
    fn parses_gitlab_links_with_subgroups() {
        assert_eq!(
            parse_ref_url("https://gitlab.com/group/sub/proj/-/merge_requests/9"),
            p(RefKind::Pr, 9, "group/sub/proj")
        );
        assert_eq!(
            parse_ref_url("gitlab.example/g/p/-/issues/5/designs"),
            p(RefKind::Issue, 5, "g/p")
        );
    }

    #[test]
    fn anything_else_is_not_a_link() {
        for bad in [
            "",
            "#42",
            "42",
            "https://github.com/acme/web",
            "https://github.com/acme/web/pull/",
            "https://github.com/acme/web/commit/42",
            "https://github.com/acme/web/pull/abc",
            "https://gitlab.com/-/issues/3",
            "https:///acme/web/pull/1",
            "acme/web/pull/1",
        ] {
            // "acme/web/pull/1" reads `acme` as the host: web/pull is no ref.
            assert_eq!(parse_ref_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_link_resolves_only_to_the_projects_own_repo() {
        let repos = vec![
            FetchRepo {
                id: "r1".into(),
                name: "web".into(),
                provider: "github".into(),
                slug: Some("acme/web".into()),
            },
            FetchRepo {
                id: "r2".into(),
                name: "local".into(),
                provider: "github".into(),
                slug: None,
            },
            FetchRepo {
                id: "r3".into(),
                name: "proj".into(),
                provider: "gitlab".into(),
                slug: Some("g/sub/proj".into()),
            },
        ];
        assert_eq!(
            resolve(&repos, "ACME/Web").map(|r| r.id.as_str()),
            Some("r1")
        );
        assert_eq!(
            resolve(&repos, "g/sub/proj").map(|r| r.id.as_str()),
            Some("r3")
        );
        assert!(resolve(&repos, "other/web").is_none());
        assert!(resolve(&repos, "").is_none());
    }

    #[test]
    fn repo_slug_matches_the_desktop() {
        let mut r = crate::commands::projects::Repo {
            id: "r".into(),
            project_id: "p".into(),
            name: "n".into(),
            path: "/x".into(),
            github_owner: Some("o".into()),
            github_repo: Some("r".into()),
            created_at: String::new(),
            provider: "github".into(),
            gitlab_project_path: None,
            gitlab_project_id: None,
        };
        assert_eq!(repo_slug(&r).as_deref(), Some("o/r"));
        r.github_repo = None;
        assert_eq!(repo_slug(&r), None);
        r.provider = "gitlab".into();
        r.gitlab_project_path = Some("g/p".into());
        assert_eq!(repo_slug(&r).as_deref(), Some("g/p"));
    }

    #[test]
    fn failures_ack_stable_codes_only() {
        assert_eq!(error_code("NO_LINKED_ISSUE"), "no_linked_issue");
        assert_eq!(
            error_code("No GitHub account linked to this project. Link one in project settings."),
            "no_account"
        );
        assert_eq!(
            error_code("No PAT stored for the linked GitHub account. Re-enter it in Settings."),
            "no_account"
        );
        assert_eq!(
            error_code(
                "Chưa cấu hình GitLab account cho project. Hãy link account trong cài đặt project."
            ),
            "no_account"
        );
        assert_eq!(
            error_code("GitLab account chưa có PAT. Hãy nhập lại token trong cài đặt."),
            "no_account"
        );
    }

    #[test]
    fn github_failures_are_classified() {
        for (text, code) in [
            ("GitHub API 404: Not Found", "fetch_not_found"),
            ("GitHub API 401: Bad credentials", "fetch_auth"),
            (
                "GitHub API 403: Resource not accessible by personal access token",
                "fetch_forbidden",
            ),
            (
                "GitHub API 403: API rate limit exceeded for user ID 1.",
                "fetch_rate_limited",
            ),
            (
                "GitHub API 403: You have exceeded a secondary rate limit.",
                "fetch_rate_limited",
            ),
            ("GitHub API 429: Too Many Requests", "fetch_rate_limited"),
            (
                "GitHub request failed: Hyper Error: error trying to connect: dns error",
                "fetch_network",
            ),
            (
                "GitHub request failed: Service Error: operation timed out",
                "fetch_network",
            ),
            ("GitHub API 500: Server Error", "fetch_failed"),
            (
                "GitHub API 422: Validation Failed (token ghp_SECRET)",
                "fetch_failed",
            ),
            ("No such file or directory (os error 2)", "fetch_failed"),
        ] {
            assert_eq!(error_code(text), code, "{text}");
        }
    }

    #[test]
    fn gitlab_failures_are_classified() {
        for (text, code) in [
            (
                "GitLab API 401 Unauthorized. Kiểm tra: token còn hạn/đúng",
                "fetch_auth",
            ),
            (
                "GitLab API 403 Forbidden. Token thiếu quyền truy cập project này.",
                "fetch_forbidden",
            ),
            (
                "Không tìm thấy issue/MR trên GitLab (404). Kiểm tra IID và project.",
                "fetch_not_found",
            ),
            ("GitLab API lỗi: 429.", "fetch_rate_limited"),
            (
                "Lỗi kết nối tới GitLab. Kiểm tra mạng và host.",
                "fetch_network",
            ),
            ("GitLab API lỗi: 502.", "fetch_failed"),
            ("GitLab trả về dữ liệu không hợp lệ.", "fetch_failed"),
        ] {
            assert_eq!(error_code(text), code, "{text}");
        }
    }

    #[test]
    fn a_code_never_carries_the_error_text() {
        let codes = [
            "no_linked_issue",
            "no_account",
            "fetch_not_found",
            "fetch_auth",
            "fetch_forbidden",
            "fetch_rate_limited",
            "fetch_network",
            "fetch_failed",
        ];
        for text in [
            "GitHub API 404: Not Found ghp_SECRET",
            "https://x/y?private_token=abc",
            "",
        ] {
            assert!(codes.contains(&error_code(text)), "{text}");
        }
    }

    #[test]
    fn the_repos_frame_carries_no_path_or_account() {
        let v = serde_json::to_value(StreamPayload::FetchRepos {
            command_id: Some("c1".into()),
            project_id: "p".into(),
            repos: vec![
                FetchRepo {
                    id: "r1".into(),
                    name: "web".into(),
                    provider: "github".into(),
                    slug: Some("o/web".into()),
                },
                FetchRepo {
                    id: "r2".into(),
                    name: "x".into(),
                    provider: "github".into(),
                    slug: None,
                },
            ],
        })
        .unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "kind": "fetch_repos",
                "command_id": "c1",
                "project_id": "p",
                "repos": [
                    { "id": "r1", "name": "web", "provider": "github", "slug": "o/web" },
                    { "id": "r2", "name": "x", "provider": "github" },
                ],
            })
        );
    }

    #[test]
    fn the_fetch_command_reads_its_fields() {
        let cmd: CmdPayload = serde_json::from_value(serde_json::json!({
            "kind": "cmd",
            "action": "run_fetch",
            "project_id": "p",
            "source_url": "https://github.com/o/r/pull/1",
            "linked_issue": 7,
            "client_msg_id": "m1",
        }))
        .unwrap();
        assert_eq!(cmd.linked_issue, Some(7));
        assert_eq!(
            cmd.source_url.as_deref(),
            Some("https://github.com/o/r/pull/1")
        );
    }
}
