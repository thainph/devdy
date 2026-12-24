/**
 * Power-loss recovery over the remote protocol (host feature `run_recovery`):
 * the interrupted sessions the Host lists (`interrupted_runs`, also pushed
 * whenever the set changes), and resume / dismiss as promises that settle on
 * the Host's ack. Used by both layouts (`components/WebInterruptedRuns.vue`).
 * A Host without the feature (or without run actions) shows nothing: the list
 * is never asked for.
 */
import { computed, shallowRef, watch } from 'vue'
import { fromWire, type InterruptedRun, type ResumeReport } from '@/lib/interruptedRuns'
import {
  FEATURE_RUN_ACTIONS,
  FEATURE_RUN_RECOVERY,
  hostHas,
  interruptedRunsDismissCmd,
  interruptedRunsListCmd,
  interruptedRunsResumeCmd,
  type CmdPayload,
  type InterruptedResumedKind,
} from './protocol'
import type { ControllerSession } from './session'

/** A refused or undeliverable command: `reason` is the ack's code. */
export class RecoveryError extends Error {
  constructor(readonly reason: string) {
    super(reason)
  }
}

let idSeq = 0
function newId(prefix: string): string {
  idSeq += 1
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${prefix}-${Date.now()}-${idSeq}`
}

export function createRecoveryApi(session: Pick<ControllerSession, 'send' | 'onFrame' | 'hostFeatures' | 'conn'>) {
  const available = computed(
    () => hostHas(session.hostFeatures.value, FEATURE_RUN_RECOVERY) && hostHas(session.hostFeatures.value, FEATURE_RUN_ACTIONS),
  )
  const rows = shallowRef<InterruptedRun[]>([])

  // Replies and live pushes alike carry the whole list.
  const offList = session.onFrame('interrupted_runs', (f) => {
    rows.value = f.runs.map(fromWire)
  })

  function call(cmd: CmdPayload): Promise<number | null> {
    return new Promise((resolve, reject) => {
      const sent = session.send(cmd, (accepted, reason, _runId, _itemId, count) => {
        if (accepted) resolve(count ?? null)
        else reject(new RecoveryError(reason ?? 'rejected'))
      })
      if (!sent) reject(new RecoveryError('connection_lost'))
    })
  }

  function refresh(): void {
    if (available.value) session.send(interruptedRunsListCmd())
  }

  // Ask on every accepted gate (a reconnect may have missed a push).
  const stopWatch = watch(
    () => [available.value, session.conn.value, session.conn.value?.state.authEpoch.value ?? 0] as const,
    ([on]) => {
      if (on) refresh()
      else rows.value = []
    },
    { immediate: true },
  )

  /** Resume `runIds`; resolves with one outcome per run. */
  async function resume(runIds: string[]): Promise<ResumeReport> {
    const commandId = newId('recovery')
    let reply: InterruptedResumedKind | null = null
    const off = session.onFrame('interrupted_resumed', (f) => {
      // A Host echoes our id; a frame without one can only be ours (the fake
      // Host of the e2e harness does not echo).
      if (f.command_id === commandId || f.command_id == null) reply = f
    })
    try {
      await call({ ...interruptedRunsResumeCmd(runIds, newId('msg')), command_id: commandId })
    } finally {
      off()
    }
    const results = (reply as InterruptedResumedKind | null)?.results ?? []
    const done = new Set(results.filter((r) => r.outcome === 'resumed' || r.outcome === 'not_interrupted').map((r) => r.run_id))
    if (done.size) rows.value = rows.value.filter((r) => !done.has(r.run_id))
    return { results }
  }

  /** Dismiss `runIds`; resolves with how many went. */
  async function dismiss(runIds: string[]): Promise<number> {
    const count = (await call(interruptedRunsDismissCmd(runIds, newId('msg')))) ?? 0
    const gone = new Set(runIds)
    // The Host's push follows; drop the named rows (and their workers) now.
    rows.value = rows.value.filter((r) => !gone.has(r.run_id) && !(r.conductor_run_id && gone.has(r.conductor_run_id)))
    return count
  }

  function dispose(): void {
    offList()
    stopWatch()
  }

  return { available, rows, refresh, resume, dismiss, dispose }
}

export type RecoveryApi = ReturnType<typeof createRecoveryApi>
