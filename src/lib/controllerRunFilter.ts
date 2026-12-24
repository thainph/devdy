/**
 * Pure filtering logic for the controller run browser. No I/O, testable in
 * node:test without Vue. Used by RunBrowserView for the filter chips.
 */

export type RunFilter = 'all' | 'running' | 'awaiting' | 'failed' | 'pinned'

export interface FilterableRun {
  id: string
  status: string
  pinned?: boolean
  /** Running by the Host's run registry (an older Host omits it). */
  live?: boolean
}

const RUNNING_STATUSES = new Set(['running', 'streaming'])
const FAILED_STATUSES = new Set(['failed', 'error', 'cancelled', 'interrupted'])

/** The Host's `live` (run registry) when it reports it — a leftover `running`
 * row is not running — else the status. */
export function isRunRunning(run: { status: string; live?: boolean }): boolean {
  return run.live ?? RUNNING_STATUSES.has(run.status)
}

export function isRunFailed(run: { status: string }): boolean {
  return FAILED_STATUSES.has(run.status)
}

export function filterRuns<T extends FilterableRun>(
  runs: readonly T[],
  filter: RunFilter,
  pendingRunIds: ReadonlySet<string>,
): T[] {
  switch (filter) {
    case 'all':
      return [...runs]
    case 'running':
      return runs.filter(isRunRunning)
    case 'awaiting':
      return runs.filter((r) => pendingRunIds.has(r.id))
    case 'failed':
      return runs.filter(isRunFailed)
    case 'pinned':
      return runs.filter((r) => r.pinned)
    default:
      return [...runs]
  }
}

export interface FilterCounts {
  running: number
  awaiting: number
  failed: number
  pinned: number
}

export function filterCounts<T extends FilterableRun>(
  runs: readonly T[],
  pendingRunIds: ReadonlySet<string>,
): FilterCounts {
  return {
    running: runs.filter(isRunRunning).length,
    awaiting: runs.filter((r) => pendingRunIds.has(r.id)).length,
    failed: runs.filter(isRunFailed).length,
    pinned: runs.filter((r) => r.pinned).length,
  }
}
