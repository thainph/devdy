// UI scale (whole-window webview zoom) and reading text size (agent output,
// markdown and Slack bodies). Pure: parsing, stepping and the Appearance
// defaults live here so they can be unit-tested; applying them to a window is
// `uiScaleRuntime.ts`.

/** Zoom steps offered in Settings › Appearance and walked by ⌘= / ⌘−, in percent. */
export const UI_SCALE_STEPS = [90, 100, 110, 125, 150] as const
export const DEFAULT_UI_SCALE = 100

/** Body size of rendered agent output / markdown / Slack messages, in px. */
export const READING_SIZES = [13, 14, 15, 16, 17, 18] as const
export const DEFAULT_READING_SIZE = 15

/** Settings keys and values that "Reset appearance to defaults" writes back. */
export const APPEARANCE_DEFAULTS = {
  theme: 'system',
  color_theme: 'tahoe',
  reduce_transparency: 'system',
  ui_scale: String(DEFAULT_UI_SCALE),
  reading_text_size: String(DEFAULT_READING_SIZE),
  tahoe_tone: 'neutral',
  tahoe_softness: '0',
  increase_contrast: 'system',
  appearance_schedule: '[{"start":"07:00","mode":"light","tone":"cool","softness":-1},{"start":"12:00","mode":"light","tone":"neutral","softness":0},{"start":"17:00","mode":"light","tone":"paper","softness":1},{"start":"20:00","mode":"dark","tone":"paper","softness":1}]',
} as const

function nearest(steps: readonly number[], value: number): number {
  return steps.reduce((best, s) => (Math.abs(s - value) < Math.abs(best - value) ? s : best), steps[0])
}

/** A stored `ui_scale` string → one of UI_SCALE_STEPS (garbage → the default). */
export function parseUiScale(raw: string | null | undefined): number {
  const n = Number.parseFloat(String(raw ?? ''))
  return Number.isFinite(n) && n > 0 ? nearest(UI_SCALE_STEPS, n) : DEFAULT_UI_SCALE
}

/** A stored `reading_text_size` string → one of READING_SIZES (garbage → the default). */
export function parseReadingSize(raw: string | null | undefined): number {
  const n = Number.parseFloat(String(raw ?? ''))
  return Number.isFinite(n) && n > 0 ? nearest(READING_SIZES, n) : DEFAULT_READING_SIZE
}

/**
 * The next UI scale for a ⌘= (`1`), ⌘− (`-1`) or ⌘0 (`0`, back to the default).
 * Stops at either end of UI_SCALE_STEPS rather than wrapping.
 */
export function stepUiScale(current: number, direction: -1 | 0 | 1): number {
  if (direction === 0) return DEFAULT_UI_SCALE
  const i = UI_SCALE_STEPS.indexOf(nearest(UI_SCALE_STEPS, current) as (typeof UI_SCALE_STEPS)[number])
  const next = Math.min(UI_SCALE_STEPS.length - 1, Math.max(0, i + direction))
  return UI_SCALE_STEPS[next]
}
