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
  activeBootSlot,
  bootBackground,
  hslTokenToHex,
  hslTokenToRgba,
  normalizeColorTheme,
  parseThemeCache,
  resolveDark,
  resolveReduceTransparency,
} from '../themeCache.ts'

// ---- module unit tests -------------------------------------------------------

test('parseThemeCache falls back to defaults on missing or broken input', () => {
  const def = { mode: 'system', tone: 'neutral', softness: 0, highContrast: false, reduceTransparency: 'system' }
  assert.deepEqual(parseThemeCache(null), def)
  assert.deepEqual(parseThemeCache(''), def)
  assert.deepEqual(parseThemeCache('{not json'), def)
  assert.deepEqual(parseThemeCache('42'), def)
  assert.deepEqual(parseThemeCache('{"mode":"sepia","tone":"???","softness":99,"reduceTransparency":"maybe"}'), def)
})

test('parseThemeCache keeps valid fields', () => {
  const result = parseThemeCache('{"mode":"dark","tone":"cool","softness":-1,"highContrast":true,"reduceTransparency":"on","bg":"#101010","bgDark":true}')
  assert.deepEqual(result, { mode: 'dark', tone: 'cool', softness: -1, highContrast: true, reduceTransparency: 'on', bg: '#101010', bgDark: true })
})

test('parseThemeCache drops a malformed background', () => {
  assert.equal(parseThemeCache('{"bg":"red"}').bg, undefined)
  assert.equal(parseThemeCache('{"bg":"#abcdef"}').bgDark, false)
})

test('parseThemeCache handles schedule mode and slot data', () => {
  const json = JSON.stringify({
    mode: 'schedule',
    tone: 'paper',
    softness: 1,
    highContrast: false,
    reduceTransparency: 'system',
    slots: [
      { start: '07:00', dark: false, bgHex: '#f0f0ee' },
      { start: '20:00', dark: true, bgHex: '#1a1a22' },
    ],
  })
  const c = parseThemeCache(json)
  assert.equal(c.mode, 'schedule')
  assert.equal(c.slots?.length, 2)
  assert.equal(c.slots?.[0].start, '07:00')
  assert.equal(c.slots?.[1].dark, true)
})

test('parseThemeCache drops slots with invalid start times', () => {
  const json = JSON.stringify({ mode: 'schedule', slots: [{ start: 'bad', dark: false, bgHex: '#f0f0f0' }] })
  const c = parseThemeCache(json)
  assert.equal(c.slots, undefined)
})

test('normalizeColorTheme always returns tahoe', () => {
  for (const v of ['tahoe', 'default', 'contrast', 'warmnight', 'macos', 'nord', '', undefined]) {
    assert.equal(normalizeColorTheme(v), 'tahoe')
  }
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

test('activeBootSlot wraps past midnight, correct slot by minutes', () => {
  const slots = [
    { start: '07:00', dark: false, bgHex: '#f0f0ee' },
    { start: '12:00', dark: false, bgHex: '#f4f4f0' },
    { start: '20:00', dark: true, bgHex: '#1a1a22' },
  ]
  // Before 07:00 → last night's slot
  assert.equal(activeBootSlot(slots, fakeDate(0, 30)).start, '20:00')
  assert.equal(activeBootSlot(slots, fakeDate(6, 59)).start, '20:00')
  assert.equal(activeBootSlot(slots, fakeDate(7, 0)).start, '07:00')
  // 09:00 → after 07:00, before 12:00
  assert.equal(activeBootSlot(slots, fakeDate(9, 0)).start, '07:00')
  // 12:00 exactly
  assert.equal(activeBootSlot(slots, fakeDate(12, 0)).start, '12:00')
  // 23:59 → last slot (20:00)
  assert.equal(activeBootSlot(slots, fakeDate(23, 59)).start, '20:00')
  // Unsorted
  const shuffled = [slots[1], slots[2], slots[0]]
  assert.equal(activeBootSlot(shuffled, fakeDate(0, 30)).start, '20:00')
  assert.equal(activeBootSlot(shuffled, fakeDate(9, 0)).start, '07:00')
})

test('bootBackground uses slot bgHex in schedule mode', () => {
  const slots = [
    { start: '07:00', dark: false, bgHex: '#f0f0ee' },
    { start: '20:00', dark: true, bgHex: '#1a1a22' },
  ]
  const cache = { mode: 'schedule', tone: 'neutral', softness: 0, highContrast: false, reduceTransparency: 'system', slots }
  assert.equal(bootBackground(cache, false, fakeDate(10, 0)), '#f0f0ee')
  assert.equal(bootBackground(cache, true, fakeDate(21, 0)), '#1a1a22')
})

test('bootBackground (non-schedule) uses the measured color only for the matching mode', () => {
  const cache = { mode: 'system', tone: 'neutral', softness: 0, highContrast: false, reduceTransparency: 'system', bg: '#111111', bgDark: true }
  assert.equal(bootBackground(cache, true), '#111111')
  assert.equal(bootBackground(cache, false), FALLBACK_BG_LIGHT)
  assert.equal(bootBackground({ ...cache, bg: undefined }, true), FALLBACK_BG_DARK)
})

test('hslTokenToHex / hslTokenToRgba convert theme tokens', () => {
  assert.equal(hslTokenToHex('0 0% 100%'), '#ffffff')
  assert.equal(hslTokenToHex('0 0% 0%'), '#000000')
  assert.equal(hslTokenToHex('0 100% 50%'), '#ff0000')
  assert.equal(hslTokenToHex(' 240 100% 50% / 0.5 '), '#0000ff')
  assert.equal(hslTokenToHex('nope'), null)
  assert.equal(hslTokenToRgba('120 100% 50%', 0.5), 'rgba(0,255,0,0.5)')
  assert.equal(hslTokenToRgba('', 1, 'x'), 'x')
})

function fakeDate(h, m) {
  const d = new Date(2024, 0, 1, h, m, 0)
  return d
}

// ---- index.html boot script parity ------------------------------------------

const html = readFileSync(new URL('../../../index.html', import.meta.url), 'utf8')
const bootSrc = html.match(/<script id="theme-boot">([\s\S]*?)<\/script>/)?.[1]

function runBoot(stored, media, nowHour = 12, nowMin = 0) {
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
    Date: class FakeDate {
      constructor() {
        this.getHours = () => nowHour
        this.getMinutes = () => nowMin
      }
    },
    parseInt,
    String,
    Array,
  })
  return {
    dark: classes.has('dark'),
    theme: attrs['data-theme'] ?? '',
    tone: attrs['data-tone'] ?? '',
    softness: attrs['data-softness'] ?? '',
    highContrast: attrs['data-high-contrast'] ?? '',
    reduce: attrs['data-reduce-transparency'],
    bg: style.backgroundColor,
    scheme: style.colorScheme,
  }
}

