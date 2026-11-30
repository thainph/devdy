// Tahoe palette engine: one tone (cool / neutral / paper) × light/dark × five
// softness steps × Increase contrast → every CSS custom property the Tahoe
// skin reads. appTheme.ts writes the result onto <html style>; the token
// blocks in assets/themes/tahoe.css are this function's neutral / softness-0
// output, painted before JS runs.
//
// Each tone starts from a hand-tuned reference palette (softness 0). Softness
// nudges it — crisp: brighter page, darker text, a little more colour; soft:
// less glare, gentler text, calmer colour — and then every text colour is
// walked away from the surfaces it sits on until it reaches its contrast
// floor, so no combination can drop below WCAG AA. The surfaces include the
// composited glass over the most tinted wallpaper spot for the theme accent and
// every macOS accent systemAccent.ts may put on --primary.
//
// --primary / --ring / --primary-foreground are not set here: systemAccent.ts
// owns those inline vars (it writes and removes them). tahoe.css maps them to
// --tahoe-primary / --tahoe-ring / --tahoe-primary-foreground, which this sets,
// so the macOS accent wins while present and the tone's own accent returns
// when it is cleared. Likewise the five glass fills accessibility.css makes
// opaque are only parameterised here (--tahoe-*-alpha), never set directly.

import type { ResolvedAppearance, TahoeTone } from './appearanceContract'
import { MAC_ACCENTS, minContrast, tahoeGlassLayers } from './glassContrast.ts'
import { fitAccent } from './systemAccent.ts'
import { contrastRatio, parseHsl, type Rgb } from './themeContrast.ts'

/** [hue 0–360, saturation 0–100, lightness 0–100]. */
type Hsl = [number, number, number]

const COLOR_KEYS = [
  'background',
  'card',
  'popover',
  'sidebar',
  'muted',
  'secondary',
  'accent',
  'border',
  'input-border',
  'foreground',
  'secondary-foreground',
  'accent-foreground',
  'muted-foreground',
  'subtle-foreground',
  'primary',
  'ring',
  'success',
  'warning',
  'destructive',
  'info',
  'aurora-1',
  'aurora-2',
  'primary-foreground',
  'success-foreground',
  'warning-foreground',
  'destructive-foreground',
  'info-foreground',
] as const
type ColorKey = (typeof COLOR_KEYS)[number]

interface Reference {
  /** Hex (`#rrggbb`) or a bare HSL triplet. Omitted: ring = primary, *-foreground of the surfaces = foreground. */
  colors: Partial<Record<ColorKey, string>> &
    Omit<Record<ColorKey, string>, 'ring' | 'secondary-foreground' | 'accent-foreground'>
  /** Mix of primary / aurora-1 / aurora-2 into the wallpaper, in %. */
  wall: [number, number, number]
  pane: number
  /** `--system-accent-saturation`: cap on the macOS accent's saturation. */
  accentCap: number
}

const STATUS = ['primary', 'success', 'warning', 'destructive', 'info'] as const

// --- Reference palettes (softness 0) -----------------------------------------

