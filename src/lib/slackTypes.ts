/**
 * Pure types and micro-helpers for Slack thread components that are shared
 * between the Tauri desktop and the browser-based Remote Control layout.
 *
 * Keep this file free of any `@tauri-apps/*`, store, and `@/lib/tauri` imports
 * so that the controller bundle guard stays happy.
 */

export type SlackFetchStatus = 'pending' | 'fetching' | 'translating' | 'ready' | 'error'

/** A job is queued or running for the thread. */
export function isBusy(status: SlackFetchStatus): boolean {
  return status === 'pending' || status === 'fetching' || status === 'translating'
}

/** Split a backend error `"code: detail"` into its parts (code null when absent). */
export function errorCode(e: unknown): { code: string | null; detail: string } {
  const msg = String(e instanceof Error ? e.message : e)
  const m = /^([a-z_]+):\s*(.*)$/s.exec(msg)
  return m ? { code: m[1], detail: m[2] } : { code: null, detail: msg }
}
