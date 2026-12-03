// STUB — owned by the schedule worker. Signatures are the contract; keep them.
import { DEFAULT_SCHEDULE, type ScheduleSlot, normalizeTone, normalizeSoftness } from './appearanceContract.ts'

/** Parse the stored JSON (or an array); invalid/empty input yields DEFAULT_SCHEDULE. Result is sorted by start, 1–6 slots. */
export function parseSchedule(raw: unknown): ScheduleSlot[] {
  let slots: unknown[] = []

  // Parse input
  try {
    if (typeof raw === 'string') {
      slots = JSON.parse(raw) as unknown[]
    } else if (Array.isArray(raw)) {
      slots = raw
    }
  } catch {
    return DEFAULT_SCHEDULE.map((s) => ({ ...s }))
  }

  if (!Array.isArray(slots) || slots.length === 0) {
    return DEFAULT_SCHEDULE.map((s) => ({ ...s }))
  }

  // Validate and normalize each slot
  const validated: ScheduleSlot[] = []
  const seenStarts = new Set<string>()

  for (const slot of slots) {
    if (!slot || typeof slot !== 'object') continue

    const raw = slot as Record<string, unknown>
    const start = normalizeTime(raw.start)
    if (!start || seenStarts.has(start)) continue

    seenStarts.add(start)

    const mode = raw.mode === 'dark' ? 'dark' : 'light'
    const tone = normalizeTone(raw.tone)
    const softness = normalizeSoftness(raw.softness)

    validated.push({ start, mode, tone, softness })
  }

  if (validated.length === 0) {
    return DEFAULT_SCHEDULE.map((s) => ({ ...s }))
  }

  // Sort and cap at 6
  validated.sort((a, b) => a.start.localeCompare(b.start))
  return validated.slice(0, 6)
}

function normalizeTime(v: unknown): string | null {
  if (typeof v !== 'string') return null

  const match = v.match(/^(\d{1,2}):(\d{1,2})$/)
  if (!match) return null

  const hours = Number.parseInt(match[1], 10)
  const minutes = Number.parseInt(match[2], 10)

  if (hours < 0 || hours > 23 || minutes < 0 || minutes > 59) {
    return null
  }

  return `${String(hours).padStart(2, '0')}:${String(minutes).padStart(2, '0')}`
}

export function serializeSchedule(slots: readonly ScheduleSlot[]): string {
  return JSON.stringify(slots)
}

function startMinutes(start: string): number {
  const [hh = 0, mm = 0] = start.split(':').map((x) => Number.parseInt(x, 10) || 0)
  return hh * 60 + mm
}

/**
 * The entry in effect at local time `now`: the one with the latest start at or
 * before now; before the day's first start, the latest start of all (last
 * night's slot carries on past midnight). Order-independent; undefined when
 * `slots` is empty. The one slot lookup for the schedule (resolveAppearance,
 * the boot cache, the timers); index.html's boot script mirrors it.
 */
export function slotAt<T extends { start: string }>(slots: readonly T[], now: Date): T | undefined {
  const mins = now.getHours() * 60 + now.getMinutes()
  let today: T | undefined
  let latest: T | undefined
  for (const slot of slots) {
    const m = startMinutes(slot.start)
    if (m <= mins && (!today || m > startMinutes(today.start))) today = slot
    if (!latest || m > startMinutes(latest.start)) latest = slot
  }
  return today ?? latest
}

/** The slot in effect at local time `now` (wraps past midnight). */
export function activeSlot(slots: readonly ScheduleSlot[], now: Date): ScheduleSlot {
  return slotAt(slots, now) ?? DEFAULT_SCHEDULE[0]
}

/** The next moment (local time, after `now`) at which the active slot changes. */
export function nextBoundary(slots: readonly ScheduleSlot[], now: Date): Date {
  if (slots.length === 0) return new Date(now.getTime() + 60 * 60 * 1000)

  const nowHours = now.getHours()
  const nowMinutes = now.getMinutes()
  const nowTotalMinutes = nowHours * 60 + nowMinutes

  // Find the first slot strictly after now's time
  for (const slot of slots) {
    const [slotH, slotM] = slot.start.split(':').map((x) => Number.parseInt(x, 10))
    const slotTotalMinutes = slotH * 60 + slotM

    if (slotTotalMinutes > nowTotalMinutes) {
      // Create a Date at this time today
      const result = new Date(now)
      result.setHours(slotH, slotM, 0, 0)
      return result
    }
  }

  // No slot found after now today, use tomorrow's first slot
  const result = new Date(now)
  result.setDate(result.getDate() + 1)
  const [h, m] = slots[0].start.split(':').map((x) => Number.parseInt(x, 10))
  result.setHours(h, m, 0, 0)
  return result
}
