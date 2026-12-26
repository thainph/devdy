//! Remote Control linked sessions: the sessions linked to a Slack thread /
//! note / todo (the desktop's "Sessions" menu of those screens), unlinking
//! one, and "New session from this note / todo" — a fresh, unstarted session
//! linked to it, whose composer the Controller prefills (as the desktop's
//! main window does). A thread's new session goes through
//! `slack_thread_start_session` with `draft`, which shares
//! [`create_linked_draft`].
//!
//! Advertised as [`FEATURE_LINKED_SESSIONS`](crate::remote::protocol::FEATURE_LINKED_SESSIONS).
//! What an action may touch depends on its target, so the gate
//! ([`link_action_permitted`]) runs here once `link_kind` is parsed; the
//! allow-list and the rate limit already ran in [`crate::remote::handler::handle`].
//!
//! The wire carries run metadata only ([`LinkedRunWire`]) — never a path,
//! prompt, env or account. Failures put a short code on the wire; every
//! outcome is audited exactly once.

use crate::db::Db;
use crate::item_links::{self, ItemKind, ItemRunLink};
use crate::remote::audit;
use crate::remote::command::{link_action_permitted, MessageClaim, RejectReason};
use crate::remote::handler::{
    accept, command_ack, command_ack_for, message_claim_as, reject, send_payload, ClaimResult,
    HandlerCtx,
};
use crate::remote::protocol::{
    CmdPayload, LinkedRunWire, RunLinkedItemWire, StreamPayload, RUN_LINK_TEXT_MAX,
};
use crate::slack_threads::run_links::{self, SlackThreadRunLink};

/// What a link action names: a Slack thread, a note or a todo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkTarget {
    Slack,
    Item(ItemKind),
}

impl LinkTarget {
    pub fn parse(kind: &str) -> Option<LinkTarget> {
        match kind {
            "slack" => Some(LinkTarget::Slack),
            "note" => Some(LinkTarget::Item(ItemKind::Note)),
            "todo" => Some(LinkTarget::Item(ItemKind::Todo)),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LinkTarget::Slack => "slack",
            LinkTarget::Item(kind) => kind.as_str(),
        }
    }

    /// The source a "New session from this …" link records (the desktop's
    /// `createdFromSource`).
    pub fn created_from(self) -> &'static str {
        match self {
            LinkTarget::Slack => "created_from_thread",
            LinkTarget::Item(_) => "created_from_item",
        }
    }
}

// ---- Wire shape ----------------------------------------------------------------

pub fn wire_from_thread_link(l: &SlackThreadRunLink) -> LinkedRunWire {
    LinkedRunWire {
        run_id: l.run_id.clone(),
        project_id: l.project_id.clone(),
        source: l.source.clone(),
        linked_at: l.linked_at.clone(),
        title: l.title.clone(),
        run_type: l.run_type.clone(),
        ref_number: l.ref_number,
        status: l.status.clone(),
        engine: l.engine.clone(),
        last_activity_at: l.last_activity_at.clone(),
    }
}

pub fn wire_from_item_link(l: &ItemRunLink) -> LinkedRunWire {
    LinkedRunWire {
        run_id: l.run_id.clone(),
        project_id: l.project_id.clone(),
        source: l.source.clone(),
        linked_at: l.linked_at.clone(),
        title: l.title.clone(),
        run_type: l.run_type.clone(),
        ref_number: l.ref_number,
        status: l.status.clone(),
        engine: l.engine.clone(),
        last_activity_at: l.last_activity_at.clone(),
    }
}

/// The sessions linked to `target`, as the wire carries them.
pub async fn linked_runs(
    db: &Db,
    target: LinkTarget,
    id: &str,
) -> Result<Vec<LinkedRunWire>, String> {
    match target {
        LinkTarget::Slack => run_links::runs_of_thread(db, id)
            .await
            .map(|v| v.iter().map(wire_from_thread_link).collect())
            .map_err(|e| e.code),
        LinkTarget::Item(kind) => item_links::runs_of_item(db, kind, id)
            .await
            .map(|v| v.iter().map(wire_from_item_link).collect())
            .map_err(|e| e.code),
    }
}

