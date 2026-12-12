/**
 * Turns decrypted {@link StreamPayload}s into the `StreamEntry[]` that the
 * reused {@link StreamLog} component renders (FR-004/005), plus the pending
 * permission request the {@link PermissionPrompt} shows (FR-006).
 *
 * History vs live (FR-005/AC-07): the Host replays the full persisted log in
 * `history` batches, then live events continue. The Controller only started
 * receiving live frames *after* it joined, so there is no overlap — history is
 * rebuilt from the batched raw NDJSON lines and live entries are appended after
 * it. A reconnect re-requests history; we reset the run's entries and rebuild,
 * so nothing is duplicated (FR-012/AC-15).
 *
 * Paged history (host feature `history_paging`): instead of the full tail the
 * Host answers `history_page`s that carry byte cursors. Each run keeps the log
 * slice it holds as a {@link HistoryWindow}; `entries` are that window parsed,
 * followed by whatever arrived live since. Older pages are prepended and the
 * whole window re-parsed, so a `tool_use` / `tool_result` pair split across a
 * page boundary joins up (a result whose call is still above the window just
 * doesn't attach). Windows go to the on-device cache (`historyCache.ts`), so an
 * open or reconnect renders from it at once and asks only for newer lines.
 */
import { markRaw, reactive, shallowReactive } from 'vue'
import { i18n } from '@/i18n/core'
import {
  applyStreamEvent,
  extractContextTokens,
  extractTurnTotalTokens,
  isCompactBoundary,
  modelFromPreamble,
  parseStreamLog,
  parseStreamLogWindow,
  pushLogLine,
  type ImageAttachment,
  type StreamEntry,
  type StreamState,
} from '@/lib/streamEvents'
import type { RateLimitWindows } from '@/stores/liveRuns'
import {
  createSyncGate,
  dequeuePending,
  dropRun,
  enqueuePending,
  headOf,
  retainPending,
} from '@/lib/remoteInbox'
import { listedRunStatus } from '@/lib/remoteDashboard'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import {
  appendPage,
  emptyWindowAt,
  historyCache,
  hydrateOutcome,
  joinWindows,
  prependPage,
  windowFromTail,
  type HistoryCache,
  type HistoryWindow,
} from './historyCache'
import type {
  ClaudeAccountChoice,
  ClaudeAccountUsage,
  EngineModelOption,
  FetchedModel,
  HistoryCursor,
  HistoryPageKind,
  PlanBudget,
  PromptIndexKind,
  PlanWindowsWire,
  ProjectInfo,
  RunAttentionNotice,
  RadarSnapshotWire,
  RemoteProcEntry,
  RunInfo,
  SavedPromptInfo,
  SlashCommand,
  StreamPayload,
} from './protocol'

/** The bound run's per-turn usage badge (tokens + cost), from a `result` event. */
export interface UsageInfo {
  totalTokens?: number
  costUsd?: number
  costEstimated?: boolean
}

/** Live + replayed state for a single run the Controller is viewing. */
interface RunView {
  runId: string
  /**
   * Rendered entries (history first, then live) for StreamLog. Shallow-reactive
   * (see `shallowEntries`), as on the desktop: entries are replaced, never
   * mutated, so a deep proxy per entry only cost tracking on every field read.
   */
  entries: StreamEntry[]
  /** Raw (`markRaw`): an index lookup table nothing renders. */
  toolIndex: Map<string, number>
  /** Accumulating raw history NDJSON lines until the final batch arrives. */
  historyBuffer: string[]
  /** True once history has been received & folded in (so live can append). */
  historyDone: boolean
  /** The log slice behind the history part of `entries` (paged history only;
   * `null` after a legacy full replay). Raw: nothing renders it. */
  window: HistoryWindow | null
  /** How many of `entries` were parsed from history; the rest arrived live. */
  historyEntries: number
  /** A `history_page` whose frames are still arriving. `liveMark` = live
   * entries already shown when it began (the Host read its log after those). */
  page: { lines: string[]; liveMark: number } | null
  /** The Host has older log lines than the window holds. */
  hasOlder: boolean
  /** A "load older" request is in flight. */
  loadingOlder: boolean
  status: string | null
  /** Context-window occupancy (tokens), mirrors the desktop ContextMeter. */
  contextTokens: number
  /** Model id from `system.init` — resolves the context-window limit. */
  model: string | null
  /** True once a per-message `assistant` usage set contextTokens this turn. */
  sawAssistantUsage: boolean
  /** Real claude.ai subscription rate-limit windows, if reported. */
  rateLimit: RateLimitWindows | null
  /** Latest turn's usage (tokens + cost) for the usage badge. */
  usage: UsageInfo | null
  /** A window opened in the middle of the log (a prompt jumped to from the
   * desktop layout's Messages panel), shown instead of `entries` until the
   * reader goes back to the latest. Live output keeps landing in `entries`. */
  jump: JumpView | null
  /** Where a jump is being opened (its `from` page not back yet). */
  jumpPending: number | null
  /** Every user prompt of the run (host feature `prompt_index`), or null
   * until the Host answered. Raw: replaced whole, never mutated. */
  promptIndex: PromptIndexKind | null
}

/** A mid-log window ({@link RunView.jump}). */
export interface JumpView {
  /** Raw: nothing renders it. */
  window: HistoryWindow
  /** `window` parsed (shallow-reactive). */
  entries: StreamEntry[]
  toolIndex: Map<string, number>
  /** More log lies after the window. */
  hasNewer: boolean
  loadingOlder: boolean
  loadingNewer: boolean
}

/** Coerce a claude.ai `resets_at` (ISO string or epoch secs/ms) to ISO. */
function toIso(v: unknown): string | null {
  if (typeof v === 'string') return v
  if (typeof v === 'number') return new Date(v > 1e12 ? v : v * 1000).toISOString()
  return null
}

/** Fold claude.ai rate-limit windows from a `system.init` / `rate_limit_event`
 * (mirror of `liveRuns.captureRateLimit`). Claude subscription only. */
