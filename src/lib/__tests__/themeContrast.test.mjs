// Unit tests for lib/themeContrast.ts + a WCAG contrast sweep over every color
// theme in src/assets/base.css and src/assets/themes/*.css.
// Run: node --test src/lib/__tests__/themeContrast.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync, readdirSync, existsSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  AURORA_TOKENS,
  CONTRAST_PAIRS,
  REQUIRED_TOKENS,
  checkTheme,
  contrastRatio,
  mergeThemeBlocks,
  missingTokens,
  parseHsl,
  parseThemeBlocks,
  relativeLuminance,
  resolveTheme,
} from '../themeContrast.ts'
import { parseSkinVars } from '../glassContrast.ts'

const close = (a, b, eps = 0.01) => assert.ok(Math.abs(a - b) < eps, `${a} ≉ ${b}`)

test('parseHsl converts bare triplets', () => {
  assert.deepEqual(parseHsl('0 0% 100%'), [255, 255, 255])
  assert.deepEqual(parseHsl('0 0% 0%'), [0, 0, 0])
  assert.deepEqual(parseHsl('0 100% 50%'), [255, 0, 0])
  assert.deepEqual(parseHsl('120 100% 50%'), [0, 255, 0])
  assert.deepEqual(parseHsl('240 100% 50%'), [0, 0, 255])
  assert.deepEqual(parseHsl('243 76% 59%'), [79, 71, 230]) // ≈ indigo-600 #4f46e5
  assert.deepEqual(parseHsl(' 0 0% 50% / 0.4 '), [128, 128, 128])
  assert.throws(() => parseHsl('#fff'))
})

test('luminance and contrast ratio match WCAG reference values', () => {
  close(relativeLuminance([255, 255, 255]), 1)
  close(relativeLuminance([0, 0, 0]), 0)
  close(contrastRatio([255, 255, 255], [0, 0, 0]), 21)
  close(contrastRatio([0, 0, 0], [255, 255, 255]), 21)
  close(contrastRatio([255, 0, 0], [255, 255, 255]), 4.0)
  close(contrastRatio([0, 0, 255], [255, 255, 255]), 8.59)
  close(contrastRatio([118, 118, 118], [255, 255, 255]), 4.54) // #767676, the AA grey
  close(contrastRatio([119, 119, 119], [119, 119, 119]), 1)
})

test('parseThemeBlocks picks only theme selectors and tolerates comments', () => {
  const css = `
    /* :root { --background: 0 0% 0%; } */
    @layer base {
      :root { --background: 0 0% 100%; --success: 161 94% 30%; /* emerald */ --radius: 1rem; }
      .dark { --background: 0 0% 0%; }
      [data-theme='x']:not(.dark) { --background: 10 10% 90%; }
      [data-theme="x"].dark { --background: 10 10% 10%; }
      .dark .card { --background: 1 1% 1%; }
      body::before { color: red; }
    }`
  const b = parseThemeBlocks(css)
  assert.deepEqual(b.root, { background: '0 0% 100%', success: '161 94% 30%', radius: '1rem' })
  assert.deepEqual(b.dark, { background: '0 0% 0%' })
  assert.deepEqual(b.themes, {
    x: { light: { background: '10 10% 90%' }, dark: { background: '10 10% 10%' } },
  })
  assert.deepEqual(resolveTheme(b, 'x', 'dark'), {
    background: '10 10% 10%',
    success: '161 94% 30%',
    radius: '1rem',
  })
  assert.equal(resolveTheme(b, 'default', 'light').background, '0 0% 100%')
})

test('checkTheme reports failing and missing pairs', () => {
  const f = checkTheme({ foreground: '0 0% 60%', background: '0 0% 100%' })
  const fg = f.find((x) => x.pair === 'foreground/background')
  assert.ok(fg && fg.ratio < 4.5 && fg.min === 4.5)
  assert.ok(f.some((x) => x.pair === 'info-foreground/info' && x.ratio === 0))
})

test('pairs cover status text, subtle text, control outlines and the focus ring', () => {
  const has = (fg, bg, min) => CONTRAST_PAIRS.some(([a, b, m]) => a === fg && b === bg && m >= min)
  for (const t of ['primary', 'destructive', 'success', 'warning', 'info']) {
    assert.ok(has(t, 'background', 4.5), `${t}/background`)
  }
  for (const bg of ['background', 'card', 'muted']) assert.ok(has('subtle-foreground', bg, 4.5), bg)
  assert.ok(has('input-border', 'background', 3))
  assert.ok(has('ring', 'background', 3))
})

// --- Sweep over the real theme files -------------------------------------------

const assets = join(dirname(fileURLToPath(import.meta.url)), '../../assets')
const mainBlocks = parseThemeBlocks(readFileSync(join(assets, 'base.css'), 'utf8'))
const themesDir = join(assets, 'themes')
const themeFiles = existsSync(themesDir)
  ? readdirSync(themesDir)
      .filter((f) => f.endsWith('.css'))
      .sort()
      .map((f) => ({ file: f, blocks: parseThemeBlocks(readFileSync(join(themesDir, f), 'utf8')) }))
  : []
