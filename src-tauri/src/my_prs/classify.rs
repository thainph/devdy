//! Pure rules: one GraphQL PR node → a [`Pr`]. See `fetch::SEARCH_QUERY` for
//! the fields read here.

use super::types::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// What GitHub shows for a deleted account (GraphQL `author: null`).
const GHOST: &str = "ghost";

/// Key `fetch` adds to a node for each field GitHub refused to show.
pub(super) const REFUSED: &str = "_refused";
/// Key `fetch` adds to a thread: its last comments, when the first ones left
/// open whether a person took part.
pub(super) const LAST_COMMENTS: &str = "_last";

/// A PR with what only the backend needs to know about it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Pr {
    pub item: MyPrItem,
    /// GraphQL id.
    pub id: String,
    /// GitHub is still working out whether the PR conflicts.
    pub mergeable_unknown: bool,
    /// Something that could block the merge was not readable: never "ready".
    unreadable: bool,
    /// Not all reviewers are known: they can't prove that nobody is pending.
    reviewers_partial: bool,
    /// What other people did, for the notifier; any order.
    pub responses: Vec<Response>,
}

impl Pr {
    /// Set what was learned about the conflict after the PR was parsed.
    pub fn set_conflict(&mut self, conflict: bool) {
        self.item.conflict = conflict;
        self.item.group = self.group();
    }

    fn group(&self) -> MyPrGroup {
        classify(&self.item, self.unreadable, self.reviewers_partial)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResponseKind {
    ChangesRequested,
    Approved,
    Commented,
}

/// One thing another person did, whatever became of it since (a reviewer asked
/// again is `pending` in the item, their review still happened).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Response {
    pub kind: ResponseKind,
    pub who: String,
    pub at: String,
}

fn nodes<'a>(v: &'a Value, ptr: &str) -> impl Iterator<Item = &'a Value> {
    v.pointer(ptr)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|n| n.is_object())
}

