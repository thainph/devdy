// Prewarm a finished run's process while the user types its follow-up.
//
// A follow-up to a run whose process is gone resumes it cold: Node + SDK + CLI
// boot, transcript reload and every MCP / claude.ai connector handshake sit
// between the send and the first token (~1s or more). Once the user starts
// typing, the composer asks the backend (`prewarm_run`) to start that process
// now and park it; the send's resume then borrows it. The backend decides
// whether a prewarm is allowed (budget, memory, pool size, same config) and
// does nothing otherwise — this only decides WHEN to ask and when to let go:
//
//   - after the draft has been non-empty for `debounceMs` (one ask per run and
//     permission mode — a changed mode asks again, the old process would not
//     match);
//   - released `clearReleaseMs` after the draft is emptied without a send,
//     `leaveReleaseMs` after the user switches to another run, at once when
//     the composer goes away — unless typing (or the run) comes back first;
//   - a send hands the process over: nothing is released for it;
//   - a failed ask (the backend could not spawn) is not repeated on every
//     typing pause: the run backs off, `failureBackoffMs` doubling per failure
//     up to `failureBackoffMaxMs` (a send, which resumes cold, resets it).

export interface ComposerPrewarmEnv {
  prewarm: (runId: string, permissionMode: string | null) => Promise<unknown>
  release: (runId: string) => Promise<unknown>
  setTimer: (fn: () => void, ms: number) => unknown
  clearTimer: (handle: unknown) => void
  /** Clock for the failure backoff (default `Date.now`). */
  now?: () => number
}

export interface ComposerPrewarmOptions {
  debounceMs: number
  clearReleaseMs: number
  leaveReleaseMs: number
  failureBackoffMs: number
  failureBackoffMaxMs: number
}

export const PREWARM_DEFAULTS: ComposerPrewarmOptions = {
  debounceMs: 600,
  clearReleaseMs: 15_000,
  leaveReleaseMs: 60_000,
  failureBackoffMs: 30_000,
  failureBackoffMaxMs: 10 * 60_000,
}

/** The composer's view of one run, as the prewarm logic needs it. */
export interface DraftState {
  runId: string | null
  /** The draft holds text, images or files. */
  hasDraft: boolean
  /** A send would resume the run (finished with a session, engine ready). */
  resumable: boolean
  /** The permission mode the send will resume with. */
  permissionMode: string | null
}

export class ComposerPrewarm {
  /** Runs asked to prewarm, with the mode they were asked with. */
  private asked = new Map<string, string | null>()
  private pending: { runId: string; mode: string | null; timer: unknown } | null = null
  private releases = new Map<string, unknown>()
  /** Runs whose ask failed: how many times in a row, and when to try again. */
  private failures = new Map<string, { count: number; retryAt: number }>()
  private env: ComposerPrewarmEnv
  private opts: ComposerPrewarmOptions

  constructor(env: ComposerPrewarmEnv, opts: ComposerPrewarmOptions = PREWARM_DEFAULTS) {
    this.env = env
    this.opts = opts
  }

  /** Feed the composer's current state (on every draft / run / mode change). */
  update(s: DraftState): void {
    const { runId } = s
    if (this.pending && (this.pending.runId !== runId || !s.hasDraft || !s.resumable)) this.cancelPending()
    if (!runId) return
    if (!s.hasDraft || !s.resumable) {
      // Emptied (or no longer resumable) after a prewarm: let it go in a while.
      if (this.asked.has(runId)) this.scheduleRelease(runId, this.opts.clearReleaseMs)
      return
    }
    this.cancelRelease(runId)
    const mode = s.permissionMode ?? null
    if (this.asked.has(runId) && this.asked.get(runId) === mode) return
    if (this.pending?.runId === runId && this.pending.mode === mode) return
    if (this.backingOff(runId)) return
    this.cancelPending()
    const timer = this.env.setTimer(() => {
      this.pending = null
      this.asked.set(runId, mode)
      this.env.prewarm(runId, mode).then(
        () => this.failures.delete(runId),
        () => {
          if (this.asked.get(runId) === mode) this.asked.delete(runId)
          this.recordFailure(runId)
        },
      )
    }, this.opts.debounceMs)
    this.pending = { runId, mode, timer }
  }

  /** The user switched from `runId` to another run. */
  left(runId: string | null): void {
    if (!runId) return
    if (this.pending?.runId === runId) this.cancelPending()
    if (this.asked.has(runId)) this.scheduleRelease(runId, this.opts.leaveReleaseMs)
  }

  /** A send for `runId` is going out: it borrows the process, keep it. */
  sent(runId: string): void {
    if (this.pending?.runId === runId) this.cancelPending()
    this.cancelRelease(runId)
    this.asked.delete(runId)
    this.failures.delete(runId)
  }

  /** The composer is going away: let every prewarmed process go now. */
  dispose(): void {
    this.cancelPending()
    for (const t of this.releases.values()) this.env.clearTimer(t)
    this.releases.clear()
    for (const runId of this.asked.keys()) void this.env.release(runId).catch(() => {})
    this.asked.clear()
  }

  private clock(): number {
    return (this.env.now ?? Date.now)()
  }

  private backingOff(runId: string): boolean {
    const f = this.failures.get(runId)
    return f !== undefined && this.clock() < f.retryAt
  }

  private recordFailure(runId: string) {
    const count = (this.failures.get(runId)?.count ?? 0) + 1
    const wait = Math.min(this.opts.failureBackoffMs * 2 ** (count - 1), this.opts.failureBackoffMaxMs)
    this.failures.set(runId, { count, retryAt: this.clock() + wait })
  }

  private cancelPending() {
    if (!this.pending) return
    this.env.clearTimer(this.pending.timer)
    this.pending = null
  }

  private cancelRelease(runId: string) {
    const t = this.releases.get(runId)
    if (t === undefined) return
    this.env.clearTimer(t)
    this.releases.delete(runId)
  }

  private scheduleRelease(runId: string, ms: number) {
    if (this.releases.has(runId)) return
    this.releases.set(
      runId,
      this.env.setTimer(() => {
        this.releases.delete(runId)
        this.asked.delete(runId)
        void this.env.release(runId).catch(() => {})
      }, ms),
    )
  }
}
