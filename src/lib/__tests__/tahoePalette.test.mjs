// Tahoe palette engine (lib/tahoePalette.ts): every tone × mode × softness ×
// Increase contrast keeps WCAG AA on the page, cards and the composited glass,
// with the tone's own accent and every macOS accent systemAccent.ts may fit;
// softness 0 reproduces the reference palettes; tahoe.css's fallback blocks
// are the neutral / softness-0 output.
// Run: node --test src/lib/__tests__/tahoePalette.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { tahoeBackgroundHex, tahoeTokens } from '../tahoePalette.ts'
import { SOFTNESS_STEPS, TAHOE_TONES } from '../appearanceContract.ts'
import {
  MAC_ACCENTS,
  TAHOE_GLASS,
  TAHOE_WALLPAPER,
  parseCssColor,
  parseSkinVars,
  tahoeGlassLayers,
  wallpaperTints,
} from '../glassContrast.ts'
import { CONTRAST_PAIRS, contrastRatio, parseHsl, parseThemeBlocks, resolveTheme } from '../themeContrast.ts'
import { fitAccent } from '../systemAccent.ts'

const COMBOS = []
for (const tone of TAHOE_TONES)
  for (const dark of [false, true])
    for (const softness of SOFTNESS_STEPS)
      for (const highContrast of [false, true]) COMBOS.push({ tone, dark, softness, highContrast })
const label = (a) => `${a.tone} ${a.dark ? 'dark' : 'light'} s${a.softness}${a.highContrast ? ' hc' : ''}`

/** tahoeTokens → bare names as the page resolves them (tahoe.css maps --tahoe-primary → --primary …). */
function resolved(a) {
  const t = {}
  for (const [k, v] of Object.entries(tahoeTokens(a))) t[k.slice(2)] = v
  t.primary = t['tahoe-primary']
  t.ring = t['tahoe-ring']
  t['primary-foreground'] = t['tahoe-primary-foreground']
  return t
}

/** The tone's own accent plus every macOS accent as systemAccent.ts fits it on these surfaces. */
function withAccents(t) {
  const surfaces = [parseHsl(t.background), parseHsl(t.card)]
  const cap = parseFloat(t['system-accent-saturation'])
  return [['theme', t]].concat(
    Object.entries(MAC_ACCENTS).map(([name, rgb]) => {
      const { primary, foreground } = fitAccent(rgb, surfaces, 4.5, cap)
      return [name, { ...t, primary, ring: primary, 'primary-foreground': foreground }]
    }),
  )
}

const hexRgb = (hex) => {
  const n = Number.parseInt(hex.slice(1), 16)
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255]
}
const ratio = (fg, bg) => contrastRatio(typeof fg === 'string' ? parseHsl(fg) : fg, bg)

test('covers all 3 tones × 2 modes × 5 softness steps × contrast', () => {
  assert.equal(COMBOS.length, 60)
})

test('every combination defines the tokens Tahoe reads', () => {
  const need = [
    'background', 'foreground', 'card', 'card-foreground', 'popover', 'popover-foreground',
    'tahoe-primary', 'tahoe-primary-foreground', 'tahoe-ring', 'secondary', 'secondary-foreground',
    'muted', 'muted-foreground', 'subtle-foreground', 'accent', 'accent-foreground',
    'destructive', 'destructive-foreground', 'border', 'input', 'input-border', 'sidebar',
    'success', 'success-foreground', 'warning', 'warning-foreground', 'info', 'info-foreground',
    'aurora-1', 'aurora-2', 'system-accent-saturation',
    'tahoe-wall-primary', 'tahoe-wall-aurora-1', 'tahoe-wall-aurora-2',
    'tahoe-pane-alpha', 'tahoe-surface-alpha', 'tahoe-menu-alpha', 'tahoe-sheet-alpha', 'tahoe-read-alpha',
    'tahoe-clear', 'tahoe-clear-hover', 'tahoe-row-card',
    'tahoe-hairline', 'tahoe-specular', 'tahoe-rim', 'tahoe-shadow', 'tahoe-shadow-lg',
  ]
  for (const a of COMBOS) {
    const t = tahoeTokens(a)
    for (const k of need) assert.ok(t[`--${k}`], `${label(a)} --${k}`)
    // systemAccent.ts owns these inline vars; setting them here would fight it.
    for (const k of ['--primary', '--ring', '--primary-foreground']) assert.equal(t[k], undefined, `${label(a)} ${k}`)
    // accessibility.css replaces these under Reduce transparency; inline values would beat it.
    for (const k of Object.keys(TAHOE_GLASS)) assert.equal(t[`--tahoe-${k}`], undefined, `${label(a)} --tahoe-${k}`)
    assert.equal(t['--tahoe-blur'], undefined)
  }
})

