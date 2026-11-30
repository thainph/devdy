// Contrast of text on translucent ("glass") surfaces: a skin's surface colors
// are composited over the layers that can sit behind them (wallpaper, pane),
// so the WCAG check runs on the color the eye actually sees. Pure; used by
// themeContrast.test.mjs for the Tahoe skin.

import { parseHsl, type Rgb } from './themeContrast.ts'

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

/** `rgba(r, g, b, a)` / `rgb(…)` / `hsl(var(--token) / a)` / `hsl(var(--token))` → RGBA. */
export function parseCssColor(value: string, tokens: Tokens): Rgba {
  const v = value.trim()
  const rgb = v.match(/^rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)(?:[,\s/]+([\d.]+))?\s*\)$/)
  if (rgb) return [Number(rgb[1]), Number(rgb[2]), Number(rgb[3]), rgb[4] === undefined ? 1 : Number(rgb[4])]
  const hsl = v.match(/^hsl\(\s*var\(--([\w-]+)\)\s*(?:\/\s*([\d.]+))?\s*\)$/)
  if (hsl) {
    const token = tokens[hsl[1]]
    if (token === undefined) throw new Error(`unknown token --${hsl[1]}`)
    return [...parseHsl(token), hsl[2] === undefined ? 1 : Number(hsl[2])] as Rgba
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

/** `color-mix(in oklab, hsl(var(--token)) NN%, …)` stops of one rule body, as `[token, pct]`. */
export function wallpaperTints(ruleBody: string): [string, number][] {
  return [...ruleBody.matchAll(/color-mix\(in oklab, hsl\(var\(--([\w-]+)\)\) ([\d.]+)%/g)].map(
    (m) => [m[1], Number(m[2])] as [string, number],
  )
}