function captureRateLimit(run: RunView, p: Record<string, unknown> | null): void {
  if (!p) return
  if (p.type === 'system' && p.subtype === 'init' && p.rate_limits && typeof p.rate_limits === 'object') {
    const rl = p.rate_limits as Record<string, unknown>
    const win = (k: string): RateLimitWindows['fiveHour'] | undefined => {
      const w = rl[k] as Record<string, unknown> | null | undefined
      if (!w) return undefined
      return {
        utilization: typeof w.utilization === 'number' ? w.utilization : null,
        resetsAt: toIso(w.resets_at),
      }
    }
    run.rateLimit = { fiveHour: win('five_hour'), sevenDay: win('seven_day') }
  } else if (p.type === 'rate_limit_event' && p.rate_limit_info && typeof p.rate_limit_info === 'object') {
    const info = p.rate_limit_info as Record<string, unknown>
    const win = {
      utilization: typeof info.utilization === 'number' ? info.utilization : null,
      resetsAt: toIso(info.resetsAt),
    }
    const next: RateLimitWindows = { ...(run.rateLimit ?? {}) }
    if (info.rateLimitType === 'five_hour') next.fiveHour = win
    else if (typeof info.rateLimitType === 'string' && info.rateLimitType.startsWith('seven_day'))
      next.sevenDay = win
    run.rateLimit = next
  }
}

/** Fold usage/context metrics from one stream event (mirror of the desktop
 * liveRuns pipeline). Must run AFTER `applyStreamEvent` so a `result` entry is
 * already in `run.entries`. */
function foldMetrics(run: RunView, event: unknown): void {
  const p = event && typeof event === 'object' ? (event as Record<string, unknown>) : null
  if (p) {
    if (p.type === 'system' && p.subtype === 'init' && typeof p.model === 'string') run.model = p.model
    captureRateLimit(run, p)
  }
  // Context-window occupancy: use the LATEST per-message assistant usage (the
  // newest message carries the full history as cache_read, so it is the true
  // current window size — mirrors Claude's own context indicator). Fall back to
  // the result cumulative total; reset on a compaction boundary.
  if (isCompactBoundary(event)) {
    run.contextTokens = 0
    run.sawAssistantUsage = false
  } else {
    const ctx = extractContextTokens(event)
    if (ctx !== null) {
      run.contextTokens = ctx
      run.sawAssistantUsage = true
    } else if (!run.sawAssistantUsage) {
      const total = extractTurnTotalTokens(event)
      if (total !== null) run.contextTokens = total
    }
  }
  // Usage badge from the just-folded `result` entry.
  const last = run.entries[run.entries.length - 1]
  if (last && last.kind === 'result') {
    run.usage = {
      totalTokens: last.total_tokens,
      costUsd: last.cost_usd,
      costEstimated: last.cost_estimated,
    }
  }
}

/** Entries array for a run view: shallow-reactive, never deep-proxied. */
function shallowEntries(entries: StreamEntry[] = []): StreamEntry[] {
  return shallowReactive(entries)
}

/** Lines in the first page of a run nobody has cached. */
const TAIL_LINES = 300
/** Lines per "load older" page. */
const OLDER_LINES = 200
/** A "load older" without an answer by then is given up (can be retried). */
const OLDER_TIMEOUT_MS = 20_000
/** Lines a jump into the middle of the log opens, and per "load newer". */
const JUMP_LINES = 200

/** A finished page, waiting for the cached window it lands on. */
type CompletedPage = HistoryPageKind & { liveMark: number }

/** Context / usage / rate-limit metrics from parsed history (the parser folds
 * context + model; the usage badge and rate limits come from the lines). */
function foldHistoryMetrics(run: RunView, parsed: StreamState, lines: readonly string[]): void {
  run.contextTokens = parsed.contextTokens
  run.model = parsed.model
  run.sawAssistantUsage = parsed.contextTokens > 0
  const lastResult = [...parsed.entries].reverse().find((e) => e.kind === 'result')
  if (lastResult && lastResult.kind === 'result') {
    run.usage = {
      totalTokens: lastResult.total_tokens,
      costUsd: lastResult.cost_usd,
      costEstimated: lastResult.cost_estimated,
    }
  }
  // Rate-limit windows aren't captured by the parser — scan raw lines.
  for (const line of lines) {
    const t = line.trim()
    if (!t.startsWith('{') || !t.includes('rate_limit')) continue
    try {
      captureRateLimit(run, JSON.parse(t) as Record<string, unknown>)
    } catch {
      // ignore malformed history line
    }
  }
}

/** Stream payload kinds batched per frame (see `apply`). */
type QueuedPayload = Extract<StreamPayload, { kind: 'stream' | 'output' | 'output_batch' }>

