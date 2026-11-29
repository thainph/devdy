// Pure pieces of the menu-bar (tray) dropdown built in lib/tray.ts: the recent
// projects of "New session", today's next calendar event and the "Pause
// notifications" deadline. No Vue / Tauri, so node:test can import it
// (src/lib/__tests__/trayModel.test.mjs).

/** Rows in the "New session" submenu. */
export const RECENT_PROJECTS = 6

/** The `limit` most recently used projects, then the never-used ones in sidebar order. */
export function recentProjects<T extends { last_used_at: string | null; position: number }>(
  projects: T[],
  limit = RECENT_PROJECTS,
): T[] {
  const used = (p: T) => (p.last_used_at ? Date.parse(p.last_used_at) || 0 : 0)
  return [...projects].sort((a, b) => used(b) - used(a) || a.position - b.position).slice(0, limit)
}

export interface TrayEvent {
  id: string
  title: string
  start: string
  all_day: boolean
}

/** The next timed event still to start today (local day), or null. */
export function nextEventToday<T extends TrayEvent>(
  events: T[],
  now: number,
): { event: T; start: Date; minutes: number } | null {
  const today = new Date(now).toDateString()
  let best: { event: T; start: Date } | null = null
  for (const event of events) {
    if (event.all_day) continue
    const start = new Date(event.start)
    const t = start.getTime()
    if (Number.isNaN(t) || t <= now || start.toDateString() !== today) continue
    if (!best || t < best.start.getTime()) best = { event, start }
  }
  return best ? { ...best, minutes: Math.ceil((best.start.getTime() - now) / 60_000) } : null
}

/** `minutes` split into whole hours and the rest, for "in 1h 20m". */
export function hoursMinutes(minutes: number): { h: number; m: number } {
  const total = Math.max(0, Math.round(minutes))
  return { h: Math.floor(total / 60), m: total % 60 }
}

/** Local "HH:MM". */
export function clockTime(d: Date): string {
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`
}

export type PauseMode = 'hour' | 'morning'

/** Hour that "until tomorrow morning" resumes notifications at. */
export const MORNING_HOUR = 8

/**
 * When a pause started at `now` ends (Unix ms): an hour later, or the next
 * 08:00 local — tomorrow's, unless it is still before 08:00 today.
 */
export function pauseUntil(mode: PauseMode, now: number): number {
  if (mode === 'hour') return now + 60 * 60_000
  const d = new Date(now)
  d.setHours(MORNING_HOUR, 0, 0, 0)
  if (d.getTime() <= now) d.setDate(d.getDate() + 1)
  return d.getTime()
}

/** The active pause deadline from the `notifications_paused_until` setting, or null. */
export function activePause(setting: string | null | undefined, now: number): number | null {
  const until = Number.parseInt(setting ?? '', 10)
  return Number.isFinite(until) && until > now ? until : null
}
