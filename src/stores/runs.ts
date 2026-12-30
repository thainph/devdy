import { defineStore } from 'pinia'
import { invoke } from '@/lib/tauri'
import { ref, reactive, computed } from 'vue'
import type { ImageAttachment } from '@/lib/streamEvents'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import { reconcileById, shallowEqualRecord } from '@/lib/reconcileRows'

/**
 * Fingerprint of the file(s) backing a run's log, from `get_run_log_revision`.
 *
 * `transcript_*` matters for mirrored Claude/Codex sessions: those can be
 * continued outside Devdy (the CLI, the IDE extension), and the conventional
 * `.devdy/runs/<id>.log` would NOT change when that happens. Watching only the
 * target file's own size/mtime would silently serve a stale log.
 */
export interface RunLogRevision {
  source: 'conventional' | 'transcript' | 'output' | null
  path: string | null
  size: number
  /** Nanoseconds. Second resolution is too coarse for a streaming run. */
  mtime_ns: number
  transcript_size: number | null
  transcript_mtime_ns: number | null
  /** Identity of the file at `path` (its inode): a fresh run start replaces
   *  the log with a new file, so offsets into the old one no longer apply. */
  file_id?: number | null
}

export interface RunLogPage {
  /** Complete records, oldest first — never a partial line. */
  records: string[]
  /** Byte offset the first record starts at; pass back as `before` to go older. */
  cursor: number
  has_more: boolean
  /** The `system` init record, present when the window doesn't reach the file top. */
  preamble: string | null
  revision: RunLogRevision
}

/**
 * Where a viewer picks up a run's transcript (`attach_run_log`). Live: every
 * `run:events` / `run:output` of the run stamped `seq` or lower is covered by
 * `page` (the run's own log up to byte `end`); apply only later ones. Not live:
 * the run is finished — read it from disk, no live event follows.
 */
export type RunAttach =
  | { live: true; seq: number; end: number; page: RunLogPage }
  | { live: false; seq: null; end: null; page: null }

/** Level of a line written to a run's log by `append_run_log_line`. */
export type RunLogLineLevel = 'error' | 'warn' | 'info' | 'debug'

/**
 * What `append_run_log_line` did. `live`: the run is live and the line also
 * went out as a stamped `run:output`, so its listeners show it from there.
 * Otherwise nothing streams it: show `line` (as logged — one line, credentials
 * masked) yourself.
 */
export interface AppendedRunLogLine {
  live: boolean
  line: string
}

/** True when two fingerprints describe the same bytes, so a re-read is pointless. */
export function sameRunLogRevision(
  a: RunLogRevision | null,
  b: RunLogRevision | null,
): boolean {
  if (!a || !b) return false
  return (
    a.source === b.source &&
    a.path === b.path &&
    a.size === b.size &&
    a.mtime_ns === b.mtime_ns &&
    a.transcript_size === b.transcript_size &&
    a.transcript_mtime_ns === b.transcript_mtime_ns &&
    (a.file_id ?? null) === (b.file_id ?? null)
  )
}

