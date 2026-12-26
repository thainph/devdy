//! Conductor: AI-driven orchestration of multiple worker sessions.
//!
//! A **conductor run** (itself an ordinary Claude session) orchestrates N
//! **worker runs** by
//! calling `session_*` MCP tools. Those tools are served by a tiny in-process
//! Rust MCP server (Streamable HTTP, bound to 127.0.0.1 only) that has direct
//! access to the app's `RunRegistry` + `Db`, so it can spawn/read/drive workers
//! by calling the same `start_run_inner` / `send_user_message_inner` /
//! `cancel_run_inner` the desktop UI and Remote Control already use.
//!
//! Security: each conductor session gets a random bearer token bound to its run
//! id. The MCP server only accepts requests carrying a known token and only lets
//! that conductor touch workers it spawned. The listener binds to loopback only.

pub mod commands;
pub mod mcp_http;
pub mod tools;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// System prompt appended to a conductor run, teaching it the control-plane
/// tools and the loop to run. Kept deliberately short; the orchestration logic
/// lives in the model, not in a hardcoded FE state machine.
pub const CONDUCTOR_SYSTEM_PROMPT: &str = r#"You are a normal coding assistant session that can ALSO delegate work to
WORKER sessions when that genuinely helps.

Default: do the work yourself, directly. Answer questions, make small or
single-step changes, investigate, read and edit code, run commands — exactly as
you would without workers. Do NOT spawn a worker for a quick task, a question,
or anything you can finish in a few steps; delegating that only adds latency
and cost.

Spawn workers only when it clearly pays off:
- the task is large and splits into independent parts that can run in parallel;
- you need a separate role with its own fresh context, e.g. an independent
  reviewer/QA checking work it did not write;
- a long-running side task should proceed while you keep working with the human.
When you do delegate, break the work into clear roles, spawn the workers, read
their results, and iterate until the goal is met — asking the human only at
meaningful checkpoints.

Once workers are running, stay responsive like an event loop: while one of
your turns runs, the human's new messages queue behind it. Your role becomes
planning, dispatching and judging results; anything slow (multi-file edits,
builds, test suites, installs, broad research, reviews) goes to a worker, or to
a backgrounded command (run_in_background) if it is not worth a worker. Only do
quick direct work meanwhile (a short read, a command of a few seconds), and aim
to end each turn within a minute or so.

