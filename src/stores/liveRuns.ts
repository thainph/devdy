import { defineStore } from 'pinia'
import { reactive, computed, shallowReactive, toRaw } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import {
  applyStreamEvent,
  extractContextTokens,
  extractTurnTotalTokens,
  isCompactBoundary,
  pushLogLine,
  scanNewEntries,
  settlePartials,
  type StreamEntry,
  type StreamState,
  type ImageAttachment,
} from '@/lib/streamEvents'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import { useRunsStore } from './runs'
import { useToolPermissionsStore } from './toolPermissions'
import { useProjectsStore } from './projects'

/** An assistant message calling a devdy MCP tool that creates projects / links repos. */
function usesProjectWriteTool(p: Record<string, unknown> | null): boolean {
  if (p?.type !== 'assistant') return false
  const content = (p.message as { content?: unknown } | undefined)?.content
  return (
    Array.isArray(content) &&
    content.some(
      (b) =>
        b?.type === 'tool_use' && typeof b.name === 'string' && /^mcp__devdy__(projects_create|repos_add|repos_remove)$/.test(b.name),
    )
  )
}

/**
 * In-memory streaming state for a single run. Lives in this store (not in
 * RunView) so it — and the Tauri event listeners that feed it — survive
 * navigating away from the run screen and switching between runs. That lets
 * several runs stream concurrently and keep accumulating output while the user
 * is looking at a different run.
 */
export interface LiveSession {
  runId: string
  projectId: string
  /**
   * Shallow-reactive: only slot writes / array ops are tracked, never fields of
   * an entry. Replace an entry (`entries[i] = {...}`) instead of mutating it.
   */
  entries: StreamEntry[]
  /** Shallow-reactive too: trimmed by swapping in a new array, never per line. */
  outputLines: { text: string; isStderr: boolean }[]
  hasStreamEvents: boolean
  /**
   * The transcript (`entries` / `outputLines`) was released to save memory —
   * a finished run nobody has opened since. The metadata (status, unread mark)
   * stays; opening the run reads its log from disk instead, and a resume
   * starts the session over (see `ensure`).
   */
  entriesDropped: boolean
  status: string
  sessionId: string | null
  permissionQueue: PermissionRequest[]
  /**
   * Tool names the user chose to auto-allow. Seeded from the project's
   * persisted "allow always" list and extended as the user grants more.
   */
  allowedTools: string[]
  /**
   * Tool names the user chose to auto-deny. Seeded from the project's
   * persisted "deny always" list and extended as the user denies more.
   */
  deniedTools: string[]
  /** Model id from `system.init` — used to resolve the context-window limit. */
  model: string | null
  /** Estimated tokens occupying the context window after the latest turn. */
  contextTokens: number
  /** True once a per-message `assistant` usage has set contextTokens this run. */
  sawAssistantUsage: boolean
  /** Slash commands advertised by the engine on `system.init` (Claude). */
  slashCommands: string[]
  /** Real claude.ai subscription rate-limit windows, when reported (Claude). */
  rateLimit: RateLimitWindows | null
  /** Set when a turn just tipped the global budget over — the next turn is blocked. */
  budgetBlocked: boolean
  /**
   * True once the run has finished (run:done) but the user hasn't opened it
   * since. Drives the unread mark on the Dashboard's latest runs; it
   * is cleared by `markSeen` when the user views the run. The finished status
   * itself lives in `status` (done / failed / cancelled).
   */
  notifyDone: boolean
  /**
   * Non-destructive liveness notices from the backend watchdog (`run:attention`):
   * the turn has been quiet for long, or a tool has been running for long. Shown
   * as a banner with a stop action; never acted on automatically.
   */
  attention: RunAttention[]
  /**
   * How many `result` entries (finished turns) the store has applied. A cheap
   * per-turn key for watchers that would otherwise walk `entries` to find one.
   */
  resultCount: number
  /**
   * Byte offset where the run's earlier on-disk log ends, for a session this
   * store first saw on a resume driven from outside RunView (PR Inbox
   * re-review, Remote Control, a conductor follow-up). Such a session holds only
   * the new turns, so RunView prepends the older log once (`prependHistory`)
   * and clears this. Null when there is nothing left to seed.
   */
  historyEnd: number | null
}

/** One liveness notice, keyed so the backend can clear it when it resolves. */
export interface RunAttention {
  key: string
  kind: string
  /** English fallback text; the UI localizes by `kind` + `params` when it can. */
  message: string
  params: { mins?: number; secs?: number; tool?: string }
}

/** A single rate-limit window: percent used (0-100) and ISO reset time. */
export interface RateLimitWindow {
  utilization: number | null
  resetsAt: string | null
}
export interface RateLimitWindows {
  fiveHour?: RateLimitWindow
  sevenDay?: RateLimitWindow
}

const SLASH_CACHE_KEY = 'devdy.slashCommands'

/**
 * Cap on `outputLines` (the raw stdout/stderr view). These are kept in ADDITION
 * to `entries` — the same line is pushed to both — so an uncapped run holds the
 * whole transcript twice in the heap. The raw view is a debugging aid where only
 * the recent tail matters; the full text is always on disk in the run log.
 */
const MAX_OUTPUT_LINES = 2000
/** Trim in chunks so a long run doesn't pay an array copy on every single line. */
const OUTPUT_TRIM_SLACK = 500

/**
 * How many FINISHED sessions to keep in memory. Sessions were never evicted:
 * `discard` is only called on explicit user actions, so every run opened during
 * an app session stayed resident until the app closed. Running sessions are
 * never counted or evicted — see `evictTerminalSessions` for the full guard list.
 */
const MAX_TERMINAL_SESSIONS = 5

const TERMINAL_STATUSES = new Set(['done', 'failed', 'cancelled'])