export interface RunRecord {
  id: string
  project_id: string
  repo_id: string | null
  run_type: string
  ref_number: number | null
  status: 'fetched' | 'running' | 'done' | 'failed' | 'cancelled' | 'interrupted'
  engine: string
  /**
   * Model the run last executed with. Null until the run has started, or when the
   * engine used its own default. Read-only display; use `model_pin` for the next run.
   */
  model: string | null
  /**
   * Model pinned for this session's next start/resume. Null = follow Settings.
   * Set via `set_run_model_pin`; must be a model from the run's own engine.
   */
  model_pin?: string | null
  input_path: string | null
  output_path: string | null
  session_id: string | null
  claude_account_id: string | null
  started_at: string | null
  finished_at: string | null
  created_at: string
  /**
   * Last time the session was worked on — start/resume, a follow-up turn, a
   * finished turn, or a transcript touched by the CLI outside Devdy. `list_runs`
   * always fills it (COALESCE on the backend); the single-run endpoints may
   * return null, so read it through `runActivityAt`.
   */
  last_activity_at: string | null
  title: string | null
  pinned: boolean
  /**
   * 1-based position inside the project's pinned group — the manual
   * (drag-and-drop) order, never activity. 0 when unpinned.
   */
  pin_order?: number
  /**
   * Protected sessions are skipped by "Clear all" so an important session
   * survives a bulk cleanup. Independent of `pinned` (which only sorts to top).
   */
  protected: boolean
  /**
   * Orchestration role: 'conductor' for a session that drives worker sessions,
   * null/undefined for an ordinary session or an issue/PR run. Only `list_runs`
   * fills it; single-run endpoints return null. Lets the History list flag a
   * conductor without a per-row lookup.
   */
  role?: string | null
  /**
   * Id of the conductor run that spawned this session, when it is a worker.
   * null/undefined for standalone sessions, conductors, and issue/PR runs. Lets
   * the History list nest workers under their conductor.
   */
  conductor_run_id?: string | null
  /** Branch of the worktree the session works in; null/undefined in the project root. Only `list_runs` fills it. */
  worktree_branch?: string | null
  /** The fetched issue/PR's own title; null for sessions. Filled by fetch/refetch/`list_runs`. */
  ref_title?: string | null
  /** The fetched issue/PR's author login; null for sessions or when unknown. */
  ref_author?: string | null
  /** Finished after the user last saw it (`seen_at`); only `list_runs` fills it. */
  unread?: boolean
  /** Codex account id used for the run; SET NULL when that account is deleted. Added by W2. */
  codex_account_id?: string | null
  /** Codex account id of the original session (never NULLed; for resume). Added by W2. */
  codex_account_origin?: string | null
}

/**
 * The timestamp the History list sorts and labels by. Mirrors the backend's
 * COALESCE so a record from an endpoint that doesn't compute it still lands in
 * the right place instead of falling back to the epoch.
 */
export function runActivityAt(run: RunRecord): string {
  return run.last_activity_at ?? run.finished_at ?? run.started_at ?? run.created_at
}

/**
 * History order, same as the backend: pinned first in their manual order (so
 * activity never moves them), then the rest by last activity desc.
 */
function compareRuns(a: RunRecord, b: RunRecord): number {
  if (!!a.pinned !== !!b.pinned) return a.pinned ? -1 : 1
  if (a.pinned) {
    const byOrder = (a.pin_order ?? 0) - (b.pin_order ?? 0)
    if (byOrder) return byOrder
  }
  return runActivityAt(b).localeCompare(runActivityAt(a))
}

export interface RunOutput {
  run_id: string
  line: string
  is_stderr: boolean
  /** Diagnostic level for codex tracing/notes: error|warn|info|debug|trace. Absent for plain output. */
  level?: string
}

export interface ProjectEntry {
  path: string
  is_dir: boolean
}

export interface FileContent {
  path: string
  content: string
  truncated: boolean
}

export interface DirEntry {
  name: string
  path: string
  is_dir: boolean
  /** Covered by .gitignore — still listed, shown dimmed in the tree. */
  ignored: boolean
}

export interface HandoffResult {
  run: RunRecord
  context_path: string
}