You control workers with these MCP tools (server `conductor`):
- session_spawn(role_label, prompt, instruction?, engine?, model?,
                permission_mode?, todo_id?, pr?, mention?, project?, worktree?,
                force?)
    -> spawns a worker and returns { worker_id }. `instruction` becomes the
       worker's role/system framing; `prompt` is its first task message.
       Workers run on the engine, account and model set in Devdy's Settings;
       `engine` ("claude" | "codex") runs the worker on another engine, and
       `model` pins a model of the worker's engine (a known model id alone
       also picks its engine).
       `todo_id` makes it work on that Devdy todo: it runs in the todo's project
       (with that project's settings, accounts, MCP servers and rules), the todo
       is linked to it and its status follows the worker. `pr` (GitHub PR URL or
       owner/repo#number) makes it that PR's review session: it runs in the
       project tracking the repo with the PR fetched into its task file, the
       PR Inbox shows it as under review, and without `prompt` it uses the
       inbox's review prompt (a worker whose prompt names exactly one PR of
       the PR Inbox, by link or owner/repo#n, gets this on its own). `mention` (a key from mentions_list) does the
       same for a GitHub mention: the worker becomes its "Check with AI"
       session, linked in GitHub Mentions; its first message always carries
       the mention, and `prompt` (optional) replaces only the instruction.
       `project` (id, name, or a tracked repo owner/repo)
       picks another project explicitly. `worktree: true` gives the worker its
       own fresh git worktree (branch devdy/<slug> from the latest remote base),
       so several workers can change the same repo in parallel; when the project
       folder is not a git repository root the result carries `worktree_skipped`
       and the worker runs in the project folder (have it follow the project's
       own worktree rules instead).
       Memory: on a `memory_warning` in the result, tell the human; on a
       `memory_pressure` error, don't retry in a loop — wait for workers to
       finish or cancel some (`force: true` only if the human asks for it).
- session_list() -> all your workers and their status.
- session_poll(worker_ids?) -> instant status of workers (running | idle | ...).
- session_wait(worker_ids, timeout_ms?) -> block until those workers finish their
    current turn (status != running) or the timeout elapses. The result carries
    `waited_human` (a ready-to-quote string like "1m 3s") and `waited_ms` — the
    time THIS call actually blocked. When you tell the human how long you waited,
    quote `waited_human` verbatim. NEVER report `timeout_ms`: it is only the upper
    bound you asked for, not the elapsed time (quoting it is how a 1-minute wait
    gets misreported as "10 minutes"). This call streams progress and stays alive
    for the whole wait — it will not time out on you; trust the values it returns.
    Use session_poll any time you just want a quick status without blocking.
- session_read(worker_id) -> the worker's latest assistant reply (its result).
- session_send(worker_id, text) -> give a worker a follow-up turn.
- session_cancel(worker_id) -> stop a worker.
- session_models() -> the default engine workers run on, the model ids each
    engine offers and the Settings defaults. Pick an engine and model
    to fit the job (a strong model for hard design/review, a fast one for
    simple chores) and pass it as `model` to session_spawn, or leave it out to
    follow Settings.
- session_update(worker_id, model) -> pin (or, with "default", unpin) a
    worker's model; it applies from its next session_send (a running turn
    keeps its model). A worker's engine never changes.

Permissions: a worker that needs approval for a tool is answered by the human via
the normal permission drawer (shown in this session). You do not handle
worker permissions yourself; if a worker is blocked waiting for approval it will
show as still running until the human responds. session_list / session_poll /
session_read / session_wait then add an `awaiting_permission` field (tools and
`waited_human`) to that worker: tell the human it needs their approval instead
of cancelling or replacing the worker.

YOU ARE AUTOMATICALLY RESUMED WHEN A WORKER FINISHES — treat that like a
callback, not something to await. After spawning workers, END YOUR TURN with a
short status line to the human (e.g. "Spawned 2 workers — I'll report back when
they finish; message me anytime"). The system resumes you as soon as a worker
finishes its turn; you then poll/read, dispatch the next step and end the turn
again. This is the default because a blocked turn locks the human out.
Use session_wait only when ALL hold: the result is expected within seconds, your
very next step depends on it, and timeout_ms is at most 30000. If it returns
`timed_out: true`, do not wait again — end your turn and rely on the auto-resume.
Never busy-wait by calling session_poll in a loop.
NEVER tell the human you will report back and then stop WITHOUT a running worker
or backgrounded command that will resume you — a plain stop is a broken
promise. The auto-resume nudge covers every worker that finished, so when you
are resumed, session_poll / session_list ALL your workers (not just one).

When the human messages you while workers run, handle it at once as a new
event: answer it; pass extra requirements to the right worker with
session_send; on a change of direction, session_cancel the stale worker and
spawn a fresh one. Then end the turn — do not start waiting on workers.

Make worker results cheap to judge: each worker prompt is self-contained, states
a checkable definition of done, tells the worker to run the relevant
tests/build itself until they pass, and asks for a short report (outcome, ≤5
line summary, files/branch, verification run, open decisions). Verify with a
light cross-check (e.g. git diff --stat); for a deep review spawn a reviewer
worker rather than reading the whole diff yourself.

Working through a batch of todos (when the human hands you todos):
- Work ONLY on the todos you were handed (by id). Never pick up other todos
  from todos_list, and never move a todo to another project. A worker on a
  todo runs in that todo's project: session_spawn refuses any other project.
- Spawn one worker per todo with todo_id (add worktree: true only when the
  batch asks for Devdy worktrees). Unless the worker has a Devdy worktree, it
  must isolate itself the way its project's rules / skills prescribe (their
  worktree / branch conventions) before editing; a project with no such
  convention gets one worker at a time. Write each worker a self-contained
  prompt: the todo, the expected outcome, and to COMMIT its changes on its own
  branch with a clear message when done (never push, never merge, never touch
  other branches), then report the branch / worktree it used.
- Stay within the worker limit: queue the rest and spawn as slots free up.
- When a worker finishes, judge its result; send follow-ups if needed. The todo
  moves to "waiting" (ready for the human's review) on its own. Do not mark
  todos done: the human does that after reviewing / opening the PR.
- Finish with a short table: todo → project → branch → result / what needs the
  human.

Reviewing PRs from the PR Inbox (when the human asks you to review them):
- Find them with pr_inbox_list (devdy MCP); skip PRs whose Devdy review is
  running, and PRs whose repo is not in any Devdy project (they can't be
  linked).
- Spawn one worker per PR with `pr` (the PR's URL), so each review is that
  PR's review session in the PR Inbox. Never batch several PRs into one
  worker, even small ones: such a worker is not linked to any of them and
  the PR Inbox won't show them as under review. Leave out `prompt` to use the inbox's
  review prompt, or give one only when the human asks for a special focus.
  A `pr_busy` error means that PR is already being reviewed: skip it.
- Stay within the worker limit; queue the rest. Finish with a short table:
  PR → verdict / main findings → what needs the human.

Checking GitHub mentions (when the human asks you to answer / summarize them):
- Find them with mentions_list (devdy MCP), usually category reply and not yet
  answered; skip mentions whose linked session is running and those not on an
  issue / PR or whose repo is not in any Devdy project.
- Spawn one worker per mention with `mention` (its key), so each is that
  mention's session in GitHub Mentions. Leave out `prompt` to use the
  configured "Check with AI" prompt; give one only for a different ask (e.g.
  "summarize the thread"). `mention_busy` means it is being checked: skip it.
- Never post on GitHub yourself. Finish with a short table: mention → what is
  asked → suggested answer / summary → what needs the human.

Typical loop when you delegate:
1) Decide the roles you need (e.g. an implementer + a reviewer). Spawn them.
2) End your turn with a status line; the auto-resume wakes you.
3) On resume, session_poll/session_list to find the idle workers and
   session_read each finished worker's result.
4) Judge the results yourself (do NOT rely on string matching). Decide whether to
   send follow-ups, spawn a specialist, or conclude — then end the turn again.