/// The project a note / todo is filed under; `not_found` when it is gone.
async fn item_project(db: &Db, kind: ItemKind, id: &str) -> Result<Option<String>, String> {
    // The table is one of two literals, never wire input.
    let table = match kind {
        ItemKind::Note => "notes",
        ItemKind::Todo => "todos",
    };
    let row: Option<Option<String>> =
        sqlx::query_scalar(&format!("SELECT project_id FROM {table} WHERE id = ?"))
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(|_| "failed".to_string())?;
    row.ok_or_else(|| "not_found".to_string())
}

/// Tell the desktop windows a target's links changed (as its own link
/// commands do), and every Controller that the run list did.
fn emit_changed(ctx: &HandlerCtx, target: LinkTarget, id: &str) {
    match target {
        LinkTarget::Slack => {
            use tauri::Manager;
            if let Some(state) = ctx
                .app
                .try_state::<crate::slack_threads::SlackThreadsState>()
            {
                state.ctx().emit_changed(id, "updated");
            }
        }
        LinkTarget::Item(kind) => item_links::emit_changed(&ctx.app, Some(kind)),
    }
}

/// The desktop's "New session from this …": a fresh session in `project_id`,
/// not started (`fetched`), linked to `target` with its created-from source.
/// Answers with the run id. A failed link removes the empty session again, so
/// the Controller never opens a session that is not linked.
pub async fn create_linked_draft(
    ctx: &HandlerCtx,
    target: LinkTarget,
    id: &str,
    project_id: &str,
) -> Result<String, String> {
    let run_id = crate::remote::handler::create_session_run_for_remote(&ctx.db, project_id)
        .await
        .map_err(|e| {
            tracing::debug!(event = "remote_link_create_failed", error = %e);
            "failed".to_string()
        })?;
    let linked = match target {
        LinkTarget::Slack => run_links::link(&ctx.db, id, &run_id, target.created_from()).await,
        LinkTarget::Item(kind) => {
            item_links::link(&ctx.db, kind, id, &run_id, target.created_from()).await
        }
    };
    if let Err(e) = linked {
        let _ = sqlx::query("DELETE FROM runs WHERE id = ? AND status = 'fetched'")
            .bind(&run_id)
            .execute(&ctx.db)
            .await;
        return Err(e.code);
    }
    emit_changed(ctx, target, id);
    crate::remote::live_lists::emit_runs_changed(&ctx.app);
    Ok(run_id)
}

/// A note / todo linked to a run, as the wire carries it (text cut short).
pub fn wire_from_run_item(i: &item_links::RunLinkedItem) -> RunLinkedItemWire {
    RunLinkedItemWire {
        kind: i.kind.as_str().to_string(),
        id: i.id.clone(),
        title: i.title.clone(),
        text: i.text.chars().take(RUN_LINK_TEXT_MAX).collect(),
        done: i.done,
        project_id: i.project_id.clone(),
        linked_at: i.linked_at.clone(),
    }
}

/// What `run_id` is linked to: its Slack threads when `slack`, its notes and
/// todos when `data` (a kind the Controller did not negotiate stays empty).
pub async fn run_links(
    db: &Db,
    run_id: &str,
    slack: bool,
    data: bool,
) -> Result<
    (
        Vec<crate::remote::protocol::SlackThreadSummaryWire>,
        Vec<RunLinkedItemWire>,
    ),
    String,
> {
    let threads = if slack {
        run_links::threads_of_run(db, run_id)
            .await
            .map_err(|e| e.code)?
            .iter()
            .map(crate::remote::slack::to_wire_summary)
            .collect()
    } else {
        Vec::new()
    };
    let items = if data {
        item_links::items_of_run(db, run_id)
            .await
            .map_err(|e| e.code)?
            .iter()
            .map(wire_from_run_item)
            .collect()
    } else {
        Vec::new()
    };
    Ok((threads, items))
}

// ---- Dispatch ------------------------------------------------------------------

