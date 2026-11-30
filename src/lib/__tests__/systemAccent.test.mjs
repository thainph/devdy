// Unit tests for lib/systemAccent.ts (macOS accent color → tokens).
// Run: node --test src/lib/__tests__/systemAccent.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { accentForeground, fitAccent, parseRgb, rgbToHslChannels } from '../systemAccent.ts'
import { contrastRatio, parseHsl } from '../themeContrast.ts'

test('parses rgb() and rgba()', () => {
  assert.deepEqual(parseRgb('rgb(0, 122, 255)'), [0, 122, 255])
  assert.deepEqual(parseRgb('rgba(255, 149, 0, 1)'), [255, 149, 0])
  assert.deepEqual(parseRgb('rgb(0 122 255)'), [0, 122, 255])
  assert.equal(parseRgb('AccentColor'), null)
})

test('converts to bare HSL channels', () => {
  assert.equal(rgbToHslChannels([0, 122, 255]), '211 100% 50%') // macOS blue
  assert.equal(rgbToHslChannels([255, 255, 255]), '0 0% 100%')
  assert.equal(rgbToHslChannels([128, 128, 128]), '0 0% 50%')
})

test('white text on dark accents, dark text on light ones', () => {
  assert.equal(accentForeground([0, 100, 210]), '0 0% 100%')
  assert.equal(accentForeground([255, 204, 0]), '0 0% 10%') // macOS yellow
})

// macOS accents (System Settings → Appearance) over light and dark surfaces.
const ACCENTS = {
  blue: [0, 122, 255],
  purple: [165, 80, 167],
  pink: [247, 79, 158],
  red: [255, 82, 89],
  orange: [247, 130, 27],
  yellow: [255, 199, 0],
  green: [98, 186, 70],
  graphite: [140, 140, 140],
}
const SURFACES = {
  'macos light': ['0 0% 95%', '0 0% 100%'],
  'macos dark': ['0 0% 12%', '0 0% 16%'],
  'tahoe light': ['40 12% 94.5%', '40 25% 97.5%'],
  'tahoe dark': ['230 8% 12%', '228 7% 18.5%'],
}

for (const [mode, hsl] of Object.entries(SURFACES)) {
  const surfaces = hsl.map(parseHsl)
  for (const [name, rgb] of Object.entries(ACCENTS)) {
    test(`fitAccent: ${name} on ${mode} reaches AA both ways`, () => {
      const { primary, foreground } = fitAccent(rgb, surfaces)
      const p = parseHsl(primary)
      for (const bg of surfaces) assert.ok(contrastRatio(p, bg) >= 4.5, `${primary} on surface`)
      assert.ok(contrastRatio(parseHsl(foreground), p) >= 4.5, `${foreground} on ${primary}`)
      // Hue is kept.
      assert.equal(primary.split(' ')[0], rgbToHslChannels(rgb).split(' ')[0])
    })
  }
}

test('fitAccent caps saturation and still reaches AA', () => {
  const surfaces = SURFACES['tahoe light'].map(parseHsl)
  for (const [name, rgb] of Object.entries(ACCENTS)) {
    const { primary, foreground } = fitAccent(rgb, surfaces, 4.5, 70)
    assert.ok(parseFloat(primary.split(' ')[1]) <= 70, `${name} ${primary}`)
    const p = parseHsl(primary)
    for (const bg of surfaces) assert.ok(contrastRatio(p, bg) >= 4.5, `${name} ${primary} on surface`)
    assert.ok(contrastRatio(parseHsl(foreground), p) >= 4.5, `${name} ${foreground} on ${primary}`)
  }
})

test('fitAccent leaves an accent that already passes untouched', () => {
  const dark = [0, 88, 208] // 214 100% 41%
  assert.deepEqual(fitAccent(dark, [parseHsl('0 0% 100%')]), {
    primary: rgbToHslChannels(dark),
    foreground: '0 0% 100%',
  })
})

test('fitAccent lightens on dark surfaces and darkens on light ones', () => {
  const l = (s) => parseFloat(s.split(' ')[2])
  const base = l(rgbToHslChannels(ACCENTS.blue))
  assert.ok(l(fitAccent(ACCENTS.blue, [parseHsl('0 0% 12%')]).primary) > base)
  assert.ok(l(fitAccent(ACCENTS.yellow, [parseHsl('0 0% 95%')]).primary) < l(rgbToHslChannels(ACCENTS.yellow)))
})
