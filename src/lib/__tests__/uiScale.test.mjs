// Unit tests for lib/uiScale.ts (UI scale steps + reading text size).
// Run: node --test src/lib/__tests__/uiScale.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  APPEARANCE_DEFAULTS,
  DEFAULT_READING_SIZE,
  DEFAULT_UI_SCALE,
  parseReadingSize,
  parseUiScale,
  stepUiScale,
  UI_SCALE_STEPS,
} from '../uiScale.ts'

test('parseUiScale keeps valid steps and snaps others to the nearest', () => {
  for (const s of UI_SCALE_STEPS) assert.equal(parseUiScale(String(s)), s)
  assert.equal(parseUiScale('112'), 110)
  assert.equal(parseUiScale('300'), 150)
  assert.equal(parseUiScale('50'), 90)
})

test('parseUiScale falls back to the default on garbage', () => {
  assert.equal(parseUiScale(''), DEFAULT_UI_SCALE)
  assert.equal(parseUiScale(undefined), DEFAULT_UI_SCALE)
  assert.equal(parseUiScale('abc'), DEFAULT_UI_SCALE)
  assert.equal(parseUiScale('-10'), DEFAULT_UI_SCALE)
})

test('parseReadingSize snaps to the offered sizes', () => {
  assert.equal(parseReadingSize('14'), 14)
  assert.equal(parseReadingSize('16'), 16)
  assert.equal(parseReadingSize('17'), 17)
  assert.equal(parseReadingSize('20'), 18)
  assert.equal(parseReadingSize('12'), 13)
  assert.equal(parseReadingSize(''), DEFAULT_READING_SIZE)
  assert.equal(parseReadingSize(null), DEFAULT_READING_SIZE)
})

test('stepUiScale walks the steps and stops at the ends', () => {
  assert.equal(stepUiScale(100, 1), 110)
  assert.equal(stepUiScale(110, 1), 125)
  assert.equal(stepUiScale(150, 1), 150)
  assert.equal(stepUiScale(100, -1), 90)
  assert.equal(stepUiScale(90, -1), 90)
  assert.equal(stepUiScale(125, 0), DEFAULT_UI_SCALE)
  // Off-step values snap first.
  assert.equal(stepUiScale(112, 1), 125)
})

test('appearance defaults match the parsed defaults', () => {
  assert.equal(parseUiScale(APPEARANCE_DEFAULTS.ui_scale), DEFAULT_UI_SCALE)
  assert.equal(parseReadingSize(APPEARANCE_DEFAULTS.reading_text_size), DEFAULT_READING_SIZE)
  // Reset appearance writes these: the new 15px default, not the old 14.
  assert.equal(APPEARANCE_DEFAULTS.reading_text_size, '15')
})
