/**
 * What the desktop layout's chrome reads from the session: project names, each
 * project tab's live state (gap G1: derived from the run list and the pending
 * queues, the Host sends no per-project state), the pending-approval count and
 * which run to bring up for it, the sidebar badges and the connection state of
 * the footer dot. Data loading (first pairing, every reconnect) is the
 * session's; this only reads.
 */
import { computed, onBeforeUnmount, ref, watch, type ComputedRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { aggregatePending, pendingCount, pendingPillTarget } from '@/lib/remoteInbox'
import { isRunning } from '@/lib/remoteDashboard'
import { prBadgeCount, readPrPrefs } from '@/lib/remoteDesktop/inboxParity'
import { usePersistedPrefs, wirePrToItem } from './inbox'
import { mentionsToReply } from '@/lib/remoteMentions'
import { strayCount, type RemoteProcEntry } from '@/lib/remoteProcs'
import { remoteLatenessById } from '@/lib/remoteTodoLateness'
import { visibleInterval } from '@/lib/visibleInterval'
import { FEATURE_PROCESSES, hostHas, listProcessesCmd } from '../../protocol'
import type { ControllerSession } from '../../session'

export interface ProjectLiveState {
  running: boolean
  pending: number
}

export type ConnectionTone = 'ok' | 'wait' | 'down'

export interface ShellSource {
  projectName: (id: string) => string | null
  /** The project's folder on the Host (the tab menu's Copy path). */
  projectPath: (id: string) => string | null
  /** Live state per project id (projects with nothing going on are absent). */
  projectStates: ComputedRef<Record<string, ProjectLiveState>>
  /** Prompts waiting across every run. */
  pendingTotal: ComputedRef<number>
  /** What the pending pill brings up for the oldest prompt: the session to open
   * (a worker's conductor, where the worker's prompts are answered) and the run
   * whose card comes forward (the one that asked). */
  firstPending: ComputedRef<{ open: string; ask: string } | null>
  /** Names of the projects with prompts waiting, oldest prompt first (the
   * browser tab title). */
  pendingProjects: ComputedRef<string[]>
  /** Sessions running across every project (the browser tab title). */
  runningCount: ComputedRef<number>
  /** Sidebar badges. */
  prCount: ComputedRef<number>
  mentionCount: ComputedRef<number>
  overdueCount: ComputedRef<number>
  /** Unresolved skill / rule sync conflicts across projects (host feature
   * `project_admin`; 0 from an older Host). */
  conflictCount: ComputedRef<number>
  /** The footer dot: the browser's connection to the Host. */
  connection: ComputedRef<{ tone: ConnectionTone; label: string }>
  /** The Host app's version (the footer); null from an older Host. */
  hostVersion: ComputedRef<string | null>
  /** What the Host serves (the sidebar hides the screens it lacks); null before it says. */
  hostFeatures: ComputedRef<readonly string[] | null>
  /** Processes left behind by ended sessions (the sidebar's warning row). */
  leftoverCount: ComputedRef<number>
}

/** How often the shell re-reads the process list for the leftovers row (the
 * desktop gets it pushed; the Processes pane polls faster on its own). */
const LEFTOVER_POLL_MS = 30_000

export function createShellSource(session: ControllerSession): ShellSource {
  const { t } = useI18n()
  const { runStore, prStore, mentionsStore, dataStore } = session

  const projectName = (id: string) => runStore.state.projectList.find((p) => p.id === id)?.name ?? null
  const projectPath = (id: string) => runStore.state.projectList.find((p) => p.id === id)?.path || null

  /** A run's project: its own row, else (a worker) its conductor's. */
  function projectOfRun(runId: string): string | null {
    const list = runStore.state.runList
    const own = list.find((r) => r.id === runId)
    if (own) return own.project_id
    const parent = session.conductorStore.state.parentOf[runId]
    return parent ? (list.find((r) => r.id === parent)?.project_id ?? null) : null
  }

  const projectStates = computed(() => {
    const map: Record<string, ProjectLiveState> = {}
    const at = (pid: string) => (map[pid] ??= { running: false, pending: 0 })
    for (const r of runStore.state.runList) if (isRunning(r)) at(r.project_id).running = true
    for (const [runId, queue] of Object.entries(runStore.state.pendingQueues)) {
      if (!queue.length) continue
      // A worker's prompt is answered in its conductor's session: light that project.
      const pid = projectOfRun(runId)
      if (pid) at(pid).pending += queue.length
    }
    return map
  })

  const pendingTotal = computed(() => pendingCount(runStore.state.pendingQueues))

  const firstPending = computed(() =>
    pendingPillTarget(runStore.state.pendingQueues, runStore.state.pendingSeenAt, session.conductorStore.state.parentOf),
  )

  const pendingProjects = computed(() => {
    const names: string[] = []
    for (const p of aggregatePending(runStore.state.pendingQueues, runStore.state.pendingSeenAt)) {
      const pid = projectOfRun(p.run_id)
      const name = pid ? projectName(pid) : null
      if (name && !names.includes(name)) names.push(name)
    }
    return names
  })

  const runningCount = computed(() => runStore.state.runList.filter(isRunning).length)

  const conflictCount = computed(() =>
    runStore.state.projectList.reduce((n, p) => n + (p.conflicts ?? 0), 0),
  )

  // The desktop's PR Inbox badge rule (store `pendingCount`): the PRs the
  // inbox shows, with the pane's own hide-bots / reviewed-elsewhere choices.
  const prPrefs = usePersistedPrefs('devdy.remoteDesktop.prInbox', readPrPrefs)
  const prCount = computed(() => prBadgeCount(
    (prStore.state.items ?? []).map(wirePrToItem),
    hostHas(session.hostFeatures.value, 'pr_reviewed_elsewhere') ? prStore.state.reviewedElsewhere.map(wirePrToItem) : [],
    prPrefs,
  ))
  const mentionCount = computed(() => mentionsToReply(mentionsStore.state.items))
  // Late like the desktop's badge (stores/focus): past the due time, or the end
  // of the working day — so it moves with the clock, not only with the list.
  const now = ref(new Date())
  const stopClock = visibleInterval(() => (now.value = new Date()), 60_000)
  const overdueCount = computed(() => {
    const todos = dataStore.state.todos
    if (!todos) return 0
    const late = remoteLatenessById(todos, now.value.getTime(), dataStore.state.settings?.work_end)
    return Object.values(late).filter((l) => l.radar === 'overdue').length
  })

  // The leftovers row: the process list, polled while the window is visible.
  const procEntries = ref<readonly RemoteProcEntry[]>([])
  const offProcs = session.onFrame('process_list', (p) => (procEntries.value = p.entries))
  const hasProcs = () => hostHas(session.hostFeatures.value, FEATURE_PROCESSES)
  const pollProcs = () => {
    if (hasProcs()) session.send(listProcessesCmd())
  }
  const stopPoll = visibleInterval(pollProcs, LEFTOVER_POLL_MS)
  watch(
    () => [session.conn.value?.state.authEpoch.value ?? 0, session.hostFeatures.value] as const,
    ([epoch, features]) => {
      if (epoch && features) pollProcs()
    },
    { immediate: true },
  )
  const leftoverCount = computed(() => strayCount([...procEntries.value]))
  onBeforeUnmount(() => {
    stopClock()
    stopPoll()
    offProcs()
  })

  const connection = computed(() => {
    const st = session.conn.value?.state
    const status = st?.status.value ?? 'idle'
    if (status === 'connected' && st?.live.value) return { tone: 'ok' as const, label: t('remoteDesktop.footer.connected') }
    if (status === 'connected' || status === 'joining' || status === 'handshaking' || status === 'reconnecting') {
      return { tone: 'wait' as const, label: t('remoteDesktop.footer.connecting') }
    }
    return { tone: 'down' as const, label: t('remoteDesktop.footer.offline') }
  })

  return {
    projectName,
    projectPath,
    projectStates,
    pendingTotal,
    firstPending,
    pendingProjects,
    runningCount,
    prCount,
    mentionCount,
    overdueCount,
    conflictCount,
    connection,
    hostVersion: computed(() => session.conn.value?.state.hostVersion.value ?? null),
    hostFeatures: computed(() => session.hostFeatures.value),
    leftoverCount,
  }
}