enum Failure {
    Rejected(RejectReason),
    /// The shared logic refused or failed; the short code only.
    Failed(String),
}

impl From<RejectReason> for Failure {
    fn from(r: RejectReason) -> Self {
        Failure::Rejected(r)
    }
}

/// The parsed target of a link command, or why it is refused.
fn parse_target(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<(LinkTarget, String), Failure> {
    let kind = cmd.link_kind.as_deref().map(str::trim).unwrap_or("");
    let target = LinkTarget::parse(kind).ok_or(RejectReason::Malformed)?;
    if !link_action_permitted(&cmd.action, kind, ctx.data, ctx.slack, ctx.multi_run) {
        return Err(RejectReason::NotAllowed.into());
    }
    let id = crate::remote::data::valid_id(cmd.item_id.as_deref())?;
    Ok((target, id))
}

/// Run one link action (already allow-listed and rate-limited).
pub async fn handle(ctx: &HandlerCtx, cmd: &CmdPayload) {
    match cmd.action.as_str() {
        "linked_runs_list" => {
            let result = match parse_target(ctx, cmd) {
                Ok((target, id)) => push_list(ctx, target, &id).await.map(|_| None),
                Err(e) => Err(e),
            };
            finish(ctx, cmd, result).await
        }
        "linked_run_unlink" => {
            let result = unlink(ctx, cmd).await;
            finish(ctx, cmd, result).await
        }
        "linked_run_link" => {
            let result = link(ctx, cmd).await;
            finish(ctx, cmd, result).await
        }
        "run_links_list" => {
            let result = if !ctx.multi_run {
                Err(RejectReason::NotAllowed.into())
            } else {
                match crate::remote::data::valid_id(cmd.run_id.as_deref()) {
                    Ok(run_id) => push_run_links(ctx, &run_id).await.map(|_| None),
                    Err(e) => Err(e.into()),
                }
            };
            finish(ctx, cmd, result).await
        }
        "item_start_session" => {
            // Two clicks (or a re-send after a lost ack) make one session.
            let key = cmd
                .client_msg_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(|id| format!("item-start:{id}"));
            if let Some(key) = &key {
                if message_claim_as(ctx, cmd, key, ClaimResult::Run).await != MessageClaim::Fresh {
                    return;
                }
            }
            let result = start_session(ctx, cmd).await;
            if let Some(key) = &key {
                let mut idem = ctx.idem.lock().await;
                match &result {
                    Ok(Some(run_id)) => idem.finish_message_with(key, Some(run_id)),
                    _ => idem.finish_message(key, false),
                }
            }
            finish(ctx, cmd, result).await
        }
        _ => finish(ctx, cmd, Err(RejectReason::NotAllowed.into())).await,
    }
}

async fn finish(ctx: &HandlerCtx, cmd: &CmdPayload, result: Result<Option<String>, Failure>) {
    let action = cmd.action.as_str();
    match result {
        Ok(run_id) => {
            accept(ctx, action, run_id.as_deref(), None).await;
            command_ack_for(ctx, cmd, true, None, run_id).await;
        }
        Err(Failure::Rejected(reason)) => {
            reject(ctx, action, None, reason).await;
            command_ack(ctx, cmd, false, Some(reason.as_str())).await;
        }
        Err(Failure::Failed(code)) => {
            audit::audit(
                &ctx.db,
                None,
                Some(&ctx.room_id),
                None,
                action,
                audit::RESULT_REJECTED,
                Some(&code),
            )
            .await;
            command_ack(ctx, cmd, false, Some(&code)).await;
        }
    }
}

/// Send a target's linked sessions.
async fn push_list(ctx: &HandlerCtx, target: LinkTarget, id: &str) -> Result<(), Failure> {
    let runs = linked_runs(&ctx.db, target, id)
        .await
        .map_err(Failure::Failed)?;
    send_payload(
        ctx,
        StreamPayload::LinkedRuns {
            link_kind: target.as_str().to_string(),
            item_id: id.to_string(),
            runs,
        },
    )
    .await;
    Ok(())
}

/// Send what a session is linked to.
async fn push_run_links(ctx: &HandlerCtx, run_id: &str) -> Result<(), Failure> {
    let (threads, items) = run_links(&ctx.db, run_id, ctx.slack, ctx.data)
        .await
        .map_err(Failure::Failed)?;
    send_payload(
        ctx,
        StreamPayload::RunLinks {
            run_id: run_id.to_string(),
            threads,
            items,
        },
    )
    .await;
    Ok(())
}

/// Link a target to a session as the composer's picker does (source
/// `picker`; an existing link keeps its source), then send the session's and
/// the target's fresh lists.
async fn link(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<Option<String>, Failure> {
    let (target, id) = parse_target(ctx, cmd)?;
    let run_id = crate::remote::data::valid_id(cmd.run_id.as_deref())?;
    let source = link_source(target, cmd.link_source.as_deref())?;
    let linked = match target {
        LinkTarget::Slack => run_links::link(&ctx.db, &id, &run_id, source).await,
        LinkTarget::Item(kind) => item_links::link(&ctx.db, kind, &id, &run_id, source).await,
    };
    linked.map_err(|e| {
        if e.code == "not_found" {
            Failure::Rejected(RejectReason::NotFound)
        } else {
            Failure::Failed(e.code)
        }
    })?;
    emit_changed(ctx, target, &id);
    let _ = push_list(ctx, target, &id).await;
    let _ = push_run_links(ctx, &run_id).await;
    Ok(None)
}

/// The link source of an item picked into a session's composer.
pub const PICKER_SOURCE: &str = "picker";
/// The link source of a note / todo written from inside a session.
pub const CAPTURED_SOURCE: &str = "captured";

/// The source a `linked_run_link` records: the picker's by default, or
/// `captured` for a note / todo the Controller just wrote from the session
/// (its "+ Todo"). Anything else is malformed.
pub fn link_source(target: LinkTarget, raw: Option<&str>) -> Result<&'static str, RejectReason> {
    match (raw.map(str::trim).filter(|s| !s.is_empty()), target) {
        (None | Some(PICKER_SOURCE), _) => Ok(PICKER_SOURCE),
        (Some(CAPTURED_SOURCE), LinkTarget::Item(_)) => Ok(CAPTURED_SOURCE),
        _ => Err(RejectReason::Malformed),
    }
}

/// Unlink one session from a target, then send the target's fresh list.
async fn unlink(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<Option<String>, Failure> {
    let (target, id) = parse_target(ctx, cmd)?;
    let run_id = crate::remote::data::valid_id(cmd.run_id.as_deref())?;
    let run_id = run_id.as_str();
    let removed = match target {
        LinkTarget::Slack => run_links::unlink(&ctx.db, &id, run_id).await,
        LinkTarget::Item(kind) => item_links::unlink(&ctx.db, kind, &id, run_id).await,
    }
    .map_err(|e| Failure::Failed(e.code))?;
    if removed {
        emit_changed(ctx, target, &id);
    }
    push_list(ctx, target, &id).await?;
    Ok(None)
}

/// "New session from this note / todo": an unstarted session in the chosen
/// project (the item's when none is given), linked to the item. Answers with
/// the run, then sends the item's fresh list.
async fn start_session(ctx: &HandlerCtx, cmd: &CmdPayload) -> Result<Option<String>, Failure> {
    let (target, id) = parse_target(ctx, cmd)?;
    let LinkTarget::Item(kind) = target else {
        return Err(RejectReason::NotAllowed.into());
    };
    let own_project = item_project(&ctx.db, kind, &id).await.map_err(|code| {
        if code == "not_found" {
            Failure::Rejected(RejectReason::NotFound)
        } else {
            Failure::Failed(code)
        }
    })?;
    let project_id = cmd
        .project_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or(own_project)
        .ok_or_else(|| Failure::Failed("need_project".into()))?;
    crate::slack_threads::store::check_project(&ctx.db, &project_id)
        .await
        .map_err(|e| Failure::Failed(e.code))?;
    let run_id = create_linked_draft(ctx, target, &id, &project_id)
        .await
        .map_err(Failure::Failed)?;
    let _ = push_list(ctx, target, &id).await;
    Ok(Some(run_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::command::{
        is_allowed_action, is_link_action, is_read_only_action, link_action_permitted, LINK_ACTIONS,
    };

    fn item_link() -> ItemRunLink {
        ItemRunLink {
            item_id: "n1".into(),
            run_id: "r1".into(),
            project_id: "p1".into(),
            source: "created_from_item".into(),
            linked_at: "2026-12-01T00:00:00Z".into(),
            title: Some("Fix login".into()),
            run_type: "session".into(),
            ref_number: None,
            status: "fetched".into(),
            engine: "claude".into(),
            last_activity_at: Some("2026-12-02T00:00:00Z".into()),
        }
    }

    fn thread_link() -> SlackThreadRunLink {
        SlackThreadRunLink {
            thread_id: "t1".into(),
            run_id: "r2".into(),
            project_id: "p1".into(),
            source: "created_from_thread".into(),
            linked_at: "2026-12-01T00:00:00Z".into(),
            title: None,
            run_type: "review_pr".into(),
            ref_number: Some(42),
            status: "done".into(),
            engine: "codex".into(),
            last_activity_at: None,
        }
    }

    /// The only keys a linked run may carry: run metadata, nothing else.
    const ALLOWED_KEYS: [&str; 10] = [
        "run_id",
        "project_id",
        "source",
        "linked_at",
        "title",
        "run_type",
        "ref_number",
        "status",
        "engine",
        "last_activity_at",
    ];

    #[test]
    fn linked_runs_frame_carries_no_sensitive_fields() {
        let frame = StreamPayload::LinkedRuns {
            link_kind: "note".into(),
            item_id: "n1".into(),
            runs: vec![
                wire_from_item_link(&item_link()),
                wire_from_thread_link(&thread_link()),
            ],
        };
        let v = serde_json::to_value(&frame).unwrap();
        assert_eq!(v["kind"], "linked_runs");
        assert_eq!(v["link_kind"], "note");
        assert_eq!(v["item_id"], "n1");
        let top: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        for k in &top {
            assert!(
                ["kind", "link_kind", "item_id", "runs"].contains(k),
                "unexpected frame key {k}"
            );
        }
        for run in v["runs"].as_array().unwrap() {
            for k in run.as_object().unwrap().keys() {
                assert!(ALLOWED_KEYS.contains(&k.as_str()), "unexpected run key {k}");
            }
        }
        let s = v.to_string().to_lowercase();
        for needle in [
            "path", "cwd", "token", "env", "argv", "prompt", "secret", "email", "account",
        ] {
            assert!(!s.contains(needle), "frame must not carry `{needle}`: {s}");
        }
    }

    #[test]
    fn linked_run_wire_matches_the_controller() {
        let v = serde_json::to_value(wire_from_item_link(&item_link())).unwrap();
        assert_eq!(v["run_id"], "r1");
        assert_eq!(v["project_id"], "p1");
        assert_eq!(v["source"], "created_from_item");
        assert_eq!(v["title"], "Fix login");
        assert_eq!(v["status"], "fetched");
        assert_eq!(v["run_type"], "session");
        // None fields are absent.
        assert!(v.get("ref_number").is_none());
        let v = serde_json::to_value(wire_from_thread_link(&thread_link())).unwrap();
        assert_eq!(v["ref_number"], 42);
        assert!(v.get("title").is_none());
        assert!(v.get("last_activity_at").is_none());
    }

    #[test]
    fn link_targets_parse_and_name_their_source() {
        assert_eq!(LinkTarget::parse("slack"), Some(LinkTarget::Slack));
        assert_eq!(
            LinkTarget::parse("note"),
            Some(LinkTarget::Item(ItemKind::Note))
        );
        assert_eq!(
            LinkTarget::parse("todo"),
            Some(LinkTarget::Item(ItemKind::Todo))
        );
        for bad in ["", "Note", "run", "notes", "slack "] {
            assert_eq!(LinkTarget::parse(bad), None, "{bad:?}");
        }
        assert_eq!(LinkTarget::Slack.created_from(), "created_from_thread");
        assert_eq!(
            LinkTarget::Item(ItemKind::Todo).created_from(),
            "created_from_item"
        );
        assert_eq!(LinkTarget::Item(ItemKind::Note).as_str(), "note");
        // The sources the link tables accept.
        assert!(run_links::SOURCES.contains(&LinkTarget::Slack.created_from()));
        assert!(item_links::SOURCES.contains(&LinkTarget::Item(ItemKind::Note).created_from()));
    }

    #[test]
    fn link_actions_are_allowed_and_budgeted() {
        for a in LINK_ACTIONS {
            assert!(is_allowed_action(a), "{a}");
            assert!(is_link_action(a), "{a}");
        }
        assert!(is_read_only_action("linked_runs_list"));
        assert!(!is_read_only_action("linked_run_unlink"));
        assert!(!is_read_only_action("item_start_session"));
        assert!(!is_link_action("slack_thread_start_session"));
    }

    async fn db_with_linked_note() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        sqlx::query("INSERT INTO projects (id, name, path, created_at) VALUES ('p1', 'p', '/Users/me/secret-repo', '2026')")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO notes (id, title, content, project_id, position, created_at, updated_at) \
             VALUES ('n1', 't', 'c', NULL, 0, '2026-01-05', '2026-01-05')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, status, engine, created_at, title, worktree_path, \
             input_path, system_instruction) VALUES ('r1', 'p1', 'session', 'fetched', 'claude', \
             '2026-02-01', 'Draft', '/Users/me/wt', '/Users/me/input.md', 'INSTRUCTION-TEXT')",
        )
        .execute(&db)
        .await
        .unwrap();
        db
    }

    #[tokio::test]
    async fn linked_runs_read_the_item_links_without_paths_or_instructions() {
        let db = db_with_linked_note().await;
        let target = LinkTarget::Item(ItemKind::Note);
        assert!(linked_runs(&db, target, "n1").await.unwrap().is_empty());
        item_links::link(&db, ItemKind::Note, "n1", "r1", target.created_from())
            .await
            .unwrap();
        let runs = linked_runs(&db, target, "n1").await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, "r1");
        assert_eq!(runs[0].project_id, "p1");
        assert_eq!(runs[0].source, "created_from_item");
        assert_eq!(runs[0].status, "fetched");
        let s = serde_json::to_string(&StreamPayload::LinkedRuns {
            link_kind: "note".into(),
            item_id: "n1".into(),
            runs,
        })
        .unwrap();
        assert!(!s.contains("/Users/me"), "no project path on the wire: {s}");
        assert!(
            !s.contains("INSTRUCTION-TEXT"),
            "no instruction on the wire: {s}"
        );
        // Unlinked: gone from the list.
        assert!(item_links::unlink(&db, ItemKind::Note, "n1", "r1")
            .await
            .unwrap());
        assert!(linked_runs(&db, target, "n1").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn item_project_names_a_missing_item_not_found() {
        let db = db_with_linked_note().await;
        assert_eq!(item_project(&db, ItemKind::Note, "n1").await, Ok(None));
        assert_eq!(
            item_project(&db, ItemKind::Todo, "nope").await,
            Err("not_found".to_string())
        );
    }

    #[test]
    fn link_ids_are_validated_like_data_ids() {
        use crate::remote::data::valid_id;
        assert_eq!(valid_id(Some(" n1 ")), Ok("n1".into()));
        for bad in [None, Some(""), Some("a\nb"), Some("a\u{0}b")] {
            assert_eq!(valid_id(bad), Err(RejectReason::Malformed), "{bad:?}");
        }
    }

    #[test]
    fn the_picker_source_is_one_both_link_tables_take() {
        assert!(run_links::SOURCES.contains(&PICKER_SOURCE));
        assert!(item_links::SOURCES.contains(&PICKER_SOURCE));
        assert!(is_read_only_action("run_links_list"));
        assert!(!is_read_only_action("linked_run_link"));
        assert!(link_action_permitted(
            "linked_run_link",
            "slack",
            false,
            true,
            true
        ));
        assert!(!link_action_permitted(
            "linked_run_link",
            "note",
            false,
            true,
            true
        ));
        assert!(!link_action_permitted(
            "linked_run_link",
            "todo",
            true,
            true,
            false
        ));
    }

    #[test]
    fn a_link_records_the_picker_or_a_capture_only() {
        let note = LinkTarget::Item(ItemKind::Note);
        assert_eq!(link_source(note, None), Ok(PICKER_SOURCE));
        assert_eq!(link_source(note, Some("")), Ok(PICKER_SOURCE));
        assert_eq!(link_source(note, Some("captured")), Ok(CAPTURED_SOURCE));
        assert!(item_links::SOURCES.contains(&CAPTURED_SOURCE));
        // Threads are never "captured"; other sources are not the Controller's to set.
        assert_eq!(
            link_source(LinkTarget::Slack, Some("captured")),
            Err(RejectReason::Malformed)
        );
        for bad in ["manual", "created_from_item", "Picker", "x"] {
            assert_eq!(
                link_source(note, Some(bad)),
                Err(RejectReason::Malformed),
                "{bad}"
            );
        }
    }

    #[tokio::test]
    async fn run_links_carry_the_items_the_flags_allow_text_cut_short() {
        let db = db_with_linked_note().await;
        let long = "x".repeat(RUN_LINK_TEXT_MAX + 50);
        sqlx::query("UPDATE notes SET content = ? WHERE id = 'n1'")
            .bind(&long)
            .execute(&db)
            .await
            .unwrap();
        item_links::link(&db, ItemKind::Note, "n1", "r1", PICKER_SOURCE)
            .await
            .unwrap();
        let (threads, items) = run_links(&db, "r1", true, true).await.unwrap();
        assert!(threads.is_empty());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, "note");
        assert_eq!(items[0].id, "n1");
        assert_eq!(items[0].text.chars().count(), RUN_LINK_TEXT_MAX);
        // Without `data` the notes / todos stay off the wire.
        let (_, items) = run_links(&db, "r1", true, false).await.unwrap();
        assert!(items.is_empty());
        let frame = StreamPayload::RunLinks {
            run_id: "r1".into(),
            threads: vec![],
            items: vec![],
        };
        let v = serde_json::to_value(&frame).unwrap();
        assert_eq!(v["kind"], "run_links");
        let s = serde_json::to_string(&run_links(&db, "r1", true, true).await.unwrap().1).unwrap();
        assert!(!s.contains("/Users/me"), "no path on the wire: {s}");
    }

    #[test]
    fn link_actions_follow_the_target_flags() {
        // Slack targets need `slack_threads`, notes / todos `data`; all need multi_run.
        assert!(link_action_permitted(
            "linked_runs_list",
            "slack",
            false,
            true,
            true
        ));
        assert!(!link_action_permitted(
            "linked_runs_list",
            "slack",
            true,
            false,
            true
        ));
        assert!(link_action_permitted(
            "linked_run_unlink",
            "note",
            true,
            false,
            true
        ));
        assert!(!link_action_permitted(
            "linked_run_unlink",
            "todo",
            false,
            true,
            true
        ));
        assert!(link_action_permitted(
            "item_start_session",
            "todo",
            true,
            false,
            true
        ));
        assert!(!link_action_permitted(
            "item_start_session",
            "todo",
            true,
            true,
            false
        ));
        // A thread's session goes through slack_thread_start_session.
        assert!(!link_action_permitted(
            "item_start_session",
            "slack",
            true,
            true,
            true
        ));
        // Unknown kinds are refused.
        assert!(!link_action_permitted(
            "linked_runs_list",
            "run",
            true,
            true,
            true
        ));
        assert!(!link_action_permitted(
            "linked_runs_list",
            "",
            true,
            true,
            true
        ));
    }
}
