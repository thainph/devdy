// Contrast of text on translucent ("glass") surfaces: a skin's surface colors
// are composited over the layers that can sit behind them (wallpaper, pane),
// so the WCAG check runs on the color the eye actually sees. Pure; used by
// tahoePalette.ts (to keep every tone / softness at AA) and its tests.

import { contrastRatio, parseHsl, type Rgb } from './themeContrast.ts'

export type Rgba = [number, number, number, number]
type Tokens = Record<string, string>

/**
 * `--name` declarations of the skin rules `[data-theme='id']` (both modes) and
 * `[data-theme='id'].dark` (dark on top). Other selectors are ignored.
 */
export function parseSkinVars(css: string, id: string): { light: Tokens; dark: Tokens } {
  const base: Tokens = {}
  const dark: Tokens = {}
  const src = css.replace(/\/\*[\s\S]*?\*\//g, '')
  const rule = /([^{}]+)\{([^{}]*)\}/g
  let m: RegExpExecArray | null
  while ((m = rule.exec(src))) {
    for (const raw of m[1].split(',')) {
      const sel = raw.trim().replace(/"/g, "'")
      const target = sel === `[data-theme='${id}']` ? base : sel === `[data-theme='${id}'].dark` ? dark : null
      if (!target) continue
      for (const decl of m[2].split(';')) {
        const d = decl.match(/^\s*--([\w-]+)\s*:\s*([\s\S]*?)\s*$/)
        if (d && d[2]) target[d[1]] = d[2]
      }
    }
  }
  return { light: { ...base }, dark: { ...base, ...dark } }
}

/** `var(--name)` / `var(--name, fallback)` references replaced from `tokens`, recursively. */
export function substituteVars(value: string, tokens: Tokens, depth = 0): string {
  if (depth > 8) throw new Error(`var() cycle in "${value}"`)
  let out = ''
  let i = 0
  for (;;) {
    const at = value.indexOf('var(', i)
    if (at < 0) return out + value.slice(i)
    // Matching paren (fallbacks may hold nested parens).
    let depthP = 0
    let end = at + 3
    for (; end < value.length; end++) {
      if (value[end] === '(') depthP++
      else if (value[end] === ')' && --depthP === 0) break
    }
    const inner = value.slice(at + 4, end)
    const comma = inner.indexOf(',')
    const name = (comma < 0 ? inner : inner.slice(0, comma)).trim().replace(/^--/, '')
    const fallback = comma < 0 ? undefined : inner.slice(comma + 1).trim()
    const resolved = tokens[name] ?? fallback
    if (resolved === undefined) throw new Error(`unknown token --${name}`)
    out += value.slice(i, at) + substituteVars(resolved, tokens, depth + 1)
    i = end + 1
  }
}

/**
 * `rgba(r, g, b, a)` / `rgb(…)` / `hsl(H S% L% / a)` / `hsl(var(--token) / a)` /
 * `hsl(var(--token) / var(--alpha))` → RGBA.
 */
export function parseCssColor(value: string, tokens: Tokens): Rgba {
  const v = substituteVars(value.trim(), tokens)
  const rgb = v.match(/^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)(?:[,\s/]+([\d.]+))?\s*\)$/)
  if (rgb) return [Number(rgb[1]), Number(rgb[2]), Number(rgb[3]), rgb[4] === undefined ? 1 : Number(rgb[4])]
  const hsl = v.match(/^hsl\(\s*(-?[\d.]+\s+[\d.]+%\s+[\d.]+%)\s*(?:\/\s*([\d.]+))?\s*(?:\/\s*([\d.]+))?\s*\)$/)
  if (hsl) {
    // A token that already carries an alpha ("H S% L% / a") times the outer one.
    const a = (hsl[2] === undefined ? 1 : Number(hsl[2])) * (hsl[3] === undefined ? 1 : Number(hsl[3]))
    return [...parseHsl(hsl[1]), a] as Rgba
  }
  throw new Error(`unsupported color: "${value}"`)
}

/** Source-over compositing in sRGB, as browsers paint a translucent fill. */
export function over([r, g, b, a]: Rgba, [br, bg, bb]: Rgb): Rgb {
  return [r * a + br * (1 - a), g * a + bg * (1 - a), b * a + bb * (1 - a)].map((c) => Math.round(c)) as Rgb
}

const toLin = (c: number) => {
  const v = c / 255
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
}
const fromLin = (v: number) => 255 * (v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055)

function toOklab([r, g, b]: Rgb): [number, number, number] {
  const [lr, lg, lb] = [toLin(r), toLin(g), toLin(b)]
  const l = Math.cbrt(0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb)
  const m = Math.cbrt(0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb)
  const s = Math.cbrt(0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb)
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ]
}

function fromOklab([L, A, B]: [number, number, number]): Rgb {
  const l = (L + 0.3963377774 * A + 0.2158037573 * B) ** 3
  const m = (L - 0.1055613458 * A - 0.0638541728 * B) ** 3
  const s = (L - 0.0894841775 * A - 1.291485548 * B) ** 3
  const rgb = [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ]
  return rgb.map((v) => Math.round(Math.min(255, Math.max(0, fromLin(v))))) as Rgb
}