const LIGHT: Record<TahoeTone, Reference> = {
  cool: {
    colors: {
      background: '#f4f6f8',
      card: '#ffffff',
      popover: '#ffffff',
      sidebar: '#eceff3',
      muted: '#e8ebef',
      secondary: '#e8ebef',
      accent: '#e8ebef',
      border: '#d9dde3',
      'input-border': '#8a909a',
      foreground: '#171a21',
      'muted-foreground': '#585e69',
      'subtle-foreground': '#5d636e',
      primary: '#006adb',
      success: '#147433',
      warning: '#a85400',
      destructive: '#cf1d1d',
      info: '#0074a8',
      'aurora-1': '#ad9fd1',
      'aurora-2': '#93c9d6',
      'primary-foreground': '#ffffff',
      'success-foreground': '#ffffff',
      'warning-foreground': '#ffffff',
      'destructive-foreground': '#ffffff',
      'info-foreground': '#ffffff',
    },
    wall: [22, 35, 30],
    pane: 0.6,
    accentCap: 88,
  },
  neutral: {
    colors: {
      background: '#f7f7f5',
      card: '#fdfdfc',
      popover: '#fdfdfc',
      sidebar: '#f0f0ee',
      muted: '#ececea',
      secondary: '#ececea',
      accent: '#ececea',
      border: '#dcdcd8',
      'input-border': '#8b8c88',
      foreground: '#232428',
      'muted-foreground': '#55575e',
      'subtle-foreground': '#5b5d64',
      primary: '#0b65c6',
      success: '#18723a',
      warning: '#9c5200',
      destructive: '#c42323',
      info: '#006f9e',
      'aurora-1': '#ada2cc',
      'aurora-2': '#98c6d0',
      'primary-foreground': '#ffffff',
      'success-foreground': '#ffffff',
      'warning-foreground': '#ffffff',
      'destructive-foreground': '#ffffff',
      'info-foreground': '#ffffff',
    },
    wall: [20, 35, 30],
    pane: 0.66,
    accentCap: 78,
  },
  paper: {
    colors: {
      background: '40 12% 94.5%',
      card: '40 25% 97.5%',
      popover: '40 25% 97.5%',
      sidebar: '40 10% 91.5%',
      muted: '40 9% 89.5%',
      secondary: '40 9% 89.5%',
      accent: '40 9% 88%',
      border: '40 8% 83%',
      'input-border': '40 6% 51%',
      foreground: '230 6% 18%',
      'secondary-foreground': '230 6% 20%',
      'accent-foreground': '230 6% 16%',
      'muted-foreground': '230 5% 37%',
      'subtle-foreground': '230 5% 38%',
      primary: '211 70% 40%',
      ring: '211 70% 45%',
      success: '140 48% 25%',
      warning: '30 80% 30%',
      destructive: '0 60% 43%',
      info: '200 70% 30%',
      'aurora-1': '260 22% 72%',
      'aurora-2': '190 24% 70%',
      'primary-foreground': '40 25% 98%',
      'success-foreground': '40 25% 98%',
      'warning-foreground': '40 25% 98%',
      'destructive-foreground': '40 25% 98%',
      'info-foreground': '40 25% 98%',
    },
    wall: [16, 35, 30],
    pane: 0.66,
    accentCap: 70,
  },
}

