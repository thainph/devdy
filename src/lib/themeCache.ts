// Last-applied Tahoe appearance, cached in localStorage so a window can paint
// the right theme before Vue mounts (no white flash at launch or when a
// pop-out opens). The blocking boot script in index.html reads the same key
// and shape — keep the two in sync (themeCache.test.mjs runs that script
// against this file).
//
// Pure: no DOM access here, so it is unit-testable; lib/appTheme.ts does the DOM.

import {
  DEFAULT_SOFTNESS,
  DEFAULT_TONE,
  SOFTNESS_STEPS,
  TAHOE_TONES,
  normalizeAppearanceMode,
  type AppearanceMode,
  type Softness,
  type TahoeTone,
} from './appearanceContract.ts'

export const THEME_CACHE_KEY = 'devdy:theme'

export type TransparencyPref = 'system' | 'on' | 'off'

/** Per-slot data stored for no-flash boot in schedule mode. */
export interface SlotBoot {
  start: string  // "HH:MM"
  dark: boolean
  bgHex: string  // '#rrggbb'
}

export interface ThemeCache {
  mode: AppearanceMode
  tone: TahoeTone
  softness: Softness
  highContrast: boolean
  reduceTransparency: TransparencyPref
  bg?: string    // resolved background hex (#rrggbb) for the current appearance
  bgDark?: boolean
  slots?: readonly SlotBoot[]  // only present when mode === 'schedule'
}

/** Tahoe neutral fallbacks — same values used by tahoePalette's stub. */
export const FALLBACK_BG_DARK = '#1c1d21'
export const FALLBACK_BG_LIGHT = '#f7f7f5'

export const DEFAULT_THEME_CACHE: ThemeCache = {
  mode: 'system',
  tone: DEFAULT_TONE,
  softness: DEFAULT_SOFTNESS,
  highContrast: false,
  reduceTransparency: 'system',
}

export function normalizeMode(v: unknown): AppearanceMode {
  return normalizeAppearanceMode(v)
}

export function normalizeTransparency(v: unknown): TransparencyPref {
  return v === 'on' || v === 'off' ? v : 'system'
}

/** Any saved color theme → 'tahoe' (the only desktop theme). */
export function normalizeColorTheme(_: unknown): string {
  return 'tahoe'
}

const HEX_RE = /^#[0-9a-f]{6}$/
const TIME_RE = /^\d{2}:\d{2}$/

function parseSlotBoot(v: unknown): SlotBoot | null {
  if (!v || typeof v !== 'object') return null
  const o = v as Record<string, unknown>
  const start = typeof o.start === 'string' && TIME_RE.test(o.start) ? o.start : null
  if (!start) return null
  const dark = o.dark === true
  const bgHex = typeof o.bgHex === 'string' && HEX_RE.test(o.bgHex) ? o.bgHex : dark ? FALLBACK_BG_DARK : FALLBACK_BG_LIGHT
  return { start, dark, bgHex }
}

export function parseThemeCache(raw: string | null | undefined): ThemeCache {
  if (!raw) return { ...DEFAULT_THEME_CACHE }
  let o: Record<string, unknown>
  try {
    const v = JSON.parse(raw)
    if (!v || typeof v !== 'object') return { ...DEFAULT_THEME_CACHE }
    o = v as Record<string, unknown>
  } catch {
    return { ...DEFAULT_THEME_CACHE }
  }

  const tone = TAHOE_TONES.includes(o.tone as TahoeTone) ? (o.tone as TahoeTone) : DEFAULT_TONE
  const softnessN = typeof o.softness === 'number' ? o.softness : Number.parseInt(String(o.softness ?? ''), 10)
  const softness = SOFTNESS_STEPS.includes(softnessN as Softness) ? (softnessN as Softness) : DEFAULT_SOFTNESS

  const out: ThemeCache = {
    mode: normalizeMode(o.mode),
    tone,
    softness,
    highContrast: o.highContrast === true,
    reduceTransparency: normalizeTransparency(o.reduceTransparency),
  }

  if (typeof o.bg === 'string' && HEX_RE.test(o.bg)) {
    out.bg = o.bg
    out.bgDark = o.bgDark === true
  }

  if (Array.isArray(o.slots)) {
    const slots = o.slots.map(parseSlotBoot).filter((s): s is SlotBoot => s !== null)
    if (slots.length > 0) out.slots = slots
  }

  return out
}

