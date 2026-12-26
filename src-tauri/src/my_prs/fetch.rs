//! Read every account's open PRs from GitHub (GraphQL search), one
//! [`AccountFetch`] per account. Read-only.

use super::classify::{needs_last_comments, parse_pr, Pr, LAST_COMMENTS, REFUSED};
use crate::commands::github::github_error;
use crate::db::Db;
use crate::{github, secrets};
use octocrab::Octocrab;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// `@me` is the token's own user, so each account brings its own PRs.
const QUERY: &str = "is:open is:pr author:@me archived:false sort:updated-desc";

/// 25 PRs × 50 threads × 20 comments: about 30k nodes (GitHub allows 500k) and
/// 14 rate-limit points per page (of 5000 an hour). What doesn't fit is read
/// separately where it matters ([`load_older_threads`], [`load_last_comments`]).
const SEARCH_QUERY: &str = "query($q:String!,$cursor:String){ search(type:ISSUE, query:$q, first:25, after:$cursor){ pageInfo{ hasNextPage endCursor } nodes{ ... on PullRequest{ id number title url isDraft createdAt updatedAt headRefOid headRefName mergeable reviewDecision author{ login } repository{ nameWithOwner } commits(last:1){ nodes{ commit{ statusCheckRollup{ state } } } } reviewRequests(first:50){ pageInfo{ hasNextPage } nodes{ requestedReviewer{ __typename ... on User{ login avatarUrl } ... on Bot{ login avatarUrl } ... on Mannequin{ login avatarUrl } %TEAMS% } } } latestOpinionatedReviews(last:50){ pageInfo{ hasPreviousPage } nodes{ state submittedAt body commit{ oid } author{ __typename login avatarUrl } } } reviews(last:40){ nodes{ state submittedAt body author{ __typename login avatarUrl } } } comments(last:30){ nodes{ createdAt body author{ __typename login } } } reviewThreads(last:50){ %THREADS% } } } } }";
/// The threads before those [`SEARCH_QUERY`] returned, for a PR with many.
const THREADS_QUERY: &str = "query($id:ID!,$before:String){ node(id:$id){ ... on PullRequest{ reviewThreads(last:50, before:$before){ %THREADS% } } } }";
const THREADS: &str = "pageInfo{ hasPreviousPage startCursor } nodes{ id isResolved path line originalLine comments(first:20){ totalCount nodes{ createdAt body url author{ __typename login } } } }";
/// The end of threads that start with more than 20 comments by bots or the user.
const LAST_COMMENTS_QUERY: &str = "query($ids:[ID!]!){ nodes(ids:$ids){ ... on PullRequestReviewThread{ id comments(last:50){ nodes{ createdAt author{ __typename login } } } } } }";
const RECHECK_QUERY: &str =
    "query($ids:[ID!]!){ nodes(ids:$ids){ ... on PullRequest{ id state mergeable } } }";
/// Most ids GitHub takes in one `nodes` query.
const MAX_IDS: usize = 100;
const TEAMS: &str =
    "... on Team{ slug combinedSlug avatarUrl } ... on EnterpriseTeam{ slug combinedSlug }";

/// Most pages read per account (the most recently updated 250 PRs).
const MAX_PAGES: usize = 10;
/// Most extra thread pages read per PR.
const MAX_THREAD_PAGES: usize = 5;
const ATTEMPTS: u32 = 3;
/// Upper bound on one account, so a stuck one can't hold back the others.
const ACCOUNT_TIMEOUT: Duration = Duration::from_secs(120);
/// Time GitHub gets to work out `mergeable` before it is asked again (asking
/// is what makes it start).
const RECHECK_AFTER: Duration = if cfg!(test) {
    Duration::from_millis(1)
} else {
    Duration::from_secs(3)
};

