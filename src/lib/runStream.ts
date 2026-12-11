/**
 * Shapes of a run's transcript events (`run:events:<id>` / `run:output:<id>`)
 * and of the lines the UI adds to a run itself.
 */

/**
 * The stream events of one `run:events` payload. The backend stamps each
 * payload as `{ seq, events }`; an older one sent the bare array.
 */
export function eventsOfBatch(payload: unknown): unknown[] {
  if (Array.isArray(payload)) return payload
  const events = (payload as { events?: unknown } | null)?.events
  return Array.isArray(events) ? events : []
}

/**
 * A line the UI shows on its own (a failed permission answer, a failed send),
 * as it is shown and as `append_run_log_line` writes it: one line — a log
 * record never spans lines, so this is also how it reads back from disk.
 */
export function localLineText(text: string): string {
  return text.replace(/\r\n|[\r\n]/g, ' ')
}
