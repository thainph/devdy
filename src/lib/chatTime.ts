// Timestamps in the session chat: per-message times, the turn meta line and
// the day dividers between messages sent on different calendar days. Pure — the
// caller passes `now` and the BCP 47 locale, so this is testable as-is.

/** Local calendar day of an epoch-ms time, as a comparable number (yyyymmdd). */
export function dayKey(ts: number): number {
  const d = new Date(ts)
  return d.getFullYear() * 10000 + (d.getMonth() + 1) * 100 + d.getDate()
}

/**
 * Where a day divider goes: for each timestamped item, the first one and every
 * one whose local day differs from the previous timestamped item's. Returns
 * the divider's time per item key; untimed items never get one and don't
 * break the comparison. An item may carry its `day` (`dayKey(ts)`) precomputed,
 * so a caller re-running this per flush can cache it. A log split into slices
 * runs it per slice, passing the day the previous slice ended on.
 */
export function dayDividers<K>(
  items: Iterable<{ key: K; ts?: number; day?: number }>,
  /** The day of the last timestamped item before `items` (a later slice). */
  prevDay: number | null = null,
): Map<K, number> {
  const out = new Map<K, number>()
  for (const it of items) {
    if (it.ts === undefined) continue
    const day = it.day ?? dayKey(it.ts)
    if (day !== prevDay) out.set(it.key, it.ts)
    prevDay = day
  }
  return out
}

export type DayLabel = { kind: 'today' } | { kind: 'yesterday' } | { kind: 'date'; text: string }

function pad2(n: number): string {
  return String(n).padStart(2, '0')
}

/**
 * Divider label for `ts` relative to `now`: today / yesterday, else
 * "Friday, 28/11" (weekday in `locale`), with the year when it isn't `now`'s.
 */
export function dayLabel(ts: number, now: number, locale: string): DayLabel {
  const day = dayKey(ts)
  if (day === dayKey(now)) return { kind: 'today' }
  const n = new Date(now)
  if (day === dayKey(new Date(n.getFullYear(), n.getMonth(), n.getDate() - 1).getTime())) {
    return { kind: 'yesterday' }
  }
  const d = new Date(ts)
  const weekday = new Intl.DateTimeFormat(locale, { weekday: 'long' }).format(d)
  const year = d.getFullYear() !== n.getFullYear() ? `/${d.getFullYear()}` : ''
  return { kind: 'date', text: `${weekday}, ${pad2(d.getDate())}/${pad2(d.getMonth() + 1)}${year}` }
}

/** `HH:mm`, 24-hour, local time. */
export function clockTime(ts: number): string {
  const d = new Date(ts)
  return `${pad2(d.getHours())}:${pad2(d.getMinutes())}`
}

/** Full localized date and time to the second (tooltip). */
export function fullDateTime(ts: number, locale: string): string {
  return new Intl.DateTimeFormat(locale, { dateStyle: 'full', timeStyle: 'medium' }).format(new Date(ts))
}

/** How long a turn ran: `850ms`, `4.2s`, `2m 05s`, `1h 02m`. */
export function turnDuration(ms: number | undefined): string {
  if (!ms || ms < 0) return ''
  if (ms < 1000) return `${Math.round(ms)}ms`
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)}s`
  const s = Math.round(ms / 1000)
  if (s < 60) return `${s}s`
  if (s < 3600) return `${Math.floor(s / 60)}m ${pad2(s % 60)}s`
  return `${Math.floor(s / 3600)}h ${pad2(Math.floor((s % 3600) / 60))}m`
}
