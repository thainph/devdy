// macOS accent color (System Settings → Appearance → Accent color) for the
// palettes flagged `systemAccent` in colorThemes.ts. WebKit exposes it as the
// `-apple-system-control-accent` CSS color (other engines: `AccentColor`); we
// resolve it on a probe element and write `--primary` / `--ring` /
// `--primary-foreground` as inline vars on <html>, which beat the theme blocks.
// Engines without either keyword keep the theme's own `--primary`. The accent's
// lightness is shifted (hue and saturation kept) until it reads as text on the
// page and carries its own button text at WCAG AA — see fitAccent().

import { followsSystemAccent } from './colorThemes.ts'
import { contrastRatio, parseHsl, type Rgb } from './themeContrast.ts'

const KEYWORDS = ['-apple-system-control-accent', 'AccentColor']
const VARS = ['--primary', '--ring', '--primary-foreground'] as const

/** `rgb(10, 132, 255)` / `rgba(…)` → `[r, g, b]` (0–255), or null. */
export function parseRgb(css: string): [number, number, number] | null {
  const m = css.match(/rgba?\(\s*([\d.]+)[,\s]+([\d.]+)[,\s]+([\d.]+)/)
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null
}

/** RGB → bare HSL channels `H S% L%` (the token format in base.css). */
export function rgbToHslChannels([r, g, b]: [number, number, number]): string {
  const rn = r / 255
  const gn = g / 255
  const bn = b / 255
  const max = Math.max(rn, gn, bn)
  const min = Math.min(rn, gn, bn)
  const l = (max + min) / 2
  let h = 0
  let s = 0
  if (max !== min) {
    const d = max - min
    s = l > 0.5 ? d / (2 - max - min) : d / (max + min)
    if (max === rn) h = (gn - bn) / d + (gn < bn ? 6 : 0)
    else if (max === gn) h = (bn - rn) / d + 2
    else h = (rn - gn) / d + 4
    h *= 60
  }
  return `${Math.round(h)} ${Math.round(s * 100)}% ${Math.round(l * 100)}%`
}

function luminance([r, g, b]: [number, number, number]): number {
  const lin = (c: number) => {
    const v = c / 255
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
  }
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/** Text on an accent fill: white like native push buttons (macOS blue is only
 *  ~4:1, orange ~2.2:1), dark only for the light accents (yellow). */
export function accentForeground(rgb: [number, number, number]): string {
  return 1.05 / (luminance(rgb) + 0.05) >= 2 ? '0 0% 100%' : '0 0% 10%'
}

const WHITE = '0 0% 100%'
const INK = '0 0% 10%'

/**
 * The accent as `--primary` / `--primary-foreground` for the given surfaces
 * (page background, cards): the first lightness, walking away from the
 * surfaces, where the accent is ≥ `min`:1 against every surface and white (as
 * native buttons, preferred) or near-black text is ≥ `min`:1 on it.
 * `maxSaturation` (0–100) tones a vivid accent down for calmer palettes.
 */
export function fitAccent(
  rgb: Rgb,
  surfaces: Rgb[],
  min = 4.5,
  maxSaturation = 100,
): { primary: string; foreground: string } {
  const [h, rawS, l] = rgbToHslChannels(rgb).split(' ').map((x) => parseFloat(x))
  const s = Math.min(rawS, maxSaturation)
  const lightSurface = surfaces.every((c) => luminance(c) > 0.18)
  const step = lightSurface ? -1 : 1
  const candidates: number[] = []
  for (let L = l; L >= 0 && L <= 100; L += step) candidates.push(L)
  for (const L of candidates) {
    const primary = `${h} ${s}% ${L}%`
    const c = parseHsl(primary)
    if (surfaces.some((bg) => contrastRatio(c, bg) < min)) continue
    for (const fg of [WHITE, INK]) {
      if (contrastRatio(parseHsl(fg), c) >= min) return { primary, foreground: fg }
    }
  }
  // Unreachable for real surfaces (black / white always pass); keep the raw accent.
  return { primary: `${h} ${s}% ${l}%`, foreground: accentForeground(rgb) }
}

/** `--system-accent-saturation` of the active theme (a 0–100 cap), or 100. */
function readSaturationCap(): number {
  const v = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--system-accent-saturation'))
  return Number.isFinite(v) ? Math.min(100, Math.max(0, v)) : 100
}

/** `--background` / `--card` of the active theme block as RGB. */
function readSurfaces(): Rgb[] {
  const cs = getComputedStyle(document.documentElement)
  const out: Rgb[] = []
  for (const v of ['--background', '--card']) {
    try {
      out.push(parseHsl(cs.getPropertyValue(v)))
    } catch {
      /* token missing or not a bare HSL triplet */
    }
  }
  return out
}

// Light/dark is a class toggle on <html> that doesn't go through
// applySystemAccent, so refit the accent when it flips.
let modeObserver: MutationObserver | null = null
let lastDark: boolean | null = null
function watchMode(): void {
  if (modeObserver || typeof MutationObserver === 'undefined') return
  const root = document.documentElement
  lastDark = root.classList.contains('dark')
  modeObserver = new MutationObserver(() => {
    const dark = root.classList.contains('dark')
    if (dark === lastDark) return
    lastDark = dark
    applySystemAccent(root.dataset.theme ?? '')
  })
  modeObserver.observe(root, { attributes: true, attributeFilter: ['class'] })
}

function readAccent(): [number, number, number] | null {
  const keyword = KEYWORDS.find((k) => CSS.supports('color', k))
  if (!keyword) return null
  const probe = document.createElement('span')
  probe.style.color = keyword
  probe.style.display = 'none'
  document.body.appendChild(probe)
  const rgb = parseRgb(getComputedStyle(probe).color)
  probe.remove()
  return rgb
}

/** Apply (or clear) the macOS accent for the given palette id. */
export function applySystemAccent(theme: string): void {
  const style = document.documentElement.style
  const rgb = followsSystemAccent(theme) ? readAccent() : null
  if (!rgb) {
    for (const v of VARS) style.removeProperty(v)
    return
  }
  watchMode()
  const surfaces = readSurfaces()
  const { primary, foreground } = surfaces.length
    ? fitAccent(rgb, surfaces, 4.5, readSaturationCap())
    : { primary: rgbToHslChannels(rgb), foreground: accentForeground(rgb) }
  style.setProperty('--primary', primary)
  style.setProperty('--ring', primary)
  style.setProperty('--primary-foreground', foreground)
}
