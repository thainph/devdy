// What the Remote Control web session menu acts on: one shape for a session
// rail row (wire `RunInfo`), a Dashboard History row (`HistoryRun`) and a
// conductor's worker, so all three offer the desktop menu's items by the same
// rules. Pure so node:test runs it: src/lib/__tests__/runMenuTarget.test.mjs.
import { isRunning, listedRunStatus } from '../remoteDashboard.ts'
import { historyWebUrl, type HistoryRun } from '../runHistory.ts'

export interface WebRunTarget {
  runId: string
  /** null: not known (a worker of another project the list does not hold). */
  projectId: string | null
  /** Display name (for the confirmations). */
  name: string
  /** Its own title, the rename's starting value. */
  title: string | null
  /** `session` | `analyze_issue` | `review_pr` | `pr_fix`. */
  runType: string
  /** Its sidecar runs: Stop instead of Delete. */
  live: boolean
  /** The run's status as its view shows it (a leftover `running` = cancelled). */
  status: string
  pinned: boolean
  protected: boolean
  /** Read state; null = none offered (running, or not known). */
  unread: boolean | null
  /** The issue / PR page, when any. */
  webUrl: string | null
}

/** The wire fields a rail row's target reads (a subset of `RunInfo`). */
export interface MenuRunInfo {
  id: string
  project_id: string
  title?: string | null
  type: string
  status: string
  pinned?: boolean
  protected?: boolean
  live?: boolean
  web_url?: string | null
}

export function targetFromRunInfo(run: MenuRunInfo, name: string, unread: boolean): WebRunTarget {
  const live = isRunning(run)
  return {
    runId: run.id,
    projectId: run.project_id,
    name,
    title: run.title?.trim() || null,
    runType: run.type,
    live,
    status: listedRunStatus(run),
    pinned: !!run.pinned,
    protected: !!run.protected,
    unread: live ? null : unread,
    webUrl: run.web_url || null,
  }
}

export function targetFromHistory(r: HistoryRun, name: string, unread: boolean): WebRunTarget {
  const live = r.status === 'running'
  return {
    runId: r.runId,
    projectId: r.projectId,
    name,
    title: r.title?.trim() || null,
    runType: r.runType,
    live,
    status: r.status,
    pinned: r.pinned,
    protected: r.protected,
    unread: live ? null : unread,
    webUrl: historyWebUrl(r),
  }
}

/** A worker row: the wire's worker carries no pin / protect / read state. A
 * worker the run list also holds (`run`) reads those from there. */
export function targetFromWorker(
  w: { id: string; title: string | null; status: string },
  name: string,
  run: MenuRunInfo | null,
): WebRunTarget {
  if (run) return { ...targetFromRunInfo(run, name, false), unread: null }
  const live = w.status === 'running'
  return {
    runId: w.id,
    projectId: null,
    name,
    title: w.title?.trim() || null,
    runType: 'session',
    live,
    status: w.status,
    pinned: false,
    protected: false,
    unread: null,
    webUrl: null,
  }
}

/** A run status as the desktop's run record types it. */
export type MenuRunStatus = 'done' | 'running' | 'failed' | 'cancelled' | 'interrupted' | 'fetched'

function viewStatus(t: WebRunTarget): MenuRunStatus {
  // RunActionItems keys Stop / Delete / Refetch / read items off `running`:
  // only a live run is; a leftover `running` row reads as stopped.
  if (t.live) return 'running'
  switch (t.status) {
    case 'done':
    case 'fetched':
    case 'cancelled':
    case 'interrupted':
      return t.status
    case 'failed':
    case 'error':
      return 'failed'
    case 'running':
      return 'cancelled'
    default:
      return 'done'
  }
}

/** The run fields the shared `RunActionItems` reads, for a target. */
export function menuRunView(t: WebRunTarget): { run_type: string; status: MenuRunStatus; pinned: boolean; protected: boolean } {
  return {
    run_type: t.runType,
    status: viewStatus(t),
    pinned: t.pinned,
    protected: t.protected,
  }
}
