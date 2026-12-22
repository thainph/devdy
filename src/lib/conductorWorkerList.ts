// The worker panel's rows (ConductorWorkerList.vue) as plain data, so the
// desktop panel (fed by its stores, ConductorWorkerPanel.vue) and the Remote
// Control web session pane (fed by the wire, src/lib/remoteDesktop/workerRows.ts)
// render one component.

/** One worker row of the panel, already resolved against the app's data. */
export interface ConductorWorkerItem {
  /** The worker's run id. */
  id: string
  title: string | null
  /** The run status (`running`, `done`, `error`, `fetched` …). */
  status: string
  engine: string
  model: string | null
  /** Model pinned for the next turn; null = follow Settings. */
  model_pin?: string | null
  /** The Claude account's label; '' for none / Codex / not known. */
  accountLabel: string
  /** The project the worker runs in; '' when not known. */
  projectName: string
  /** Runs in another project than its conductor. */
  otherProject: boolean
  /** Waiting on a permission answer. */
  pending: boolean
  /** When the run started (a running worker's elapsed time); null when not known. */
  startedAt: string | null
  /** Last activity; null when the worker's run is not known (no time shown). */
  activityAt: string | null
}

/** Running workers first (when `running` is given), then newest activity
 * first within each group; workers with no time keep their given order, after
 * the dated ones. */
export function sortByActivity<T>(
  workers: readonly T[],
  at: (w: T) => number,
  running?: (w: T) => boolean,
): T[] {
  return workers
    .map((w, i) => ({
      w,
      i,
      r: running?.(w) ? 0 : 1,
      t: Number.isFinite(at(w)) ? at(w) : Number.NEGATIVE_INFINITY,
    }))
    .sort((a, b) => a.r - b.r || b.t - a.t || a.i - b.i)
    .map((x) => x.w)
}
