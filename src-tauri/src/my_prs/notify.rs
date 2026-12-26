//! Native notifications for new responses to the user's PRs. What was already
//! reported is persisted (`my_prs.seen`), so responses that came while the app
//! was closed still notify, once.

use super::classify::{Pr, Response, ResponseKind};
use super::types::*;
use crate::db::Db;
use crate::pr_inbox::target::{open_at, InboxTab, InboxTarget};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tauri::AppHandle;

const SEEN_KEY: &str = "my_prs.seen";

/// What the notifier remembers between fetches.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(super) struct Seen {
    /// Account id → when it was last fetched successfully.
    accounts: BTreeMap<String, String>,
    /// PR key → what is known of it.
    prs: BTreeMap<String, SeenPr>,
}

/// Times of the latest responses already handled. They only move forward, so a
/// review that goes away (dismissed, asked again) never makes an older one new.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct SeenPr {
    account: String,
    changes: Option<String>,
    approved: Option<String>,
    #[serde(alias = "activity")]
    commented: Option<String>,
    ready: bool,
    /// The newest approval when the PR was last ready: CI running again, or a
    /// thread opened and resolved, is not a second "approved".
    ready_approval: Option<String>,
}

/// Most important first: a PR gets one notification per fetch, for the first
/// kind that applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    ChangesRequested,
    Ready,
    Approved,
    Commented,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Event {
    kind: Kind,
    pub key: String,
    /// `Owner/repo#7`.
    pr: String,
    title: String,
    /// Who did it (for [`Kind::Ready`], the last to approve).
    who: String,
}

/// One account's fetch.
pub(super) struct Fetched<'a> {
    pub account: &'a str,
    /// None when it failed.
    pub prs: Option<&'a [Pr]>,
    /// Some of its PRs could not be read: one that is missing may be open.
    pub partial: bool,
}

/// What happened on `pr` since `prev`, and what to remember.
fn diff_pr(prev: &SeenPr, pr: &Pr, account: &str) -> (Option<Event>, SeenPr) {
    let item = &pr.item;
    let latest = |kind: ResponseKind| {
        pr.responses
            .iter()
            .filter(|r| r.kind == kind)
            .max_by(|a, b| a.at.cmp(&b.at))
    };
    let changes = latest(ResponseKind::ChangesRequested);
    let commented = latest(ResponseKind::Commented);
    let is_ready = item.group == MyPrGroup::Ready;
    // "Ready" until GitHub finds a conflict? Leave approvals for the next fetch.
    let undecided = is_ready && pr.mergeable_unknown;
    let approved = latest(ResponseKind::Approved).filter(|_| !undecided);
    let ready = if undecided { prev.ready } else { is_ready };

    let newer = |r: &&Response, seen: &Option<String>| seen.as_ref().is_none_or(|s| r.at > *s);
    let event = changes
        .filter(|r| newer(r, &prev.changes))
        .map(|r| (Kind::ChangesRequested, &r.who))
        .or_else(|| {
            let r = approved?;
            if ready {
                // An approval on top of one that was enough stays quiet.
                (!prev.ready && newer(&r, &prev.ready_approval)).then_some((Kind::Ready, &r.who))
            } else {
                newer(&r, &prev.approved).then_some((Kind::Approved, &r.who))
            }
        })
        .or_else(|| {
            commented
                .filter(|r| newer(r, &prev.commented))
                .map(|r| (Kind::Commented, &r.who))
        })
        .map(|(kind, who)| Event {
            kind,
            key: item.key.clone(),
            pr: format!("{}/{}#{}", item.owner, item.repo, item.number),
            title: item.title.clone(),
            who: who.clone(),
        });

    let forward =
        |seen: &Option<String>, r: Option<&Response>| seen.clone().max(r.map(|r| r.at.clone()));
    let next = SeenPr {
        account: account.to_string(),
        changes: forward(&prev.changes, changes),
        approved: forward(&prev.approved, approved),
        commented: forward(&prev.commented, commented),
        ready,
        ready_approval: forward(&prev.ready_approval, approved.filter(|_| ready)),
    };
    (event, next)
}

