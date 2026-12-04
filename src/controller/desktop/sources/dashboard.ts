/**
 * Maps controller stores to a {@link DashboardSource} for the web
 * DashboardPane. Owned by T3.
 *
 * Sessions: live-only RunInfo entries mapped to RtSession approximations.
 * Workers are absent from run_list; conductors show via worker_count.
 * Quotas: quotaCtx.accounts → QuotaView[].
 * Resources: processList + sys_mem_total (captured from process_list frames).
 * Today: finished runs whose finished_at falls in today's local day.
 * Activity: `process_list.activity` (host feature `run_menu`).
 * History: {@link createWebHistorySource} over the `run_history_list` actions.
 */
import { computed, onScopeDispose, ref, watch, type ComputedRef } from 'vue'
import { isRunning, listedRunTitle } from '@/lib/remoteDashboard'
import { parseTime } from '@/lib/runtimeDashboard'
import { hostHas, FEATURE_PROCESSES, listProcessesCmd } from '@/controller/protocol'
import type { QuotaView, ResourcesView } from '@/lib/viewTypes'
import type { DashboardSource } from '@/lib/ports/index'
import type { RecentRun, RuntimeToday } from '@/lib/runtimeSnapshot'
import type { NowLine } from '@/lib/runtimeDashboard'
import type { ControllerSession } from '@/controller/session'
import type { HistorySource } from '@/lib/ports/history'
import type { RunMenuApi } from '@/controller/desktop/runMenu'

/** Re-read History at most this often on `run_list` pushes (the Host's browse
 * budget is 120 reads a minute). */
const HISTORY_REFRESH_MIN_MS = 3_000

/** The Dashboard History over the Host's `run_menu` actions: pages, search and
 * the Unread filter (`run_history_list`), mark all read + Undo, and a re-read
 * whenever the Host pushes a new run list (throttled). */
export function createWebHistorySource(session: Pick<ControllerSession, 'onFrame'>, api: RunMenuApi): HistorySource {
  return {
    fetchPage: ({ query, unreadOnly, before, limit }) =>
      api.historyPage({ query, unreadOnly, limit, before: before ? { at: before.lastActivityAt, id: before.runId } : null }),
    markAllSeen: (query) => api.markAllSeen(query),
    markUnread: async (runIds) => {
      if (runIds.length) await api.markManyUnread(runIds)
    },
    onChanged: (cb) => {
      let last = 0
      let timer: ReturnType<typeof setTimeout> | null = null
      const fire = () => {
        timer = null
        last = Date.now()
        cb()
      }
      const off = session.onFrame('run_list', () => {
        if (timer) return
        timer = setTimeout(fire, Math.max(0, last + HISTORY_REFRESH_MIN_MS - Date.now()))
      })
      return () => {
        off()
        if (timer) clearTimeout(timer)
      }
    },
  }
}

// Local day boundary helpers (no dependency on Date.now — passed in as now).
function startOfTodayMs(): number {
  const d = new Date()
  d.setHours(0, 0, 0, 0)
  return d.getTime()
}

/**
 * Build a DashboardSource backed by the given controller session. Must be
 * called inside a Vue setup (or an effect scope) — it registers an onFrame
 * subscriber that is cleaned up when the scope is disposed.
 *
 * `openSession` should come from `useSurfaceRouter().openSession`.
 */