const DARK: Record<TahoeTone, Reference> = {
  // A slightly bluer charcoal than neutral, cool off-white text.
  cool: {
    colors: {
      background: '222 12% 12%',
      card: '222 11% 18.5%',
      popover: '222 11% 19.5%',
      sidebar: '222 12% 16%',
      muted: '222 10% 23%',
      secondary: '222 10% 23%',
      accent: '222 10% 24%',
      border: '222 9% 28%',
      'input-border': '222 8% 50%',
      foreground: '220 20% 86%',
      'accent-foreground': '220 20% 93%',
      'muted-foreground': '220 10% 73%',
      'subtle-foreground': '220 8% 67%',
      primary: '211 85% 66%',
      success: '145 40% 56%',
      warning: '38 75% 60%',
      destructive: '0 70% 68%',
      info: '200 65% 64%',
      'aurora-1': '245 28% 42%',
      'aurora-2': '200 30% 38%',
      'primary-foreground': '215 45% 10%',
      'success-foreground': '145 40% 8%',
      'warning-foreground': '30 60% 9%',
      'destructive-foreground': '0 50% 9%',
      'info-foreground': '205 50% 9%',
    },
    wall: [16, 40, 35],
    pane: 0.72,
    accentCap: 88,
  },
  // Tahoe's original dark.
  neutral: {
    colors: {
      background: '230 8% 12%',
      card: '228 7% 18.5%',
      popover: '228 7% 19.5%',
      sidebar: '230 7% 16%',
      muted: '228 6% 23%',
      secondary: '228 6% 23%',
      accent: '228 6% 24%',
      border: '228 6% 28%',
      'input-border': '228 5% 49%',
      foreground: '40 18% 84%',
      'accent-foreground': '40 18% 92%',
      'muted-foreground': '40 6% 73%',
      'subtle-foreground': '40 5% 67%',
      primary: '211 70% 66%',
      success: '140 35% 56%',
      warning: '38 70% 60%',
      destructive: '0 62% 67%',
      info: '200 55% 64%',
      'aurora-1': '255 22% 42%',
      'aurora-2': '200 25% 38%',
      'primary-foreground': '215 40% 10%',
      'success-foreground': '140 40% 8%',
      'warning-foreground': '30 60% 9%',
      'destructive-foreground': '0 50% 9%',
      'info-foreground': '205 50% 9%',
    },
    wall: [16, 40, 35],
    pane: 0.72,
    accentCap: 78,
  },
  // Warm umber with a calm amber (from the retired Warm Night palette).
  paper: {
    colors: {
      background: '28 14% 10.5%',
      card: '28 13% 17.5%',
      popover: '28 13% 18.5%',
      sidebar: '28 14% 14%',
      muted: '28 11% 22.5%',
      secondary: '28 11% 22.5%',
      accent: '30 16% 25%',
      border: '28 11% 28.5%',
      'input-border': '28 11% 47%',
      foreground: '36 32% 82%',
      'secondary-foreground': '36 32% 84%',
      'accent-foreground': '36 36% 88%',
      'muted-foreground': '34 16% 68%',
      'subtle-foreground': '34 16% 64%',
      primary: '32 62% 62%',
      success: '85 40% 58%',
      warning: '40 70% 60%',
      destructive: '6 62% 67%',
      info: '180 28% 62%',
      'aurora-1': '25 35% 34%',
      'aurora-2': '40 30% 30%',
      'primary-foreground': '28 40% 9%',
      'success-foreground': '85 40% 9%',
      'warning-foreground': '35 60% 9%',
      'destructive-foreground': '6 50% 9%',
      'info-foreground': '180 40% 9%',
    },
    wall: [14, 38, 34],
    pane: 0.72,
    accentCap: 62,
  },
}

// --- Colour helpers -----------------------------------------------------------

const round1 = (n: number) => Math.round(n * 10) / 10
const clamp = (n: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, n))

function hexToHsl(hex: string): Hsl {
  const n = Number.parseInt(hex.slice(1), 16)
  const [r, g, b] = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map((c) => c / 255)
  const max = Math.max(r, g, b)
  const min = Math.min(r, g, b)
  const l = (max + min) / 2
  if (max === min) return [0, 0, l * 100]
  const d = max - min
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min)
  const h = max === r ? (g - b) / d + (g < b ? 6 : 0) : max === g ? (b - r) / d + 2 : (r - g) / d + 4
  return [h * 60, s * 100, l * 100]
}

function toHsl(v: string): Hsl {
  if (v.startsWith('#')) return hexToHsl(v)
  const [h, s, l] = v.split(/\s+/).map((x) => Number.parseFloat(x))
  return [h, s, l]
}

/** Bare triplet as base.css writes it, one decimal at most. */
function fmt([h, s, l]: Hsl): string {
  return `${round1(h)} ${round1(clamp(s, 0, 100))}% ${round1(clamp(l, 0, 100))}%`
}

const rgbOf = (c: Hsl): Rgb => parseHsl(fmt(c))

/**
 * Walk `c`'s lightness (in `dir`) until it is ≥ `min`:1 against every surface,
 * and — when `onTop` is given — `onTop` text on it is ≥ `min`:1 as well.
 */
function reach(c: Hsl, surfaces: Rgb[], min: number, dir: 1 | -1, onTop?: Rgb): Hsl {
  let l = c[2]
  for (;;) {
    const cur: Hsl = [c[0], c[1], l]
    const rgb = rgbOf(cur)
    const ok = minContrast(rgb, surfaces) >= min && (!onTop || contrastRatio(onTop, rgb) >= min)
    if (ok || l <= 0 || l >= 100) return cur
    l = clamp(l + dir * 0.5, 0, 100)
  }
}

// --- Softness / contrast ------------------------------------------------------