/** The reactive facade the UI binds to. */
export interface RunStoreState {
  /** Ordered run ids seen (newest activity last). */
  runIds: string[]
  /** Per-run views keyed by run id. */
  runs: Record<string, RunView>
  /** The run currently shown in the UI, or null (null → show the run browser). */
  activeRunId: string | null
  /** All runs the Host reports, newest activity first (the run browser). */
  runList: RunInfo[]
  /** The conductor workers running now, each with its `conductor_run_id`
   * (host feature `run_list_workers`; empty from an older Host). Kept apart
   * from `runList`, which never lists workers. */
  workerList: RunInfo[]
  /** Projects the runs belong to (groups the browser). */
  projectList: ProjectInfo[]
  /**
   * Pending permission requests keyed by run id (FR-006).
   *
   * Keyed rather than a single slot because the Host forwards prompts for EVERY
   * run once multi-run is negotiated: a prompt from a run the user is not
   * watching must queue up as a badge, not overwrite the one they are looking at.
   */
  pendingByRun: Record<string, PermissionRequest>
  /** Every open prompt per run, oldest first (`pendingByRun` is each head). A
   * run may have several at once (parallel tool calls); the Inbox lists all. */
  pendingQueues: Record<string, PermissionRequest[]>
  /** request id → when this Controller first saw it (ms), for Inbox order. */
  pendingSeenAt: Record<string, number>
  /** Transient advisory from the Host (e.g. "already handled"). */
  notice: string | null
  /** Active liveness notices per run, keyed by run_id. Cleared on done. */
  attentionByRun: Record<string, RunAttentionNotice[]>
  /** Slash commands the Host advertises for the bound run (composer palette). */
  slashCommands: SlashCommand[]
  /** The Host's saved prompt library (composer picker). */
  savedPrompts: SavedPromptInfo[]
  /** Engine/model options the Host offers (composer footer selectors). */
  engineModelOptions: EngineModelOption[]
  /** Codex models the Host discovered, which replace the composer's curated
   * Codex table exactly as on the desktop. Claude needs no counterpart: its list
   * is curated in the shared bundle both surfaces import. */
  discoveredModels: { codex: FetchedModel[] }
  /** Project file paths for the bound run (`@`-mention autocomplete). */
  projectFiles: string[]
  /** The bound run's live selection, mirrored from the Host (engine/model/mode). */
  runMeta: { engine: string; model: string; permissionMode: string; claudeAccountId: string; modelPin: string | null; defaultEngine: string | null; defaultModel: string | null; allowedTools: string[] | null }
  /** The same selection per run (`run_meta` names its run), for layouts that
   * show several runs at once (the desktop-browser split). Fields the Host did
   * not report stay absent. */
  metaByRun: Record<string, Partial<RunStoreState['runMeta']>>
  /** Project files per run (`project_file_list` names its run), same reason. */
  filesByRun: Record<string, string[]>
  /** All directories per run (including empty ones), from `project_file_list.dirs`. */
  dirsByRun: Record<string, string[]>
  /** Git status per path per run (host feature `file_git_status`). */
  fileStatusByRun: Record<string, Record<string, string>>
  /** Managed Claude accounts the run may be switched to (run-settings menu). */
  claudeAccountChoices: ClaudeAccountChoice[]
  /** Subscription plan-usage badges, mirrored from the desktop `BudgetBadge`. */
  claudeBudget: PlanBudget | null
  codexBudget: PlanBudget | null
  /** Label of the Claude account the focused run is using (null = global/legacy). */
  claudeAccount: string | null
  /** Every managed Claude account with its own usage — desktop badge parity.
   * Empty from an older Host, or when no accounts are configured. */
  claudeAccounts: ClaudeAccountUsage[]
  /** Both windows of `claudeBudget` / `codexBudget` (null from an older Host). */
  claudeWindows: PlanWindowsWire | null
  codexWindows: PlanWindowsWire | null
  /** The Host is probing for fresh plan numbers (a frame follows when done). */
  planRefreshing: boolean
  /** When the last `plan_usage` frame arrived (epoch ms), or 0. */
  planReceivedAt: number
  /** Delivery Radar snapshots, refreshed on demand via `radar_list`. Null until first loaded. */
  radarSnapshots: RadarSnapshotWire[] | null
  /** Desktop done rules included in the last `radar` frame; null = Host did not send them. */
  radarDoneRules: unknown | null
  /** Desktop thresholds included in the last `radar` frame; null = Host did not send them. */
  radarThresholds: unknown | null
  /** Background process snapshot from the Host (`process_list`). */
  processList: RemoteProcEntry[]
  /** Aggregate CPU history (% summed), oldest first (~12 samples). */
  procCpuHistory: number[]
  /** Aggregate RSS history (KiB summed), oldest first (~12 samples). */
  procRssHistory: number[]
}

/**
 * A tiny reactive store. Not Pinia (the controller app is deliberately minimal
 * and standalone) — a `reactive` object is enough and keeps the bundle small.
 */
