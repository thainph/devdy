//! Stream forwarder (FR-004/FR-006) + history replay (FR-005).
//!
//! When a room is authenticated the agent spawns [`forward_loop`], which
//! subscribes to the in-process [`RemoteBus`], seals each run event with the E2E
//! session key and pushes an envelope onto the room's outbound channel. Only the
//! single BOUND run's events are forwarded (single-session redesign); events for
//! other runs are dropped. Replay reads the persisted `.devdy/runs/<run_id>.log` and
//! sends it in bounded batches before live stream continues (FR-005/AC-07),
//! capped at [`REPLAY_MAX_LINES`] / [`REPLAY_MAX_BYTES`], with inline images and
//! oversized strings stripped so a phone can afford to parse it.

use crate::db::Db;
use crate::remote::bus::{RemoteBus, RemoteRunEvent};
use crate::remote::outbound::OutboundTx;
use crate::remote::protocol::{
    AccountLink, ClaudeAccountChoice, ClaudeAccountUsage, CodexAccountUsage, DiscoveredModel,
    EngineOption, Envelope, FrameType, ModelOption, OutputLine, ProjectInfo, ProjectLinks, RunInfo,
    SavedPromptInfo, ServerLink, SlashCommandInfo, StreamPayload,
};
use remote_e2e::Session;
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::AppHandle;

/// Cap on how many project files a `list_project_files` push returns.
const PROJECT_FILES_MAX: usize = 500;

/// Cap on how many log lines a single replay returns, to protect the link
/// (BR-006). Newer-than-cap logs are truncated from the FRONT (oldest dropped)
/// so the Controller still lands on the most recent context.
pub const REPLAY_MAX_LINES: usize = 2000;
/// Total bytes (after [`slim_replay_line`]) a single replay may carry. Like the
/// line cap, the newest lines win. The phone decrypts and parses the whole
/// history in one go on its main thread, so this bounds that work too.
pub const REPLAY_MAX_BYTES: usize = 2 * 1024 * 1024;
/// Lines per replay batch envelope.
const REPLAY_BATCH: usize = 200;
/// Approximate bytes per replay batch envelope (raw line bytes; a single line
/// larger than this still ships, alone in its batch).
const REPLAY_BATCH_BYTES: usize = 256 * 1024;
/// Longest string value (or non-JSON line) replay ships verbatim; longer ones
/// are cut with a `…[truncated N bytes]` marker.
const REPLAY_MAX_STRING: usize = 64 * 1024;
/// Stands in for an inline image on the Controller. Swapped in as a `text`
/// block, which the stream parser shows as text in a user bubble or a
/// tool result instead of trying to decode an image.
const REPLAY_IMAGE_PLACEHOLDER: &str = "[image omitted on remote]";

/// Monotonic per-room sequence for `seq` on outbound data frames (SRS §5.1).
#[derive(Default)]
pub struct SeqCounter(AtomicU64);

impl SeqCounter {
    pub fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }
}

/// Seal a stream payload into an envelope, or `None` if serialization/sealing
/// fails (never panics on the network path).
pub(crate) fn seal_stream(
    session: &Session,
    room_id: &str,
    payload: &StreamPayload,
    seq: u64,
) -> Option<Envelope> {
    let json = serde_json::to_vec(payload).ok()?;
    let cipher = session.seal(&json);
    Some(Envelope::data(FrameType::Stream, room_id, cipher, seq))
}

/// Map a tapped [`RemoteRunEvent`] to the wire [`StreamPayload`].
pub(crate) fn to_payload(ev: RemoteRunEvent) -> StreamPayload {
    match ev {
        RemoteRunEvent::Event { run_id, event } | RemoteRunEvent::Delta { run_id, event } => {
            StreamPayload::Stream { run_id, event }
        }
        RemoteRunEvent::Output {
            run_id,
            line,
            is_stderr,
        } => StreamPayload::Output {
            run_id,
            line,
            is_stderr,
        },
        RemoteRunEvent::PermissionRequest {
            run_id,
            request_id,
            tool,
            input,
            cwd,
            once_only,
        } => StreamPayload::PermissionRequest {
            run_id,
            request_id,
            tool,
            input,
            cwd,
            once_only,
            conductor_run_id: None,
        },
        RemoteRunEvent::Done { run_id, status } => StreamPayload::Done { run_id, status },
        RemoteRunEvent::Meta {
            run_id,
            engine,
            model,
            permission_mode,
            model_pin,
            default_engine,
            default_model,
            allowed_tools,
        } => StreamPayload::RunMeta {
            run_id,
            engine,
            model,
            permission_mode,
            model_pin,
            // Accounts are run state (display only) and ride the DB-backed
            // `send_run_meta` push instead.
            claude_account_id: None,
            codex_account_id: None,
            default_engine,
            default_model,
            allowed_tools,
        },
        RemoteRunEvent::PermissionResolved { run_id, request_id } => {
            StreamPayload::PermissionResolved {
                run_id,
                request_id,
                accepted: true,
                reason: Some("resolved_on_host".to_string()),
                remembered: None,
            }
        }
        RemoteRunEvent::Attention {
            run_id,
            key,
            active,
            kind,
            message,
            params,
        } => StreamPayload::RunAttention {
            run_id,
            key,
            active,
            kind: active.then_some(kind).filter(|k| !k.is_empty()),
            message: active.then_some(message).filter(|m| !m.is_empty()),
            params: active.then_some(params),
        },
    }
}

/// How long output lines may sit in the coalescing buffer before being flushed.
/// Short enough to stay imperceptible in a live transcript, long enough that a
/// burst of log lines collapses into one frame instead of dozens.
const OUTPUT_COALESCE_WINDOW: Duration = Duration::from_millis(50);
/// Flush early once this many lines are buffered, so a firehose does not build a
/// single oversized frame.
const OUTPUT_COALESCE_MAX_LINES: usize = 256;

/// Outbound queue depth above which partial-message deltas are skipped. They
/// are the most expendable frames there are (the complete message follows), so
/// they give way long before [`crate::remote::outbound::OUTBOUND_HIGH_WATER`]
/// sheds the real transcript: a link that has fallen this far behind gets the
/// complete messages only, never deltas queued ahead of them.
const DELTA_MAX_DEPTH: usize = 32;

/// How long a permission prompt waits before it goes to the phone. The
/// desktop answers prompts covered by the project's standing allow / deny
/// choices itself, but only after the Host has already put them on the bus:
/// forwarded at once, they flashed on the phone and vanished before anyone
/// could tap. A prompt still open after this is a real question.
const PROMPT_SETTLE: Duration = Duration::from_millis(800);

/// Whether a prompt for `tool` waits [`PROMPT_SETTLE`] first. AskUserQuestion
/// is never auto-answered on the desktop, so it goes out at once.
fn settles_first(tool: &str) -> bool {
    tool != "AskUserQuestion"
}

/// What a running forward loop is allowed to forward.
pub struct ForwardScope {
    /// Runs whose live transcript is streamed; mutated by `open_run`/`close_run`.
    pub subscriptions: crate::remote::RunSubscriptions,
    /// The run the session link was minted for. Always present in
    /// `subscriptions`, and — for a legacy Controller — the only run at all.
    pub initial_run_id: String,
    /// Whether the Controller can see runs beyond `initial_run_id`
    /// ([`FEATURE_MULTI_RUN`]).
    pub multi_run: bool,
    /// Whether the Controller understands [`StreamPayload::OutputBatch`].
    pub batch_output: bool,
    /// Whether the Controller takes partial-message text deltas
    /// ([`crate::remote::protocol::FEATURE_STREAM_DELTAS`]).
    pub stream_deltas: bool,
    /// Live sidecars: which listed runs are actually running.
    pub registry: crate::runs::RunRegistry,
}