/** A `run:output` line waiting in a run's flush buffer, in order with its events. */
class BufferedOutput {
  line: string
  isStderr: boolean
  level: string | undefined
  constructor(line: string, isStderr: boolean, level: string | undefined) {
    this.line = line
    this.isStderr = isStderr
    this.level = level
  }
}

/**
 * Append a raw output line, trimming the oldest once the cap is exceeded. The
 * trim swaps in a new array: a `splice` from the front would shift (and
 * trigger) every remaining index.
 */
function pushOutputLine(s: LiveSession, text: string, isStderr: boolean) {
  s.outputLines.push({ text, isStderr })
  if (s.outputLines.length > MAX_OUTPUT_LINES + OUTPUT_TRIM_SLACK) {
    s.outputLines = shallowReactive(s.outputLines.slice(-MAX_OUTPUT_LINES))
  }
}

// Built-in slash commands each engine ships with, used to seed the palette on
// the very first session (before any `system.init` has been observed and
// cached). The live init list — which also includes project/user custom
// commands and skills — replaces this as soon as a run starts.
const BUILTIN_SLASH_COMMANDS: Record<string, string[]> = {
  claude: ['compact', 'clear', 'context', 'init', 'review', 'security-review', 'usage', 'cost', 'help'],
  codex: ['compact', 'clear', 'init', 'review'],
}

function loadSlashCache(): Record<string, string[]> {
  try {
    const raw = localStorage.getItem(SLASH_CACHE_KEY)
    const obj = raw ? JSON.parse(raw) : {}
    return obj && typeof obj === 'object' ? obj : {}
  } catch {
    return {}
  }
}

