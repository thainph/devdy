// Pure logic behind a tap on a whole PR / Mention row of the Remote Controller:
// it always opens the item on GitHub. Only the row's AI button starts or opens
// a session — it spawns a run, so it is never the default of a tap. Tauri- and
// i18n-free so node:test can run it.

export type RowTap = { kind: 'external'; url: string } | { kind: 'none' }

export interface RowTapLike {
  html_url?: string | null
}

/** Only https links leave the app (no javascript:, data:, http:). */
export function isSafeExternalUrl(url: string | null | undefined): url is string {
  return !!url && /^https:\/\//i.test(url)
}

export function rowTap(row: RowTapLike): RowTap {
  return isSafeExternalUrl(row.html_url) ? { kind: 'external', url: row.html_url } : { kind: 'none' }
}
