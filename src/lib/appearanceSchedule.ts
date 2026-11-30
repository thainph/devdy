// STUB — owned by the schedule worker. Signatures are the contract; keep them.
import { DEFAULT_SCHEDULE, type ScheduleSlot } from './appearanceContract'

/** Parse the stored JSON (or an array); invalid/empty input yields DEFAULT_SCHEDULE. Result is sorted by start, 1–6 slots. */
export function parseSchedule(_raw: unknown): ScheduleSlot[] {
  return DEFAULT_SCHEDULE.map((s) => ({ ...s }))
}

export function serializeSchedule(slots: readonly ScheduleSlot[]): string {
  return JSON.stringify(slots)
}

/** The slot in effect at local time `now` (wraps past midnight). */
export function activeSlot(slots: readonly ScheduleSlot[], _now: Date): ScheduleSlot {
  return slots[0] ?? DEFAULT_SCHEDULE[0]
}

/** The next moment (local time, after `now`) at which the active slot changes. */
export function nextBoundary(_slots: readonly ScheduleSlot[], now: Date): Date {
  return new Date(now.getTime() + 60 * 60 * 1000)
}
