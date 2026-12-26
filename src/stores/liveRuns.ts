import { defineStore } from 'pinia'
import { reactive, computed } from 'vue'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import { localLineText } from '@/lib/runStream'
import { TERMINAL_STATUSES, TerminalMemo, initialStatus, pruneDecision } from '@/lib/liveRunsPrune'
import { useRunsStore } from './runs'
import { useToolPermissionsStore } from './toolPermissions'

export type { RateLimitWindow, RateLimitWindows } from '@/lib/transcriptAttach'

/**
 * Light live state of a run: whether it is running, what it waits on (its
 * permission prompts, liveness notices) and its unread mark. Lives in this
 * store so app-wide surfaces (the dock, the notifier, the Dashboard, the
 * tray) follow every run, on screen or not, from a few small events.
 *
 * The transcript itself is NOT here: only a view showing the run reads its
 * stream (see `useRunTranscript`), so runs nobody looks at cost no parsing.
 */
export interface LiveSession {
  runId: string
  projectId: string
  status: string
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
}

/** One liveness notice, keyed so the backend can clear it when it resolves. */
export interface RunAttention {
  key: string
  kind: string
  /** English fallback text; the UI localizes by `kind` + `params` when it can. */
  message: string
  params: { mins?: number; secs?: number; tool?: string }
}

