// Unit tests for the pure resolveAppearance function in lib/appAppearance.ts.
// Run: node --test src/lib/__tests__/appTheme.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { resolveAppearance } from '../appAppearance.ts'

function at(h, m) {
  return new Date(2024, 0, 15, h, m, 0)
}

const NO_SCHEDULE = []

const SCHEDULE = [
  { start: '07:00', mode: 'light', tone: 'cool', softness: -1 },
  { start: '12:00', mode: 'light', tone: 'neutral', softness: 0 },
  { start: '17:00', mode: 'light', tone: 'paper', softness: 1 },
  { start: '20:00', mode: 'dark', tone: 'paper', softness: 1 },
]

// --- basic mode resolution ---------------------------------------------------

test('light mode: always light regardless of OS', () => {
  const r = resolveAppearance({ theme: 'light', tahoe_tone: 'neutral', tahoe_softness: '0', increase_contrast: 'system' }, NO_SCHEDULE, at(12, 0), true, false)
  assert.equal(r.dark, false)
  assert.equal(r.tone, 'neutral')
  assert.equal(r.softness, 0)
})

test('dark mode: always dark regardless of OS', () => {
  const r = resolveAppearance({ theme: 'dark', tahoe_tone: 'cool', tahoe_softness: '-1', increase_contrast: 'off' }, NO_SCHEDULE, at(12, 0), false, false)
  assert.equal(r.dark, true)
  assert.equal(r.tone, 'cool')
  assert.equal(r.softness, -1)
  assert.equal(r.highContrast, false)
})

test('system mode: follows osDark', () => {
  const s = { theme: 'system', tahoe_tone: 'paper', tahoe_softness: '2', increase_contrast: 'system' }
  assert.equal(resolveAppearance(s, NO_SCHEDULE, at(12, 0), false, false).dark, false)
  assert.equal(resolveAppearance(s, NO_SCHEDULE, at(12, 0), true, false).dark, true)
})

test('null settings → safe defaults', () => {
  const r = resolveAppearance(null, NO_SCHEDULE, at(12, 0), false, false)
  assert.equal(r.dark, false)
  assert.equal(r.tone, 'neutral')
  assert.equal(r.softness, 0)
  assert.equal(r.highContrast, false)
})

// --- increase_contrast -------------------------------------------------------

test('increase_contrast=on always highContrast=true', () => {
  const r = resolveAppearance({ theme: 'light', increase_contrast: 'on' }, NO_SCHEDULE, at(12, 0), false, false)
  assert.equal(r.highContrast, true)
})

test('increase_contrast=off always highContrast=false even with OS contrast', () => {
  const r = resolveAppearance({ theme: 'light', increase_contrast: 'off' }, NO_SCHEDULE, at(12, 0), false, true)
  assert.equal(r.highContrast, false)
})

test('increase_contrast=system follows osMoreContrast', () => {
  const s = { theme: 'light', increase_contrast: 'system' }
  assert.equal(resolveAppearance(s, NO_SCHEDULE, at(12, 0), false, false).highContrast, false)
  assert.equal(resolveAppearance(s, NO_SCHEDULE, at(12, 0), false, true).highContrast, true)
})

// --- schedule mode -----------------------------------------------------------

test('schedule mode: picks slot by local time', () => {
  const s = { theme: 'schedule', tahoe_tone: 'neutral', tahoe_softness: '0', increase_contrast: 'system' }

  // 06:30 → before 07:00 → last night's slot (20:00 dark paper 1)
  const r0 = resolveAppearance(s, SCHEDULE, at(6, 30), false, false)
  assert.equal(r0.dark, true)
  assert.equal(r0.tone, 'paper')
  assert.equal(r0.softness, 1)

  // 09:00 → 07:00 slot still
  assert.equal(resolveAppearance(s, SCHEDULE, at(9, 0), false, false).tone, 'cool')

  // 12:00 → neutral slot
  const r2 = resolveAppearance(s, SCHEDULE, at(12, 0), false, false)
  assert.equal(r2.dark, false)
  assert.equal(r2.tone, 'neutral')
  assert.equal(r2.softness, 0)

  // 20:30 → dark paper
  const r3 = resolveAppearance(s, SCHEDULE, at(20, 30), false, false)
  assert.equal(r3.dark, true)
  assert.equal(r3.tone, 'paper')
  assert.equal(r3.softness, 1)
})

test('schedule mode wraps past midnight: before the first slot the last one applies', () => {
  const s = { theme: 'schedule' }
  for (const [h, m, dark, tone] of [
    [0, 30, true, 'paper'],
    [6, 59, true, 'paper'],
    [7, 0, false, 'cool'],
    [23, 59, true, 'paper'],
  ]) {
    const r = resolveAppearance(s, SCHEDULE, at(h, m), false, false)
    assert.equal(r.dark, dark, `${h}:${m}`)
    assert.equal(r.tone, tone, `${h}:${m}`)
  }
  // Order of the stored slots does not matter.
  const unsorted = [SCHEDULE[2], SCHEDULE[3], SCHEDULE[0], SCHEDULE[1]]
  assert.equal(resolveAppearance(s, unsorted, at(0, 30), false, false).dark, true)
  assert.equal(resolveAppearance(s, unsorted, at(7, 0), false, false).tone, 'cool')
  assert.equal(resolveAppearance(s, unsorted, at(13, 0), false, false).tone, 'neutral')
})

test('schedule mode: slot tone/softness override settings tone/softness', () => {
  const s = { theme: 'schedule', tahoe_tone: 'cool', tahoe_softness: '-2', increase_contrast: 'system' }
  const r = resolveAppearance(s, SCHEDULE, at(12, 0), false, false)
  assert.equal(r.tone, 'neutral')
  assert.equal(r.softness, 0)
})

test('schedule mode: osDark is irrelevant (slot decides dark)', () => {
  const s = { theme: 'schedule' }
  assert.equal(resolveAppearance(s, SCHEDULE, at(20, 30), false, false).dark, true)
  assert.equal(resolveAppearance(s, SCHEDULE, at(12, 0), true, false).dark, false)
})

test('schedule mode with empty schedule falls back to system mode', () => {
  const s = { theme: 'schedule', tahoe_tone: 'cool' }
  // empty schedule → mode behaves like system
  const r = resolveAppearance(s, [], at(12, 0), false, false)
  assert.equal(r.dark, false)
  assert.equal(r.tone, 'cool')
})

// --- invalid / missing values ------------------------------------------------

test('invalid tone → neutral, invalid softness → 0', () => {
  const r = resolveAppearance({ theme: 'light', tahoe_tone: 'hot', tahoe_softness: '99', increase_contrast: 'system' }, NO_SCHEDULE, at(12, 0), false, false)
  assert.equal(r.tone, 'neutral')
  assert.equal(r.softness, 0)
})
