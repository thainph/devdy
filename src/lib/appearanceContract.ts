// Shared contract for the Tahoe tone / softness / schedule appearance system.
// Tahoe is the only desktop theme; it has three tones, five softness steps,
// an "increase contrast" switch and an optional time-of-day schedule.
// Implementations live in tahoePalette.ts (tokens) and appearanceSchedule.ts
// (schedule); appTheme.ts resolves settings into a ResolvedAppearance and
// applies it.

export type TahoeTone = 'cool' | 'neutral' | 'paper'
/** -2 = crispest ("Rõ nét"), 0 = the tone's reference palette, +2 = softest ("Rất dịu"). */
export type Softness = -2 | -1 | 0 | 1 | 2
/** Stored in the existing `theme` setting; 'schedule' follows appearance_schedule. */
export type AppearanceMode = 'light' | 'dark' | 'system' | 'schedule'
export type ContrastPref = 'system' | 'on' | 'off'

export interface ScheduleSlot {
  /** Local time the slot starts, "HH:MM" (24h). A slot lasts until the next slot's start, wrapping past midnight. */
  start: string
  mode: 'light' | 'dark'
  tone: TahoeTone
  softness: Softness
}

export interface ResolvedAppearance {
  dark: boolean
  tone: TahoeTone
  softness: Softness
  highContrast: boolean
}

export const TAHOE_TONES: readonly TahoeTone[] = ['cool', 'neutral', 'paper']
export const SOFTNESS_STEPS: readonly Softness[] = [-2, -1, 0, 1, 2]
export const DEFAULT_TONE: TahoeTone = 'neutral'
export const DEFAULT_SOFTNESS: Softness = 0
export const DEFAULT_CONTRAST: ContrastPref = 'system'

/** Settings keys (DB key/value, AppSettings fields). Values are strings. */
export const APPEARANCE_KEYS = {
  mode: 'theme', // 'light' | 'dark' | 'system' | 'schedule'
  tone: 'tahoe_tone', // TahoeTone
  softness: 'tahoe_softness', // '-2' .. '2'
  contrast: 'increase_contrast', // ContrastPref
  schedule: 'appearance_schedule', // JSON ScheduleSlot[]
} as const

export const DEFAULT_SCHEDULE: readonly ScheduleSlot[] = [
  { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
  { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  { start: '17:00', mode: 'light', tone: 'paper', softness: 1 },
  { start: '20:00', mode: 'dark', tone: 'paper', softness: 1 },
]

export function normalizeTone(v: unknown): TahoeTone {
  return TAHOE_TONES.includes(v as TahoeTone) ? (v as TahoeTone) : DEFAULT_TONE
}

export function normalizeSoftness(v: unknown): Softness {
  const n = typeof v === 'number' ? v : Number.parseInt(String(v ?? ''), 10)
  return SOFTNESS_STEPS.includes(n as Softness) ? (n as Softness) : DEFAULT_SOFTNESS
}

export function normalizeContrast(v: unknown): ContrastPref {
  return v === 'on' || v === 'off' ? v : DEFAULT_CONTRAST
}

export function normalizeAppearanceMode(v: unknown): AppearanceMode {
  return v === 'light' || v === 'dark' || v === 'schedule' ? v : 'system'
}
