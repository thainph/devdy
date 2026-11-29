// Menu-bar badge + Todos row of the tray (docs/focus-board-spec.md §3.4).
// Pure, so it can be unit-tested (src/lib/__tests__/focusTray.test.mjs).
import { classifyTodos } from './focusRadar.ts'
import type { FocusItem } from './focus.ts'

/** Tray row id; Rust (commands/tray.rs) opens the Todos window on a click. */
export const TRAY_FOCUS_ID = 'tray:focus'

/**
 * Text beside the menu-bar glyph (`''` = icon only): `⚠N` while N sessions wait
 * for the user (a permission or a question), else the running-session count.
 * Overdue todos are only shown on the tray's Todos row, not beside the glyph.
 */
export function trayBadge(running: number, waiting = 0): string {
  if (waiting > 0) return `⚠${waiting}`
  return running > 0 ? String(running) : ''
}

/** Open todos past their deadline and due later today, counted like the Todos window. */
export function trayTodoCounts(items: FocusItem[], now: number): { overdue: number; today: number } {
  let overdue = 0
  let today = 0
  for (const i of classifyTodos(items, now)) {
    if (i.radar === 'overdue') overdue++
    else if (i.radar === 'today') today++
  }
  return { overdue, today }
}
