// Bookkeeping behind StreamLog's chat motion: which entries are still entering,
// and the folded step groups (entry key → its group).
//
// Tests: src/lib/__tests__/chatMotion.test.mjs
import type { SummaryPart } from './toolSummary.ts'

/**
 * Drop the arrivals (key → when it arrived) at least `keepMs` old at `now`.
 * Returns how long until the oldest remaining one is due, or null when none
 * remain.
 */
export function sweepArrivals(arrivals: Map<number, number>, now: number, keepMs: number): number | null {
  let oldest = Infinity
  for (const [k, t] of arrivals) {
    if (now - t >= keepMs) arrivals.delete(k)
    else if (t < oldest) oldest = t
  }
  return arrivals.size ? Math.max(0, oldest + keepMs - now) : null
}

/** A folded group: the head entry carries the summary, the others are rows. */
export interface FoldMark {
  head: number
  role: 'head' | 'row'
  parts?: SummaryPart[]
}

/**
 * Remove every group that covers any of `keys` (all of its marks, and its
 * open state). Returns whether any of them was open, or undefined when there
 * was none — e.g. a run cut at the window's edge, folded from its first
 * visible entry, before older history prepended its start.
 */
export function dropGroups(
  marks: Record<number, FoldMark>,
  open: Record<number, boolean>,
  keys: readonly number[],
): boolean | undefined {
  const heads = new Set<number>()
  for (const k of keys) {
    const m = marks[k]
    if (m) heads.add(m.head)
  }
  if (!heads.size) return undefined
  let wasOpen = false
  for (const h of heads) {
    if (open[h]) wasOpen = true
    delete open[h]
  }
  for (const k of Object.keys(marks)) {
    const key = Number(k)
    if (heads.has(marks[key].head)) delete marks[key]
  }
  return wasOpen
}

/** Mark `keys` (in order) as one group headed by the first, with its summary. */
export function markGroup(marks: Record<number, FoldMark>, keys: readonly number[], parts: SummaryPart[]): number {
  const head = keys[0]
  marks[head] = { head, role: 'head', parts }
  for (let i = 1; i < keys.length; i++) marks[keys[i]] = { head, role: 'row' }
  return head
}