const SURFACES = ['background', 'sidebar', 'muted', 'secondary', 'accent'] as const
const TEXT = ['foreground', 'secondary-foreground', 'accent-foreground'] as const
const QUIET = ['muted-foreground', 'subtle-foreground'] as const

interface Built {
  c: Record<ColorKey, Hsl>
  wall: [number, number, number]
  alpha: { pane: number; surface: number; menu: number; sheet: number; read: number; clear: number; clearHover: number }
  accentCap: number
}

/** Reference palette with softness `k` (−2 crisp … +2 soft) and Increase contrast applied, before the AA pass. */
function shape(a: ResolvedAppearance): Built {
  const ref = (a.dark ? DARK : LIGHT)[a.tone]
  const k: number = a.softness
  const c = {} as Record<ColorKey, Hsl>
  for (const key of COLOR_KEYS) {
    const raw =
      ref.colors[key] ??
      (key === 'ring' ? ref.colors.primary : key.endsWith('-foreground') ? ref.colors.foreground : undefined)
    c[key] = toHsl(raw as string)
  }
  const shift = (key: ColorKey, dl: number) => {
    c[key] = [c[key][0], c[key][1], clamp(c[key][2] + dl, 0, 100)]
  }
  const saturate = (key: ColorKey, f: number) => {
    c[key] = [c[key][0], clamp(c[key][1] * f, 0, 100), c[key][2]]
  }

  if (!a.dark) {
    // Crisp: brighter page, whiter cards. Soft: dimmer (less glare).
    for (const key of SURFACES) shift(key, -0.9 * k)
    for (const key of ['card', 'popover'] as const) {
      shift(key, k < 0 ? (100 - c[key][2]) * 0.45 * -k : -1 * k)
    }
    shift('border', 0.7 * k)
    for (const key of TEXT) shift(key, 2.5 * k)
    for (const key of QUIET) shift(key, 2 * k)
    shift('input-border', 2 * k)
  } else {
    // Crisp: deeper page, brighter text. Soft: lifted page, dimmer text.
    for (const key of [...SURFACES, 'card', 'popover', 'border'] as const) shift(key, 0.6 * k)
    for (const key of TEXT) shift(key, -2.8 * k)
    for (const key of QUIET) shift(key, -2.2 * k)
    shift('input-border', -1.5 * k)
    for (const key of [...STATUS, 'ring'] as const) shift(key, -1.5 * k)
  }
  for (const key of [...STATUS, 'ring'] as const) saturate(key, 1 - 0.08 * k)
  for (const key of ['aurora-1', 'aurora-2'] as const) saturate(key, 1 - 0.12 * k)
  let wall = ref.wall.map((p) => round1(p * (1 - 0.1 * k))) as [number, number, number]
  // Dark reading surfaces are opaque: over the aurora a translucent card comes
  // out lighter than --card, the surface systemAccent.ts fits the accent to.
  const alpha = a.dark
    ? { pane: ref.pane, surface: 0.9, menu: 0.92, sheet: 0.96, read: 1, clear: 0.06, clearHover: 0.1 }
    : { pane: ref.pane, surface: 0.9, menu: 0.88, sheet: 0.96, read: 0.97, clear: 0.55, clearHover: 0.85 }
  // Soft: a steadier, more opaque pane; crisp: a little more glass.
  alpha.pane = Math.round((alpha.pane + 0.02 * k) * 100) / 100
  let accentCap = clamp(ref.accentCap - 7 * k, 0, 100)

  if (a.highContrast) {
    if (!a.dark) {
      for (const key of TEXT) c[key] = [c[key][0], Math.min(c[key][1], 20), Math.min(c[key][2], 8)]
      shift('border', -12)
    } else {
      shift('background', -2)
      for (const key of TEXT) c[key] = [c[key][0], Math.min(c[key][1], 20), Math.max(c[key][2], 95)]
      shift('border', 12)
    }
    wall = wall.map((p) => round1(p / 2)) as [number, number, number]
    Object.assign(alpha, { pane: 0.92, surface: 1, menu: 1, sheet: 1, read: 1 })
    alpha.clear = a.dark ? 0.1 : 0.8
    alpha.clearHover = a.dark ? 0.16 : 0.95
    accentCap = Math.min(100, accentCap + 10)
  }
  return { c, wall, alpha, accentCap }
}