const all = mergeThemeBlocks([mainBlocks, ...themeFiles.map((t) => t.blocks)])
const themeIds = ['default', ...Object.keys(all.themes)]

test('base blocks and the shipped themes are discovered', () => {
  assert.ok(Object.keys(mainBlocks.root).length > 0)
  assert.ok(Object.keys(mainBlocks.dark).length > 0)
  assert.deepEqual(Object.keys(mainBlocks.themes), [], 'named palettes live in themes/*.css')
  assert.deepEqual(themeIds.slice().sort(), ['default', 'tahoe'])
})

test('base :root / .dark define every token the pairs need', () => {
  for (const mode of ['light', 'dark']) {
    const base = resolveTheme(all, 'default', mode)
    const need = REQUIRED_TOKENS.concat('success', 'success-foreground', 'warning')
      .concat('warning-foreground', 'info', 'info-foreground')
    assert.deepEqual(missingTokens(base, need), [], `base ${mode}`)
  }
})

for (const [id, t] of Object.entries(mainBlocks.themes)) {
  test(`base.css theme ${id} defines the required tokens`, () => {
    for (const mode of ['light', 'dark']) {
      assert.deepEqual(missingTokens(t[mode], REQUIRED_TOKENS), [], `${id} ${mode}`)
    }
  })
}

for (const { file, blocks } of themeFiles) {
  test(`themes/${file} defines the required tokens`, () => {
    const ids = Object.keys(blocks.themes)
    assert.ok(ids.length > 0, `${file} has no [data-theme] blocks`)
    for (const id of ids) {
      for (const mode of ['light', 'dark']) {
        const missing = missingTokens(blocks.themes[id][mode], REQUIRED_TOKENS.concat(AURORA_TOKENS))
        assert.deepEqual(missing, [], `${id} ${mode}`)
      }
    }
  })
}

for (const id of themeIds) {
  for (const mode of ['light', 'dark']) {
    test(`contrast: ${id} ${mode}`, () => {
      const failures = checkTheme(resolveTheme(all, id, mode))
      assert.deepEqual(
        failures,
        [],
        failures.map((f) => `${id} ${mode} ${f.pair} ${f.ratio} < ${f.min}`).join('\n'),
      )
    })
  }
}

// Dark layers must stay distinguishable (card / sidebar vs page) without the
// foreground glaring: soft off-white, 10:1 – ~15:1. High Contrast keeps pure
// white on black.
for (const id of themeIds) {
  test(`dark layer separation: ${id}`, () => {
    const t = resolveTheme(all, id, 'dark')
    const cr = (a, b) => contrastRatio(parseHsl(t[a]), parseHsl(t[b]))
    assert.ok(cr('card', 'background') >= 1.2, `card/background ${cr('card', 'background')}`)
    assert.ok(cr('popover', 'background') >= 1.2, `popover/background ${cr('popover', 'background')}`)
    assert.ok(cr('sidebar', 'background') >= 1.1, `sidebar/background ${cr('sidebar', 'background')}`)
    const fg = cr('foreground', 'background')
    assert.ok(fg >= 10, `foreground/background ${fg}`)
    if (id !== 'contrast') assert.ok(fg <= 15.2, `foreground/background ${fg}`)
  })
}

// --- Tahoe liquid glass --------------------------------------------------------
// The glass is composited and checked for every tone / softness / contrast and
// every macOS accent in tahoePalette.test.mjs; here only what is static CSS.

test('tahoe: blur stays light', () => {
  const css = readFileSync(join(themesDir, 'tahoe.css'), 'utf8').replace(/\/\*[\s\S]*?\*\//g, '')
  const v = parseSkinVars(css, 'tahoe').light
  for (const name of ['blur', 'blur-heavy']) {
    const px = Number(v[`tahoe-${name}`].match(/blur\(([\d.]+)px\)/)?.[1])
    assert.ok(px > 0 && px <= 24, `--tahoe-${name} ${px}px`)
  }
})

test('reduce transparency makes every Tahoe text surface opaque', () => {
  const css = readFileSync(join(assets, 'accessibility.css'), 'utf8')
  const at = css.indexOf("html[data-reduce-transparency='true'][data-theme='tahoe'] {")
  assert.ok(at >= 0)
  const body = css.slice(at, css.indexOf('}', at))
  for (const name of ['pane', 'surface', 'menu', 'sheet', 'read']) {
    assert.match(body, new RegExp(`--tahoe-${name}: hsl\\(var\\(--[\\w-]+\\)\\);`), `--tahoe-${name}`)
  }
  assert.match(body, /--tahoe-blur: none;/)
  assert.match(body, /--tahoe-blur-heavy: none;/)
})