/// The events of this fetch, most important first, and what to remember.
/// `now`: when the fetch began. An account not fetched before (the first run,
/// or one just added) is only recorded; a failed one keeps what was known.
pub(super) fn diff_seen(prev: &Seen, fetched: &[Fetched], now: &str) -> (Vec<Event>, Seen) {
    let mut events = Vec::new();
    let mut next = Seen::default();
    // The same GitHub user linked twice lists the same PRs twice: an account
    // that was fetched before can tell what is new, so it goes first.
    let mut read: Vec<(&str, &[Pr])> = fetched
        .iter()
        .filter_map(|f| Some((f.account, f.prs?)))
        .collect();
    read.sort_by_key(|(account, _)| !prev.accounts.contains_key(*account));
    for (account, prs) in read {
        let last_fetch = prev.accounts.get(account);
        for pr in prs {
            let key = &pr.item.key;
            if next.prs.contains_key(key) {
                continue;
            }
            let known = prev.prs.get(key);
            // A PR not known yet is either new or back (reopened, access
            // restored): only what came after the last fetch is news.
            let base = known.cloned().unwrap_or_else(|| SeenPr {
                changes: last_fetch.cloned(),
                approved: last_fetch.cloned(),
                commented: last_fetch.cloned(),
                ready_approval: last_fetch.cloned(),
                ..SeenPr::default()
            });
            let (event, seen) = diff_pr(&base, pr, account);
            events.extend(event.filter(|_| known.is_some() || last_fetch.is_some()));
            next.prs.insert(key.clone(), seen);
        }
        next.accounts.insert(account.to_string(), now.to_string());
    }
    // What could not be read stays as it was, unless another account read it.
    for f in fetched.iter().filter(|f| f.prs.is_none() || f.partial) {
        if let Some(at) = prev.accounts.get(f.account) {
            next.accounts
                .entry(f.account.to_string())
                .or_insert_with(|| at.clone());
        }
        for (key, pr) in prev.prs.iter().filter(|(_, pr)| pr.account == f.account) {
            next.prs.entry(key.clone()).or_insert_with(|| pr.clone());
        }
    }
    events.sort_by_key(|e| e.kind);
    (events, next)
}

