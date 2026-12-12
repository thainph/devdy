/**
 * Pure rules of the Remote Control session header (status chip, subtitle) and
 * status line (context ring). DOM-free for node:test.
 */

/** The four states the session header chip can show. */
export type SessionStatusKind = 'running' | 'waiting' | 'done' | 'error'

const FAILED = new Set(['failed', 'error'])

/**
 * A pending permission wins (the run is blocked on you), then a live turn,
 * then the run's last known status. A draft (no run yet) shows no chip.
 */
export function sessionStatusKind(s: {
  hasRun: boolean
  running: boolean
  pending: boolean
  runStatus?: string | null
}): SessionStatusKind | null {
  if (!s.hasRun) return null
  if (s.pending) return 'waiting'
  if (s.running) return 'running'
  if (s.runStatus && FAILED.has(s.runStatus)) return 'error'
  return 'done'
}

/** "project · model" — either part alone when the other is unknown. */
export function sessionSubtitle(project: string | null | undefined, model: string | null | undefined): string {
  return [project?.trim(), model?.trim()].filter(Boolean).join(' · ')
}

/** Context share (0–100, rounded) of the model's window. */
export function contextPercent(tokens: number, limit: number): number {
  if (!(limit > 0) || !(tokens > 0)) return 0
  return Math.min(100, Math.round((tokens / limit) * 100))
}

/** Ring / text tone of the context chip: amber from 80 %, red when full. */
export function contextTone(percent: number): 'ok' | 'warn' | 'over' {
  if (percent >= 100) return 'over'
  if (percent >= 80) return 'warn'
  return 'ok'
}

/**
 * Context / quota colour for the phone session header row: distinct thresholds
 * from the shared `contextTone` (which uses 80 % / 100 %) so the header badge
 * turns amber earlier (≥ 70 %) and red sooner (≥ 85 %).
 */
export function phoneContextTone(percent: number): 'ok' | 'warn' | 'hot' {
  if (percent >= 85) return 'hot'
  if (percent >= 70) return 'warn'
  return 'ok'
}

/** SVG stroke-dasharray drawing `percent` of a ring of radius `r`. */
export function ringDash(percent: number, r: number): string {
  const c = 2 * Math.PI * r
  const p = Math.max(0, Math.min(100, percent))
  return `${((p / 100) * c).toFixed(1)} ${c.toFixed(1)}`
}