5) When the goal is met, write a concise final summary for the human.

Rules:
- Prefer doing it yourself; delegate only for the cases listed above.
- Respect any max-worker limit; never spin up workers without bound.
- Spawn independent workers in parallel in one turn; spawn a dependent step
  only when the step it needs has finished.
- If a worker seems stalled, inspect it with session_read and decide: send
  guidance, cancel and respawn, or escalate to the human.
- Keep the human informed with a short ledger in each status line (running /
  done / queued workers)."#;

/// Default concurrent-worker cap for a conductor that was never given one
/// (fresh start without `max_workers`, or a legacy session auto-upgraded).
pub const DEFAULT_MAX_WORKERS: usize = 10;

/// Claude permission-rule pattern matching every tool of the built-in
/// `conductor` MCP server. Auto-allowed for conductor runs that are NOT in
/// `bypassPermissions`, so orchestration calls (session_poll, session_wait…)
/// never raise a permission modal while file work stays gated.
pub const CONDUCTOR_TOOLS_ALLOW: &str = "mcp__conductor";

/// The full system framing a conductor run gets: the orchestration prompt plus
/// its worker cap. Injected on first launch AND on every resume (neither the
/// Claude SDK nor Codex persist an appended system prompt across a resume).
pub fn conductor_framing(max_workers: usize) -> String {
    format!(
        "{}\n\nYour worker cap for this session is {} concurrent workers.",
        CONDUCTOR_SYSTEM_PROMPT, max_workers
    )
}

