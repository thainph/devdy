/**
 * When the light live state of a run (stores/liveRuns) can be let go, and
 * what is remembered of it after: a pure decision, so it can be tested.
 */

export const TERMINAL_STATUSES: ReadonlySet<string> = new Set(['done', 'failed', 'cancelled', 'interrupted'])

/** A run's light state, as the prune decision sees it. */
export interface PruneCandidate {
  status: string
  /** Unread mark: the user hasn't opened it since it finished. */
  notifyDone: boolean
  /** Prompts it still waits on. */
  pending: number
  /** The backend reported it live (`run:activated`, no `run:done` since). */
  active: boolean
  /** Views showing it. */
  viewers: number
  /** When it was first seen settled (ms), if it was. */
  settledAt?: number
}

/**
 * - `keep`: something still needs it (running, unread, a prompt, a view).
 * - `mark`: settled, first seen so now — note the time, keep it for a while.
 * - `prune`: settled for `keepMs`: let it go (remember its final status).
 */
export function pruneDecision(c: PruneCandidate, now: number, keepMs: number): 'keep' | 'mark' | 'prune' {
  if (!TERMINAL_STATUSES.has(c.status) || c.notifyDone || c.pending > 0) return 'keep'
  if (c.active || c.viewers > 0) return 'keep'
  if (c.settledAt === undefined) return 'mark'
  return now - c.settledAt >= keepMs ? 'prune' : 'keep'
}

/**
 * Final statuses of runs whose light state was let go, newest last, at most
 * `limit`. Readers ask it once a run has no live state any more: a pruned
 * conductor worker must read as finished, not as the `running` its spawn-time
 * row still says.
 */
export class TerminalMemo {
  private readonly limit: number
  private readonly byRun = new Map<string, string>()

  constructor(limit = 500) {
    this.limit = limit
  }

  remember(runId: string, status: string): void {
    if (!TERMINAL_STATUSES.has(status)) return
    this.byRun.delete(runId)
    this.byRun.set(runId, status)
    while (this.byRun.size > this.limit) {
      const oldest = this.byRun.keys().next().value
      if (oldest === undefined) break
      this.byRun.delete(oldest)
    }
  }

  get(runId: string): string | undefined {
    return this.byRun.get(runId)
  }

  /** The run is live again. */
  forget(runId: string): void {
    this.byRun.delete(runId)
  }

  get size(): number {
    return this.byRun.size
  }
}

/** Status a run's light state is created with: never `running` on a guess. */
export function initialStatus(opts: { active: boolean; remembered?: string; rowStatus?: string }): string {
  if (opts.active) return 'running'
  if (opts.remembered) return opts.remembered
  if (opts.rowStatus && opts.rowStatus !== 'running') return opts.rowStatus
  return 'unknown'
}
