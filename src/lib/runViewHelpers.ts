// Pure helpers shared by the desktop session screen (views/RunView.vue) and
// the Remote Control web desktop layout (controller/desktop/views/RunPane.vue).
// No Tauri, no Pinia: this file is part of the controller bundle
// (scripts/controller-bundle-guard.mjs), so keep it free of both.

import { RUN_HISTORY_STATUSES, type RunHistoryStatus } from './runHistoryView.ts'
import { shortModelLabel } from './modelShortLabel.ts'

/** The dot shown beside each status in the History filter menu. */
export const HISTORY_STATUS_DOT: Partial<Record<RunHistoryStatus, string>> = {
  waiting: 'bg-warning',
  unread: 'bg-primary',
  running: 'bg-success',
}

/** i18n key of a History status filter's label ('' = All). */
export function historyStatusLabelKey(s: RunHistoryStatus): string {
  return `run.historyStatus.${s || 'all'}`
}

/** Statuses of the filter menu: All and the ones with sessions, plus the picked one. */
export function visibleHistoryStatuses(
  counts: Record<RunHistoryStatus, number>,
  picked: RunHistoryStatus,
): RunHistoryStatus[] {
  return RUN_HISTORY_STATUSES.filter((s) => !s || counts[s] > 0 || picked === s)
}

/**
 * Chip-style model options for the run settings popover: the Default entry
 * (always shown as a separate chip) left out, labels shortened.
 */
export function chipModelOptions<T extends { value: string; label: string }>(
  opts: readonly T[],
): { value: string; label: string }[] {
  return opts
    .filter((o) => o.value !== '')
    .map((o) => ({ value: o.value, label: shortModelLabel(o.value) || o.label }))
}

/**
 * ⌘/Ctrl+⌥+↑/↓ steps between prompts. The bare arrows — and their plain ⌘ or ⌥
 * variants — all move the caret inside the composer's textarea, so the shortcut
 * takes the one combination both macOS and the text field leave free.
 * Returns the direction, or null when the key is not the shortcut.
 */
export function turnNavDirection(
  e: Pick<KeyboardEvent, 'metaKey' | 'ctrlKey' | 'altKey' | 'key'>,
): 'prev' | 'next' | null {
  if (!(e.metaKey || e.ctrlKey) || !e.altKey) return null
  if (e.key === 'ArrowUp') return 'prev'
  if (e.key === 'ArrowDown') return 'next'
  return null
}

/**
 * The side panel open on the run screen's right edge. While the body is
 * narrow the panel floats (`overlay`, never remembered); otherwise the user's
 * persisted choice (`chosen`: undefined = never picked, 'none' = closed). Before
 * the user ever picks one, Worker opens for a session with workers. A panel not
 * on offer (`available`) is not open.
 */
export function resolveSidePanelId(o: {
  narrow: boolean
  overlay: string | null
  chosen: string | undefined
  defaultWorkers: boolean
  available: readonly { id: string }[]
}): string | null {
  let id: string | null
  if (o.narrow) id = o.overlay
  else if (o.chosen === undefined) id = o.defaultWorkers ? 'workers' : null
  else id = o.chosen === 'none' ? null : o.chosen
  return id && o.available.some((p) => p.id === id) ? id : null
}

/**
 * Score a project path against an @-mention query (`q` lower-cased). Higher =
 * more relevant; -1 = no match. Order of preference: exact basename > basename
 * prefix > basename substring > path substring > fuzzy subsequence over the
 * path. This is what lets the file you're actually typing surface ahead of
 * alphabetically-earlier paths that merely contain the same characters.
 */
export function scoreMention(path: string, q: string): number {
  const lp = path.toLowerCase()
  const slash = lp.lastIndexOf('/')
  const base = slash >= 0 ? lp.slice(slash + 1) : lp
  if (base === q) return 1000
  if (base.startsWith(q)) return 900 - base.length
  const bi = base.indexOf(q)
  if (bi >= 0) return 700 - bi - base.length * 0.01
  const pi = lp.indexOf(q)
  if (pi >= 0) return 500 - pi - lp.length * 0.01
  // Fuzzy: every query char appears in order somewhere in the path.
  let qi = 0
  for (let i = 0; i < lp.length && qi < q.length; i++) {
    if (lp[i] === q[qi]) qi++
  }
  if (qi === q.length) return 200 - lp.length * 0.01
  return -1
}

/** Classes briefly flashed on a tool step the Bash panel's "Show in chat" landed on. */
export const TOOL_FLASH = ['ring-2', 'ring-primary/40', 'rounded-md']

/** Asks the StreamLog holding a folded step to open its group (see StreamLog). */
export const UNFOLD_EVENT = 'stream-unfold'

/**
 * Scroll a transcript element into the middle of the view (instantly when the
 * user prefers reduced motion) and flash it for a moment. A step folded into
 * its group's summary line (`data-fold="closed"`) has its group opened first,
 * and is scrolled to on the next frame, once it has its height back.
 */
export function revealAndFlash(
  el: Pick<HTMLElement, 'scrollIntoView' | 'classList'> & Partial<Pick<HTMLElement, 'getAttribute' | 'dispatchEvent'>>,
  reduceMotion: boolean,
): void {
  const reveal = () => {
    el.scrollIntoView({ block: 'center', behavior: reduceMotion ? 'auto' : 'smooth' })
    el.classList.add(...TOOL_FLASH)
    setTimeout(() => el.classList.remove(...TOOL_FLASH), 1200)
  }
  if (el.getAttribute?.('data-fold') === 'closed' && el.dispatchEvent && typeof requestAnimationFrame === 'function') {
    el.dispatchEvent(new CustomEvent(UNFOLD_EVENT, { bubbles: true }))
    requestAnimationFrame(reveal)
    return
  }
  reveal()
}

/** A prompt row of the desktop Messages panel. */
export interface ViewNavTurn {
  label: string
  offset?: number
  ts?: number
}

/**
 * The list that drives the desktop's prompt navigator: the whole-session scan
 * plus the loaded prompts it doesn't have yet (sent since it ran — without them
 * every later row would point one prompt too far). `at` is the session index
 * of the loaded window's first prompt per the scan (null when unknown); before
 * the scan, the loaded turns.
 */
export function mergeNavTurns<T extends ViewNavTurn>(scan: T[], loaded: T[], at: number | null): T[] {
  if (at === null) return scan.length > 0 && scan.length >= loaded.length ? scan : loaded
  const known = scan.length - at // loaded prompts the scan already lists
  return known >= loaded.length ? scan : [...scan, ...loaded.slice(Math.max(0, known))]
}