fn text(v: &Value, ptr: &str) -> Option<String> {
    v.pointer(ptr)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `s` trimmed and cut to at most `max` characters (the ellipsis included).
fn shorten(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

fn body_of(v: &Value) -> String {
    shorten(
        v.get("body").and_then(Value::as_str).unwrap_or_default(),
        MAX_BODY_CHARS,
    )
}

struct Actor {
    login: String,
    avatar_url: Option<String>,
    is_bot: bool,
    /// One of the user's own accounts.
    is_me: bool,
}

impl Actor {
    /// `v` is an `author` / `requestedReviewer` node, null for a deleted account.
    fn parse(v: Option<&Value>, own: &HashSet<String>) -> Actor {
        let login = v
            .and_then(|a| text(a, "/login"))
            .unwrap_or_else(|| GHOST.to_string());
        let lower = login.to_lowercase();
        Actor {
            is_bot: v.and_then(|a| a.get("__typename")).and_then(Value::as_str) == Some("Bot")
                || lower.ends_with("[bot]"),
            is_me: own.contains(&lower),
            avatar_url: v.and_then(|a| text(a, "/avatarUrl")),
            login,
        }
    }

    /// Another person: not a bot, not the user.
    fn is_other(&self) -> bool {
        !self.is_bot && !self.is_me
    }
}

/// Read one PR; None when the node isn't a usable PR.
/// `own_logins`: the user's accounts, lowercased.
pub(super) fn parse_pr(
    node: &Value,
    own_logins: &HashSet<String>,
    account_label: &str,
) -> Option<Pr> {
    let number = node.get("number").and_then(Value::as_u64)?;
    let name = text(node, "/repository/nameWithOwner")?;
    let (owner, repo) = name.split_once('/')?;
    // The author is the user by definition (`author:@me`), even when the
    // stored username is outdated after a rename.
    let mut own = own_logins.clone();
    own.extend(text(node, "/author/login").map(|l| l.to_lowercase()));

    let draft = node
        .get("isDraft")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mergeable = text(node, "/mergeable");
    let review_decision = text(node, "/reviewDecision");
    let ci_state = text(node, "/commits/nodes/0/commit/statusCheckRollup/state");
    let reviewers = reviewers(node, &own);
    let threads = threads(node, &own);
    let refused = |fields: &[&str]| {
        fields
            .iter()
            .any(|f| node.pointer(&format!("/{REFUSED}/{f}")).is_some())
    };
    let more = |ptr: &str| node.pointer(ptr).and_then(Value::as_bool) == Some(true);
    let unreadable = mergeable.is_none()
        || refused(&["mergeable", "commits", "reviewDecision", "reviewThreads"])
        || more("/reviewThreads/pageInfo/hasPreviousPage");
    let reviewers_partial = refused(&["reviewRequests", "latestOpinionatedReviews"])
        || more("/reviewRequests/pageInfo/hasNextPage")
        || more("/latestOpinionatedReviews/pageInfo/hasPreviousPage");
    let item = MyPrItem {
        key: format!("{}#{number}", name.to_lowercase()),
        owner: owner.to_string(),
        repo: repo.to_string(),
        number,
        title: text(node, "/title").unwrap_or_default(),
        html_url: text(node, "/url").unwrap_or_default(),
        draft,
        created_at: text(node, "/createdAt"),
        updated_at: text(node, "/updatedAt").unwrap_or_default(),
        account_label: account_label.to_string(),
        account_id: None,
        project_name: None,
        group: MyPrGroup::Waiting,
        review_decision,
        ci_state,
        conflict: mergeable.as_deref() == Some("CONFLICTING"),
        bot_comment_count: bot_comments(node, &own) + threads.by_bots,
        last_activity: last_activity(node, &own),
        reviewers,
        unresolved_count: threads.unresolved_count,
        threads: threads.list,
        head_ref: text(node, "/headRefName"),
        review_state: MyPrReviewStatus::Waiting,
        change_requests: change_requests(node, &own),
        project_id: None,
        session: None,
    };
    let mut pr = Pr {
        item,
        id: text(node, "/id").unwrap_or_default(),
        mergeable_unknown: mergeable.as_deref() == Some("UNKNOWN"),
        unreadable,
        reviewers_partial,
        responses: responses(node, &own),
    };
    pr.item.group = pr.group();
    pr.item.review_state = review_status(&pr.item);
    Some(pr)
}

/// One status for the row chip, from what the item already says: changes
/// requested (by a person, or as the required decision) → approved → any
/// comment or open thread from a person → waiting.
pub(super) fn review_status(i: &MyPrItem) -> MyPrReviewStatus {
    use MyPrReviewState::*;
    let people = || i.reviewers.iter().filter(|r| !r.is_bot);
    let decision = i.review_decision.as_deref();
    if decision == Some("CHANGES_REQUESTED") || people().any(|r| r.state == ChangesRequested) {
        return MyPrReviewStatus::ChangesRequested;
    }
    if decision == Some("APPROVED") || people().any(|r| matches!(r.state, Approved | ApprovedStale))
    {
        return MyPrReviewStatus::Approved;
    }
    if i.unresolved_count > 0 || i.last_activity.is_some() || people().any(|r| r.state == Commented)
    {
        return MyPrReviewStatus::Commented;
    }
    MyPrReviewStatus::Waiting
}

/// Other people's changes-requested reviews with a text (their latest
/// opinion), newest first.
fn change_requests(node: &Value, own: &HashSet<String>) -> Vec<MyPrActivity> {
    let mut out: Vec<MyPrActivity> = nodes(node, "/latestOpinionatedReviews/nodes")
        .filter(|r| r.get("state").and_then(Value::as_str) == Some("CHANGES_REQUESTED"))
        .filter_map(|r| {
            let actor = Actor::parse(r.get("author"), own);
            let body = body_of(r);
            (actor.is_other() && !body.is_empty()).then(|| MyPrActivity {
                author: actor.login,
                kind: "changes_requested".to_string(),
                body,
                at: text(r, "/submittedAt").unwrap_or_default(),
            })
        })
        .collect();
    out.sort_by(|a, b| b.at.cmp(&a.at));
    out
}

/// First match wins: draft, action, ready, waiting. `unreadable` and
/// `reviewers_partial`: see [`Pr`].
fn classify(i: &MyPrItem, unreadable: bool, reviewers_partial: bool) -> MyPrGroup {
    use MyPrReviewState::*;
    let people = || i.reviewers.iter().filter(|r| !r.is_bot);
    let ci = i.ci_state.as_deref();
    if i.draft {
        return MyPrGroup::Draft;
    }
    if i.conflict
        || i.unresolved_count > 0
        || matches!(ci, Some("FAILURE" | "ERROR"))
        || people().any(|r| r.state == ChangesRequested)
    {
        return MyPrGroup::Action;
    }
    let approved = match i.review_decision.as_deref() {
        Some(d) => d == "APPROVED",
        // No required review on the branch: everyone asked has answered and
        // someone approved the current head (an older approval isn't enough).
        None => {
            !reviewers_partial
                && people().any(|r| r.state == Approved)
                && !people().any(|r| r.state == Pending)
        }
    };
    if approved && !unreadable && !matches!(ci, Some("PENDING" | "EXPECTED")) {
        MyPrGroup::Ready
    } else {
        MyPrGroup::Waiting
    }
}

/// Who answered (newest first), then who was asked and hasn't yet.
fn reviewers(node: &Value, own: &HashSet<String>) -> Vec<MyPrReviewer> {
    let head = text(node, "/headRefOid");
    let mut by_login: HashMap<String, MyPrReviewer> = HashMap::new();
    let mut put = |actor: Actor, state: MyPrReviewState, at: Option<String>| {
        by_login.insert(
            actor.login.to_lowercase(),
            MyPrReviewer {
                login: actor.login,
                kind: "user".to_string(),
                avatar_url: actor.avatar_url,
                is_bot: actor.is_bot,
                state,
                submitted_at: at,
            },
        );
    };
    // Oldest first: the latest review wins. Weakest source first: an opinion
    // beats a comment made after it, a pending request beats both.
    for r in nodes(node, "/reviews/nodes") {
        let actor = Actor::parse(r.get("author"), own);
        if !actor.is_me && text(r, "/state").as_deref() == Some("COMMENTED") {
            put(actor, MyPrReviewState::Commented, text(r, "/submittedAt"));
        }
    }
    // One per person, dismissed ones included: those no longer count.
    for r in nodes(node, "/latestOpinionatedReviews/nodes") {
        let actor = Actor::parse(r.get("author"), own);
        let state = match text(r, "/state").as_deref() {
            _ if actor.is_me => continue,
            Some("CHANGES_REQUESTED") => MyPrReviewState::ChangesRequested,
            Some("APPROVED") => match (text(r, "/commit/oid"), &head) {
                (Some(oid), Some(head)) if oid != *head => MyPrReviewState::ApprovedStale,
                _ => MyPrReviewState::Approved,
            },
            _ => continue,
        };
        put(actor, state, text(r, "/submittedAt"));
    }
    let mut pending: Vec<MyPrReviewer> = Vec::new();
    for r in nodes(node, "/reviewRequests/nodes")
        .filter_map(|n| n.get("requestedReviewer"))
        .filter(|r| r.is_object())
    {
        let is_team = matches!(
            text(r, "/__typename").as_deref(),
            Some("Team" | "EnterpriseTeam")
        );
        let (login, kind, is_bot) = if is_team {
            // Without `read:org` GitHub gives no name (see `fetch::query`).
            let slug = text(r, "/combinedSlug").or_else(|| text(r, "/slug"));
            (slug.unwrap_or_else(|| "team".to_string()), "team", false)
        } else {
            let actor = Actor::parse(Some(r), own);
            if actor.is_me {
                continue;
            }
            by_login.remove(&actor.login.to_lowercase());
            (actor.login, "user", actor.is_bot)
        };
        pending.push(MyPrReviewer {
            login,
            kind: kind.to_string(),
            avatar_url: text(r, "/avatarUrl"),
            is_bot,
            state: MyPrReviewState::Pending,
            submitted_at: None,
        });
    }
    let mut out: Vec<MyPrReviewer> = by_login.into_values().collect();
    out.sort_by(|a, b| {
        b.submitted_at
            .cmp(&a.submitted_at)
            .then_with(|| a.login.cmp(&b.login))
    });
    out.extend(pending);
    out
}

#[derive(Default)]
struct Threads {
    /// Unresolved ones, newest first, capped.
    list: Vec<MyPrThread>,
    unresolved_count: u32,
    /// Started by a bot, resolved or not.
    by_bots: u32,
}

fn thread_comments(thread: &Value) -> impl Iterator<Item = &Value> {
    nodes(thread, "/comments/nodes").chain(nodes(thread, &format!("/{LAST_COMMENTS}")))
}

/// An open thread with more comments than its first page: who wrote last (and
/// whether a person took part at all) is in the part not read yet.
pub(super) fn needs_last_comments(thread: &Value) -> bool {
    let read = nodes(thread, "/comments/nodes").count() as u64;
    thread.get("isResolved").and_then(Value::as_bool) != Some(true)
        && thread
            .pointer("/comments/totalCount")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > read
}

fn threads(node: &Value, own: &HashSet<String>) -> Threads {
    let mut out = Threads::default();
    let (mut people, mut bots) = (Vec::new(), Vec::new());
    for t in nodes(node, "/reviewThreads/nodes") {
        let Some(first) = nodes(t, "/comments/nodes").next() else {
            continue;
        };
        let author = Actor::parse(first.get("author"), own);
        out.by_bots += u32::from(author.is_bot);
        if t.get("isResolved").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let actors: Vec<Actor> = thread_comments(t)
            .map(|c| Actor::parse(c.get("author"), own))
            .collect();
        // Comments nobody read in between may well be a person's.
        let total = t
            .pointer("/comments/totalCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let has_person = actors.iter().any(Actor::is_other) || total > actors.len() as u64;
        // Only the user wrote there: a note to self, nothing to answer.
        if !has_person && !actors.iter().any(|a| a.is_bot) {
            continue;
        }
        // The user answered a person last (bots aside): the reviewer's turn,
        // not the user's. Only when the end of the thread was read.
        let end_read = total <= actors.len() as u64;
        if has_person
            && end_read
            && actors
                .iter()
                .rev()
                .find(|a| !a.is_bot)
                .is_some_and(|a| a.is_me)
        {
            continue;
        }
        let thread = MyPrThread {
            author: author.login,
            is_bot: !has_person,
            path: text(t, "/path"),
            // Outdated threads keep only the original line.
            line: t
                .get("line")
                .and_then(Value::as_u64)
                .or_else(|| t.get("originalLine").and_then(Value::as_u64)),
            body: body_of(first),
            created_at: text(first, "/createdAt").unwrap_or_default(),
            url: text(first, "/url"),
        };
        if has_person { &mut people } else { &mut bots }.push(thread);
    }
    out.unresolved_count = people.len() as u32;
    let newest_first = |a: &MyPrThread, b: &MyPrThread| b.created_at.cmp(&a.created_at);
    people.sort_by(newest_first);
    bots.sort_by(newest_first);
    // Bot threads only fill the room people's threads leave.
    out.list = people.into_iter().chain(bots).take(MAX_THREADS).collect();
    out.list.sort_by(newest_first);
    out
}

/// Bots' comments and reviews. A review without text only wraps its threads,
/// which are counted on their own.
fn bot_comments(node: &Value, own: &HashSet<String>) -> u32 {
    let is_bot = |v: &&Value| Actor::parse(v.get("author"), own).is_bot;
    let comments = nodes(node, "/comments/nodes").filter(is_bot).count();
    let reviews = nodes(node, "/reviews/nodes")
        .filter(is_bot)
        .filter(|r| {
            !r.get("body")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .is_empty()
        })
        .count();
    (comments + reviews) as u32
}

/// The latest thing another person did: a review, a comment, or a reply in a
/// thread (resolved ones too).
fn last_activity(node: &Value, own: &HashSet<String>) -> Option<MyPrActivity> {
    let activity = |v: &Value, kind: &str, at: &str| {
        let actor = Actor::parse(v.get("author"), own);
        let at = text(v, at)?;
        actor.is_other().then(|| MyPrActivity {
            author: actor.login,
            kind: kind.to_string(),
            body: body_of(v),
            at,
        })
    };
    let reviews = nodes(node, "/reviews/nodes")
        .chain(nodes(node, "/latestOpinionatedReviews/nodes"))
        .filter_map(|r| {
            let kind = match r.get("state").and_then(Value::as_str) {
                Some("APPROVED") => "approved",
                Some("CHANGES_REQUESTED") => "changes_requested",
                Some("COMMENTED") => "commented",
                // Dismissed, or not submitted yet.
                _ => return None,
            };
            activity(r, kind, "/submittedAt")
        });
    let comments =
        nodes(node, "/comments/nodes").filter_map(|c| activity(c, "commented", "/createdAt"));
    let replies: Vec<MyPrActivity> = nodes(node, "/reviewThreads/nodes")
        .flat_map(|t| nodes(t, "/comments/nodes"))
        .filter_map(|c| activity(c, "commented", "/createdAt"))
        .collect();
    let mut last = reviews
        .chain(comments)
        .chain(replies.iter().cloned())
        .max_by(|a, b| a.at.cmp(&b.at))?;
    // A reply in a thread comes wrapped in a review without text: show the reply.
    if last.kind == "commented" && last.body.is_empty() {
        let reply = replies
            .into_iter()
            .filter(|r| r.author == last.author)
            .max_by(|a, b| a.at.cmp(&b.at));
        last.body = reply.map(|r| r.body).unwrap_or_default();
    }
    Some(last)
}

/// Everything other people did, as far as the node tells: the reviews (each
/// person's latest opinion, unless dismissed), comments and thread replies.
fn responses(node: &Value, own: &HashSet<String>) -> Vec<Response> {
    let mut out = Vec::new();
    let mut opinions: HashMap<String, (String, Option<Response>)> = HashMap::new();
    for r in nodes(node, "/reviews/nodes").chain(nodes(node, "/latestOpinionatedReviews/nodes")) {
        let actor = Actor::parse(r.get("author"), own);
        let Some(at) = text(r, "/submittedAt").filter(|_| actor.is_other()) else {
            continue;
        };
        let response = |kind| Response {
            kind,
            who: actor.login.clone(),
            at: at.clone(),
        };
        let opinion = match r.get("state").and_then(Value::as_str) {
            Some("COMMENTED") => {
                out.push(response(ResponseKind::Commented));
                continue;
            }
            Some("APPROVED") => Some(response(ResponseKind::Approved)),
            Some("CHANGES_REQUESTED") => Some(response(ResponseKind::ChangesRequested)),
            Some("DISMISSED") => None,
            _ => continue,
        };
        let last = opinions.entry(actor.login.to_lowercase()).or_default();
        if at >= last.0 {
            *last = (at, opinion);
        }
    }
    out.extend(opinions.into_values().filter_map(|(_, opinion)| opinion));
    let replies = nodes(node, "/reviewThreads/nodes").flat_map(thread_comments);
    for c in nodes(node, "/comments/nodes").chain(replies) {
        let actor = Actor::parse(c.get("author"), own);
        if let Some(at) = text(c, "/createdAt").filter(|_| actor.is_other()) {
            out.push(Response {
                kind: ResponseKind::Commented,
                who: actor.login,
                at,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn own() -> HashSet<String> {
        ["me".to_string(), "me-alt".to_string()].into()
    }

    fn user(login: &str) -> Value {
        json!({ "__typename": "User", "login": login, "avatarUrl": "https://a.test/x" })
    }

    fn bot(login: &str) -> Value {
        json!({ "__typename": "Bot", "login": login })
    }

    fn review(author: Value, state: &str, at: &str) -> Value {
        json!({ "state": state, "submittedAt": at, "body": "", "commit": { "oid": "head" }, "author": author })
    }

    fn comment(author: Value, at: &str, body: &str) -> Value {
        json!({ "createdAt": at, "body": body, "url": "https://g.test/c", "author": author })
    }

    fn thread(resolved: bool, comments: Vec<Value>) -> Value {
        json!({ "isResolved": resolved, "path": "src/a.rs", "line": 3, "originalLine": 2, "comments": { "nodes": comments } })
    }

    /// An open PR nobody looked at, with `patch`'s top-level fields over it.
    fn pr(patch: Value) -> Value {
        let mut node = json!({
            "number": 7, "title": "T", "url": "https://g.test/7", "isDraft": false,
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-02T00:00:00Z",
            "headRefOid": "head", "mergeable": "MERGEABLE", "reviewDecision": null,
            "author": { "login": "Me" },
            "repository": { "nameWithOwner": "Org/Repo" },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": null } }] },
            "reviewRequests": { "nodes": [] }, "latestOpinionatedReviews": { "nodes": [] },
            "reviews": { "nodes": [] }, "comments": { "nodes": [] }, "reviewThreads": { "nodes": [] },
        });
        for (k, v) in patch.as_object().unwrap() {
            node[k] = v.clone();
        }
        node
    }

    fn parse_full(patch: Value) -> Pr {
        parse_pr(&pr(patch), &own(), "A").unwrap()
    }

    fn parse(patch: Value) -> MyPrItem {
        parse_full(patch).item
    }

    fn list(v: Vec<Value>) -> Value {
        json!({ "nodes": v })
    }

    fn requests(v: Vec<Value>) -> Value {
        list(
            v.into_iter()
                .map(|r| json!({ "requestedReviewer": r }))
                .collect(),
        )
    }

    fn ci(state: &str) -> Value {
        json!({ "nodes": [{ "commit": { "statusCheckRollup": { "state": state } } }] })
    }

    fn approval() -> Value {
        list(vec![review(
            user("ann"),
            "APPROVED",
            "2026-01-03T00:00:00Z",
        )])
    }

    #[test]
    fn review_status_is_one_simple_state() {
        use MyPrReviewStatus::*;
        let waiting = parse(json!({ "reviewRequests": requests(vec![user("ann")]) }));
        assert_eq!(waiting.review_state, Waiting);
        // A bot's opinion is not a review.
        assert_eq!(parse(json!({ "latestOpinionatedReviews": list(vec![review(bot("ci[bot]"), "CHANGES_REQUESTED", "2026-01-03T00:00:00Z")]) })).review_state, Waiting);
        assert_eq!(parse(json!({ "reviews": list(vec![review(user("ann"), "COMMENTED", "2026-01-03T00:00:00Z")]) })).review_state, Commented);
        let open_thread = json!({ "reviewThreads": list(vec![thread(false, vec![comment(user("ann"), "2026-01-03T00:00:00Z", "why?")])]) });
        assert_eq!(parse(open_thread).review_state, Commented);
        assert_eq!(
            parse(json!({ "latestOpinionatedReviews": approval() })).review_state,
            Approved
        );
        assert_eq!(
            parse(json!({ "reviewDecision": "APPROVED" })).review_state,
            Approved
        );
        // Changes requested beats an approval from someone else.
        let both = list(vec![
            review(user("ann"), "APPROVED", "2026-01-03T00:00:00Z"),
            review(user("bob"), "CHANGES_REQUESTED", "2026-01-04T00:00:00Z"),
        ]);
        assert_eq!(
            parse(json!({ "latestOpinionatedReviews": both })).review_state,
            ChangesRequested
        );
        assert_eq!(
            parse(json!({ "reviewDecision": "CHANGES_REQUESTED" })).review_state,
            ChangesRequested
        );
    }

    #[test]
    fn change_requests_keep_peoples_texts() {
        let mut asked = review(user("bob"), "CHANGES_REQUESTED", "2026-01-04T00:00:00Z");
        asked["body"] = json!("Rename this");
        let mut mine = review(user("me"), "CHANGES_REQUESTED", "2026-01-05T00:00:00Z");
        mine["body"] = json!("note");
        let silent = review(user("cid"), "CHANGES_REQUESTED", "2026-01-06T00:00:00Z");
        let i = parse(
            json!({ "latestOpinionatedReviews": list(vec![asked, mine, silent]), "headRefName": "feat/x" }),
        );
        assert_eq!(i.change_requests.len(), 1);
        assert_eq!(
            (
                i.change_requests[0].author.as_str(),
                i.change_requests[0].body.as_str()
            ),
            ("bob", "Rename this")
        );
        assert_eq!(i.head_ref.as_deref(), Some("feat/x"));
    }

    #[test]
    fn plain_fields() {
        let i = parse(json!({}));
        assert_eq!(
            (i.key.as_str(), i.owner.as_str(), i.repo.as_str(), i.number),
            ("org/repo#7", "Org", "Repo", 7)
        );
        assert_eq!(i.group, MyPrGroup::Waiting);
        assert_eq!(i.account_label, "A");
        assert_eq!(
            (i.ci_state, i.review_decision, i.last_activity),
            (None, None, None)
        );
        assert!(parse_pr(&json!({}), &own(), "A").is_none());
        assert!(parse_pr(&Value::Null, &own(), "A").is_none());
    }

    #[test]
    fn draft_wins_over_everything() {
        let i =
            parse(json!({ "isDraft": true, "mergeable": "CONFLICTING", "commits": ci("FAILURE") }));
        assert_eq!(i.group, MyPrGroup::Draft);
    }

    #[test]
    fn what_needs_the_author() {
        let changes = list(vec![review(
            user("ann"),
            "CHANGES_REQUESTED",
            "2026-01-03T00:00:00Z",
        )]);
        for patch in [
            json!({ "latestOpinionatedReviews": changes }),
            json!({ "mergeable": "CONFLICTING" }),
            json!({ "commits": ci("FAILURE") }),
            json!({ "commits": ci("ERROR") }),
            json!({ "reviewThreads": list(vec![thread(false, vec![comment(user("ann"), "2026-01-03T00:00:00Z", "?")])]) }),
        ] {
            let mut patch = patch;
            patch["reviewDecision"] = json!("APPROVED");
            assert_eq!(parse(patch.clone()).group, MyPrGroup::Action, "{patch}");
        }
        assert_eq!(
            parse(json!({ "mergeable": "UNKNOWN", "reviewDecision": "APPROVED" })).group,
            MyPrGroup::Ready
        );
    }

    #[test]
    fn ready_needs_settled_ci() {
        for (state, group) in [
            ("SUCCESS", MyPrGroup::Ready),
            ("PENDING", MyPrGroup::Waiting),
            ("EXPECTED", MyPrGroup::Waiting),
        ] {
            let i = parse(json!({ "reviewDecision": "APPROVED", "commits": ci(state) }));
            assert_eq!(i.group, group, "{state}");
            let i = parse(json!({ "latestOpinionatedReviews": approval(), "commits": ci(state) }));
            assert_eq!(i.group, group, "{state}, no decision");
        }
    }

    #[test]
    fn without_a_decision_everyone_asked_must_have_answered() {
        assert_eq!(
            parse(json!({ "latestOpinionatedReviews": approval() })).group,
            MyPrGroup::Ready
        );
        let i = parse(
            json!({ "latestOpinionatedReviews": approval(), "reviewRequests": requests(vec![user("bob")]) }),
        );
        assert_eq!(i.group, MyPrGroup::Waiting);
        // A bot still to review, or a bot's approval, changes nothing.
        let i = parse(
            json!({ "latestOpinionatedReviews": approval(), "reviewRequests": requests(vec![bot("scan")]) }),
        );
        assert_eq!(i.group, MyPrGroup::Ready);
        let by_bot = list(vec![review(
            bot("scan"),
            "APPROVED",
            "2026-01-03T00:00:00Z",
        )]);
        assert_eq!(
            parse(json!({ "latestOpinionatedReviews": by_bot })).group,
            MyPrGroup::Waiting
        );
    }

    #[test]
    fn required_review_decides_over_single_approvals() {
        let i = parse(
            json!({ "reviewDecision": "REVIEW_REQUIRED", "latestOpinionatedReviews": approval() }),
        );
        assert_eq!(i.group, MyPrGroup::Waiting);
    }

    #[test]
    fn asked_again_is_pending() {
        let i = parse(json!({
            "latestOpinionatedReviews": list(vec![review(user("Ann"), "CHANGES_REQUESTED", "2026-01-03T00:00:00Z")]),
            "reviews": list(vec![review(user("Ann"), "CHANGES_REQUESTED", "2026-01-03T00:00:00Z")]),
            "reviewRequests": requests(vec![user("ann")]),
        }));
        assert_eq!(i.reviewers.len(), 1);
        assert_eq!(i.reviewers[0].state, MyPrReviewState::Pending);
        assert_eq!(i.reviewers[0].submitted_at, None);
        assert_eq!(i.group, MyPrGroup::Waiting);
    }

    #[test]
    fn approval_before_the_head_is_stale() {
        let mut r = review(user("ann"), "APPROVED", "2026-01-03T00:00:00Z");
        r["commit"]["oid"] = json!("older");
        let i = parse(json!({ "latestOpinionatedReviews": list(vec![r.clone()]) }));
        assert_eq!(i.reviewers[0].state, MyPrReviewState::ApprovedStale);
        assert_eq!(i.group, MyPrGroup::Waiting);
        // GitHub's own decision stands, and so does someone's current approval.
        let i = parse(
            json!({ "reviewDecision": "APPROVED", "latestOpinionatedReviews": list(vec![r.clone()]) }),
        );
        assert_eq!(i.group, MyPrGroup::Ready);
        let current = review(user("bob"), "APPROVED", "2026-01-04T00:00:00Z");
        let i = parse(json!({ "latestOpinionatedReviews": list(vec![r.clone(), current]) }));
        assert_eq!(i.group, MyPrGroup::Ready);
        // Commit gone (force-pushed away and collected): unknown, not stale.
        r["commit"] = Value::Null;
        let i = parse(json!({ "latestOpinionatedReviews": list(vec![r]) }));
        assert_eq!(i.reviewers[0].state, MyPrReviewState::Approved);
    }

    #[test]
    fn an_opinion_beats_a_later_comment() {
        let i = parse(json!({
            "latestOpinionatedReviews": approval(),
            "reviews": list(vec![
                review(user("ann"), "APPROVED", "2026-01-03T00:00:00Z"),
                review(user("ann"), "COMMENTED", "2026-01-04T00:00:00Z"),
                review(user("bob"), "COMMENTED", "2026-01-05T00:00:00Z"),
            ]),
        }));
        let states: Vec<_> = i
            .reviewers
            .iter()
            .map(|r| (r.login.as_str(), r.state))
            .collect();
        assert_eq!(
            states,
            [
                ("bob", MyPrReviewState::Commented),
                ("ann", MyPrReviewState::Approved)
            ]
        );
    }

    #[test]
    fn dismissed_pending_and_own_reviews_are_ignored() {
        let reviews = list(vec![
            review(user("ann"), "DISMISSED", "2026-01-03T00:00:00Z"),
            review(user("bob"), "PENDING", "2026-01-03T00:00:00Z"),
            review(user("Me-Alt"), "APPROVED", "2026-01-03T00:00:00Z"),
            review(user("me"), "COMMENTED", "2026-01-03T00:00:00Z"),
        ]);
        let i = parse(json!({
            "latestOpinionatedReviews": reviews, "reviews": reviews,
            "reviewRequests": requests(vec![user("me-alt")]),
        }));
        assert!(i.reviewers.is_empty());
        assert_eq!(i.last_activity, None);
        assert_eq!(i.group, MyPrGroup::Waiting);
    }

    #[test]
    fn the_author_is_the_user_even_under_a_new_login() {
        let i = parse(json!({
            "author": { "login": "Renamed" },
            "comments": list(vec![comment(user("renamed"), "2026-01-03T00:00:00Z", "x")]),
        }));
        assert_eq!(i.last_activity, None);
    }

    #[test]
    fn team_reviewers() {
        let i = parse(json!({
            "latestOpinionatedReviews": approval(),
            "reviewRequests": requests(vec![
                json!({ "__typename": "Team", "slug": "core", "combinedSlug": "org/core" }),
                json!({ "__typename": "Team" }),
                Value::Null,
            ]),
        }));
        let teams: Vec<_> = i
            .reviewers
            .iter()
            .filter(|r| r.kind == "team")
            .map(|r| r.login.as_str())
            .collect();
        assert_eq!(teams, ["org/core", "team"]);
        assert_eq!(i.group, MyPrGroup::Waiting);
    }

    #[test]
    fn only_peoples_open_threads_count() {
        let at = "2026-01-03T00:00:00Z";
        let i = parse(json!({ "reviewThreads": list(vec![
            thread(true, vec![comment(user("ann"), at, "resolved")]),
            thread(false, vec![comment(bot("lint"), at, "bot only")]),
            thread(false, vec![comment(bot("lint"), at, "bot and me"), comment(user("me"), at, "ok")]),
            thread(false, vec![comment(user("me"), at, "me only")]),
            thread(false, vec![]),
        ]) }));
        assert_eq!(i.unresolved_count, 0);
        assert_eq!(i.group, MyPrGroup::Waiting);
        assert_eq!(i.threads.len(), 2);
        assert!(i.threads.iter().all(|t| t.is_bot));
        assert_eq!(i.bot_comment_count, 2);

        let i = parse(json!({ "reviewThreads": list(vec![
            thread(false, vec![comment(user("me"), at, "mine"), comment(user("ann"), at, "reply")]),
            thread(false, vec![comment(bot("lint"), at, "nit"), comment(user("ann"), at, "agree")]),
        ]) }));
        assert_eq!(i.unresolved_count, 2);
        assert!(i.threads.iter().all(|t| !t.is_bot));
        assert_eq!(i.group, MyPrGroup::Action);
    }

    #[test]
    fn a_person_after_the_comments_read_counts() {
        let at = "2026-01-03T00:00:00Z";
        let mut t = thread(
            false,
            vec![
                comment(bot("lint"), at, "nit"),
                comment(user("me"), at, "ok"),
            ],
        );
        assert!(!needs_last_comments(&t));
        t["comments"]["totalCount"] = json!(4);
        assert!(needs_last_comments(&t));
        // Unread comments: assume a person is among them.
        let i =
            parse(json!({ "reviewDecision": "APPROVED", "reviewThreads": list(vec![t.clone()]) }));
        assert_eq!((i.unresolved_count, i.group), (1, MyPrGroup::Action));
        // Read to the end: nobody.
        t[LAST_COMMENTS] = json!([comment(user("me"), at, "a"), comment(user("me"), at, "b")]);
        assert_eq!(
            parse(json!({ "reviewThreads": list(vec![t.clone()]) })).unresolved_count,
            0
        );
        // Read to the end: somebody.
        t[LAST_COMMENTS] = json!([comment(user("me"), at, "a"), comment(user("ann"), at, "b")]);
        let i = parse(json!({ "reviewThreads": list(vec![t.clone()]) }));
        assert_eq!((i.unresolved_count, i.threads[0].is_bot), (1, false));
        t["isResolved"] = json!(true);
        assert!(!needs_last_comments(&t));
    }

    #[test]
    fn a_thread_the_user_answered_last_waits_for_the_reviewer() {
        let (t1, t2, t3) = (
            "2026-01-03T00:00:00Z",
            "2026-01-04T00:00:00Z",
            "2026-01-05T00:00:00Z",
        );
        let asked_again = json!({
            "reviewDecision": "CHANGES_REQUESTED",
            "latestOpinionatedReviews": list(vec![review(user("ann"), "CHANGES_REQUESTED", t1)]),
            "reviewRequests": requests(vec![user("ann")]),
        });
        let with = |threads: Vec<Value>| {
            let mut patch = asked_again.clone();
            patch["reviewThreads"] = list(threads);
            parse(patch)
        };
        // Answered (a bot after the answer changes nothing): the reviewer's turn.
        let i = with(vec![
            thread(
                false,
                vec![
                    comment(user("ann"), t1, "fix"),
                    comment(user("me"), t2, "done"),
                ],
            ),
            thread(
                false,
                vec![
                    comment(user("ann"), t1, "and"),
                    comment(user("Me-Alt"), t2, "ok"),
                    comment(bot("ci"), t3, "x"),
                ],
            ),
        ]);
        assert_eq!((i.unresolved_count, i.group), (0, MyPrGroup::Waiting));
        assert!(i.threads.is_empty());
        // The reviewer replied again, or one thread is still unanswered.
        let i = with(vec![thread(
            false,
            vec![
                comment(user("ann"), t1, "fix"),
                comment(user("me"), t2, "done"),
                comment(user("ann"), t3, "no"),
            ],
        )]);
        assert_eq!((i.unresolved_count, i.group), (1, MyPrGroup::Action));
        let i = with(vec![
            thread(
                false,
                vec![
                    comment(user("ann"), t1, "fix"),
                    comment(user("me"), t2, "done"),
                ],
            ),
            thread(false, vec![comment(user("ann"), t1, "and")]),
        ]);
        assert_eq!((i.unresolved_count, i.group), (1, MyPrGroup::Action));
        // The end not read: the user's answer may not be the last word.
        let mut long = thread(
            false,
            vec![
                comment(user("ann"), t1, "fix"),
                comment(user("me"), t2, "done"),
            ],
        );
        long["comments"]["totalCount"] = json!(3);
        assert_eq!(with(vec![long.clone()]).unresolved_count, 1);
        long[LAST_COMMENTS] = json!([comment(user("me"), t3, "really done")]);
        assert_eq!(with(vec![long]).unresolved_count, 0);
    }

    #[test]
    fn what_was_not_read_is_never_ready() {
        let unread = |key: &str, page: &str, decision: Value| {
            let mut patch =
                json!({ "latestOpinionatedReviews": approval(), "reviewDecision": decision });
            if patch.get(key).is_none() {
                patch[key] = list(vec![]);
            }
            patch[key]["pageInfo"] = json!({ page: true });
            parse(patch).group
        };
        let approved = || json!("APPROVED");
        assert_eq!(
            unread("reviewThreads", "hasPreviousPage", approved()),
            MyPrGroup::Waiting
        );
        assert_eq!(
            unread("reviewRequests", "hasNextPage", Value::Null),
            MyPrGroup::Waiting
        );
        assert_eq!(
            unread("latestOpinionatedReviews", "hasPreviousPage", Value::Null),
            MyPrGroup::Waiting
        );
        // GitHub's decision doesn't need the list of reviewers.
        assert_eq!(
            unread("reviewRequests", "hasNextPage", approved()),
            MyPrGroup::Ready
        );

        for field in ["commits", "reviewThreads", "mergeable"] {
            let i = parse(json!({ "reviewDecision": "APPROVED", REFUSED: { field: true } }));
            assert_eq!(i.group, MyPrGroup::Waiting, "{field}");
        }
        assert_eq!(
            parse(json!({ "reviewDecision": "APPROVED", "mergeable": null })).group,
            MyPrGroup::Waiting
        );
        let i = parse(
            json!({ "latestOpinionatedReviews": approval(), REFUSED: { "reviewRequests": true } }),
        );
        assert_eq!(i.group, MyPrGroup::Waiting);
    }

    #[test]
    fn a_known_conflict_regroups() {
        let mut pr = parse_full(json!({ "reviewDecision": "APPROVED", "mergeable": "UNKNOWN" }));
        assert!(pr.mergeable_unknown);
        assert_eq!(pr.item.group, MyPrGroup::Ready);
        pr.set_conflict(true);
        assert_eq!((pr.item.conflict, pr.item.group), (true, MyPrGroup::Action));
    }

    #[test]
    fn responses_outlive_the_reviewer_state() {
        let opinions = list(vec![
            review(user("ann"), "CHANGES_REQUESTED", "2026-01-03T00:00:00Z"),
            review(user("bob"), "DISMISSED", "2026-01-04T00:00:00Z"),
            review(bot("scan"), "APPROVED", "2026-01-04T00:00:00Z"),
            review(user("me-alt"), "APPROVED", "2026-01-04T00:00:00Z"),
        ]);
        let pr = parse_full(json!({
            "latestOpinionatedReviews": opinions,
            "reviews": list(vec![
                // Dismissed or replaced since: no longer an opinion.
                review(user("bob"), "CHANGES_REQUESTED", "2026-01-01T00:00:00Z"),
                review(user("ann"), "APPROVED", "2026-01-01T00:00:00Z"),
                review(user("ann"), "CHANGES_REQUESTED", "2026-01-03T00:00:00Z"),
                review(user("bob"), "COMMENTED", "2026-01-05T00:00:00Z"),
            ]),
            "reviewRequests": requests(vec![user("ann")]),
            "comments": list(vec![comment(user("cat"), "2026-01-02T00:00:00Z", "hi")]),
        }));
        assert_eq!(
            pr.item
                .reviewers
                .iter()
                .find(|r| r.login == "ann")
                .unwrap()
                .state,
            MyPrReviewState::Pending
        );
        let mut got: Vec<_> = pr
            .responses
            .iter()
            .map(|r| (r.at.as_str(), r.who.as_str(), r.kind))
            .collect();
        got.sort_by_key(|r| r.0);
        assert_eq!(
            got,
            [
                ("2026-01-02T00:00:00Z", "cat", ResponseKind::Commented),
                (
                    "2026-01-03T00:00:00Z",
                    "ann",
                    ResponseKind::ChangesRequested
                ),
                ("2026-01-05T00:00:00Z", "bob", ResponseKind::Commented),
            ]
        );
    }

    #[test]
    fn threads_are_capped_keeping_people_first() {
        let mut all: Vec<Value> = (0..MAX_THREADS)
            .map(|n| {
                thread(
                    false,
                    vec![comment(
                        bot("lint"),
                        &format!("2026-02-01T00:00:{n:02}Z"),
                        "nit",
                    )],
                )
            })
            .collect();
        all.push(thread(
            false,
            vec![comment(user("ann"), "2026-01-01T00:00:00Z", "old")],
        ));
        let i = parse(json!({ "reviewThreads": list(all) }));
        assert_eq!(i.threads.len(), MAX_THREADS);
        assert_eq!(i.threads[0].created_at, "2026-02-01T00:00:19Z");
        assert_eq!(i.threads.last().unwrap().author, "ann");

        let many = (0..30)
            .map(|_| {
                thread(
                    false,
                    vec![comment(user("ann"), "2026-01-01T00:00:00Z", "x")],
                )
            })
            .collect();
        let i = parse(json!({ "reviewThreads": list(many) }));
        assert_eq!((i.threads.len(), i.unresolved_count), (MAX_THREADS, 30));
    }

    #[test]
    fn outdated_threads_use_the_original_line() {
        let mut t = thread(
            false,
            vec![comment(user("ann"), "2026-01-03T00:00:00Z", "x")],
        );
        t["line"] = Value::Null;
        let i = parse(json!({ "reviewThreads": list(vec![t]) }));
        assert_eq!(i.threads[0].line, Some(2));
    }

    #[test]
    fn a_deleted_account_is_another_person() {
        let i = parse(json!({
            "latestOpinionatedReviews": list(vec![review(Value::Null, "APPROVED", "2026-01-03T00:00:00Z")]),
            "reviewThreads": list(vec![thread(false, vec![comment(Value::Null, "2026-01-04T00:00:00Z", "x")])]),
        }));
        assert_eq!(i.reviewers[0].login, "ghost");
        assert_eq!(i.unresolved_count, 1);
        assert_eq!(i.last_activity.unwrap().author, "ghost");
    }

    #[test]
    fn bots_are_only_counted() {
        let mut summary = review(bot("scan"), "CHANGES_REQUESTED", "2026-01-09T00:00:00Z");
        summary["body"] = json!("Summary");
        let i = parse(json!({
            "latestOpinionatedReviews": list(vec![summary.clone()]),
            "reviews": list(vec![summary, review(bot("scan"), "COMMENTED", "2026-01-09T00:00:00Z")]),
            "comments": list(vec![
                comment(user("ann"), "2026-01-03T00:00:00Z", "hi"),
                // `[bot]` marks a bot whatever its type.
                comment(user("Deps[bot]"), "2026-01-09T00:00:00Z", "bump"),
            ]),
        }));
        assert_eq!(i.bot_comment_count, 2);
        assert_eq!(i.last_activity.as_ref().unwrap().author, "ann");
        assert!(i.reviewers[0].is_bot);
        assert_eq!(i.group, MyPrGroup::Waiting);
    }

    #[test]
    fn last_activity_is_the_newest_response() {
        let i = parse(json!({
            "latestOpinionatedReviews": approval(),
            "reviews": list(vec![review(user("ann"), "APPROVED", "2026-01-03T00:00:00Z")]),
            "comments": list(vec![
                comment(user("bob"), "2026-01-02T00:00:00Z", "old"),
                comment(user("me"), "2026-01-09T00:00:00Z", "mine"),
            ]),
        }));
        let last = i.last_activity.unwrap();
        assert_eq!(
            (last.author.as_str(), last.kind.as_str(), last.body.as_str()),
            ("ann", "approved", "")
        );
    }

    #[test]
    fn a_thread_reply_shows_its_text() {
        let i = parse(json!({
            "reviews": list(vec![review(user("ann"), "COMMENTED", "2026-01-03T00:00:05Z")]),
            "reviewThreads": list(vec![thread(true, vec![comment(user("ann"), "2026-01-03T00:00:00Z", "why?")])]),
        }));
        let last = i.last_activity.unwrap();
        assert_eq!(
            (last.kind.as_str(), last.body.as_str(), last.at.as_str()),
            ("commented", "why?", "2026-01-03T00:00:05Z")
        );
    }

    #[test]
    fn bodies_are_cut_on_characters() {
        let long = "ữ🙂".repeat(MAX_BODY_CHARS);
        let cut = shorten(&long, MAX_BODY_CHARS);
        assert_eq!(cut.chars().count(), MAX_BODY_CHARS);
        assert!(cut.ends_with('…'));
        assert_eq!(shorten("  ngắn \n", MAX_BODY_CHARS), "ngắn");
        let exact = "ữ".repeat(MAX_BODY_CHARS);
        assert_eq!(shorten(&exact, MAX_BODY_CHARS), exact);
    }
}
