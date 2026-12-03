/**
 * Conductor workers for the Controller (host feature `conductor_workers`): the
 * workers of the conductor runs this phone opened, and which conductor each
 * known worker belongs to (workers are not in the run list, so a worker's
 * prompt or open session would otherwise have no name to show).
 *
 * Lists arrive as `conductor_workers` frames: once per `conductor_workers_list`,
 * then whenever a worker of a listed conductor changes — the Host keeps them
 * live. Stopping a worker and changing the cap resolve to whether the Host
 * accepted them; the next frame carries the new state.
 */
import { reactive, type InjectionKey, type Ref } from 'vue'
import type { SendCommand } from './prStore'
import {
  conductorSetMaxWorkersCmd,
  conductorWorkerCancelCmd,
  conductorWorkersListCmd,
  type ConductorWorkerInfo,
  type RunInfo,
  type StreamPayload,
} from './protocol'

export interface ConductorWorkersView {
  /** null when the run has no conductor session. */
  maxWorkers: number | null
  workers: ConductorWorkerInfo[]
}

export interface ConductorState {
  /** Worker lists by conductor run id (only conductors this phone listed). */
  byConductor: Record<string, ConductorWorkersView>
  /** worker run id → its conductor run id. */
  parentOf: Record<string, string>
  /** Worker ids with a Stop in flight; `max:<conductor>` for a cap change. */
  busy: Record<string, true>
  /** The last refused action's reason code. */
  error: string | null
}

export function createConductorStore(send: SendCommand) {
  const state = reactive<ConductorState>({ byConductor: {}, parentOf: {}, busy: {}, error: null })

  function apply(p: StreamPayload): void {
    switch (p.kind) {
      case 'conductor_workers':
        state.byConductor[p.conductor_run_id] = { maxWorkers: p.max_workers, workers: p.workers }
        for (const w of p.workers) state.parentOf[w.id] = p.conductor_run_id
        break
      case 'permission_request':
        if (p.conductor_run_id) state.parentOf[p.run_id] = p.conductor_run_id
        break
      case 'permission_resolved': {
        // Answered here: drop the Host's "waiting" flag until its next push.
        if (!p.accepted) break
        const view = state.byConductor[state.parentOf[p.run_id] ?? '']
        const w = view?.workers.find((x) => x.id === p.run_id)
        if (w) w.awaiting_permission = false
        break
      }
    }
  }

  /** Ask for (and keep live) a conductor's workers. */
  function list(conductorRunId: string): void {
    send(conductorWorkersListCmd(conductorRunId))
  }

  function act(key: string, cmd: Parameters<SendCommand>[0]): Promise<boolean> {
    if (state.busy[key]) return Promise.resolve(false)
    state.error = null
    return new Promise((resolve) => {
      const sent = send(cmd, (accepted, reason) => {
        delete state.busy[key]
        if (!accepted) state.error = reason ?? 'rejected'
        resolve(accepted)
      })
      if (sent) state.busy[key] = true
      else {
        state.error = 'not_connected'
        resolve(false)
      }
    })
  }

  /** Stop one worker. */
  function cancel(conductorRunId: string, workerRunId: string): Promise<boolean> {
    return act(workerRunId, conductorWorkerCancelCmd(conductorRunId, workerRunId))
  }

  /** Change the conductor's worker cap. */
  function setMaxWorkers(conductorRunId: string, max: number): Promise<boolean> {
    const view = state.byConductor[conductorRunId]
    const prev = view?.maxWorkers ?? null
    if (view) view.maxWorkers = max
    return act(`max:${conductorRunId}`, conductorSetMaxWorkersCmd(conductorRunId, max)).then((ok) => {
      if (!ok && view) view.maxWorkers = prev
      return ok
    })
  }

  /** A known worker (any listed conductor). */
  function worker(runId: string): ConductorWorkerInfo | null {
    const view = state.byConductor[state.parentOf[runId] ?? '']
    return view?.workers.find((w) => w.id === runId) ?? null
  }

  /** After a reconnect the Host forgot what was listed: list them again. */
  function reload(): void {
    for (const id of Object.keys(state.byConductor)) list(id)
  }

  function clearError(): void {
    state.error = null
  }

  function reset(): void {
    state.byConductor = {}
    state.parentOf = {}
    state.busy = {}
    state.error = null
  }

  return { state, apply, list, cancel, setMaxWorkers, worker, reload, clearError, reset }
}

export type ConductorStore = ReturnType<typeof createConductorStore>

/** What the session's workers chip / sheet read from the app (provided by
 * `App.vue`, read through `useConductorWorkers`). */
export interface ConductorStripContext {
  store: ConductorStore
  /** The Host advertised `conductor_workers`. */
  enabled: Readonly<Ref<boolean>>
  /** The run on screen. */
  activeRunId: Readonly<Ref<string | null>>
  /** The Host's run list (conductors are in it, workers are not). */
  runList: Readonly<Ref<RunInfo[]>>
  /** Runs with a prompt open on this device. */
  pendingRunIds: Readonly<Ref<ReadonlySet<string>>>
  /** Open a run (a worker, or back to its conductor). */
  open: (runId: string) => void
}

export const CONDUCTOR_STRIP_KEY: InjectionKey<ConductorStripContext> = Symbol('conductorStrip')