export function createRunStore(
  opts: {
    cache?: HistoryCache
    /** Ask the Host for `runId`'s history again (`request_history`); false when
     * it could not be sent. Used when a catch-up cursor's cached window turns
     * out to be unreadable, so the run still gets a full tail. */
    refetch?: (runId: string, cursor: HistoryCursor) => boolean
  } = {},
) {
  const cache = opts.cache ?? historyCache()
  void cache.ready()
  const state = reactive<RunStoreState>({
    runIds: [],
    runs: {},
    activeRunId: null,
    runList: [],
    workerList: [],
    projectList: [],
    pendingByRun: {},
    pendingQueues: {},
    pendingSeenAt: {},
    notice: null,
    attentionByRun: {},
    slashCommands: [],
    savedPrompts: [],
    engineModelOptions: [],
    discoveredModels: { codex: [] },
    projectFiles: [],
    runMeta: { engine: '', model: '', permissionMode: '', claudeAccountId: '', modelPin: null, defaultEngine: null, defaultModel: null, allowedTools: null },
    metaByRun: {},
    filesByRun: {},
    dirsByRun: {},
    fileStatusByRun: {},
    claudeAccountChoices: [],
    claudeBudget: null,
    codexBudget: null,
    claudeAccount: null,
    claudeAccounts: [],
    claudeWindows: null,
    codexWindows: null,
    planRefreshing: false,
    planReceivedAt: 0,
    radarSnapshots: null,
    radarDoneRules: null,
    radarThresholds: null,
    processList: [],
    procCpuHistory: [],
    procRssHistory: [],
  })

  // Request ids re-sent since `beginPendingSync` (null when not syncing); the
  // gate makes sure only that sync's own ack may prune the queues.
  let resent: Set<string> | null = null
  const syncGate = createSyncGate()
  // Runs whose history is being replayed over entries already on screen.
  const rebuilding = new Set<string>()
  // Runs whose cached window is being read: the cursor that was sent for it
  // and pages that finished before the cache answered (applied after it).
  const hydrating = new Map<string, { token: object; cursor: HistoryCursor; queue: CompletedPage[] }>()
  // Runs waiting on a fresh tail because their cached window could not be read:
  // the catch-up pages answering the old cursor are dropped until it lands.
  const awaitingTail = new Set<string>()

  /** Replace the prompt queues and re-derive the per-run heads. */
  function setQueues(next: Record<string, PermissionRequest[]>): void {
    state.pendingQueues = next
    state.pendingByRun = headOf(next)
    const live = new Set(Object.values(next).flat().map((p) => p.request_id))
    for (const id of Object.keys(state.pendingSeenAt)) {
      if (!live.has(id)) delete state.pendingSeenAt[id]
    }
  }

  function ensureRun(runId: string): RunView {
    let run = state.runs[runId]
    if (!run) {
      run = {
        runId,
        entries: shallowEntries(),
        toolIndex: markRaw(new Map()),
        historyBuffer: [],
        historyDone: false,
        window: null,
        historyEntries: 0,
        page: null,
        hasOlder: false,
        loadingOlder: false,
        status: null,
        contextTokens: 0,
        model: null,
        sawAssistantUsage: false,
        rateLimit: null,
        usage: null,
        jump: null,
        jumpPending: null,
        promptIndex: null,
      }
      state.runs[runId] = run
      state.runIds.push(runId)
    }
    // NOTE: we do NOT auto-select the active run here. The user browses the run
    // list and explicitly opens a run — a live event from any run must not hijack
    // whatever the user is currently viewing.
    return run
  }

  // ── Per-frame batching of stream events ────────────────────────────────
  // Live output arrives as a flood of small frames; folding each one straight
  // into the reactive state re-rendered the transcript per frame received.
  // Stream/output payloads queue up and are applied together once per
  // animation frame (mirroring `liveRuns.scheduleRunFlush`). Every other
  // payload — and every public mutator — drains the queue first, so the order
  // in which payloads take effect is exactly the order they arrived.
  let queued: QueuedPayload[] = []
  let flushScheduled = false

  function flushQueued(): void {
    flushScheduled = false
    if (!queued.length) return
    const batch = queued
    queued = []
    for (const p of batch) applyNow(p)
  }

  function scheduleFlush(): void {
    if (flushScheduled) return
    flushScheduled = true
    // rAF is paused in a hidden tab; a timer keeps a background run advancing.
    if (typeof requestAnimationFrame === 'undefined' || (typeof document !== 'undefined' && document.hidden)) {
      setTimeout(flushQueued, 48)
      return
    }
    requestAnimationFrame(flushQueued)
    // A frame queued just before the tab hides never fires; a late extra flush is a no-op.
    setTimeout(() => {
      if (flushScheduled) flushQueued()
    }, 250)
  }

  /** Fold a decrypted payload into the store. */
  function apply(payload: StreamPayload): void {
    if (payload.kind === 'stream' || payload.kind === 'output' || payload.kind === 'output_batch') {
      queued.push(payload)
      scheduleFlush()
      return
    }
    flushQueued()
    applyNow(payload)
  }

  function applyNow(payload: StreamPayload): void {
    switch (payload.kind) {
      case 'history':
        applyHistory(payload.run_id, payload.lines, payload.done)
        break
      case 'history_page':
        applyHistoryPage(payload)
        break
      case 'prompt_index':
        ensureRun(payload.run_id).promptIndex = markRaw(payload)
        break
      case 'stream':
        ensureRun(payload.run_id).status = 'running'
        applyLiveEvent(payload.run_id, payload.event)
        break
      case 'output':
        ensureRun(payload.run_id).status = 'running'
        applyOutput(payload.run_id, payload.line, payload.is_stderr === true)
        break
      case 'output_batch':
        // A batch is exactly the `output` frames it replaces — apply in order.
        ensureRun(payload.run_id).status = 'running'
        for (const l of payload.lines) {
          applyOutput(payload.run_id, l.line, l.is_stderr === true)
        }
        break
      case 'permission_request':
        if (!(payload.request_id in state.pendingSeenAt)) {
          state.pendingSeenAt[payload.request_id] = Date.now()
        }
        setQueues(
          enqueuePending(state.pendingQueues, {
            run_id: payload.run_id,
            request_id: payload.request_id,
            tool_name: payload.tool,
            tool_input: payload.input,
            cwd: payload.cwd ?? null,
            once_only: payload.once_only === true,
          }),
        )
        resent?.add(payload.request_id)
        ensureRun(payload.run_id).status = 'running'
        // Deliberately NOT stealing focus: with multi-run the Host forwards
        // prompts from every run, and yanking the user out of what they are
        // reading (or typing into) would be worse than a badge they can tap.
        break
      case 'run_attention': {
        const runId = payload.run_id
        const existing = state.attentionByRun[runId] ?? []
        if (payload.active && payload.notice) {
          const rest = existing.filter((n) => n.key !== payload.key)
          state.attentionByRun = { ...state.attentionByRun, [runId]: [...rest, payload.notice] }
        } else {
          const rest = existing.filter((n) => n.key !== payload.key)
          if (rest.length) state.attentionByRun = { ...state.attentionByRun, [runId]: rest }
          else { const next = { ...state.attentionByRun }; delete next[runId]; state.attentionByRun = next }
        }
        break
      }
      case 'done':
        ensureRun(payload.run_id).status = payload.status
        // Reflect the new status in the browse list too, if present.
        {
          const info = state.runList.find((r) => r.id === payload.run_id)
          if (info) {
            info.status = payload.status
            // It finished now (the Host's fresh list follows). Not `updated_at`:
            // that is the user's last activity, which a turn ending is not.
            info.finished_at = new Date().toISOString()
          }
          // A worker whose turn ended leaves the Dashboard tree at once.
          if (state.workerList.some((w) => w.id === payload.run_id)) {
            state.workerList = state.workerList.filter((w) => w.id !== payload.run_id)
          }
          // A finished run asks nothing any more.
          if (state.pendingQueues[payload.run_id]) {
            setQueues(dropRun(state.pendingQueues, payload.run_id))
          }
          // Clear attention notices for the finished run.
          if (state.attentionByRun[payload.run_id]) {
            const next = { ...state.attentionByRun }
            delete next[payload.run_id]
            state.attentionByRun = next
          }
        }
        break
      case 'slash_command_list':
        state.slashCommands = payload.commands
        break
      case 'saved_prompt_list':
        state.savedPrompts = payload.prompts
        break
      case 'engine_model_options':
        state.engineModelOptions = payload.engines
        state.discoveredModels = { codex: payload.codex_models ?? [] }
        state.claudeAccountChoices = payload.claude_accounts ?? []
        break
      case 'project_file_list':
        state.projectFiles = payload.files
        state.filesByRun[payload.run_id] = payload.files
        if (payload.dirs) state.dirsByRun[payload.run_id] = payload.dirs
        else delete state.dirsByRun[payload.run_id]
        if (payload.file_git_status) state.fileStatusByRun[payload.run_id] = payload.file_git_status
        else delete state.fileStatusByRun[payload.run_id]
        break
      case 'run_meta':
        // Always record per-run metadata so any pane can read it.
        {
          const m = { ...state.metaByRun[payload.run_id] }
          if (payload.engine != null) m.engine = payload.engine
          if (payload.model != null) m.model = payload.model
          if (payload.permission_mode != null) m.permissionMode = payload.permission_mode
          // '' is a real value here (the global ~/.claude), so only `null` — "not
          // reported" — leaves the current selection alone.
          if (payload.claude_account_id != null) m.claudeAccountId = payload.claude_account_id
          // model_pin: '' = no pin; null = Host did not report (leave alone).
          if (payload.model_pin != null) m.modelPin = payload.model_pin || null
          if (payload.default_engine != null) m.defaultEngine = payload.default_engine || null
          if (payload.default_model != null) m.defaultModel = payload.default_model || null
          if (payload.allowed_tools != null) m.allowedTools = payload.allowed_tools
          state.metaByRun[payload.run_id] = m
        }
        // Only mirror into the global `runMeta` when this frame is for the
        // active run (or there is no active run yet); a background-run frame
        // must never clobber the active run's selection.
        if (!state.activeRunId || payload.run_id === state.activeRunId) {
          if (payload.engine != null) state.runMeta.engine = payload.engine
          if (payload.model != null) state.runMeta.model = payload.model
          if (payload.permission_mode != null) state.runMeta.permissionMode = payload.permission_mode
          if (payload.claude_account_id != null)
            state.runMeta.claudeAccountId = payload.claude_account_id
          if (payload.model_pin != null) state.runMeta.modelPin = payload.model_pin || null
          if (payload.default_engine != null) state.runMeta.defaultEngine = payload.default_engine || null
          if (payload.default_model != null) state.runMeta.defaultModel = payload.default_model || null
          if (payload.allowed_tools != null) state.runMeta.allowedTools = payload.allowed_tools
        }
        break
      case 'plan_usage':
        // Mirror the desktop BudgetBadge (Claude + Codex). A provider may be null
        // or `source==='disabled'` when no plan snapshot exists yet.
        state.claudeBudget = payload.claude ?? null
        state.codexBudget = payload.codex ?? null
        state.claudeAccount = payload.claude_account ?? null
        state.claudeAccounts = payload.claude_accounts ?? []
        state.claudeWindows = payload.claude_windows ?? null
        state.codexWindows = payload.codex_windows ?? null
        state.planRefreshing = payload.refreshing === true
        state.planReceivedAt = Date.now()
        break
      case 'process_list':
        state.processList = payload.entries
        state.procCpuHistory = payload.cpu_history
        state.procRssHistory = payload.rss_history
        break
      case 'run_list':
        state.runList = payload.runs
        state.workerList = payload.workers ?? []
        for (const info of payload.runs) {
          ensureRun(info.id).status = listedRunStatus(info)
        }
        break
      case 'project_list':
        state.projectList = payload.projects
        break
      case 'session_token':
      case 'auth_result':
        // Transport-level auth signals — handled in `connection.ts`; ignore here.
        break
      case 'notice':
        state.notice = payload.text
        // A "notice" often means a permission was resolved elsewhere; clear the
        // stale prompt so the Controller isn't stuck on a handled request.
        if (/already handled/i.test(payload.text)) {
          if (payload.run_id) {
            setQueues(dropRun(state.pendingQueues, payload.run_id))
          } else setQueues({})
        }
        break
      case 'permission_resolved':
        // Accepted means the Host delivered the decision. "already_handled"
        // also resolves this exact stale prompt. A delivery failure stays
        // visible so the user can retry.
        if (payload.accepted || payload.reason === 'already_handled') {
          setQueues(dequeuePending(state.pendingQueues, payload.run_id, payload.request_id))
        }
        if (!payload.accepted && payload.reason === 'delivery_failed') {
          state.notice = i18n.global.t('controller.errors.deliveryFailed')
        }
        // This device answered, but the desktop (or a standing choice) was first.
        if (!payload.accepted && payload.reason === 'already_handled') {
          state.notice = i18n.global.t('controller.inbox.alreadyHandled')
        }
        if (!payload.accepted && payload.reason === 'remember_not_allowed') {
          state.notice = i18n.global.t('controller.inbox.onceOnly')
        }
        if (payload.accepted && payload.remembered === false) {
          state.notice = i18n.global.t('controller.inbox.notRemembered')
        }
        break
      case 'command_ack':
        // Transport correlation is consumed by connection.ts.
        break
      case 'radar':
        state.radarSnapshots = payload.snapshots
        state.radarDoneRules = payload.doneRules ?? null
        state.radarThresholds = payload.thresholds ?? null
        break
    }
  }

  function applyHistory(runId: string, lines: string[], done: boolean): void {
    const run = ensureRun(runId)
    // A fresh history stream (first batch after a (re)connect or a reopen)
    // rebuilds the run without duplicating entries. The entries already shown
    // stay up until the final batch replaces them, so a reopened run doesn't
    // flash empty while its replay downloads.
    if (run.historyDone) {
      run.historyBuffer = []
      run.historyDone = false
      rebuilding.add(runId)
    }
    run.historyBuffer.push(...lines)
    if (!done) return
    const buffered = run.historyBuffer
    // A full replay (older Host) supersedes any paged window or cached read.
    hydrating.delete(runId)
    run.window = null
    run.jump = null
    run.jumpPending = null
    run.hasOlder = false
    run.loadingOlder = false
    const parsed: StreamState | null = parseStreamLog(buffered.join('\n'))
    if (parsed) {
      run.entries = shallowEntries(parsed.entries)
      run.toolIndex = markRaw(parsed.toolIndex)
      foldHistoryMetrics(run, parsed, buffered)
    } else if (rebuilding.has(runId)) {
      // An empty replay still replaces what was shown before it.
      run.entries = shallowEntries()
      run.toolIndex = markRaw(new Map())
    }
    rebuilding.delete(runId)
    run.historyBuffer = []
    run.historyDone = true
    run.historyEntries = run.entries.length
  }

  // ── Paged history ───────────────────────────────────────────────────────

  /**
   * Make `win` the run's history: parse it and keep the live entries that came
   * after it, minus the first `dropLive` of them (a fresh page already holds
   * those). Results that only arrived live are carried onto the re-parsed
   * calls, and live calls are re-indexed past the new history.
   * `authoritative` refolds the context / usage metrics from the window.
   */
  function setWindow(run: RunView, win: HistoryWindow, dropLive: number, authoritative: boolean): void {
    const prev = run.entries
    const prevIndex = run.toolIndex
    const live = prev.slice(Math.min(prev.length, run.historyEntries + Math.max(0, dropLive)))
    const parsed = parseStreamLogWindow(win.lines, { seedModel: modelFromPreamble(win.preamble) })
    for (const [id, i] of parsed.toolIndex) {
      const e = parsed.entries[i]
      if (e?.kind !== 'tool' || e.result) continue
      const j = prevIndex.get(id)
      const old = j === undefined ? undefined : prev[j]
      if (old?.kind === 'tool' && old.id === id && old.result) {
        parsed.entries[i] = { ...e, result: old.result, ...(old.resultTs !== undefined ? { resultTs: old.resultTs } : {}) }
      }
    }
    const base = parsed.entries.length
    live.forEach((e, i) => {
      if (e.kind === 'tool' && e.id) parsed.toolIndex.set(e.id, base + i)
    })
    run.entries = shallowEntries(parsed.entries.concat(live))
    run.toolIndex = markRaw(parsed.toolIndex)
    run.historyEntries = base
    run.window = markRaw(win)
    run.hasOlder = win.hasOlder
    if (authoritative) foldHistoryMetrics(run, parsed, win.lines)
    else if (!run.model) run.model = parsed.model
  }

  function applyHistoryPage(p: HistoryPageKind): void {
    const run = ensureRun(p.run_id)
    if (!run.page) run.page = markRaw({ lines: [], liveMark: run.entries.length - run.historyEntries })
    for (const l of p.lines) run.page.lines.push(l)
    if (!p.done) return
    const page: CompletedPage = { ...p, lines: run.page.lines, liveMark: run.page.liveMark }
    run.page = null
    const h = hydrating.get(p.run_id)
    if (h) h.queue.push(page)
    else finishPage(run, page)
  }

  /** Parse `win` as the run's mid-log window. */
  function setJump(run: RunView, win: HistoryWindow, hasNewer: boolean): void {
    const parsed = parseStreamLogWindow(win.lines, { seedModel: run.model ?? modelFromPreamble(run.window?.preamble ?? null) })
    run.jump = {
      window: markRaw(win),
      entries: shallowEntries(parsed.entries),
      toolIndex: markRaw(parsed.toolIndex),
      hasNewer,
      loadingOlder: false,
      loadingNewer: false,
    }
    // Paged down to the window holding the tail: one window again.
    const main = run.window
    if (main) {
      const joined = joinWindows(win, main)
      if (joined) {
        setWindow(run, joined, 0, false)
        run.jump = null
        cache.save(run.runId, joined)
      }
    }
  }

  /** A page for the run's mid-log window (a `from` page, or the older page
   * above it). Returns false when it is not one. */
  function finishJumpPage(run: RunView, p: CompletedPage): boolean {
    if (p.reset) {
      run.jump = null
      run.jumpPending = null
      return false
    }
    const jump = run.jump
    if (p.mode === 'from') {
      if (run.jumpPending === p.start) {
        run.jumpPending = null
        setJump(run, windowFromTail({ ...p, preamble: null }, p.lines), p.has_newer)
        return true
      }
      if (jump && jump.loadingNewer) {
        const next = appendPage(jump.window, p, p.lines)
        if (next) setJump(run, next, p.has_newer)
        else jump.loadingNewer = false
      }
      // Anything else answers a jump since abandoned.
      return true
    }
    if (p.mode === 'before' && jump && jump.loadingOlder && p.end === jump.window.start) {
      const next = prependPage(jump.window, p, p.lines)
      if (next) setJump(run, next, jump.hasNewer)
      else jump.loadingOlder = false
      return true
    }
    return false
  }

  function finishPage(run: RunView, p: CompletedPage): void {
    if (finishJumpPage(run, p)) return
    if (awaitingTail.has(run.runId)) {
      // Lines after a window this device no longer has: wait for the tail.
      if (p.mode !== 'tail' && !p.reset) return
      awaitingTail.delete(run.runId)
    }
    const win = run.window
    let next: HistoryWindow | null
    if (p.mode === 'before' && !p.reset) {
      run.loadingOlder = false
      next = win ? prependPage(win, p, p.lines) : null
      // Stale (the window moved on since it was asked for): drop it.
      if (!next) return
      setWindow(run, next, 0, false)
    } else if (p.mode === 'after' && !p.reset) {
      next = win ? appendPage(win, p, p.lines) : null
      if (!next) {
        // A duplicate answer for lines already held.
        if (win && win.logId === p.log_id && p.start < win.end && p.end <= win.end) return
        // Nothing to land on (cache unreadable / released): show what came;
        // older lines load on demand from here.
        next = appendPage(emptyWindowAt(p.start, p.log_id, win?.preamble ?? null), p, p.lines)
        if (!next) return
      }
      setWindow(run, next, p.liveMark, true)
    } else {
      run.loadingOlder = false
      // A tail of another log: a window opened in the old one means nothing.
      if (run.jump && run.jump.window.logId !== p.log_id) run.jump = null
      next = windowFromTail(p, p.lines)
      setWindow(run, next, p.liveMark, true)
    }
    run.historyDone = true
    // A catch-up that brought nothing leaves the cached copy as it was.
    if (next.lines !== win?.lines || next.start !== win.start || next.end !== win.end) cache.save(run.runId, next)
  }

  /** Read `runId`'s cached window; pages that finish meanwhile wait for it. */
  function hydrate(runId: string, cursor: HistoryCursor): void {
    const token = {}
    awaitingTail.delete(runId)
    hydrating.set(runId, { token, cursor, queue: [] })
    const finish = (cached: HistoryWindow | null): void => {
      const h = hydrating.get(runId)
      if (!h || h.token !== token) return
      hydrating.delete(runId)
      flushQueued()
      const run = ensureRun(runId)
      if (cached && hydrateOutcome(cached, cursor) === 'cache') {
        // Render the cache now; live entries that already came stay after it.
        setWindow(run, cached, 0, true)
        run.historyDone = true
      } else if (cursor.after !== undefined && !refetchTail(runId)) {
        // No way to ask again: show what the catch-up brings, older on demand.
        setWindow(run, emptyWindowAt(cursor.after, cursor.log_id ?? ''), 0, false)
      }
      for (const p of h.queue) finishPage(run, p)
    }
    cache.load(runId).then(finish, () => finish(null))
  }

  /** The cache could not give back the window a catch-up cursor was sent for
   * (unreadable, timed out, evicted by another tab): fetch a fresh tail. */
  function refetchTail(runId: string): boolean {
    if (!opts.refetch) return false
    awaitingTail.add(runId)
    if (opts.refetch(runId, { limit: TAIL_LINES })) return true
    awaitingTail.delete(runId)
    return false
  }

  /**
   * The `history` cursor to send with `open_run` / `request_history` for
   * `runId`: catch up from the window in memory or in the cache (rendering the
   * cache as soon as it is read), else ask for a tail page. An older Host
   * ignores the field and replays the full tail, which still lands correctly.
   */
  function historyQuery(runId: string): HistoryCursor {
    const run = state.runs[runId]
    if (run?.window && !run.page) return { after: run.window.end, log_id: run.window.logId }
    const h = hydrating.get(runId)
    if (h) return h.cursor
    const cached = cache.peek(runId)
    if (cached) {
      const cursor: HistoryCursor = { after: cached.end, log_id: cached.logId }
      hydrate(runId, cursor)
      return cursor
    }
    return { limit: TAIL_LINES }
  }

  /** Start loading the page above `runId`'s window: the cursor to send with
   * `request_history`, or null when there is nothing older or a load is
   * already running. Pair a failed send with {@link olderFailed}. */
  function requestOlder(runId: string): HistoryCursor | null {
    flushQueued()
    const run = state.runs[runId]
    const jump = run?.jump
    if (run && jump) {
      if (!jump.window.hasOlder || jump.loadingOlder || jump.loadingNewer || run.page) return null
      jump.loadingOlder = true
      const at = jump.window.start
      setTimeout(() => {
        const j = state.runs[runId]?.jump
        if (j?.loadingOlder && j.window.start === at) j.loadingOlder = false
      }, OLDER_TIMEOUT_MS)
      return { before: at, log_id: jump.window.logId, limit: OLDER_LINES }
    }
    const win = run?.window
    if (!run || !win || !win.hasOlder || run.loadingOlder || run.page || hydrating.has(runId)) return null
    run.loadingOlder = true
    const start = win.start
    setTimeout(() => {
      const r = state.runs[runId]
      if (r?.loadingOlder && r.window?.start === start) r.loadingOlder = false
    }, OLDER_TIMEOUT_MS)
    return { before: win.start, log_id: win.logId, limit: OLDER_LINES }
  }

  /** The "load older" command never went out. */
  function olderFailed(runId: string): void {
    const run = state.runs[runId]
    if (run) run.loadingOlder = false
    if (run?.jump) run.jump.loadingOlder = false
  }

  /** `until` for a forward page: where the window holding the tail starts,
   * when it lies ahead of `from`. */
  function untilFor(run: RunView, from: number): number | undefined {
    const main = run.window
    return main && main.start > from ? main.start : undefined
  }

  /**
   * Open a window at `offset` (a prompt's record, from the prompt index): the
   * cursor to send with `request_history`, or null when there is no paged log
   * to land in (an older Host) or one is being opened already. Pair a failed
   * send with {@link jumpFailed}.
   */
  function requestJump(runId: string, offset: number): HistoryCursor | null {
    flushQueued()
    const run = state.runs[runId]
    const main = run?.window
    if (!run || !main || run.page || hydrating.has(runId)) return null
    run.jumpPending = offset
    setTimeout(() => {
      const r = state.runs[runId]
      if (r?.jumpPending === offset) r.jumpPending = null
    }, OLDER_TIMEOUT_MS)
    const until = untilFor(run, offset)
    return { from: offset, log_id: main.logId, limit: JUMP_LINES, ...(until !== undefined ? { until } : {}) }
  }

  /** The jump command never went out. */
  function jumpFailed(runId: string): void {
    const run = state.runs[runId]
    if (run) run.jumpPending = null
  }

  /** The page below the mid-log window: the cursor to send, or null. */
  function requestNewer(runId: string): HistoryCursor | null {
    flushQueued()
    const run = state.runs[runId]
    const jump = run?.jump
    if (!run || !jump || !jump.hasNewer || jump.loadingNewer || jump.loadingOlder || run.page) return null
    jump.loadingNewer = true
    const end = jump.window.end
    setTimeout(() => {
      const j = state.runs[runId]?.jump
      if (j?.loadingNewer && j.window.end === end) j.loadingNewer = false
    }, OLDER_TIMEOUT_MS)
    const until = untilFor(run, end)
    return { from: end, log_id: jump.window.logId, limit: JUMP_LINES, ...(until !== undefined ? { until } : {}) }
  }

  /** The "load newer" command never went out. */
  function newerFailed(runId: string): void {
    const jump = state.runs[runId]?.jump
    if (jump) jump.loadingNewer = false
  }

  /** Back to the latest: drop the mid-log window. */
  function leaveJump(runId: string): void {
    const run = state.runs[runId]
    if (!run) return
    run.jump = null
    run.jumpPending = null
  }

  /** Forget the liveness notices of `runId` (or all): done right before asking
   * the Host (`open_run` / `list_runs`), which re-sends the ones still active. */
  function clearAttention(runId?: string): void {
    if (runId === undefined) {
      state.attentionByRun = {}
    } else if (state.attentionByRun[runId]) {
      const next = { ...state.attentionByRun }
      delete next[runId]
      state.attentionByRun = next
    }
  }

  /** Tie the on-device cache to Host `fp` (wiping another Host's transcripts). */
  function bindCacheHost(fp: string): Promise<void> {
    return cache.bindHost(fp).then(() => {
      // A wipe dropped the index: re-hydrate lazily from the (now empty) cache.
      hydrating.clear()
    })
  }

  /** Forget every cached transcript (Disconnect / pairing another Host). */
  function clearCache(): Promise<void> {
    hydrating.clear()
    return cache.clear()
  }

  function applyLiveEvent(runId: string, event: unknown): void {
    const run = ensureRun(runId)
    applyStreamEvent(run, event, Date.now())
    foldMetrics(run, event)
    // Do not steal focus: live events fold into their run's view silently; the
    // user stays on whatever they opened.
  }

  function applyOutput(runId: string, line: string, isStderr: boolean): void {
    const run = ensureRun(runId)
    // A raw output line may itself be a JSON SDK event (NDJSON) — fold it in as
    // a stream event when so; otherwise show it as a console log/error entry.
    const trimmed = line.trim()
    if (trimmed.startsWith('{')) {
      try {
        applyStreamEvent(run, JSON.parse(trimmed))
        return
      } catch {
        // not JSON — fall through to a plain line
      }
    }
    if (isStderr) run.entries.push({ kind: 'error', text: line })
    else pushLogLine(run.entries, 'info', line)
  }

  // The run left most recently keeps its transcript, so Back → reopen shows it
  // at once while the fresh history replay comes in.
  let lastLeftRunId: string | null = null
  // Runs a layout keeps on screen besides the active one (the desktop-browser
  // split shows two sessions): never released. The phone registers none.
  const retainers = new Set<() => readonly string[]>()
  function retained(): Set<string> {
    const out = new Set<string>()
    for (const fn of retainers) for (const id of fn()) out.add(id)
    return out
  }
  /** Keep the transcripts of the runs `ids()` names when another run becomes
   * active. Returns the disposer. */
  function retainRuns(ids: () => readonly string[]): () => void {
    retainers.add(ids)
    return () => retainers.delete(ids)
  }

  /** Drop the transcripts of every run but the active one and the one just
   * left. Opening a run always replays its history, so a closed run's entries
   * are only memory — and on a phone a few long runs can get the tab killed. */
  function releaseInactiveRuns(): void {
    const keep = retained()
    // Only the runs still shown keep their file lists (the phone: active + last left).
    for (const id of Object.keys(state.filesByRun)) {
      if (id !== state.activeRunId && id !== lastLeftRunId && !keep.has(id)) {
        delete state.filesByRun[id]
        delete state.dirsByRun[id]
        delete state.fileStatusByRun[id]
      }
    }
    for (const id of state.runIds) {
      if (id === state.activeRunId || id === lastLeftRunId || keep.has(id)) continue
      const run = state.runs[id]
      if (!run || (!run.entries.length && !run.historyBuffer.length && !run.window)) continue
      run.entries = shallowEntries()
      run.toolIndex = markRaw(new Map())
      run.historyBuffer = []
      run.historyDone = false
      // The cache keeps its window; reopening reads it back.
      run.window = null
      run.historyEntries = 0
      run.page = null
      run.hasOlder = false
      run.loadingOlder = false
    }
  }

  function switchActiveRun(next: string | null): void {
    flushQueued()
    const prev = state.activeRunId
    if (prev !== next && prev !== null) lastLeftRunId = prev
    if (lastLeftRunId === next) lastLeftRunId = null
    state.activeRunId = next
    // Rehydrate runMeta for the incoming run so the phone composer and context
    // meter reflect it immediately (before the first run_meta frame arrives).
    // Reset to blank when no run is active (new-session composer on the phone).
    const cached = next !== null ? (state.metaByRun[next] ?? null) : null
    state.runMeta = {
      engine: cached?.engine ?? '',
      model: cached?.model ?? '',
      permissionMode: cached?.permissionMode ?? '',
      claudeAccountId: cached?.claudeAccountId ?? '',
      modelPin: cached?.modelPin ?? null,
      defaultEngine: cached?.defaultEngine ?? null,
      defaultModel: cached?.defaultModel ?? null,
      allowedTools: cached?.allowedTools ?? null,
    }
    releaseInactiveRuns()
  }

  /** Open a run (from the browse list or the seen set). Creates its view if the
   * run has not streamed anything yet, so history can be requested into it. */
  function setActiveRun(runId: string): void {
    ensureRun(runId)
    switchActiveRun(runId)
  }

  /** Return to the run browser (home). */
  function clearActiveRun(): void {
    switchActiveRun(null)
  }

  /** Optimistically echo the user's own turn into the timeline. The live SDK
   * stream does NOT replay our prompt, so — like the desktop `live.pushUser` —
   * the controller must render it itself. A later history rebuild resets and
   * replaces the entries (from the transcript), so this never duplicates. */
  function pushUser(runId: string, text: string, images?: ImageAttachment[]): void {
    flushQueued()
    const run = ensureRun(runId)
    const t = text.trim()
    if (!t && !(images && images.length)) return
    run.entries.push({ kind: 'user', text: t, ...(images && images.length ? { images } : {}), ts: Date.now() })
    run.status = 'running'
  }

  function clearPending(runId: string): void {
    setQueues(dropRun(state.pendingQueues, runId))
  }

  /** A `list_pending` was just sent: collect the prompts the Host re-sends. */
  /** Start a `list_pending` sync and return its token, or null while one is
   * already in flight (that one's ack covers this request too; a lost ack is
   * failed by the connection's timeout / link-down, which frees the slot). */
  function beginPendingSync(): number | null {
    const token = syncGate.begin()
    if (token !== null) resent = new Set()
    return token
  }

  /** Its ack arrived (after every re-sent prompt): drop prompts the Host no
   * longer has — they were answered elsewhere while this device was away. A
   * stale token (a sync abandoned by a reset) is ignored. Kept prompts keep
   * their `pendingSeenAt`; only dropped ones lose it. */
  function endPendingSync(token: number, accepted: boolean): void {
    if (!syncGate.end(token)) return
    if (accepted && resent) setQueues(retainPending(state.pendingQueues, resent))
    resent = null
  }

  /** The prompt awaiting an answer for `runId`, if any. */
  function pendingFor(runId: string | null): PermissionRequest | null {
    return runId ? (state.pendingByRun[runId] ?? null) : null
  }

  /** Run ids waiting on an answer other than `exceptRunId` — the browser badge. */
  function pendingElsewhere(exceptRunId: string | null): string[] {
    return Object.keys(state.pendingByRun).filter((id) => id !== exceptRunId)
  }

  function clearNotice(): void {
    state.notice = null
  }

  /** Drop everything (used when the connection is torn down / re-paired). */
  function reset(): void {
    // Frames still queued belong to the connection being torn down.
    queued = []
    state.runIds = []
    state.runs = {}
    state.activeRunId = null
    lastLeftRunId = null
    rebuilding.clear()
    hydrating.clear()
    awaitingTail.clear()
    state.runList = []
    state.workerList = []
    state.projectList = []
    state.pendingByRun = {}
    state.pendingQueues = {}
    state.pendingSeenAt = {}
    resent = null
    syncGate.reset()
    state.notice = null
    state.slashCommands = []
    state.savedPrompts = []
    state.engineModelOptions = []
    state.discoveredModels = { codex: [] }
    state.projectFiles = []
    state.runMeta = { engine: '', model: '', permissionMode: '', claudeAccountId: '', modelPin: null, defaultEngine: null, defaultModel: null, allowedTools: null }
    state.metaByRun = {}
    state.filesByRun = {}
    state.dirsByRun = {}
    state.fileStatusByRun = {}
    state.claudeAccountChoices = []
    state.claudeAccounts = []
    state.claudeWindows = null
    state.codexWindows = null
    state.planRefreshing = false
    state.radarSnapshots = null
    state.radarDoneRules = null
    state.radarThresholds = null
  }

  return {
    state,
    apply,
    pushUser,
    setActiveRun,
    clearActiveRun,
    clearPending,
    beginPendingSync,
    endPendingSync,
    pendingFor,
    pendingElsewhere,
    clearNotice,
    reset,
    historyQuery,
    requestOlder,
    olderFailed,
    requestJump,
    jumpFailed,
    requestNewer,
    newerFailed,
    leaveJump,
    clearCache,
    clearAttention,
    bindCacheHost,
    retainRuns,
  }
}

export type RunStore = ReturnType<typeof createRunStore>