test('AA: token pairs (text 4.5, outlines and ring 3) for every combination and accent', () => {
  const failures = []
  for (const a of COMBOS) {
    for (const [accent, t] of withAccents(resolved(a))) {
      for (const [fg, bg, min] of CONTRAST_PAIRS) {
        const r = ratio(t[fg], parseHsl(t[bg]))
        if (r < min) failures.push(`${label(a)} ${accent} ${fg}/${bg} ${r.toFixed(2)} < ${min}`)
      }
    }
  }
  assert.deepEqual(failures, [], failures.join('\n'))
})

test('AA: text and status colours on the reading glass over the most tinted wallpaper', () => {
  const failures = []
  const TEXT = ['foreground', 'muted-foreground', 'subtle-foreground', 'primary', 'success', 'warning', 'destructive', 'info']
  for (const a of COMBOS) {
    for (const [accent, t] of withAccents(resolved(a))) {
      const layers = tahoeGlassLayers(t)
      for (const [name, rgb] of Object.entries(layers)) {
        if (!name.startsWith('read')) continue
        for (const tok of TEXT) {
          const r = ratio(t[tok], rgb)
          if (r < 4.5) failures.push(`${label(a)} ${accent} ${tok} on ${name} ${r.toFixed(2)}`)
        }
      }
    }
  }
  assert.deepEqual(failures, [], failures.join('\n'))
})

test('AA: body text on every glass layer (panes, clear, menus, sheets), and foreground on the bare wallpaper', () => {
  const failures = []
  for (const a of COMBOS) {
    for (const [accent, t] of withAccents(resolved(a))) {
      for (const [name, rgb] of Object.entries(tahoeGlassLayers(t))) {
        const toks = name.startsWith('wallpaper') ? ['foreground'] : ['foreground', 'muted-foreground', 'subtle-foreground']
        for (const tok of toks) {
          const r = ratio(t[tok], rgb)
          if (r < 4.5) failures.push(`${label(a)} ${accent} ${tok} on ${name} ${r.toFixed(2)}`)
        }
      }
    }
  }
  assert.deepEqual(failures, [], failures.join('\n'))
})

test('Increase contrast: AAA text, strong outlines, opaque reading surfaces', () => {
  for (const a of COMBOS.filter((x) => x.highContrast)) {
    const t = resolved(a)
    const page = [parseHsl(t.background), parseHsl(t.card)]
    for (const tok of ['foreground', 'muted-foreground', 'subtle-foreground', 'primary', 'success', 'warning', 'destructive', 'info']) {
      for (const bg of page) assert.ok(ratio(t[tok], bg) >= 7, `${label(a)} ${tok} ${ratio(t[tok], bg)}`)
    }
    for (const bg of page) assert.ok(ratio(t['input-border'], bg) >= 4.5, `${label(a)} input-border`)
    for (const name of ['surface', 'menu', 'sheet', 'read']) {
      assert.equal(parseCssColor(TAHOE_GLASS[name], t)[3], 1, `${label(a)} ${name}`)
    }
    const fg = ratio(t.foreground, parseHsl(t.background))
    assert.ok(fg >= 15, `${label(a)} foreground near max: ${fg}`)
  }
})