/** CSS `color-mix(in oklab, a pct%, b)`. */
export function mixOklab(a: Rgb, b: Rgb, pct: number): Rgb {
  const p = pct / 100
  const la = toOklab(a)
  const lb = toOklab(b)
  return fromOklab([0, 1, 2].map((i) => la[i] * p + lb[i] * (1 - p)) as [number, number, number])
}

/**
 * `color-mix(in oklab, hsl(var(--token)) NN%, …)` stops of one rule body, as
 * `[token, pct]`; the percentage may itself be a `var(--name)` (returned as-is).
 */
export function wallpaperTints(ruleBody: string): [string, string][] {
  return [...ruleBody.matchAll(/color-mix\(in oklab, hsl\(var\(--([\w-]+)\)\) ([\d.]+%|var\(--[\w-]+\))/g)].map(
    (m) => [m[1], m[2]] as [string, string],
  )
}

// --- Tahoe glass ------------------------------------------------------------

/**
 * The translucent fills of the Tahoe skin, exactly as tahoe.css declares them:
 * the fill colour is a token, the opacity a `--tahoe-*-alpha` var that
 * tahoePalette.ts sets per tone / softness / contrast. (accessibility.css swaps
 * these five for opaque fills under Reduce transparency, which is why the
 * runtime only ever sets the alphas.)
 */
export const TAHOE_GLASS: Readonly<Record<'pane' | 'surface' | 'menu' | 'sheet' | 'read', string>> = {
  pane: 'hsl(var(--sidebar) / var(--tahoe-pane-alpha))',
  surface: 'hsl(var(--card) / var(--tahoe-surface-alpha))',
  menu: 'hsl(var(--popover) / var(--tahoe-menu-alpha))',
  sheet: 'hsl(var(--popover) / var(--tahoe-sheet-alpha))',
  read: 'hsl(var(--card) / var(--tahoe-read-alpha))',
}

/** Wallpaper gradients of `.app-shell`: [tint token, mix-percentage var], each mixed toward --background. */
export const TAHOE_WALLPAPER: readonly [string, string][] = [
  ['primary', 'tahoe-wall-primary'],
  ['aurora-1', 'tahoe-wall-aurora-1'],
  ['aurora-2', 'tahoe-wall-aurora-2'],
]

/** macOS accents (System Settings → Appearance → Accent color) the runtime may put on --primary. */
export const MAC_ACCENTS: Readonly<Record<string, Rgb>> = {
  blue: [0, 122, 255],
  purple: [165, 80, 167],
  pink: [247, 79, 158],
  red: [255, 82, 89],
  orange: [247, 130, 27],
  yellow: [255, 199, 0],
  green: [98, 186, 70],
  graphite: [140, 140, 140],
}

/**
 * The wallpaper's plain background plus the opaque centre of each tinted
 * gradient — the most tinted points glass can sit over. `tokens` are bare
 * names (no `--`), with `primary` resolved to a triplet.
 */
export function tahoeWallpaperPoints(tokens: Tokens): Rgb[] {
  const bg = parseHsl(tokens.background)
  return [
    bg,
    ...TAHOE_WALLPAPER.map(([tok, pctVar]) => mixOklab(parseHsl(tokens[tok]), bg, parseFloat(tokens[pctVar]))),
  ]
}

/**
 * Every composited Tahoe glass layer text can sit on, over every wallpaper
 * point: name → opaque RGB. Names starting with `read` are the reading
 * surfaces (session log, list detail).
 */
export function tahoeGlassLayers(tokens: Tokens): Record<string, Rgb> {
  const color = (name: keyof typeof TAHOE_GLASS | 'clear' | 'clear-hover') =>
    parseCssColor(name === 'clear' || name === 'clear-hover' ? tokens[`tahoe-${name}`] : TAHOE_GLASS[name], tokens)
  const fill = parseHsl(tokens.primary)
  const out: Record<string, Rgb> = {}
  for (const [w, wall] of tahoeWallpaperPoints(tokens).entries()) {
    const pane = over(color('pane'), wall)
    out[`read on wallpaper #${w}`] = over(color('read'), wall)
    out[`read on pane #${w}`] = over(color('read'), pane)
    out[`wallpaper #${w}`] = wall
    out[`pane #${w}`] = pane
    out[`clear on pane #${w}`] = over(color('clear'), pane)
    out[`clear-hover on pane #${w}`] = over(color('clear-hover'), pane)
    out[`surface on pane #${w}`] = over(color('surface'), pane)
    // What can sit under a menu / sheet: the wallpaper, a pane, a solid accent fill.
    for (const [i, u] of [wall, pane, fill].entries()) {
      out[`menu over #${w}.${i}`] = over(color('menu'), u)
      out[`sheet over #${w}.${i}`] = over(color('sheet'), u)
    }
  }
  return out
}

/** Lowest contrast of `fg` against any of `surfaces`. */
export function minContrast(fg: Rgb, surfaces: Iterable<Rgb>): number {
  let min = Infinity
  for (const s of surfaces) min = Math.min(min, contrastRatio(fg, s))
  return min
}
