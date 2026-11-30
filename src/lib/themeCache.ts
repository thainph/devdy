// Last-applied appearance, cached in localStorage so a window can paint the
// right theme before Vue mounts (no white flash at launch or when a pop-out
// opens). The blocking boot script in index.html reads the same key and shape —
// keep the two in sync (themeCache.test.mjs runs that script against this file).
//
// Pure: no DOM access here, so it is unit-testable; lib/appTheme.ts does the DOM.

import { resolveColorTheme } from './colorThemes.ts'

export const THEME_CACHE_KEY = 'devdy:theme'

export type ThemeMode = 'light' | 'dark' | 'system'
/** 'system' follows the OS (Reduce transparency / Increase contrast). */
export type TransparencyPref = 'system' | 'on' | 'off'

export interface ThemeCache {
  mode: ThemeMode
  /** Named palette id ('' = default indigo). */
  colorTheme: string
  reduceTransparency: TransparencyPref
  /** Resolved window background (`#rrggbb`) for the dark flag below. */
  bg?: string
  /** Whether `bg` was measured in dark mode. */
  bgDark?: boolean
}

/** Native window / boot fallbacks when no measured background is cached. */
export const FALLBACK_BG_DARK = '#1c1d22'
export const FALLBACK_BG_LIGHT = '#f4f3f0'

export const DEFAULT_THEME_CACHE: ThemeCache = { mode: 'system', colorTheme: '', reduceTransparency: 'system' }

export function normalizeMode(v: unknown): ThemeMode {
  return v === 'light' || v === 'dark' ? v : 'system'
}

export function normalizeTransparency(v: unknown): TransparencyPref {
  return v === 'on' || v === 'off' ? v : 'system'
}

/** Settings value → palette id ('' = no `data-theme`: default, empty, or a retired / unknown palette). */
export function normalizeColorTheme(v: unknown): string {
  const id = resolveColorTheme(v)
  return id === 'default' ? '' : id
}

const HEX_RE = /^#[0-9a-f]{6}$/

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
  const out: ThemeCache = {
    mode: normalizeMode(o.mode),
    colorTheme: normalizeColorTheme(o.colorTheme),
    reduceTransparency: normalizeTransparency(o.reduceTransparency),
  }
  if (typeof o.bg === 'string' && HEX_RE.test(o.bg)) {
    out.bg = o.bg
    out.bgDark = o.bgDark === true
  }
  return out
}

export function resolveDark(mode: ThemeMode, systemDark: boolean): boolean {
  return mode === 'dark' || (mode === 'system' && systemDark)
}

/** Opaque surfaces when asked to, or (following the OS) when it reduces transparency or raises contrast. */
export function resolveReduceTransparency(pref: TransparencyPref, osReduce: boolean, osMoreContrast: boolean): boolean {
  if (pref === 'on') return true
  if (pref === 'off') return false
  return osReduce || osMoreContrast
}

/** Background to paint before CSS loads: the measured one if it matches the mode, else a neutral. */
export function bootBackground(cache: ThemeCache, systemDark: boolean): string {
  const dark = resolveDark(cache.mode, systemDark)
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
