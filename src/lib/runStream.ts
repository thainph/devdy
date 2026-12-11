/**
 * Lines the UI adds to a run itself. (Its live events: `transcriptAttach.ts`.)
 */

/**
 * A line the UI shows on its own (a failed permission answer, a failed send),
 * as it is shown and as `append_run_log_line` writes it: one line — a log
 * record never spans lines, so this is also how it reads back from disk.
 */
export function localLineText(text: string): string {
  return text.replace(/\r\n|[\r\n]/g, ' ')
}