/// Forward live run events to the Controller until the room closes.
///
/// Runs until `out` is closed (room gone) or the bus closes.
///
/// **Two tiers of forwarding.** Permission requests, run completion and meta
/// changes are low-volume and worth seeing wherever the user is, so with
/// `multi_run` they are forwarded for EVERY run — that is what lets the phone
/// approve a tool in a run it is not currently watching. The high-volume live
/// transcript (stream events, console output) is forwarded only for runs the
/// Controller has actually opened. A legacy Controller gets neither: both tiers
/// collapse to `initial_run_id`, exactly as before multi-run.
///
/// A `broadcast` lag is tolerated: we skip the missed window, tell the
/// Controller so it can backfill with `request_history` (FR-005/FR-012), and
/// keep going.
///
/// Output lines are coalesced into [`StreamPayload::OutputBatch`] frames when the
/// Controller advertised [`FEATURE_OUTPUT_BATCH`]. Ordering is preserved
/// per run: a run's buffer is flushed before any other event of THAT run is
/// sealed, so a batch is exactly the `Output` frames it stands in for.
///
/// Live stream/output goes out via [`OutboundTx::send_lossy`] — under congestion
/// it is dropped rather than queued forever, because the Controller can backfill
/// with `request_history`. Everything else (permission requests, run status,
/// meta, usage) uses the non-droppable path.
pub async fn forward_loop(
    bus: RemoteBus,
    session: Arc<Session>,
    room_id: String,
    out: OutboundTx,
    seq: Arc<SeqCounter>,
    db: Db,
    scope: ForwardScope,
) {
    let mut rx = bus.subscribe();
    // Lets the drain merge deltas only while some Controller takes them.
    let _delta_interest = scope.stream_deltas.then(|| bus.delta_interest());
    // Runs whose current text block lost a delta (skipped under backpressure):
    // the rest of that block is skipped too, so the Controller never shows text
    // with a hole in it — it keeps the prefix until the complete message lands.
    let mut deltas_broken: HashSet<String> = HashSet::new();
    // Buffered output lines per run, each in emission order.
    let mut buffered: HashMap<String, Vec<OutputLine>> = HashMap::new();
    let mut flush_at: Option<tokio::time::Instant> = None;

    loop {
        let event = tokio::select! {
            r = rx.recv() => Some(r),
            // Only armed while lines are buffered; otherwise this branch parks
            // forever and the loop is a plain `rx.recv()`.
            _ = async {
                match flush_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            } => None,
        };

        let Some(received) = event else {
            // Coalescing window elapsed — drain every run's buffer.
            if flush_all(&mut buffered, &session, &room_id, &out, &seq).is_err() {
                break;
            }
            flush_at = None;
            continue;
        };

        match received {
            Ok(ev) => {
                let run_id = ev.run_id().to_string();

                if let RemoteRunEvent::Delta { event, .. } = &ev {
                    // Checked first: a Controller that didn't opt in costs no
                    // subscriptions lock per delta.
                    if !scope.stream_deltas || !scope.streams(&run_id).await {
                        continue;
                    }
                    // Never overtake this run's buffered console lines.
                    if scope.batch_output
                        && flush_run(&mut buffered, &run_id, &session, &room_id, &out, &seq)
                            .is_err()
                    {
                        break;
                    }
                    match forward_delta(
                        event,
                        &run_id,
                        &mut deltas_broken,
                        &session,
                        &room_id,
                        &out,
                        &seq,
                    ) {
                        Ok(()) => continue,
                        Err(()) => break,
                    }
                }
                let streaming = scope.streams(&run_id).await;
                let is_transcript = matches!(
                    ev,
                    RemoteRunEvent::Event { .. } | RemoteRunEvent::Output { .. }
                );

                // Tier 1: the live transcript, only for runs the user opened.
                if is_transcript && !streaming {
                    continue;
                }
                // Tier 2: signals. Always for a multi-run Controller, otherwise
                // only for the one run it can render.
                if !is_transcript && !scope.signals(&run_id) {
                    continue;
                }

                // Accumulate output lines instead of sealing one frame per line.
                if scope.batch_output {
                    if let RemoteRunEvent::Output {
                        line, is_stderr, ..
                    } = &ev
                    {
                        let lines = buffered.entry(run_id.clone()).or_default();
                        lines.push(OutputLine {
                            line: line.clone(),
                            is_stderr: *is_stderr,
                        });
                        if lines.len() >= OUTPUT_COALESCE_MAX_LINES {
                            if flush_run(&mut buffered, &run_id, &session, &room_id, &out, &seq)
                                .is_err()
                            {
                                break;
                            }
                        } else if flush_at.is_none() {
                            flush_at = Some(tokio::time::Instant::now() + OUTPUT_COALESCE_WINDOW);
                        }
                        continue;
                    }
                    // Another event of THIS run must not overtake its buffered
                    // output — drain that run first so its transcript stays
                    // ordered. Other runs are independent timelines.
                    if flush_run(&mut buffered, &run_id, &session, &room_id, &out, &seq).is_err() {
                        break;
                    }
                }

                // A worker's prompt names its conductor (workers are not in the
                // run list, so the Inbox could not say whose it is otherwise).
                let conductor = match &ev {
                    RemoteRunEvent::PermissionRequest { .. } => {
                        crate::remote::conductor_workers::worker_parent(&db, &run_id).await
                    }
                    _ => None,
                };

                // A prompt the desktop may still auto-answer: send it only if it
                // is still open once that had its chance.
                if let RemoteRunEvent::PermissionRequest {
                    request_id, tool, ..
                } = &ev
                {
                    if settles_first(tool) {
                        let request_id = request_id.clone();
                        let payload = crate::remote::conductor_workers::with_conductor(
                            to_payload(ev),
                            conductor,
                        );
                        let (session, room_id, out, seq) =
                            (session.clone(), room_id.clone(), out.clone(), seq.clone());
                        tokio::spawn(async move {
                            tokio::time::sleep(PROMPT_SETTLE).await;
                            if crate::runs::permission::peek_pending(&run_id, &request_id).is_none()
                            {
                                return;
                            }
                            if let Some(env) = seal_stream(&session, &room_id, &payload, seq.next())
                            {
                                let _ = out.send(env);
                            }
                        });
                        continue;
                    }
                }

                let is_done = matches!(ev, RemoteRunEvent::Done { .. });
                // Live transcript is backfillable; status/permission/meta is not.
                let payload =
                    crate::remote::conductor_workers::with_conductor(to_payload(ev), conductor);
                if let Some(env) = seal_stream(&session, &room_id, &payload, seq.next()) {
                    let sent = if is_transcript {
                        out.send_lossy(env)
                    } else {
                        out.send(env)
                    };
                    if sent.is_err() {
                        break; // room/writer gone
                    }
                }
                if is_done {
                    // Refresh usage badges after a turn (the sidecar has captured
                    // the turn's /usage by now) — only for a run being watched,
                    // since the badges are rendered per open run.
                    if streaming {
                        send_plan_usage(&db, &session, &room_id, &out, &seq, &run_id).await;
                    }
                    // A finished run changes the browse list; refresh it so the
                    // Controller's run list does not show a stale status.
                    send_run_list(
                        &db,
                        &scope.registry,
                        &session,
                        &room_id,
                        &out,
                        &seq,
                        scope.list_filter(),
                    )
                    .await;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                tracing::warn!(event = "remote_forward_lagged", skipped = n);
                // Events were dropped from the bus ring before we read them, so
                // the Controller's transcript now has a silent hole. Tell it, so
                // it can backfill with request_history (FR-005/FR-012) instead of
                // showing a plausible-looking but incomplete turn.
                let payload = StreamPayload::Notice {
                    run_id: None,
                    text: format!("stream_gap:{n}"),
                };
                if let Some(env) = seal_stream(&session, &room_id, &payload, seq.next()) {
                    if out.send(env).is_err() {
                        break;
                    }
                }
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }

    // Best-effort final drain so a clean shutdown does not swallow the tail.
    let _ = flush_all(&mut buffered, &session, &room_id, &out, &seq);
}

/// Send one partial-message delta, or skip it when the link is backed up (see
/// [`DELTA_MAX_DEPTH`]). Once a delta of a block is skipped, the rest of that
/// block is too; the next `content_block_start` that gets through resumes.
/// `Err(())` means the room/writer is gone.
fn forward_delta(
    event: &serde_json::Value,
    run_id: &str,
    broken: &mut HashSet<String>,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
) -> Result<(), ()> {
    let is_start =
        event.pointer("/event/type").and_then(|t| t.as_str()) == Some("content_block_start");
    if !is_start && broken.contains(run_id) {
        return Ok(());
    }
    if out.depth() >= DELTA_MAX_DEPTH {
        broken.insert(run_id.to_string());
        return Ok(());
    }
    let payload = StreamPayload::Stream {
        run_id: run_id.to_string(),
        event: event.clone(),
    };
    let Some(env) = seal_stream(session, room_id, &payload, seq.next()) else {
        return Ok(());
    };
    if out.offer(env)? {
        if is_start {
            broken.remove(run_id);
        }
    } else {
        broken.insert(run_id.to_string());
    }
    Ok(())
}

impl ForwardScope {
    /// Whether the Controller is watching `run_id`'s live transcript.
    async fn streams(&self, run_id: &str) -> bool {
        if !self.multi_run {
            return run_id == self.initial_run_id;
        }
        self.subscriptions.lock().await.contains(run_id)
    }

    /// Whether permission requests / status / meta for `run_id` should be sent.
    fn signals(&self, run_id: &str) -> bool {
        self.multi_run || run_id == self.initial_run_id
    }

    /// `None` for a multi-run Controller (list every run), otherwise the single
    /// run it is allowed to see.
    fn list_filter(&self) -> Option<&str> {
        if self.multi_run {
            None
        } else {
            Some(&self.initial_run_id)
        }
    }
}

/// Seal and send one run's buffered output lines, leaving its buffer empty.
fn flush_run(
    buffered: &mut HashMap<String, Vec<OutputLine>>,
    run_id: &str,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
) -> Result<(), ()> {
    let Some(lines) = buffered.remove(run_id).filter(|l| !l.is_empty()) else {
        return Ok(());
    };
    let payload = StreamPayload::OutputBatch {
        run_id: run_id.to_string(),
        lines,
    };
    match seal_stream(session, room_id, &payload, seq.next()) {
        Some(env) => out.send_lossy(env),
        // A payload that cannot be sealed is dropped, not fatal.
        None => Ok(()),
    }
}

/// Drain every run's buffer. `Err(())` means the room/writer is gone.
fn flush_all(
    buffered: &mut HashMap<String, Vec<OutputLine>>,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
) -> Result<(), ()> {
    let run_ids: Vec<String> = buffered.keys().cloned().collect();
    for run_id in run_ids {
        flush_run(buffered, &run_id, session, room_id, out, seq)?;
    }
    Ok(())
}

/// Cap on how many runs a browse list returns PER PROJECT. Capping per project
/// (not overall) keeps a quiet project from vanishing behind a busy one; beyond
/// this the Controller is scrolling history, which belongs to the desktop.
pub const RUN_LIST_PER_PROJECT_MAX: i64 = 50;

/// Build a run-list snapshot in the desktop History order: pinned first, then
/// last activity (`commands::github::list_runs`). Non-secret metadata only.
///
/// Conductor workers are left out, as on the desktop: they live in their
/// conductor's worker panel, not in History.
///
/// `only_run_id` scopes the list to a single run — used for a legacy Controller
/// that can only render the run its link was minted for. `None` lists every
/// project's runs (capped at [`RUN_LIST_PER_PROJECT_MAX`] each), which is what
/// the run browser needs; the trust boundary is device approval, not per-run
/// share (SRS BR-005 v1.1).
/// The ids of runs with a live sidecar — what the desktop Dashboard lists as
/// running (`list_active_runs`).
pub async fn live_run_ids(registry: &crate::runs::RunRegistry) -> HashSet<String> {
    registry.lock().await.keys().cloned().collect()
}

/// Whether a listed run is running now (the desktop Dashboard's rule): a run in
/// the registry still marked `running` (one finishing this instant is already
/// `done` in the DB), or a conductor between turns whose workers still run.
/// A `fetched` issue / PR run never started, and a `running` row outside the
/// registry is left over: neither has anything to show.
pub(crate) fn run_is_live(
    id: &str,
    status: &str,
    live: &HashSet<String>,
    live_workers: i64,
) -> bool {
    (status == "running" && live.contains(id)) || live_workers > 0
}

/// Live workers per conductor, among `live` (workers are not listed).
async fn live_workers_by_conductor(db: &Db, live: &HashSet<String>) -> HashMap<String, i64> {
    let mut out = HashMap::new();
    if live.is_empty() {
        return out;
    }
    let rows = sqlx::query(
        "SELECT id, conductor_run_id FROM runs WHERE conductor_run_id IS NOT NULL AND status = 'running'",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    for r in rows {
        let id: String = r.get("id");
        if live.contains(&id) {
            *out.entry(r.get::<String, _>("conductor_run_id"))
                .or_insert(0) += 1;
        }
    }
    out
}

/// The run-list columns (`r` = the run), shared by [`build_run_list`] and
/// [`build_live_workers`].
fn run_list_columns() -> String {
    use crate::runs::run_history::REPO_JOIN;
    const ACTIVITY: &str =
        "COALESCE(r.last_activity_at, r.finished_at, r.started_at, r.created_at)";
    format!(
        "SELECT r.id AS id, r.project_id AS project_id, p.name AS project_name,
                r.title AS title, r.type AS run_type, r.ref_number AS ref_number,
                r.status AS status, r.engine AS engine, r.model AS model,
                r.model_pin AS model_pin, r.created_at AS created_at,
                {ACTIVITY} AS updated_at, r.finished_at AS finished_at, r.pinned AS pinned, r.pin_order AS pin_order,
                r.seen_at AS seen_at, r.protected AS protected, r.role AS role,
                r.conductor_run_id AS conductor_run_id,
                (SELECT COUNT(*) FROM runs w WHERE w.conductor_run_id = r.id) AS worker_count,
                wt.branch AS worktree_branch, rp.provider AS repo_provider,
                CASE WHEN rp.provider = 'gitlab' THEN rp.gitlab_project_path
                     WHEN rp.github_owner IS NOT NULL AND rp.github_repo IS NOT NULL
                     THEN rp.github_owner || '/' || rp.github_repo END AS repo_path
         FROM runs r
         JOIN projects p ON p.id = r.project_id
         LEFT JOIN worktrees wt ON wt.path = r.worktree_path
         {REPO_JOIN}"
    )
}

fn run_info_from_row(
    r: &sqlx::sqlite::SqliteRow,
    live: &HashSet<String>,
    live_workers: &HashMap<String, i64>,
) -> RunInfo {
    let id: String = r.get("id");
    let status: String = r.get("status");
    let workers_running = live_workers.get(&id).copied().unwrap_or(0);
    let live = run_is_live(&id, &status, live, workers_running);
    let run_type: String = r.get("run_type");
    let ref_number: Option<i64> = r.get("ref_number");
    let web_url = crate::remote::run_menu::run_web_url(
        &run_type,
        r.get::<Option<String>, _>("repo_provider").as_deref(),
        r.get::<Option<String>, _>("repo_path").as_deref(),
        ref_number,
    );
    RunInfo {
        id,
        project_id: r.get("project_id"),
        project_name: r.get("project_name"),
        title: r.get("title"),
        run_type,
        ref_number,
        status,
        engine: r.get("engine"),
        model: r.get("model"),
        model_pin: r.get("model_pin"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
        finished_at: r.get("finished_at"),
        pinned: r.get::<i64, _>("pinned") != 0,
        pin_order: r.get("pin_order"),
        seen_at: r.get("seen_at"),
        worker_count: r.get("worker_count"),
        workers_running,
        protected: r.get::<i64, _>("protected") != 0,
        worktree_branch: r.get("worktree_branch"),
        live,
        web_url,
        role: r
            .get::<Option<String>, _>("role")
            .filter(|s| !s.is_empty() && s != "normal"),
        conductor_run_id: r.get("conductor_run_id"),
    }
}

pub async fn build_run_list(
    db: &Db,
    only_run_id: Option<&str>,
    live: &HashSet<String>,
) -> Vec<RunInfo> {
    let columns = run_list_columns();
    let rows = match only_run_id {
        Some(run_id) => sqlx::query(&format!("{columns} WHERE r.id = ?"))
            .bind(run_id)
            .fetch_all(db)
            .await,
        None => sqlx::query(&format!(
            "SELECT * FROM (
                 SELECT *, ROW_NUMBER() OVER (
                     PARTITION BY project_id ORDER BY pinned DESC, CASE WHEN pinned != 0 THEN pin_order ELSE 0 END, updated_at DESC
                 ) AS rank_in_project
                 FROM ({columns} WHERE r.conductor_run_id IS NULL)
             )
             WHERE rank_in_project <= ?
             ORDER BY pinned DESC, CASE WHEN pinned != 0 THEN pin_order ELSE 0 END, updated_at DESC"
        ))
        .bind(RUN_LIST_PER_PROJECT_MAX)
        .fetch_all(db)
        .await,
    }
    .unwrap_or_default();
    let live_workers = live_workers_by_conductor(db, live).await;
    rows.iter()
        .map(|r| run_info_from_row(r, live, &live_workers))
        .collect()
}

/// The conductor workers running now (a live sidecar), each with its
/// `conductor_run_id`: what the desktop Dashboard nests under their conductor
/// ([`crate::remote::protocol::FEATURE_RUN_LIST_WORKERS`]). Bounded by the run
/// registry, so it stays small.
pub async fn build_live_workers(db: &Db, live: &HashSet<String>) -> Vec<RunInfo> {
    if live.is_empty() {
        return Vec::new();
    }
    let rows = sqlx::query(&format!(
        "{} WHERE r.conductor_run_id IS NOT NULL AND r.status = 'running' ORDER BY r.created_at, r.id",
        run_list_columns()
    ))
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let none = HashMap::new();
    rows.iter()
        .map(|r| run_info_from_row(r, live, &none))
        .filter(|w| w.live)
        .collect()
}

/// Seal + send a fresh (scoped) run-list snapshot to the Controller.
pub async fn send_run_list(
    db: &Db,
    registry: &crate::runs::RunRegistry,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
    only_run_id: Option<&str>,
) {
    let live = live_run_ids(registry).await;
    let runs = build_run_list(db, only_run_id, &live).await;
    // A Controller scoped to one run has no Dashboard: no workers for it.
    let workers = if only_run_id.is_none() {
        build_live_workers(db, &live).await
    } else {
        Vec::new()
    };
    let payload = StreamPayload::RunList { runs, workers };
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// Seal + send the bound run's engine / model / permission mode / model pin /
/// allowed tools snapshot: the permission mode the desktop composer last
/// pushed, the rest from the run, Settings and the tool-perms bridge.
// The forwarder's per-connection handles (session, room, outbound, seq) plus
// the run, matching the sibling `send_*` helpers.
#[allow(clippy::too_many_arguments)]
pub async fn send_run_meta(
    app: &AppHandle,
    db: &Db,
    store: &crate::remote::RunMetaStore,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
    bound_run_id: &str,
) {
    // Engine, the model the next spawn uses and the pin come from the run row
    // + Settings; the permission mode is the composer selection the store caches.
    let (engine, model, pin) =
        match crate::commands::runs::effective_run_model(db, bound_run_id).await {
            Some((engine, model, pin)) => (Some(engine), model, Some(pin.unwrap_or_default())),
            None => (None, None, None),
        };
    // Settings defaults for the run's engine (feature `pre_start_engine`).
    let (default_engine, default_model) = {
        let de = crate::commands::settings::resolve_default_engine(db).await;
        let key = engine.as_deref().map(|e| {
            if e == "codex" {
                "codex_model"
            } else {
                "claude_model"
            }
        });
        let dm: String = match key {
            Some(k) => sqlx::query_scalar("SELECT value FROM settings WHERE key = ?")
                .bind(k)
                .fetch_optional(db)
                .await
                .ok()
                .flatten()
                .unwrap_or_default(),
            None => String::new(),
        };
        (Some(de), Some(dm))
    };
    // The managed accounts the run last ran on (display only). NULL becomes ""
    // — the global ~/.claude / ~/.codex — which the Controller must be able
    // to tell from "not reported".
    let (claude_account_id, codex_account_id) = {
        let row: Option<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT claude_account_id, codex_account_id FROM runs WHERE id = ?")
                .bind(bound_run_id)
                .fetch_optional(db)
                .await
                .ok()
                .flatten();
        match row {
            Some((c, x)) => (Some(c.unwrap_or_default()), Some(x.unwrap_or_default())),
            None => (None, None),
        }
    };

    // allowed_tools: ask the main window for the project's current tool perms.
    // Best-effort — if the bridge times out or the window is unavailable the
    // field is simply omitted from this frame.
    let allowed_tools = {
        let project_id: Option<String> =
            sqlx::query_scalar("SELECT project_id FROM runs WHERE id = ?")
                .bind(bound_run_id)
                .fetch_optional(db)
                .await
                .ok()
                .flatten();
        match project_id {
            Some(pid) => crate::remote::tool_perms::request(
                app,
                &pid,
                crate::remote::tool_perms::ToolPermOp::Get,
            )
            .await
            .ok()
            .map(|p| p.allow),
            None => None,
        }
    };

    let payload = StreamPayload::RunMeta {
        run_id: bound_run_id.to_string(),
        engine,
        model,
        permission_mode: store.permission_mode(bound_run_id),
        model_pin: pin,
        claude_account_id,
        codex_account_id,
        default_engine,
        default_model,
        allowed_tools,
    };
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// Static slash-command list surfaced to the Controller composer. Kept minimal
/// in v1 (the desktop discovers live commands per engine; the controller uses
/// this baseline until parity is deepened).
pub fn slash_command_list() -> Vec<SlashCommandInfo> {
    ["compact", "clear", "review"]
        .into_iter()
        .map(|name| SlashCommandInfo {
            name: name.to_string(),
            description: None,
        })
        .collect()
}

/// Seal + send the slash-command list to the Controller.
pub async fn send_slash_command_list(
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
) {
    let payload = StreamPayload::SlashCommandList {
        commands: slash_command_list(),
    };
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// Parse the `saved_prompts` setting (a JSON array of `{id, title, body}`).
/// Lenient like the desktop's `parseSavedPrompts`: a malformed value is an empty
/// library, rows without a string body are skipped, and blank rows dropped.
pub fn parse_saved_prompts(raw: &str) -> Vec<SavedPromptInfo> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str(raw) else {
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let body = item.get("body")?.as_str()?.to_string();
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if title.trim().is_empty() && body.trim().is_empty() {
                return None;
            }
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("prompt-{i}"));
            Some(SavedPromptInfo { id, title, body })
        })
        .collect()
}

/// Seal + send the saved prompt library to the Controller.
pub async fn send_saved_prompt_list(
    db: &Db,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
) {
    let raw = crate::remote::get_setting(db, "saved_prompts")
        .await
        .unwrap_or_default();
    let payload = StreamPayload::SavedPromptList {
        prompts: parse_saved_prompts(&raw),
    };
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// Static engine + model options mirroring the desktop's `MODEL_OPTIONS`.
pub fn engine_model_options() -> Vec<EngineOption> {
    let claude = EngineOption {
        id: "claude".to_string(),
        label: "Claude".to_string(),
        default_model: None,
        models: [
            ("fable", "Fable 5 (1M)"),
            ("opus", "Opus (200K)"),
            ("opus[1m]", "Opus (1M)"),
            ("sonnet", "Sonnet (200K)"),
            ("sonnet[1m]", "Sonnet (1M)"),
            ("haiku", "Haiku"),
        ]
        .into_iter()
        .map(|(id, label)| ModelOption {
            id: id.to_string(),
            label: label.to_string(),
        })
        .collect(),
    };
    let codex = EngineOption {
        id: "codex".to_string(),
        label: "Codex".to_string(),
        default_model: None,
        models: [
            ("gpt-5.5", "gpt-5.5"),
            ("gpt-5.4", "gpt-5.4"),
            ("gpt-5.3-codex", "gpt-5.3-codex"),
            ("gpt-5.2-codex", "gpt-5.2-codex"),
            ("gpt-5.1-codex-mini", "gpt-5.1-codex-mini"),
        ]
        .into_iter()
        .map(|(id, label)| ModelOption {
            id: id.to_string(),
            label: label.to_string(),
        })
        .collect(),
    };
    vec![claude, codex]
}

/// Seal + send the engine/model options to the Controller.
///
/// Ships the models DISCOVERED from the account alongside the legacy curated
/// table. The controller merges them with its own curated table using the same
/// rules the desktop composer uses, so a model refreshed on the desktop shows up
/// remotely without a controller redeploy — the curated table alone would leave
/// the two selectors offering different lists.
pub async fn send_engine_model_options(
    db: &Db,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
) {
    let codex = crate::commands::models::active_discovered_models(db).await;
    let to_wire = |m: crate::commands::models::ModelOption| DiscoveredModel {
        value: m.value,
        label: m.label,
        description: m.description,
    };
    // The accounts a run may be switched to, mirroring the desktop run-settings
    // menu. Same ordering as the desktop list (default first, then by label).
    let rows = sqlx::query(
        "SELECT id, label, is_default, email FROM claude_accounts
         ORDER BY is_default DESC, label COLLATE NOCASE ASC",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let claude_accounts = rows
        .iter()
        .map(|r| ClaudeAccountChoice {
            id: r.get("id"),
            label: r.get("label"),
            is_default: r.get::<i64, _>("is_default") != 0,
            email: r.get("email"),
        })
        .collect();

    let payload = StreamPayload::EngineModelOptions {
        engines: engine_model_options(),
        // Claude's list is curated in the shared frontend bundle, so the
        // controller already has it — nothing to discover or ship. The field
        // stays on the wire (empty, hence skipped) for older controllers.
        claude_models: Vec::new(),
        codex_models: codex.into_iter().map(to_wire).collect(),
        claude_accounts,
    };
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// Seal + send the subscription plan-usage badges (Claude + Codex) to the
/// Controller, mirroring the desktop `BudgetBadge`. Best-effort: a provider with
/// no captured snapshot serializes to its `disabled` shape (a quiet, zero row).
/// Reuses `stats::budget_status`, the off-Tauri-path badge builder.
pub async fn send_plan_usage(
    db: &Db,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
    bound_run_id: &str,
) {
    send_plan_usage_frame(db, session, room_id, out, seq, bound_run_id, false).await;
}

/// [`send_plan_usage`], saying whether a fresh probe is still under way
/// (`refreshing`: another frame follows once it is done). Any frame sent while
/// a probe runs (a post-turn push, say) says so too, so the phone's Refresh
/// only ends on the numbers that follow the probe.
pub async fn send_plan_usage_frame(
    db: &Db,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
    bound_run_id: &str,
    refreshing: bool,
) {
    let payload = plan_usage_payload(db, bound_run_id, refreshing).await;
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// The `plan_usage` frame for the run `bound_run_id`: the default account
/// (legacy fields), every managed account, and Codex — each with both windows.
pub(crate) async fn plan_usage_payload(
    db: &Db,
    bound_run_id: &str,
    refreshing: bool,
) -> StreamPayload {
    // Every run's next turn executes on the current default account (Settings),
    // so that is the row that matters right now.
    let _ = bound_run_id;
    let account_id = crate::commands::claude_accounts::default_account_id(db).await;
    let claude_key = crate::commands::stats::claude_plan_usage_key(account_id.as_deref());
    let claude = crate::commands::stats::budget_status(db, &claude_key).await;
    let claude_windows = crate::commands::stats::plan_windows_status(db, &claude_key).await;
    let codex = crate::commands::stats::budget_status(db, "plan_usage_codex").await;
    let codex_windows = crate::commands::stats::plan_windows_status(db, "plan_usage_codex").await;

    // Desktop BudgetBadge parity: one row per managed account, not just the
    // run's own. With several accounts in play the interesting question is
    // usually "which account still has headroom", which a single row cannot
    // answer. Ordered like the desktop list (default first, then by label).
    let rows = sqlx::query(
        "SELECT id, label FROM claude_accounts
         ORDER BY is_default DESC, label COLLATE NOCASE ASC",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let mut claude_accounts = Vec::with_capacity(rows.len());
    for r in &rows {
        let id: String = r.get("id");
        let key = crate::commands::stats::claude_plan_usage_key(Some(&id));
        let budget = crate::commands::stats::budget_status(db, &key).await;
        let windows = crate::commands::stats::plan_windows_status(db, &key).await;
        claude_accounts.push(ClaudeAccountUsage {
            active: account_id.as_deref() == Some(id.as_str()),
            label: r.get("label"),
            id,
            budget: serde_json::to_value(&budget).ok(),
            windows: serde_json::to_value(&windows).ok(),
        });
    }

    let claude_account = claude_accounts
        .iter()
        .find(|a| a.active)
        .map(|a| a.label.clone());

    // Per-account Codex usage (mirrors the claude_accounts pattern).
    let codex_rows = sqlx::query(
        "SELECT id, label FROM codex_accounts
         ORDER BY is_default DESC, label COLLATE NOCASE ASC",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let codex_default_id = crate::commands::codex_accounts::default_account_id(db).await;
    let mut codex_accounts = Vec::with_capacity(codex_rows.len());
    for r in &codex_rows {
        let id: String = r.get("id");
        let key = crate::commands::codex_accounts::codex_plan_usage_key(Some(&id));
        let budget = crate::commands::stats::budget_status(db, &key).await;
        let windows = crate::commands::stats::plan_windows_status(db, &key).await;
        codex_accounts.push(CodexAccountUsage {
            active: codex_default_id.as_deref() == Some(id.as_str()),
            label: r.get("label"),
            id,
            budget: serde_json::to_value(&budget).ok(),
            windows: serde_json::to_value(&windows).ok(),
        });
    }

    StreamPayload::PlanUsage {
        claude: serde_json::to_value(&claude).ok(),
        codex: serde_json::to_value(&codex).ok(),
        claude_account,
        claude_accounts,
        codex_accounts,
        claude_windows: serde_json::to_value(&claude_windows).ok(),
        codex_windows: serde_json::to_value(&codex_windows).ok(),
        refreshing: refreshing || crate::plan_probe::any_inflight(),
    }
}

/// The settings the `appearance` frame mirrors. Saving any of them re-pushes
/// the frame to every Controller ([`crate::remote::live_lists`]). Look
/// preferences only — nothing secret.
pub const APPEARANCE_SETTING_KEYS: &[&str] = &[
    "theme",
    "color_theme",
    "tahoe_tone",
    "tahoe_softness",
    "increase_contrast",
    "appearance_schedule",
    "reduce_transparency",
];

/// The `appearance` frame for the stored settings (key → value). Unset or
/// unknown values fall back to the desktop defaults.
pub fn appearance_payload(stored: &HashMap<String, String>) -> StreamPayload {
    use crate::commands::settings::{
        normalize_color_theme, normalize_contrast_pref, normalize_tahoe_softness,
        normalize_tahoe_tone,
    };
    let get = |key: &str| {
        stored
            .get(key)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .unwrap_or("")
    };
    let theme = match get("theme") {
        "" => "system",
        v => v,
    };
    let schedule = serde_json::from_str::<serde_json::Value>(get("appearance_schedule"))
        .ok()
        .filter(|v| v.is_array());
    let reduce_transparency = match get("reduce_transparency") {
        v @ ("on" | "off") => v,
        _ => "system",
    };
    StreamPayload::Appearance {
        theme: theme.to_string(),
        color_theme: normalize_color_theme(get("color_theme")),
        tone: Some(normalize_tahoe_tone(get("tahoe_tone"))),
        softness: normalize_tahoe_softness(get("tahoe_softness")).parse().ok(),
        contrast: Some(normalize_contrast_pref(get("increase_contrast"))),
        schedule,
        reduce_transparency: Some(reduce_transparency.to_string()),
    }
}

/// The stored values of [`APPEARANCE_SETTING_KEYS`].
async fn stored_appearance(db: &Db) -> HashMap<String, String> {
    let mut stored = HashMap::new();
    for key in APPEARANCE_SETTING_KEYS {
        let value = sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key = ?")
            .bind(key)
            .fetch_optional(db)
            .await
            .ok()
            .flatten();
        if let Some(value) = value {
            stored.insert(key.to_string(), value);
        }
    }
    stored
}

/// Seal + send the desktop's look (light / dark mode, Tahoe tone, softness,
/// contrast, schedule, reduce transparency) so the Controller renders the same.
pub async fn send_appearance(
    db: &Db,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
) {
    let payload = appearance_payload(&stored_appearance(db).await);
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// List files under the bound run's project path (bounded, relative paths). Skips
/// dot-directories (e.g. `.git`, `.devdy`) and caps the result to keep the link
/// light. Used for @mention completion in the controller composer.
pub async fn send_project_file_list(
    db: &Db,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
    bound_run_id: &str,
) {
    let project_path: Option<String> = sqlx::query_scalar(
        "SELECT p.path FROM runs r JOIN projects p ON p.id = r.project_id WHERE r.id = ?",
    )
    .bind(bound_run_id)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();
    let (files, dirs, file_git_status) = match project_path {
        Some(root) => {
            // The walk is blocking I/O; git runs as a child with a deadline.
            let walk_root = root.clone();
            let (files, dirs) =
                tokio::task::spawn_blocking(move || list_project_entries(&walk_root))
                    .await
                    .unwrap_or_default();
            let status = git_status(&root).await;
            (files, dirs, status)
        }
        None => (Vec::new(), Vec::new(), None),
    };
    let payload = StreamPayload::ProjectFileList {
        run_id: bound_run_id.to_string(),
        files,
        dirs,
        file_git_status,
    };
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// Walk `root` breadth-first, returning up to [`PROJECT_FILES_MAX`] relative
/// file paths and up to [`PROJECT_FILES_MAX`] relative directory paths (every
/// directory reached, empty ones too, so the web tree can show and target
/// them). Dot-entries are skipped for both. Best-effort — I/O errors yield
/// fewer/no entries rather than failing.
fn list_project_entries(root: &str) -> (Vec<String>, Vec<String>) {
    let root_path = PathBuf::from(root);
    let mut files: Vec<String> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    let mut queue: std::collections::VecDeque<PathBuf> =
        std::collections::VecDeque::from([root_path.clone()]);
    while let Some(dir) = queue.pop_front() {
        if files.len() >= PROJECT_FILES_MAX {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue; // skip .git / .devdy / dotfiles
            }
            let Ok(ft) = entry.file_type() else { continue };
            let Ok(rel) = path.strip_prefix(&root_path) else {
                continue;
            };
            let rel = rel.to_string_lossy().to_string();
            if ft.is_dir() {
                if dirs.len() < PROJECT_FILES_MAX {
                    dirs.push(rel);
                }
                queue.push_back(path);
            } else if ft.is_file() {
                files.push(rel);
                if files.len() >= PROJECT_FILES_MAX {
                    break;
                }
            }
        }
    }
    (files, dirs)
}

/// How long the file list waits for `git` before it goes out without status.
const GIT_STATUS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// A `git` command for a read-only probe of `root`: no credential helper, no
/// fsmonitor, no prompt, no optional locks. Killed after `timeout` (`None`).
pub(crate) async fn git_probe(
    root: &str,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<String> {
    let child = tokio::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "credential.helper")
        .env("GIT_CONFIG_VALUE_0", "")
        .env("GIT_CONFIG_KEY_1", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_1", "false")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    // On timeout the future (and with it the child) is dropped: killed.
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run `git status --porcelain` in `root` and return a path → status-char map
/// (`M`/`A`/`D`/`R`/`?`), keyed like [`list_project_files`] (relative to
/// `root`, which may sit below the repository top). Best-effort: `None` if git
/// is unavailable, the directory is not a repository, nothing changed, or the
/// two probes together take longer than [`GIT_STATUS_TIMEOUT`].
async fn git_status(root: &str) -> Option<std::collections::HashMap<String, String>> {
    let deadline = tokio::time::Instant::now() + GIT_STATUS_TIMEOUT;
    let left = || deadline.saturating_duration_since(tokio::time::Instant::now());
    let prefix = git_probe(root, &["rev-parse", "--show-prefix"], left()).await?;
    let args = [
        "status",
        "--porcelain",
        "-z",
        "--untracked-files=normal",
        "--",
        ".",
    ];
    let stdout = git_probe(root, &args, left()).await?;
    let map = parse_porcelain_z(&stdout, prefix.trim_end_matches(['\n', '\r']));
    if map.is_empty() {
        None
    } else {
        Some(map)
    }
}

/// Parse `git status --porcelain -z` output. Entries are NUL-separated
/// `XY PATH`; a rename / copy is `XY NEW\0OLD`. Paths come relative to the
/// repository top, so `prefix` (`git rev-parse --show-prefix`, e.g. `app/`) is
/// stripped and anything outside it dropped. Untracked directories keep
/// git's trailing `/`.
fn parse_porcelain_z(stdout: &str, prefix: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let mut entries = stdout.split('\0');
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let mut chars = entry.chars();
        let x = chars.next().unwrap_or(' ');
        let y = chars.next().unwrap_or(' ');
        if x == 'R' || x == 'C' {
            // Skip the old path that follows a rename / copy.
            entries.next();
        }
        let Some(path) = entry[3..].strip_prefix(prefix) else {
            continue;
        };
        if !path.is_empty() {
            map.insert(path.to_string(), status_code(x, y).to_string());
        }
    }
    map
}

/// Collapse the two-character `git status --porcelain` XY code into a single
/// display character: `D`elete > `R`ename > `A`dd > `M`odify > `?` untracked.
fn status_code(x: char, y: char) -> char {
    if x == 'D' || y == 'D' {
        return 'D';
    }
    if x == 'R' || x == 'C' {
        return 'R';
    }
    if x == 'A' {
        return 'A';
    }
    if x == 'M' || y == 'M' {
        return 'M';
    }
    '?'
}

/// Build the project list the Controller can create a new run in (Phase 2).
/// `with_links`: also the card footer the desktop's Projects page shows
/// ([`ProjectLinks`]) — for a Controller that negotiated the data screens.
pub async fn build_project_list(db: &Db, with_links: bool) -> Vec<ProjectInfo> {
    // The desktop sidebar's order, so the phone lists projects the same way.
    // Account columns: the default's label (NULL when it was deleted) and how
    // many of that kind the project enables — labels and counts only.
    let rows = sqlx::query(&format!(
        "SELECT p.id AS id, p.name AS name, p.path AS path,
                p.github_account_id AS gh_id,
                (SELECT label FROM github_accounts WHERE id = p.github_account_id) AS gh_label,
                (SELECT COUNT(*) FROM project_github_accounts WHERE project_id = p.id) AS gh_count,
                p.gitlab_account_id AS gl_id,
                (SELECT label FROM gitlab_accounts WHERE id = p.gitlab_account_id) AS gl_label,
                (SELECT COUNT(*) FROM project_gitlab_accounts WHERE project_id = p.id) AS gl_count,
                p.aws_account_id AS aws_id,
                (SELECT label FROM aws_accounts WHERE id = p.aws_account_id) AS aws_label,
                (SELECT COUNT(*) FROM project_aws_accounts WHERE project_id = p.id) AS aws_count,
                p.azure_account_id AS az_id,
                (SELECT label FROM azure_accounts WHERE id = p.azure_account_id) AS az_label,
                (SELECT COUNT(*) FROM project_azure_accounts WHERE project_id = p.id) AS az_count,
                p.cloudflare_account_id AS cf_id,
                (SELECT label FROM cloudflare_accounts WHERE id = p.cloudflare_account_id) AS cf_label,
                (SELECT COUNT(*) FROM project_cloudflare_accounts WHERE project_id = p.id) AS cf_count
         FROM projects p LEFT JOIN runs r ON r.project_id = p.id
         GROUP BY p.id {}",
        crate::commands::projects::PROJECT_ORDER_BY
    ))
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let mut servers = if with_links {
        project_server_links(db).await
    } else {
        HashMap::new()
    };
    let conflicts = if with_links {
        crate::remote::projects_admin::conflict_counts(db).await
    } else {
        HashMap::new()
    };
    rows.into_iter()
        .map(|r| {
            let id: String = r.get("id");
            let links = with_links.then(|| {
                let count = |col: &str| r.get::<i64, _>(col).max(0) as u32;
                // A default git account shows even when deleted ("unknown");
                // a cloud one only while it exists, as on the desktop.
                let git = |id_col: &str, label_col: &str, count_col: &str| {
                    r.get::<Option<String>, _>(id_col).map(|_| AccountLink {
                        label: r.get(label_col),
                        count: count(count_col),
                    })
                };
                let cloud = |id_col: &str, label_col: &str, count_col: &str| {
                    let id: Option<String> = r.get(id_col);
                    let label: Option<String> = r.get(label_col);
                    id.zip(label).map(|(_, label)| AccountLink {
                        label: Some(label),
                        count: count(count_col),
                    })
                };
                ProjectLinks {
                    github: git("gh_id", "gh_label", "gh_count"),
                    gitlab: git("gl_id", "gl_label", "gl_count"),
                    aws: cloud("aws_id", "aws_label", "aws_count"),
                    azure: cloud("az_id", "az_label", "az_count"),
                    cloudflare: cloud("cf_id", "cf_label", "cf_count"),
                    servers: servers.remove(&id).unwrap_or_default(),
                }
            });
            ProjectInfo {
                conflicts: conflicts.get(&id).copied().unwrap_or(0),
                id,
                name: r.get("name"),
                path: r.get("path"),
                links,
            }
        })
        .collect()
}

/// Every project's mapped servers (label, role, last status — never the host,
/// port, login or key), by role then label like the desktop's
/// `list_project_servers`.
async fn project_server_links(db: &Db) -> HashMap<String, Vec<ServerLink>> {
    let rows = sqlx::query(
        "SELECT ps.project_id AS project_id, s.id AS id, s.label AS label, ps.role AS role, \
         s.status AS status FROM project_servers ps JOIN servers s ON s.id = ps.server_id \
         ORDER BY ps.role, s.label",
    )
    .fetch_all(db)
    .await
    .unwrap_or_default();
    let mut out: HashMap<String, Vec<ServerLink>> = HashMap::new();
    for r in rows {
        out.entry(r.get("project_id"))
            .or_default()
            .push(ServerLink {
                id: r.get("id"),
                label: r.get("label"),
                role: r.get("role"),
                status: r.get("status"),
            });
    }
    out
}

/// Seal + send the project list to the Controller (`with_links`: see
/// [`build_project_list`]).
pub async fn send_project_list(
    db: &Db,
    session: &Session,
    room_id: &str,
    out: &OutboundTx,
    seq: &SeqCounter,
    with_links: bool,
) {
    let projects = build_project_list(db, with_links).await;
    let payload = StreamPayload::ProjectList { projects };
    if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
        let _ = out.send(env);
    }
}

/// The conventional log path for a run inside a project (INT-004).
pub fn run_log_path(project_path: &str, run_id: &str) -> PathBuf {
    PathBuf::from(project_path)
        .join(".devdy")
        .join("runs")
        .join(format!("{run_id}.log"))
}

/// Cut `s` to at most [`REPLAY_MAX_STRING`] bytes (on a char boundary) plus a
/// marker saying how much was dropped. `None` when it already fits.
fn truncate_replay_str(s: &str) -> Option<String> {
    if s.len() <= REPLAY_MAX_STRING {
        return None;
    }
    let mut cut = REPLAY_MAX_STRING;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    Some(format!("{}…[truncated {} bytes]", &s[..cut], s.len() - cut))
}

/// An inline (base64) image block: Claude's `{"type":"image","source":{"data":..}}`
/// or a `data:` URL under `url` / `image_url`.
fn is_inline_image(map: &serde_json::Map<String, serde_json::Value>) -> bool {
    if map.get("type").and_then(|t| t.as_str()) != Some("image") {
        return false;
    }
    let has_data = map
        .get("source")
        .and_then(|s| s.get("data"))
        .is_some_and(|d| d.is_string());
    let data_url = ["url", "image_url"].iter().any(|k| {
        map.get(*k)
            .and_then(|u| u.as_str())
            .is_some_and(|u| u.starts_with("data:"))
    });
    has_data || data_url
}

/// Strip inline images and truncate oversized strings in place. Returns whether
/// anything changed, so untouched lines ship byte-for-byte.
fn slim_value(v: &mut serde_json::Value) -> bool {
    use serde_json::Value;
    match v {
        Value::Object(map) if is_inline_image(map) => {
            *v = serde_json::json!({ "type": "text", "text": REPLAY_IMAGE_PLACEHOLDER });
            true
        }
        Value::Object(map) => map.values_mut().fold(false, |acc, x| slim_value(x) | acc),
        Value::Array(items) => items.iter_mut().fold(false, |acc, x| slim_value(x) | acc),
        Value::String(s) => match truncate_replay_str(s) {
            Some(t) => {
                *s = t;
                true
            }
            None => false,
        },
        _ => false,
    }
}

/// Shrink one log line for the Controller: images (base64 screenshots run to
/// hundreds of KB per line) become a text placeholder and huge strings are cut.
/// Non-JSON lines are only truncated. Desktop views read the log file directly
/// and keep full fidelity; this only shapes what goes over the relay.
fn slim_replay_line(line: &str) -> String {
    let Ok(mut v) = serde_json::from_str::<serde_json::Value>(line) else {
        return truncate_replay_str(line).unwrap_or_else(|| line.to_string());
    };
    if !slim_value(&mut v) {
        return line.to_string();
    }
    serde_json::to_string(&v).unwrap_or_else(|_| line.to_string())
}

/// Slim the log's lines and keep the newest that fit both [`REPLAY_MAX_LINES`]
/// and [`REPLAY_MAX_BYTES`] (the newest line is kept even if it alone is over).
/// Works from the tail so dropped lines are never parsed.
fn select_replay_lines(content: &str) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut bytes = 0usize;
    for raw in content.lines().rev().take(REPLAY_MAX_LINES) {
        let line = slim_replay_line(raw);
        if !kept.is_empty() && bytes + line.len() > REPLAY_MAX_BYTES {
            break;
        }
        bytes += line.len();
        kept.push(line);
    }
    kept.reverse();
    kept
}

/// Split lines into batches of at most [`REPLAY_BATCH`] lines and roughly
/// [`REPLAY_BATCH_BYTES`]; every batch holds at least one line.
fn batch_replay_lines(lines: Vec<String>) -> Vec<Vec<String>> {
    let mut batches: Vec<Vec<String>> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut cur_bytes = 0usize;
    for line in lines {
        if !cur.is_empty()
            && (cur.len() >= REPLAY_BATCH || cur_bytes + line.len() > REPLAY_BATCH_BYTES)
        {
            batches.push(std::mem::take(&mut cur));
            cur_bytes = 0;
        }
        cur_bytes += line.len();
        cur.push(line);
    }
    if !cur.is_empty() {
        batches.push(cur);
    }
    batches
}

/// Send the persisted log for `run_id` back to the Controller in batches
/// (FR-005/AC-07). Returns the number of lines sent. Lines are slimmed for the
/// phone (no inline images, long strings cut) and capped by count and bytes,
/// newest kept. The final batch carries `done = true`; live stream then
/// continues without overlap because the Controller only started receiving
/// live events after it joined.
pub async fn replay_history(
    session: &Session,
    room_id: &str,
    run_id: &str,
    log_path: &std::path::Path,
    out: &OutboundTx,
    seq: &SeqCounter,
) -> usize {
    // Whole-log read + slimming is blocking and the log can be tens of MB: do it
    // on the blocking pool. Sealing / sending stays here, unchanged.
    let path = log_path.to_path_buf();
    let (total, batches) = tokio::task::spawn_blocking(move || {
        // Lossy: a power cut can leave the log ending mid-character.
        let content = crate::durable::read_lossy(&path).unwrap_or_default();
        // BR-006: cap the replay; keep the most recent lines.
        let lines = select_replay_lines(&content);
        (lines.len(), batch_replay_lines(lines))
    })
    .await
    .unwrap_or_default();

    let mut chunks = batches.into_iter().peekable();
    if chunks.peek().is_none() {
        // No history — still signal completion so the Controller stops waiting.
        let payload = StreamPayload::History {
            run_id: run_id.to_string(),
            lines: Vec::new(),
            done: true,
        };
        if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
            let _ = out.send(env);
        }
        return 0;
    }

    while let Some(chunk) = chunks.next() {
        let done = chunks.peek().is_none();
        let payload = StreamPayload::History {
            run_id: run_id.to_string(),
            lines: chunk,
            done,
        };
        if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
            if out.send(env).is_err() {
                break;
            }
        }
    }
    total
}

// ── History paging ([`FEATURE_HISTORY_PAGING`]) ─────────────────────────────
//
// [`FEATURE_HISTORY_PAGING`]: crate::remote::protocol::FEATURE_HISTORY_PAGING

/// Lines in a history page when the Controller does not ask for a number.
const PAGE_DEFAULT_LINES: usize = 300;
/// Slimmed bytes one `tail` / `before` page may carry; the lines nearest its
/// anchor win (the newest line always ships).
const PAGE_MAX_BYTES: usize = 1024 * 1024;
/// Raw log bytes a backward page reads and holds at most (inline images make
/// single lines run to megabytes): it settles for the whole records inside.
/// A record nearest the anchor that alone does not fit is shipped as an
/// [`oversize_record`] placeholder instead.
const PAGE_SCAN_RAW_BYTES: usize = 8 * 1024 * 1024;
/// Backward reads go in chunks of this size.
const PAGE_SCAN_CHUNK: usize = 256 * 1024;
/// An `after` catch-up further behind than this (raw bytes) is answered with a
/// fresh tail instead; [`REPLAY_MAX_LINES`] / [`REPLAY_MAX_BYTES`] bound it
/// after slimming too.
const CATCHUP_MAX_RAW_BYTES: u64 = 16 * 1024 * 1024;
/// How much of the log's head [`history_log_id`] fingerprints.
const LOG_ID_HEAD_BYTES: usize = 4096;

/// One page of a run log, ready to be batched onto the wire.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct HistoryPageData {
    pub mode: &'static str,
    pub lines: Vec<String>,
    pub start: u64,
    pub end: u64,
    pub has_older: bool,
    pub has_newer: bool,
    pub log_id: String,
    pub reset: bool,
    pub preamble: Option<String>,
}

/// A whole, non-blank log record: where it starts and its text.
struct LogRecord {
    start: u64,
    text: String,
}

/// Offset just past the log's last newline. A final record still being
/// written has no newline yet; the live stream delivers it, and a cursor never
/// points into it.
pub(crate) fn complete_len(f: &mut std::fs::File, len: u64) -> std::io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut chunk = vec![0u8; 64 * 1024];
    let mut pos = len;
    while pos > 0 {
        let from = pos.saturating_sub(chunk.len() as u64);
        let n = (pos - from) as usize;
        f.seek(SeekFrom::Start(from))?;
        f.read_exact(&mut chunk[..n])?;
        if let Some(i) = chunk[..n].iter().rposition(|b| *b == b'\n') {
            return Ok(from + i as u64 + 1);
        }
        pos = from;
    }
    Ok(0)
}

/// Whether `at` starts a record: the top of the log or just past a newline.
fn is_record_boundary(f: &mut std::fs::File, at: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    if at == 0 {
        return true;
    }
    let mut b = [0u8; 1];
    f.seek(SeekFrom::Start(at - 1)).is_ok() && f.read_exact(&mut b).is_ok() && b[0] == b'\n'
}

/// Fingerprint of the log's first record (FNV-1a over at most
/// [`LOG_ID_HEAD_BYTES`]). The first record never changes while a log only
/// grows, so a different id means the file was replaced and byte cursors from
/// the old one mean nothing.
pub(crate) fn history_log_id(f: &mut std::fs::File, eof: u64) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    if eof == 0 {
        return Ok(String::new());
    }
    let mut head = vec![0u8; (eof as usize).min(LOG_ID_HEAD_BYTES)];
    f.seek(SeekFrom::Start(0))?;
    f.read_exact(&mut head)?;
    if let Some(i) = head.iter().position(|b| *b == b'\n') {
        head.truncate(i);
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in head {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    Ok(format!("{h:016x}"))
}

/// Split `buf` (starting on a record boundary at `base`, ending just past a
/// newline) into its non-blank records.
fn split_records(buf: &[u8], base: u64) -> Vec<LogRecord> {
    let mut out = Vec::new();
    let mut s = 0usize;
    for (i, b) in buf.iter().enumerate() {
        if *b != b'\n' {
            continue;
        }
        let text = String::from_utf8_lossy(&buf[s..i])
            .trim_end_matches('\r')
            .to_string();
        if !text.trim().is_empty() {
            out.push(LogRecord {
                start: base + s as u64,
                text,
            });
        }
        s = i + 1;
    }
    out
}

/// Where the record holding the byte just before `at` starts: just past the
/// last newline before `at` (0 at the top). Scans backwards in small reads
/// and keeps nothing, so a huge record costs I/O, never memory.
fn record_start_before(f: &mut std::fs::File, at: u64) -> std::io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut chunk = vec![0u8; 64 * 1024];
    let mut pos = at;
    while pos > 0 {
        let from = pos.saturating_sub(chunk.len() as u64);
        let n = (pos - from) as usize;
        f.seek(SeekFrom::Start(from))?;
        f.read_exact(&mut chunk[..n])?;
        if let Some(i) = chunk[..n].iter().rposition(|b| *b == b'\n') {
            return Ok(from + i as u64 + 1);
        }
        pos = from;
    }
    Ok(0)
}

/// Stand-in for a record too large to read for a page: its head plus the
/// usual `…[truncated N bytes]` marker, kept under [`REPLAY_MAX_STRING`] so
/// slimming leaves it alone. Not JSON: the Controller shows it as a plain line.
fn oversize_record(f: &mut std::fs::File, start: u64, end: u64) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let len = end - start;
    let mut head = vec![0u8; (len as usize).min(REPLAY_MAX_STRING - 64)];
    f.seek(SeekFrom::Start(start))?;
    f.read_exact(&mut head)?;
    let head = String::from_utf8_lossy(&head);
    let mut cut = head.len().min(REPLAY_MAX_STRING - 64);
    while !head.is_char_boundary(cut) {
        cut -= 1;
    }
    // Counted in raw bytes of the record (newline excluded).
    let dropped = len.saturating_sub(1).saturating_sub(cut as u64);
    Ok(format!("{}…[truncated {dropped} bytes]", &head[..cut]))
}

/// Read whole records backwards from `before` (a record boundary): at most
/// `limit`, holding at most [`PAGE_SCAN_RAW_BYTES`] raw bytes. Chunks are read
/// newest first and their newlines counted as they come, so a page costs
/// about what it ships. When even the record ending at `before` does not fit,
/// it alone comes back as an [`oversize_record`] placeholder (its true start
/// still anchors the next page). Oldest first.
fn read_records_before(
    f: &mut std::fs::File,
    before: u64,
    limit: usize,
) -> std::io::Result<Vec<LogRecord>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut chunks: std::collections::VecDeque<Vec<u8>> = std::collections::VecDeque::new();
    let mut region_start = before;
    let mut held = 0usize;
    let mut newlines = 0usize;
    while region_start > 0 && held < PAGE_SCAN_RAW_BYTES {
        let want = PAGE_SCAN_CHUNK.min(PAGE_SCAN_RAW_BYTES - held) as u64;
        let from = region_start.saturating_sub(want);
        let mut chunk = vec![0u8; (region_start - from) as usize];
        f.seek(SeekFrom::Start(from))?;
        f.read_exact(&mut chunk)?;
        newlines += chunk.iter().filter(|b| **b == b'\n').count();
        held += chunk.len();
        chunks.push_front(chunk);
        region_start = from;
        // The oldest newline closes a record whose head is still unread.
        let whole = if region_start == 0 {
            newlines
        } else {
            newlines.saturating_sub(1)
        };
        if whole >= limit {
            break;
        }
    }
    let mut buf: Vec<u8> = Vec::with_capacity(held);
    for c in chunks {
        buf.extend_from_slice(&c);
    }
    if region_start > 0 {
        // Only the newline ending the record at `before` was read: that
        // record is bigger than the cap — unless the read stopped exactly on
        // its start.
        let only_last =
            buf.iter().rposition(|b| *b == b'\n') == buf.iter().position(|b| *b == b'\n');
        if only_last && !is_record_boundary(f, region_start) {
            let start = record_start_before(f, region_start)?;
            let text = oversize_record(f, start, before)?;
            return Ok(vec![LogRecord { start, text }]);
        }
        if !is_record_boundary(f, region_start) {
            // Drop the partial head record.
            let cut = buf
                .iter()
                .position(|b| *b == b'\n')
                .map_or(buf.len(), |i| i + 1);
            buf.drain(..cut);
            region_start += cut as u64;
        }
    }
    let mut recs = split_records(&buf, region_start);
    let extra = recs.len().saturating_sub(limit);
    recs.drain(..extra);
    Ok(recs)
}

/// Slim `recs` (oldest first) and keep the newest that fit [`PAGE_MAX_BYTES`].
/// Returns the kept lines and where the oldest kept one starts.
fn slim_page_from_end(recs: Vec<LogRecord>, fallback_start: u64) -> (Vec<String>, u64) {
    let mut kept: Vec<String> = Vec::new();
    let mut start = fallback_start;
    let mut bytes = 0usize;
    for rec in recs.into_iter().rev() {
        let line = slim_replay_line(&rec.text);
        if !kept.is_empty() && bytes + line.len() > PAGE_MAX_BYTES {
            break;
        }
        bytes += line.len();
        start = rec.start;
        kept.push(line);
    }
    kept.reverse();
    (kept, start)
}

/// A `tail` / `before` page ending at `before`.
fn backward_page(
    f: &mut std::fs::File,
    path: &std::path::Path,
    mode: &'static str,
    before: u64,
    limit: usize,
    log_id: String,
) -> std::io::Result<HistoryPageData> {
    let recs = read_records_before(f, before, limit)?;
    // Nothing but blank lines above `before`: nothing older worth paging to.
    let (lines, start) = slim_page_from_end(recs, 0);
    // The parser needs `system.init` for the model id; a tail past it ships it
    // separately. An older page has had one already.
    let preamble = if mode == "tail" && start > 0 {
        crate::commands::runs::read_preamble(path).map(|l| slim_replay_line(&l))
    } else {
        None
    };
    Ok(HistoryPageData {
        mode,
        lines,
        start,
        end: before,
        has_older: start > 0,
        has_newer: false,
        log_id,
        reset: false,
        preamble,
    })
}

/// Where the record starting at `start` ends (just past its newline, or
/// `stop`). Reads forward in small chunks and keeps nothing.
fn record_end_after(f: &mut std::fs::File, start: u64, stop: u64) -> std::io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut chunk = vec![0u8; 64 * 1024];
    let mut pos = start;
    while pos < stop {
        let n = ((stop - pos) as usize).min(chunk.len());
        f.seek(SeekFrom::Start(pos))?;
        f.read_exact(&mut chunk[..n])?;
        if let Some(i) = chunk[..n].iter().position(|b| *b == b'\n') {
            return Ok(pos + i as u64 + 1);
        }
        pos += n as u64;
    }
    Ok(stop)
}

/// Read whole records forward from `from` (a record boundary), never past
/// `stop` (one too): at most `limit` non-blank ones, holding at most
/// [`PAGE_SCAN_RAW_BYTES`] raw bytes. When even the first record does not fit,
/// it alone comes back as an [`oversize_record`] placeholder. Returns the
/// records and where the read ended (just past the last one).
fn read_records_after(
    f: &mut std::fs::File,
    from: u64,
    stop: u64,
    limit: usize,
) -> std::io::Result<(Vec<LogRecord>, Vec<u64>, u64)> {
    use std::io::{BufRead, Read, Seek, SeekFrom};
    f.seek(SeekFrom::Start(from))?;
    let mut reader =
        std::io::BufReader::with_capacity(PAGE_SCAN_CHUNK, &mut *f).take(stop.saturating_sub(from));
    let mut recs: Vec<LogRecord> = Vec::new();
    // Where each kept record ends (so the page can stop after any of them).
    let mut ends: Vec<u64> = Vec::new();
    let mut pos = from;
    let mut held = 0usize;
    let mut buf: Vec<u8> = Vec::new();
    while pos < stop && recs.len() < limit {
        buf.clear();
        let room = PAGE_SCAN_RAW_BYTES.saturating_sub(held);
        let n = (&mut reader)
            .take(room as u64 + 1)
            .read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        if buf.last() != Some(&b'\n') {
            // Over the raw cap (or a record cut by `stop`): a first record is
            // shipped as a placeholder, a later one waits for the next page.
            if !recs.is_empty() || pos + n as u64 >= stop {
                break;
            }
            drop(reader);
            let end = record_end_after(f, pos, stop)?;
            let text = oversize_record(f, pos, end)?;
            return Ok((vec![LogRecord { start: pos, text }], vec![end], end));
        }
        held += n;
        let start = pos;
        pos += n as u64;
        let text = String::from_utf8_lossy(&buf[..n - 1])
            .trim_end_matches('\r')
            .to_string();
        if text.trim().is_empty() {
            // Blank: skipped, but the read moves past it.
            if let Some(last) = ends.last_mut() {
                *last = pos;
            }
            continue;
        }
        recs.push(LogRecord { start, text });
        ends.push(pos);
    }
    let end = ends.last().copied().unwrap_or(pos);
    Ok((recs, ends, end))
}

/// A `from` page: records from `from` toward the end of the log, stopping at
/// `stop` (the Controller's `until`, else the log's end), slimmed and kept
/// under [`PAGE_MAX_BYTES`] (the first record always ships).
fn forward_page(
    f: &mut std::fs::File,
    from: u64,
    stop: u64,
    eof: u64,
    limit: usize,
    log_id: String,
) -> std::io::Result<HistoryPageData> {
    let (recs, ends, read_end) = read_records_after(f, from, stop, limit)?;
    let mut lines: Vec<String> = Vec::with_capacity(recs.len());
    let mut bytes = 0usize;
    let mut end = if recs.is_empty() { read_end } else { from };
    for (rec, rec_end) in recs.into_iter().zip(ends) {
        let line = slim_replay_line(&rec.text);
        if !lines.is_empty() && bytes + line.len() > PAGE_MAX_BYTES {
            break;
        }
        bytes += line.len();
        lines.push(line);
        end = rec_end;
    }
    Ok(HistoryPageData {
        mode: "from",
        lines,
        start: from,
        end,
        has_older: from > 0,
        has_newer: end < eof,
        log_id,
        reset: false,
        preamble: None,
    })
}

/// Read the page of `path` that `q` asks for. Cursors that no longer fit the
/// log (rewritten, not on a record boundary, past its end, or an `after` too
/// far behind) are answered with a fresh tail flagged `reset`. Lines are
/// slimmed exactly like the full replay.
pub(crate) fn read_history_page(
    path: &std::path::Path,
    q: &crate::remote::protocol::HistoryCursor,
) -> std::io::Result<HistoryPageData> {
    use std::io::{Read, Seek, SeekFrom};
    let limit = q
        .limit
        .map_or(PAGE_DEFAULT_LINES, |l| l as usize)
        .clamp(1, REPLAY_MAX_LINES);
    let wants_cursor = q.after.is_some() || q.before.is_some() || q.from.is_some();
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        // No log (yet): an empty tail, which also clears a stale cache.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HistoryPageData {
                mode: "tail",
                reset: wants_cursor,
                ..Default::default()
            });
        }
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    let eof = complete_len(&mut f, len)?;
    let log_id = history_log_id(&mut f, eof)?;
    let same_log = q.log_id.as_deref().is_none_or(|id| id == log_id);
    let fits = |f: &mut std::fs::File, at: u64| same_log && at <= eof && is_record_boundary(f, at);

    if let Some(from) = q.from {
        if fits(&mut f, from) {
            // `until` past the end (or before `from`) just means the end.
            let stop = q.until.filter(|u| *u >= from && *u <= eof).unwrap_or(eof);
            return forward_page(&mut f, from, stop, eof, limit, log_id);
        }
        let mut page = backward_page(&mut f, path, "tail", eof, limit, log_id)?;
        page.reset = true;
        return Ok(page);
    }
    if let Some(after) = q.after {
        if fits(&mut f, after) && eof - after <= CATCHUP_MAX_RAW_BYTES {
            let mut buf = vec![0u8; (eof - after) as usize];
            f.seek(SeekFrom::Start(after))?;
            f.read_exact(&mut buf)?;
            let lines: Vec<String> = split_records(&buf, after)
                .iter()
                .map(|r| slim_replay_line(&r.text))
                .collect();
            let bytes: usize = lines.iter().map(String::len).sum();
            if lines.len() <= REPLAY_MAX_LINES && bytes <= REPLAY_MAX_BYTES {
                return Ok(HistoryPageData {
                    mode: "after",
                    lines,
                    start: after,
                    end: eof,
                    has_older: after > 0,
                    has_newer: false,
                    log_id,
                    reset: false,
                    preamble: None,
                });
            }
        }
        let mut page = backward_page(&mut f, path, "tail", eof, limit, log_id)?;
        page.reset = true;
        return Ok(page);
    }
    if let Some(before) = q.before {
        if fits(&mut f, before) {
            return backward_page(&mut f, path, "before", before, limit, log_id);
        }
        let mut page = backward_page(&mut f, path, "tail", eof, limit, log_id)?;
        page.reset = true;
        return Ok(page);
    }
    backward_page(&mut f, path, "tail", eof, limit, log_id)
}

