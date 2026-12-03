// Pure logic behind a tap on a whole PR / Mention row of the Remote Controller:
// the row's own session when there is one, else the item on GitHub. Starting a
// review or a check stays on the row's button — it spawns a run, so it is never
// the default of a tap. Tauri- and i18n-free so node:test can run it.

export type RowTap = { kind: 'open'; runId: string } | { kind: 'external'; url: string } | { kind: 'none' }

export interface RowTapLike {
  existing_run_id: string | null
  html_url?: string | null
}

/** Only https links leave the app (no javascript:, data:, http:). */
export function isSafeExternalUrl(url: string | null | undefined): url is string {
  return !!url && /^https:\/\//i.test(url)
}

export function rowTap(row: RowTapLike): RowTap {
  if (row.existing_run_id) return { kind: 'open', runId: row.existing_run_id }
  if (isSafeExternalUrl(row.html_url)) return { kind: 'external', url: row.html_url }
  return { kind: 'none' }
}
