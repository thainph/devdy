// The Remote Control web session pane's Worker panel: a conductor's wire
// workers (`ConductorWorkerInfo`) mapped to the shared worker list rows
// (src/lib/conductorWorkerList.ts), in the desktop panel's order and status
// words. Pure so node:test runs it: src/lib/__tests__/workerRows.test.mjs.
//
// Not on the wire (so not shown): the worker's Claude account and when it
// started — a running worker shows the age of its last activity instead of
// how long it has been running.
import { sortByActivity, type ConductorWorkerItem } from '../conductorWorkerList.ts'

/** The wire fields a row reads (the Controller's `ConductorWorkerInfo`). */
export interface WebWorkerInfo {
  id: string
  role_label: string | null
  title: string | null
  /** `running` | `idle` | `failed` | `cancelled` | `interrupted` (live). */
  status: string
  /** The raw run status (`done`, `error`, `fetched` …). */
  run_status: string
  awaiting_permission: boolean
  engine: string
  model: string | null
  last_activity_at: string | null
  project_id: string
}

export interface WebWorkerContext {
  /** Runs with a prompt open on this device. */
  pendingRunIds: ReadonlySet<string>
  /** Project names by id. */
  projectName: (id: string) => string
  /** The conductor's own project, null when not known. */
  conductorProjectId: string | null
}

/** The stored run title, as the desktop lists it: the Host splits a leading
 * `[role]` off, put it back. */
export function workerRunTitle(w: Pick<WebWorkerInfo, 'role_label' | 'title'>): string | null {
  const role = w.role_label?.trim()
  const title = w.title?.trim()
  if (role) return title ? `[${role}] ${title}` : `[${role}]`
  return title || null
}

/** The run status the desktop shows: the Host's live `running`, else the run's own. */
export function workerRunStatus(w: Pick<WebWorkerInfo, 'status' | 'run_status'>): string {
  return w.status === 'running' ? 'running' : w.run_status || w.status
}

export function webWorkerItems(workers: readonly WebWorkerInfo[], ctx: WebWorkerContext): ConductorWorkerItem[] {
  const items = workers.map((w): ConductorWorkerItem => ({
    id: w.id,
    title: workerRunTitle(w),
    status: workerRunStatus(w),
    engine: w.engine,
    model: w.model,
    accountLabel: '',
    projectName: ctx.projectName(w.project_id),
    otherProject: !!ctx.conductorProjectId && w.project_id !== ctx.conductorProjectId,
    pending: w.awaiting_permission || ctx.pendingRunIds.has(w.id),
    startedAt: null,
    activityAt: w.last_activity_at,
  }))
  return sortByActivity(
    items,
    (w) => (w.activityAt ? new Date(w.activityAt).getTime() : NaN),
    (w) => w.status === 'running',
  )
}

/** The strip button's red dot: a worker failed. */
export function workersFailed(items: readonly Pick<ConductorWorkerItem, 'status'>[]): boolean {
  return items.some((w) => w.status === 'failed' || w.status === 'error' || w.status === 'errored')
}
