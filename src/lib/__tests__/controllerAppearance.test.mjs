// Unit tests for lib/controllerAppearance.ts (phone Controller appearance).
// Run: node --test src/lib/__tests__/controllerAppearance.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  DEFAULT_APPEARANCE,
  NO_OVERRIDE,
  parseAppearance,
  parseOverride,
  resolveControllerAppearance,
  resolveLook,
  storedAppearance,
} from '../controllerAppearance.ts'
import { resolveAppearance } from '../appAppearance.ts'
import { DEFAULT_SCHEDULE } from '../appearanceContract.ts'

const at = (hh, mm = 0) => new Date(2026, 0, 15, hh, mm)

// What a current Host sends (src-tauri remote::forwarder::appearance_payload).
const frame = {
  kind: 'appearance',
  theme: 'schedule',
  color_theme: 'tahoe',
  tone: 'paper',
  softness: 1,
  contrast: 'on',
  schedule: [
    { start: '08:00', mode: 'light', tone: 'cool', softness: -1 },
    { start: '19:00', mode: 'dark', tone: 'paper', softness: 2 },
  ],
  reduce_transparency: 'off',
}

test('an older Host (no tone) mirrors light / dark only', () => {
  const host = parseAppearance({ theme: 'dark', color_theme: 'nord' })
  assert.deepEqual(host, { theme: 'dark', look: null })
  const look = resolveLook(host, NO_OVERRIDE)
  assert.equal(look.mode, 'dark')
  assert.equal(look.tokens, false)
  assert.equal(look.reduceTransparency, 'system')
})

test('an older Host in schedule mode shows as system, as before', () => {
  assert.equal(parseAppearance({ theme: 'schedule', color_theme: 'tahoe' }).theme, 'system')
  assert.equal(parseAppearance({ theme: 'neon' }).theme, 'system')
  assert.equal(parseAppearance(null), null)
  assert.equal(parseAppearance('dark'), null)
})

test('a current Host frame carries the eye-comfort settings', () => {
  const host = parseAppearance(frame)
  assert.equal(host.theme, 'schedule')
  assert.deepEqual(host.look, {
    tone: 'paper',
    softness: 1,
    contrast: 'on',
    schedule: frame.schedule,
    reduceTransparency: 'off',
  })
  assert.equal(resolveLook(host, NO_OVERRIDE).tokens, true)
})

test('junk values in a frame fall back to the desktop defaults', () => {
  const host = parseAppearance({ theme: 'dark', tone: 'warm', softness: 9, contrast: 'x', schedule: 'nope', reduce_transparency: 1 })
  assert.deepEqual(host.look, {
    tone: 'neutral',
    softness: 0,
    contrast: 'system',
    schedule: DEFAULT_SCHEDULE.map((s) => ({ ...s })),
    reduceTransparency: 'system',
  })
})

test('a stored Host appearance reads back the same', () => {
  const host = parseAppearance(frame)
  assert.deepEqual(parseAppearance(JSON.parse(JSON.stringify(storedAppearance(host)))), host)
  const legacy = parseAppearance({ theme: 'light' })
  assert.deepEqual(parseAppearance(storedAppearance(legacy)), legacy)
})

test('the schedule resolves on the device clock with the desktop function', () => {
  const look = resolveLook(parseAppearance(frame), NO_OVERRIDE)
  for (const [now, dark, tone] of [
    [at(9), false, 'cool'],
    [at(20), true, 'paper'],
    // Past midnight, before the first slot: last night's slot carries on.
    [at(0, 30), true, 'paper'],
  ]) {
    const r = resolveControllerAppearance(look, now, false, false)
    assert.equal(r.dark, dark)
    assert.equal(r.tone, tone)
    // Same answer as the desktop's own resolver for the same settings.
    assert.deepEqual(
      r,
      resolveAppearance(
        { theme: 'schedule', tahoe_tone: 'paper', tahoe_softness: '1', increase_contrast: 'on' },
        frame.schedule,
        now,
        false,
        false,
      ),
    )
  }
})

test('system mode and contrast follow the OS', () => {
  const host = parseAppearance({ ...frame, theme: 'system', contrast: 'system' })
  const look = resolveLook(host, NO_OVERRIDE)
  assert.deepEqual(resolveControllerAppearance(look, at(9), true, true), {
    dark: true,
    tone: 'paper',
    softness: 1,
    highContrast: true,
  })
  assert.equal(resolveControllerAppearance(look, at(9), false, false).highContrast, false)
})

test('a device mode override wins over the Host, schedule included', () => {
  const look = resolveLook(parseAppearance(frame), { ...NO_OVERRIDE, theme: 'dark' })
  assert.equal(look.mode, 'dark')
  const r = resolveControllerAppearance(look, at(9), false, false)
  // Outside schedule mode the Host's own tone / softness apply.
  assert.deepEqual(r, { dark: true, tone: 'paper', softness: 1, highContrast: true })
})

test('tone / softness / contrast / transparency overrides win field by field', () => {
  const o = { ...NO_OVERRIDE, tone: 'cool', softness: -2, contrast: 'off', reduceTransparency: 'on' }
  const look = resolveLook(parseAppearance({ ...frame, theme: 'light' }), o)
  assert.equal(look.tone, 'cool')
  assert.equal(look.softness, -2)
  assert.equal(look.contrast, 'off')
  assert.equal(look.reduceTransparency, 'on')
  // An override of the palette paints tokens even for an older Host.
  assert.equal(resolveLook(parseAppearance({ theme: 'light' }), { ...NO_OVERRIDE, tone: 'paper' }).tokens, true)
  assert.equal(resolveLook(parseAppearance({ theme: 'light' }), { ...NO_OVERRIDE, reduceTransparency: 'on' }).tokens, false)
})

test('before any Host frame the desktop default applies', () => {
  assert.equal(resolveLook(null, NO_OVERRIDE).mode, DEFAULT_APPEARANCE.theme)
  assert.equal(resolveLook(null, NO_OVERRIDE).tokens, false)
  assert.equal(resolveLook(null, { ...NO_OVERRIDE, theme: 'dark' }).mode, 'dark')
})

test('parseOverride keeps a known mode, ignores an old stored palette', () => {
  assert.deepEqual(parseOverride({ theme: 'system', color_theme: 'midautumn' }), { ...NO_OVERRIDE, theme: 'system' })
})

test('parseOverride keeps valid fields and drops unknown or corrupt ones to the Host', () => {
  assert.deepEqual(parseOverride(null), NO_OVERRIDE)
  assert.deepEqual(parseOverride('dark'), NO_OVERRIDE)
  assert.deepEqual(parseOverride({ theme: 'neon', color_theme: 42 }), NO_OVERRIDE)
  assert.deepEqual(parseOverride({ color_theme: 'nord' }), NO_OVERRIDE)
  // A device cannot pick `schedule` for itself (yet).
  assert.deepEqual(parseOverride({ theme: 'schedule' }), NO_OVERRIDE)
  assert.deepEqual(parseOverride({ tone: 'paper', softness: 2, contrast: 'on', reduceTransparency: 'off' }), {
    theme: 'host',
    tone: 'paper',
    softness: 2,
    contrast: 'on',
    reduceTransparency: 'off',
  })
  assert.deepEqual(parseOverride({ tone: 'warm', softness: '2', contrast: 'more', reduceTransparency: true }), NO_OVERRIDE)
})
