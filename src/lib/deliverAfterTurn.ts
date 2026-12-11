/**
 * A follow-up sent into a run whose turn was just ending: the backend refuses
 * it (the run takes no input while it parks or closes — see
 * `write_run_prompt`), so it is delivered with a resume once that turn is
 * over instead of being dropped.
 */

/** A send refused because the run's turn ended under it. */
export function isTurnEndedSend(e: unknown): boolean {
  return /run does not accept follow-up input|run not active|run is not accepting input/.test(String(e))
}

/** How long a follow-up waits for the turn it raced to end. */
export const TURN_END_WAIT_MS = 30_000

/**
 * Resume the run, then send. Until the ending turn is over the run is still
 * registered and the resume is refused as already active — unless something
 * else resumed it meanwhile (a conductor wake, the phone): then the message
 * just goes to that live turn. Throws anything else, and once `waitMs` ran out.
 */
export async function deliverAfterTurn(
  resume: () => Promise<void>,
  send: () => Promise<void>,
  opts: { waitMs?: number; sleep?: (ms: number) => Promise<void>; now?: () => number } = {},
): Promise<void> {
  const now = opts.now ?? Date.now
  const sleep = opts.sleep ?? ((ms: number) => new Promise<void>((r) => setTimeout(r, ms)))
  const deadline = now() + (opts.waitMs ?? TURN_END_WAIT_MS)
  for (;;) {
    try {
      await resume()
    } catch (e) {
      if (!String(e).includes('Run is already active') || now() > deadline) throw e
      try {
        await send()
        return
      } catch (e2) {
        if (!isTurnEndedSend(e2)) throw e2
      }
      await sleep(250)
      continue
    }
    await send()
    return
  }
}
