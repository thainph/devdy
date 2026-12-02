/**
 * What the Remote Control web client re-sends after the Host (re)accepts it.
 *
 * On every successful gate (first pairing AND each reconnect) the Host resets
 * the connection's subscriptions to the link's run and replays that run's
 * history (the gate frame is a `request_history` for it). Any other run the
 * phone has on screen gets nothing until the phone opens it again — `open_run`
 * re-subscribes it and replays its history, which the run store rebuilds in
 * place (a fresh history stream replaces the entries, never appends).
 */

export interface ReauthInput {
  /** The run on screen, or null while the run browser shows. */
  activeRunId: string | null
  /** The run the session link was minted for (covered by the gate frame). */
  linkRunId: string
  /** First auth after scanning a link: land on the link's run. */
  landOnLinkRun: boolean
}

export interface ReauthPlan {
  /** Show this run (the first landing); null leaves the screen as it is. */
  show: string | null
  /** Send `open_run` for this run; null when the gate already covered it. */
  reopen: string | null
}

export function planReauth({ activeRunId, linkRunId, landOnLinkRun }: ReauthInput): ReauthPlan {
  if (!activeRunId) return { show: landOnLinkRun ? linkRunId : null, reopen: null }
  if (activeRunId === linkRunId) return { show: null, reopen: null }
  return { show: null, reopen: activeRunId }
}

/** The run to backfill after the Host reported a gap in the live stream: the
 * one on screen, else the link's run (the only one subscribed by default). */
export function gapBackfillRun(activeRunId: string | null, linkRunId: string): string {
  return activeRunId ?? linkRunId
}