export const useLiveRunsStore = defineStore('liveRuns', () => {
  // Reactive registry of streaming sessions, keyed by run id.
  const sessions = reactive(new Map<string, LiveSession>())
  // Side tables that don't need to be reactive (and shouldn't be proxied).
  const toolIndexes = new Map<string, Map<string, number>>()
  const unlisteners = new Map<string, UnlistenFn[]>()
  // Subscribers notified when a run emits `run:done`. Kept across turns on
  // purpose — a persistent run fires this on EVERY finished turn, and a
  // subscriber can re-arm its listeners before the next turn.
  const doneCallbacks = new Map<string, Set<(status: string) => void>>()
  // App-wide subscribers notified on EVERY run's `run:done` (e.g. the native
  // "session finished" notifier), regardless of which run it is.
  const anyDoneCallbacks = new Set<(runId: string, projectId: string, status: string) => void>()
  // Runs the backend has announced as live (`run:activated`) and that haven't
  // emitted `run:done` since. This is the backend's view, independent of
  // `s.status`, so a session can never be evicted — and lose its permission
  // listener — while its sidecar is still running.
  const activeRunIds = new Set<string>()
  // Permission request ids already handled per run, so a request delivered both
  // live and through `list_pending_permissions` recovery is processed once.
  const seenPermissionIds = new Map<string, Set<string>>()
  // Per-run handler for an incoming request (set while the run is listened), so
  // a re-sync from the backend can feed recovered prompts through the same path.
  const permissionHandlers = new Map<string, (req: PermissionRequest) => void>()
  // Requests whose answer is in flight / was delivered. A request leaves the
  // queue only once its answer reached the backend; these ids keep a re-sync
  // from resurrecting a prompt the backend hasn't dropped yet.
  const respondingIds = new Set<string>()
  const answeredIds = new Set<string>()
  // App-wide subscribers for "this prompt is still waiting" reminders (native
  // notification re-fire, see PermissionNotifier).
  const reminderCallbacks = new Set<(runId: string, projectId: string, request: PermissionRequest) => void>()
  // How far each session's entries were scanned for sessionId / model / results
  // (see `scanNewEntries`), so a flush only looks at what it appended.
  const scannedUpTo = new Map<string, number>()
  // Runs holding lines this store added itself (budget notice, a failed
  // permission answer, RunView's failure output): they never reach the on-disk
  // log, so such a session's transcript is never dropped (`dropEntries`).
  const localLineRuns = new Set<string>()

  // ── Store-wide flush scheduler ──────────────────────────────────────────
  // Every listened run buffers its incoming events; ONE frame callback drains
  // all of them, so N streaming runs cost one rAF and one render pass per frame
  // rather than N. A setTimeout fallback covers a hidden window (rAF is paused
  // there) so a background run's state still advances.
  const dirtyRuns = new Map<string, () => void>()
  let flushQueued = false
  function flushAllRuns() {
    flushQueued = false
    const fns = [...dirtyRuns.values()]
    dirtyRuns.clear()
    for (const fn of fns) {
      try {
        fn()
      } catch (e) {
        console.error('[liveRuns] flush failed', e) // one bad run must not stall the rest
      }
    }
  }
  function scheduleRunFlush(runId: string, flush: () => void) {
    dirtyRuns.set(runId, flush)
    if (flushQueued) return
    flushQueued = true
    if (typeof document !== 'undefined' && document.hidden) {
      setTimeout(flushAllRuns, 48)
      return
    }
    requestAnimationFrame(flushAllRuns)
    // A frame queued just before the window hides never fires; without this
    // every run would stall until it's shown again. A late extra flush is a no-op.
    setTimeout(() => {
      if (flushQueued) flushAllRuns()
    }, 250)
  }

  // Slash commands advertised by each engine on `system.init`, cached (and
  // persisted) per engine so a brand-new session — which hasn't produced an
  // init event yet — can still offer the palette from a prior session.
  const slashCommandCache = reactive<Record<string, string[]>>(loadSlashCache())
  function cacheSlashCommands(engine: string | undefined | null, cmds: string[]) {
    if (!engine || !cmds.length) return
    slashCommandCache[engine] = cmds
    try {
      localStorage.setItem(SLASH_CACHE_KEY, JSON.stringify(slashCommandCache))
    } catch {
      /* storage unavailable — in-memory cache still works for this session */
    }
  }
  function cachedSlashCommands(engine: string | undefined | null): string[] {
    if (!engine) return []
    return slashCommandCache[engine] || BUILTIN_SLASH_COMMANDS[engine] || []
  }

  // Last time each session was created or looked at, for LRU eviction. Kept out
  // of the session object so touching it never triggers a reactive re-render.
  const lastTouched = new Map<string, number>()
  function touch(runId: string) {
    lastTouched.set(runId, Date.now())
  }

  // Runs a view is showing right now, by the view that shows them. A view only
  // touches its session when it re-reads it, so while other runs stream and
  // finish, the one on screen can drift to the back of the LRU order; it must
  // never be evicted from under the transcript showing it.
  const shownRuns = new Map<symbol, string>()
  function setShown(token: symbol, runId: string | null) {
    if (runId) shownRuns.set(token, runId)
    else shownRuns.delete(token)
  }

  /**
   * Reclaim the least-recently-touched finished sessions once more than
   * `MAX_TERMINAL_SESSIONS` of them hold a transcript.
   *
   * A session is only ever a candidate when ALL of these hold, because each one
   * means something still depends on the in-memory state:
   *  1. status is terminal — a running session is still accumulating output;
   *  2. `permissionQueue` is empty — a pending prompt must survive even if the
   *     status already went terminal (an abnormal combination, but dropping it
   *     would strand a prompt the user can never answer);
   *  3. no `doneCallbacks` — a subscriber registered these and keeps them across
   *     turns on purpose; evicting would break its relay mid-conversation;
   *  4. the backend hasn't reported it live (`activeRunIds`) — a run resumed
   *     from the backend (e.g. a conductor follow-up) can still carry a stale
   *     terminal `status`, and evicting it drops the listener that answers its
   *     permission prompts, hanging the run.
   *  5. no view is showing it (`setShown`).
   * An unread one (`notifyDone`: the Dashboard still marks it until the user
   * opens it) only has its transcript dropped (`dropEntries`) — the session
   * itself carries that mark — unless it holds lines that aren't in the
   * on-disk log (`localLineRuns`), then it is kept whole. Others are
   * discarded outright.
   */
  function evictTerminalSessions() {
    const candidates: { runId: string; touched: number; unread: boolean }[] = []
    sessions.forEach((s, id) => {
      if (s.entriesDropped) return
      if (s.notifyDone && localLineRuns.has(id)) return
      if (!TERMINAL_STATUSES.has(s.status)) return
      if (s.permissionQueue.length) return
      if (doneCallbacks.get(id)?.size) return
      if (activeRunIds.has(id)) return
      for (const shown of shownRuns.values()) if (shown === id) return
      candidates.push({ runId: id, touched: lastTouched.get(id) ?? 0, unread: s.notifyDone })
    })
    if (candidates.length <= MAX_TERMINAL_SESSIONS) return
    candidates.sort((a, b) => a.touched - b.touched)
    for (const c of candidates.slice(0, candidates.length - MAX_TERMINAL_SESSIONS)) {
      if (c.unread) dropEntries(c.runId)
      else discard(c.runId)
    }
  }

  /** Release a finished session's transcript but keep the session (see `entriesDropped`). */
  function dropEntries(runId: string) {
    const s = sessions.get(runId)
    if (!s) return
    s.entries = shallowReactive([])
    s.outputLines = shallowReactive([])
    s.entriesDropped = true
    toolIndexes.set(runId, new Map())
    scannedUpTo.delete(runId)
  }

  function get(runId: string): LiveSession | undefined {
    const s = sessions.get(runId)
    if (s) touch(runId)
    return s
  }

  function ensure(runId: string, projectId: string): LiveSession {
    let s = sessions.get(runId)
    // A session whose transcript was dropped can't be continued in place: a
    // new turn would show without the turns before it. Start it over, as for
    // a run that was never in memory.
    if (s?.entriesDropped) {
      discard(runId)
      s = undefined
    }
    if (!s) {
      s = reactive({
        runId,
        projectId,
        // Shallow: a deep proxy per entry made every stream event pay for
        // tracking on each field read, across every live run.
        entries: shallowReactive([] as StreamEntry[]),
        outputLines: shallowReactive([] as { text: string; isStderr: boolean }[]),
        hasStreamEvents: false,
        entriesDropped: false,
        status: 'running',
        sessionId: null as string | null,
        permissionQueue: [] as PermissionRequest[],
        allowedTools: [] as string[],
        deniedTools: [] as string[],
        model: null as string | null,
        contextTokens: 0,
        sawAssistantUsage: false,
        slashCommands: [] as string[],
        rateLimit: null as RateLimitWindows | null,
        budgetBlocked: false,
        notifyDone: false,
        attention: [] as RunAttention[],
        resultCount: 0,
        historyEnd: null,
      }) as LiveSession
      // Seed the per-run allow/deny lists with the standing choices the user
      // made for this project in earlier runs, so they apply again here.
      const perms = useToolPermissionsStore()
      s.allowedTools = perms.getAllow(projectId)
      s.deniedTools = perms.getDeny(projectId)
      sessions.set(runId, s)
      toolIndexes.set(runId, new Map())
      // A new session arriving is the natural moment to reclaim old ones.
      evictTerminalSessions()
    }
    touch(runId)
    return s
  }

  /** Begin a fresh turn: drop any accumulated state and stop old listeners. */
  function reset(runId: string, projectId: string): LiveSession {
    discard(runId)
    return ensure(runId, projectId)
  }

  function pushUser(
    runId: string,
    projectId: string,
    text: string,
    images?: ImageAttachment[],
  ) {
    const s = ensure(runId, projectId)
    s.hasStreamEvents = true
    s.entries.push({ kind: 'user', text, ...(images?.length ? { images } : {}), ts: Date.now() })
  }

  function setStatus(runId: string, status: string) {
    const s = sessions.get(runId)
    if (s) s.status = status
  }

  function isListening(runId: string): boolean {
    return unlisteners.has(runId)
  }

  /** Normalize an epoch (s or ms) or ISO timestamp into an ISO string. */
  function toIso(v: unknown): string | null {
    if (typeof v === 'string') return v
    if (typeof v === 'number') {
      const ms = v > 1e12 ? v : v * 1000
      return new Date(ms).toISOString()
    }
    return null
  }

  /** Fold claude.ai rate-limit info from system.init or rate_limit_event. */
  function captureRateLimit(s: LiveSession, p: Record<string, unknown> | null) {
    if (!p) return
    if (p.type === 'system' && p.subtype === 'init' && p.rate_limits && typeof p.rate_limits === 'object') {
      const rl = p.rate_limits as Record<string, unknown>
      const win = (k: string): RateLimitWindow | undefined => {
        const w = rl[k] as Record<string, unknown> | null | undefined
        if (!w) return undefined
        return {
          utilization: typeof w.utilization === 'number' ? w.utilization : null,
          resetsAt: toIso(w.resets_at),
        }
      }
      s.rateLimit = { fiveHour: win('five_hour'), sevenDay: win('seven_day') }
    } else if (p.type === 'rate_limit_event' && p.rate_limit_info && typeof p.rate_limit_info === 'object') {
      const info = p.rate_limit_info as Record<string, unknown>
      const win: RateLimitWindow = {
        utilization: typeof info.utilization === 'number' ? info.utilization : null,
        resetsAt: toIso(info.resetsAt),
      }
      const next: RateLimitWindows = { ...(s.rateLimit ?? {}) }
      if (info.rateLimitType === 'five_hour') next.fiveHour = win
      else if (typeof info.rateLimitType === 'string' && info.rateLimitType.startsWith('seven_day')) next.sevenDay = win
      s.rateLimit = next
    }
  }

  /**
   * The backend announced this run as live (`run:activated`): a fresh start or
   * a resume, possibly driven from outside this window (conductor follow-up,
   * Remote Control). `startListening` is a no-op when listeners survived the
   * previous turn, so reset the turn state here — otherwise the session keeps
   * the terminal status from its last `run:done` and becomes evictable while
   * running.
   *
   * `historyEnd` is the backend's log size before a resume (null on a fresh
   * start). A session created here starts empty, so it remembers where the
   * earlier log ends for RunView to seed; an existing session already holds it.
   */
  async function activate(runId: string, projectId: string, historyEnd?: number | null) {
    // A dropped session starts over (see `ensure`) — discarded here, BEFORE
    // the run is marked live: `discard` would otherwise clear that mark again
    // and leave a running session evictable.
    if (sessions.get(runId)?.entriesDropped) discard(runId)
    activeRunIds.add(runId)
    const isNew = !sessions.has(runId)
    const s = ensure(runId, projectId)
    if (isNew && historyEnd) s.historyEnd = historyEnd
    s.status = 'running'
    s.notifyDone = false
    await startListening(runId, projectId)
  }

  /**
   * Attach the run's Tauri event listeners. Idempotent — calling it again for
   * an already-listened run is a no-op, so it's safe to call on every view
   * (re)load. Listeners stay attached until the run emits `run:done`.
   */
  async function startListening(runId: string, projectId: string) {
    if (unlisteners.has(runId)) return
    // Start a dropped session over before reserving the listener slot: the
    // `ensure` below would otherwise discard it — and the slot with it.
    if (sessions.get(runId)?.entriesDropped) discard(runId)
    // Reserve the slot SYNCHRONOUSLY before the `await listen(...)` calls below.
    // Two callers can fire in the same tick (e.g. RunView's `run:activated`
    // handler and the Conductor workspace's watcher both starting the conductor
    // run); without this reservation both pass the guard above before either
    // reaches the final `unlisteners.set`, each registers a full listener set,
    // and every `run:event` is then processed twice → duplicated chat entries.
    // The reserved array doubles as this call's ownership token: a discard +
    // restart while we await below installs a NEW slot, and only the call whose
    // slot is still in place may keep its listeners.
    const slot: UnlistenFn[] = []
    unlisteners.set(runId, slot)
    const owns = () => unlisteners.get(runId) === slot
    const runsStore = useRunsStore()
    const s = ensure(runId, projectId)
    const toolIndex = toolIndexes.get(runId)!
    const fns: UnlistenFn[] = []

    // ── Batched stream-event processing ─────────────────────────────────────
    // Stream events arrive in rapid bursts (tool spam, or the flush released
    // when a permission is allowed). Applying + re-rendering per event freezes
    // the main thread. Buffer the raw payloads — and `run:output` lines, in
    // arrival order, since both land in `entries` — and let the store-wide
    // scheduler drain them once per frame.
    let eventBuffer: unknown[] = []
    // The devdy MCP sidecar writes projects/repos straight into the DB with no
    // Tauri event: refetch once the tool's result comes back.
    let projectsDirty = false
    function flushEvents() {
      dirtyRuns.delete(runId)
      if (!eventBuffer.length) return
      const batch = eventBuffer
      eventBuffer = []
      for (const payload of batch) {
        if (payload instanceof BufferedOutput) {
          const { line, isStderr, level } = payload
          pushOutputLine(s, line, isStderr)
          if (s.hasStreamEvents) {
            // Diagnostics fold into runs (`pushLogLine`); stderr lines stay one
            // entry each — they are the ones a user needs to read.
            if (level && level !== 'error') pushLogLine(s.entries, level, line)
            else if (isStderr) s.entries.push({ kind: 'error', text: line })
          }
          continue
        }
        s.hasStreamEvents = true
        applyStreamEvent({ entries: s.entries, toolIndex }, payload, Date.now())
        const p = payload as Record<string, unknown> | null
        if (usesProjectWriteTool(p)) projectsDirty = true
        else if (projectsDirty && (p?.type === 'user' || p?.type === 'result')) {
          projectsDirty = false
          void useProjectsStore().fetchProjects()
        }
        // Capture slash commands advertised on system.init (Claude only).
        if (p && p.type === 'system' && p.subtype === 'init' && Array.isArray(p.slash_commands)) {
          s.slashCommands = (p.slash_commands as unknown[]).map((c) => String(c))
          const engine = runsStore.runs.find((r) => r.id === runId)?.engine
          cacheSlashCommands(engine, s.slashCommands)
        }
        // Capture real claude.ai rate-limit windows (Claude subscription only).
        captureRateLimit(s, p)
        // Track context-window occupancy from usage; reset on compaction.
        // Use the LATEST per-message `assistant` usage (the whole prior history
        // rides in as cache_read, so the newest message is the true current
        // window size). A high-water max would pin the meter to an earlier spike
        // and never fall after a compaction/resume shrinks the window — which is
        // exactly what Claude's own context indicator reports. The `result`
        // event's usage is a cumulative per-turn sum that over-counts, so it is
        // only a fallback for engines that never emit per-message usage.
        if (isCompactBoundary(payload)) {
          s.contextTokens = 0
          s.sawAssistantUsage = false
        } else {
          const ctx = extractContextTokens(payload)
          if (ctx !== null) {
            s.contextTokens = ctx
            s.sawAssistantUsage = true
          } else if (!s.sawAssistantUsage) {
            const total = extractTurnTotalTokens(payload)
            if (total !== null) s.contextTokens = total
          }
        }
      }
      // sessionId/model come from a system entry and the turn count from result
      // entries. Only scan what was appended since the last flush (incl. entries
      // seeded from history by RunView); a full walk per flush grew costly on
      // long sessions times many runs.
      const scan = scanNewEntries(toRaw(s.entries), scannedUpTo.get(runId) ?? 0)
      scannedUpTo.set(runId, scan.next)
      if (scan.sessionId) s.sessionId = scan.sessionId
      if (scan.model) s.model = scan.model
      if (scan.results) s.resultCount += scan.results
    }
    const scheduleFlush = () => scheduleRunFlush(runId, flushEvents)

    fns.push(
      await listen<{ run_id: string; line: string; is_stderr: boolean; level?: string }>(
        `run:output:${runId}`,
        (event) => {
          // A superseded call (see `owns`) must not buffer — nor claim the
          // run's flush slot from the call that replaced it.
          if (!owns()) return
          const { line, is_stderr, level } = event.payload
          eventBuffer.push(new BufferedOutput(line, is_stderr, level))
          scheduleFlush()
        },
      ),
    )

    // The backend coalesces a run's stream events (~40ms) into one array.
    fns.push(
      await listen<unknown[]>(`run:events:${runId}`, (event) => {
        if (!owns()) return
        const batch = event.payload
        if (!Array.isArray(batch) || !batch.length) return
        for (const payload of batch) eventBuffer.push(payload)
        scheduleFlush()
      }),
    )

    fns.push(
      await listen<{ run_id: string; status: string }>(`run:done:${runId}`, (event) => {
        // A superseded call's listener (alive only until its awaits finish)
        // must not settle — or stop — the session that replaced it.
        if (!owns()) return
        flushEvents() // drain any events still buffered this frame before stopping
        settlePartials(s.entries) // a sidecar that died mid-block sent no `result`
        activeRunIds.delete(runId)
        seenPermissionIds.delete(runId)
        s.status = event.payload.status
        s.permissionQueue = []
        s.attention = []
        for (const id of answeredIds) if (id.startsWith(`${runId}:`)) answeredIds.delete(id)
        // Flag the run unread (Dashboard). It stays
        // until the user opens this run (markSeen). If the run is already on
        // screen, RunView acknowledges it immediately so nothing shows.
        // Conductor workers never flag one: their conductor relays the result,
        // so only the conductor's own finish is worth surfacing.
        s.notifyDone = !runsStore.runMeta.get(runId)?.conductor_run_id
        const r = runsStore.runs.find((x) => x.id === runId)
        if (r) r.status = event.payload.status as typeof r.status
        // Only refresh the shared run list when it actually belongs to this
        // run's project. With multi-project tabs the foreground RunView may be
        // showing a DIFFERENT project; refetching here would clobber its list
        // (`currentRun` would vanish, popping panels open). The owning project's
        // list refreshes on its own when its tab is next viewed (RunView mount),
        // and the in-place `r.status` above keeps it correct if it is loaded.
        if (runsStore.loadedProjectId === projectId) {
          runsStore.fetchRuns(projectId).catch(() => {})
        }
        // Notify `run:done` subscribers AFTER state is settled, so a callback
        // that reads `entries` sees the fully-drained turn.
        const cbs = doneCallbacks.get(runId)
        if (cbs) for (const cb of cbs) {
          try { cb(event.payload.status) } catch { /* subscriber error must not break teardown */ }
        }
        for (const cb of anyDoneCallbacks) {
          try { cb(runId, projectId, event.payload.status) } catch { /* subscriber error must not break teardown */ }
        }
        stopListening(runId)
      }),
    )

    fns.push(
      await listen<{ run_id: string; source: string; percent: number }>(
        `run:budget_exceeded:${runId}`,
        (event) => {
          if (!owns()) return
          // A turn just tipped the global budget over. The backend will refuse
          // the next turn; flag it so the UI can warn and disable quick-send.
          flushEvents() // keep the notice after the transcript that preceded it
          s.budgetBlocked = true
          const pct = event.payload.percent
          const what = event.payload.source === 'plan' ? 'subscription plan' : 'token budget'
          const line = `⚠ Budget reached: ${pct}% of the ${what} limit. New turns are blocked (override per turn to continue).`
          pushOutputLine(s, line, true)
          localLineRuns.add(runId)
          if (s.hasStreamEvents) s.entries.push({ kind: 'error', text: line })
        },
      ),
    )

    fns.push(
      await listen<{
        key: string
        kind?: string
        message?: string
        params?: RunAttention['params']
        active: boolean
      }>(
        `run:attention:${runId}`,
        (event) => {
          if (!owns()) return
          const { key, kind, message, params, active } = event.payload
          const rest = s.attention.filter((a) => a.key !== key)
          s.attention = active
            ? [...rest, { key, kind: kind ?? '', message: message ?? '', params: params ?? {} }]
            : rest
        },
      ),
    )

    const handlePermissionRequest = (req: PermissionRequest) => {
      let seen = seenPermissionIds.get(runId)
      if (!seen) {
        seen = new Set()
        seenPermissionIds.set(runId, seen)
      }
      if (seen.has(req.request_id)) return
      seen.add(req.request_id)
      // Standing allow/deny choices apply even while a paired phone watches
      // this run: the phone sets them with the same Always buttons, and the
      // Host tells it to drop a prompt answered here (`permission_resolved`),
      // so asking again remotely would only undo the choice.
      // AskUserQuestion must always reach the user — auto-deciding it would
      // submit empty answers. Other tools honor the project's standing
      // deny/allow choices (deny wins if both somehow apply).
      if (req.tool_name !== 'AskUserQuestion') {
        // A failed auto-answer falls back to a visible prompt (see respond).
        if (s.deniedTools.includes(req.tool_name)) {
          void respondPermission(runId, req, 'deny', { reason: 'Auto-denied for this project' })
          return
        }
        if (s.allowedTools.includes(req.tool_name)) {
          void respondPermission(runId, req, 'allow', {
            reason: 'Auto-allowed for this session',
            // The tool is already on the project's standing allow list, so
            // let the engine cache it too (codex `acceptForSession`) rather
            // than prompting through this path again for every call.
            remember: true,
          })
          return
        }
      }
      s.permissionQueue.push(req)
    }

    if (owns()) permissionHandlers.set(runId, handlePermissionRequest)

    fns.push(
      await listen<PermissionRequest>(`run:permission_request:${runId}`, (event) => {
        if (owns()) handlePermissionRequest(event.payload)
      }),
    )

    fns.push(
      // The backend watchdog: a prompt has been waiting a long time. Make sure it
      // is actually on screen (re-sync from the backend — the window may have
      // been lost, e.g. across sleep) and let subscribers re-alert the user.
      await listen<{ request_id: string }>(`run:permission_reminder:${runId}`, async (event) => {
        await resyncPermissions(runId)
        const req = s.permissionQueue.find((p) => p.request_id === event.payload.request_id)
        if (!req) return
        for (const cb of reminderCallbacks) {
          try { cb(runId, projectId, req) } catch { /* subscriber error must not break others */ }
        }
      }),
    )

    fns.push(
      // A remote Controller (or the broker) answered a permission request. The
      // desktop's own reply path already shifts the queue, so this listener
      // mainly covers the remote case: drop the still-pending prompt by
      // request_id. Idempotent — a no-op if it was already removed.
      // `remember` means the remote chose Always: store the standing choice the
      // same way the desktop's own Always buttons do.
      await listen<{ request_id: string; remember?: 'allow' | 'deny'; tool_name?: string }>(
        `run:permission_resolved:${runId}`,
        (event) => {
          const { request_id, remember, tool_name } = event.payload
          const i = s.permissionQueue.findIndex((p) => p.request_id === request_id)
          // The Host names the tool with an Always, so the choice is kept even
          // when this window never queued the prompt (or already dropped it).
          const tool = tool_name ?? (i !== -1 ? s.permissionQueue[i].tool_name : null)
          if (i !== -1) s.permissionQueue.splice(i, 1)
          if (tool && tool !== 'MCP' && tool !== 'AskUserQuestion' && tool !== 'ExitPlanMode') {
            if (remember === 'allow') rememberAllowedTool(runId, tool, request_id)
            else if (remember === 'deny') rememberDeniedTool(runId, tool, request_id)
          }
        },
      ),
    )

    // If stopListening ran while we were awaiting the listen() calls, its slot
    // was deleted (or replaced by a newer call's) — honor that and tear down
    // what we just created rather than resurrecting a stale listener set.
    if (!owns()) {
      fns.forEach((f) => f())
      if (dirtyRuns.get(runId) === flushEvents) dirtyRuns.delete(runId)
      return
    }
    slot.push(...fns)

    // Recover prompts emitted before this listener existed (e.g. the session
    // was evicted and re-created mid-run). Without this the sidecar stays
    // blocked on a request no window ever received.
    try {
      const pending = await runsStore.listPendingPermissions(runId)
      if (owns()) pending.forEach(handlePermissionRequest)
    } catch {
      /* run not live / backend unavailable — nothing to recover */
    }
  }

  /**
   * Re-sync a run's open prompts from the backend: anything the backend is still
   * waiting on but the queue lost (a dropped window, a missed event, a failed
   * answer) is shown again. Never re-adds a prompt whose answer is in flight.
   */
  async function resyncPermissions(runId: string) {
    const handler = permissionHandlers.get(runId)
    const s = sessions.get(runId)
    if (!handler || !s) return
    let pending: PermissionRequest[]
    try {
      pending = await useRunsStore().listPendingPermissions(runId)
    } catch {
      return
    }
    for (const req of pending) {
      if (s.permissionQueue.some((p) => p.request_id === req.request_id)) continue
      if (respondingIds.has(req.request_id) || answeredIds.has(`${runId}:${req.request_id}`)) continue
      seenPermissionIds.get(runId)?.delete(req.request_id)
      handler(req)
    }
  }

  /** Re-sync every listened run (e.g. after the machine wakes up). */
  function resyncAllPermissions() {
    for (const runId of permissionHandlers.keys()) void resyncPermissions(runId)
  }

  /**
   * Deliver the user's (or a standing rule's) answer to a prompt. The prompt
   * leaves the queue only once the backend accepted the answer; on failure it
   * stays (or, for an auto-answer, is shown) so the user can answer again.
   */
  async function respondPermission(
    runId: string,
    req: PermissionRequest,
    decision: 'allow' | 'deny' | 'ask',
    opts: { reason?: string; remember?: boolean; answers?: Record<string, string> } = {},
  ): Promise<boolean> {
    if (respondingIds.has(req.request_id)) return false
    respondingIds.add(req.request_id)
    try {
      await useRunsStore().respondPermission(req.run_id, req.request_id, decision, opts.reason, {
        remember: opts.remember,
        answers: opts.answers,
      })
      answeredIds.add(`${runId}:${req.request_id}`)
      const s = sessions.get(runId)
      if (s) {
        const i = s.permissionQueue.findIndex((p) => p.request_id === req.request_id)
        if (i !== -1) s.permissionQueue.splice(i, 1)
      }
      return true
    } catch (e) {
      const s = sessions.get(runId)
      if (s && !s.permissionQueue.some((p) => p.request_id === req.request_id)) s.permissionQueue.push(req)
      const line = `⚠ Couldn't send the permission answer for ${req.tool_name}: ${String(e)}. The request is still open — answer it again to retry, or stop the session.`
      if (s) {
        pushOutputLine(s, line, true)
        localLineRuns.add(runId)
        if (s.hasStreamEvents) s.entries.push({ kind: 'error', text: line })
      }
      return false
    } finally {
      respondingIds.delete(req.request_id)
    }
  }

  /** Subscribe to "prompt still waiting" reminders. Returns an unsubscribe fn. */
  function onPermissionReminder(
    cb: (runId: string, projectId: string, request: PermissionRequest) => void,
  ): () => void {
    reminderCallbacks.add(cb)
    return () => {
      reminderCallbacks.delete(cb)
    }
  }

  // A machine waking from sleep (or the app returning to the foreground) is
  // exactly when a prompt window may have gone missing: re-sync them all.
  if (typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) resyncAllPermissions()
    })
  }
  if (typeof window !== 'undefined') window.addEventListener('focus', resyncAllPermissions)

  function stopListening(runId: string) {
    permissionHandlers.delete(runId)
    const fns = unlisteners.get(runId)
    if (fns) {
      fns.forEach((f) => f())
      unlisteners.delete(runId)
    }
  }

  /**
   * Apply a new standing choice to every live run of the project: their allow /
   * deny lists, and the prompts for `tool` they already queued. Parallel tool
   * calls queue several prompts for one tool before the first is answered, and
   * those never pass `handlePermissionRequest` again — without this sweep each
   * would still be asked after Always. `skipRequestId` is the prompt whose own
   * answer is already being delivered.
   */
  function applyStandingChoice(
    projectId: string,
    tool: string,
    decision: 'allow' | 'deny',
    skipRequestId?: string,
  ) {
    sessions.forEach((s, id) => {
      if (s.projectId !== projectId) return
      const [add, drop] = decision === 'allow' ? [s.allowedTools, s.deniedTools] : [s.deniedTools, s.allowedTools]
      if (!add.includes(tool)) add.push(tool)
      const i = drop.indexOf(tool)
      if (i !== -1) drop.splice(i, 1)
      if (tool === 'AskUserQuestion') return
      for (const req of [...s.permissionQueue]) {
        if (req.tool_name !== tool || req.once_only || req.request_id === skipRequestId) continue
        if (decision === 'deny') void respondPermission(id, req, 'deny', { reason: 'Auto-denied for this project' })
        else void respondPermission(id, req, 'allow', { reason: 'Auto-allowed for this session', remember: true })
      }
    })
  }

  function rememberAllowedTool(runId: string, tool: string, skipRequestId?: string) {
    const s = sessions.get(runId)
    if (!s) return
    // Persist per project so "allow always" survives new runs and app restarts.
    useToolPermissionsStore().allow(s.projectId, tool)
    applyStandingChoice(s.projectId, tool, 'allow', skipRequestId)
  }

  function rememberDeniedTool(runId: string, tool: string, skipRequestId?: string) {
    const s = sessions.get(runId)
    if (!s) return
    // Persist per project so "deny always" survives new runs and app restarts.
    useToolPermissionsStore().deny(s.projectId, tool)
    applyStandingChoice(s.projectId, tool, 'deny', skipRequestId)
  }

  /**
   * Re-seed the live allow/deny lists of every session in a project from the
   * persisted store. Called after the user edits standing permissions so the
   * change takes effect on runs that are already open (not just future ones).
   */
  function syncToolPermissions(projectId: string) {
    const perms = useToolPermissionsStore()
    sessions.forEach((s) => {
      if (s.projectId === projectId) {
        s.allowedTools = perms.getAllow(projectId)
        s.deniedTools = perms.getDeny(projectId)
      }
    })
  }

  function shiftPermission(runId: string) {
    sessions.get(runId)?.permissionQueue.shift()
  }

  /**
   * Subscribe to a run's `run:done` events. Returns an unsubscribe function.
   * Fires on every completed turn of the run (persistent sessions finish a turn
   * without discarding the subscription). Safe to register before the run's
   * listeners are attached.
   */
  function onDone(runId: string, cb: (status: string) => void): () => void {
    let set = doneCallbacks.get(runId)
    if (!set) {
      set = new Set()
      doneCallbacks.set(runId, set)
    }
    set.add(cb)
    return () => {
      const s = doneCallbacks.get(runId)
      if (s) {
        s.delete(cb)
        if (!s.size) doneCallbacks.delete(runId)
      }
    }
  }

  /**
   * Subscribe to `run:done` of ANY run (every finished turn). Returns an
   * unsubscribe function.
   */
  function onAnyDone(cb: (runId: string, projectId: string, status: string) => void): () => void {
    anyDoneCallbacks.add(cb)
    return () => {
      anyDoneCallbacks.delete(cb)
    }
  }

  /**
   * Append a line to a run's raw output view, honouring the cap. Callers outside
   * the store (RunView's failure paths) must use this rather than pushing to
   * `outputLines` directly, so the cap has no back door.
   */
  function appendOutput(runId: string, text: string, isStderr = true) {
    const s = sessions.get(runId)
    if (!s) return
    pushOutputLine(s, text, isStderr)
    localLineRuns.add(runId)
  }

  /** Clear the "run finished" notification once the user has viewed the run. */
  function markSeen(runId: string) {
    const s = sessions.get(runId)
    // Opened at last: the transcript is read from disk (RunView skips a
    // dropped session), so all that was left of it can go.
    if (s?.entriesDropped) {
      discard(runId)
      return
    }
    if (s && s.notifyDone) s.notifyDone = false
    touch(runId)
    // Acknowledging the finish clears guard (3), so this session may now be
    // evictable — and seeing it also makes it the most recent, so this only
    // reclaims OTHER sessions the user acknowledged earlier.
    evictTerminalSessions()
  }

  /**
   * Put earlier turns (parsed from the on-disk log) in front of a live
   * session's entries, shifting the tool index and the scan cursor so the
   * entries already streamed keep resolving.
   */
  function prependHistory(runId: string, history: StreamState) {
    const s = sessions.get(runId)
    const toolIndex = toolIndexes.get(runId)
    const n = history.entries.length
    if (!s || !toolIndex || n === 0) return
    s.entries.unshift(...history.entries)
    for (const [id, i] of toolIndex) toolIndex.set(id, i + n)
    for (const [id, i] of history.toolIndex) if (!toolIndex.has(id)) toolIndex.set(id, i)
    scannedUpTo.set(runId, (scannedUpTo.get(runId) ?? 0) + n)
    s.hasStreamEvents = true
    if (!s.model && history.model) s.model = history.model
    for (const e of history.entries) {
      if (e.kind !== 'system') continue
      if (!s.sessionId && e.sessionId) s.sessionId = e.sessionId
      if (!s.slashCommands.length && e.slashCommands?.length) s.slashCommands = e.slashCommands
    }
  }

  /** Drop a run's session entirely (stop listeners + free memory). */
  function discard(runId: string) {
    stopListening(runId)
    dirtyRuns.delete(runId)
    scannedUpTo.delete(runId)
    sessions.delete(runId)
    toolIndexes.delete(runId)
    lastTouched.delete(runId)
    activeRunIds.delete(runId)
    seenPermissionIds.delete(runId)
    localLineRuns.delete(runId)
  }

  // Sessions shown as running that the backend didn't report live on the last
  // reconcile pass. A run gets one pass of grace: the UI flips to 'running'
  // before `start_run` / `resume_run` registers the sidecar.
  const staleRunning = new Set<string>()

  /**
   * Settle sessions stuck on 'running' whose sidecar is gone. That happens when
   * `run:done` was missed — the run ended while `startListening` was still
   * attaching listeners, or a start/resume call failed after the UI had already
   * marked the run running. Without this they inflate the menu-bar count and the
   * running list forever. A session is only settled after two consecutive passes
   * miss it, so a run that is just starting is never touched.
   */
  async function reconcileRunning() {
    const running: string[] = []
    sessions.forEach((s, id) => {
      if (s.status === 'running') running.push(id)
    })
    if (!running.length) {
      staleRunning.clear()
      return
    }
    const runsStore = useRunsStore()
    let live: Set<string>
    try {
      live = new Set(await runsStore.listLiveRuns())
    } catch {
      return // backend unavailable — leave state alone
    }
    for (const id of [...staleRunning]) {
      if (!running.includes(id) || live.has(id)) staleRunning.delete(id)
    }
    for (const id of running) {
      if (live.has(id)) continue
      if (!staleRunning.has(id)) {
        staleRunning.add(id)
        continue
      }
      staleRunning.delete(id)
      const s = sessions.get(id)
      if (!s || s.status !== 'running') continue
      const dbStatus = runsStore.runs.find((r) => r.id === id)?.status ?? runsStore.runMeta.get(id)?.status
      s.status = dbStatus && TERMINAL_STATUSES.has(dbStatus) ? dbStatus : 'done'
      s.permissionQueue = []
      activeRunIds.delete(id)
      seenPermissionIds.delete(id)
      stopListening(id)
    }
  }

  /** Run ids that are currently streaming — for live status indicators. */
  const runningIds = computed(() => {
    const ids: string[] = []
    sessions.forEach((s, id) => {
      if (s.status === 'running') ids.push(id)
    })
    return ids
  })

  return {
    sessions,
    get,
    setShown,
    ensure,
    reset,
    pushUser,
    setStatus,
    isListening,
    activate,
    prependHistory,
    startListening,
    stopListening,
    rememberAllowedTool,
    rememberDeniedTool,
    syncToolPermissions,
    shiftPermission,
    respondPermission,
    resyncPermissions,
    onPermissionReminder,
    onDone,
    onAnyDone,
    markSeen,
    appendOutput,
    discard,
    runningIds,
    reconcileRunning,
    cachedSlashCommands,
  }
})
