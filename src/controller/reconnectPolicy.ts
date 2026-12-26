/**
 * Pure decisions behind the Controller connection's liveness watchdog, its
 * reconnect backoff and its reaction to a run the Host refuses. Kept apart
 * from `connection.ts` (sockets, timers, crypto) so they can be unit-tested.
 */

/** What the watchdog makes of one heartbeat tick. */
export type LivenessVerdict =
  /** The tick came far later than scheduled: the browser throttled the timer
   * (hidden tab, sleep). Silence since the last tick proves nothing — forget
   * the pending probe and wait for the echo of the next keepalive. */
  | 'late'
  /** A keepalive went unanswered for too long while ticks ran on time: the
   * socket is half-open. */
  | 'dead'
  | 'ok'

export interface LivenessInput {
  /** Now (ms). */
  now: number
  /** When the previous tick ran (ms); 0 before the first one. */
  lastTickAt: number
  /** When the oldest keepalive still waiting for an inbound frame was sent
   * (ms); null when every keepalive got an answer (any inbound frame counts). */
  probeSentAt: number | null
  /** The page is hidden. The relay pings every socket on its own, so a hidden
   * page never tears its socket down from here. */
  hidden: boolean
}

export interface LivenessConfig {
  /** A tick later than this after the previous one was throttled. */
  lateTickMs: number
  /** An unanswered keepalive older than this means the socket is dead. */
  echoTimeoutMs: number
}

export function livenessVerdict(input: LivenessInput, cfg: LivenessConfig): LivenessVerdict {
  if (input.lastTickAt > 0 && input.now - input.lastTickAt > cfg.lateTickMs) return 'late'
  if (input.hidden) return 'ok'
  if (input.probeSentAt !== null && input.now - input.probeSentAt > cfg.echoTimeoutMs) return 'dead'
  return 'ok'
}

/** `base` spread by ±`spread` (0.2 = ±20%) so a fleet of clients that lost the
 * relay together does not re-dial in lockstep. `random` is in [0, 1). */
export function jitteredDelay(base: number, random: number = Math.random(), spread = 0.2): number {
  const r = Math.min(Math.max(random, 0), 1)
  return Math.max(0, Math.round(base * (1 - spread + 2 * spread * r)))
}

/** The Host's text for a command refused because it does not have the run. */
export const WRONG_RUN_NOTICE = 'command rejected: wrong_run'

/** The run a Host frame says it does not have (deleted, or out of this
 * Controller's scope): a `notice` carrying {@link WRONG_RUN_NOTICE} or a refused
 * `command_ack` with reason `wrong_run`, each naming the run. Null otherwise. */
export function wrongRunOf(frame: {
  kind: string
  text?: string | null
  accepted?: boolean | null
  reason?: string | null
  run_id?: string | null
}): string | null {
  const runId = typeof frame.run_id === 'string' && frame.run_id ? frame.run_id : null
  if (!runId) return null
  if (frame.kind === 'notice' && typeof frame.text === 'string' && frame.text.trim() === WRONG_RUN_NOTICE) return runId
  if (frame.kind === 'command_ack' && frame.accepted === false && frame.reason === 'wrong_run') return runId
  return null
}