export const useRunsStore = defineStore('runs', () => {
  const runs = ref<RunRecord[]>([])
  const loading = ref(false)
  // The project whose runs currently occupy the shared `runs` array. This is a
  // single global list (one project at a time), so with the multi-project tabs
  // feature a background project's run finishing must NOT refetch over the
  // foreground project's list — callers gate on this id to avoid clobbering the
  // view of whatever project is on screen.
  const loadedProjectId = ref<string | null>(null)

  // Metadata for every run we've loaded this session, keyed by run id and kept
  // across project switches. The `runs` array only ever holds ONE project's
  // runs (it gets replaced on every tab switch), so app-wide surfaces like the
  // tray / tabs can't rely on it to label a background project's run. They
  // read titles from this accumulated cache instead.
  const runMeta = reactive(new Map<string, RunRecord>())

  // Only touch entries whose data changed, patching them in place: a blanket
  // `set` per row re-triggered every reader (tray, dock, notifier) on each
  // background refetch even when nothing moved.
  function rememberRuns(list: RunRecord[]) {
    for (const r of list) {
      const cur = runMeta.get(r.id)
      if (!cur) runMeta.set(r.id, r)
      else if (!shallowEqualRecord(cur, r)) Object.assign(cur, r)
    }
  }

  // Swap in a fresh list while reusing (and patching) the rows already on
  // screen; the array itself is only replaced when membership/order changed.
  // `runs` stays a deep ref: callers (setLocalRunStatus, touchRun, rename…)
  // mutate rows in place and rely on that being reactive.
  function applyRuns(next: RunRecord[]) {
    const rows = reconcileById(runs.value, next)
    if (rows) runs.value = rows
  }

  /**
   * Fold a fresh `list_runs` result into the on-screen list WITHOUT reordering
   * rows the user can already see: background refetches (a run finishing, the
   * transcript watcher, a worker spawn) only update each row's data in place,
   * so the History list doesn't jump around while sessions are running. Rows
   * new to the list are slotted in at their sorted position. The order is only
   * re-sorted by user actions (`touchRun`, pin toggle, `sortRuns`) or a fresh
   * load of the project.
   */
  function mergeKeepingOrder(list: RunRecord[]): RunRecord[] {
    const byId = new Map(list.map(r => [r.id, r]))
    const merged = runs.value.flatMap(r => byId.get(r.id) ?? [])
    const known = new Set(merged.map(r => r.id))
    for (const r of list) {
      if (known.has(r.id)) continue
      const at = merged.findIndex(x => compareRuns(r, x) < 0)
      merged.splice(at === -1 ? merged.length : at, 0, r)
    }
    return merged
  }

  /**
   * `keepOrder` (default): when this project's list is already loaded, keep the
   * current row order (see `mergeKeepingOrder`). Pass false to take the
   * backend's freshly sorted order, e.g. when the History view (re)opens.
   */
  async function fetchRuns(project_id: string, opts: { keepOrder?: boolean } = {}) {
    const keepOrder = (opts.keepOrder ?? true) && loadedProjectId.value === project_id
    // A same-project refresh keeps the rows on screen, so skip the "Loading…"
    // swap that would blank the list on every background refetch.
    if (!keepOrder) loading.value = true
    try {
      const list = await invoke<RunRecord[]>('list_runs', { projectId: project_id })
      applyRuns(keepOrder && loadedProjectId.value === project_id ? mergeKeepingOrder(list) : list)
      loadedProjectId.value = project_id
      rememberRuns(runs.value)
    } finally {
      loading.value = false
    }
  }

  /**
   * True when the frozen on-screen order no longer matches the activity order
   * (e.g. a session was continued from the CLI or Remote Control). Only
   * top-level rows count — workers render nested under their conductor.
   */
  const orderStale = computed(() => {
    const top = runs.value.filter(r => !r.conductor_run_id)
    return top.some((r, i) => i > 0 && compareRuns(top[i - 1], r) > 0)
  })

  /**
   * Refresh `runMeta` for a project. `list_runs` is the only endpoint that fills
   * `role` and `conductor_run_id`, so app-wide surfaces (the tray, workspace tabs)
   * need this to learn a freshly-spawned worker's conductor before they can group
   * it. For a BACKGROUND project this must not clobber whatever project the user
   * is currently viewing, so it only folds the result into `runMeta`.
   *
   * When the project IS the one on screen, it also replaces the foreground `runs`
   * array in place — but WITHOUT toggling `loading`, so RunView's History tree
   * (and a conductor's expand chevron) picks up freshly-spawned workers at once
   * instead of only after a later `fetchRuns`. A full `fetchRuns` can't be used
   * here: its `loading` flash blanks the whole session list to "Loading…" on
   * every spawn, which flickers badly when a conductor spawns a batch of workers.
   */
  async function refreshMeta(project_id: string) {
    const list = await invoke<RunRecord[]>('list_runs', { projectId: project_id })
    rememberRuns(list)
    if (project_id === loadedProjectId.value) applyRuns(mergeKeepingOrder(list))
  }

  /**
   * A conductor may spawn workers in OTHER projects, so `refreshMeta` of the
   * worker's project never returns the conductor row. Load the conductor's own
   * project into `runMeta` so surfaces keyed by project (dock, workspace tabs)
   * file the worker under its conductor's project instead of the worker's.
   */
  async function ensureConductorMeta(workerRunId: string) {
    const parentId = runMeta.get(workerRunId)?.conductor_run_id
    if (!parentId || runMeta.has(parentId)) return
    const d = await invoke<{ session: { project_id: string } | null }>('get_conductor_detail', {
      conductorRunId: parentId,
    })
    if (d.session?.project_id) await refreshMeta(d.session.project_id)
  }

  async function fetchIssue(
    project_id: string,
    repo_id: string,
    issue_number: number,
    github_account_id?: string,
  ): Promise<RunRecord> {
    return invoke<RunRecord>('fetch_issue', {
      projectId: project_id,
      repoId: repo_id,
      issueNumber: issue_number,
      githubAccountId: github_account_id ?? null,
    })
  }

  async function fetchPr(
    project_id: string,
    repo_id: string,
    pr_number: number,
    linked_issue?: number,
    allow_missing_issue?: boolean,
    title?: string,
    github_account_id?: string,
  ): Promise<RunRecord> {
    return invoke<RunRecord>('fetch_pr', {
      projectId: project_id,
      repoId: repo_id,
      prNumber: pr_number,
      linkedIssue: linked_issue ?? null,
      allowMissingIssue: allow_missing_issue ?? false,
      title: title ?? null,
      githubAccountId: github_account_id ?? null,
    })
  }

  async function startRun(
    run_id: string,
    permission_mode_override?: string,
    prompt_override?: string,
    images?: ImageAttachment[],
    override_budget?: boolean,
  ): Promise<void> {
    await invoke('start_run', {
      payload: {
        run_id,
        permission_mode_override: permission_mode_override ?? null,
        prompt_override: prompt_override ?? null,
        images: images ?? [],
        override_budget: override_budget ?? false,
      },
    })
    touchRun(run_id)
  }

  /** Permission requests a live run is still blocked on (for listener recovery). */
  async function listPendingPermissions(run_id: string): Promise<PermissionRequest[]> {
    return invoke<PermissionRequest[]>('list_pending_permissions', { runId: run_id })
  }

  /** Ids of every run whose sidecar is still alive in the backend. */
  async function listLiveRuns(): Promise<string[]> {
    return invoke<string[]>('list_live_runs')
  }

  async function respondPermission(
    run_id: string,
    request_id: string,
    decision: 'allow' | 'deny' | 'ask',
    reason?: string,
    extra?: { answers?: Record<string, string>; response?: string; remember?: boolean },
  ): Promise<void> {
    await invoke('respond_permission', {
      payload: {
        run_id,
        request_id,
        decision,
        reason: reason ?? null,
        answers: extra?.answers ?? null,
        response: extra?.response ?? null,
        // "Always" — lets an engine with its own session approval cache (codex)
        // stop re-asking instead of round-tripping to the UI every time.
        remember: extra?.remember ?? false,
      },
    })
  }

  /**
   * Send a follow-up to a live run. Should its turn end under the send, the
   * backend resumes the run for it once that turn is over, with `resume`'s
   * permission mode / model (default: the settings' mode, the run's model).
   * Rejects with `INPUT_QUEUED…` when the session isn't reading its input yet:
   * the message is still delivered, in order.
   */
  async function sendUserMessage(
    run_id: string,
    content: string,
    images?: ImageAttachment[],
    override_budget?: boolean,
    resume?: { permissionMode?: string },
  ): Promise<void> {
    await invoke('send_user_message', {
      payload: {
        run_id,
        content,
        images: images ?? [],
        override_budget: override_budget ?? false,
        resume_permission_mode: resume?.permissionMode ?? null,
      },
    })
    touchRun(run_id)
  }

  async function endRunInput(run_id: string): Promise<void> {
    await invoke('end_run_input', { runId: run_id })
  }

  async function rerunRun(run_id: string): Promise<RunRecord> {
    return invoke<RunRecord>('rerun_run', { runId: run_id })
  }

  // Re-fetch fresh PR/issue content from GitHub and overwrite the run's input
  // markdown in place. The AI output/session are preserved. Returns the run.
  async function refetchRun(run_id: string): Promise<RunRecord> {
    return invoke<RunRecord>('refetch_run', { runId: run_id })
  }

  async function cancelRun(run_id: string): Promise<void> {
    await invoke('cancel_run', { runId: run_id })
  }

  /**
   * Whole log as one string. Real logs reach ~29MB, so this is deliberately NOT
   * the path the run viewer takes any more — use `getRunLogPage`. Kept for the
   * few actions that genuinely need everything at once (plain-text export, the
   * "files changed" scan), which load it on demand and drop it again.
   */
  async function getRunLog(run_id: string): Promise<string> {
    const result = await invoke<{ content: string }>('get_run_log', { runId: run_id })
    return result.content
  }

  /**
   * Cheap "did this log change?" fingerprint — no file read, no session upsert.
   * Compare with `sameRunLogRevision` before paying for a real read.
   */
  async function getRunLogRevision(run_id: string): Promise<RunLogRevision> {
    return invoke<RunLogRevision>('get_run_log_revision', { runId: run_id })
  }

  /**
   * Every tool call in the run that touched a file, pruned to just the fields
   * the "files changed" list reads. Scanned in Rust so the whole log never
   * crosses IPC — see `get_run_tool_records`.
   */
  async function getRunToolRecords(run_id: string): Promise<string[]> {
    const r = await invoke<{ records: string[] }>('get_run_tool_records', { runId: run_id })
    return r.records
  }

  /**
   * The run's `Bash` / `BashOutput` calls and their results (output capped to
   * its first and last 16 KB) with each record's timestamp, as Claude-shaped
   * records for `parseStreamLogWindow`. Scanned in Rust like
   * `getRunToolRecords`; backs the Bash commands panel of a persisted run.
   */
  async function getRunBashRecords(run_id: string): Promise<{ offset: number; json: string }[]> {
    const r = await invoke<{ records: { offset: number; json: string }[] }>('get_run_bash_records', { runId: run_id })
    return r.records
  }

  async function getRunToolResult(run_id: string, tool_use_id: string): Promise<string> {
    return invoke<string>('get_run_tool_result', { runId: run_id, toolUseId: tool_use_id })
  }

  /**
   * Every `type: "user"` prompt in the run, pruned to just text/image stubs,
   * each with the byte offset it starts at (so the viewer can jump straight to
   * it with a forward read). Scanned in Rust so the whole log never crosses IPC
   * — see `get_run_user_records`. Backs the turn navigator, which has to list
   * every prompt even though the viewer only loads a window.
   */
  async function getRunUserRecords(run_id: string): Promise<{ offset: number; json: string }[]> {
    const r = await invoke<{ records: { offset: number; json: string }[] }>('get_run_user_records', { runId: run_id })
    return r.records
  }

  /**
   * One window of records reading FORWARD from `after` (a cursor from a previous
   * read). Pairs with `getRunLogPage` (which reads backward) to append as the
   * reader scrolls down and to load a fresh window at a jumped-to byte offset.
   * `until` stops at that byte offset (catching up to an `attachRunLog` point).
   */
  async function getRunLogForward(run_id: string, after: number, limit?: number, until?: number): Promise<RunLogPage> {
    return invoke<RunLogPage>('get_run_log_forward', { runId: run_id, after, until, limit })
  }

  /**
   * One window of log records, newest last. Omit `before` for the newest page;
   * pass a previous response's `cursor` to walk backwards.
   */
  async function getRunLogPage(
    run_id: string,
    before?: number,
    limit?: number,
  ): Promise<RunLogPage> {
    return invoke<RunLogPage>('get_run_log_page', { runId: run_id, before, limit })
  }

  /**
   * Start following a run on screen: the backend flushes what the run has
   * emitted and persisted so far and returns where the live stream continues
   * (see `RunAttach`). Listen to the run's events BEFORE calling this.
   */
  async function attachRunLog(run_id: string, limit?: number): Promise<RunAttach> {
    return invoke<RunAttach>('attach_run_log', { runId: run_id, limit })
  }

  /**
   * Write a line only the UI produced (a failed permission answer, a failed
   * send) to the run's log, in order with its stream, so reopening the run or a
   * resume has it too. `error` reads back as an error entry. See
   * `AppendedRunLogLine` for who shows it.
   */
  async function appendRunLogLine(run_id: string, level: RunLogLineLevel, text: string): Promise<AppendedRunLogLine> {
    return invoke<AppendedRunLogLine>('append_run_log_line', { runId: run_id, level, text })
  }

  // Absolute path of the log file backing a run/session (`.devdy/runs/<id>.log`
  // or the mirrored Claude/Codex transcript). Null when no log file exists yet.
  async function getRunLogPath(run_id: string): Promise<string | null> {
    const result = await invoke<{ path: string | null }>('get_run_log_path', { runId: run_id })
    return result.path
  }

  async function readRunInput(run_id: string): Promise<string> {
    return invoke<string>('read_run_input', { runId: run_id })
  }

  async function resumeRun(
    run_id: string,
    permission_mode_override?: string,
    override_budget?: boolean,
  ): Promise<void> {
    await invoke('resume_run', {
      runId: run_id,
      permissionModeOverride: permission_mode_override ?? null,
      overrideBudget: override_budget ?? false,
    })
    touchRun(run_id)
  }

  /**
   * Start the process a finished run's next resume will use and park it, while
   * the user is still typing its follow-up (see `composerPrewarm.ts`). Pass the
   * permission mode the send will resume with. Resolves with what the backend
   * did (`prewarmed`, or why not: `already_warm`, `budget`, `pool_full`…).
   */
  async function prewarmRun(run_id: string, permission_mode_override?: string): Promise<string> {
    return invoke<string>('prewarm_run', {
      runId: run_id,
      permissionModeOverride: permission_mode_override ?? null,
    })
  }

  /** Let go of a run's prewarmed process that never ran a turn. */
  async function releasePrewarm(run_id: string): Promise<boolean> {
    return invoke<boolean>('release_prewarm', { runId: run_id })
  }

  async function listProjectFiles(project_path: string): Promise<ProjectEntry[]> {
    return invoke<ProjectEntry[]>('list_project_files', { projectPath: project_path })
  }

  async function readProjectFile(project_path: string, file_path: string): Promise<FileContent> {
    return invoke<FileContent>('read_project_file', { projectPath: project_path, filePath: file_path })
  }

  // Overwrite a project text file with edited contents from the file viewer.
  async function writeProjectFile(project_path: string, file_path: string, content: string): Promise<void> {
    await invoke('write_project_file', { projectPath: project_path, filePath: file_path, content })
  }

  // List one level of a directory (lazy tree loading for the file-tree panel).
  async function listDir(project_path: string, rel_dir: string): Promise<DirEntry[]> {
    return invoke<DirEntry[]>('list_dir', { projectPath: project_path, relDir: rel_dir })
  }

  // ── File-tree mutations (context-menu actions). Each returns the new relative
  // path (except delete) so the caller can refresh/expand the affected subtree.
  async function createDir(project_path: string, rel_dir: string, name: string): Promise<string> {
    return invoke<string>('create_dir', { projectPath: project_path, relDir: rel_dir, name })
  }
  async function createFile(project_path: string, rel_dir: string, name: string): Promise<string> {
    return invoke<string>('create_file', { projectPath: project_path, relDir: rel_dir, name })
  }
  async function renameEntry(project_path: string, rel_path: string, new_name: string): Promise<string> {
    return invoke<string>('rename_entry', { projectPath: project_path, relPath: rel_path, newName: new_name })
  }
  async function deleteEntry(project_path: string, rel_path: string): Promise<void> {
    await invoke('delete_entry', { projectPath: project_path, relPath: rel_path })
  }
  async function copyEntry(project_path: string, src_rel: string, dest_dir: string): Promise<string> {
    return invoke<string>('copy_entry', { projectPath: project_path, srcRel: src_rel, destDir: dest_dir })
  }
  async function moveEntry(project_path: string, src_rel: string, dest_dir: string): Promise<string> {
    return invoke<string>('move_entry', { projectPath: project_path, srcRel: src_rel, destDir: dest_dir })
  }
  async function importExternalEntries(project_path: string, src_paths: string[], dest_dir: string): Promise<string[]> {
    return invoke<string[]>('import_external_entries', { projectPath: project_path, srcPaths: src_paths, destDir: dest_dir })
  }

  async function createSessionRun(project_id: string): Promise<RunRecord> {
    return invoke<RunRecord>('create_session_run', { projectId: project_id })
  }

  // Mirror every Claude session for the project's working dir into runs
  // (importing externally-created ones, refreshing existing ones). Returns the
  // number of runs imported or refreshed.
  async function reconcileClaudeSessions(project_id: string): Promise<number> {
    return invoke<number>('reconcile_claude_sessions', { projectId: project_id })
  }

  // Same, for Codex rollout sessions (matched to the project by cwd).
  async function reconcileCodexSessions(project_id: string): Promise<number> {
    return invoke<number>('reconcile_codex_sessions', { projectId: project_id })
  }

  async function createHandoffRun(
    run_id: string,
    target_engine: string,
  ): Promise<HandoffResult> {
    // The transcript is built server-side from the full run log — the backend
    // (create_handoff_run_inner) reads the complete .devdy/runs/{id}.log so the
    // handoff carries the whole conversation history, not just the in-memory window.
    return invoke<HandoffResult>('create_handoff_run', {
      runId: run_id,
      targetEngine: target_engine,
    })
  }

  /** Returns the engine transcript paths the backend could not remove. */
  async function deleteRun(run_id: string): Promise<string[]> {
    const leftover = await invoke<string[]>('delete_run', { runId: run_id })
    runs.value = runs.value.filter(r => r.id !== run_id)
    runMeta.delete(run_id)
    return leftover
  }

  async function deleteAllRuns(project_id: string): Promise<number> {
    const count = await invoke<number>('delete_all_runs', { projectId: project_id })
    // Mirror the backend: keep running runs (never deleted), protected runs, and
    // workers whose conductor is protected (protection cascades to its workers).
    const protectedIds = new Set(
      runs.value.filter(r => r.protected).map(r => r.id),
    )
    runs.value = runs.value.filter(
      r =>
        r.status === 'running' ||
        r.protected ||
        (r.conductor_run_id != null && protectedIds.has(r.conductor_run_id)),
    )
    return count
  }

  // Keep the local list ordered the same way the backend does: pinned runs
  // first in their manual order, then by last activity descending. Called after pin toggles and after
  // `touchRun` so the row jumps without a round-trip refetch.
  function sortRuns() {
    runs.value.sort(compareRuns)
  }

  /**
   * Mark a run as just-interacted-with locally. The backend stamps the same
   * thing, but only the next `list_runs` would reveal it — this moves the row to
   * the top the instant the user starts/resumes a run or sends a turn.
   */
  function touchRun(run_id: string) {
    const now = new Date().toISOString()
    const run = runs.value.find(r => r.id === run_id)
    if (run) {
      run.last_activity_at = now
      sortRuns()
    }
    const cached = runMeta.get(run_id)
    if (cached) cached.last_activity_at = now
  }

  async function renameRun(run_id: string, title: string): Promise<void> {
    await invoke('rename_run', { runId: run_id, title })
    const next = title.trim() || null
    const run = runs.value.find(r => r.id === run_id)
    if (run) run.title = next
    const cached = runMeta.get(run_id)
    if (cached) cached.title = next
  }

  async function setRunPinned(run_id: string, pinned: boolean): Promise<void> {
    await invoke('set_run_pinned', { runId: run_id, pinned })
    const run = runs.value.find(r => r.id === run_id)
    if (run && run.pinned !== pinned) {
      // Mirror the backend: a new pin joins the end of its project's pinned group.
      run.pin_order = pinned
        ? Math.max(0, ...runs.value.filter(r => r.pinned && r.project_id === run.project_id).map(r => r.pin_order ?? 0)) + 1
        : 0
      run.pinned = pinned
      sortRuns()
    }
  }

  /**
   * Set the manual order of a project's pinned sessions (drag-and-drop):
   * `run_ids` become pinned at positions 1..n, an unpinned id among them gets
   * pinned there. Applied locally first so the row lands without a refetch;
   * reverted by a refetch if the backend refuses.
   */
  async function reorderPinnedRuns(project_id: string, run_ids: string[]): Promise<void> {
    const pos = new Map(run_ids.map((id, i) => [id, i + 1]))
    let next = run_ids.length
    const rest = runs.value
      .filter(r => r.project_id === project_id && r.pinned && !pos.has(r.id))
      .sort((a, b) => (a.pin_order ?? 0) - (b.pin_order ?? 0))
    for (const r of rest) pos.set(r.id, ++next)
    for (const r of runs.value) {
      const p = pos.get(r.id)
      if (p != null && r.project_id === project_id) {
        r.pinned = true
        r.pin_order = p
      }
    }
    sortRuns()
    try {
      await invoke('reorder_pinned_runs', { projectId: project_id, runIds: run_ids })
    } catch (e) {
      await fetchRuns(project_id, { keepOrder: false })
      throw e
    }
  }

  async function setRunProtected(run_id: string, protectedFlag: boolean): Promise<void> {
    await invoke('set_run_protected', { runId: run_id, protected: protectedFlag })
    const run = runs.value.find(r => r.id === run_id)
    if (run) run.protected = protectedFlag
    const cached = runMeta.get(run_id)
    if (cached) cached.protected = protectedFlag
  }

  /** Pin a model for the next start/resume of this run. `null` removes the pin. */
  async function setRunModelPin(run_id: string, model: string | null): Promise<void> {
    await invoke('set_run_model_pin', { runId: run_id, model: model ?? null })
    const next = model?.trim() || null
    const run = runs.value.find(r => r.id === run_id)
    if (run) run.model_pin = next
    const cached = runMeta.get(run_id)
    if (cached) cached.model_pin = next
  }

  return {
    runs, loading, loadedProjectId, runMeta, orderStale,
    fetchRuns, sortRuns, refreshMeta, ensureConductorMeta, fetchIssue, fetchPr,
    startRun, rerunRun, refetchRun, cancelRun, resumeRun, prewarmRun, releasePrewarm,
    getRunLog, getRunLogRevision, getRunLogPage, getRunLogForward, attachRunLog, appendRunLogLine, getRunLogPath, getRunToolRecords, getRunBashRecords, getRunToolResult, getRunUserRecords, readRunInput,
    respondPermission, listPendingPermissions, listLiveRuns, sendUserMessage, endRunInput,
    listProjectFiles, readProjectFile, writeProjectFile, listDir,
    createDir, createFile, renameEntry, deleteEntry, copyEntry, moveEntry, importExternalEntries,
    createHandoffRun, createSessionRun,
    reconcileClaudeSessions, reconcileCodexSessions,
    deleteRun, deleteAllRuns, renameRun, setRunModelPin, setRunPinned, reorderPinnedRuns, setRunProtected, touchRun,
  }
})