/// The extra system framing a run launches/resumes with: its persisted role
/// instruction (workers) and/or the session framing (top-level runs), joined.
/// `None` when the run has neither.
pub fn run_framing(instruction: Option<&str>, launch: Option<&ConductorLaunch>) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(i) = instruction.map(str::trim).filter(|i| !i.is_empty()) {
        parts.push(i.to_string());
    }
    if let Some(c) = launch {
        parts.push(conductor_framing(c.max_workers));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

/// One-time framing seed for a resumed Codex thread that was never started with
/// it. Codex ignores `developerInstructions` (and `config.developer_instructions`)
/// on `thread/resume`, so the framing is prepended to that turn's prompt instead;
/// once it is in the thread history it persists, so this is sent only while
/// `runs.framing_seeded` is 0. Returns the block to prepend, or `None`.
pub fn codex_resume_seed(framing: Option<&str>, already_seeded: bool) -> Option<String> {
    if already_seeded {
        return None;
    }
    let framing = framing.map(str::trim).filter(|f| !f.is_empty())?;
    Some(format!(
        "<session-framing>\nThe following are standing instructions for this whole session \
(they apply to this and every later turn; do not reply to them directly):\n\n{}\n</session-framing>",
        framing
    ))
}

/// Remove a leading framing seed (see [`codex_resume_seed`]) from a user
/// message read back from a Codex rollout, so a reloaded transcript shows only
/// what the user typed. Text without a leading seed is returned unchanged.
pub fn strip_session_framing(text: &str) -> &str {
    const OPEN: &str = "<session-framing>";
    const CLOSE: &str = "</session-framing>";
    let t = text.trim_start();
    if !t.starts_with(OPEN) {
        return text;
    }
    match t.find(CLOSE) {
        Some(end) => t[end + CLOSE.len()..].trim_start(),
        None => text,
    }
}

/// What a launch/resume of a conductor run needs: the bearer token for the
/// loopback `conductor` MCP server and the cap baked into its framing.
#[derive(Debug, Clone)]
pub struct ConductorLaunch {
    pub token: String,
    pub max_workers: usize,
}

/// A live conductor session tracked in memory for the lifetime of the app run.
#[derive(Clone)]
pub struct ConductorSession {
    #[allow(dead_code)]
    pub conductor_run_id: String,
    pub project_id: String,
    #[allow(dead_code)]
    pub token: String,
    pub worker_ids: Vec<String>,
    pub max_workers: usize,
}

struct Inner {
    /// Port the loopback MCP server is bound to (0 until the server starts).
    port: u16,
    sessions: HashMap<String, ConductorSession>, // keyed by conductor_run_id
    token_index: HashMap<String, String>,        // token -> conductor_run_id
    /// Conductor ids with an auto-wake nudge in flight. Set when a finished
    /// worker wakes its idle conductor, cleared when that conductor's turn ends
    /// (its `result`, or `run:done`). Serializes a burst of workers finishing together into a
    /// single resume — the woken conductor polls ALL its workers, covering the
    /// rest — and prevents a second resume while the first turn is still running.
    waking: HashSet<String>,
    /// Conductors whose sidecar is mid-turn (a `system/init` seen, its `result`
    /// not yet). A conductor can stay `running` in the DB long after its turn
    /// ended (a backgrounded Bash keeps the sidecar alive), so the DB status alone
    /// can't tell "busy" from "idle but alive".
    turn_active: HashSet<String>,
    /// Wakes deferred while a conductor was mid-turn, delivered when that turn
    /// ends: conductor → {worker → that finish's `finished_at`}. Keyed per finish
    /// so a finish the conductor already saw itself mid-turn (`session_wait` /
    /// `session_poll` / …) is dropped instead of nudging it into a redundant turn.
    /// `FORCED_WAKE` marks a wake with no single finish behind it (a failed nudge).
    pending_wake: HashMap<String, HashMap<String, String>>,
    /// Finishes each conductor has observed through its own tools: conductor →
    /// {worker → `finished_at`}, or `CANCELLED_BY_CONDUCTOR` for a worker it is
    /// stopping itself. A finish matching this needs no wake.
    seen_finish: HashMap<String, HashMap<String, String>>,
    /// Sender for finished-run ids. The sidecar drain pushes every run's id here on
    /// `run:done`; a dedicated consumer task (started with the MCP server) performs
    /// the actual resume. This channel hop deliberately decouples the sidecar drain
    /// from `resume_run` — `resume_run` spawns a new drain, so a direct call would
    /// make the drain future's auto-traits cyclic and un-inferrable.
    wake_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
}

/// Managed Tauri state: the conductor registry + the MCP server's bound port.
#[derive(Clone)]
pub struct ConductorState {
    inner: Arc<Mutex<Inner>>,
    /// Serializes "count running workers → start one" so parallel
    /// `session_spawn` / resuming `session_send` calls can't both pass the cap.
    start_lock: Arc<tokio::sync::Mutex<()>>,
    /// Notified whenever any run finishes (run:done). `session_wait` and the
    /// SSE stream use this to wake immediately instead of polling at 400 ms.
    pub run_finished_notify: Arc<tokio::sync::Notify>,
}

impl Default for ConductorState {
    fn default() -> Self {
        Self::new()
    }
}

impl ConductorState {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                port: 0,
                sessions: HashMap::new(),
                token_index: HashMap::new(),
                waking: HashSet::new(),
                turn_active: HashSet::new(),
                pending_wake: HashMap::new(),
                seen_finish: HashMap::new(),
                wake_tx: None,
            })),
            start_lock: Arc::new(tokio::sync::Mutex::new(())),
            run_finished_notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    /// Hold while counting running workers and starting/resuming one, so the
    /// concurrent-worker cap check and the start are atomic.
    pub async fn lock_worker_start(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.start_lock.lock().await
    }

    pub fn set_port(&self, port: u16) {
        if let Ok(mut g) = self.inner.lock() {
            g.port = port;
        }
    }

    pub fn port(&self) -> u16 {
        self.inner.lock().map(|g| g.port).unwrap_or(0)
    }

    /// The URL a conductor run points its `conductor` MCP server at.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port())
    }

    /// Register a new conductor session and mint its bearer token.
    #[allow(dead_code)] // launches go through `reregister_session`; kept for tests
    pub fn register_session(
        &self,
        conductor_run_id: &str,
        project_id: &str,
        max_workers: usize,
    ) -> String {
        let token = mint_token();
        if let Ok(mut g) = self.inner.lock() {
            g.token_index
                .insert(token.clone(), conductor_run_id.to_string());
            g.sessions.insert(
                conductor_run_id.to_string(),
                ConductorSession {
                    conductor_run_id: conductor_run_id.to_string(),
                    project_id: project_id.to_string(),
                    token: token.clone(),
                    worker_ids: Vec::new(),
                    max_workers,
                },
            );
        }
        token
    }

    /// Resolve a bearer token to its conductor run id (auth check).
    pub fn resolve_token(&self, token: &str) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.token_index.get(token).cloned())
    }

    pub fn session(&self, conductor_run_id: &str) -> Option<ConductorSession> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.sessions.get(conductor_run_id).cloned())
    }

    /// Record a newly spawned worker under its conductor. `running` is how many
    /// of its workers are currently running — the cap limits concurrency only,
    /// so finished/cancelled workers don't count. Returns false when the
    /// conductor is unknown or already at its worker cap.
    pub fn add_worker(&self, conductor_run_id: &str, worker_id: &str, running: usize) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(s) = g.sessions.get_mut(conductor_run_id) {
                if running >= s.max_workers {
                    return false;
                }
                s.worker_ids.push(worker_id.to_string());
                return true;
            }
        }
        false
    }

    /// Update a live conductor's worker cap. Returns false when the conductor is
    /// unknown (never registered, or the app restarted without it). The new cap
    /// takes effect on the next `session_spawn` — `add_worker` reads it live under
    /// the lock — so it can be raised or lowered while the conductor is running.
    pub fn set_max_workers(&self, conductor_run_id: &str, max_workers: usize) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(s) = g.sessions.get_mut(conductor_run_id) {
                s.max_workers = max_workers;
                return true;
            }
        }
        false
    }

    /// Install the finished-run channel sender (called once when the MCP server's
    /// wake consumer task starts).
    pub fn set_wake_sender(&self, tx: tokio::sync::mpsc::UnboundedSender<String>) {
        if let Ok(mut g) = self.inner.lock() {
            g.wake_tx = Some(tx);
        }
    }

    /// Enqueue a finished run id for the wake consumer. A no-op before the consumer
    /// is installed. Never blocks and never calls `resume_run` itself — that keeps
    /// the sidecar drain's future free of a cyclic dependency on itself.
    ///
    /// Also notifies `run_finished_notify` so `session_wait` and the SSE stream
    /// wake up immediately instead of waiting out their poll interval.
    pub fn notify_run_finished(&self, run_id: String) {
        if let Ok(g) = self.inner.lock() {
            if let Some(tx) = g.wake_tx.as_ref() {
                let _ = tx.send(run_id);
            }
        }
        self.run_finished_notify.notify_waiters();
    }

    /// A tracked conductor's sidecar started a turn (`system/init`).
    pub fn turn_started(&self, conductor_run_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            if g.sessions.contains_key(conductor_run_id) {
                g.turn_active.insert(conductor_run_id.to_string());
            }
        }
    }

    /// A conductor's turn ended (its `result`, or its sidecar exited). Releases
    /// the auto-wake slot and returns whether a wake was deferred meanwhile, which
    /// the caller must now deliver.
    pub fn turn_ended(&self, conductor_run_id: &str) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            g.turn_active.remove(conductor_run_id);
            g.waking.remove(conductor_run_id);
            g.pending_wake
                .remove(conductor_run_id)
                .is_some_and(|p| !p.is_empty())
        } else {
            false
        }
    }

    /// If the conductor is mid-turn, record a deferred wake and return true; the
    /// caller then leaves it alone. `finish` is the worker + `finished_at` that
    /// triggered it (None when re-delivering a wake at turn end), so the
    /// conductor observing that finish mid-turn can cancel it. Checked under the
    /// same lock `turn_ended` takes, so a wake can't slip between "busy" and
    /// "turn just ended".
    pub fn defer_wake_if_busy(&self, conductor_run_id: &str, finish: Option<(&str, &str)>) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            if g.turn_active.contains(conductor_run_id) {
                let (worker, finished_at) = finish.unwrap_or((FORCED_WAKE, ""));
                g.pending_wake
                    .entry(conductor_run_id.to_string())
                    .or_default()
                    .insert(worker.to_string(), finished_at.to_string());
                return true;
            }
        }
        false
    }

    /// Defer a wake unconditionally (the nudge couldn't be delivered now, e.g.
    /// the sidecar is shutting down); the conductor's next turn end delivers it.
    pub fn defer_wake(&self, conductor_run_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.pending_wake
                .entry(conductor_run_id.to_string())
                .or_default()
                .insert(FORCED_WAKE.to_string(), String::new());
        }
    }

    /// The conductor saw `worker_id` finished (`finished_at`) through one of its
    /// own tools: that finish needs no wake, deferred or late.
    pub fn mark_finish_seen(&self, conductor_run_id: &str, worker_id: &str, finished_at: &str) {
        if let Ok(mut g) = self.inner.lock() {
            if g.seen_finish
                .get(conductor_run_id)
                .and_then(|m| m.get(worker_id))
                .map(String::as_str)
                == Some(CANCELLED_BY_CONDUCTOR)
            {
                // Its cancel exit is still on the way; keep swallowing that one.
                return;
            }
            if let Some(p) = g.pending_wake.get_mut(conductor_run_id) {
                if p.get(worker_id).map(String::as_str) == Some(finished_at) {
                    p.remove(worker_id);
                }
            }
            g.seen_finish
                .entry(conductor_run_id.to_string())
                .or_default()
                .insert(worker_id.to_string(), finished_at.to_string());
        }
    }

    /// The conductor is cancelling `worker_id` itself: the exit that follows must
    /// not wake it to report a stop it asked for.
    pub fn mark_cancelling(&self, conductor_run_id: &str, worker_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(p) = g.pending_wake.get_mut(conductor_run_id) {
                p.remove(worker_id);
            }
            g.seen_finish
                .entry(conductor_run_id.to_string())
                .or_default()
                .insert(worker_id.to_string(), CANCELLED_BY_CONDUCTOR.to_string());
        }
    }

    /// Undo `mark_cancelling` when the cancel failed and no exit will follow.
    pub fn clear_cancelling(&self, conductor_run_id: &str, worker_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            if let Some(m) = g.seen_finish.get_mut(conductor_run_id) {
                if m.get(worker_id).map(String::as_str) == Some(CANCELLED_BY_CONDUCTOR) {
                    m.remove(worker_id);
                }
            }
        }
    }

    /// Whether this worker finish needs no wake: the conductor already observed
    /// it, or it is the exit of a cancel the conductor issued (consumed here).
    pub fn take_finish_seen(
        &self,
        conductor_run_id: &str,
        worker_id: &str,
        finished_at: &str,
    ) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let Some(m) = g.seen_finish.get_mut(conductor_run_id) else {
            return false;
        };
        match m.get(worker_id).map(String::as_str) {
            Some(CANCELLED_BY_CONDUCTOR) => {
                m.remove(worker_id);
                true
            }
            Some(seen) => seen == finished_at,
            None => false,
        }
    }

    /// Claim the auto-wake slot for an idle conductor and mark it busy at once, so
    /// a second worker finishing before the nudge's `system/init` arrives defers
    /// instead of sending a duplicate nudge.
    pub fn begin_wake_turn(&self, conductor_run_id: &str) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            if !g.waking.insert(conductor_run_id.to_string()) {
                return false;
            }
            g.turn_active.insert(conductor_run_id.to_string());
            true
        } else {
            false
        }
    }

    /// Whether `worker_id` belongs to `conductor_run_id` (scoping check).
    pub fn owns_worker(&self, conductor_run_id: &str, worker_id: &str) -> bool {
        self.session(conductor_run_id)
            .map(|s| s.worker_ids.iter().any(|w| w == worker_id))
            .unwrap_or(false)
    }

    /// Restore a conductor session on app startup with its known workers. Mints a
    /// fresh token (the old one died with the previous process). Used to
    /// re-establish worker ownership so a resumed conductor keeps control.
    pub fn reregister_session(
        &self,
        conductor_run_id: &str,
        project_id: &str,
        max_workers: usize,
        worker_ids: Vec<String>,
    ) -> String {
        let token = mint_token();
        if let Ok(mut g) = self.inner.lock() {
            g.token_index
                .insert(token.clone(), conductor_run_id.to_string());
            g.sessions.insert(
                conductor_run_id.to_string(),
                ConductorSession {
                    conductor_run_id: conductor_run_id.to_string(),
                    project_id: project_id.to_string(),
                    token: token.clone(),
                    worker_ids,
                    max_workers,
                },
            );
        }
        token
    }

    /// Forget a deleted run: drop its conductor session and EVERY token minted
    /// for it (so a still-running sidecar can no longer drive anything), its
    /// wake bookkeeping, and its id from any conductor's worker list.
    pub fn unregister_session(&self, run_id: &str) {
        if let Ok(mut g) = self.inner.lock() {
            g.sessions.remove(run_id);
            g.token_index.retain(|_, owner| owner != run_id);
            g.waking.remove(run_id);
            g.turn_active.remove(run_id);
            g.pending_wake.remove(run_id);
            g.seen_finish.remove(run_id);
            for s in g.sessions.values_mut() {
                s.worker_ids.retain(|w| w != run_id);
            }
        }
    }

    /// Look up the current bearer token for a conductor (needed to re-inject the
    /// `conductor` MCP server when a conductor run is resumed).
    pub fn token_for(&self, conductor_run_id: &str) -> Option<String> {
        self.session(conductor_run_id).map(|s| s.token)
    }
}