/// Answer a paged history request: read the page off the async workers, then
/// send it in [`batch_replay_lines`] batches of
/// [`StreamPayload::HistoryPage`], the last flagged `done` (an empty page is
/// one `done` frame). Returns the number of lines sent.
pub async fn replay_history_page(
    session: &Session,
    room_id: &str,
    run_id: &str,
    log_path: &std::path::Path,
    query: crate::remote::protocol::HistoryCursor,
    out: &OutboundTx,
    seq: &SeqCounter,
) -> usize {
    let path = log_path.to_path_buf();
    let page = tokio::task::spawn_blocking(move || read_history_page(&path, &query))
        .await
        .ok()
        .and_then(|r| {
            r.map_err(|e| tracing::debug!(event = "remote_history_page_failed", error = %e))
                .ok()
        })
        .unwrap_or(HistoryPageData {
            mode: "tail",
            ..Default::default()
        });
    let HistoryPageData {
        mode,
        lines,
        start,
        end,
        has_older,
        has_newer,
        log_id,
        reset,
        preamble,
    } = page;
    let total = lines.len();
    let mut batches = batch_replay_lines(lines);
    if batches.is_empty() {
        batches.push(Vec::new());
    }
    let count = batches.len();
    for (i, chunk) in batches.into_iter().enumerate() {
        let payload = StreamPayload::HistoryPage {
            run_id: run_id.to_string(),
            lines: chunk,
            done: i + 1 == count,
            mode: mode.to_string(),
            start,
            end,
            has_older,
            has_newer,
            log_id: log_id.clone(),
            reset,
            // Only the first frame needs it.
            preamble: if i == 0 { preamble.clone() } else { None },
        };
        if let Some(env) = seal_stream(session, room_id, &payload, seq.next()) {
            if out.send(env).is_err() {
                break;
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    #[test]
    fn porcelain_z_maps_paths_relative_to_the_project() {
        let out =
            " M app/src/a.ts\0A  app/b.ts\0R  app/new.ts\0app/old.ts\0?? app/tmp/\0 D other/c.ts\0";
        let map = super::parse_porcelain_z(out, "app/");
        let mut got: Vec<_> = map.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("b.ts", "A"),
                ("new.ts", "R"),
                ("src/a.ts", "M"),
                ("tmp/", "?")
            ]
        );
        // At the repository top nothing is stripped.
        assert_eq!(
            super::parse_porcelain_z(" D other/c.ts\0", "")
                .get("other/c.ts")
                .map(String::as_str),
            Some("D")
        );
    }

    /// The exact `project_file_list` frame the web parses; the same JSON is
    /// pinned in `src/lib/__tests__/remoteWireContracts.test.mjs`.
    #[test]
    fn project_file_list_wire_shape() {
        use crate::remote::protocol::StreamPayload;
        let payload = StreamPayload::ProjectFileList {
            run_id: "r1".into(),
            files: vec!["src/a.ts".into(), "README.md".into()],
            dirs: vec!["src".into(), "empty".into()],
            file_git_status: Some(
                [("src/a.ts".to_string(), "M".to_string())]
                    .into_iter()
                    .collect(),
            ),
        };
        assert_eq!(
            serde_json::to_value(&payload).unwrap(),
            serde_json::json!({
                "kind": "project_file_list",
                "run_id": "r1",
                "files": ["src/a.ts", "README.md"],
                "dirs": ["src", "empty"],
                "file_git_status": { "src/a.ts": "M" }
            })
        );
        // A clean tree (or an older Host) leaves the map out entirely.
        let clean = StreamPayload::ProjectFileList {
            run_id: "r1".into(),
            files: vec![],
            dirs: vec![],
            file_git_status: None,
        };
        assert!(serde_json::to_value(&clean)
            .unwrap()
            .get("file_git_status")
            .is_none());
    }

    #[test]
    fn project_walk_lists_dirs_including_empty_ones() {
        let base = std::env::temp_dir().join(format!("devdy-walk-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("src/deep")).unwrap();
        std::fs::create_dir_all(base.join("empty")).unwrap();
        std::fs::create_dir_all(base.join(".git/objects")).unwrap();
        std::fs::write(base.join("src/deep/a.rs"), "").unwrap();
        std::fs::write(base.join("README.md"), "").unwrap();
        let (mut files, mut dirs) = super::list_project_entries(base.to_str().unwrap());
        files.sort();
        dirs.sort();
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(
            files,
            vec!["README.md".to_string(), "src/deep/a.rs".to_string()]
        );
        assert_eq!(
            dirs,
            vec![
                "empty".to_string(),
                "src".to_string(),
                "src/deep".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn git_probe_gives_up_at_the_deadline() {
        let dir = std::env::temp_dir();
        let started = std::time::Instant::now();
        // `git --version` answers at once; a zero deadline still gives up.
        assert_eq!(
            super::git_probe(
                dir.to_str().unwrap(),
                &["--version"],
                std::time::Duration::ZERO
            )
            .await,
            None
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(super::git_probe(
            dir.to_str().unwrap(),
            &["--version"],
            std::time::Duration::from_secs(5)
        )
        .await
        .is_some());
    }

    #[test]
    fn only_questions_skip_the_settle_wait() {
        assert!(!super::settles_first("AskUserQuestion"));
        assert!(super::settles_first("Bash"));
        assert!(super::settles_first("mcp__devdy__notes_create"));
    }

    #[test]
    fn saved_prompts_parse_leniently() {
        assert!(super::parse_saved_prompts("").is_empty());
        assert!(super::parse_saved_prompts("{\"a\":1}").is_empty());
        let got = super::parse_saved_prompts(
            r#"[{"id":"a","title":"Review","body":"Look at it"},
                {"title":"no body"},
                {"id":"","title":"","body":"untitled"},
                {"id":"b","title":" ","body":"  "}]"#,
        );
        let ids: Vec<&str> = got.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["a", "prompt-2"]);
        assert_eq!(got[1].body, "untitled");
    }

    use super::*;
    use remote_e2e::Keypair;
    use std::io::Write;

    fn stored(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn appearance_frame_carries_the_eye_comfort_settings() {
        let payload = appearance_payload(&stored(&[
            ("theme", "schedule"),
            ("color_theme", "nord"),
            ("tahoe_tone", "paper"),
            ("tahoe_softness", "-2"),
            ("increase_contrast", "on"),
            (
                "appearance_schedule",
                r#"[{"start":"08:00","mode":"light","tone":"cool","softness":1}]"#,
            ),
            ("reduce_transparency", "off"),
            ("github_token_ref", "not-mirrored"),
        ]));
        let v = serde_json::to_value(&payload).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "kind": "appearance",
                "theme": "schedule",
                "color_theme": "tahoe",
                "tone": "paper",
                "softness": -2,
                "contrast": "on",
                "schedule": [{"start":"08:00","mode":"light","tone":"cool","softness":1}],
                "reduce_transparency": "off",
            })
        );
    }

    #[test]
    fn appearance_frame_defaults_unset_and_unknown_values() {
        let payload = appearance_payload(&stored(&[
            ("theme", "  "),
            ("tahoe_tone", "warm"),
            ("tahoe_softness", "7"),
            ("increase_contrast", "maybe"),
            ("appearance_schedule", "{not json"),
            ("reduce_transparency", "sometimes"),
        ]));
        let v = serde_json::to_value(&payload).unwrap();
        assert_eq!(v["theme"], "system");
        assert_eq!(v["tone"], "neutral");
        assert_eq!(v["softness"], 0);
        assert_eq!(v["contrast"], "system");
        assert_eq!(v["reduce_transparency"], "system");
        // No usable schedule: the field is left out, the Controller uses its default.
        assert!(v.get("schedule").is_none());

        let empty = serde_json::to_value(appearance_payload(&HashMap::new())).unwrap();
        assert_eq!(empty["theme"], "system");
        assert!(empty.get("schedule").is_none());
        let object =
            appearance_payload(&stored(&[("appearance_schedule", r#"{"start":"08:00"}"#)]));
        assert!(serde_json::to_value(object)
            .unwrap()
            .get("schedule")
            .is_none());
    }

    #[test]
    fn appearance_frame_stays_readable_by_old_and_new_ends() {
        // What an older Host sends still parses (the new fields are optional)…
        let old: StreamPayload =
            serde_json::from_str(r#"{"kind":"appearance","theme":"dark","color_theme":"tahoe"}"#)
                .unwrap();
        match old {
            StreamPayload::Appearance {
                theme,
                tone,
                schedule,
                ..
            } => {
                assert_eq!(theme, "dark");
                assert!(tone.is_none() && schedule.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
        // …and the new frame keeps the two fields an older Controller requires.
        let v = serde_json::to_value(appearance_payload(&HashMap::new())).unwrap();
        assert!(v["theme"].is_string() && v["color_theme"].is_string());
    }

    #[test]
    fn appearance_keys_are_the_ones_the_frame_reads() {
        for key in [
            "theme",
            "tahoe_tone",
            "tahoe_softness",
            "increase_contrast",
            "appearance_schedule",
            "reduce_transparency",
        ] {
            assert!(APPEARANCE_SETTING_KEYS.contains(&key), "{key}");
        }
        // The desktop rewrites its window colors on every apply: not a look change.
        assert!(!APPEARANCE_SETTING_KEYS.contains(&"tahoe_bg_light"));
    }

    #[tokio::test]
    async fn appearance_reads_the_stored_settings() {
        let db = list_db().await;
        crate::commands::settings::set_setting(&db, "tahoe_tone", "cool")
            .await
            .unwrap();
        crate::commands::settings::set_setting(&db, "theme", "dark")
            .await
            .unwrap();
        let v = serde_json::to_value(appearance_payload(&stored_appearance(&db).await)).unwrap();
        assert_eq!(v["tone"], "cool");
        assert_eq!(v["theme"], "dark");
    }

    fn test_session() -> Session {
        // Two ephemeral keypairs + a shared psk → a real session key. Both ends
        // derive the same key; here we just need any valid Session to seal with.
        let a = Keypair::generate();
        let b = Keypair::generate();
        // psk must be >= 16 bytes (BLAKE2b keyed key minimum).
        Session::new(b"unit-test-psk-0123456789", &a, &b.public).unwrap()
    }

    fn scope(multi_run: bool, subscribed: &[&str]) -> ForwardScope {
        ForwardScope {
            subscriptions: Arc::new(tokio::sync::Mutex::new(
                subscribed.iter().map(|s| s.to_string()).collect(),
            )),
            initial_run_id: "r_linked".to_string(),
            multi_run,
            batch_output: false,
            stream_deltas: false,
            registry: crate::runs::new_registry(),
        }
    }

    async fn list_db() -> Db {
        let db = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&db).await.unwrap();
        db
    }

    async fn add_project(db: &Db, id: &str, name: &str, position: i64) {
        sqlx::query("INSERT INTO projects (id, name, path, created_at, position) VALUES (?, ?, ?, '2026-01-01', ?)")
            .bind(id)
            .bind(name)
            .bind(format!("/tmp/{id}"))
            .bind(position)
            .execute(db)
            .await
            .unwrap();
    }

    async fn add_run(
        db: &Db,
        id: &str,
        project: &str,
        activity: &str,
        pinned: bool,
        conductor: Option<&str>,
    ) {
        sqlx::query(
            "INSERT INTO runs (id, project_id, type, created_at, last_activity_at, pinned, conductor_run_id)
             VALUES (?, ?, 'session', '2026-01-01', ?, ?, ?)",
        )
        .bind(id)
        .bind(project)
        .bind(activity)
        .bind(pinned as i64)
        .bind(conductor)
        .execute(db)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn pinned_runs_keep_their_manual_order() {
        use crate::commands::runs::{reorder_pinned_runs_db, set_run_pinned_db};
        let db = list_db().await;
        add_project(&db, "p", "proj", 0).await;
        add_run(&db, "a", "p", "2026-01-01", false, None).await;
        add_run(&db, "b", "p", "2026-01-02", false, None).await;
        add_run(&db, "c", "p", "2026-01-03", false, None).await;
        add_run(&db, "d", "p", "2026-01-04", false, None).await;
        // New pins join the end of the group, whatever their activity.
        for id in ["a", "c", "b"] {
            assert_eq!(set_run_pinned_db(&db, id, true).await.unwrap(), 1);
        }
        let ids = |runs: Vec<RunInfo>| runs.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(
            ids(build_run_list(&db, None, &HashSet::new()).await),
            ["a", "c", "b", "d"]
        );

        // Activity on a pinned run does not move it.
        sqlx::query("UPDATE runs SET last_activity_at = '2026-09-09' WHERE id = 'b'")
            .execute(&db)
            .await
            .unwrap();
        // Re-pinning keeps the place.
        set_run_pinned_db(&db, "a", true).await.unwrap();
        assert_eq!(
            ids(build_run_list(&db, None, &HashSet::new()).await),
            ["a", "c", "b", "d"]
        );

        // Drag: b to the top, unpinned d dropped in the middle gets pinned;
        // c (left out) keeps its pin after the listed ones.
        reorder_pinned_runs_db(&db, "p", &["b".into(), "d".into(), "a".into()])
            .await
            .unwrap();
        let runs = build_run_list(&db, None, &HashSet::new()).await;
        assert_eq!(
            runs.iter().map(|r| r.pin_order).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        assert_eq!(ids(runs), ["b", "d", "a", "c"]);

        // Unpin drops back into the activity order.
        set_run_pinned_db(&db, "d", false).await.unwrap();
        let runs = build_run_list(&db, None, &HashSet::new()).await;
        assert!(!runs.iter().find(|r| r.id == "d").unwrap().pinned);
        assert_eq!(ids(runs), ["b", "a", "c", "d"]);
        assert_eq!(set_run_pinned_db(&db, "missing", true).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn run_list_follows_the_desktop_history_order() {
        let db = list_db().await;
        add_project(&db, "p", "proj", 0).await;
        add_run(&db, "old_pinned", "p", "2026-01-02", true, None).await;
        add_run(&db, "newest", "p", "2026-03-01", false, None).await;
        add_run(&db, "older", "p", "2026-02-01", false, None).await;
        // A conductor worker lives in its conductor's panel, not in History.
        add_run(&db, "worker", "p", "2026-04-01", false, Some("newest")).await;

        let runs = build_run_list(&db, None, &HashSet::new()).await;
        let ids: Vec<&str> = runs.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["old_pinned", "newest", "older"]);
        assert!(runs[0].pinned);
        assert!(!runs[1].pinned);
        // ...but its conductor carries the count.
        assert_eq!(runs[1].worker_count, 1);
        assert_eq!(runs[0].worker_count, 0);
    }

    #[tokio::test]
    async fn run_list_carries_the_issue_or_pr_link() {
        let db = list_db().await;
        add_project(&db, "p", "proj", 0).await;
        sqlx::query(
            "INSERT INTO repos (id, project_id, name, path, github_owner, github_repo, created_at, provider)
             VALUES ('repo', 'p', 'r', '/tmp/r', 'o', 'r', '2026-01-01', 'github')",
        )
        .execute(&db)
        .await
        .unwrap();
        add_run(&db, "pr", "p", "2026-02-01", false, None).await;
        add_run(&db, "plain", "p", "2026-01-02", false, None).await;
        sqlx::query(
            "UPDATE runs SET type = 'review_pr', ref_number = 12, repo_id = 'repo' WHERE id = 'pr'",
        )
        .execute(&db)
        .await
        .unwrap();
        let runs = build_run_list(&db, None, &HashSet::new()).await;
        let url = |id: &str| runs.iter().find(|r| r.id == id).unwrap().web_url.clone();
        assert_eq!(url("pr").as_deref(), Some("https://github.com/o/r/pull/12"));
        assert_eq!(url("plain"), None, "a session has no issue / PR page");
    }

    async fn set_status(db: &Db, id: &str, status: &str) {
        sqlx::query("UPDATE runs SET status = ? WHERE id = ?")
            .bind(status)
            .bind(id)
            .execute(db)
            .await
            .unwrap();
    }

    #[test]
    fn liveness_follows_the_registry_not_the_db_status() {
        let live: HashSet<String> = ["on".to_string(), "finishing".to_string()].into();
        assert!(run_is_live("on", "running", &live, 0));
        // A `running` row nothing drives (left over), and a fetched issue / PR
        // run that never started: not running, whatever the status says.
        assert!(!run_is_live("stale", "running", &live, 0));
        assert!(!run_is_live("prep", "fetched", &live, 0));
        // Its turn just ended: the DB already says done.
        assert!(!run_is_live("finishing", "done", &live, 0));
        // A conductor between turns while a worker runs.
        assert!(run_is_live("cond", "done", &live, 1));
    }

    #[tokio::test]
    async fn run_list_marks_only_registry_runs_live() {
        let db = list_db().await;
        add_project(&db, "p", "proj", 0).await;
        for (id, status) in [
            ("on", "running"),
            ("stale", "running"),
            ("prep", "fetched"),
            ("cond", "done"),
            ("fin", "done"),
        ] {
            add_run(&db, id, "p", "2026-01-01", false, None).await;
            set_status(&db, id, status).await;
        }
        // Two workers marked running; only one has a live sidecar.
        add_run(&db, "w_live", "p", "2026-01-01", false, Some("cond")).await;
        add_run(&db, "w_stale", "p", "2026-01-01", false, Some("cond")).await;
        set_status(&db, "w_live", "running").await;
        set_status(&db, "w_stale", "running").await;

        let live: HashSet<String> = ["on".to_string(), "w_live".to_string()].into();
        let runs = build_run_list(&db, None, &live).await;
        let by_id: HashMap<&str, &RunInfo> = runs.iter().map(|r| (r.id.as_str(), r)).collect();
        assert!(by_id["on"].live);
        assert!(!by_id["stale"].live);
        assert!(!by_id["prep"].live);
        assert!(!by_id["fin"].live);
        assert!(by_id["cond"].live);
        assert_eq!(by_id["cond"].worker_count, 2);
        assert_eq!(by_id["cond"].workers_running, 1);
        // Nothing live at all (e.g. right after a restart).
        let none = build_run_list(&db, None, &HashSet::new()).await;
        assert!(none.iter().all(|r| !r.live && r.workers_running == 0));
    }

    #[tokio::test]
    async fn live_workers_carry_their_conductor() {
        let db = list_db().await;
        add_project(&db, "p", "proj", 0).await;
        add_run(&db, "cond", "p", "2026-01-01", false, None).await;
        set_status(&db, "cond", "done").await;
        sqlx::query("UPDATE runs SET role = 'conductor' WHERE id = 'cond'")
            .execute(&db)
            .await
            .unwrap();
        for id in ["w_live", "w_stale", "w_done"] {
            add_run(&db, id, "p", "2026-01-01", false, Some("cond")).await;
            sqlx::query("UPDATE runs SET role = 'worker' WHERE id = ?")
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        set_status(&db, "w_live", "running").await;
        set_status(&db, "w_stale", "running").await;
        set_status(&db, "w_done", "done").await;

        let live: HashSet<String> = ["w_live".to_string(), "w_done".to_string()].into();
        let workers = build_live_workers(&db, &live).await;
        // Only a running worker with a live sidecar; a left-over `running` row
        // and a finished one are not on the Dashboard.
        assert_eq!(
            workers.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
            ["w_live"]
        );
        assert_eq!(workers[0].conductor_run_id.as_deref(), Some("cond"));
        assert_eq!(workers[0].role.as_deref(), Some("worker"));
        assert!(workers[0].live);
        assert!(build_live_workers(&db, &HashSet::new()).await.is_empty());

        // The conductor row says what it is; workers stay out of `runs`.
        let runs = build_run_list(&db, None, &live).await;
        assert_eq!(
            runs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["cond"]
        );
        assert_eq!(runs[0].role.as_deref(), Some("conductor"));
        assert_eq!(runs[0].conductor_run_id, None);

        let v = serde_json::to_value(StreamPayload::RunList { runs, workers }).unwrap();
        assert_eq!(v["workers"][0]["conductor_run_id"], "cond");
        let v = serde_json::to_value(StreamPayload::RunList {
            runs: vec![],
            workers: vec![],
        })
        .unwrap();
        assert!(
            v.get("workers").is_none(),
            "no workers: the frame an older Host sends"
        );
    }

    #[test]
    fn run_info_always_carries_live() {
        let info = RunInfo {
            id: "r".into(),
            project_id: "p".into(),
            project_name: "proj".into(),
            title: None,
            run_type: "session".into(),
            ref_number: None,
            status: "fetched".into(),
            engine: "claude".into(),
            model: None,
            model_pin: None,
            created_at: "2026-01-01".into(),
            updated_at: None,
            finished_at: None,
            pinned: false,
            pin_order: 0,
            seen_at: None,
            worker_count: 0,
            workers_running: 0,
            protected: false,
            worktree_branch: None,
            live: false,
            web_url: None,
            role: None,
            conductor_run_id: None,
        };
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["live"], false);
        // Optional tree fields stay off the wire when unset (older Controllers).
        assert!(v.get("role").is_none() && v.get("conductor_run_id").is_none());
    }

    #[tokio::test]
    async fn run_list_caps_each_project_without_starving_a_quiet_one() {
        let db = list_db().await;
        add_project(&db, "busy", "busy", 0).await;
        add_project(&db, "quiet", "quiet", 1).await;
        add_run(&db, "quiet_run", "quiet", "2025-01-01", false, None).await;
        for i in 0..RUN_LIST_PER_PROJECT_MAX + 5 {
            add_run(
                &db,
                &format!("b{i:03}"),
                "busy",
                &format!("2026-01-01T00:{:02}:{:02}", i / 60, i % 60),
                false,
                None,
            )
            .await;
        }
        // A pinned run is never the one cut, however old.
        add_run(&db, "busy_pinned", "busy", "2020-01-01", true, None).await;

        let runs = build_run_list(&db, None, &HashSet::new()).await;
        let busy = runs.iter().filter(|r| r.project_id == "busy").count() as i64;
        assert_eq!(busy, RUN_LIST_PER_PROJECT_MAX);
        assert!(runs.iter().any(|r| r.id == "quiet_run"));
        assert!(runs.iter().any(|r| r.id == "busy_pinned"));
    }

    #[tokio::test]
    async fn project_list_follows_the_desktop_sidebar_order() {
        let db = list_db().await;
        // Manual (drag-and-drop) order wins over the name.
        add_project(&db, "z", "Zeta", 0).await;
        add_project(&db, "a", "alpha", 2).await;
        add_project(&db, "m", "Mu", 1).await;
        // Same position: more runs first, then the name.
        add_project(&db, "y", "Yota", 3).await;
        add_project(&db, "b", "beta", 3).await;
        add_project(&db, "c", "Gamma", 3).await;
        add_run(&db, "r1", "y", "2026-01-01", false, None).await;

        let projects = build_project_list(&db, false).await;
        let ids: Vec<&str> = projects.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["z", "m", "a", "y", "b", "c"]);
    }

    #[tokio::test]
    async fn project_list_links_carry_labels_only_and_only_with_data() {
        let db = list_db().await;
        add_project(&db, "p1", "devdy", 0).await;
        add_project(&db, "p2", "bare", 1).await;
        for sql in [
            "INSERT INTO github_accounts (id, label, username, scopes, created_at) \
             VALUES ('g1', 'work', 'login-SECRET', 'repo-SECRET', 'c'), ('g2', 'oss', 'login2-SECRET', NULL, 'c')",
            "INSERT INTO project_github_accounts (project_id, account_id, created_at) VALUES ('p1', 'g1', 'c'), ('p1', 'g2', 'c')",
            "UPDATE projects SET github_account_id = 'g1' WHERE id = 'p1'",
            // A default GitLab account the project does not enable (pre-0071 data).
            "INSERT INTO gitlab_accounts (id, label, username, host, email, created_at) \
             VALUES ('l1', 'lab', 'login-SECRET', 'host-SECRET', 'mail-SECRET', 'c')",
            "UPDATE projects SET gitlab_account_id = 'l1' WHERE id = 'p1'",
            "INSERT INTO aws_accounts (id, label, auth_method, account_id, arn, region, access_key_id, profile_name, created_at) \
             VALUES ('a1', 'aws-dev', 'keys', 'acct-SECRET', 'arn-SECRET', 'region-SECRET', 'AKIA-SECRET', 'profile-SECRET', 'c')",
            "INSERT INTO project_aws_accounts (project_id, account_id, created_at) VALUES ('p1', 'a1', 'c')",
            "UPDATE projects SET aws_account_id = 'a1' WHERE id = 'p1'",
            "INSERT INTO azure_accounts (id, label, tenant, tenant_id, subscription_id, subscription_name, user_name, created_at) \
             VALUES ('z1', 'az', 'tenant-SECRET', 'tid-SECRET', 'sub-SECRET', 'subname-SECRET', 'user-SECRET', 'c')",
            "INSERT INTO cloudflare_accounts (id, label, cf_account_id, cf_account_name, user_email, scopes, created_at) \
             VALUES ('cf1', 'edge', 'cfid-SECRET', 'Acme', 'mail-SECRET', 'scopes-SECRET', 'c')",
            "INSERT INTO project_cloudflare_accounts (project_id, account_id, created_at) VALUES ('p1', 'cf1', 'c')",
            "UPDATE projects SET cloudflare_account_id = 'cf1' WHERE id = 'p1'",
            "INSERT INTO servers (id, label, host, port, username, auth_method, private_key_path, status, created_at) \
             VALUES ('v1', 'prod', 'host-SECRET', 2222, 'user-SECRET', 'key', '/key-SECRET', 'online', 'c'), \
                    ('v2', 'box', 'host2-SECRET', 22, 'user2-SECRET', 'key', '/key2-SECRET', NULL, 'c')",
            "INSERT INTO project_servers (project_id, server_id, role, created_at) \
             VALUES ('p1', 'v1', 'staging', 'c'), ('p1', 'v2', 'production', 'c')",
        ] {
            sqlx::query(sql).execute(&db).await.unwrap();
        }

        let plain = build_project_list(&db, false).await;
        assert!(plain.iter().all(|p| p.links.is_none()));
        let v = serde_json::to_value(&plain).unwrap();
        assert!(
            v[0].get("links").is_none(),
            "no links without the data screens"
        );

        let projects = build_project_list(&db, true).await;
        let v = serde_json::to_value(&projects).unwrap();
        assert_eq!(
            v[0]["links"],
            serde_json::json!({
                "github": { "label": "work", "count": 2 },
                "gitlab": { "label": "lab", "count": 0 },
                "aws": { "label": "aws-dev", "count": 1 },
                // Azure: no default for p1, so no chip.
                "cloudflare": { "label": "edge", "count": 1 },
                "servers": [
                    { "id": "v2", "label": "box", "role": "production" },
                    { "id": "v1", "label": "prod", "role": "staging", "status": "online" },
                ],
            })
        );
        // A project with nothing linked carries an empty block.
        assert_eq!(v[1]["links"], serde_json::json!({}));
        let text = v.to_string();
        assert!(
            !text.contains("SECRET"),
            "account / server config leaked: {text}"
        );
        // Account ids are internal to the Host: never on this auto-pushed list.
        for id in ["\"g1\"", "\"g2\"", "\"l1\"", "\"a1\"", "\"z1\"", "\"cf1\""] {
            assert!(!text.contains(id), "account id {id} leaked: {text}");
        }
        assert!(!text.contains("2222"), "server port leaked: {text}");
    }

    #[test]
    fn host_side_resolution_maps_to_an_accepted_permission_resolved() {
        let payload = to_payload(RemoteRunEvent::PermissionResolved {
            run_id: "r_1".to_string(),
            request_id: "p_1".to_string(),
        });
        let StreamPayload::PermissionResolved {
            run_id,
            request_id,
            accepted,
            reason,
            ..
        } = payload
        else {
            panic!("expected permission_resolved");
        };
        assert_eq!((run_id.as_str(), request_id.as_str()), ("r_1", "p_1"));
        assert!(accepted, "the Controller only drops accepted resolutions");
        assert_eq!(reason.as_deref(), Some("resolved_on_host"));
    }

    fn text_delta(text: &str) -> serde_json::Value {
        serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
            "delta":{"type":"text_delta","text":text}},"parent_tool_use_id":null})
    }
    fn text_start() -> serde_json::Value {
        serde_json::json!({"type":"stream_event","event":{"type":"content_block_start","index":0,
            "content_block":{"type":"text","text":""}},"parent_tool_use_id":null})
    }

    #[tokio::test]
    async fn deltas_give_way_to_a_backed_up_link_and_resume_on_the_next_block() {
        let session = test_session();
        let seq = SeqCounter::default();
        let (tx, mut rx) = crate::remote::outbound::channel();
        let mut broken = HashSet::new();
        let send = |ev: serde_json::Value, broken: &mut HashSet<String>| {
            forward_delta(&ev, "r", broken, &session, "rm", &tx, &seq).unwrap()
        };
        send(text_start(), &mut broken);
        send(text_delta("a"), &mut broken);
        assert_eq!(tx.depth(), 2);
        // The link backs up: the delta is skipped…
        for i in 0..DELTA_MAX_DEPTH as u64 {
            tx.send(Envelope::data(FrameType::Stream, "rm", String::new(), i))
                .unwrap();
        }
        send(text_delta("b"), &mut broken);
        assert_eq!(tx.depth(), DELTA_MAX_DEPTH + 2);
        // …and so is the rest of that block once the link drains (no hole).
        while tx.depth() > 0 {
            rx.recv().await.unwrap();
        }
        send(text_delta("c"), &mut broken);
        assert_eq!(tx.depth(), 0);
        // The next block starts clean.
        send(text_start(), &mut broken);
        send(text_delta("d"), &mut broken);
        assert_eq!(tx.depth(), 2);
        assert!(broken.is_empty());
    }

    async fn run_loop(stream_deltas: bool) -> (RemoteBus, crate::remote::outbound::OutboundRx) {
        let bus = RemoteBus::new();
        let (tx, rx) = crate::remote::outbound::channel();
        let mut s = scope(true, &["r_linked"]);
        s.stream_deltas = stream_deltas;
        tokio::spawn(forward_loop(
            bus.clone(),
            Arc::new(test_session()),
            "rm".into(),
            tx,
            Arc::new(SeqCounter::default()),
            list_db().await,
            s,
        ));
        // Let the loop subscribe (and register its delta interest).
        tokio::time::sleep(Duration::from_millis(30)).await;
        (bus, rx)
    }

    #[tokio::test]
    async fn deltas_reach_only_a_controller_that_takes_them() {
        let (bus, mut rx) = run_loop(true).await;
        assert!(bus.wants_deltas());
        bus.publish_delta("r_linked", text_delta("hi"));
        // A run the Controller has not opened gets no deltas.
        bus.publish_delta("r_other", text_delta("nope"));
        let env = tokio::time::timeout(Duration::from_secs(2), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(env.cipher.is_some());
        assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
            .await
            .is_err());

        let (bus, mut rx) = run_loop(false).await;
        assert!(!bus.wants_deltas(), "no Controller takes deltas");
        // Even one published anyway is not forwarded.
        bus.publish(RemoteRunEvent::Delta {
            run_id: "r_linked".into(),
            event: text_delta("hi"),
        });
        assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
            .await
            .is_err());
    }

    /// Frames / bytes on the wire for a typical answer (~2.4k chars, 240 token
    /// chunks over ~5 s), per delta vs merged at the drain. Printed for the
    /// record (`cargo test … -- --nocapture`).
    #[test]
    fn merged_deltas_cost_a_fraction_of_per_token_frames() {
        use crate::runs::sidecar::remote_deltas::RemoteDeltas;
        let session = test_session();
        let wire = |ev: serde_json::Value| {
            let payload = StreamPayload::Stream {
                run_id: "run_0123456789abcdef".into(),
                event: ev,
            };
            serde_json::to_string(&seal_stream(&session, "rm_0123456789", &payload, 1).unwrap())
                .unwrap()
                .len()
        };
        let words = "The redirect is read before the session cookie is written, so the login ";
        let t0 = tokio::time::Instant::now();
        let mut d = RemoteDeltas::default();
        let (mut raw, mut merged) = ((0usize, 0usize), (0usize, 0usize));
        let mut ms = 0u64;
        for e in d.on_line(&text_start().to_string(), t0) {
            merged = (merged.0 + 1, merged.1 + wire(e));
        }
        for i in 0..240usize {
            let a = (i * 7) % 50;
            let ev = text_delta(&words[a..a + 4 + i % 9]);
            raw = (raw.0 + 1, raw.1 + wire(ev.clone()));
            ms += 22;
            for e in d.on_line(&ev.to_string(), t0 + Duration::from_millis(ms)) {
                merged = (merged.0 + 1, merged.1 + wire(e));
            }
        }
        if let Some(e) = d.flush() {
            merged = (merged.0 + 1, merged.1 + wire(e));
        }
        let secs = ms as f64 / 1000.0;
        eprintln!(
            "per-token: {} frames ({:.1}/s, {:.0} B/s) | merged: {} frames ({:.1}/s, {:.0} B/s)",
            raw.0,
            raw.0 as f64 / secs,
            raw.1 as f64 / secs,
            merged.0,
            merged.0 as f64 / secs,
            merged.1 as f64 / secs,
        );
        assert!(merged.0 * 3 < raw.0);
        assert!(merged.1 * 2 < raw.1);
    }

    #[tokio::test]
    async fn legacy_scope_sees_only_the_linked_run() {
        let s = scope(false, &["r_linked", "r_other"]);
        assert!(s.streams("r_linked").await);
        // Even a stale subscription cannot widen a legacy controller's view: it
        // renders one run, so anything else would be invisible noise.
        assert!(!s.streams("r_other").await);
        assert!(s.signals("r_linked"));
        assert!(!s.signals("r_other"));
        assert_eq!(s.list_filter(), Some("r_linked"));
    }

    #[tokio::test]
    async fn multi_run_scope_streams_only_open_runs_but_signals_all() {
        let s = scope(true, &["r_linked"]);
        assert!(s.streams("r_linked").await);
        assert!(
            !s.streams("r_other").await,
            "an unopened run must not stream its transcript"
        );
        // ...yet its permission prompts and status changes still arrive — that is
        // what lets the phone approve a tool in a run it is not watching.
        assert!(s.signals("r_other"));
        assert_eq!(s.list_filter(), None, "the run browser lists every run");
    }

    #[tokio::test]
    async fn opening_a_run_takes_effect_without_restarting_the_loop() {
        let s = scope(true, &["r_linked"]);
        assert!(!s.streams("r_new").await);
        // The handler mutates the same shared set the forwarder reads.
        s.subscriptions.lock().await.insert("r_new".to_string());
        assert!(s.streams("r_new").await);
        s.subscriptions.lock().await.remove("r_new");
        assert!(!s.streams("r_new").await);
    }

    /// Unique temp path in the OS temp dir (no external tempfile dep).
    fn temp_log(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "devdy-remote-test-{}-{}.log",
            tag,
            uuid::Uuid::new_v4().simple()
        ));
        p
    }

    #[test]
    fn replay_caps_to_max_lines_keeping_newest() {
        // Build a session for opening the sealed frames to verify content.
        let a = Keypair::generate();
        let b = Keypair::generate();
        let psk = b"replay-test-psk-0123456789";
        let host = Session::new(psk, &a, &b.public).unwrap();
        let ctrl = Session::new(psk, &b, &a.public).unwrap();

        // Log with more than REPLAY_MAX_LINES lines.
        let path = temp_log("replay");
        let mut f = std::fs::File::create(&path).unwrap();
        let n = REPLAY_MAX_LINES + 500;
        for i in 0..n {
            writeln!(f, "line-{i}").unwrap();
        }
        drop(f);

        let (tx, mut rx) = crate::remote::outbound::channel();
        let seq = SeqCounter::default();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let sent = rt.block_on(replay_history(&host, "rm_1", "r_1", &path, &tx, &seq));
        drop(tx);
        let _ = std::fs::remove_file(&path);

        assert_eq!(sent, REPLAY_MAX_LINES, "capped to REPLAY_MAX_LINES");

        // Reassemble the replayed lines by opening every History frame.
        let mut got: Vec<String> = Vec::new();
        let mut saw_done = false;
        while let Ok(env) = rx.try_recv() {
            let pt = ctrl.open(env.cipher.as_deref().unwrap()).unwrap();
            let payload: StreamPayload = serde_json::from_slice(&pt).unwrap();
            if let StreamPayload::History { lines, done, .. } = payload {
                got.extend(lines);
                saw_done = done || saw_done;
            }
        }
        assert!(saw_done, "final batch flagged done");
        assert_eq!(got.len(), REPLAY_MAX_LINES);
        // Oldest dropped: first kept line is line-500, last is line-(n-1).
        assert_eq!(got.first().unwrap(), "line-500");
        assert_eq!(got.last().unwrap(), &format!("line-{}", n - 1));
    }

    /// Write `lines` to a temp log, replay it, and return (sent, batches, done
    /// flags) as the Controller would see them after opening each frame.
    fn replay_lines(lines: &[String]) -> (usize, Vec<Vec<String>>, Vec<bool>) {
        let a = Keypair::generate();
        let b = Keypair::generate();
        let psk = b"replay-test-psk-0123456789";
        let host = Session::new(psk, &a, &b.public).unwrap();
        let ctrl = Session::new(psk, &b, &a.public).unwrap();

        let path = temp_log("replay-slim");
        let mut f = std::fs::File::create(&path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        drop(f);

        let (tx, mut rx) = crate::remote::outbound::channel();
        let seq = SeqCounter::default();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let sent = rt.block_on(replay_history(&host, "rm_1", "r_1", &path, &tx, &seq));
        drop(tx);
        let _ = std::fs::remove_file(&path);

        let (mut batches, mut dones) = (Vec::new(), Vec::new());
        while let Ok(env) = rx.try_recv() {
            let pt = ctrl.open(env.cipher.as_deref().unwrap()).unwrap();
            if let StreamPayload::History { lines, done, .. } = serde_json::from_slice(&pt).unwrap()
            {
                batches.push(lines);
                dones.push(done);
            }
        }
        (sent, batches, dones)
    }

    fn image_block(bytes: usize) -> serde_json::Value {
        serde_json::json!({
            "type": "image",
            "source": { "type": "base64", "media_type": "image/png", "data": "A".repeat(bytes) }
        })
    }

    #[test]
    fn replay_strips_images_nested_in_tool_results_and_user_turns() {
        let tool_result = serde_json::json!({
            "type": "user",
            "message": { "role": "user", "content": [{
                "type": "tool_result",
                "tool_use_id": "tu_1",
                "content": [{ "type": "text", "text": "shot taken" }, image_block(800_000)]
            }]}
        });
        let user_turn = serde_json::json!({
            "type": "user",
            "message": { "role": "user", "content": [
                { "type": "text", "text": "look" },
                image_block(500_000),
                { "type": "image", "url": format!("data:image/png;base64,{}", "B".repeat(1000)) }
            ]}
        });
        let plain = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"}]}}"#;
        let (sent, batches, dones) = replay_lines(&[
            tool_result.to_string(),
            user_turn.to_string(),
            plain.to_string(),
        ]);
        assert_eq!(sent, 3);
        assert_eq!(dones.last(), Some(&true));
        let got: Vec<String> = batches.concat();

        let tr: serde_json::Value = serde_json::from_str(&got[0]).unwrap();
        let inner = &tr["message"]["content"][0]["content"];
        assert_eq!(inner[0]["text"], "shot taken");
        assert_eq!(
            inner[1],
            serde_json::json!({ "type": "text", "text": REPLAY_IMAGE_PLACEHOLDER })
        );
        assert_eq!(tr["message"]["content"][0]["tool_use_id"], "tu_1");

        let ut: serde_json::Value = serde_json::from_str(&got[1]).unwrap();
        let content = ut["message"]["content"].as_array().unwrap();
        assert_eq!(content[0]["text"], "look");
        assert_eq!(content[1]["text"], REPLAY_IMAGE_PLACEHOLDER);
        assert_eq!(content[2]["text"], REPLAY_IMAGE_PLACEHOLDER);
        assert!(got[1].len() < 1000, "no base64 left");

        // Untouched lines ship byte-for-byte.
        assert_eq!(got[2], plain);
    }

    #[test]
    fn replay_truncates_long_strings_and_raw_lines() {
        let big = "x".repeat(REPLAY_MAX_STRING + 1234);
        let json_line = serde_json::json!({
            "type": "user",
            "message": { "content": [{ "type": "tool_result", "content": big }] }
        })
        .to_string();
        let raw_line = format!("not json {big}");
        let (_, batches, _) = replay_lines(&[json_line, raw_line.clone()]);
        let got = batches.concat();

        let v: serde_json::Value = serde_json::from_str(&got[0]).unwrap();
        let s = v["message"]["content"][0]["content"].as_str().unwrap();
        assert!(s.starts_with(&"x".repeat(REPLAY_MAX_STRING)));
        assert!(
            s.ends_with("…[truncated 1234 bytes]"),
            "{}",
            &s[s.len() - 40..]
        );

        let dropped = raw_line.len() - REPLAY_MAX_STRING;
        assert!(got[1].starts_with("not json "));
        assert!(got[1].ends_with(&format!("…[truncated {dropped} bytes]")));
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        // 'é' is 2 bytes, so the cap lands mid-char and must back off one byte.
        let s = format!("a{}", "é".repeat(REPLAY_MAX_STRING));
        let t = truncate_replay_str(&s).unwrap();
        let kept = t.split('…').next().unwrap();
        assert_eq!(kept.len(), REPLAY_MAX_STRING - 1);
    }

    #[test]
    fn replay_byte_budget_keeps_the_newest_lines_in_bounded_batches() {
        // 100 lines of ~40 KB each = ~4 MB: over the byte budget, under the
        // line cap, and each line is under the string cap so none are cut.
        let lines: Vec<String> = (0..100)
            .map(|i| format!("{i:03}-{}", "y".repeat(40 * 1024)))
            .collect();
        let (sent, batches, dones) = replay_lines(&lines);

        let got = batches.concat();
        assert_eq!(got.len(), sent);
        let bytes: usize = got.iter().map(String::len).sum();
        assert!(bytes <= REPLAY_MAX_BYTES, "within budget: {bytes}");
        assert!(
            bytes + lines[0].len() > REPLAY_MAX_BYTES,
            "budget used fully"
        );
        // The tail is kept, in order.
        assert_eq!(got.last(), lines.last());
        assert_eq!(got[..], lines[lines.len() - sent..]);

        // Batches are bounded by bytes (not just 200 lines) and only the last
        // one is done.
        assert!(batches.len() > 1);
        for b in &batches {
            assert!(!b.is_empty());
            assert!(b.iter().map(String::len).sum::<usize>() <= REPLAY_BATCH_BYTES);
        }
        assert_eq!(dones.iter().filter(|d| **d).count(), 1);
        assert_eq!(dones.last(), Some(&true));
    }

    #[test]
    fn replay_missing_log_sends_empty_done() {
        let session = test_session();
        let (tx, mut rx) = crate::remote::outbound::channel();
        let seq = SeqCounter::default();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let sent = rt.block_on(replay_history(
            &session,
            "rm_1",
            "r_missing",
            std::path::Path::new("/nonexistent/does-not-exist.log"),
            &tx,
            &seq,
        ));
        drop(tx);
        assert_eq!(sent, 0);
        // Exactly one frame: an empty done=true batch.
        let env = rx.try_recv().unwrap();
        assert_eq!(env.t, FrameType::Stream);
        assert!(rx.try_recv().is_err());
    }

    // ── history paging ──────────────────────────────────────────────────────

    use crate::remote::protocol::HistoryCursor;

    fn write_log(tag: &str, body: &str) -> PathBuf {
        let path = temp_log(tag);
        std::fs::write(&path, body).unwrap();
        path
    }

    fn numbered(n: usize) -> String {
        (0..n)
            .map(|i| format!("{{\"type\":\"x\",\"i\":{i}}}\n"))
            .collect()
    }

    fn page(path: &std::path::Path, q: HistoryCursor) -> HistoryPageData {
        read_history_page(path, &q).unwrap()
    }

    fn lim(n: u32) -> HistoryCursor {
        HistoryCursor {
            limit: Some(n),
            ..Default::default()
        }
    }

    #[test]
    fn paging_backwards_walks_the_whole_log_in_order() {
        let body = numbered(25);
        let path = write_log("page-back", &body);
        let tail = page(&path, lim(10));
        assert_eq!(tail.mode, "tail");
        assert_eq!(tail.lines.len(), 10);
        assert!(tail.lines[0].contains("\"i\":15"));
        assert_eq!(tail.end, body.len() as u64);
        assert!(tail.has_older);
        // A tail that starts past `system.init` still ships the head record.
        assert!(tail
            .preamble
            .as_deref()
            .is_some_and(|p| p.contains("\"i\":0")));

        let mut all = tail.lines.clone();
        let mut before = tail.start;
        while before > 0 {
            let p = page(
                &path,
                HistoryCursor {
                    before: Some(before),
                    limit: Some(10),
                    log_id: Some(tail.log_id.clone()),
                    ..Default::default()
                },
            );
            assert_eq!(p.mode, "before");
            assert!(!p.reset);
            assert_eq!(p.end, before);
            assert!(p.preamble.is_none());
            let mut lines = p.lines;
            lines.extend(all);
            all = lines;
            before = p.start;
            assert_eq!(p.has_older, before > 0);
        }
        let _ = std::fs::remove_file(&path);
        assert_eq!(all.join("\n") + "\n", body);
    }

    #[test]
    fn after_catches_up_only_the_new_lines_and_skips_a_partial_tail() {
        let path = write_log("page-after", &numbered(5));
        let first = page(&path, lim(100));
        assert!(!first.has_older);
        assert_eq!(first.lines.len(), 5);
        // Two new records plus one still being written.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(
            f,
            "{{\"type\":\"x\",\"i\":5}}\n{{\"type\":\"x\",\"i\":6}}\n{{\"type\":\"x\",\"i"
        )
        .unwrap();
        drop(f);
        let next = page(
            &path,
            HistoryCursor {
                after: Some(first.end),
                log_id: Some(first.log_id.clone()),
                ..Default::default()
            },
        );
        assert_eq!(next.mode, "after");
        assert!(!next.reset);
        assert_eq!(next.start, first.end);
        assert_eq!(next.lines.len(), 2);
        assert!(next.lines[1].contains("\"i\":6"));
        // Nothing new since: an empty page at the same cursor.
        let none = page(
            &path,
            HistoryCursor {
                after: Some(next.end),
                log_id: Some(first.log_id.clone()),
                ..Default::default()
            },
        );
        assert!(none.lines.is_empty());
        assert_eq!(none.end, next.end);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn stale_cursors_get_a_fresh_tail_flagged_reset() {
        let path = write_log("page-reset", &numbered(5));
        let first = page(&path, lim(100));
        // Same size class but a different log: the fingerprint no longer matches.
        std::fs::write(&path, "{\"type\":\"y\"}\n{\"type\":\"y\",\"n\":2}\n").unwrap();
        let p = page(
            &path,
            HistoryCursor {
                after: Some(13),
                log_id: Some(first.log_id.clone()),
                ..Default::default()
            },
        );
        assert!(p.reset);
        assert_eq!(p.mode, "tail");
        assert_eq!(p.lines.len(), 2);
        // Past the end, or not on a record boundary.
        for q in [
            HistoryCursor {
                after: Some(10_000),
                log_id: Some(p.log_id.clone()),
                ..Default::default()
            },
            HistoryCursor {
                after: Some(3),
                log_id: Some(p.log_id.clone()),
                ..Default::default()
            },
            HistoryCursor {
                before: Some(3),
                log_id: Some(p.log_id.clone()),
                ..Default::default()
            },
        ] {
            assert!(page(&path, q).reset);
        }
        // A missing log resets a cached view too.
        let _ = std::fs::remove_file(&path);
        let gone = page(
            &path,
            HistoryCursor {
                after: Some(4),
                ..Default::default()
            },
        );
        assert!(gone.reset && gone.lines.is_empty());
    }

    #[test]
    fn pages_are_slimmed_and_byte_capped_newest_first() {
        let user_img = serde_json::json!({
            "type": "user",
            "message": { "role": "user", "content": [image_block(50_000)] }
        })
        .to_string();
        let big = format!("{{\"type\":\"x\",\"s\":\"{}\"}}", "b".repeat(60 * 1024));
        let mut body = String::new();
        for _ in 0..30 {
            body.push_str(&big);
            body.push('\n');
        }
        body.push_str(&user_img);
        body.push('\n');
        let path = write_log("page-slim", &body);
        let tail = page(&path, lim(100));
        let _ = std::fs::remove_file(&path);
        assert!(tail
            .lines
            .last()
            .unwrap()
            .contains(REPLAY_IMAGE_PLACEHOLDER));
        let bytes: usize = tail.lines.iter().map(String::len).sum();
        assert!(bytes <= PAGE_MAX_BYTES);
        assert!(tail.lines.len() < 31 && tail.has_older);
        // `start` is exactly where the oldest kept record begins.
        let skipped = 31 - tail.lines.len();
        assert_eq!(tail.start, (skipped * (big.len() + 1)) as u64);
    }

    /// `read_records_before` on `path` from its end: (start, text) oldest first.
    fn records_before(
        path: &std::path::Path,
        before: Option<u64>,
        limit: usize,
    ) -> Vec<(u64, String)> {
        let mut f = std::fs::File::open(path).unwrap();
        let end = before.unwrap_or_else(|| f.metadata().unwrap().len());
        read_records_before(&mut f, end, limit)
            .unwrap()
            .into_iter()
            .map(|r| (r.start, r.text))
            .collect()
    }

    #[test]
    fn backward_reads_of_many_small_lines_stop_at_the_limit() {
        let body = numbered(5000);
        let path = write_log("recs-small", &body);
        let recs = records_before(&path, None, 2000);
        assert_eq!(recs.len(), 2000);
        assert!(recs[0].1.contains("\"i\":3000"));
        assert!(recs[1999].1.contains("\"i\":4999"));
        // Each start is the record's true offset.
        let at = body.find("{\"type\":\"x\",\"i\":3000}").unwrap() as u64;
        assert_eq!(recs[0].0, at);
        // Walking back from there yields everything older, in order.
        let mut all: Vec<String> = recs.into_iter().map(|r| r.1).collect();
        let mut before = at;
        while before > 0 {
            let older = records_before(&path, Some(before), 777);
            before = older[0].0;
            all.splice(0..0, older.into_iter().map(|r| r.1));
        }
        // Exactly as many records as asked when the log holds exactly that many.
        assert_eq!(records_before(&path, None, 5000).len(), 5000);
        let _ = std::fs::remove_file(&path);
        assert_eq!(all.join("\n") + "\n", body);
    }

    #[test]
    fn backward_reads_hold_at_most_the_raw_cap() {
        // 20 records of ~1 MB: only those whole inside the cap come back.
        let rec = format!("{{\"s\":\"{}\"}}", "a".repeat(1_000_000 - 9));
        assert_eq!(rec.len() + 1, 1_000_000);
        let body: String = (0..20).map(|_| format!("{rec}\n")).collect();
        let path = write_log("recs-cap", &body);
        let recs = records_before(&path, None, 100);
        let fit = PAGE_SCAN_RAW_BYTES / 1_000_000;
        assert_eq!(recs.len(), fit);
        assert_eq!(recs[0].0, ((20 - fit) * 1_000_000) as u64);
        assert!(recs.iter().all(|r| r.1 == rec));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_oversize_record_comes_back_as_a_placeholder_with_its_true_start() {
        let head = numbered(3);
        let huge = format!(
            "{{\"type\":\"x\",\"s\":\"{}\"}}",
            "h".repeat(PAGE_SCAN_RAW_BYTES + 4096)
        );
        let body = format!("{head}{huge}\n{{\"type\":\"after\"}}\n");
        let path = write_log("recs-huge", &body);
        let huge_end = (head.len() + huge.len() + 1) as u64;
        // The newest record is small; the oversize one is not read in full.
        let tail = page(&path, lim(100));
        assert_eq!(tail.lines, vec!["{\"type\":\"after\"}".to_string()]);
        assert_eq!(tail.start, huge_end);
        // Paging past it: one placeholder, anchored where the record starts.
        let p = page(
            &path,
            HistoryCursor {
                before: Some(tail.start),
                limit: Some(100),
                log_id: Some(tail.log_id.clone()),
                ..Default::default()
            },
        );
        assert!(!p.reset);
        assert_eq!(p.lines.len(), 1);
        assert_eq!(p.start, head.len() as u64);
        let line = &p.lines[0];
        assert!(line.starts_with("{\"type\":\"x\",\"s\":\"hhh"));
        let kept = line.rfind('…').unwrap();
        assert!(
            line.ends_with(&format!("…[truncated {} bytes]", huge.len() - kept)),
            "{}",
            &line[line.len() - 40..]
        );
        assert!(line.len() < REPLAY_MAX_STRING);
        // …and the next page continues with what lies above it.
        let older = page(
            &path,
            HistoryCursor {
                before: Some(p.start),
                limit: Some(100),
                log_id: Some(tail.log_id.clone()),
                ..Default::default()
            },
        );
        assert_eq!(older.lines.len(), 3);
        assert_eq!((older.start, older.has_older), (0, false));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_record_exactly_the_cap_is_read_whole_one_byte_more_is_not() {
        for (extra, whole) in [(0usize, true), (1, false)] {
            let prefix = "{\"type\":\"first\"}\n";
            // With its newline the record is exactly the cap (+ extra).
            let pad = PAGE_SCAN_RAW_BYTES + extra - 1 - "{\"s\":\"\"}".len();
            let rec = format!("{{\"s\":\"{}\"}}", "c".repeat(pad));
            let body = format!("{prefix}{rec}\n");
            let path = write_log("recs-exact", &body);
            let recs = records_before(&path, None, 10);
            let _ = std::fs::remove_file(&path);
            assert_eq!(recs.len(), 1, "extra {extra}");
            assert_eq!(recs[0].0, prefix.len() as u64);
            if whole {
                assert_eq!(recs[0].1, rec);
            } else {
                assert!(recs[0].1.ends_with("bytes]") && recs[0].1.len() < REPLAY_MAX_STRING);
            }
        }
    }

    fn from(at: u64, until: Option<u64>, limit: u32, log_id: &str) -> HistoryCursor {
        HistoryCursor {
            from: Some(at),
            until,
            limit: Some(limit),
            log_id: Some(log_id.into()),
            ..Default::default()
        }
    }

    #[test]
    fn a_from_page_opens_a_window_mid_log_and_pages_both_ways() {
        let body = numbered(30);
        let path = write_log("page-from", &body);
        let line_len = |i: usize| format!("{{\"type\":\"x\",\"i\":{i}}}\n").len() as u64;
        let off = |i: usize| (0..i).map(line_len).sum::<u64>();
        let tail = page(&path, lim(5));
        let id = tail.log_id.clone();

        // A window starting at record 10.
        let mid = page(&path, from(off(10), None, 6, &id));
        assert_eq!(mid.mode, "from");
        assert!(!mid.reset);
        assert_eq!(mid.lines.len(), 6);
        assert!(mid.lines[0].contains("\"i\":10") && mid.lines[5].contains("\"i\":15"));
        assert_eq!((mid.start, mid.end), (off(10), off(16)));
        assert!(mid.has_older && mid.has_newer);
        assert_eq!(mid.preamble, None);

        // Older from its start, newer from its end — contiguous both ways.
        let older = page(
            &path,
            HistoryCursor {
                before: Some(mid.start),
                limit: Some(4),
                log_id: Some(id.clone()),
                ..Default::default()
            },
        );
        assert_eq!((older.start, older.end), (off(6), off(10)));
        let newer = page(&path, from(mid.end, None, 100, &id));
        assert_eq!(newer.lines.len(), 14);
        assert_eq!((newer.start, newer.end), (off(16), body.len() as u64));
        assert!(!newer.has_newer);

        // `until`: the page ends exactly where a held window begins.
        let up_to = page(&path, from(mid.end, Some(tail.start), 100, &id));
        assert_eq!(up_to.end, tail.start);
        assert_eq!(up_to.lines.len(), 25 - 16);
        assert!(up_to.has_newer);
        // An `until` past the end (or before `from`) means the end.
        assert_eq!(
            page(&path, from(mid.end, Some(1 << 40), 100, &id)).end,
            body.len() as u64
        );
        assert_eq!(
            page(&path, from(mid.end, Some(1), 100, &id)).end,
            body.len() as u64
        );

        // A cursor off a record boundary, or from another log, resets to a tail.
        let bad = page(&path, from(off(10) + 1, None, 5, &id));
        assert!(bad.reset && bad.mode == "tail");
        let other = page(&path, from(off(10), None, 5, "not-this-log"));
        assert!(other.reset && other.mode == "tail");
        // At the end: nothing newer.
        let at_end = page(&path, from(body.len() as u64, None, 5, &id));
        assert!(at_end.lines.is_empty() && !at_end.has_newer && !at_end.reset);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_from_page_skips_blank_lines_and_ships_an_oversize_first_record_alone() {
        let huge = format!(
            "{{\"type\":\"x\",\"s\":\"{}\"}}",
            "h".repeat(PAGE_SCAN_RAW_BYTES + 4096)
        );
        let body = format!("{{\"type\":\"a\"}}\n\n{huge}\n{{\"type\":\"b\"}}\n");
        let path = write_log("page-from-huge", &body);
        let id = page(&path, lim(1)).log_id;
        let first = page(&path, from(0, None, 100, &id));
        // The big record waits for its own page.
        assert_eq!(first.lines, vec!["{\"type\":\"a\"}".to_string()]);
        let huge_start = "{\"type\":\"a\"}\n\n".len() as u64;
        assert_eq!(first.end, huge_start);
        let big = page(&path, from(first.end, None, 100, &id));
        assert_eq!(big.lines.len(), 1);
        assert!(big.lines[0].ends_with("bytes]") && big.lines[0].len() < REPLAY_MAX_STRING);
        assert_eq!(big.end, huge_start + huge.len() as u64 + 1);
        let last = page(&path, from(big.end, None, 100, &id));
        assert_eq!(last.lines, vec!["{\"type\":\"b\"}".to_string()]);
        assert!(!last.has_newer);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_from_page_frame_says_there_is_more() {
        let v = serde_json::to_value(StreamPayload::HistoryPage {
            run_id: "r".into(),
            lines: vec![],
            done: true,
            mode: "from".into(),
            start: 1,
            end: 2,
            has_older: true,
            has_newer: true,
            log_id: "x".into(),
            reset: false,
            preamble: None,
        })
        .unwrap();
        assert_eq!(v["has_newer"], true);
        assert_eq!(v["mode"], "from");
    }

    #[test]
    fn a_page_answers_in_done_terminated_history_page_frames() {
        let a = Keypair::generate();
        let b = Keypair::generate();
        let psk = b"replay-test-psk-0123456789";
        let host = Session::new(psk, &a, &b.public).unwrap();
        let ctrl = Session::new(psk, &b, &a.public).unwrap();
        let path = write_log("page-wire", &numbered(450));
        let (tx, mut rx) = crate::remote::outbound::channel();
        let seq = SeqCounter::default();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let sent = rt.block_on(replay_history_page(
            &host,
            "rm_1",
            "r_1",
            &path,
            lim(400),
            &tx,
            &seq,
        ));
        drop(tx);
        let _ = std::fs::remove_file(&path);
        assert_eq!(sent, 400);
        let mut got = 0;
        let mut dones = Vec::new();
        while let Ok(env) = rx.try_recv() {
            let pt = ctrl.open(env.cipher.as_deref().unwrap()).unwrap();
            let v: serde_json::Value = serde_json::from_slice(&pt).unwrap();
            assert_eq!(v["kind"], "history_page");
            assert_eq!(v["mode"], "tail");
            assert_eq!(v["has_older"], true);
            got += v["lines"].as_array().unwrap().len();
            dones.push(v["done"] == true);
        }
        assert_eq!(got, 400);
        assert_eq!(dones, [false, true]);
    }
}