/// The events not reported before; everything fetched is recorded as seen.
pub(super) async fn take_new(
    db: &Db,
    fetched: &[Fetched<'_>],
    now: &str,
) -> Result<Vec<Event>, String> {
    let prev: Seen = sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
        .bind(SEEN_KEY)
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let (events, next) = diff_seen(&prev, fetched, now);
    let json = serde_json::to_string(&next).map_err(|e| e.to_string())?;
    crate::commands::settings::set_setting(db, SEEN_KEY, &json).await?;
    Ok(events)
}

fn headline(e: &Event, vi: bool) -> String {
    let who = &e.who;
    match (e.kind, vi) {
        (Kind::ChangesRequested, false) => format!("{who} requested changes"),
        (Kind::ChangesRequested, true) => format!("{who} yêu cầu sửa"),
        (Kind::Ready, false) => "Approved, ready to merge".to_string(),
        (Kind::Ready, true) => "Đã đủ approve, sẵn sàng merge".to_string(),
        (Kind::Approved, false) => format!("{who} approved"),
        (Kind::Approved, true) => format!("{who} đã approve"),
        (Kind::Commented, false) => format!("{who} commented"),
        (Kind::Commented, true) => format!("{who} đã comment"),
    }
}

/// Title + body of the notification for `events` (non-empty) in `lang`.
fn compose(events: &[Event], lang: &str) -> (String, String) {
    let vi = lang == "vi";
    if let [only] = events {
        return (headline(only, vi), format!("{}: {}", only.pr, only.title));
    }
    const SHOWN: usize = 3;
    let n = events.len();
    let title = if vi {
        format!("{n} PR của bạn có phản hồi mới")
    } else {
        format!("New responses on {n} of your PRs")
    };
    let mut lines: Vec<String> = events
        .iter()
        .take(SHOWN)
        .map(|e| format!("{}: {}", e.pr, headline(e, vi)))
        .collect();
    if n > SHOWN {
        let more = n - SHOWN;
        lines.push(if vi {
            format!("+{more} PR khác")
        } else {
            format!("+{more} more")
        });
    }
    (title, lines.join("\n"))
}

/// One notification for all of `events`; a click opens the first one's PR.
pub(super) async fn show(app: &AppHandle, db: &Db, events: Vec<Event>) {
    let Some(first) = events.first() else { return };
    let key = first.key.clone();
    let (title, body) = compose(&events, &crate::pr_inbox::language(db).await);
    crate::commands::notifications::show_clickable_opts(
        app.clone(),
        title,
        body,
        "My PRs notification",
        false,
        |app| {
            open_at(
                app,
                InboxTarget {
                    tab: InboxTab::Mine,
                    key: Some(key),
                },
            )
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: &str = "2026-01-01T00:00:00Z";
    const T1: &str = "2026-01-01T01:00:00Z";
    const T2: &str = "2026-01-01T02:00:00Z";
    const T3: &str = "2026-01-01T03:00:00Z";
    const T4: &str = "2026-01-01T04:00:00Z";

    /// A PR nobody answered, mergeable.
    fn pr(n: u64) -> Pr {
        let node = serde_json::json!({
            "number": n, "title": "Fix login", "mergeable": "MERGEABLE",
            "repository": { "nameWithOwner": "Org/Repo" },
        });
        super::super::classify::parse_pr(&node, &Default::default(), "A").unwrap()
    }

    fn did(mut pr: Pr, who: &str, kind: ResponseKind, at: &str) -> Pr {
        pr.responses.push(Response {
            kind,
            who: who.into(),
            at: at.into(),
        });
        pr
    }

    fn commented(pr: Pr, at: &str) -> Pr {
        did(pr, "ann", Comment, at)
    }

    fn ready(mut pr: Pr) -> Pr {
        pr.item.group = MyPrGroup::Ready;
        pr
    }

    fn unknown(mut pr: Pr) -> Pr {
        pr.mergeable_unknown = true;
        pr
    }

    fn ok<'a>(account: &'a str, prs: &'a [Pr]) -> Fetched<'a> {
        Fetched {
            account,
            prs: Some(prs),
            partial: false,
        }
    }

    fn failed(account: &str) -> Fetched<'_> {
        Fetched {
            account,
            prs: None,
            partial: true,
        }
    }

    fn step_all(seen: &mut Seen, fetched: &[Fetched], now: &str) -> Vec<Kind> {
        let (events, next) = diff_seen(seen, fetched, now);
        *seen = next;
        events.into_iter().map(|e| e.kind).collect()
    }

    fn step(seen: &mut Seen, prs: &[Pr], now: &str) -> Vec<Kind> {
        step_all(seen, &[ok("a", prs)], now)
    }

    fn seeded(prs: &[Pr]) -> Seen {
        let mut seen = Seen::default();
        assert_eq!(step(&mut seen, prs, T0), []);
        seen
    }

    use ResponseKind::{Approved, ChangesRequested, Commented as Comment};

    #[test]
    fn the_first_fetch_only_records() {
        let item = ready(did(commented(pr(1), T0), "ann", Approved, T0));
        let mut seen = seeded(std::slice::from_ref(&item));
        assert_eq!(step(&mut seen, &[item], T1), []);
    }

    #[test]
    fn each_response_notifies_once() {
        for (item, kind) in [
            (
                did(pr(1), "ann", ChangesRequested, T1),
                Kind::ChangesRequested,
            ),
            (did(pr(1), "ann", Approved, T1), Kind::Approved),
            (ready(did(pr(1), "ann", Approved, T1)), Kind::Ready),
            (commented(pr(1), T1), Kind::Commented),
        ] {
            let mut seen = seeded(&[pr(1)]);
            assert_eq!(step(&mut seen, std::slice::from_ref(&item), T2), [kind]);
            assert_eq!(step(&mut seen, &[item], T3), []);
        }
    }

    #[test]
    fn one_per_pr_the_most_important_first() {
        let mut seen = seeded(&[pr(1), pr(2)]);
        let busy = did(
            did(commented(pr(2), T1), "bob", Approved, T1),
            "ann",
            ChangesRequested,
            T1,
        );
        let items = [commented(pr(1), T1), busy];
        assert_eq!(
            step(&mut seen, &items, T2),
            [Kind::ChangesRequested, Kind::Commented]
        );
        // The rest of that PR's news was covered by it.
        assert_eq!(step(&mut seen, &items, T3), []);
    }

    #[test]
    fn ready_without_a_person_approving_stays_quiet() {
        // A bot's, or only the user's own, approval (`classify::responses`).
        let mut seen = seeded(&[pr(1)]);
        assert_eq!(step(&mut seen, &[ready(pr(1))], T2), []);
    }

    #[test]
    fn ready_follows_an_approval_that_had_to_wait_for_ci() {
        let mut seen = seeded(&[pr(1)]);
        let item = did(pr(1), "ann", Approved, T1);
        assert_eq!(
            step(&mut seen, std::slice::from_ref(&item), T2),
            [Kind::Approved]
        );
        assert_eq!(step(&mut seen, &[ready(item.clone())], T3), [Kind::Ready]);
        // CI runs again, with no new approval.
        assert_eq!(step(&mut seen, std::slice::from_ref(&item), T3), []);
        assert_eq!(step(&mut seen, &[ready(item.clone())], T4), []);
        // One more approval on a ready PR.
        assert_eq!(
            step(&mut seen, &[ready(did(item, "bob", Approved, T4))], T4),
            []
        );
    }

    #[test]
    fn a_stale_approval_is_not_ready() {
        let mut seen = seeded(&[pr(1)]);
        // Approved, then pushed to, between two fetches: the PR is waiting.
        let item = did(pr(1), "ann", Approved, T1);
        assert_eq!(
            step(&mut seen, std::slice::from_ref(&item), T2),
            [Kind::Approved]
        );
        assert_eq!(step(&mut seen, &[item], T3), []);
        assert_eq!(
            step(&mut seen, &[ready(did(pr(1), "ann", Approved, T3))], T4),
            [Kind::Ready]
        );
    }

    #[test]
    fn a_review_going_away_makes_nothing_new() {
        let mut seen = seeded(&[pr(1)]);
        let ann = did(pr(1), "ann", ChangesRequested, T1);
        let both = did(ann.clone(), "bob", ChangesRequested, T2);
        assert_eq!(step(&mut seen, &[both], T3), [Kind::ChangesRequested]);
        // bob's is dismissed.
        assert_eq!(step(&mut seen, std::slice::from_ref(&ann), T3), []);
        // bob asks for changes again.
        assert_eq!(
            step(&mut seen, &[did(ann, "bob", ChangesRequested, T4)], T4),
            [Kind::ChangesRequested]
        );
    }

    #[test]
    fn an_unknown_conflict_leaves_ready_for_the_next_fetch() {
        let mut seen = seeded(&[pr(1)]);
        let item = did(pr(1), "ann", Approved, T1);
        assert_eq!(step(&mut seen, &[unknown(ready(item.clone()))], T2), []);
        assert_eq!(
            step(&mut seen.clone(), &[ready(item.clone())], T3),
            [Kind::Ready]
        );
        // It turned out to conflict: approved, not ready.
        assert_eq!(
            step(&mut seen, std::slice::from_ref(&item), T3),
            [Kind::Approved]
        );
        assert_eq!(step(&mut seen, &[ready(item.clone())], T3), [Kind::Ready]);
        // Unknown again: still the ready that was reported.
        assert_eq!(step(&mut seen, &[unknown(ready(item.clone()))], T4), []);
        assert_eq!(step(&mut seen, &[ready(item)], T4), []);
    }

    #[test]
    fn a_comment_before_a_quiet_approval_still_notifies() {
        let item = ready(did(pr(1), "ann", Approved, T0));
        let mut seen = seeded(std::slice::from_ref(&item));
        // The last thing that happened is an approval nobody needs to hear of.
        let item = did(commented(item, T1), "bob", Approved, T2);
        assert_eq!(
            step(&mut seen, std::slice::from_ref(&item), T3),
            [Kind::Commented]
        );
        assert_eq!(step(&mut seen, &[item], T4), []);
    }

    #[test]
    fn a_failed_account_does_not_hide_the_same_prs_of_another() {
        let mut seen = Seen::default();
        step_all(&mut seen, &[ok("a", &[pr(1)]), ok("b", &[pr(1)])], T0);
        let item = [commented(pr(1), T1)];
        assert_eq!(
            step_all(&mut seen, &[failed("a"), ok("b", &item)], T2),
            [Kind::Commented]
        );
        // a is back: nothing is new.
        assert_eq!(
            step_all(&mut seen, &[ok("a", &item), ok("b", &item)], T3),
            []
        );
        assert_eq!(step_all(&mut seen, &[ok("a", &item), failed("b")], T4), []);
    }

    #[test]
    fn an_account_just_added_does_not_hide_or_repeat_news() {
        // b lists a PR known from a.
        let seen = seeded(&[commented(pr(1), T0)]);
        let news = [commented(pr(1), T1)];
        assert_eq!(
            step_all(
                &mut seen.clone(),
                &[failed("a"), ok("b", &[commented(pr(1), T0)])],
                T2
            ),
            []
        );
        assert_eq!(
            step_all(&mut seen.clone(), &[failed("a"), ok("b", &news)], T2),
            [Kind::Commented]
        );
        // Listed first, b can't tell what is new on a PR nobody knew; a can.
        let news = [commented(pr(2), T1)];
        assert_eq!(
            step_all(&mut seen.clone(), &[ok("b", &news), ok("a", &news)], T2),
            [Kind::Commented]
        );
    }

    #[test]
    fn prs_hidden_for_a_while_keep_their_state() {
        let mut seen = seeded(&[pr(1), commented(pr(2), T0)]);
        let part = [pr(1)];
        let hidden = Fetched {
            account: "a",
            prs: Some(&part),
            partial: true,
        };
        assert_eq!(step_all(&mut seen, &[hidden], T2), []);
        // Visible again, with a comment made while it was hidden.
        assert_eq!(
            step(&mut seen, &[pr(1), commented(pr(2), T1)], T3),
            [Kind::Commented]
        );
    }

    #[test]
    fn an_unknown_pr_only_reports_what_is_recent() {
        let mut seen = seeded(&[]);
        step(&mut seen, &[], T2);
        // Back in the list (reopened) with an old comment; new with a fresh one.
        assert_eq!(
            step(&mut seen, &[commented(pr(1), T1), commented(pr(2), T3)], T3),
            [Kind::Commented]
        );
    }

    #[test]
    fn a_failed_account_keeps_its_state() {
        let mut seen = seeded(&[commented(pr(1), T0)]);
        let (events, next) = diff_seen(&seen, &[failed("a"), ok("b", &[commented(pr(2), T1)])], T2);
        assert!(events.is_empty(), "b is new here");
        seen = next;
        // a is back: the old comment stays quiet, the one made meanwhile doesn't.
        assert_eq!(step(&mut seen.clone(), &[commented(pr(1), T0)], T3), []);
        assert_eq!(
            step(&mut seen, &[commented(pr(1), T2)], T3),
            [Kind::Commented]
        );
        assert!(
            !seen.prs.contains_key("org/repo#2"),
            "b is no longer linked"
        );
        assert!(!seen.accounts.contains_key("b"));
    }

    #[test]
    fn an_account_failing_from_the_start_is_seeded_later() {
        let (_, mut seen) = diff_seen(&Seen::default(), &[failed("a")], T0);
        assert_eq!(step(&mut seen, &[commented(pr(1), T1)], T2), []);
    }

    #[test]
    fn closed_prs_are_forgotten() {
        let mut seen = seeded(&[pr(1)]);
        step(&mut seen, &[], T1);
        assert!(seen.prs.is_empty());
    }

    fn event(n: u64, kind: Kind) -> Event {
        Event {
            kind,
            key: String::new(),
            pr: format!("Org/Repo#{n}"),
            title: "Fix login".into(),
            who: "ann".into(),
        }
    }

    #[test]
    fn one_event_names_who_and_the_pr() {
        let e = [event(7, Kind::ChangesRequested)];
        assert_eq!(
            compose(&e, "en"),
            (
                "ann requested changes".into(),
                "Org/Repo#7: Fix login".into()
            )
        );
        assert_eq!(compose(&e, "vi").0, "ann yêu cầu sửa");
        assert_eq!(
            compose(&[event(7, Kind::Ready)], "vi").0,
            "Đã đủ approve, sẵn sàng merge"
        );
    }

    #[test]
    fn many_events_are_grouped() {
        let events: Vec<_> = (1..=5).map(|n| event(n, Kind::Commented)).collect();
        let (title, body) = compose(&events, "en");
        assert_eq!(title, "New responses on 5 of your PRs");
        assert_eq!(body.lines().next(), Some("Org/Repo#1: ann commented"));
        assert_eq!(body.lines().last(), Some("+2 more"));
        assert_eq!(compose(&events, "vi").0, "5 PR của bạn có phản hồi mới");
    }

    #[tokio::test]
    async fn seen_state_is_persisted() {
        let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT)")
            .execute(&db)
            .await
            .unwrap();
        let take = |items: Vec<Pr>, now: &'static str| {
            let db = db.clone();
            async move { take_new(&db, &[ok("a", &items)], now).await.unwrap().len() }
        };
        assert_eq!(take(vec![pr(1)], T0).await, 0);
        assert_eq!(take(vec![commented(pr(1), T1)], T2).await, 1);
        assert_eq!(take(vec![commented(pr(1), T1)], T3).await, 0);
    }
}