test('index.html boot script present', () => {
  assert.ok(bootSrc, 'theme-boot script present in index.html')
})

test('boot script always sets data-theme=tahoe', () => {
  for (const stored of [null, JSON.stringify({ mode: 'light', tone: 'cool', softness: -1, highContrast: false, reduceTransparency: 'off' })]) {
    const got = runBoot(stored, {})
    assert.equal(got.theme, 'tahoe', `stored=${stored}`)
  }
})

test('boot script resolves non-schedule mode correctly', () => {
  const stores = [
    null,
    '{broken',
    JSON.stringify({ mode: 'light', tone: 'paper', softness: 2, highContrast: false, reduceTransparency: 'off' }),
    JSON.stringify({ mode: 'dark', tone: 'cool', softness: -2, highContrast: true, reduceTransparency: 'on', bg: '#1a1b26', bgDark: true }),
    JSON.stringify({ mode: 'system', tone: 'neutral', softness: 0, highContrast: false, reduceTransparency: 'system', bg: '#fafafa', bgDark: false }),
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
          const dark = resolveDark(c.mode === 'schedule' ? 'system' : c.mode, sysDark)
          const bg = bootBackground(c, sysDark)
          assert.deepEqual(got, {
            dark,
            theme: 'tahoe',
            tone: c.tone,
            softness: String(c.softness),
            highContrast: c.highContrast ? 'true' : 'false',
            reduce: String(resolveReduceTransparency(c.reduceTransparency, osReduce, osContrast)),
            bg,
            scheme: dark ? 'dark' : 'light',
          }, `stored=${stored} media=${JSON.stringify(media)}`)
        }
      }
    }
  }
})

test('boot script resolves schedule mode: picks slot by local time', () => {
  const slots = [
    { start: '07:00', dark: false, bgHex: '#f0f0ee' },
    { start: '12:00', dark: false, bgHex: '#f4f4f0' },
    { start: '20:00', dark: true, bgHex: '#1c1d21' },
  ]
  const stored = JSON.stringify({ mode: 'schedule', tone: 'paper', softness: 1, highContrast: false, reduceTransparency: 'system', slots })
  const cases = [
    { h: 0, m: 30, expectedBg: '#1c1d21', expectedDark: true },
    { h: 6, m: 59, expectedBg: '#1c1d21', expectedDark: true },
    { h: 7, m: 0, expectedBg: '#f0f0ee', expectedDark: false },
    { h: 9, m: 0, expectedBg: '#f0f0ee', expectedDark: false },
    { h: 12, m: 0, expectedBg: '#f4f4f0', expectedDark: false },
    { h: 20, m: 30, expectedBg: '#1c1d21', expectedDark: true },
    { h: 23, m: 59, expectedBg: '#1c1d21', expectedDark: true },
  ]
  const unsorted = JSON.stringify({ ...JSON.parse(stored), slots: [slots[2], slots[0], slots[1]] })
  for (const { h, m, expectedBg, expectedDark } of cases) {
    for (const s of [stored, unsorted]) {
      const got = runBoot(s, {}, h, m)
      assert.equal(got.bg, expectedBg, `h=${h}:${m}`)
      assert.equal(got.dark, expectedDark, `h=${h}:${m} dark`)
      assert.equal(got.theme, 'tahoe')
      // Same slot as the TypeScript lookup.
      assert.equal(got.bg, bootBackground(parseThemeCache(s), false, fakeDate(h, m)), `parity h=${h}:${m}`)
    }
  }
})