pub(super) struct AccountFetch {
    pub account_id: String,
    pub account_label: String,
    /// The PRs just read; None when the account failed.
    pub prs: Option<Vec<Pr>>,
    /// PRs known from before that could not be read this time.
    pub kept: Vec<Pr>,
    /// Why the account failed, or why some of its PRs are missing.
    pub error: Option<String>,
}

/// What one account's search gave.
#[derive(Debug, Default)]
struct Found {
    prs: Vec<Pr>,
    /// GitHub refused to show some of the PRs (why).
    hidden: Option<String>,
}

/// Account id → its PRs as last known.
pub(super) type Known = HashMap<String, Vec<Pr>>;

/// Fetch all validated accounts that have a PAT, at once. Err only when the
/// local database can't be read; a failing account has its own `error`.
pub(super) async fn fetch_all(db: &Db, known: &Known) -> Result<Vec<AccountFetch>, String> {
    let rows = sqlx::query(
        "SELECT id, label, username FROM github_accounts WHERE username IS NOT NULL AND username != '' ORDER BY created_at ASC",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let own: HashSet<String> = rows
        .iter()
        .map(|r| r.get::<String, _>("username").to_lowercase())
        .collect();
    let projects = project_names(db).await?;

    let accounts = rows
        .iter()
        .map(|r| (r.get::<String, _>("id"), r.get::<String, _>("label")))
        .filter(|(id, _)| secrets::has_account_pat(id));
    let (own, projects) = (&own, &projects);
    Ok(
        futures_util::future::join_all(accounts.map(|(account_id, account_label)| async move {
            let client = github::client_for_account(&account_id).map_err(|e| e.to_string());
            let fetch =
                async { fetch_account(&client?, &account_id, &account_label, own, known).await };
            let mut fetched =
                within(ACCOUNT_TIMEOUT, &account_id, &account_label, known, fetch).await;
            for pr in fetched.prs.iter_mut().flatten() {
                pr.item.account_id = Some(account_id.clone());
                let repo = (pr.item.owner.to_lowercase(), pr.item.repo.to_lowercase());
                let project = projects.get(&repo);
                pr.item.project_name = project.map(|(_, name)| name.clone());
                pr.item.project_id = project.map(|(id, _)| id.clone());
            }
            fetched
        }))
        .await,
    )
}

/// `fetch` (PRs, kept PRs, why some are missing), or the account's known PRs
/// when it fails or takes longer than `limit`.
async fn within(
    limit: Duration,
    account_id: &str,
    account_label: &str,
    known: &Known,
    fetch: impl std::future::Future<Output = Result<(Vec<Pr>, Vec<Pr>, Option<String>), String>>,
) -> AccountFetch {
    let result = tokio::time::timeout(limit, fetch)
        .await
        .unwrap_or_else(|_| Err("Timed out fetching pull requests from GitHub".to_string()));
    let (prs, kept, error) = match result {
        Ok((prs, kept, error)) => (Some(prs), kept, error),
        Err(e) => (
            None,
            known.get(account_id).cloned().unwrap_or_default(),
            Some(e),
        ),
    };
    AccountFetch {
        account_id: account_id.to_string(),
        account_label: account_label.to_string(),
        prs,
        kept,
        error,
    }
}

/// (owner, repo), lowercased → (id, name) of the devdy project tracking it
/// (the first one).
async fn project_names(db: &Db) -> Result<HashMap<(String, String), (String, String)>, String> {
    let rows = sqlx::query(
        "SELECT p.id AS id, p.name AS name, r.github_owner AS owner, r.github_repo AS repo
         FROM repos r JOIN projects p ON p.id = r.project_id
         WHERE r.github_owner IS NOT NULL AND r.github_repo IS NOT NULL
         ORDER BY r.created_at ASC",
    )
    .fetch_all(db)
    .await
    .map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    for r in rows {
        let key = (
            r.get::<String, _>("owner").to_lowercase(),
            r.get::<String, _>("repo").to_lowercase(),
        );
        out.entry(key)
            .or_insert_with(|| (r.get("id"), r.get("name")));
    }
    Ok(out)
}

async fn fetch_account(
    client: &Octocrab,
    account_id: &str,
    label: &str,
    own: &HashSet<String>,
    known: &Known,
) -> Result<(Vec<Pr>, Vec<Pr>, Option<String>), String> {
    let Found { mut prs, hidden } = search(client, label, own).await?;
    let before = known.get(account_id).map(Vec::as_slice).unwrap_or_default();
    // With PRs hidden, one that is missing may still be open.
    let mut kept: Vec<Pr> = Vec::new();
    if hidden.is_some() {
        let read: HashSet<&str> = prs.iter().map(|p| p.item.key.as_str()).collect();
        kept.extend(
            before
                .iter()
                .filter(|p| !read.contains(p.item.key.as_str()))
                .cloned(),
        );
    }
    let unknown = || prs.iter().filter(|p| p.mergeable_unknown);
    if unknown().next().is_some() {
        tokio::time::sleep(RECHECK_AFTER).await;
    }
    let ids: Vec<&str> = unknown()
        .chain(&kept)
        .map(|p| p.id.as_str())
        .filter(|id| !id.is_empty())
        .collect();
    let now = recheck(client, &ids).await;
    kept.retain(|p| now.get(&p.id).is_none_or(|n| n.open));
    for pr in prs.iter_mut().filter(|p| p.mergeable_unknown) {
        match now.get(&pr.id).map(|n| n.mergeable.as_str()) {
            Some(m @ ("MERGEABLE" | "CONFLICTING")) => {
                pr.mergeable_unknown = false;
                pr.set_conflict(m == "CONFLICTING");
            }
            // Still unknown: as it was last time.
            _ => {
                let is_it = |p: &&Pr| p.item.key == pr.item.key;
                let last = before
                    .iter()
                    .find(is_it)
                    .or_else(|| known.values().flatten().find(is_it));
                pr.set_conflict(last.is_some_and(|p| p.item.conflict));
            }
        }
    }
    Ok((prs, kept, hidden))
}

struct Rechecked {
    open: bool,
    mergeable: String,
}

/// The current state of PRs by id. Best effort: what can't be read is left out.
async fn recheck(client: &Octocrab, ids: &[&str]) -> HashMap<String, Rechecked> {
    let mut out = HashMap::new();
    for ids in ids.chunks(MAX_IDS) {
        let payload = json!({ "query": RECHECK_QUERY, "variables": { "ids": ids } });
        let resp: Value = match client.graphql(&payload).await {
            Ok(resp) => resp,
            Err(e) => {
                tracing::warn!(event = "my_prs_recheck_failed", error = %github_error(e));
                continue;
            }
        };
        for n in resp
            .pointer("/data/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let text = |k: &str| n.get(k).and_then(Value::as_str);
            if let (Some(id), Some(state)) = (text("id"), text("state")) {
                let mergeable = text("mergeable").unwrap_or_default().to_string();
                out.insert(
                    id.to_string(),
                    Rechecked {
                        open: state == "OPEN",
                        mergeable,
                    },
                );
            }
        }
    }
    out
}

/// Every open PR of the client's user.
async fn search(client: &Octocrab, label: &str, own: &HashSet<String>) -> Result<Found, String> {
    let mut found = Found::default();
    let mut cursor: Option<String> = None;
    let mut with_teams = true;
    for page_no in 1..=MAX_PAGES {
        let vars = json!({ "q": QUERY, "cursor": cursor });
        let mut answer = ask(
            client,
            &query(SEARCH_QUERY, with_teams),
            &vars,
            "/data/search",
        )
        .await;
        if with_teams && matches!(answer, Err(AskError::MissingScope(_))) {
            // Team names need `read:org`; the list is worth having without them.
            with_teams = false;
            answer = ask(
                client,
                &query(SEARCH_QUERY, with_teams),
                &vars,
                "/data/search",
            )
            .await;
        }
        let Answer {
            data: mut search,
            refused,
        } = answer.map_err(AskError::into_message)?;
        found.hidden = found.hidden.or(mark_refused(&mut search, &refused));
        for node in search
            .pointer_mut("/nodes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            load_older_threads(client, node).await?;
            load_last_comments(client, node).await;
            found.prs.extend(parse_pr(node, own, label));
        }
        cursor = next_cursor(&search, "/pageInfo/hasNextPage", "/pageInfo/endCursor");
        if cursor.is_none() {
            break;
        }
        if page_no == MAX_PAGES {
            tracing::warn!(event = "my_prs_truncated", prs = found.prs.len());
        }
    }
    // Everything was refused (e.g. SAML SSO not authorized): not "no PRs".
    match found.hidden {
        Some(message) if found.prs.is_empty() => Err(message),
        _ => Ok(found),
    }
}

/// Note on each PR of `search` which of its fields were refused ([`REFUSED`]).
/// Returns why whole PRs are missing, when some are.
fn mark_refused(search: &mut Value, refused: &[Refused]) -> Option<String> {
    let mut hidden = None;
    for r in refused {
        // Path: search, nodes, <index>, <field>, …
        let node = r
            .path
            .get(2)
            .and_then(Value::as_u64)
            .and_then(|i| search.pointer_mut(&format!("/nodes/{i}")));
        match (node, r.path.get(3).and_then(Value::as_str)) {
            (Some(node), Some(field)) if node.is_object() => {
                if !node[REFUSED].is_object() {
                    node[REFUSED] = json!({});
                }
                node[REFUSED][field] = json!(true);
            }
            _ => {
                hidden.get_or_insert_with(|| r.message.clone());
            }
        }
    }
    hidden
}

fn query(template: &str, with_teams: bool) -> String {
    template
        .replace("%THREADS%", THREADS)
        .replace("%TEAMS%", if with_teams { TEAMS } else { "" })
}

/// Add the threads before the ones `node` came with, so an old open one can't
/// go unnoticed. `pageInfo` keeps telling whether some are still unread.
async fn load_older_threads(client: &Octocrab, node: &mut Value) -> Result<(), String> {
    let Some(id) = node.get("id").and_then(Value::as_str).map(str::to_string) else {
        return Ok(());
    };
    let cursor = |v: &Value, at: &str| {
        next_cursor(
            v,
            &format!("{at}/pageInfo/hasPreviousPage"),
            &format!("{at}/pageInfo/startCursor"),
        )
    };
    let mut before = cursor(node, "/reviewThreads");
    for _ in 0..MAX_THREAD_PAGES {
        if before.is_none() {
            break;
        }
        let vars = json!({ "id": id, "before": before });
        let Answer {
            data: mut page,
            refused,
        } = ask(
            client,
            &query(THREADS_QUERY, false),
            &vars,
            "/data/node/reviewThreads",
        )
        .await
        .map_err(AskError::into_message)?;
        if !refused.is_empty() {
            node[REFUSED] = json!({ "reviewThreads": true });
        }
        before = cursor(&page, "");
        node["reviewThreads"]["pageInfo"] = page["pageInfo"].take();
        if let (Some(all), Some(older)) = (
            node.pointer_mut("/reviewThreads/nodes")
                .and_then(Value::as_array_mut),
            page.pointer_mut("/nodes").and_then(Value::as_array_mut),
        ) {
            all.append(older);
        }
    }
    Ok(())
}

/// Read the end of the long open threads. On failure
/// they stay unread, which counts as a person (`classify::threads`).
async fn load_last_comments(client: &Octocrab, node: &mut Value) {
    let Some(threads) = node
        .pointer_mut("/reviewThreads/nodes")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    let mut long: Vec<&mut Value> = threads
        .iter_mut()
        .filter(|t| needs_last_comments(t))
        .collect();
    for batch in long.chunks_mut(MAX_IDS) {
        let ids: Vec<&Value> = batch.iter().map(|t| &t["id"]).collect();
        let vars = json!({ "ids": ids });
        let mut data = match ask(client, LAST_COMMENTS_QUERY, &vars, "/data").await {
            Ok(answer) => answer.data,
            Err(e) => {
                tracing::warn!(event = "my_prs_last_comments_failed", error = %e.into_message());
                continue;
            }
        };
        for end in data
            .pointer_mut("/nodes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let Some(thread) = batch
                .iter_mut()
                .find(|t| end.is_object() && t["id"] == end["id"])
            else {
                continue;
            };
            // Only the part not read yet: the two ends may overlap.
            let count =
                |t: &Value, at: &str| t.pointer(at).and_then(Value::as_array).map_or(0, Vec::len);
            let total = thread
                .pointer("/comments/totalCount")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let unread = total.saturating_sub(count(thread, "/comments/nodes"));
            if let Some(last) = end
                .pointer_mut("/comments/nodes")
                .and_then(Value::as_array_mut)
            {
                let overlap = last.len().saturating_sub(unread);
                thread[LAST_COMMENTS] = last.split_off(overlap).into();
            }
        }
    }
}

fn next_cursor(v: &Value, has_more: &str, cursor: &str) -> Option<String> {
    if v.pointer(has_more).and_then(Value::as_bool) != Some(true) {
        return None;
    }
    v.pointer(cursor)
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[derive(Debug, PartialEq)]
enum AskError {
    /// The token lacks a scope the query needs; asking again won't help.
    MissingScope(String),
    Failed(String),
}

impl AskError {
    fn into_message(self) -> String {
        match self {
            AskError::MissingScope(m) | AskError::Failed(m) => m,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Answer {
    data: Value,
    /// The parts GitHub left out: no access to them.
    refused: Vec<Refused>,
}

#[derive(Debug, PartialEq)]
struct Refused {
    message: String,
    /// Where in the response, from below `data`.
    path: Vec<Value>,
}

/// Run a query, retrying transient failures with a short backoff.
async fn ask(
    client: &Octocrab,
    query: &str,
    variables: &Value,
    data_at: &str,
) -> Result<Answer, AskError> {
    let payload = json!({ "query": query, "variables": variables });
    let mut attempt = 1;
    loop {
        let answer = match client.graphql::<Value>(&payload).await {
            Ok(resp) => read_answer(resp, data_at),
            Err(e) => Err(AskError::Failed(github_error(e))),
        };
        match answer {
            Err(AskError::Failed(_)) if attempt < ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(300 * attempt as u64)).await;
                attempt += 1;
            }
            done => return done,
        }
    }
}

/// The object at `data_at`. GitHub may answer with data AND errors: what the
/// account may not see (SSO) is left out and named in `refused`, while any other error means
/// the data can't be trusted to be complete.
fn read_answer(mut resp: Value, data_at: &str) -> Result<Answer, AskError> {
    let mut refused = Vec::new();
    for e in resp
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let message = e
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("GitHub query failed")
            .to_string();
        match e.get("type").and_then(Value::as_str) {
            Some("FORBIDDEN") => {
                let path = e
                    .get("path")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                refused.push(Refused { message, path });
            }
            Some("INSUFFICIENT_SCOPES") => return Err(AskError::MissingScope(message)),
            _ => return Err(AskError::Failed(message)),
        }
    }
    match resp
        .pointer_mut(data_at)
        .map(Value::take)
        .filter(Value::is_object)
    {
        Some(data) => Ok(Answer { data, refused }),
        None => {
            let why = refused.into_iter().next().map(|r| r.message);
            Err(AskError::Failed(
                why.unwrap_or_else(|| "GitHub returned no data".to_string()),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(resp: Value) -> Result<Answer, AskError> {
        read_answer(resp, "/data/search")
    }

    #[test]
    fn partial_data_is_kept_when_access_is_refused() {
        let refusal = |path: Value| json!({ "type": "FORBIDDEN", "message": "SAML", "path": path });
        let ci = json!([
            "search",
            "nodes",
            1,
            "commits",
            "nodes",
            0,
            "commit",
            "statusCheckRollup"
        ]);
        let nodes = json!([null, { "number": 1 }]);
        let mut a = read(
            json!({ "data": { "search": { "nodes": nodes } }, "errors": [refusal(ci.clone())] }),
        )
        .unwrap();
        assert_eq!(
            mark_refused(&mut a.data, &a.refused),
            None,
            "every PR is there"
        );
        assert_eq!(a.data["nodes"][1][REFUSED], json!({ "commits": true }));

        let hidden = [refusal(ci), refusal(json!(["search", "nodes", 0]))];
        let mut a =
            read(json!({ "data": { "search": { "nodes": nodes } }, "errors": hidden })).unwrap();
        assert_eq!(
            mark_refused(&mut a.data, &a.refused).as_deref(),
            Some("SAML")
        );
        // A field that can't be null takes the whole PR with it.
        let mut a = read(json!({
            "data": { "search": { "nodes": [null] } },
            "errors": [refusal(json!(["search", "nodes", 0, "mergeable"]))],
        }))
        .unwrap();
        assert_eq!(
            mark_refused(&mut a.data, &a.refused).as_deref(),
            Some("SAML")
        );
    }

    /// A client of a fake GitHub that answers each request with `answer(query,
    /// variables)`, and the queries it got.
    async fn github(
        answer: impl Fn(&str, &Value) -> Value + Send + Sync + 'static,
    ) -> (Octocrab, Log) {
        use std::sync::{Arc, Mutex};
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let (seen, answer) = (log.clone(), Arc::new(answer));
        let app = axum::Router::new().route(
            "/graphql",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
                let query = body["query"].as_str().unwrap().to_string();
                let resp = answer(&query, &body["variables"]);
                seen.lock().unwrap().push(query);
                axum::Json(resp)
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (
            Octocrab::builder().base_uri(url).unwrap().build().unwrap(),
            log,
        )
    }

    type Log = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    fn node(n: u64, mergeable: &str) -> Value {
        json!({
            "id": format!("PR{n}"), "number": n, "mergeable": mergeable, "reviewDecision": "APPROVED",
            "updatedAt": "2026-01-01T00:00:00Z", "repository": { "nameWithOwner": "org/repo" },
        })
    }

    fn known(nodes: &[Value]) -> Known {
        let prs = nodes
            .iter()
            .map(|n| parse_pr(n, &HashSet::new(), "A").unwrap())
            .collect();
        HashMap::from([("a".to_string(), prs)])
    }

    fn page(nodes: Value) -> Value {
        json!({ "data": { "search": { "nodes": nodes } } })
    }

    async fn run(client: &Octocrab, known: &Known) -> (Vec<Pr>, Vec<u64>, Option<String>) {
        let own = HashSet::from(["me".to_string()]);
        let (prs, kept, error) = fetch_account(client, "a", "A", &own, known).await.unwrap();
        (prs, kept.iter().map(|p| p.item.number).collect(), error)
    }

    use super::super::types::MyPrGroup;

    #[tokio::test]
    async fn an_unknown_mergeable_is_asked_again() {
        let (client, _) = github(|q, vars| match q == RECHECK_QUERY {
            true => {
                assert_eq!(vars["ids"], json!(["PR1", "PR2", "PR3"]));
                json!({ "data": { "nodes": [
                    { "id": "PR1", "state": "OPEN", "mergeable": "CONFLICTING" },
                    { "id": "PR2", "state": "OPEN", "mergeable": "UNKNOWN" },
                    { "id": "PR3", "state": "OPEN", "mergeable": "UNKNOWN" },
                ] } })
            }
            false => page(json!([
                node(1, "UNKNOWN"),
                node(2, "UNKNOWN"),
                node(3, "UNKNOWN"),
                node(4, "MERGEABLE")
            ])),
        })
        .await;
        // PR2 conflicted last time; nothing is known about PR3.
        let (prs, _, error) = run(&client, &known(&[node(2, "CONFLICTING")])).await;
        let got: Vec<_> = prs
            .iter()
            .map(|p| (p.item.conflict, p.mergeable_unknown, p.item.group))
            .collect();
        assert_eq!(
            got,
            [
                (true, false, MyPrGroup::Action),
                (true, true, MyPrGroup::Action),
                (false, true, MyPrGroup::Ready),
                (false, false, MyPrGroup::Ready),
            ]
        );
        assert_eq!(error, None);
    }

    #[tokio::test]
    async fn hidden_prs_are_reported_and_kept_until_closed() {
        let (client, _) = github(|q, _| match q == RECHECK_QUERY {
            true => json!({
                "data": { "nodes": [null, { "id": "PR3", "state": "MERGED", "mergeable": "UNKNOWN" }] },
                "errors": [{ "type": "FORBIDDEN", "message": "SAML", "path": ["nodes", 0] }],
            }),
            false => {
                let mut resp = page(json!([node(1, "MERGEABLE"), null]));
                resp["errors"] = json!([{ "type": "FORBIDDEN", "message": "SAML", "path": ["search", "nodes", 1] }]);
                resp
            }
        })
        .await;
        let before = known(&[
            node(1, "MERGEABLE"),
            node(2, "MERGEABLE"),
            node(3, "MERGEABLE"),
        ]);
        let (prs, kept, error) = run(&client, &before).await;
        assert_eq!(prs.iter().map(|p| p.item.number).collect::<Vec<_>>(), [1]);
        assert_eq!((kept, error.as_deref()), (vec![2], Some("SAML")));
    }

    #[tokio::test]
    async fn a_missing_pr_is_closed_when_nothing_is_hidden() {
        let (client, _) = github(|_, _| page(json!([]))).await;
        let (prs, kept, error) = run(&client, &known(&[node(1, "MERGEABLE")])).await;
        assert_eq!((prs.len(), kept.len(), error), (0, 0, None));
    }

    #[tokio::test]
    async fn teams_are_left_out_without_the_scope() {
        let (client, log) = github(|q, _| match q.contains("combinedSlug") {
            true => json!({ "errors": [{ "type": "INSUFFICIENT_SCOPES", "message": "read:org" }] }),
            false => page(json!([node(1, "MERGEABLE")])),
        })
        .await;
        assert_eq!(run(&client, &Known::new()).await.0.len(), 1);
        assert_eq!(log.lock().unwrap().len(), 2, "not retried");
    }

    #[tokio::test]
    async fn the_end_of_a_long_thread_is_read() {
        let comment = |login: &str| json!({ "createdAt": "2026-01-01T00:00:00Z", "author": { "login": login } });
        let (client, _) = github(move |q, vars| match q == LAST_COMMENTS_QUERY {
            true => {
                assert_eq!(vars["ids"], json!(["T1", "T2", "T3"]));
                let mut quiet: Vec<Value> = (0..21).map(|_| comment("me")).collect();
                let silent = json!({ "id": "T1", "comments": { "nodes": quiet } });
                quiet[20] = comment("ann");
                // T3 has comments neither query reached.
                let far: Vec<Value> = (0..50).map(|_| comment("me")).collect();
                json!({ "data": { "nodes": [
                    silent, { "id": "T2", "comments": { "nodes": quiet } }, { "id": "T3", "comments": { "nodes": far } },
                ] } })
            }
            false => {
                let thread = |id: &str, total: u64| {
                    let first: Vec<Value> = (0..20).map(|_| comment("me")).collect();
                    json!({ "id": id, "isResolved": false, "comments": { "totalCount": total, "nodes": first } })
                };
                let mut pr = node(1, "MERGEABLE");
                pr["reviewThreads"] = json!({ "nodes": [thread("T1", 21), thread("T2", 21), thread("T3", 90)] });
                page(json!([pr]))
            }
        })
        .await;
        let item = run(&client, &Known::new()).await.0.remove(0).item;
        assert_eq!((item.unresolved_count, item.group), (2, MyPrGroup::Action));
    }

    #[tokio::test]
    async fn too_many_threads_are_never_ready() {
        for (pages, group) in [(2, MyPrGroup::Ready), (usize::MAX, MyPrGroup::Waiting)] {
            let asked = std::sync::atomic::AtomicUsize::new(0);
            let (client, log) = github(move |q, _| {
                let more = |more: bool| json!({ "pageInfo": { "hasPreviousPage": more, "startCursor": "c" }, "nodes": [] });
                match q.contains("node(id") {
                    true => {
                        let n = asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        json!({ "data": { "node": { "reviewThreads": more(n < pages) } } })
                    }
                    false => {
                        let mut pr = node(1, "MERGEABLE");
                        pr["reviewThreads"] = more(true);
                        page(json!([pr]))
                    }
                }
            })
            .await;
            assert_eq!(run(&client, &Known::new()).await.0[0].item.group, group);
            assert_eq!(log.lock().unwrap().len(), 1 + pages.min(MAX_THREAD_PAGES));
        }
    }

    #[tokio::test]
    async fn a_stuck_account_times_out_with_what_was_known() {
        let known = known(&[node(1, "MERGEABLE")]);
        let limit = Duration::from_millis(20);
        let f = within(limit, "a", "A", &known, std::future::pending()).await;
        assert!(f.prs.is_none() && f.error.unwrap().starts_with("Timed out"));
        assert_eq!(f.kept.len(), 1);
        let f = within(limit, "a", "A", &known, async {
            Ok((vec![], vec![], None))
        })
        .await;
        assert!(f.prs.is_some_and(|p| p.is_empty()) && f.kept.is_empty() && f.error.is_none());
    }

    #[test]
    fn other_errors_are_never_an_empty_list() {
        let failed = |m: &str| Err(AskError::Failed(m.to_string()));
        assert_eq!(
            read(
                json!({ "data": { "search": { "nodes": [] } }, "errors": [{ "message": "Something went wrong" }] })
            ),
            failed("Something went wrong"),
        );
        assert_eq!(
            read(json!({ "data": null, "errors": [{ "type": "FORBIDDEN", "message": "SAML" }] })),
            failed("SAML")
        );
        assert_eq!(read(json!({})), failed("GitHub returned no data"));
        assert_eq!(
            read(json!({ "errors": [{ "type": "INSUFFICIENT_SCOPES", "message": "read:org" }] })),
            Err(AskError::MissingScope("read:org".into())),
        );
    }

    #[test]
    fn cursor_only_while_there_is_more() {
        let page = |more: bool| json!({ "pageInfo": { "hasNextPage": more, "endCursor": "c" } });
        let next = |v: &Value| next_cursor(v, "/pageInfo/hasNextPage", "/pageInfo/endCursor");
        assert_eq!(next(&page(true)).as_deref(), Some("c"));
        assert_eq!(next(&page(false)), None);
        assert_eq!(next(&json!({})), None);
    }

    #[test]
    fn queries_are_filled_in() {
        for q in [
            query(SEARCH_QUERY, true),
            query(SEARCH_QUERY, false),
            query(THREADS_QUERY, false),
        ] {
            assert!(!q.contains('%'));
            assert_eq!(q.matches('{').count(), q.matches('}').count());
        }
        assert!(query(SEARCH_QUERY, true).contains("combinedSlug"));
        assert!(!query(SEARCH_QUERY, false).contains("combinedSlug"));
    }
}
