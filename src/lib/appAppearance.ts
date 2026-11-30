// Pure appearance resolution — no DOM, no Tauri, testable with node:test.
// appTheme.ts imports from here; tests import directly.

import {
  DEFAULT_SCHEDULE,
  normalizeAppearanceMode,
  normalizeContrast,
  normalizeSoftness,
  normalizeTone,
  type ResolvedAppearance,
  type ScheduleSlot,
  type Softness,
  type TahoeTone,
} from './appearanceContract.ts'

/** Find the active slot by local time (wraps past midnight). */
function activeSlotFrom(slots: readonly ScheduleSlot[], now: Date): ScheduleSlot {
  const mins = now.getHours() * 60 + now.getMinutes()
  let active: ScheduleSlot = slots[0] ?? DEFAULT_SCHEDULE[0]
  for (const slot of slots) {
    const [hh = 0, mm = 0] = slot.start.split(':').map(Number)
    if (hh * 60 + mm <= mins) active = slot
  }
  return active
}

/**
 * Resolve all settings + schedule into the concrete appearance to apply.
 * Pure, no DOM. `schedule` must already be parsed (use `parseSchedule` from
 * `appearanceSchedule.ts`).
 */
export function resolveAppearance(
  s: Partial<{
    theme: string
    tahoe_tone: string
    tahoe_softness: string
    increase_contrast: string
  }> | null,
  schedule: readonly ScheduleSlot[],
  now: Date,
  osDark: boolean,
  osMoreContrast: boolean,
): ResolvedAppearance {
  const mode = normalizeAppearanceMode(s?.theme)
  const tone = normalizeTone(s?.tahoe_tone)
  const softness = normalizeSoftness(s?.tahoe_softness)
  const contrastPref = normalizeContrast(s?.increase_contrast)

  let dark: boolean
  let resolvedTone: TahoeTone = tone
  let resolvedSoftness: Softness = softness

  if (mode === 'schedule' && schedule.length > 0) {
    const slot = activeSlotFrom(schedule, now)
    dark = slot.mode === 'dark'
    resolvedTone = slot.tone
    resolvedSoftness = slot.softness
  } else {
    dark = mode === 'dark' || (mode === 'system' && osDark)
  }

  const highContrast = contrastPref === 'on' || (contrastPref === 'system' && osMoreContrast)

  return { dark, tone: resolvedTone, softness: resolvedSoftness, highContrast }
}