const SLASH_CACHE_KEY = 'devdy.slashCommands'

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
  // Reactive registry of live runs, keyed by run id.
  const sessions = reactive(new Map<string, LiveSession>())
  const unlisteners = new Map<string, UnlistenFn[]>()
  // App-wide subscribers notified on EVERY run's `run:done` (e.g. the native
  // "session finished" notifier), regardless of which run it is.
  const anyDoneCallbacks = new Set<(runId: string, projectId: string, status: string) => void>()
  // Runs the backend has announced as live (`run:activated`) and that haven't
  // emitted `run:done` since. This is the backend's view, independent of
  // `s.status`.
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
  // Subscribers told when a line was written to a run's log while it wasn't
  // live (nothing streams it): a transcript showing the run reads it from disk.
  const logAppendedCallbacks = new Set<(runId: string) => void>()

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

  // Views showing a run, by the token of each (a pane, a pop-out window's
  // view). How many show it — see `useRunTranscript`, which follows the
  // transcript of exactly these runs.
  const shownRuns = reactive(new Map<symbol, string>())
  function setShown(token: symbol, runId: string | null) {
    const prev = shownRuns.get(token)
    if (runId) shownRuns.set(token, runId)
    else shownRuns.delete(token)
    // The run this view showed may have nothing keeping it any more.
    if (prev && prev !== runId) schedulePrune()
  }
  function viewerCount(runId: string): number {
    let n = 0
    for (const id of shownRuns.values()) if (id === runId) n++
    return n
  }

  function get(runId: string): LiveSession | undefined {
    return sessions.get(runId)
  }

  // Final statuses of runs whose light state was let go (`pruneSettled`).
  const pruned = new TerminalMemo(500)

  /**
   * A run's live status: its light state's, else the final one remembered
   * when that was let go. Undefined when unknown here — the caller falls back
   * to its own copy (a run row, a conductor's worker list).
   */
  function statusOf(runId: string): string | undefined {
    const s = sessions.get(runId)
    if (s && s.status !== 'unknown') return s.status
    return pruned.get(runId)
  }

  function ensure(runId: string, projectId: string): LiveSession {
    let s = sessions.get(runId)
    if (!s) {
      const runs = useRunsStore()
      s = reactive({
        runId,
        projectId,
        // Never `running` on a guess: a run not reported live starts as what
        // is known of it (`reconcileRunning` settles an unknown one).
        status: initialStatus({
          active: activeRunIds.has(runId),
          remembered: pruned.get(runId),
          rowStatus: runs.runs.find((r) => r.id === runId)?.status ?? runs.runMeta.get(runId)?.status,
        }),
        permissionQueue: [] as PermissionRequest[],
        allowedTools: [] as string[],
        deniedTools: [] as string[],
        notifyDone: false,
        attention: [] as RunAttention[],
      }) as LiveSession
      // Seed the per-run allow/deny lists with the standing choices the user
      // made for this project in earlier runs, so they apply again here.
      const perms = useToolPermissionsStore()
      s.allowedTools = perms.getAllow(projectId)
      s.deniedTools = perms.getDeny(projectId)
      sessions.set(runId, s)
    }
    return s
  }

  function setStatus(runId: string, status: string) {
    const s = sessions.get(runId)
    if (s) s.status = status
  }

  function isListening(runId: string): boolean {
    return unlisteners.has(runId)
  }

  /**
   * The backend announced this run as live (`run:activated`): a fresh start or
   * a resume, possibly driven from outside this window (conductor follow-up,
   * Remote Control). `startListening` is a no-op when listeners survived the
   * previous turn, so reset the turn state here.
   */
  async function activate(runId: string, projectId: string) {
    activeRunIds.add(runId)
    finishedAt.delete(runId)
    pruned.forget(runId)
    const s = ensure(runId, projectId)
    s.status = 'running'
    s.notifyDone = false
    await startListening(runId, projectId)
  }

  /**
   * Attach the run's light listeners (finish, permission prompts, liveness).
   * Idempotent — calling it again for an already-listened run is a no-op.
   * Listeners stay attached until the run emits `run:done`.
   */
  async function startListening(runId: string, projectId: string) {
    if (unlisteners.has(runId)) return
    // Reserve the slot SYNCHRONOUSLY before the `await listen(...)` calls below,
    // so two callers in the same tick can't both register a listener set. The
    // reserved array doubles as this call's ownership token: a discard +
    // restart while we await installs a NEW slot, and only the call whose slot
    // is still in place may keep its listeners.
    const slot: UnlistenFn[] = []
    unlisteners.set(runId, slot)
    const owns = () => unlisteners.get(runId) === slot
    const runsStore = useRunsStore()
    const s = ensure(runId, projectId)
    const fns: UnlistenFn[] = []

    fns.push(
      await listen<{ run_id: string; status: string }>(`run:done:${runId}`, (event) => {
        // A superseded call's listener (alive only until its awaits finish)
        // must not settle — or stop — the session that replaced it.
        if (!owns()) return
        activeRunIds.delete(runId)
        seenPermissionIds.delete(runId)
        finishedAt.set(runId, Date.now())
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
        // Notify `run:done` subscribers AFTER state is settled.
        for (const cb of anyDoneCallbacks) {
          try { cb(runId, projectId, event.payload.status) } catch { /* subscriber error must not break teardown */ }
        }
        stopListening(runId)
        schedulePrune()
      }),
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
      return
    }
    slot.push(...fns)

    // Recover prompts emitted before this listener existed. Without this the
    // sidecar stays blocked on a request no window ever received.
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
      void addLocalLine(
        runId,
        `⚠ Couldn't send the permission answer for ${req.tool_name}: ${String(e)}. The request is still open — answer it again to retry, or stop the session.`,
      )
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
   * A line the UI produced on its own (a failed permission answer, RunView's
   * failure paths), written to the run's log so a later reader or a resume has
   * it too. A live run streams it back as a `run:output` like its other lines;
   * otherwise nothing does, and a transcript showing the run reads it from
   * the log. Only a failed write leaves it to a toast.
   */
  async function addLocalLine(runId: string, text: string): Promise<{ shown: boolean; line: string }> {
    const line = localLineText(text)
    try {
      const res = await useRunsStore().appendRunLogLine(runId, 'error', line)
      if (!res.live) for (const cb of logAppendedCallbacks) {
        try { cb(runId) } catch { /* one subscriber must not break the rest */ }
      }
      return { shown: true, line: res.line }
    } catch (e) {
      console.warn('[liveRuns] could not log a local line', e)
      return { shown: false, line }
    }
  }

  /** Subscribe to lines written to a run's log while it isn't live. */
  function onLogAppended(cb: (runId: string) => void): () => void {
    logAppendedCallbacks.add(cb)
    return () => {
      logAppendedCallbacks.delete(cb)
    }
  }

  /** Clear the "run finished" notification once the user has viewed the run. */
  function markSeen(runId: string) {
    const s = sessions.get(runId)
    if (s && s.notifyDone) {
      s.notifyDone = false
      schedulePrune()
    }
  }

  // When each run last finished (non-reactive), for `pruneSettled`.
  const finishedAt = new Map<string, number>()
  /** How long a settled run's light state is kept after it finished. */
  const SETTLED_KEEP_MS = 60_000

  /**
   * Let go of runs nothing needs any more: finished a while ago, seen (no
   * unread mark), no prompt waiting, no view showing them (`pruneDecision`).
   * Their final status is remembered (`statusOf`): some copies never learn
   * it — a conductor's worker list keeps the spawn-time `running`.
   */
  function pruneCandidate(id: string, s: LiveSession) {
    return {
      status: s.status,
      notifyDone: s.notifyDone,
      pending: s.permissionQueue.length,
      active: activeRunIds.has(id),
      viewers: viewerCount(id),
      settledAt: finishedAt.get(id),
    }
  }

  function pruneSettled(now = Date.now()) {
    for (const [id, s] of [...sessions]) {
      const decision = pruneDecision(pruneCandidate(id, s), now, SETTLED_KEEP_MS)
      if (decision === 'mark') finishedAt.set(id, now)
      else if (decision === 'prune') {
        pruned.remember(id, s.status)
        discard(id)
      }
    }
  }

  // `reconcileRunning` (the main window's poll) only runs while something is
  // running, so a run that settles after the last one stops would keep its light
  // state and listeners for good. Instead a pass is booked whenever a run may
  // have become prunable (it finished, was seen, a view let go of it) and booked
  // again only while some run would still be let go if nothing changes; a run
  // kept by a view or an unread mark waits for that to change, no polling.
  let pruneTimer: ReturnType<typeof setTimeout> | null = null
  function schedulePrune() {
    if (pruneTimer) return
    pruneTimer = setTimeout(() => {
      pruneTimer = null
      const now = Date.now()
      pruneSettled(now)
      const later = now + SETTLED_KEEP_MS
      for (const [id, s] of sessions) {
        if (pruneDecision(pruneCandidate(id, s), later, SETTLED_KEEP_MS) === 'prune') {
          schedulePrune()
          break
        }
      }
    }, SETTLED_KEEP_MS + 1_000)
  }

  /** Drop a run's live state entirely (stop listeners). */
  function discard(runId: string) {
    finishedAt.delete(runId)
    stopListening(runId)
    sessions.delete(runId)
    activeRunIds.delete(runId)
    seenPermissionIds.delete(runId)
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
    pruneSettled()
    const running: string[] = []
    const unknown: string[] = []
    sessions.forEach((s, id) => {
      if (s.status === 'running') running.push(id)
      else if (s.status === 'unknown') unknown.push(id)
    })
    if (!running.length && !unknown.length) {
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
    // Light state created without knowing whether the run is live: the
    // backend says.
    for (const id of unknown) {
      const s = sessions.get(id)
      if (!s || s.status !== 'unknown') continue
      if (live.has(id)) {
        activeRunIds.add(id)
        s.status = 'running'
      } else {
        const dbStatus = runsStore.runs.find((r) => r.id === id)?.status ?? runsStore.runMeta.get(id)?.status
        s.status = dbStatus && TERMINAL_STATUSES.has(dbStatus) ? dbStatus : 'done'
      }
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
      schedulePrune()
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
    statusOf,
    setShown,
    viewerCount,
    ensure,
    setStatus,
    isListening,
    activate,
    startListening,
    stopListening,
    rememberAllowedTool,
    rememberDeniedTool,
    syncToolPermissions,
    shiftPermission,
    respondPermission,
    resyncPermissions,
    onPermissionReminder,
    onAnyDone,
    onLogAppended,
    markSeen,
    addLocalLine,
    discard,
    runningIds,
    reconcileRunning,
    pruneSettled,
    cachedSlashCommands,
    cacheSlashCommands,
  }
})