test('reading surfaces stay near-opaque everywhere', () => {
  for (const a of COMBOS) {
    const t = resolved(a)
    for (const name of ['read', 'sheet']) assert.ok(parseCssColor(TAHOE_GLASS[name], t)[3] >= 0.95, `${label(a)} ${name}`)
  }
})

// --- Softness is a visible, ordered dial --------------------------------------

const L = (triplet) => parseFloat(triplet.split(' ')[2])
const S = (triplet) => parseFloat(triplet.split(' ')[1])

for (const tone of TAHOE_TONES) {
  for (const dark of [false, true]) {
    test(`softness orders ${tone} ${dark ? 'dark' : 'light'}: page, text, colour`, () => {
      const steps = SOFTNESS_STEPS.map((softness) => resolved({ tone, dark, softness, highContrast: false }))
      for (let i = 1; i < steps.length; i++) {
        const [crisp, soft] = [steps[i - 1], steps[i]]
        const step = `${SOFTNESS_STEPS[i - 1]}→${SOFTNESS_STEPS[i]}`
        // Text contrast against the page drops as softness rises.
        const cr = (t) => ratio(t.foreground, parseHsl(t.background))
        assert.ok(cr(crisp) > cr(soft), `${step} foreground contrast ${cr(crisp)} → ${cr(soft)}`)
        // Light: the page dims (less glare); dark: it lifts.
        if (dark) assert.ok(L(soft.background) > L(crisp.background), `${step} background`)
        else assert.ok(L(soft.background) < L(crisp.background), `${step} background`)
        assert.ok(S(soft['aurora-1']) < S(crisp['aurora-1']), `${step} aurora saturation`)
        assert.ok(S(soft.destructive) <= S(crisp.destructive), `${step} accent saturation`)
        assert.notEqual(tahoeBackgroundHex({ tone, dark, softness: SOFTNESS_STEPS[i], highContrast: false }),
          tahoeBackgroundHex({ tone, dark, softness: SOFTNESS_STEPS[i - 1], highContrast: false }), step)
      }
      // The two ends are visibly apart, but stay the same family.
      const [a, b] = [steps[0], steps[4]]
      const bgGap = Math.abs(L(a.background) - L(b.background))
      assert.ok(bgGap >= 2 && bgGap <= 6, `background gap ${bgGap}`)
      const fgGap = Math.abs(L(a.foreground) - L(b.foreground))
      assert.ok(fgGap >= 4 && fgGap <= 14, `foreground gap ${fgGap}`)
    })
  }
}

test('dark: layers separate from the page, text does not glare', () => {
  for (const a of COMBOS.filter((x) => x.dark && !x.highContrast)) {
    const t = resolved(a)
    const cr = (x, y) => ratio(t[x], parseHsl(t[y]))
    assert.ok(cr('card', 'background') >= 1.2, `${label(a)} card/background ${cr('card', 'background')}`)
    assert.ok(cr('sidebar', 'background') >= 1.1, `${label(a)} sidebar/background`)
    const fg = cr('foreground', 'background')
    assert.ok(fg >= 9 && fg <= 15.5, `${label(a)} foreground/background ${fg}`)
  }
})

// --- References ----------------------------------------------------------------

