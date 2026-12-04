/**
 * What the desktop layout's chrome reads from the session: project names, each
 * project tab's live state (gap G1: derived from the run list and the pending
 * queues, the Host sends no per-project state), the pending-approval count and
 * which run to bring up for it, the sidebar badges and the connection state of
 * the footer dot. Data loading (first pairing, every reconnect) is the
 * session's; this only reads.
 */
import { computed, type ComputedRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { pendingCount, pendingPillTarget } from '@/lib/remoteInbox'
import { isRunning } from '@/lib/remoteDashboard'
import { prBadgeCount, readPrPrefs } from '@/lib/remoteDesktop/inboxParity'
import { hostHas } from '../../protocol'
import { usePersistedPrefs, wirePrToItem } from './inbox'
import { mentionsToReply } from '@/lib/remoteMentions'
import { localYmd } from '@/lib/todoDue'
import type { ControllerSession } from '../../session'

export interface ProjectLiveState {
  running: boolean
  pending: number
}

export type ConnectionTone = 'ok' | 'wait' | 'down'

export interface ShellSource {
  projectName: (id: string) => string | null
  /** Live state per project id (projects with nothing going on are absent). */
  projectStates: ComputedRef<Record<string, ProjectLiveState>>
  /** Prompts waiting across every run. */
  pendingTotal: ComputedRef<number>
  /** What the pending pill brings up for the oldest prompt: the session to open
   * (a worker's conductor, where the worker's prompts are answered) and the run
   * whose card comes forward (the one that asked). */
  firstPending: ComputedRef<{ open: string; ask: string } | null>
  /** Sidebar badges. */
  prCount: ComputedRef<number>
  mentionCount: ComputedRef<number>
  overdueCount: ComputedRef<number>
  /** The footer dot: the browser's connection to the Host. */
  connection: ComputedRef<{ tone: ConnectionTone; label: string }>
}

export function createShellSource(session: ControllerSession): ShellSource {
  const { t } = useI18n()
  const { runStore, prStore, mentionsStore, dataStore } = session

  const projectName = (id: string) => runStore.state.projectList.find((p) => p.id === id)?.name ?? null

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

  // The desktop's PR Inbox badge rule (store `pendingCount`): the PRs the
  // inbox shows, with the pane's own hide-bots / reviewed-elsewhere choices.
  const prPrefs = usePersistedPrefs('devdy.remoteDesktop.prInbox', readPrPrefs)
  const prCount = computed(() => prBadgeCount(
    (prStore.state.items ?? []).map(wirePrToItem),
    hostHas(session.hostFeatures.value, 'pr_reviewed_elsewhere') ? prStore.state.reviewedElsewhere.map(wirePrToItem) : [],
    prPrefs,
  ))
  const mentionCount = computed(() => mentionsToReply(mentionsStore.state.items))
  const overdueCount = computed(() => {
    const todos = dataStore.state.todos
    if (!todos) return 0
    const today = localYmd()
    return todos.filter((td) => !td.done && td.due_date && td.due_date < today).length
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
    projectStates,
    pendingTotal,
    firstPending,
    prCount,
    mentionCount,
    overdueCount,
    connection,
  }
}
