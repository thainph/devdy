// Unit tests for lib/themeCache.ts, plus a parity check that the blocking boot
// script inlined in index.html resolves the cache exactly like the module.
// Run: node --test src/lib/__tests__/themeCache.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import {
  FALLBACK_BG_DARK,
  FALLBACK_BG_LIGHT,
  THEME_CACHE_KEY,
  bootBackground,
  hslTokenToHex,
  hslTokenToRgba,
  normalizeColorTheme,
  parseThemeCache,
  resolveDark,
  resolveReduceTransparency,
} from '../themeCache.ts'
import { COLOR_THEMES } from '../colorThemes.ts'

test('parseThemeCache falls back to defaults on missing or broken input', () => {
  const def = { mode: 'system', colorTheme: '', reduceTransparency: 'system' }
  assert.deepEqual(parseThemeCache(null), def)
  assert.deepEqual(parseThemeCache(''), def)
  assert.deepEqual(parseThemeCache('{not json'), def)
  assert.deepEqual(parseThemeCache('42'), def)
  assert.deepEqual(parseThemeCache('{"mode":"sepia","colorTheme":"<x>","reduceTransparency":"maybe"}'), def)
})

test('parseThemeCache keeps valid fields and drops a malformed background', () => {
  assert.deepEqual(
    parseThemeCache('{"mode":"dark","colorTheme":"tahoe","reduceTransparency":"on","bg":"#101010","bgDark":true}'),
    { mode: 'dark', colorTheme: 'tahoe', reduceTransparency: 'on', bg: '#101010', bgDark: true },
  )
  assert.equal(parseThemeCache('{"bg":"red"}').bg, undefined)
  assert.equal(parseThemeCache('{"bg":"#abcdef"}').bgDark, false)
})

test('normalizeColorTheme maps default, retired and unknown palettes to no palette', () => {
  assert.equal(normalizeColorTheme('default'), '')
  assert.equal(normalizeColorTheme('tahoe'), 'tahoe')
  assert.equal(normalizeColorTheme('warmnight'), 'warmnight')
  for (const gone of ['macos', 'graphite', 'crt', 'midautumn', 'monokai', 'tokyonight', 'nord', 'nope']) {
    assert.equal(normalizeColorTheme(gone), '', gone)
  }
  assert.equal(normalizeColorTheme(undefined), '')
})

test('parseThemeCache drops a retired palette', () => {
  assert.equal(parseThemeCache('{"colorTheme":"macos"}').colorTheme, '')
})

test('resolveDark only follows the OS in system mode', () => {
  assert.equal(resolveDark('dark', false), true)
  assert.equal(resolveDark('light', true), false)
  assert.equal(resolveDark('system', true), true)
  assert.equal(resolveDark('system', false), false)
})

test('resolveReduceTransparency: explicit choice wins, system follows reduce or more contrast', () => {
  assert.equal(resolveReduceTransparency('on', false, false), true)
  assert.equal(resolveReduceTransparency('off', true, true), false)
  assert.equal(resolveReduceTransparency('system', false, false), false)
  assert.equal(resolveReduceTransparency('system', true, false), true)
  assert.equal(resolveReduceTransparency('system', false, true), true)
})

test('bootBackground uses the measured color only for the matching mode', () => {
  const cache = { mode: 'system', colorTheme: '', reduceTransparency: 'system', bg: '#111111', bgDark: true }
  assert.equal(bootBackground(cache, true), '#111111')
  assert.equal(bootBackground(cache, false), FALLBACK_BG_LIGHT)
  assert.equal(bootBackground({ ...cache, bg: undefined }, true), FALLBACK_BG_DARK)
})

test('hslTokenToHex / hslTokenToRgba convert theme tokens', () => {
  assert.equal(hslTokenToHex('0 0% 100%'), '#ffffff')
  assert.equal(hslTokenToHex('0 0% 0%'), '#000000')
  assert.equal(hslTokenToHex('0 100% 50%'), '#ff0000')
  assert.equal(hslTokenToHex(' 240 100% 50% / 0.5 '), '#0000ff')
  assert.equal(hslTokenToHex('228 10% 12%'), FALLBACK_BG_DARK)
  assert.equal(hslTokenToHex('45 14% 95%'), FALLBACK_BG_LIGHT)
  assert.equal(hslTokenToHex('nope'), null)
  assert.equal(hslTokenToRgba('120 100% 50%', 0.5), 'rgba(0,255,0,0.5)')
  assert.equal(hslTokenToRgba('', 1, 'x'), 'x')
})

// --- index.html boot script parity ------------------------------------------

const html = readFileSync(new URL('../../../index.html', import.meta.url), 'utf8')
const bootSrc = html.match(/<script id="theme-boot">([\s\S]*?)<\/script>/)?.[1]

function runBoot(stored, media) {
  const attrs = {}
  const classes = new Set()
  const style = {}
  const documentElement = {
    classList: { toggle: (c, on) => (on ? classes.add(c) : classes.delete(c)) },
    setAttribute: (k, v) => (attrs[k] = v),
    style,
  }
  runInNewContext(bootSrc, {
    document: { documentElement },
    localStorage: { getItem: (k) => (k === THEME_CACHE_KEY ? stored : null) },
    window: { matchMedia: (q) => ({ matches: !!media[q] }) },
    JSON,
  })
  return { dark: classes.has('dark'), theme: attrs['data-theme'] ?? '', reduce: attrs['data-reduce-transparency'], bg: style.backgroundColor, scheme: style.colorScheme }
}

test('index.html boot script matches themeCache resolution', () => {
  assert.ok(bootSrc, 'theme-boot script present in index.html')
  const stores = [
    null,
    '{broken',
    JSON.stringify({ mode: 'light', colorTheme: 'default', reduceTransparency: 'off' }),
    JSON.stringify({ mode: 'dark', colorTheme: 'tahoe', reduceTransparency: 'on', bg: '#1a1b26', bgDark: true }),
    JSON.stringify({ mode: 'system', colorTheme: 'nord', reduceTransparency: 'system', bg: '#fafafa', bgDark: false }),
    ...COLOR_THEMES.map((colorTheme) => JSON.stringify({ mode: 'light', colorTheme, reduceTransparency: 'off' })),
  ]
  for (const stored of stores) {
    for (const sysDark of [false, true]) {
      for (const osReduce of [false, true]) {
        for (const osContrast of [false, true]) {
          const media = {
            '(prefers-color-scheme: dark)': sysDark,
            '(prefers-reduced-transparency: reduce)': osReduce,
            '(prefers-contrast: more)': osContrast,
          }
          const got = runBoot(stored, media)
          const c = parseThemeCache(stored)
          const dark = resolveDark(c.mode, sysDark)
          assert.deepEqual(got, {
            dark,
            theme: c.colorTheme,
            reduce: String(resolveReduceTransparency(c.reduceTransparency, osReduce, osContrast)),
            bg: bootBackground(c, sysDark),
            scheme: dark ? 'dark' : 'light',
          }, `stored=${stored} media=${JSON.stringify(media)}`)
        }
      }
    }
  }
})