// --- Output -------------------------------------------------------------------

/** Bare-name token map (as tahoe.css / base.css name them, no `--`) of a built palette. */
function bareTokens(b: Built, dark: boolean): Record<string, string> {
  const t: Record<string, string> = {}
  for (const key of COLOR_KEYS) t[key] = fmt(b.c[key])
  t.input = t.border
  t['card-foreground'] = t.foreground
  t['popover-foreground'] = t.foreground
  t['system-accent-saturation'] = String(round1(b.accentCap))
  t['tahoe-wall-primary'] = `${b.wall[0]}%`
  t['tahoe-wall-aurora-1'] = `${b.wall[1]}%`
  t['tahoe-wall-aurora-2'] = `${b.wall[2]}%`
  for (const name of ['pane', 'surface', 'menu', 'sheet', 'read'] as const) {
    t[`tahoe-${name}-alpha`] = String(b.alpha[name])
  }
  if (dark) {
    t['tahoe-clear'] = `rgba(255, 255, 255, ${b.alpha.clear})`
    t['tahoe-clear-hover'] = `rgba(255, 255, 255, ${b.alpha.clearHover})`
    t['tahoe-row-card'] = '0 0% 100% / 0.06'
  } else {
    t['tahoe-clear'] = `hsl(${t.card} / ${b.alpha.clear})`
    t['tahoe-clear-hover'] = `hsl(${t.card} / ${b.alpha.clearHover})`
    t['tahoe-row-card'] = `${t.card} / 0.62`
  }
  return t
}

/** Fitted macOS accents for these surfaces, as systemAccent.ts would apply them. */
function accentVariants(t: Record<string, string>): string[] {
  const surfaces = [parseHsl(t.background), parseHsl(t.card)]
  const cap = Number.parseFloat(t['system-accent-saturation'])
  return [t.primary, ...Object.values(MAC_ACCENTS).map((rgb) => fitAccent(rgb, surfaces, 4.5, cap).primary)]
}

/**
 * Glass layers over every wallpaper point, for the tone's accent and every
 * macOS accent: the reading surfaces, every glass layer, and the bare
 * wallpaper (only primary text is held to AA straight on the wallpaper).
 */
function allGlass(t: Record<string, string>): { read: Rgb[]; glass: Rgb[]; wallpaper: Rgb[] } {
  const out = { read: [] as Rgb[], glass: [] as Rgb[], wallpaper: [] as Rgb[] }
  for (const primary of accentVariants(t)) {
    for (const [name, rgb] of Object.entries(tahoeGlassLayers({ ...t, primary }))) {
      if (name.startsWith('wallpaper')) out.wallpaper.push(rgb)
      else out.glass.push(rgb)
      if (name.startsWith('read')) out.read.push(rgb)
    }
  }
  return out
}

/** Raise every text colour to its floor; the surfaces stay as shaped. */
function enforce(b: Built, a: ResolvedAppearance): Record<string, string> {
  const dir: 1 | -1 = a.dark ? 1 : -1
  const textMin = a.highContrast ? 7 : 4.5
  const edgeMin = a.highContrast ? 4.5 : 3
  const c = b.c
  const flat = (keys: readonly ColorKey[]) => keys.map((k) => rgbOf(c[k]))
  const pageCard = flat(['background', 'card'])
  const opaque = flat(['background', 'card', 'popover', 'sidebar', 'muted', 'secondary', 'accent'])

  for (const key of STATUS) c[key] = reach(c[key], pageCard, textMin, dir, rgbOf(c[`${key}-foreground`]))
  // The status colours also sit on the reading glass; the wallpaper's tint
  // depends on the primary, so settle the primary first and recheck.
  for (let pass = 0; pass < 2; pass++) {
    const { read } = allGlass(bareTokens(b, a.dark))
    for (const key of STATUS) {
      c[key] = reach(c[key], [...pageCard, ...read], textMin, dir, rgbOf(c[`${key}-foreground`]))
    }
  }
  c.ring = reach(c.ring, pageCard, edgeMin, dir)
  c['input-border'] = reach(c['input-border'], pageCard, edgeMin, dir)

  const { glass, wallpaper } = allGlass(bareTokens(b, a.dark))
  for (const key of TEXT) c[key] = reach(c[key], [...opaque, ...glass, ...wallpaper], textMin, dir)
  for (const key of QUIET) c[key] = reach(c[key], [...opaque, ...glass], textMin, dir)
  return bareTokens(b, a.dark)
}