export function createDashboardSource(
  session: ControllerSession,
  openSession: (runId: string, projectId?: string) => void,
): DashboardSource & { activity: ComputedRef<readonly number[]>; loadError: ComputedRef<string | null> } {
  const { runStore, quotaCtx } = session

  // sys_mem_total / sys_cpu_count from process_list frames (additive, may be absent).
  const sysMemTotal = ref<number>(0)
  const sysCpuCount = ref<number>(0)
  /** Events per minute over the live runs (the activity chart). */
  const activity = ref<readonly number[]>([])
  /** The Host refused the dashboard's process list (the desktop's load error). */
  const loadError = ref<string | null>(null)
  const off = session.onFrame('process_list', (f) => {
    if (f.sys_mem_total) sysMemTotal.value = f.sys_mem_total
    if (f.sys_cpu_count) sysCpuCount.value = f.sys_cpu_count
    activity.value = f.activity ?? []
  })
  onScopeDispose(off)

  // Poll process list when host supports it; pause when the tab is hidden.
  function requestList() {
    session.send(listProcessesCmd(), (accepted, reason) => {
      loadError.value = accepted || reason === 'host_ack_timeout' ? null : session.friendlyNotice(reason ?? 'rejected')
    })
  }
  function sendList() {
    if (!document.hidden && hostHas(session.hostFeatures.value, FEATURE_PROCESSES)) requestList()
  }
  watch(session.hostFeatures, (features) => {
    if (hostHas(features, FEATURE_PROCESSES)) requestList()
  }, { immediate: true })
  const procTimer = setInterval(sendList, 10_000)
  document.addEventListener('visibilitychange', sendList)
  onScopeDispose(() => {
    clearInterval(procTimer)
    document.removeEventListener('visibilitychange', sendList)
  })

  // ── Sessions ────────────────────────────────────────────────────────────────
  const sessions = computed(() => {
    const state = runStore.state
    return state.runList
      .filter((run) => isRunning(run))
      .map((run) => {
        const pending = state.pendingByRun[run.id] ?? null
        const conductor = (run.worker_count ?? 0) > 0
        const idle = conductor && (run.workers_running ?? 1) === 0
        const state_: import('@/lib/runtimeDashboard').SessionState = pending
          ? 'waiting'
          : idle
            ? 'idle'
            : 'running'
        const nowLine: NowLine = pending
          ? { kind: 'permission', tool: pending.tool_name, detail: '', since: null }
          : idle
            ? { kind: 'wait', tool: null, detail: '', since: null }
            : { kind: 'none', tool: null, detail: '', since: null }
        return {
          id: run.id,
          runId: run.id,
          projectId: run.project_id,
          projectName: run.project_name,
          title: listedRunTitle(run) ?? run.title ?? 'Untitled session',
          engine: (run.engine === 'codex' ? 'codex' : 'claude') as import('@/lib/runtimeDashboard').Engine,
          role: (conductor ? 'conductor' : 'session') as import('@/lib/runtimeDashboard').SessionRole,
          runType: run.type,
          refNumber: run.ref_number ?? null,
          accountName: null,
          repoProvider: null,
          repoPath: null,
          pinned: run.pinned ?? false,
          protected: run.protected ?? false,
          conductorId: null,
          live: true,
          state: state_,
          waitingSince: null,
          startedAt: parseTime(run.created_at),
          now: nowLine,
          ctxPercent: null,
          spark: [] as number[],
          cpuPercent: null,
          rssKb: null,
        } satisfies import('@/lib/runtimeDashboard').RtSession
      })
  })

  // ── Quotas ──────────────────────────────────────────────────────────────────
  const quotas: ComputedRef<readonly QuotaView[]> = computed(() =>
    quotaCtx.accounts.value.map((a) => ({
      key: a.key,
      engine: a.engine,
      label: a.label !== 'Claude' && a.label !== 'Codex' ? a.label : null,
      isDefault: a.active,
      pct: a.five?.percent ?? null,
      resetsAt: a.five?.resetAt ?? null,
      forecast: a.forecast,
      weekPct: a.week?.percent ?? null,
      weekResetsAt: a.week?.resetAt ?? null,
    } satisfies QuotaView)),
  )

  // ── Resources ───────────────────────────────────────────────────────────────
  const resources = computed<ResourcesView | null>(() => {
    const { processList, procCpuHistory, procRssHistory } = runStore.state
    if (!processList.length && !procCpuHistory.length) return null
    const totalCpu = processList.reduce((n, e) => n + e.cpu, 0)
    const totalRss = processList.reduce((n, e) => n + e.rss_kb, 0)
    const totalMem = sysMemTotal.value
    const orphans = processList.filter((e) => e.state !== 'active').length
    // Prefer core count from the Host frame; fall back to browser's own count.
    const cores = sysCpuCount.value > 0
      ? sysCpuCount.value
      : (typeof navigator !== 'undefined' && navigator.hardwareConcurrency > 0
          ? navigator.hardwareConcurrency
          : 1)
    const share = (v: number) => Math.min(100, v / cores)
    return {
      cpuPercent: totalCpu,
      rssKb: totalRss,
      totalMemKb: totalMem,
      processCount: processList.length,
      orphanCount: orphans,
      staleWorktreeCount: null,
      cpuHistory: procCpuHistory,
      cpuShare: share(totalCpu),
      cpuShareHistory: procCpuHistory.map(share),
      ramHistory: procRssHistory as unknown as number[],
      fallback: false,
    } satisfies ResourcesView
  })

  // ── Today ───────────────────────────────────────────────────────────────────
  const today = computed((): RuntimeToday | null => {
    const start = startOfTodayMs()
    const finishedRuns = runStore.state.runList.filter((r) => {
      if (!r.finished_at) return false
      const t = parseTime(r.finished_at)
      return t !== null && t >= start
    })
    if (!finishedRuns.length) return null
    const failed = finishedRuns.filter((r) => r.status === 'error' || r.status === 'failed').length
    const toRecentStatus = (s: string): 'done' | 'failed' | 'cancelled' =>
      s === 'error' || s === 'failed' ? 'failed' : s === 'cancelled' ? 'cancelled' : 'done'
    const recent: RecentRun[] = finishedRuns
      .map((r) => ({
        runId: r.id,
        projectId: r.project_id,
        projectName: r.project_name,
        title: listedRunTitle(r) ?? r.title ?? null,
        status: toRecentStatus(r.status),
        error: null,
        finishedAt: r.finished_at!,
      }))
      .sort((a, b) => (parseTime(b.finishedAt) ?? 0) - (parseTime(a.finishedAt) ?? 0))
      .slice(0, 20)
    return { finished: finishedRuns.length, failed, recent }
  })

  return {
    sessions,
    quotas,
    resources,
    today,
    openSession,
    activity: computed(() => activity.value),
    loadError: computed(() => loadError.value),
  }
}