const REFERENCE = {
  cool: {
    background: '#f4f6f8', card: '#ffffff', sidebar: '#eceff3', foreground: '#171a21',
    'muted-foreground': '#585e69', 'subtle-foreground': '#5d636e', 'tahoe-primary': '#006adb',
    success: '#147433', warning: '#a85400', destructive: '#cf1d1d', info: '#0074a8',
    border: '#d9dde3', 'input-border': '#8a909a', muted: '#e8ebef', secondary: '#e8ebef', accent: '#e8ebef',
    'aurora-1': '#ad9fd1', 'aurora-2': '#93c9d6',
    _: { 'tahoe-wall-primary': '22%', 'tahoe-pane-alpha': '0.6', 'tahoe-read-alpha': '0.97' },
  },
  neutral: {
    background: '#f7f7f5', card: '#fdfdfc', sidebar: '#f0f0ee', foreground: '#232428',
    'muted-foreground': '#55575e', 'subtle-foreground': '#5b5d64', 'tahoe-primary': '#0b65c6',
    success: '#18723a', warning: '#9c5200', destructive: '#c42323', info: '#006f9e',
    border: '#dcdcd8', 'input-border': '#8b8c88', muted: '#ececea',
    'aurora-1': '#ada2cc', 'aurora-2': '#98c6d0',
    _: { 'tahoe-wall-primary': '20%', 'tahoe-pane-alpha': '0.66', 'tahoe-read-alpha': '0.97' },
  },
}

for (const [tone, ref] of Object.entries(REFERENCE)) {
  test(`softness 0 light reproduces the ${tone} reference (±1 per channel)`, () => {
    const t = tahoeTokens({ tone, dark: false, softness: 0, highContrast: false })
    for (const [k, hex] of Object.entries(ref)) {
      if (k === '_') continue
      const got = parseHsl(t[`--${k}`])
      const want = hexRgb(hex)
      assert.ok(got.every((c, i) => Math.abs(c - want[i]) <= 1), `${k}: ${got} ≠ ${want} (${hex})`)
    }
    for (const [k, v] of Object.entries(ref._)) assert.equal(t[`--${k}`], v, k)
  })
}

// Paper light and neutral dark are the pre-tone Tahoe palettes (git: e12287d4 tahoe.css).
const PREVIOUS = {
  light: {
    background: '40 12% 94.5%', foreground: '230 6% 18%', card: '40 25% 97.5%', 'tahoe-primary': '211 70% 40%',
    'muted-foreground': '230 5% 37%', 'subtle-foreground': '230 5% 38%', sidebar: '40 10% 91.5%',
    border: '40 8% 83%', 'input-border': '40 6% 51%', success: '140 48% 25%', warning: '30 80% 30%',
    destructive: '0 60% 43%', info: '200 70% 30%', 'tahoe-wall-primary': '16%',
  },
  dark: {
    background: '230 8% 12%', foreground: '40 18% 84%', card: '228 7% 18.5%', 'tahoe-primary': '211 70% 66%',
    'muted-foreground': '40 6% 73%', 'subtle-foreground': '40 5% 67%', sidebar: '230 7% 16%',
    border: '228 6% 28%', 'input-border': '228 5% 49%', success: '140 35% 56%', warning: '38 70% 60%',
    destructive: '0 62% 67%', info: '200 55% 64%',
  },
}
test('softness 0 keeps the previous Tahoe palettes (paper light, neutral dark)', () => {
  const pick = { light: { tone: 'paper', dark: false }, dark: { tone: 'neutral', dark: true } }
  for (const [mode, want] of Object.entries(PREVIOUS)) {
    const t = tahoeTokens({ ...pick[mode], softness: 0, highContrast: false })
    for (const [k, v] of Object.entries(want)) assert.equal(t[`--${k}`], v, `${mode} --${k}`)
  }
})

test('paper dark is warm umber with an amber accent', () => {
  const t = resolved({ tone: 'paper', dark: true, softness: 0, highContrast: false })
  const hue = (x) => parseFloat(x.split(' ')[0])
  assert.ok(hue(t.background) >= 20 && hue(t.background) <= 40)
  assert.ok(hue(t.primary) >= 25 && hue(t.primary) <= 45)
  const cool = resolved({ tone: 'cool', dark: true, softness: 0, highContrast: false })
  assert.ok(hue(cool.background) >= 200 && hue(cool.background) <= 240, 'cool dark is blue-grey')
})