export function resolveDark(mode: Exclude<AppearanceMode, 'schedule'>, systemDark: boolean): boolean {
  return mode === 'dark' || (mode === 'system' && systemDark)
}

export function resolveReduceTransparency(pref: TransparencyPref, osReduce: boolean, osMoreContrast: boolean): boolean {
  if (pref === 'on') return true
  if (pref === 'off') return false
  return osReduce || osMoreContrast
}

/** Find the active slot from boot data by local time. */
export function activeBootSlot(slots: readonly SlotBoot[], now: Date): SlotBoot {
  const mins = now.getHours() * 60 + now.getMinutes()
  let active = slots[0]
  for (const slot of slots) {
    const [hh = 0, mm = 0] = slot.start.split(':').map(Number)
    if (hh * 60 + mm <= mins) active = slot
  }
  return active
}

/** Background to paint before CSS loads: schedule picks the slot, otherwise uses measured bg. */
export function bootBackground(cache: ThemeCache, systemDark: boolean, now: Date = new Date()): string {
  if (cache.mode === 'schedule' && cache.slots && cache.slots.length > 0) {
    const slot = activeBootSlot(cache.slots, now)
    return HEX_RE.test(slot.bgHex) ? slot.bgHex : slot.dark ? FALLBACK_BG_DARK : FALLBACK_BG_LIGHT
  }
  const dark = resolveDark(cache.mode as Exclude<AppearanceMode, 'schedule'>, systemDark)
  if (cache.bg && cache.bgDark === dark) return cache.bg
  return dark ? FALLBACK_BG_DARK : FALLBACK_BG_LIGHT
}

function hex2(n: number): string {
  return Math.round(Math.min(255, Math.max(0, n))).toString(16).padStart(2, '0')
}

/** `[r, g, b]` (0–255) from a theme token's HSL channels, e.g. `"235 42% 7%"`. Alpha suffixes are ignored. */
export function hslTokenToRgb(token: string): [number, number, number] | null {
  const m = token.trim().match(/^(-?[\d.]+)(?:deg)?[\s,]+([\d.]+)%[\s,]+([\d.]+)%/)
  if (!m) return null
  const h = ((Number(m[1]) % 360) + 360) % 360
  const s = Math.min(100, Number(m[2])) / 100
  const l = Math.min(100, Number(m[3])) / 100
  const c = (1 - Math.abs(2 * l - 1)) * s
  const x = c * (1 - Math.abs(((h / 60) % 2) - 1))
  const mm = l - c / 2
  const [r, g, b] =
    h < 60 ? [c, x, 0] : h < 120 ? [x, c, 0] : h < 180 ? [0, c, x] : h < 240 ? [0, x, c] : h < 300 ? [x, 0, c] : [c, 0, x]
  return [(r + mm) * 255, (g + mm) * 255, (b + mm) * 255].map((v) => Math.round(v)) as [number, number, number]
}

export function hslTokenToHex(token: string): string | null {
  const rgb = hslTokenToRgb(token)
  return rgb ? `#${rgb.map(hex2).join('')}` : null
}

/** `rgba(...)` string for canvas-drawn UI (charts), from a theme token. */
export function hslTokenToRgba(token: string, alpha = 1, fallback = 'rgba(128,128,128,1)'): string {
  const rgb = hslTokenToRgb(token)
  return rgb ? `rgba(${rgb[0]},${rgb[1]},${rgb[2]},${alpha})` : fallback
}