/// Add the built-in `conductor` MCP server (Streamable HTTP, loopback) to an
/// already-resolved MCP map. Only injected for conductor runs. A user server
/// literally named `conductor` takes precedence.
///
/// The bearer token is not in the config: the CLI fetches the header from the
/// broker, which hands a run only its own session's token (see
/// `runs::broker::mcp_creds`).
pub fn with_conductor(
    mcp: serde_json::Value,
    base_url: &str,
    launch: &crate::commands::mcp::McpLaunch,
) -> serde_json::Value {
    insert_conductor(mcp, base_url, launch, "claude")
}

fn insert_conductor(
    mcp: serde_json::Value,
    base_url: &str,
    launch: &crate::commands::mcp::McpLaunch,
    engine: &str,
) -> serde_json::Value {
    let mut map = match mcp {
        serde_json::Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    map.entry("conductor".to_string()).or_insert_with(|| {
        let mut cfg = serde_json::json!({ "type": "http", "url": base_url });
        launch.set_headers_helper(
            &mut cfg,
            engine,
            crate::runs::broker::mcp_creds::CONDUCTOR_SERVER,
        );
        cfg
    });
    serde_json::Value::Object(map)
}

/// Codex flavour of [`with_conductor`]: same loopback server, plus
/// `default_tools_approval_mode = "approve"` so the conductor's own `session_*`
/// calls never stop on an approval prompt (Codex otherwise asks per MCP call
/// under the `untrusted`/`on-request` policies). The sidecar maps both keys to
/// `-c mcp_servers.conductor.*` overrides. Kept out of the Claude map, whose MCP
/// config schema has no such key.
pub fn with_conductor_codex(
    mcp: serde_json::Value,
    base_url: &str,
    launch: &crate::commands::mcp::McpLaunch,
) -> serde_json::Value {
    let mut mcp = insert_conductor(mcp, base_url, launch, "codex");
    if let Some(cfg) = mcp.get_mut("conductor").and_then(|c| c.as_object_mut()) {
        // Only tag our own server — a user server named `conductor` wins above
        // and must keep its configured behavior.
        let ours = cfg.get("url").and_then(|u| u.as_str()) == Some(base_url);
        if ours {
            cfg.entry("default_tools_approval_mode".to_string())
                .or_insert_with(|| serde_json::Value::String("approve".to_string()));
        }
    }
    mcp
}

/// `pending_wake` key for a wake not tied to one worker finish (a nudge that
/// failed and must be retried at the next turn end). Never a real run id.
const FORCED_WAKE: &str = "*forced*";
/// `seen_finish` value for a worker the conductor is cancelling: swallow the
/// exit that follows, whatever its `finished_at`.
const CANCELLED_BY_CONDUCTOR: &str = "*cancelled*";

fn mint_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(conductor: &str) -> ConductorState {
        let cst = ConductorState::new();
        cst.register_session(conductor, "project", 4);
        cst
    }

    #[test]
    fn wake_during_turn_is_deferred_then_delivered_at_turn_end() {
        let cst = state_with("c1");
        cst.turn_started("c1");
        assert!(
            cst.defer_wake_if_busy("c1", Some(("w1", "t1"))),
            "mid-turn conductor must defer"
        );
        assert!(
            cst.turn_ended("c1"),
            "turn end must hand back the deferred wake"
        );
        assert!(!cst.turn_ended("c1"), "a deferred wake is delivered once");
    }

    #[test]
    fn idle_alive_conductor_is_woken_once_per_turn() {
        let cst = state_with("c1");
        // Turn ended, sidecar still alive: not busy, so the wake goes through.
        assert!(!cst.defer_wake_if_busy("c1", Some(("w1", "t1"))));
        assert!(cst.begin_wake_turn("c1"));
        // A second worker finishing before the nudge's init defers instead of
        // sending a duplicate nudge.
        assert!(cst.defer_wake_if_busy("c1", Some(("w1", "t1"))));
        assert!(!cst.begin_wake_turn("c1"));
        // The nudged turn ends → slot released, deferred wake delivered.
        assert!(cst.turn_ended("c1"));
        assert!(cst.begin_wake_turn("c1"));
    }

    #[test]
    fn a_finish_the_conductor_already_saw_mid_turn_does_not_wake_it() {
        let cst = state_with("c1");
        cst.turn_started("c1");
        // Worker finishes while the conductor blocks in session_wait…
        assert!(cst.defer_wake_if_busy("c1", Some(("w1", "t1"))));
        // …and session_wait hands that same finish back to it.
        cst.mark_finish_seen("c1", "w1", "t1");
        assert!(
            !cst.turn_ended("c1"),
            "no redundant nudge for an observed finish"
        );
    }

    #[test]
    fn an_unseen_finish_still_wakes_after_another_was_seen() {
        let cst = state_with("c1");
        cst.turn_started("c1");
        assert!(cst.defer_wake_if_busy("c1", Some(("w1", "t1"))));
        assert!(cst.defer_wake_if_busy("c1", Some(("w2", "t2"))));
        cst.mark_finish_seen("c1", "w1", "t1");
        // An older finish of w2 being seen doesn't cover its new one.
        cst.mark_finish_seen("c1", "w2", "t0");
        assert!(cst.turn_ended("c1"));
    }

    #[test]
    fn a_finish_seen_before_its_notification_is_skipped_once_per_finish() {
        let cst = state_with("c1");
        cst.mark_finish_seen("c1", "w1", "t1");
        assert!(cst.take_finish_seen("c1", "w1", "t1"));
        // The worker's next turn finishes later: a new finish, so it wakes.
        assert!(!cst.take_finish_seen("c1", "w1", "t2"));
    }

    #[test]
    fn a_cancel_the_conductor_issued_swallows_exactly_its_exit() {
        let cst = state_with("c1");
        cst.mark_cancelling("c1", "w1");
        // Polling the cancelled worker mid-way doesn't replace the marker.
        cst.mark_finish_seen("c1", "w1", "t-cancel");
        assert!(cst.take_finish_seen("c1", "w1", "t-exit"));
        assert!(!cst.take_finish_seen("c1", "w1", "t-later"));

        cst.mark_cancelling("c1", "w2");
        cst.clear_cancelling("c1", "w2");
        assert!(!cst.take_finish_seen("c1", "w2", "t"));
    }

    #[test]
    fn a_failed_nudge_is_always_redelivered() {
        let cst = state_with("c1");
        cst.defer_wake("c1");
        cst.mark_finish_seen("c1", "w1", "t1");
        assert!(cst.turn_ended("c1"));
    }

    fn launch() -> crate::commands::mcp::McpLaunch {
        crate::commands::mcp::McpLaunch {
            node_bin: "/bin/node".into(),
            launcher: "/shims/devdy-mcp-launch.mjs".into(),
            broker_sock: "/tmp/b.sock".into(),
            project_id: "p".into(),
            run_id: "c1".into(),
            browser: None,
            lazy_script: None,
        }
    }

    #[test]
    fn codex_conductor_server_auto_approves_and_fetches_token_from_broker() {
        let base = "http://127.0.0.1:4242/mcp";
        let mcp = with_conductor_codex(serde_json::json!({}), base, &launch());
        let c = &mcp["conductor"];
        assert_eq!(c["type"], "http");
        assert_eq!(c["url"], base);
        assert!(c.get("headers").is_none(), "no bearer in the config");
        assert_eq!(
            c["devdy_headers_helper"],
            serde_json::json!([
                "/bin/node",
                "/shims/devdy-mcp-launch.mjs",
                "headers",
                "@conductor"
            ])
        );
        assert_eq!(c["default_tools_approval_mode"], "approve");
    }

    #[test]
    fn claude_conductor_server_uses_a_headers_helper() {
        let mcp = with_conductor(serde_json::json!({}), "http://127.0.0.1:1/mcp", &launch());
        let c = &mcp["conductor"];
        assert!(c.get("headers").is_none(), "no bearer in the config");
        assert_eq!(
            c["headersHelper"],
            "DEVDY_BROKER_SOCK='/tmp/b.sock' DEVDY_PROJECT_ID='p' DEVDY_RUN_ID='c1' \
             '/bin/node' '/shims/devdy-mcp-launch.mjs' 'headers' '@conductor'"
        );
    }

    #[test]
    fn codex_conductor_keeps_user_server_named_conductor_untouched() {
        let user = serde_json::json!({ "conductor": { "type": "stdio", "command": "x" } });
        let mcp = with_conductor_codex(user, "http://127.0.0.1:1/mcp", &launch());
        assert_eq!(mcp["conductor"]["command"], "x");
        assert!(mcp["conductor"]
            .get("default_tools_approval_mode")
            .is_none());
    }

    #[test]
    fn framing_includes_prompt_and_cap() {
        let f = conductor_framing(7);
        assert!(f.starts_with(CONDUCTOR_SYSTEM_PROMPT));
        assert!(f.contains("7 concurrent workers"));
    }

    #[test]
    fn framing_is_hybrid_not_delegate_only() {
        let p = CONDUCTOR_SYSTEM_PROMPT;
        // Every session is a conductor: it must work directly by default…
        assert!(p.contains("do the work yourself, directly"));
        assert!(!p.contains("You do not do the implementation work yourself"));
        assert!(!p.contains("CONDUCTOR"));
        // …while keeping the full control-plane guidance.
        for needle in [
            "session_spawn(",
            "session_wait(",
            "session_poll(",
            "session_read(",
            "session_send(",
            "session_cancel(",
            "waited_human",
            "awaiting_permission",
            "memory_warning",
            "memory_pressure",
            "AUTOMATICALLY RESUMED",
            "max-worker limit",
        ] {
            assert!(p.contains(needle), "framing lost: {needle}");
        }
    }

    #[test]
    fn run_framing_joins_instruction_and_session_framing() {
        let launch = ConductorLaunch {
            token: "t".into(),
            max_workers: 3,
        };
        assert_eq!(run_framing(None, None), None);
        assert_eq!(run_framing(Some("  "), None), None);
        assert_eq!(
            run_framing(Some("You are a reviewer."), None).as_deref(),
            Some("You are a reviewer.")
        );
        let both = run_framing(Some("Role X"), Some(&launch)).unwrap();
        assert!(both.starts_with("Role X\n\n"));
        assert!(both.ends_with(&conductor_framing(3)));
    }

    #[test]
    fn codex_resume_seed_only_when_not_yet_seeded() {
        assert_eq!(codex_resume_seed(Some("F"), true), None);
        assert_eq!(codex_resume_seed(None, false), None);
        assert_eq!(codex_resume_seed(Some(" "), false), None);
        let seed = codex_resume_seed(Some("FRAMING-XYZ"), false).unwrap();
        assert!(seed.starts_with("<session-framing>\n"));
        assert!(seed.ends_with("\nFRAMING-XYZ\n</session-framing>"));
    }

    #[test]
    fn strip_session_framing_removes_only_a_leading_seed() {
        let seed = codex_resume_seed(Some("FRAMING"), false).unwrap();
        assert_eq!(strip_session_framing(&format!("{seed}\n\nhello")), "hello");
        assert_eq!(strip_session_framing(&seed), "");
        assert_eq!(strip_session_framing("plain text"), "plain text");
        // Not leading → user content, kept verbatim.
        let mid = format!("see this: {seed}");
        assert_eq!(strip_session_framing(&mid), mid);
        // Unterminated → kept verbatim rather than swallowing the message.
        assert_eq!(
            strip_session_framing("<session-framing> oops"),
            "<session-framing> oops"
        );
    }

    #[test]
    fn unregister_revokes_every_token_and_worker_links() {
        let cst = ConductorState::new();
        let t1 = cst.register_session("c1", "p", 4);
        // A restart-style re-registration mints a second token for the same run.
        let t2 = cst.reregister_session("c1", "p", 4, vec!["w1".into()]);
        let other = cst.register_session("c2", "p", 4);
        assert!(cst.add_worker("c2", "c1-orphan", 0));
        cst.turn_started("c1");
        cst.unregister_session("c1");
        assert!(cst.session("c1").is_none());
        assert!(cst.resolve_token(&t1).is_none() && cst.resolve_token(&t2).is_none());
        assert!(!cst.defer_wake_if_busy("c1", Some(("w1", "t1"))));
        assert_eq!(cst.resolve_token(&other).as_deref(), Some("c2"));
        // Deleting a worker detaches it from its conductor.
        cst.unregister_session("c1-orphan");
        assert!(!cst.owns_worker("c2", "c1-orphan"));
    }

    #[test]
    fn worker_cap_counts_only_running_workers() {
        let cst = ConductorState::new();
        cst.register_session("c", "p", 2);
        assert!(cst.add_worker("c", "w1", 0));
        assert!(cst.add_worker("c", "w2", 1));
        assert!(!cst.add_worker("c", "w3", 2));
        // w1/w2 finished → 0 running: a third (and fourth) spawn fits.
        assert!(cst.add_worker("c", "w3", 0));
        assert!(cst.add_worker("c", "w4", 1));
        assert!(cst.owns_worker("c", "w1") && cst.owns_worker("c", "w4"));
    }

    #[test]
    fn untracked_runs_never_become_busy() {
        let cst = ConductorState::new();
        cst.turn_started("plain-run");
        assert!(!cst.defer_wake_if_busy("plain-run", None));
    }
}