const cache = new Map<string, Record<string, string>>()

function bare(a: ResolvedAppearance): Record<string, string> {
  const key = `${a.tone}|${a.dark}|${a.softness}|${a.highContrast}`
  let t = cache.get(key)
  if (!t) {
    t = enforce(shape(a), a)
    cache.set(key, t)
  }
  return t
}

/** Set by tahoe.css as --primary / --ring / --primary-foreground (see the header). */
const INDIRECT: Record<string, string> = {
  primary: 'tahoe-primary',
  ring: 'tahoe-ring',
  'primary-foreground': 'tahoe-primary-foreground',
}

/**
 * Every CSS custom property Tahoe needs for this appearance, keyed by property
 * name. Color tokens use the existing bare HSL triplet format ("211 90% 41%"),
 * as in base.css; glass/material vars (--tahoe-*) are full CSS values.
 * appTheme.ts writes them onto document.documentElement.style.
 */
export function tahoeTokens(a: ResolvedAppearance): Record<string, string> {
  const out: Record<string, string> = {}
  for (const [k, v] of Object.entries(bare(a))) out[`--${INDIRECT[k] ?? k}`] = v
  Object.assign(out, a.dark ? DARK_MATERIAL : LIGHT_MATERIAL)
  if (a.highContrast) Object.assign(out, a.dark ? DARK_MATERIAL_HC : LIGHT_MATERIAL_HC)
  return out
}

/** Opaque page background as #rrggbb, for no-flash window/boot painting. */
export function tahoeBackgroundHex(a: ResolvedAppearance): string {
  return `#${parseHsl(bare(a).background)
    .map((v) => v.toString(16).padStart(2, '0'))
    .join('')}`
}

// Edges and shadows of the glass, per mode; Increase contrast strengthens the edges.
const LIGHT_MATERIAL: Record<string, string> = {
  '--tahoe-hairline': 'rgba(0, 0, 0, 0.08)',
  '--tahoe-specular': 'rgba(255, 255, 255, 0.45)',
  '--tahoe-rim': 'rgba(255, 255, 255, 0.3)',
  '--tahoe-shadow': '0 8px 24px rgba(0, 0, 0, 0.07)',
  '--tahoe-shadow-lg': '0 24px 60px rgba(0, 0, 0, 0.14), 0 2px 8px rgba(0, 0, 0, 0.05)',
}
const DARK_MATERIAL: Record<string, string> = {
  '--tahoe-hairline': 'rgba(255, 255, 255, 0.09)',
  '--tahoe-specular': 'rgba(255, 255, 255, 0.1)',
  '--tahoe-rim': 'rgba(255, 255, 255, 0.07)',
  '--tahoe-shadow': '0 8px 24px rgba(0, 0, 0, 0.3)',
  '--tahoe-shadow-lg': '0 24px 60px rgba(0, 0, 0, 0.45), 0 2px 8px rgba(0, 0, 0, 0.3)',
}
const LIGHT_MATERIAL_HC: Record<string, string> = {
  '--tahoe-hairline': 'rgba(0, 0, 0, 0.3)',
  '--tahoe-rim': 'rgba(0, 0, 0, 0.12)',
}
const DARK_MATERIAL_HC: Record<string, string> = {
  '--tahoe-hairline': 'rgba(255, 255, 255, 0.3)',
  '--tahoe-rim': 'rgba(255, 255, 255, 0.16)',
}
