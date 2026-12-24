/**
 * Maps controller stores to a {@link DashboardSource} for the web
 * DashboardPane. Owned by T3.
 *
 * Sessions: the live runs plus `run_list.workers` (host feature
 * `run_list_workers`) as RtSession approximations — workers nest under their
 * conductor. An older Host sends no workers: conductors show via worker_count.
 * Quotas: quotaCtx.accounts → QuotaView[].
 * Resources: processList + sys_mem_total (captured from process_list frames).
 * Today: finished runs whose finished_at falls in today's local day.
 * Activity: `process_list.activity` (host feature `run_menu`).
 * Now line / running vs quiet: `process_list.run_now` (absent from an older Host).
 * Rows' CPU / RAM / context gauge: `process_list.run_metrics` (host feature `run_metrics`).
 * History: {@link createWebHistorySource} over the `run_history_list` actions.
 */
import { computed, onScopeDispose, ref, shallowRef, watch, type ComputedRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { listedRunTitle } from '@/lib/remoteDashboard'
import { webDashboardSessions } from '@/lib/remoteDesktop/dashboardSessions'
import { parseTime } from '@/lib/runtimeDashboard'
import { hostHas, FEATURE_PROCESSES, FEATURE_RUN_LIST_WORKERS, FEATURE_RUN_METRICS, listProcessesCmd, type RunMetricsWire, type RunNowWire } from '@/controller/protocol'
import type { QuotaView, ResourcesView } from '@/lib/viewTypes'
import type { DashboardSource } from '@/lib/ports/index'
import type { RecentRun, RuntimeToday } from '@/lib/runtimeSnapshot'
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
  const { t } = useI18n()

  // sys_mem_total / sys_cpu_count from process_list frames (additive, may be absent).
  const sysMemTotal = ref<number>(0)
  const sysCpuCount = ref<number>(0)
  /** Events per minute over the live runs (the activity chart). */
  const activity = ref<readonly number[]>([])
  /** The Host refused the dashboard's process list (the desktop's load error). */
  const loadError = ref<string | null>(null)
  /** What each live run is doing now (`process_list.run_now`), by run id. */
  const runNow = shallowRef<Record<string, RunNowWire>>({})
  /** Each live run's CPU / RAM and context use (`process_list.run_metrics`), by run id. */
  const runMetrics = shallowRef<Record<string, RunMetricsWire>>({})
  const off = session.onFrame('process_list', (f) => {
    if (f.sys_mem_total) sysMemTotal.value = f.sys_mem_total
    if (f.sys_cpu_count) sysCpuCount.value = f.sys_cpu_count
    activity.value = f.activity ?? []
    runNow.value = Object.fromEntries((f.run_now ?? []).map((r) => [r.run_id, r]))
    runMetrics.value = Object.fromEntries((f.run_metrics ?? []).map((r) => [r.run_id, r]))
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
  // The live runs plus the live conductor workers (host feature
  // `run_list_workers`), nested under their conductor by DashboardLayout.
  // Rebuilt on store changes only: the Host pushes the run list itself.
  const sessions = computed(() => {
    const state = runStore.state
    return webDashboardSessions({
      runs: state.runList,
      workers: hostHas(session.hostFeatures.value, FEATURE_RUN_LIST_WORKERS) ? state.workerList : [],
      pendingByRun: state.pendingByRun,
      attentionByRun: state.attentionByRun,
      runNow: runNow.value,
      runMetrics: hostHas(session.hostFeatures.value, FEATURE_RUN_METRICS) ? runMetrics.value : {},
      now: Date.now(),
      untitled: t('dashboard.untitled'),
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
    const toRecentStatus = (s: string): 'done' | 'failed' | 'cancelled' | 'interrupted' =>
      s === 'error' || s === 'failed' ? 'failed' : s === 'cancelled' || s === 'interrupted' ? s : 'done'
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