test('tahoeBackgroundHex is the opaque --background', () => {
  for (const a of COMBOS) {
    const hex = tahoeBackgroundHex(a)
    assert.match(hex, /^#[0-9a-f]{6}$/)
    assert.deepEqual(hexRgb(hex), parseHsl(tahoeTokens(a)['--background']), label(a))
  }
  assert.equal(tahoeBackgroundHex({ tone: 'cool', dark: false, softness: 0, highContrast: false }), '#f4f6f8')
})

// --- tahoe.css: fallback blocks + a recipe that only reads variables -----------

const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), '../../assets/themes/tahoe.css'), 'utf8')
const bare = css.replace(/\/\*[\s\S]*?\*\//g, '')
// The unlayered skin rules (after the @layer base token blocks).
const skinCss = bare.slice(bare.indexOf("[data-theme='tahoe'] {"))

test('tahoe.css token blocks are the neutral / softness-0 output (pre-JS paint)', () => {
  const blocks = parseThemeBlocks(css).themes.tahoe
  for (const mode of ['light', 'dark']) {
    const t = tahoeTokens({ tone: 'neutral', dark: mode === 'dark', softness: 0, highContrast: false })
    for (const [k, v] of Object.entries(t)) {
      assert.equal(blocks[mode][k.slice(2)], v, `${mode} ${k}`)
    }
    // --primary & co. read the --tahoe-* vars, so the macOS accent can override them inline.
    assert.equal(blocks[mode].primary, 'var(--tahoe-primary)')
    assert.equal(blocks[mode].ring, 'var(--tahoe-ring)')
    assert.equal(blocks[mode]['primary-foreground'], 'var(--tahoe-primary-foreground)')
  }
})

test('tahoe.css glass and wallpaper read the runtime variables', () => {
  const skin = parseSkinVars(skinCss, 'tahoe')
  for (const [name, recipe] of Object.entries(TAHOE_GLASS)) assert.equal(skin.light[`tahoe-${name}`], recipe, name)
  const at = bare.indexOf("[data-theme='tahoe'] .app-shell {")
  assert.ok(at >= 0)
  const stops = wallpaperTints(bare.slice(at, bare.indexOf('}', at)))
  assert.deepEqual(stops, TAHOE_WALLPAPER.map(([tok, v]) => [tok, `var(--${v})`]))
  assert.ok(!bare.includes("[data-theme='tahoe'].dark .app-shell"), 'one wallpaper rule for both modes')
  // Every glass/material value is a var or the --tahoe-* recipe: no colour literals left in the variables.
  for (const [k, v] of Object.entries(skin.dark)) {
    if (!k.startsWith('tahoe-') || k.startsWith('tahoe-blur')) continue
    assert.ok(!/#[0-9a-f]{3,6}\b|rgba?\(|hsl\(\d/i.test(v), `--${k}: ${v}`)
  }
  assert.match(bare, /\.rt-row \{\s*--card: var\(--tahoe-row-card\);/)
})

test('glass helpers: var() substitution and composited layers', () => {
  const t = { card: '0 0% 100%', a: '0.5', alias: 'var(--a)' }
  assert.deepEqual(parseCssColor('hsl(var(--card) / var(--alias))', t), [255, 255, 255, 0.5])
  assert.deepEqual(parseCssColor('hsl(0 0% 100% / 0.62)', t), [255, 255, 255, 0.62])
  assert.deepEqual(parseCssColor('hsl(var(--card))', { card: '0 0% 0% / 0.5' }), [0, 0, 0, 0.5])
  assert.deepEqual(parseCssColor('rgba(1, 2, 3, 0.4)', t), [1, 2, 3, 0.4])
  assert.throws(() => parseCssColor('hsl(var(--nope))', t))
  const layers = tahoeGlassLayers(resolved({ tone: 'neutral', dark: false, softness: 0, highContrast: false }))
  assert.equal(Object.keys(layers).filter((n) => n.startsWith('read')).length, 8)
})

test('resolveTheme follows var() into the tahoe fallback values', () => {
  const blocks = parseThemeBlocks(css)
  const t = resolveTheme(blocks, 'tahoe', 'light')
  assert.equal(t.primary, t['tahoe-primary'])
})
